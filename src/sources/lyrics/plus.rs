//! LyricsPlus: Apple Music lyrics and, with `source=qq`, QQ Music's, both word-timed.

use super::{get_json, lrc_time, LyricsCandidate, LyricsQuery, LyricsSync};
use serde::Deserialize;

/// Tried in this order; the first is often down (HTTP 502).
const MIRRORS: [&str; 3] = [
    "https://lyricsplus.prjktla.my.id",
    "https://lyricsplus.binimum.org",
    "https://lyricsplus.prjktla.workers.dev",
];

/// One slow mirror must not use up the time of the others.
const MIRROR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Debug, Deserialize)]
struct PlusReply {
    #[serde(rename = "type")]
    kind: Option<String>,
    metadata: Option<PlusMetadata>,
    #[serde(default)]
    lyrics: Vec<PlusLine>,
}

#[derive(Debug, Deserialize)]
struct PlusMetadata {
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PlusLine {
    time: u64,
    text: String,
    #[serde(default)]
    syllabus: Vec<PlusSyllable>,
}

#[derive(Debug, Deserialize)]
struct PlusSyllable {
    time: u64,
    text: String,
}

/// Convert a LyricsPlus answer to LRC (with word times when it has them) or plain text.
fn plus_to_lrc(reply: &PlusReply) -> Option<(String, LyricsSync)> {
    let sync = match reply.kind.as_deref() {
        Some("Word") => LyricsSync::Word,
        Some("Line") => LyricsSync::Line,
        _ => LyricsSync::Plain,
    };
    let mut text = String::new();
    for line in &reply.lyrics {
        if sync != LyricsSync::Plain {
            text.push_str(&format!("[{}]", lrc_time(line.time)));
        }
        if sync == LyricsSync::Word && !line.syllabus.is_empty() {
            for syllable in &line.syllabus {
                // A blank syllable is the space between two words
                if !syllable.text.trim().is_empty() {
                    text.push_str(&format!("<{}>", lrc_time(syllable.time)));
                }
                text.push_str(&syllable.text);
            }
        } else {
            text.push_str(&line.text);
        }
        text.push('\n');
    }
    (!text.trim().is_empty()).then_some((text, sync))
}

/// The catalogue the answer came from, named with the service that serves it.
fn provider_name(source: Option<&str>) -> &'static str {
    match source.map(str::to_ascii_lowercase).as_deref() {
        Some("qq music" | "qq") => "QQ Music (LyricsPlus)",
        Some("apple" | "apple music") => "Apple Music (LyricsPlus)",
        Some("musixmatch") => "Musixmatch (LyricsPlus)",
        _ => "LyricsPlus",
    }
}

/// One request, to the first mirror that answers.
async fn ask(
    http: &reqwest::Client,
    query: &LyricsQuery,
    source: Option<&str>,
) -> Result<Option<LyricsCandidate>, String> {
    let duration = query.duration_secs.map(|d| d.to_string());
    let mut params = vec![
        ("title", query.title.as_str()),
        ("artist", query.artist.as_str()),
    ];
    if let Some(album) = query.album.as_deref() {
        params.push(("album", album));
    }
    if let Some(duration) = duration.as_deref() {
        params.push(("duration", duration));
    }
    if let Some(source) = source {
        params.push(("source", source));
    }
    let mut error = String::new();
    for mirror in MIRRORS {
        let url = format!("{}/v2/lyrics/get", mirror);
        let reply = tokio::time::timeout(
            MIRROR_TIMEOUT,
            get_json::<PlusReply>(http, "LyricsPlus", &url, &params, &[]),
        )
        .await
        .unwrap_or_else(|_| Err("LyricsPlus: timed out".to_string()));
        match reply {
            Ok(Some(reply)) => {
                let source = reply.metadata.as_ref().and_then(|m| m.source.as_deref());
                let provider = provider_name(source);
                return Ok(plus_to_lrc(&reply).map(|(text, sync)| LyricsCandidate {
                    provider,
                    title: query.title.clone(),
                    artist: query.artist.clone(),
                    album: query.album.clone(),
                    duration_secs: query.duration_secs,
                    sync,
                    text,
                }));
            }
            Ok(None) => return Ok(None),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// The track's lyrics as LyricsPlus has them (Apple Music), and QQ Music's, asked at once.
pub async fn lookup(
    http: &reqwest::Client,
    query: &LyricsQuery,
) -> Result<Vec<LyricsCandidate>, String> {
    let (default, qq) = tokio::join!(ask(http, query, None), ask(http, query, Some("qq")));
    match (default, qq) {
        (Err(e), Err(_)) => Err(e),
        (default, qq) => {
            let mut found: Vec<_> = default.ok().flatten().into_iter().collect();
            found.extend(qq.ok().flatten().filter(|qq| {
                // The service may answer with the same catalogue for both
                !found.iter().any(|f| f.provider == qq.provider)
            }));
            Ok(found)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyrics_plus_answers_become_lrc() {
        let reply: PlusReply = serde_json::from_str(
            r#"{"type":"Word","lyrics":[{"time":2438,"duration":1,"text":"Raabta ho",
                "syllabus":[{"time":2438,"duration":1,"text":"Raabta"},{"time":3000,"duration":1,"text":" "},{"time":3100,"duration":1,"text":"ho"}]}]}"#,
        )
        .unwrap();
        let (lrc, sync) = plus_to_lrc(&reply).unwrap();
        assert_eq!(sync, LyricsSync::Word);
        assert_eq!(lrc, "[00:02.43]<00:02.43>Raabta <00:03.10>ho\n");

        let reply: PlusReply = serde_json::from_str(
            r#"{"type":"Line","lyrics":[{"time":35420,"duration":3250,"text":"Look at the stars"}]}"#,
        )
        .unwrap();
        assert_eq!(
            plus_to_lrc(&reply),
            Some(("[00:35.42]Look at the stars\n".into(), LyricsSync::Line))
        );
        let empty: PlusReply = serde_json::from_str(r#"{"type":"Line","lyrics":[]}"#).unwrap();
        assert_eq!(plus_to_lrc(&empty), None);
    }

    #[test]
    fn the_catalogue_names_the_candidate() {
        let reply: PlusReply = serde_json::from_str(
            r#"{"type":"Word","metadata":{"source":"QQ Music","songWriters":[]},"lyrics":[]}"#,
        )
        .unwrap();
        let source = reply.metadata.and_then(|m| m.source);
        assert_eq!(provider_name(source.as_deref()), "QQ Music (LyricsPlus)");
        assert_eq!(provider_name(Some("Apple")), "Apple Music (LyricsPlus)");
        assert_eq!(provider_name(None), "LyricsPlus");
    }
}
