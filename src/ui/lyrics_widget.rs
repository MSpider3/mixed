use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthChar;

use crate::data::lyrics::{LyricsData, WordTimestamp};
use crate::ui::theme::{C_ACCENT, C_DIM, C_INACTIVE};

/// Centers a single-span text within a given width, padding left and right with spaces.
/// This ensures every cell across the width is explicitly drawn, eliminating ghosting/bleeding.
fn center_pad(text: &str, width: usize) -> String {
    let visual_width = unicode_width::UnicodeWidthStr::width(text);
    if visual_width >= width {
        text.to_string()
    } else {
        let left_pad = (width - visual_width) / 2;
        let right_pad = width.saturating_sub(left_pad + visual_width);
        format!("{}{}{}", " ".repeat(left_pad), text, " ".repeat(right_pad))
    }
}

/// Gaps between lines longer than this show the instrumental indicator.
pub const GAP_SECS: f64 = 5.0;
/// A word or syllable fills over the time to the next one, within these bounds.
const MIN_TOKEN_SECS: f64 = 0.05;
const MAX_TOKEN_SECS: f64 = 1.2;
const GAP_DOTS: usize = 3;

type Cell = (char, Style);

/// What the lyrics are doing at a moment of the track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus {
    /// Nothing is sung yet and no long gap: the first line is coming up.
    Before,
    /// This line is being sung.
    Line(usize),
    /// Instrumental gap, `progress` 0..1 through it. It replaces the empty timed line
    /// `index`, or sits before line `index` when `replaces` is false.
    Gap {
        index: usize,
        replaces: bool,
        progress: f64,
    },
}

/// Seconds a word or syllable takes to sing: until the next timestamp, capped.
fn token_secs(words: &[WordTimestamp], i: usize, next_line: Option<f64>) -> f64 {
    let start = words[i].time_secs;
    let end = words
        .get(i + 1)
        .map(|w| w.time_secs)
        .or(next_line)
        .unwrap_or(start + MAX_TOKEN_SECS);
    (end - start).clamp(MIN_TOKEN_SECS, MAX_TOKEN_SECS)
}

/// How far a word that starts at `start` and takes `secs` is sung at `t`, 0..1.
pub fn sung_fraction(t: f64, start: f64, secs: f64) -> f64 {
    ((t - start) / secs).clamp(0.0, 1.0)
}

/// Splits `word` into its sung and unsung part by characters. Trailing spaces
/// count as sung only when the whole word is.
pub fn split_sung(word: &str, fraction: f64) -> (&str, &str) {
    let core = word.trim_end().chars().count();
    let sung = if fraction >= 1.0 {
        word.chars().count()
    } else {
        ((fraction.max(0.0) * core as f64).round() as usize).min(core)
    };
    split_chars(word, sung)
}

fn split_chars(word: &str, chars: usize) -> (&str, &str) {
    let at = word
        .char_indices()
        .nth(chars)
        .map_or(word.len(), |(i, _)| i);
    word.split_at(at)
}

/// Characters of a word sung at `t`. A word timed by syllable fills syllable after
/// syllable, each over the time to the next one, so it moves on without a jump.
fn sung_chars(word: &WordTimestamp, t: f64, word_secs: f64, word_end: f64) -> usize {
    if word.parts.is_empty() {
        let (sung, _) = split_sung(&word.word, sung_fraction(t, word.time_secs, word_secs));
        return sung.chars().count();
    }
    let mut total = 0.0;
    for (k, &(start, chars)) in word.parts.iter().enumerate() {
        let end = word.parts.get(k + 1).map_or(word_end, |p| p.0);
        let secs = (end - start).clamp(MIN_TOKEN_SECS, MAX_TOKEN_SECS);
        total += sung_fraction(t, start, secs) * chars as f64;
    }
    let whole: usize = word.parts.iter().map(|p| p.1).sum();
    match (total.round() as usize).min(whole) {
        n if n >= whole => word.word.chars().count(),
        n => n,
    }
}

/// When the singing of a line ends: the last word, or an estimate from the text length.
fn line_end(lyrics: &LyricsData, idx: usize) -> f64 {
    let next = lyrics.lines.get(idx + 1).map(|l| l.time_secs);
    let words = lyrics
        .word_timestamps
        .get(idx)
        .map_or(&[][..], Vec::as_slice);
    let end = match words.last() {
        Some(last) => last.time_secs + token_secs(words, words.len() - 1, next),
        None => {
            let chars = lyrics.lines[idx].text.trim().chars().count() as f64;
            lyrics.lines[idx].time_secs + (1.0 + chars * 0.06).clamp(2.0, 6.0)
        }
    };
    next.map_or(end, |n| end.min(n))
}

/// What is happening at time `t` (seconds, offset already applied).
pub fn focus_at(lyrics: &LyricsData, t: f64) -> Focus {
    let Some(first) = lyrics.lines.first() else {
        return Focus::Before;
    };
    if t < first.time_secs {
        return if first.time_secs > GAP_SECS {
            Focus::Gap {
                index: 0,
                replaces: false,
                progress: (t / first.time_secs).clamp(0.0, 1.0),
            }
        } else {
            Focus::Before
        };
    }
    let idx = lyrics.find_active_line(t);
    let start = lyrics.lines[idx].time_secs;
    let next = lyrics.lines.get(idx + 1).map(|l| l.time_secs);
    if lyrics.lines[idx].text.trim().is_empty() {
        let span = next.map_or(GAP_SECS, |n| n - start).max(0.001);
        return Focus::Gap {
            index: idx,
            replaces: true,
            progress: ((t - start) / span).clamp(0.0, 1.0),
        };
    }
    if let Some(n) = next {
        let end = line_end(lyrics, idx);
        if t >= end && n - end > GAP_SECS {
            return Focus::Gap {
                index: idx + 1,
                replaces: false,
                progress: ((t - end) / (n - end)).clamp(0.0, 1.0),
            };
        }
    }
    Focus::Line(idx)
}

fn sung_style() -> Style {
    Style::default().fg(C_ACCENT).add_modifier(Modifier::BOLD)
}

fn unsung_style() -> Style {
    Style::default().fg(C_DIM).add_modifier(Modifier::BOLD)
}

/// Style of a line `level` steps from the active one: dimmer the further it is.
fn level_style(level: usize) -> Style {
    match level {
        0 | 1 => Style::default().fg(C_DIM),
        _ => Style::default().fg(C_INACTIVE),
    }
}

fn styled(text: &str, style: Style) -> Vec<Cell> {
    text.chars().map(|c| (c, style)).collect()
}

fn cells_width(cells: &[Cell]) -> usize {
    cells.iter().map(|(c, _)| c.width().unwrap_or(0)).sum()
}

/// The cells of the line being sung: sung part in the accent, the rest dimmed.
fn active_cells(lyrics: &LyricsData, idx: usize, t: f64) -> Vec<Cell> {
    let words = lyrics
        .word_timestamps
        .get(idx)
        .map_or(&[][..], Vec::as_slice);
    if words.is_empty() {
        return styled(lyrics.lines[idx].text.trim(), sung_style());
    }
    let next = lyrics.lines.get(idx + 1).map(|l| l.time_secs);
    let mut cells = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let secs = token_secs(words, i, next);
        let end = words.get(i + 1).map(|w| w.time_secs).or(next);
        let sung_count = sung_chars(word, t, secs, end.unwrap_or(word.time_secs + secs));
        let (sung, unsung) = split_chars(&word.word, sung_count);
        cells.extend(styled(sung, sung_style()));
        cells.extend(styled(unsung, unsung_style()));
    }
    cells
}

/// "♪ ● ● ○": one more dot filled for each third of the gap.
fn gap_cells(progress: f64) -> Vec<Cell> {
    let lit = ((progress * GAP_DOTS as f64).floor() as usize).min(GAP_DOTS);
    let mut cells = styled("♪", sung_style());
    for dot in 0..GAP_DOTS {
        cells.push((' ', Style::default()));
        cells.push(if dot < lit {
            ('●', sung_style())
        } else {
            ('○', unsung_style())
        });
    }
    cells
}

/// Breaks cells into rows of at most `width` columns at spaces (and inside words
/// longer than a row). Spaces at the edges of a row are dropped.
fn wrap(cells: &[Cell], width: usize) -> Vec<Vec<Cell>> {
    let width = width.max(1);
    // (spaces before, word) pieces; a word wider than a row is cut into chunks
    let mut pieces: Vec<(Vec<Cell>, Vec<Cell>)> = Vec::new();
    let mut i = 0;
    while i < cells.len() {
        let space_start = i;
        while i < cells.len() && cells[i].0 == ' ' {
            i += 1;
        }
        let word_start = i;
        while i < cells.len() && cells[i].0 != ' ' {
            i += 1;
        }
        let mut spaces = cells[space_start..word_start].to_vec();
        let mut chunk: Vec<Cell> = Vec::new();
        for cell in &cells[word_start..i] {
            let w = cell.0.width().unwrap_or(0);
            if cells_width(&chunk) + w > width && !chunk.is_empty() {
                pieces.push((std::mem::take(&mut spaces), std::mem::take(&mut chunk)));
            }
            chunk.push(*cell);
        }
        if !chunk.is_empty() {
            pieces.push((spaces, chunk));
        }
    }

    let mut rows: Vec<Vec<Cell>> = Vec::new();
    let mut row: Vec<Cell> = Vec::new();
    for (spaces, word) in pieces {
        let needed = cells_width(&spaces) + cells_width(&word);
        if row.is_empty() {
            row = word;
        } else if cells_width(&row) + needed <= width {
            row.extend(spaces);
            row.extend(word);
        } else {
            rows.push(std::mem::replace(&mut row, word));
        }
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

/// A row centred in `width` columns, as spans that cover every column.
fn centred_line(row: &[Cell], width: usize) -> Line<'static> {
    let used = cells_width(row);
    let left = width.saturating_sub(used) / 2;
    let right = width.saturating_sub(used + left);
    let mut spans = vec![Span::raw(" ".repeat(left))];
    let mut text = String::new();
    let mut style = Style::default();
    for (c, s) in row {
        if *s != style && !text.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut text), style));
        }
        style = *s;
        text.push(*c);
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, style));
    }
    spans.push(Span::raw(" ".repeat(right)));
    Line::from(spans)
}

enum Slot {
    Line(usize),
    Gap(f64),
}

/// The rows of the view: the active line (or gap indicator) centred vertically, the
/// lines around it dimmer the further they are. Always `height` lines of `width` columns.
pub fn build_view(lyrics: &LyricsData, t: f64, width: usize, height: usize) -> Vec<Line<'static>> {
    let mut slots: Vec<Slot> = (0..lyrics.lines.len()).map(Slot::Line).collect();
    let active = match focus_at(lyrics, t) {
        Focus::Line(i) => Some(i),
        Focus::Gap {
            index,
            replaces: true,
            progress,
        } => {
            slots[index] = Slot::Gap(progress);
            Some(index)
        }
        Focus::Gap {
            index, progress, ..
        } => {
            slots.insert(index, Slot::Gap(progress));
            Some(index)
        }
        Focus::Before => None,
    };
    let anchor = active.unwrap_or(0);

    // Every slot has at least one row, so `height` slots each way are enough
    let first = anchor.saturating_sub(height);
    let last = (anchor + height + 1).min(slots.len());
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    let (mut block_start, mut block_len) = (0, 1);
    for (pos, slot) in slots.iter().enumerate().take(last).skip(first) {
        let level = match active {
            Some(a) => pos.abs_diff(a),
            None => 1 + pos,
        };
        let cells = match slot {
            Slot::Gap(progress) => gap_cells(*progress),
            Slot::Line(i) if active == Some(pos) => active_cells(lyrics, *i, t),
            Slot::Line(i) => styled(lyrics.lines[*i].text.trim(), level_style(level)),
        };
        let wrapped = wrap(&cells, width);
        if pos == anchor {
            block_start = rows.len();
            block_len = wrapped.len();
        }
        rows.extend(wrapped);
    }

    // Row shown at the top so that the middle of the active block is mid-screen
    let top = (2 * block_start as isize + block_len as isize - height as isize).div_euclid(2);
    (0..height as isize)
        .map(|r| {
            let row = usize::try_from(top + r).ok().and_then(|i| rows.get(i));
            centred_line(row.map_or(&[][..], Vec::as_slice), width)
        })
        .collect()
}

/// Render synced lyrics: word by word when they have word timing, else line by line.
pub fn render_synced_lyrics(f: &mut Frame, area: Rect, lyrics: &LyricsData, t: f64) {
    if area.height == 0 || area.width == 0 || lyrics.lines.is_empty() {
        return;
    }
    let view = build_view(lyrics, t, area.width as usize, area.height as usize);
    f.render_widget(Paragraph::new(view), area);
}

/// Render untimed lyrics with full line width padding.
pub fn render_untimed_lyrics(f: &mut Frame, area: Rect, lines: &[String], scroll: u16) {
    if area.height == 0 || area.width == 0 || lines.is_empty() {
        return;
    }

    let width = area.width as usize;
    let start = (scroll as usize).min(lines.len());
    let end = (start + area.height as usize).min(lines.len());
    let mut display = Vec::with_capacity(area.height as usize);

    if start < end {
        for line in &lines[start..end] {
            let padded = center_pad(line.trim(), width);
            display.push(Line::from(Span::styled(
                padded,
                Style::default().fg(Color::Reset),
            )));
        }
    }

    while display.len() < area.height as usize {
        display.push(Line::from(Span::raw(" ".repeat(width))));
    }

    let widget = Paragraph::new(display);
    f.render_widget(widget, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::lyrics::parse_lrc_content;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    const WORD_LRC: &str = "[00:01.00]<00:01.00>Hel<00:01.40>lo <00:02.00>wide <00:02.60>world\n\
[00:04.00]second line here\n\
[00:07.00]\n\
[00:09.00]after the gap\n\
[00:12.00]last line";
    const LINE_LRC: &str =
        "[00:01.00]first line\n[00:03.00]second line\n[00:05.00]third line\n[00:20.00]far away";

    fn text_of(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn render(lrc: &str, t: f64, width: u16, height: u16) -> Vec<String> {
        let data = parse_lrc_content(lrc).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| render_synced_lyrics(f, f.area(), &data, t))
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn split_sung_cuts_by_characters() {
        assert_eq!(split_sung("Hello ", 0.0), ("", "Hello "));
        assert_eq!(split_sung("Hello ", 0.4), ("He", "llo "));
        assert_eq!(split_sung("Hello ", 1.0), ("Hello ", ""));
        assert_eq!(split_sung("नमस्ते", 0.5).0.chars().count(), 3);
        assert_eq!(split_sung("", 0.5), ("", ""));
    }

    #[test]
    fn fraction_is_capped_by_the_token_length() {
        let words = vec![
            WordTimestamp {
                time_secs: 1.0,
                word: "a".into(),
                parts: vec![],
            },
            WordTimestamp {
                time_secs: 9.0,
                word: "b".into(),
                parts: vec![],
            },
        ];
        // The 8 s to the next word is capped to MAX_TOKEN_SECS
        let secs = token_secs(&words, 0, None);
        assert_eq!(secs, MAX_TOKEN_SECS);
        assert!((sung_fraction(1.0 + MAX_TOKEN_SECS / 2.0, 1.0, secs) - 0.5).abs() < 1e-9);
        assert_eq!(sung_fraction(0.0, 1.0, secs), 0.0);
    }

    #[test]
    fn syllables_fill_without_a_jump() {
        let data = parse_lrc_content(WORD_LRC).unwrap();
        let sung = |t: f64| {
            active_cells(&data, 0, t)
                .iter()
                .filter(|(_, s)| *s == sung_style())
                .count()
        };
        assert_eq!(
            data.word_timestamps[0][0].parts.len(),
            2,
            "syllables are kept"
        );
        assert_eq!(sung(1.39), 3, "'Hel' done, 'lo' not begun");
        assert_eq!(sung(1.41), 3);
        // Over the whole word the count never goes back and grows one letter at a time
        let counts: Vec<usize> = (0..120).map(|i| sung(0.9 + i as f64 * 0.01)).collect();
        assert!(
            counts.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] <= 2),
            "{counts:?}"
        );
        assert!(*counts.last().unwrap() >= 6, "Hello is sung");
    }

    #[test]
    fn focus_finds_lines_and_gaps() {
        let data = parse_lrc_content(WORD_LRC).unwrap();
        assert_eq!(focus_at(&data, 0.5), Focus::Before);
        assert_eq!(focus_at(&data, 2.0), Focus::Line(0));
        assert_eq!(focus_at(&data, 4.5), Focus::Line(1));
        // The empty timed line [00:07.00] is a gap of its own
        assert!(matches!(
            focus_at(&data, 8.0),
            Focus::Gap {
                index: 2,
                replaces: true,
                ..
            }
        ));
        assert_eq!(focus_at(&data, 9.5), Focus::Line(3));
    }

    #[test]
    fn long_gap_between_lines_is_detected_and_progresses() {
        let data = parse_lrc_content(LINE_LRC).unwrap();
        assert_eq!(focus_at(&data, 5.5), Focus::Line(2));
        let Focus::Gap {
            index,
            replaces,
            progress,
        } = focus_at(&data, 12.0)
        else {
            panic!("expected a gap");
        };
        assert_eq!((index, replaces), (3, false));
        assert!(progress > 0.3 && progress < 0.8, "progress {progress}");
        // Intro longer than the threshold also counts
        let intro = parse_lrc_content("[00:10.00]late start").unwrap();
        assert!(matches!(focus_at(&intro, 2.0), Focus::Gap { index: 0, .. }));
    }

    #[test]
    fn gap_dots_fill_with_progress() {
        let dots = |p| -> String { gap_cells(p).iter().map(|c| c.0).collect() };
        assert_eq!(dots(0.0), "♪ ○ ○ ○");
        assert_eq!(dots(0.5), "♪ ● ○ ○");
        assert_eq!(dots(1.0), "♪ ● ● ●");
    }

    #[test]
    fn view_has_fixed_size_and_centres_the_active_line() {
        let data = parse_lrc_content(LINE_LRC).unwrap();
        let view = build_view(&data, 3.5, 30, 5);
        assert_eq!(view.len(), 5);
        assert!(view.iter().all(|l| cells_width(
            &l.spans
                .iter()
                .flat_map(|s| styled(&s.content, s.style))
                .collect::<Vec<_>>()
        ) == 30));
        assert!(text_of(&view[2]).contains("second line"));
        assert!(text_of(&view[1]).contains("first line"));
        assert!(text_of(&view[3]).contains("third line"));
    }

    #[test]
    fn long_lines_wrap_and_stay_centred() {
        let data =
            parse_lrc_content("[00:01.00]one two three four five six seven\n[00:03.00]x").unwrap();
        let view = build_view(&data, 1.5, 12, 5);
        let rows: Vec<String> = view.iter().map(text_of).collect();
        assert!(
            rows.iter().filter(|r| r.trim() != "").count() >= 3,
            "{rows:?}"
        );
        assert!(rows
            .iter()
            .all(|r| unicode_width::UnicodeWidthStr::width(r.as_str()) == 12));
    }

    #[test]
    fn no_stale_highlight_in_a_gap() {
        let data = parse_lrc_content(LINE_LRC).unwrap();
        let view = build_view(&data, 12.0, 30, 3);
        let accent_rows: Vec<String> = view
            .iter()
            .filter(|l| l.spans.iter().any(|s| s.style.fg == Some(C_ACCENT)))
            .map(text_of)
            .collect();
        assert_eq!(accent_rows.len(), 1);
        assert!(accent_rows[0].contains('♪'), "{accent_rows:?}");
    }

    #[test]
    fn tiny_areas_do_not_panic() {
        let data = parse_lrc_content(WORD_LRC).unwrap();
        for (w, h) in [(1, 1), (3, 2), (80, 1), (5, 40)] {
            let _ = build_view(&data, 2.0, w, h);
        }
    }

    #[test]
    fn rendered_excerpts() {
        for (name, lrc, t) in [
            ("word 1.7s", WORD_LRC, 1.7),
            ("word 2.3s", WORD_LRC, 2.3),
            ("word gap 8s", WORD_LRC, 8.0),
            ("line 3.5s", LINE_LRC, 3.5),
            ("line gap 12s", LINE_LRC, 12.0),
        ] {
            let rows = render(lrc, t, 36, 5);
            let mask: String = build_view(&parse_lrc_content(lrc).unwrap(), t, 36, 5)
                .iter()
                .flat_map(|l| l.spans.iter())
                .filter(|sp| sp.style == sung_style() || sp.style == unsung_style())
                .map(|sp| {
                    let c = if sp.style == sung_style() { 'S' } else { 'u' };
                    c.to_string().repeat(sp.content.chars().count())
                })
                .collect();
            println!(
                "--- {name}  [S sung accent, u upcoming dim: {mask}]\n{}",
                rows.join("\n")
            );
            assert!(rows.iter().any(|r| !r.is_empty()));
        }
    }

    #[test]
    fn test_render_untimed_lyrics_extreme_scroll_no_panic() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let lines = vec![
            "Line 1".to_string(),
            "Line 2".to_string(),
            "Line 3".to_string(),
        ];
        for scroll in [0, 1, 2, 3, 4, 100, u16::MAX] {
            terminal
                .draw(|f| {
                    render_untimed_lyrics(f, f.area(), &lines, scroll);
                })
                .unwrap();
        }
    }
}
