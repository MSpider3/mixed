//! TTML lyrics (Apple Music's format): Better Lyrics' community database
//! (Unison) and its Apple Music API, converted to LRC.

use super::{get_json, lrc_time, sync_of, LyricsCandidate, LyricsQuery, LyricsSync};
use serde::Deserialize;

/// Better Lyrics' community lyrics; its main service needs a browser check.
const UNISON: &str = "https://unison.betterlyrics.org/lyrics";
const BETTER_LYRICS_API: &str = "https://api.betterlyrics.org/getLyrics";

/// A TTML time (`1:02.345`, `1:02:03.5` or `62.345s`) in milliseconds.
fn ttml_time(time: &str) -> Option<u64> {
    let seconds = match time.strip_suffix('s') {
        Some(seconds) => seconds.parse::<f64>().ok()?,
        None => time.split(':').try_fold(0.0, |total, part| {
            part.parse::<f64>().ok().map(|v| total * 60.0 + v)
        })?,
    };
    Some((seconds * 1000.0).round() as u64)
}

/// Convert TTML (as used by Apple Music and Better Lyrics) to LRC: a line per `<p>`,
/// with a time per word where its `<span>`s have one.
pub fn ttml_to_lrc(ttml: &str) -> Option<(String, LyricsSync)> {
    let line_re = regex::Regex::new(r#"(?s)<p\b[^>]*?\bbegin="([^"]+)"[^>]*>(.*?)</p>"#).ok()?;
    let word_re =
        regex::Regex::new(r#"(?s)<span\b[^>]*?\bbegin="([^"]+)"[^>]*>([^<]*)</span>"#).ok()?;
    let tag_re = regex::Regex::new(r"<[^>]*>").ok()?;
    let mut lrc = String::new();
    let mut words = false;
    for line in line_re.captures_iter(ttml) {
        let Some(start) = ttml_time(&line[1]) else {
            continue;
        };
        // Word times go in as \u{1}time\u{2} so that removing the tags keeps them
        let timed = word_re.replace_all(&line[2], |word: &regex::Captures| {
            words = true;
            match ttml_time(&word[1]) {
                Some(ms) => format!("\u{1}{}\u{2}{}", lrc_time(ms), &word[2]),
                None => word[2].to_string(),
            }
        });
        let text = super::decode_entities(
            &tag_re
                .replace_all(&timed, "")
                .replace(['\n', '\r', '\t'], " "),
        )
        .replace('\u{1}', "<")
        .replace('\u{2}', ">");
        lrc.push_str(&format!("[{}]{}\n", lrc_time(start), text.trim()));
    }
    let sync = if words {
        LyricsSync::Word
    } else {
        LyricsSync::Line
    };
    (!lrc.is_empty()).then_some((lrc, sync))
}

/// The query as URL parameters: (title, artist, album, duration), by the names the service uses.
fn params<'a>(
    query: &'a LyricsQuery,
    duration: &'a Option<String>,
    names: [&'static str; 4],
) -> Vec<(&'static str, &'a str)> {
    let mut params = vec![
        (names[0], query.title.as_str()),
        (names[1], query.artist.as_str()),
    ];
    if let Some(album) = query.album.as_deref() {
        params.push((names[2], album));
    }
    if let Some(duration) = duration.as_deref() {
        params.push((names[3], duration));
    }
    params
}

fn candidate(
    provider: &'static str,
    query: &LyricsQuery,
    lrc: (String, LyricsSync),
) -> LyricsCandidate {
    LyricsCandidate {
        provider,
        title: query.title.clone(),
        artist: query.artist.clone(),
        album: query.album.clone(),
        duration_secs: query.duration_secs,
        sync: lrc.1,
        text: lrc.0,
    }
}

#[derive(Debug, Deserialize)]
struct UnisonReply {
    data: UnisonLyrics,
}

#[derive(Debug, Deserialize)]
struct UnisonLyrics {
    song: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    lyrics: Option<String>,
    format: Option<String>,
}

/// The track's lyrics from Better Lyrics' community database.
pub async fn unison(
    http: &reqwest::Client,
    query: &LyricsQuery,
) -> Result<Vec<LyricsCandidate>, String> {
    let duration = query.duration_secs.map(|d| d.to_string());
    let params = params(query, &duration, ["song", "artist", "album", "duration"]);
    let Some(reply) = get_json::<UnisonReply>(http, "Better Lyrics", UNISON, &params, &[]).await?
    else {
        return Ok(Vec::new());
    };
    let found = reply.data;
    let Some(lyrics) = found.lyrics.filter(|l| !l.trim().is_empty()) else {
        return Ok(Vec::new());
    };
    let converted = if found.format.as_deref() == Some("ttml") {
        ttml_to_lrc(&lyrics)
    } else {
        let sync = sync_of(&lyrics);
        Some((lyrics, sync))
    };
    Ok(converted
        .map(|lrc| LyricsCandidate {
            title: found.song.unwrap_or_else(|| query.title.clone()),
            artist: found.artist.unwrap_or_else(|| query.artist.clone()),
            album: found.album,
            ..candidate("Better Lyrics", query, lrc)
        })
        .into_iter()
        .collect())
}

#[derive(Debug, Deserialize)]
struct ApiReply {
    ttml: Option<String>,
}

/// The track's Apple Music lyrics from Better Lyrics' API. A song it has not
/// cached is answered 401 ("API key required"), which means it has none.
pub async fn better_lyrics(
    http: &reqwest::Client,
    query: &LyricsQuery,
) -> Result<Vec<LyricsCandidate>, String> {
    let duration = query.duration_secs.map(|d| d.to_string());
    let params = params(query, &duration, ["s", "a", "al", "d"]);
    let reply = get_json::<ApiReply>(
        http,
        "Better Lyrics API",
        BETTER_LYRICS_API,
        &params,
        &[401],
    )
    .await?;
    Ok(reply
        .and_then(|r| r.ttml)
        .and_then(|ttml| ttml_to_lrc(&ttml))
        .map(|lrc| candidate("Apple Music (Better Lyrics)", query, lrc))
        .into_iter()
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttml_becomes_word_timed_lrc() {
        let ttml = r#"<tt><body><div>
            <p begin="0:33.642" end="0:35.909" itunes:key="L1"><span begin="0:33.642" end="0:33.958">Look</span> <span begin="0:33.958">at</span> <span begin="0:34.278">the &amp; stars</span></p>
            <p begin="1:02:03.5"><span ttm:role="x-bg"><span begin="62.5s">ooh</span></span></p>
            <p begin="0:40.000">a line without word times</p>
        </div></body></tt>"#;
        let (lrc, sync) = ttml_to_lrc(ttml).unwrap();
        assert_eq!(sync, LyricsSync::Word);
        let lines: Vec<_> = lrc.lines().collect();
        assert_eq!(
            lines[0],
            "[00:33.64]<00:33.64>Look <00:33.95>at <00:34.27>the & stars"
        );
        assert_eq!(lines[1], "[62:03.50]<01:02.50>ooh");
        assert_eq!(lines[2], "[00:40.00]a line without word times");
        // The app reads it back with its word times
        let parsed = crate::data::lyrics::parse_lrc_content(&lrc).unwrap();
        assert!(parsed.has_word_timestamps());
        assert_eq!(ttml_to_lrc("<tt></tt>"), None);
    }

    #[test]
    fn better_lyrics_api_reply_is_ttml_in_json() {
        let reply: ApiReply = serde_json::from_str(
            r#"{"ttml":"<tt itunes:timing=\"Line\"><body><p begin=\"0:01.000\">Hi</p></body></tt>"}"#,
        )
        .unwrap();
        let (lrc, sync) = ttml_to_lrc(&reply.ttml.unwrap()).unwrap();
        assert_eq!((lrc.as_str(), sync), ("[00:01.00]Hi\n", LyricsSync::Line));
    }
}
