//! Lyrics from online services. Each service has its own file; they are asked
//! at the same time and the best answer wins (word sync, then line sync, then
//! plain text; a length like the track's first).

mod genius;
mod kugou;
mod lrclib;
mod plus;
mod ttml;

use super::{LyricsCandidate, LyricsQuery, LyricsSync};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

const USER_AGENT: &str = concat!("mixed/", env!("CARGO_PKG_VERSION"));

/// A match may differ from the track by this many seconds and still be the same recording.
const DURATION_TOLERANCE_SECS: u64 = 3;

/// A service gets this long to answer before the others' answers are used.
const SERVICE_TIMEOUT: Duration = Duration::from_secs(6);

/// A lookup done by the caller, such as YouTube Music's lyrics (which need its client).
pub type Lookup = Pin<Box<dyn Future<Output = Result<Option<LyricsCandidate>, String>> + Send>>;

/// A candidate holding YouTube Music's plain lyrics of the track.
pub fn youtube_candidate(text: &str, query: &LyricsQuery) -> Option<LyricsCandidate> {
    let text = text.replace("\r\n", "\n").trim().to_string();
    (!text.is_empty()).then(|| LyricsCandidate {
        provider: "YouTube Music",
        title: query.title.clone(),
        artist: query.artist.clone(),
        album: query.album.clone(),
        duration_secs: query.duration_secs,
        sync: LyricsSync::Plain,
        text,
    })
}

/// The services, in the order that breaks ties. Karalyr only has word-synced
/// lyrics, so what it has is preferred over what LRCLIB has for far more songs.
#[derive(Clone, Copy)]
enum Source {
    Lrclib(&'static lrclib::Provider),
    /// Better Lyrics' community database
    Unison,
    /// Better Lyrics' Apple Music cache
    BetterLyrics,
    /// Apple Music and QQ Music through LyricsPlus
    LyricsPlus,
    KuGou,
    Genius,
}

const SOURCES: [Source; 7] = [
    Source::Lrclib(&lrclib::KARALYR),
    Source::Lrclib(&lrclib::LRCLIB),
    Source::LyricsPlus,
    Source::BetterLyrics,
    Source::Unison,
    Source::KuGou,
    Source::Genius,
];

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::Lrclib(p) => p.name,
            Source::Unison => "Better Lyrics",
            Source::BetterLyrics => "Apple Music (Better Lyrics)",
            Source::LyricsPlus => "LyricsPlus",
            Source::KuGou => "KuGou",
            Source::Genius => "Genius",
        }
    }

    fn timeout(self) -> Duration {
        match self {
            // Mirrors are tried one after the other, and QQ Music is a second request
            Source::LyricsPlus => Duration::from_secs(10),
            // A search, then the song's page
            Source::Genius | Source::KuGou => Duration::from_secs(8),
            _ => SERVICE_TIMEOUT,
        }
    }

    async fn lookup(
        self,
        http: &reqwest::Client,
        query: &LyricsQuery,
    ) -> Result<Vec<LyricsCandidate>, String> {
        match self {
            Source::Lrclib(p) => lrclib::lookup(http, p, query).await,
            Source::Unison => ttml::unison(http, query).await,
            Source::BetterLyrics => ttml::better_lyrics(http, query).await,
            Source::LyricsPlus => plus::lookup(http, query).await,
            Source::KuGou => kugou::lookup(http, query).await,
            Source::Genius => genius::lookup(http, query).await,
        }
        .map(|found| found.into_iter().collect())
    }
}

/// GET a URL. `Ok(None)` means the service answered "not found" (or one of `none_on`).
async fn request(
    http: &reqwest::Client,
    service: &str,
    url: &str,
    params: &[(&str, &str)],
    headers: &[(&str, &str)],
    none_on: &[u16],
) -> Result<Option<reqwest::Response>, String> {
    let mut req = http.get(url).query(params);
    // A caller's own User-Agent replaces ours: `.header` would send both
    if !headers
        .iter()
        .any(|(n, _)| n.eq_ignore_ascii_case("user-agent"))
    {
        req = req.header(reqwest::header::USER_AGENT, USER_AGENT);
    }
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("{}: {}", service, e))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND || none_on.contains(&status.as_u16()) {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(format!("{}: HTTP {}", service, status));
    }
    Ok(Some(resp))
}

/// GET a URL and read its JSON answer.
async fn get_json<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    service: &str,
    url: &str,
    params: &[(&str, &str)],
    none_on: &[u16],
) -> Result<Option<T>, String> {
    match request(http, service, url, params, &[], none_on).await? {
        Some(resp) => resp
            .json()
            .await
            .map(Some)
            .map_err(|e| format!("{}: {}", service, e)),
        None => Ok(None),
    }
}

/// True if LRC text carries a time for each word (`<mm:ss.xx>` tags).
fn has_word_timing(lrc: &str) -> bool {
    lrc.split('<').skip(1).any(|rest| {
        let tag = rest.split('>').next().unwrap_or("");
        tag.contains(':') && tag.starts_with(|c: char| c.is_ascii_digit())
    })
}

/// LRC timestamp for a time in milliseconds.
fn lrc_time(ms: u64) -> String {
    format!(
        "{:02}:{:02}.{:02}",
        ms / 60_000,
        ms / 1000 % 60,
        ms / 10 % 100
    )
}

/// How closely LRC or plain text follows the music.
fn sync_of(text: &str) -> LyricsSync {
    if has_word_timing(text) {
        LyricsSync::Word
    } else if text
        .lines()
        .any(|l| l.starts_with('[') && l[1..].starts_with(|c: char| c.is_ascii_digit()))
    {
        LyricsSync::Line
    } else {
        LyricsSync::Plain
    }
}

/// Text with HTML entities (`&amp;`, `&#x27;`, `&#39;`, ...) turned into characters.
fn decode_entities(text: &str) -> String {
    let Ok(re) = regex::Regex::new(r"&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);") else {
        return text.to_string();
    };
    re.replace_all(text, |c: &regex::Captures| {
        let entity = &c[1];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        decoded.map_or_else(|| c[0].to_string(), String::from)
    })
    .into_owned()
}

/// How far a candidate's length is from the track's, if both are known.
fn duration_gap(candidate: &LyricsCandidate, query: &LyricsQuery) -> Option<u64> {
    Some(candidate.duration_secs?.abs_diff(query.duration_secs?))
}

/// True unless the lengths are known and too far apart to be the same recording.
fn fits_duration(candidate: &LyricsCandidate, query: &LyricsQuery) -> bool {
    duration_gap(candidate, query).is_none_or(|gap| gap <= DURATION_TOLERANCE_SECS)
}

/// Order matches for the track: those of its length first, the better synced
/// before the rest, then by how close the length is (an unknown one last). The
/// sort is stable, so the services' order breaks ties.
fn rank(candidates: &mut [LyricsCandidate], query: &LyricsQuery) {
    candidates.sort_by_key(|c| {
        (
            !fits_duration(c, query),
            std::cmp::Reverse(c.sync),
            duration_gap(c, query).unwrap_or(u64::MAX),
        )
    });
}

/// Ask every service at once, each within its time. Candidates come back in the
/// services' order, with the last error if there was one.
async fn ask_all(
    http: &reqwest::Client,
    query: &LyricsQuery,
    extra: Option<Lookup>,
) -> (Vec<LyricsCandidate>, Option<String>) {
    type Answer = (usize, Result<Vec<LyricsCandidate>, String>);
    let mut tasks = tokio::task::JoinSet::<Answer>::new();
    for (i, source) in SOURCES.iter().enumerate() {
        let (http, query, source) = (http.clone(), query.clone(), *source);
        tasks.spawn(async move {
            let answer = tokio::time::timeout(source.timeout(), source.lookup(&http, &query))
                .await
                .unwrap_or_else(|_| Err(format!("{}: timed out", source.name())));
            (i, answer)
        });
    }
    if let Some(extra) = extra {
        tasks.spawn(async move {
            let answer = tokio::time::timeout(SERVICE_TIMEOUT, extra)
                .await
                .unwrap_or_else(|_| Err("YouTube Music: timed out".to_string()))
                .map(|found| found.into_iter().collect());
            (SOURCES.len(), answer) // after the services, so they win ties
        });
    }
    let mut answers = Answers::new();
    while let Some(done) = tasks.join_next().await {
        match done {
            Ok(answer) => answers.push(answer),
            Err(e) => log::warn!("Lyrics lookup task failed: {}", e),
        }
    }
    settle(answers)
}

/// The services' answers in their order: all candidates, and the last error unless
/// LRCLIB, the main service, answered. With many services one is nearly always
/// down, but "no lyrics" is only the answer when LRCLIB could be asked.
type Answers = Vec<(usize, Result<Vec<LyricsCandidate>, String>)>;

fn settle(mut answers: Answers) -> (Vec<LyricsCandidate>, Option<String>) {
    answers.sort_by_key(|(i, _)| *i);
    let (mut found, mut error, mut main_answered) = (Vec::new(), None, false);
    for (i, answer) in answers {
        match answer {
            Ok(candidates) => {
                main_answered |= SOURCES
                    .get(i)
                    .is_some_and(|s| s.name() == lrclib::LRCLIB.name);
                found.extend(candidates);
            }
            Err(e) => {
                log::warn!("Lyrics lookup failed: {}", e);
                error = Some(e);
            }
        }
    }
    (found, error.filter(|_| !main_answered))
}

/// Candidates ranked for the track, with masked words (`f***`) filled from Genius.
fn ranked(mut found: Vec<LyricsCandidate>, query: &LyricsQuery) -> Vec<LyricsCandidate> {
    rank(&mut found, query);
    if let Some(genius) = found.iter().find(|c| c.provider == "Genius").cloned() {
        for candidate in found.iter_mut().filter(|c| c.provider != "Genius") {
            if let Some(filled) = genius::fill_masked_words(&candidate.text, &genius.text) {
                log::info!(
                    "Masked words in {} lyrics filled from Genius",
                    candidate.provider
                );
                candidate.text = filled;
            }
        }
    }
    found
}

/// Find lyrics for a track: every service is asked and the best answer is
/// taken. `Ok(None)` if every service answered and none has any.
pub async fn find(
    http: &reqwest::Client,
    query: &LyricsQuery,
    extra: Option<Lookup>,
) -> Result<Option<LyricsCandidate>, String> {
    let (found, error) = ask_all(http, query, extra).await;
    match (ranked(found, query).into_iter().next(), error) {
        (Some(best), _) => Ok(Some(best)),
        // A service that could not be asked might have had them
        (None, Some(e)) => Err(e),
        (None, None) => Ok(None),
    }
}

/// Every match of all services, best first. With `text` the search uses the
/// user's own words instead of the track's title and artist.
pub async fn search(
    http: &reqwest::Client,
    query: &LyricsQuery,
    text: Option<&str>,
    extra: Option<Lookup>,
) -> Result<Vec<LyricsCandidate>, String> {
    let Some(text) = text else {
        let (found, error) = ask_all(http, query, extra).await;
        let matches = ranked(found, query);
        return match error {
            Some(e) if matches.is_empty() => Err(e),
            _ => Ok(matches),
        };
    };
    // Only the LRCLIB services search free text
    let mut matches = Vec::new();
    let mut error = None;
    for source in &SOURCES {
        let Source::Lrclib(provider) = source else {
            continue;
        };
        match lrclib::search(http, provider, query, Some(text)).await {
            Ok(found) => matches.extend(found),
            Err(e) => {
                log::warn!("Lyrics search failed: {}", e);
                error = Some(e);
            }
        }
    }
    match error {
        Some(e) if matches.is_empty() => Err(e),
        _ => {
            rank(&mut matches, query);
            Ok(matches)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(sync: LyricsSync, duration_secs: Option<u64>) -> LyricsCandidate {
        LyricsCandidate {
            provider: "test",
            title: String::new(),
            artist: String::new(),
            album: None,
            duration_secs,
            sync,
            text: String::new(),
        }
    }

    #[test]
    fn matches_of_the_tracks_length_and_better_sync_come_first() {
        let query = LyricsQuery {
            duration_secs: Some(200),
            ..Default::default()
        };
        let mut matches = vec![
            candidate(LyricsSync::Word, Some(260)),
            candidate(LyricsSync::Plain, None),
            candidate(LyricsSync::Plain, Some(200)),
            candidate(LyricsSync::Line, Some(202)),
            candidate(LyricsSync::Line, Some(200)),
        ];
        rank(&mut matches, &query);
        let order: Vec<_> = matches.iter().map(|c| (c.sync, c.duration_secs)).collect();
        assert_eq!(
            order,
            vec![
                (LyricsSync::Line, Some(200)),
                (LyricsSync::Line, Some(202)),
                (LyricsSync::Plain, Some(200)),
                (LyricsSync::Plain, None),
                (LyricsSync::Word, Some(260)),
            ]
        );
        assert!(!fits_duration(&matches[4], &query));
        // Nothing to compare when the track's length is unknown
        assert!(fits_duration(&matches[4], &LyricsQuery::default()));
    }

    #[test]
    fn no_lyrics_is_only_known_when_lrclib_answered() {
        let lrclib = SOURCES
            .iter()
            .position(|s| s.name() == lrclib::LRCLIB.name)
            .unwrap();
        let down = |i| (i, Err(format!("service {i} down")));
        // Six services down and the seventh empty: not a certain "no lyrics"
        let mut answers: Answers = (0..SOURCES.len()).map(down).collect();
        answers[SOURCES.len() - 1] = (SOURCES.len() - 1, Ok(Vec::new()));
        assert!(settle(answers).1.is_some());
        // LRCLIB answered and another is down: the answer stands
        let mut answers: Answers = (0..SOURCES.len()).map(down).collect();
        answers[lrclib] = (lrclib, Ok(Vec::new()));
        assert!(settle(answers).1.is_none());
    }

    #[test]
    fn entities_are_decoded() {
        assert_eq!(
            decode_entities("I&#x27;ve &amp; you&#39;re &lt;3 &quot;x&quot; &bogus;"),
            "I've & you're <3 \"x\" &bogus;"
        );
    }

    #[test]
    fn youtube_text_becomes_a_plain_candidate() {
        let query = LyricsQuery {
            title: "Song".into(),
            ..Default::default()
        };
        let found = youtube_candidate("one\r\ntwo \r\n", &query).unwrap();
        assert_eq!(
            (found.sync, found.text.as_str()),
            (LyricsSync::Plain, "one\ntwo")
        );
        assert!(youtube_candidate("  ", &query).is_none());
    }

    /// Asks the real services; run with `cargo test --lib live_lookup -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn live_lookup() {
        let query = LyricsQuery {
            title: "Blinding Lights".into(),
            artist: "The Weeknd".into(),
            album: None,
            duration_secs: Some(200),
        };
        let http = reqwest::Client::new();
        let found = search(&http, &query, None, None).await.unwrap();
        for c in &found {
            println!(
                "{:30} {:?} {:?} {} bytes",
                c.provider,
                c.sync,
                c.duration_secs,
                c.text.len()
            );
        }
        assert!(!found.is_empty());
    }
}
