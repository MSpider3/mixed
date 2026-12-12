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

/// LRC tags: `[00:01.00]` at line starts, `<00:01.00>` before words or syllables.
fn tag_regex() -> Option<Regex> {
    Regex::new(r"\[[^\]]*\]|<[^>]*>").ok()
}

/// A word: letters, digits, `'` and the `*` of masked letters.
fn word_regex() -> Option<Regex> {
    Regex::new(r"[\p{L}\p{N}'’*]+").ok()
}

fn normalized(word: &str) -> String {
    word.replace('’', "'")
        .chars()
        .flat_map(char::to_lowercase)
        .collect()
}

/// True if `word`, where each run of `*` hides one or more letters, can be `full`.
fn mask_matches(word: &str, full: &str) -> bool {
    fn fits(mask: &[char], full: &[char]) -> bool {
        match mask.split_first() {
            None => full.is_empty(),
            Some(('*', _)) => {
                let rest = &mask[mask.iter().take_while(|&&c| c == '*').count()..];
                (1..=full.len()).any(|n| fits(rest, &full[n..]))
            }
            Some((c, rest)) => full.first() == Some(c) && fits(rest, &full[1..]),
        }
    }
    let mask: Vec<char> = normalized(word).chars().collect();
    let full: Vec<char> = normalized(full).chars().collect();
    !full.contains(&'*') && fits(&mask, &full)
}

/// A lyrics word agrees with a Genius word: equal, or a mask that fits it.
fn agrees(word: &str, genius: &str) -> bool {
    if word.contains('*') {
        mask_matches(word, genius)
    } else {
        normalized(word) == normalized(genius)
    }
}

/// The Genius word hidden by the masked `words[i]`: the one that fits the mask where the
/// most neighbouring words agree, in a row on either side. At least two neighbours must
/// agree (every other word of a shorter line), and places that agree as well but give
/// another word make it unsure: `None` then.
fn uncensor<'g>(words: &[&str], i: usize, genius: &[&'g str]) -> Option<&'g str> {
    let needed = (words.len() - 1).min(2);
    let mut best: Option<(usize, &str)> = None;
    let mut unsure = false;
    for (j, &candidate) in genius.iter().enumerate() {
        if !mask_matches(words[i], candidate) {
            continue;
        }
        let left = (1..=i.min(j))
            .take_while(|&d| agrees(words[i - d], genius[j - d]))
            .count();
        let right = (1..)
            .take_while(|&d| {
                i + d < words.len() && j + d < genius.len() && agrees(words[i + d], genius[j + d])
            })
            .count();
        let score = left + right;
        match best {
            Some((top, word)) if score == top => {
                unsure |= normalized(word) != normalized(candidate);
            }
            Some((top, _)) if score < top => {}
            _ => {
                best = Some((score, candidate));
                unsure = false;
            }
        }
    }
    best.filter(|&(score, _)| score >= needed.max(1) && !unsure)
        .map(|(_, word)| word)
}

/// `word` with the case of the masked word it replaces (`F**k` → `Fuck`).
fn with_case_of(word: &str, masked: &str) -> String {
    let upper = masked.chars().next().is_some_and(char::is_uppercase);
    let mut chars = word.chars();
    match chars.next() {
        Some(first) if upper => first.to_uppercase().chain(chars).collect(),
        _ => word.to_string(),
    }
}

/// One line with its masked words filled, or `None` if none could be.
fn fill_line(line: &str, genius: &[&str], re: &Regexes) -> Option<String> {
    // Words as sung: a word split into timed syllables is joined again
    let plain = re.tags.replace_all(line, "");
    let words: Vec<&str> = re.words.find_iter(&plain).map(|m| m.as_str()).collect();
    let masked: Vec<usize> = (0..words.len())
        .filter(|&i| words[i].contains('*'))
        .collect();
    // The line's own masked tokens must be whole words: a mask split by a tag, or
    // only part of a word (`<..>mother<..>f***ing`), is left alone
    let is_masked =
        |m: &regex::Match| !m.as_str().starts_with(['[', '<']) && m.as_str().contains('*');
    let tokens = re
        .both
        .find_iter(line)
        .filter(is_masked)
        .map(|m| m.as_str());
    if !tokens.eq(masked.iter().map(|&i| words[i])) {
        return None;
    }
    let mut fills = masked
        .iter()
        .map(|&i| uncensor(&words, i, genius).map(|w| with_case_of(w, words[i])));
    let mut changed = false;
    let out = re.both.replace_all(line, |c: &regex::Captures| {
        let found = &c[0];
        if found.starts_with(['[', '<']) || !found.contains('*') {
            return found.to_string();
        }
        match fills.next().flatten() {
            Some(word) => {
                changed = true;
                word
            }
            None => found.to_string(),
        }
    });
    changed.then(|| out.into_owned())
}

struct Regexes {
    tags: Regex,
    words: Regex,
    /// Tags or words, in the order they come
    both: Regex,
}

/// The lyrics with every masked word (`f***`, `s**t`, `****`) replaced by the
/// word Genius has in the same place. Times are kept. `None` if nothing changed.
pub fn fill_masked_words(lyrics: &str, genius: &str) -> Option<String> {
    if !lyrics.contains('*') {
        return None;
    }
    let (tags, words) = (tag_regex()?, word_regex()?);
    let both = Regex::new(&format!("{}|{}", tags.as_str(), words.as_str())).ok()?;
    let re = Regexes { tags, words, both };
    // Section names such as [Chorus] are not sung
    let genius = re.tags.replace_all(genius, "");
    let genius_words: Vec<&str> = re.words.find_iter(&genius).map(|m| m.as_str()).collect();
    let mut changed = false;
    let out: Vec<String> = lyrics
        .lines()
        .map(|line| {
            let filled = line
                .contains('*')
                .then(|| fill_line(line, &genius_words, &re))
                .flatten();
            changed |= filled.is_some();
            filled.unwrap_or_else(|| line.to_string())
        })
        .collect();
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

    #[test]
    fn masked_words_are_found_by_their_neighbours() {
        let genius = "[Verse 1]\nFinesse a nigga with some counterfeits\n\
                      And I'm like, \"Fuck you!\" Ooh, ooh, ooh\n'99, nigga\nWho that nigga thinkin'";
        // Syllables split by times, and a Genius line with other ad-libs
        let synced = "[00:11.32]<00:11.32>Fin<00:11.60>esse <00:11.79>a <00:11.98>**** <00:12.36>with <00:12.58>some\n\
                      [00:11.78]<00:11.78>And <00:11.96>I'm <00:12.14>Like  <00:12.59>\"F**k <00:12.82>you \" <00:13.45>(Ooo)\n\
                      [00:08.99]'99, ****\n";
        assert_eq!(
            fill_masked_words(synced, genius).unwrap(),
            "[00:11.32]<00:11.32>Fin<00:11.60>esse <00:11.79>a <00:11.98>nigga <00:12.36>with <00:12.58>some\n\
             [00:11.78]<00:11.78>And <00:11.96>I'm <00:12.14>Like  <00:12.59>\"Fuck <00:12.82>you \" <00:13.45>(Ooo)\n\
             [00:08.99]'99, nigga\n"
        );
    }

    #[test]
    fn a_masked_part_of_a_timed_word_is_left_alone() {
        assert_eq!(
            fill_masked_words(
                "<00:01.00>mother<00:01.40>f***ing <00:01.80>day",
                "motherfucking day"
            ),
            None
        );
    }

    #[test]
    fn unsure_masks_stay_masked() {
        // The same neighbours give two different words: left as it was
        let genius = "Get the fuck out\nGet the hell out";
        assert_eq!(fill_masked_words("Get the **** out", genius), None);
        // One agreeing neighbour is not enough in a longer line
        assert_eq!(
            fill_masked_words("Totally the **** here", "and the hell now"),
            None
        );
        // A mask split by a syllable time is left alone
        assert_eq!(
            fill_masked_words("<00:01.00>f*<00:01.20>*k you", "fuck you"),
            None
        );
        assert!(
            mask_matches("s**t", "Shit")
                && !mask_matches("s**t", "st")
                && !mask_matches("f***", "fuck*")
        );
    }
}
