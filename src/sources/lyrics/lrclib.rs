//! LRCLIB and the services that copy its API (Karalyr).

use super::LyricsSync;
use super::{fits_duration, get_json, has_word_timing, rank, LyricsCandidate, LyricsQuery};
use serde::Deserialize;

pub struct Provider {
    pub name: &'static str,
    base: &'static str,
}

/// Only has word-synced lyrics.
pub const KARALYR: Provider = Provider {
    name: "Karalyr",
    base: "https://www.karalyr.com",
};

pub const LRCLIB: Provider = Provider {
    name: "LRCLIB",
    base: "https://lrclib.net",
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    track_name: Option<String>,
    artist_name: Option<String>,
    album_name: Option<String>,
    duration: Option<f64>,
    plain_lyrics: Option<String>,
    synced_lyrics: Option<String>,
}

impl Record {
    /// The record as a candidate, or `None` if it holds no lyrics (an instrumental).
    fn into_candidate(self, provider: &'static str) -> Option<LyricsCandidate> {
        let filled = |text: Option<String>| text.filter(|t| !t.trim().is_empty());
        let (sync, text) = match (filled(self.synced_lyrics), filled(self.plain_lyrics)) {
            (Some(lrc), _) if has_word_timing(&lrc) => (LyricsSync::Word, lrc),
            (Some(lrc), _) => (LyricsSync::Line, lrc),
            (None, Some(plain)) => (LyricsSync::Plain, plain),
            (None, None) => return None,
        };
        Some(LyricsCandidate {
            provider,
            title: self.track_name.unwrap_or_default(),
            artist: self.artist_name.unwrap_or_default(),
            album: self.album_name,
            duration_secs: self.duration.map(|d| d.round() as u64),
            sync,
            text,
        })
    }
}

/// The first of several artists, which is how providers usually file a track.
fn first_artist(artist: &str) -> &str {
    artist.split([',', ';']).next().unwrap_or(artist).trim()
}

/// The exact lookup gets this long; the search that follows gets the rest.
const EXACT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// The artists to search by: the first one, then (if that finds nothing) the
/// whole text, for an artist such as "Tyler, The Creator" that has a comma.
fn artist_attempts(artist: &str) -> Vec<&str> {
    let first = first_artist(artist);
    let full = artist.trim();
    if first == full || full.is_empty() {
        vec![first]
    } else {
        vec![first, full]
    }
}

async fn get<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    provider: &Provider,
    path: &str,
    params: &[(&str, &str)],
) -> Result<Option<T>, String> {
    get_json(
        http,
        provider.name,
        &format!("{}{}", provider.base, path),
        params,
        &[],
    )
    .await
}

/// The provider's search matches. With `text` the search uses the user's words;
/// else it uses the title and artist, then the full artist if the first finds none.
pub async fn search(
    http: &reqwest::Client,
    provider: &Provider,
    query: &LyricsQuery,
    text: Option<&str>,
) -> Result<Vec<LyricsCandidate>, String> {
    let attempts: Vec<Vec<(&str, &str)>> = match text {
        Some(text) => vec![vec![("q", text)]],
        None => artist_attempts(&query.artist)
            .into_iter()
            .map(|artist| {
                vec![
                    ("track_name", query.title.as_str()),
                    ("artist_name", artist),
                ]
            })
            .collect(),
    };
    for params in attempts {
        let records: Vec<Record> = get(http, provider, "/api/search", &params)
            .await?
            .unwrap_or_default();
        let found: Vec<_> = records
            .into_iter()
            .filter_map(|r| r.into_candidate(provider.name))
            .collect();
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}

/// The provider's lyrics for the track: its exact entry, else the best search match
/// of the same length.
pub async fn lookup(
    http: &reqwest::Client,
    provider: &'static Provider,
    query: &LyricsQuery,
) -> Result<Vec<LyricsCandidate>, String> {
    let duration = query.duration_secs.map(|d| d.to_string());
    let mut params = vec![
        ("track_name", query.title.as_str()),
        ("artist_name", query.artist.as_str()),
    ];
    if let Some(album) = query.album.as_deref() {
        params.push(("album_name", album));
    }
    if let Some(duration) = duration.as_deref() {
        params.push(("duration", duration));
    }
    // A provider too busy for this request may still answer the search below
    // and a slow one must not use up the time the search needs
    let exact = tokio::time::timeout(
        EXACT_TIMEOUT,
        get::<Record>(http, provider, "/api/get", &params),
    )
    .await
    .unwrap_or_else(|_| Err(format!("{}: timed out", provider.name)))
    .unwrap_or_else(|e| {
        log::debug!("{}", e);
        None
    })
    .and_then(|r| r.into_candidate(provider.name));
    if let Some(exact) = exact {
        return Ok(vec![exact]);
    }

    let mut matches = search(http, provider, query, None).await?;
    matches.retain(|c| fits_duration(c, query));
    rank(&mut matches, query);
    Ok(matches.into_iter().take(1).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(json: &str) -> Record {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn records_become_candidates_with_their_best_lyrics() {
        let word = record(
            r#"{"trackName":"Song","artistName":"A","albumName":null,"duration":223.4,
                "plainLyrics":"one two","syncedLyrics":"[00:01.00]<00:01.00>one <00:01.50>two"}"#,
        )
        .into_candidate("Karalyr")
        .unwrap();
        assert_eq!(word.sync, LyricsSync::Word);
        assert_eq!(word.duration_secs, Some(223));
        assert_eq!(word.album, None);

        let line = record(r#"{"plainLyrics":"one","syncedLyrics":"[00:01.00]one <3"}"#)
            .into_candidate("LRCLIB")
            .unwrap();
        assert_eq!(line.sync, LyricsSync::Line);

        let plain = record(r#"{"plainLyrics":"one","syncedLyrics":null}"#)
            .into_candidate("LRCLIB")
            .unwrap();
        assert_eq!(
            (plain.sync, plain.text.as_str()),
            (LyricsSync::Plain, "one")
        );

        // An instrumental has an entry but no lyrics
        assert!(
            record(r#"{"trackName":"Song","plainLyrics":"","syncedLyrics":null}"#)
                .into_candidate("LRCLIB")
                .is_none()
        );
    }

    #[test]
    fn first_artist_of_a_joined_list() {
        assert_eq!(first_artist("A, B, C"), "A");
        assert_eq!(first_artist("A; B"), "A");
        assert_eq!(first_artist("Solo"), "Solo");
    }

    #[test]
    fn an_artist_with_a_comma_is_retried_whole() {
        assert_eq!(
            artist_attempts("Tyler, The Creator"),
            vec!["Tyler", "Tyler, The Creator"]
        );
        assert_eq!(artist_attempts("Solo"), vec!["Solo"]);
        assert_eq!(artist_attempts(""), vec![""]);
    }
}
