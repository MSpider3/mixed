//! KuGou: word-timed lyrics in its KRC format.

use super::{get_json, lrc_time, LyricsCandidate, LyricsQuery, DURATION_TOLERANCE_SECS};
use base64::Engine;
use serde::Deserialize;

const SEARCH: &str = "https://lyrics.kugou.com/search";
const DOWNLOAD: &str = "https://lyrics.kugou.com/download";

/// The key KRC files are XORed with (the same in every open-source KuGou client).
const KRC_KEY: [u8; 16] = [
    64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105,
];

/// Lyrics bigger than this are not lyrics.
const MAX_KRC_BYTES: usize = 1 << 20;

#[derive(Debug, Deserialize)]
struct SearchReply {
    #[serde(default)]
    candidates: Vec<Match>,
}

#[derive(Debug, Deserialize)]
struct Match {
    id: String,
    accesskey: String,
    singer: Option<String>,
    song: Option<String>,
    /// In milliseconds
    duration: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct DownloadReply {
    content: Option<String>,
}

/// KRC text from the `content` of a download: base64 of `krc1`, then the
/// XORed and zlib-compressed text.
fn decode_krc(content: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(content.trim())
        .ok()?;
    let body = bytes.strip_prefix(b"krc1")?;
    let xored: Vec<u8> = body
        .iter()
        .zip(KRC_KEY.iter().cycle())
        .map(|(b, k)| b ^ k)
        .collect();
    let text =
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&xored, MAX_KRC_BYTES).ok()?;
    String::from_utf8(text).ok()
}

/// Word-timed LRC from KRC text, whose lines are `[start,duration]` followed by
/// `<offset,duration,0>word` (offsets from the line's start, in milliseconds).
/// The header lines (title, credits) are dropped.
fn krc_to_lrc(krc: &str) -> Option<String> {
    let line_re = regex::Regex::new(r"^\[(\d+),\d+\](.*)$").ok()?;
    let word_re = regex::Regex::new(r"<(\d+),\d+,\d+>([^<]*)").ok()?;
    let mut lrc = String::new();
    for line in krc.lines() {
        let Some(caps) = line_re.captures(line.trim_end()) else {
            continue;
        };
        let start: u64 = caps[1].parse().ok()?;
        let body = &caps[2];
        // Credits: "Lyrics by：...", "Composed by：..." (a full-width colon) and "Title - Artist"
        let text: String = word_re
            .captures_iter(body)
            .map(|w| w[2].to_string())
            .collect();
        if lrc.lines().count() < 8 && (text.contains('：') || (start == 0 && text.contains(" - ")))
        {
            continue;
        }
        lrc.push_str(&format!("[{}]", lrc_time(start)));
        if word_re.is_match(body) {
            for word in word_re.captures_iter(body) {
                if !word[2].trim().is_empty() {
                    let offset: u64 = word[1].parse().ok()?;
                    lrc.push_str(&format!("<{}>", lrc_time(start + offset)));
                }
                lrc.push_str(&word[2]);
            }
        } else {
            lrc.push_str(body);
        }
        lrc.push('\n');
    }
    (!lrc.trim().is_empty()).then_some(lrc)
}

/// Lowercase letters and digits only, to compare titles.
fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// True if the match is the track: its title (exactly, or loosely unless `exact`) and
/// artist agree and its length is the track's.
fn is_track(found: &Match, query: &LyricsQuery, exact: bool) -> bool {
    let (want, got) = (
        squash(&query.title),
        squash(found.song.as_deref().unwrap_or("")),
    );
    let title_agrees = !want.is_empty()
        && !got.is_empty()
        && if exact {
            got == want
        } else {
            // A substring title needs the artist and length to back it up
            got == want
                || (!squash(&query.artist).is_empty()
                    && query.duration_secs.is_some()
                    && (got.contains(&want) || want.contains(&got)))
        };
    let (artist, singer) = (
        squash(&query.artist),
        squash(found.singer.as_deref().unwrap_or("")),
    );
    let artist_agrees = artist.is_empty()
        || singer.is_empty()
        || singer.contains(&artist)
        || artist.contains(&singer);
    let length_agrees = match (found.duration, query.duration_secs) {
        (Some(ms), Some(secs)) => (ms / 1000).abs_diff(secs) <= DURATION_TOLERANCE_SECS,
        _ => true,
    };
    title_agrees && artist_agrees && length_agrees
}

pub async fn lookup(
    http: &reqwest::Client,
    query: &LyricsQuery,
) -> Result<Vec<LyricsCandidate>, String> {
    let keyword = format!("{} - {}", query.artist, query.title);
    let duration = query.duration_secs.map(|s| (s * 1000).to_string());
    let mut params = vec![
        ("ver", "1"),
        ("man", "yes"),
        ("client", "pc"),
        ("keyword", keyword.as_str()),
    ];
    if let Some(duration) = duration.as_deref() {
        params.push(("duration", duration));
    }
    let Some(mut reply) = get_json::<SearchReply>(http, "KuGou", SEARCH, &params, &[]).await?
    else {
        return Ok(Vec::new());
    };
    let pick = |exact| {
        reply
            .candidates
            .iter()
            .position(|m| is_track(m, query, exact))
    };
    let Some(found) = pick(true)
        .or_else(|| pick(false))
        .map(|i| reply.candidates.swap_remove(i))
    else {
        return Ok(Vec::new());
    };
    for format in ["krc", "lrc"] {
        let params = [
            ("ver", "1"),
            ("client", "pc"),
            ("id", found.id.as_str()),
            ("accesskey", found.accesskey.as_str()),
            ("fmt", format),
            ("charset", "utf8"),
        ];
        let Some(DownloadReply {
            content: Some(content),
        }) = get_json(http, "KuGou", DOWNLOAD, &params, &[]).await?
        else {
            continue;
        };
        let text = if format == "krc" {
            decode_krc(&content).and_then(|krc| krc_to_lrc(&krc))
        } else {
            base64::engine::general_purpose::STANDARD
                .decode(content.trim())
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
        };
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        let sync = super::sync_of(&text);
        return Ok(vec![LyricsCandidate {
            provider: "KuGou",
            title: found.song.unwrap_or_else(|| query.title.clone()),
            artist: found.singer.unwrap_or_else(|| query.artist.clone()),
            album: query.album.clone(),
            duration_secs: found.duration.map(|ms| ms / 1000).or(query.duration_secs),
            sync,
            text,
        }]);
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::LyricsSync;

    /// A trimmed KRC reply for "Blinding Lights", built with the key above.
    fn encode(krc: &str) -> String {
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(krc.as_bytes(), 6);
        let mut bytes = b"krc1".to_vec();
        bytes.extend(
            packed
                .iter()
                .zip(KRC_KEY.iter().cycle())
                .map(|(b, k)| b ^ k),
        );
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    const KRC: &str = "[ti:Blinding Lights]\r\n[offset:0]\r\n\
        [0,4690]<0,1340,0>Blinding<1340,167,0> <1507,1005,0>Lights<2512,168,0> <2680,167,0>-<2847,168,0> <3015,502,0>The<3517,168,0> <3685,1005,0>Weeknd\r\n\
        [4690,4690]<0,142,0>Lyrics<142,142,0> <284,142,0>by<426,142,0>：<568,142,0>Abel\r\n\
        [27672,2784]<0,200,0>I've <200,144,0>been <344,176,0>tryna <520,632,0>call\r\n\
        [35975,2662]<0,1576,0>Maybe\r\n";

    #[test]
    fn krc_decodes_to_word_timed_lrc() {
        let decoded = decode_krc(&encode(KRC)).unwrap();
        assert_eq!(decoded, KRC);
        let lrc = krc_to_lrc(&decoded).unwrap();
        assert_eq!(
            lrc,
            "[00:27.67]<00:27.67>I've <00:27.87>been <00:28.01>tryna <00:28.19>call\n\
             [00:35.97]<00:35.97>Maybe\n"
        );
        assert_eq!(crate::sources::lyrics::sync_of(&lrc), LyricsSync::Word);
        assert!(crate::data::lyrics::parse_lrc_content(&lrc)
            .unwrap()
            .has_word_timestamps());
    }

    #[test]
    fn bad_krc_is_refused() {
        assert_eq!(decode_krc("not base64 !"), None);
        let no_header = base64::engine::general_purpose::STANDARD.encode(b"xxxxabc");
        assert_eq!(decode_krc(&no_header), None);
    }

    #[test]
    fn only_the_track_itself_is_taken() {
        let query = LyricsQuery {
            title: "Blinding Lights".into(),
            duration_secs: Some(200),
            ..Default::default()
        };
        let found = |song: &str, ms| Match {
            id: String::new(),
            accesskey: String::new(),
            singer: None,
            song: Some(song.into()),
            duration: Some(ms),
        };
        assert!(is_track(&found("Blinding Lights", 200_097), &query, false));
        assert!(!is_track(
            &found("Blinding Lights (Live)", 260_000),
            &query,
            false
        ));
        assert!(!is_track(&found("Other", 200_000), &query, false));
    }

    #[test]
    fn titles_and_artists_must_really_agree() {
        let found = |song: &str, singer: &str| Match {
            id: String::new(),
            accesskey: String::new(),
            singer: Some(singer.into()),
            song: Some(song.into()),
            duration: None,
        };
        let query = |title: &str| LyricsQuery {
            title: title.into(),
            artist: "The Weeknd".into(),
            duration_secs: Some(200),
            ..Default::default()
        };
        // An empty title (all punctuation) is no title
        assert!(!is_track(
            &found("Anything", "The Weeknd"),
            &query("!!!"),
            false
        ));
        assert!(!is_track(
            &found("!!!", "The Weeknd"),
            &query("Anything"),
            false
        ));
        // Same title, other artist
        assert!(!is_track(
            &found("Blinding Lights", "Someone Else"),
            &query("Blinding Lights"),
            true
        ));
        assert!(is_track(
            &found("Blinding Lights", "The Weeknd"),
            &query("Blinding Lights"),
            true
        ));
        // A loose title is not an exact one
        assert!(!is_track(
            &found("Blinding Lights (Live)", "The Weeknd"),
            &query("Blinding Lights"),
            true
        ));
        // Without an artist and a length, only the exact title counts
        let bare = LyricsQuery {
            title: "Home".into(),
            ..Default::default()
        };
        assert!(!is_track(&found("Homesick", "Anyone"), &bare, false));
        assert!(is_track(&found("Home", "Anyone"), &bare, true));
        assert!(is_track(
            &found("Blinding Lights (Live)", "The Weeknd"),
            &query("Blinding Lights"),
            false
        ));
    }
}
