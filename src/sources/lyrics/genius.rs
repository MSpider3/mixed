//! Genius: plain lyrics, and the uncensored words that other services mask (`f***`).

use super::{decode_entities, request, LyricsCandidate, LyricsQuery, LyricsSync};
use regex::Regex;

const SEARCH: &str = "https://genius.com/api/search/multi";

/// Genius answers a plain client with a Cloudflare page.
const BROWSER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0";

/// Lowercase letters and digits only, to compare titles.
fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The page address of the song among Genius's search hits.
fn song_url(search: &serde_json::Value, query: &LyricsQuery) -> Option<String> {
    let (title, artist) = (
        squash(&query.title),
        squash(query.artist.split([',', ';']).next().unwrap_or("")),
    );
    let sections = search.pointer("/response/sections")?.as_array()?;
    let hits = sections
        .iter()
        .find(|s| s["type"] == "song")?
        .get("hits")?
        .as_array()?;
    hits.iter()
        .map(|h| &h["result"])
        .filter(|r| r["instrumental"] != true)
        .find(|r| {
            let found_title = squash(r["title"].as_str().unwrap_or(""));
            let found_artist = squash(r["primary_artist_names"].as_str().unwrap_or(""));
            !title.is_empty()
                && found_title == title
                && (artist.is_empty()
                    || found_artist.contains(&artist)
                    || artist.contains(&found_artist))
        })
        .and_then(|r| r["url"].as_str().map(String::from))
}

/// The lyrics of a song page: the text of its `data-lyrics-container` divs,
/// without the header inside them and without `[Verse]` style labels.
fn page_lyrics(html: &str) -> Option<String> {
    const MARKER: &str = r#"data-lyrics-container="true""#;
    let div = Regex::new(r"(?is)<(/?)div\b[^>]*>").ok()?;
    let br = Regex::new(r"(?i)<br\s*/?>").ok()?;
    let tag = Regex::new(r"<[^>]*>").ok()?;
    let mut text = String::new();
    for (at, _) in html.match_indices(MARKER) {
        let Some(open_end) = html[at..].find('>').map(|i| at + i + 1) else {
            continue;
        };
        let (mut depth, mut skipping, mut last) = (1usize, None::<usize>, open_end);
        for tag_match in div.captures_iter(&html[open_end..]) {
            let whole = tag_match.get(0)?;
            let (start, end) = (open_end + whole.start(), open_end + whole.end());
            if skipping.is_none() {
                text.push_str(&html[last..start]);
            }
            last = end;
            if tag_match[1].is_empty() {
                depth += 1;
                if skipping.is_none() && whole.as_str().contains("data-exclude-from-selection") {
                    skipping = Some(depth);
                }
            } else {
                if skipping == Some(depth) {
                    skipping = None;
                }
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
    }
    let text = decode_entities(&tag.replace_all(&br.replace_all(&text, "\n"), ""));
    let mut lines = Vec::new();
    for line in text.lines().map(str::trim) {
        let label = line.starts_with('[') && line.ends_with(']');
        // One blank line between verses
        if !label && !(line.is_empty() && lines.last().is_none_or(|l: &&str| l.is_empty())) {
            lines.push(line);
        }
    }
    let text = lines.join("\n").trim().to_string();
    (!text.is_empty()).then_some(text)
}

pub async fn lookup(
    http: &reqwest::Client,
    query: &LyricsQuery,
) -> Result<Vec<LyricsCandidate>, String> {
    let artist = query.artist.split([',', ';']).next().unwrap_or("").trim();
    let words = format!("{} {}", query.title, artist);
    let headers = [
        ("User-Agent", BROWSER_AGENT),
        ("Accept", "application/json"),
    ];
    let Some(resp) = request(http, "Genius", SEARCH, &[("q", &words)], &headers, &[]).await? else {
        return Ok(Vec::new());
    };
    let search: serde_json::Value = resp.json().await.map_err(|e| format!("Genius: {}", e))?;
    let Some(url) = song_url(&search, query) else {
        return Ok(Vec::new());
    };
    if !url.starts_with("https://genius.com/") {
        return Ok(Vec::new());
    }
    let page = request(
        http,
        "Genius",
        &url,
        &[],
        &[("User-Agent", BROWSER_AGENT)],
        &[],
    )
    .await?;
    let Some(page) = page else {
        return Ok(Vec::new());
    };
    let html = page.text().await.map_err(|e| format!("Genius: {}", e))?;
    Ok(page_lyrics(&html)
        .map(|text| LyricsCandidate {
            provider: "Genius",
            title: query.title.clone(),
            artist: query.artist.clone(),
            album: None,
            duration_secs: None,
            sync: LyricsSync::Plain,
            text,
        })
        .into_iter()
        .collect())
}

/// What `fill_masked_words` sees of a line's text: the word runs, tags aside.
fn word_regex() -> Option<Regex> {
    // LRC tags `[00:01.00]` and `<00:01.00>` pass through; a word is letters, digits, `'` and `*`
    Regex::new(r"\[[^\]]*\]|<[^>]*>|[\p{L}\p{N}'’*]+").ok()
}

fn normalized(word: &str) -> String {
    word.replace('’', "'")
        .chars()
        .flat_map(char::to_lowercase)
        .collect()
}

/// True if `word` (maybe with `*` for hidden letters) can be the uncensored `full`.
fn mask_matches(word: &str, full: &str) -> bool {
    let (word, full) = (normalized(word), normalized(full));
    let mut pattern = String::from("^");
    let mut stars = false;
    for c in word.chars() {
        if c == '*' {
            if !stars {
                pattern.push_str(r"[\p{L}\p{N}']+");
            }
            stars = true;
        } else {
            stars = false;
            pattern.push_str(&regex::escape(&c.to_string()));
        }
    }
    pattern.push('$');
    Regex::new(&pattern).is_ok_and(|re| re.is_match(&full))
}

fn words_of<'a>(line: &'a str, re: &Regex) -> Vec<&'a str> {
    re.find_iter(line)
        .map(|m| m.as_str())
        .filter(|w| !w.starts_with(['[', '<']))
        .collect()
}

/// The Genius line that `masked` (a line holding words like `f***`) is, if one
/// agrees word for word with the unmasked words and fits the masked ones.
fn find_uncensored<'a>(masked: &[&str], genius: &'a [Vec<&'a str>]) -> Option<&'a Vec<&'a str>> {
    genius.iter().find(|candidate| {
        candidate.len() == masked.len()
            && masked.iter().zip(candidate.iter()).all(|(m, g)| {
                if m.contains('*') {
                    mask_matches(m, g)
                } else {
                    normalized(m) == normalized(g)
                }
            })
    })
}

/// The lyrics with every masked word (`f***`, `s**t`, `****`) replaced by the
/// word Genius has in the same place. Times are kept. `None` if nothing changed.
pub fn fill_masked_words(lyrics: &str, genius: &str) -> Option<String> {
    if !lyrics.contains('*') {
        return None;
    }
    let re = word_regex()?;
    let genius_lines: Vec<Vec<&str>> = genius
        .lines()
        .map(|l| words_of(l, &re))
        .filter(|w| !w.is_empty())
        .collect();
    let mut changed = false;
    let mut out = Vec::new();
    for line in lyrics.lines() {
        let words = words_of(line, &re);
        let uncensored = words
            .iter()
            .any(|w| w.contains('*'))
            .then(|| find_uncensored(&words, &genius_lines))
            .flatten();
        let Some(uncensored) = uncensored else {
            out.push(line.to_string());
            continue;
        };
        let mut index = 0;
        let filled = re.replace_all(line, |m: &regex::Captures| {
            let found = m[0].to_string();
            if found.starts_with(['[', '<']) {
                return found;
            }
            index += 1;
            if found.contains('*') {
                changed = true;
                uncensored[index - 1].to_string()
            } else {
                found
            }
        });
        out.push(filled.into_owned());
    }
    changed.then(|| {
        let mut text = out.join("\n");
        if lyrics.ends_with('\n') {
            text.push('\n');
        }
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<html><div data-lyrics-container="true" class="x"><div data-exclude-from-selection="true" class="h"><div>12 Contributors</div><button>Translations</button></div>[Verse 1]<br/>I&#x27;ve been <a href="/1"><span>fucking</span></a> tryna call<br/>Oh<br/><br/>[Chorus]<br/>Shit &amp; stuff</div><div data-lyrics-container="true"></div><div data-lyrics-container="true">Last line<br/></div><p>after</p></html>"#;

    #[test]
    fn page_text_is_taken_from_the_lyrics_containers() {
        assert_eq!(
            page_lyrics(PAGE).unwrap(),
            "I've been fucking tryna call\nOh\n\nShit & stuff\nLast line"
        );
        assert_eq!(page_lyrics("<html>no lyrics</html>"), None);
    }

    #[test]
    fn the_song_is_found_among_the_hits() {
        let search: serde_json::Value = serde_json::from_str(
            r#"{"response":{"sections":[{"type":"top_hit","hits":[]},{"type":"song","hits":[
                {"result":{"title":"Blinding Lights (Remix)","primary_artist_names":"The Weeknd & ROSALÍA","url":"https://genius.com/remix"}},
                {"result":{"title":"Blinding Lights","primary_artist_names":"The Weeknd","url":"https://genius.com/the-weeknd-blinding-lights-lyrics"}}]}]}}"#,
        )
        .unwrap();
        let query = LyricsQuery {
            title: "Blinding Lights".into(),
            artist: "The Weeknd, Someone".into(),
            ..Default::default()
        };
        assert_eq!(
            song_url(&search, &query).as_deref(),
            Some("https://genius.com/the-weeknd-blinding-lights-lyrics")
        );
    }

    #[test]
    fn masked_words_are_filled_from_genius() {
        let genius = "I'm fucking tired of this shit\nWhat the hell\nHey you";
        let synced = "[00:01.00]<00:01.00>I'm <00:01.50>f***ing <00:02.00>tired <00:02.20>of <00:02.40>this <00:02.60>s**t\n\
                      [00:05.00]What the ****\n\
                      [00:09.00]Hey you\n";
        let filled = fill_masked_words(synced, genius).unwrap();
        assert_eq!(
            filled,
            "[00:01.00]<00:01.00>I'm <00:01.50>fucking <00:02.00>tired <00:02.20>of <00:02.40>this <00:02.60>shit\n\
             [00:05.00]What the hell\n\
             [00:09.00]Hey you\n"
        );
        // Nothing masked, or nothing to fill from
        assert_eq!(fill_masked_words("plain words", genius), None);
        assert_eq!(fill_masked_words("Totally f*** different", genius), None);
    }
}
