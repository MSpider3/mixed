use crossterm::event::{self, KeyCode, KeyEventKind, MouseButton, MouseEventKind};

use crate::app::{ActivePanel, App};

/// Handle a crossterm key event. Returns true if the app should quit.
pub fn handle_key(app: &mut App, mut key: event::KeyEvent) -> bool {
    // Ignore release events to prevent double processing
    if key.kind == KeyEventKind::Release {
        return false;
    }

    // Some terminals report Shift+s as 's' plus the Shift modifier: that is 'S'
    if let KeyCode::Char(c) = key.code {
        let only_shift = key.modifiers & !event::KeyModifiers::SHIFT == event::KeyModifiers::NONE;
        if c.is_ascii_lowercase()
            && key.modifiers.contains(event::KeyModifiers::SHIFT)
            && only_shift
        {
            key.code = KeyCode::Char(c.to_ascii_uppercase());
        }
    }

    // The help filter only lives while Help is shown
    if app.active_panel != ActivePanel::Help {
        app.help_filtering = false;
    }

    // Explicit Ctrl+C global quit
    if key.modifiers.contains(event::KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return true;
    }

    // First stage: Source switching (Ctrl+1..4 or Alt+1..4).
    // Checked before loading guard and search input so switching works anywhere
    // and digits are never typed into search boxes or directory input.
    let is_ctrl = key.modifiers.contains(event::KeyModifiers::CONTROL);
    let is_alt = key.modifiers.contains(event::KeyModifiers::ALT);
    if is_ctrl || is_alt {
        let target_tab = match key.code {
            KeyCode::Char('1') => Some(crate::app::SourceTab::Local),
            KeyCode::Char('2') => Some(crate::app::SourceTab::Spotify),
            KeyCode::Char('3') => Some(crate::app::SourceTab::YouTube),
            KeyCode::Char('4') => Some(crate::app::SourceTab::Unified),
            _ => None,
        };
        if let Some(tab) = target_tab {
            app.switch_source(tab);
            return false;
        }
    }

    // Loading guard: while the audio engine is initializing on a background thread,
    // only allow safe keys (quit, navigation, search panel). All playback-related
    // keys are silently swallowed — no panic, no queuing.
    if app.player_loading && !app.awaiting_dir_input && !app.searching {
        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Tab => app.next_panel(),
            KeyCode::BackTab => app.prev_panel(),
            KeyCode::F(2) => app.active_panel = ActivePanel::Queue,
            KeyCode::F(3) if app.source != crate::app::SourceTab::Unified => {
                app.active_panel = ActivePanel::Library;
            }
            KeyCode::F(5) if app.source != crate::app::SourceTab::Unified => {
                app.active_panel = ActivePanel::Search;
                app.searching = true;
                app.search_query.clear();
            }
            KeyCode::F(6) => app.active_panel = ActivePanel::Help,
            _ => {} // swallow all other keys silently
        }
        app.refresh_needed = true;
        return false;
    }

    // In the search view Tab shows the next group of results
    if key.code == KeyCode::Tab && app.active_panel == ActivePanel::Search {
        app.cycle_search_scope();
        return false;
    }

    // If the user presses F2-F6 or Tab/BackTab, turn off search immediately and clean search query
    match key.code {
        KeyCode::F(2)
        | KeyCode::F(3)
        | KeyCode::F(4)
        | KeyCode::F(6)
        | KeyCode::Tab
        | KeyCode::BackTab => {
            if app.searching || app.active_panel == ActivePanel::Search {
                app.searching = false;
                app.search_query.clear();
            }
        }
        KeyCode::F(5)
            if app.source != crate::app::SourceTab::Unified && !app.awaiting_dir_input =>
        {
            app.active_panel = ActivePanel::Search;
            app.searching = true;
            app.search_query.clear();
        }
        _ => {}
    }

    // If in remote credentials input mode
    // (the prompt is only drawn in the Library panel, so only capture keys there)
    let login_panel = app.active_panel == ActivePanel::Library;
    if let Some(view) = app.active_source_view_mut() {
        if view.awaiting_login_input && login_panel {
            match key.code {
                KeyCode::Esc => {
                    view.awaiting_login_input = false;
                    app.refresh_needed = true;
                    return false;
                }
                KeyCode::Enter => {
                    app.remote_enqueue_selected(false, false);
                    return false;
                }
                KeyCode::Backspace => {
                    view.login_input.pop();
                    app.refresh_needed = true;
                    return false;
                }
                KeyCode::Char(c) if !key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                    view.login_input.push(c);
                    app.refresh_needed = true;
                    return false;
                }
                KeyCode::Char('u') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                    view.login_input.clear();
                    app.refresh_needed = true;
                    return false;
                }
                _ => return false,
            }
        }
    }

    // The lyrics picker of the Now Playing view takes every key while it is open
    if app.lyrics_picker.is_some() && app.active_panel == ActivePanel::NowPlaying {
        handle_lyrics_picker_key(app, key);
        return false;
    }

    // Typing the help view's filter; F-keys, Tab and the scroll keys still work
    if app.help_filtering && app.active_panel == ActivePanel::Help {
        let typed = match key.code {
            KeyCode::Esc => {
                app.help_filtering = false;
                app.help_filter.clear();
                true
            }
            KeyCode::Enter => {
                app.help_filtering = false;
                true
            }
            KeyCode::Backspace => {
                app.help_filter.pop();
                true
            }
            KeyCode::Char(c) if !is_ctrl => {
                app.help_filter.push(c);
                true
            }
            _ => false,
        };
        if typed {
            app.help_scroll = 0;
            app.refresh_needed = true;
            return false;
        }
        // Any other key (Left, Right, Delete, Insert...) must not reach the global handler
        if !matches!(
            key.code,
            KeyCode::F(_)
                | KeyCode::Tab
                | KeyCode::BackTab
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End
        ) {
            return false;
        }
    }

    // If we're in search mode, handle text input
    if app.searching {
        return handle_search_input(app, key);
    }

    // If in directory input mode (first-run config)
    if app.awaiting_dir_input {
        return handle_dir_input(app, key);
    }

    // Guard against unhandled Control key combinations firing plain character actions (e.g. Ctrl+S firing shuffle)
    if is_ctrl {
        return false;
    }

    match key.code {
        // Global quit
        KeyCode::Char('q') => return true,

        // Esc returns to Queue if in another panel
        KeyCode::Esc => {
            app.help_filter.clear();
            if app.active_panel != ActivePanel::Queue {
                app.active_panel = ActivePanel::Queue;
                app.refresh_needed = true;
            }
        }

        // View switching
        KeyCode::F(2) => app.active_panel = ActivePanel::Queue,
        KeyCode::F(3) if app.source != crate::app::SourceTab::Unified => {
            app.active_panel = ActivePanel::Library;
        }
        KeyCode::F(4) => app.active_panel = ActivePanel::NowPlaying,
        KeyCode::F(5) if app.source != crate::app::SourceTab::Unified => {
            app.active_panel = ActivePanel::Search;
            app.searching = true;
            app.search_query.clear();
        }
        KeyCode::F(6) => app.active_panel = ActivePanel::Help,

        // Tab to cycle views
        KeyCode::Tab => app.next_panel(),
        KeyCode::BackTab => app.prev_panel(),

        // Playback controls
        // Playback controls
        KeyCode::Char(' ') | KeyCode::Char('p') => {
            if !app.toggle_container_expansion() {
                app.toggle_pause();
            }
        }
        KeyCode::Char('l') | KeyCode::Right => {
            if app.active_panel == ActivePanel::Library && app.toggle_container_expansion() {
                return false;
            }
            app.skip_to_next();
        }
        KeyCode::Char('n') => app.skip_to_next(),
        KeyCode::Char('h') | KeyCode::Left => {
            if app.active_panel == ActivePanel::Library && app.navigate_folder_up() {
                return false;
            }
            app.prev_track();
        }
        KeyCode::Char('S') => {
            app.stop();
        }
        KeyCode::Char('a') => {
            let starting_position = app
                .pending_seek
                .map(|d| d.as_millis() as u64)
                .unwrap_or_else(|| app.player().map(|p| p.elapsed_ms()).unwrap_or(0));
            let target = starting_position.saturating_sub(5000);
            app.pending_seek = Some(std::time::Duration::from_millis(target));
            app.last_seek_input = Some(std::time::Instant::now());
            app.refresh_needed = true;
        }
        KeyCode::Char('d') => {
            let starting_position = app
                .pending_seek
                .map(|d| d.as_millis() as u64)
                .unwrap_or_else(|| app.player().map(|p| p.elapsed_ms()).unwrap_or(0));
            let duration = app.player().map(|p| p.duration_ms()).unwrap_or(0);
            let mut target = starting_position + 5000;
            if duration > 0 {
                target = target.min(duration);
            }
            app.pending_seek = Some(std::time::Duration::from_millis(target));
            app.last_seek_input = Some(std::time::Instant::now());
            app.refresh_needed = true;
        }
        KeyCode::Char('+') | KeyCode::Char('=') => app.volume_up(),
        KeyCode::Char('-') | KeyCode::Char('[') => app.volume_down(),
        KeyCode::Char('s') => app.toggle_shuffle(),
        KeyCode::Char('r') => {
            app.cycle_repeat();
        }
        KeyCode::Char('R') => app.start_radio(),
        KeyCode::Char('v') => app.toggle_visualizer(),
        KeyCode::Char('b') | KeyCode::Char('B') => app.search_artist_web(),
        KeyCode::Char('m') => {
            if app.active_panel == ActivePanel::NowPlaying {
                app.show_full_lyrics = !app.show_full_lyrics;
                app.lyrics_scroll = 0;
            }
        }
        KeyCode::Char('y') => {
            if app.active_panel == ActivePanel::NowPlaying {
                app.open_lyrics_picker();
            }
        }
        // Lyrics too early: delay them; too late: bring them forward
        KeyCode::Char('.') => app.adjust_lyrics_offset(100),
        KeyCode::Char(',') => app.adjust_lyrics_offset(-100),

        // Navigation
        KeyCode::Up | KeyCode::Char('k') => scroll_up(app),
        KeyCode::Down | KeyCode::Char('j') => scroll_down(app),
        KeyCode::PageUp if app.active_panel == ActivePanel::Help => {
            app.help_scroll = app
                .help_scroll
                .min(app.help_scroll_max.get())
                .saturating_sub(HELP_PAGE);
        }
        KeyCode::PageDown if app.active_panel == ActivePanel::Help => {
            app.help_scroll = (app.help_scroll + HELP_PAGE).min(app.help_scroll_max.get());
        }
        KeyCode::Home if app.active_panel == ActivePanel::Help => app.help_scroll = 0,
        KeyCode::End if app.active_panel == ActivePanel::Help => {
            app.help_scroll = app.help_scroll_max.get();
        }
        KeyCode::Enter => {
            if key.modifiers.contains(event::KeyModifiers::SHIFT) {
                handle_play_next(app);
            } else if key.modifiers.contains(event::KeyModifiers::ALT) {
                handle_enqueue_and_play(app);
            } else {
                handle_enter(app);
            }
        }
        KeyCode::Char('G') => {
            handle_enter(app);
        }
        KeyCode::Char('o') | KeyCode::Char('O') => {
            app.toggle_container_expansion();
        }
        KeyCode::Delete => handle_delete(app),
        KeyCode::Char('f') => {
            if app.active_panel == ActivePanel::Queue {
                app.playlist.move_up(app.queue_cursor);
                app.refresh_needed = true;
            }
        }
        KeyCode::Char('g') => {
            if app.active_panel == ActivePanel::Queue {
                app.playlist.move_down(app.queue_cursor);
                app.refresh_needed = true;
            }
        }
        KeyCode::Backspace => {
            if !app.navigate_folder_up() && app.active_panel == ActivePanel::Queue {
                app.clear_playlist();
            }
        }

        // Sign in to Spotify with a Client ID of your own, or to YouTube with a cookie
        KeyCode::Char('c')
            if matches!(
                app.source,
                crate::app::SourceTab::Spotify | crate::app::SourceTab::YouTube
            ) && app.active_panel == ActivePanel::Library =>
        {
            if let Some(view) = app.active_source_view_mut() {
                view.awaiting_login_input = true;
                view.login_input.clear();
            }
            app.refresh_needed = true;
        }

        // Filter the help view
        KeyCode::Char('/') if app.active_panel == ActivePanel::Help => {
            app.help_filtering = true;
            app.help_filter.clear();
        }

        // Search shortcut
        KeyCode::Char('/') if app.source != crate::app::SourceTab::Unified => {
            app.active_panel = ActivePanel::Search;
            app.searching = true;
            app.search_query.clear();
        }

        _ => {}
    }
    false
}

/// Handle a key while the lyrics picker is open.
fn handle_lyrics_picker_key(app: &mut App, key: event::KeyEvent) {
    app.refresh_needed = true;
    let Some(picker) = app.lyrics_picker.as_mut() else {
        return;
    };

    if picker.confirm_replace.is_some() {
        app.confirm_lyrics_replace(matches!(key.code, KeyCode::Char('y' | 'Y')));
        return;
    }

    if let Some(input) = picker.input.as_mut() {
        match key.code {
            KeyCode::Esc => picker.input = None,
            KeyCode::Enter => {
                let text = picker.input.take().unwrap_or_default();
                if !text.trim().is_empty() {
                    app.search_lyrics_matches(Some(text.trim().to_string()));
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                input.push(c);
            }
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Esc => app.lyrics_picker = None,
        KeyCode::Up | KeyCode::Char('k') => app.move_lyrics_cursor(false),
        KeyCode::Down | KeyCode::Char('j') => app.move_lyrics_cursor(true),
        KeyCode::Enter => app.choose_lyrics(),
        KeyCode::Char('/') => picker.input = Some(String::new()),
        _ => {}
    }
}

/// Handle text input in search mode. Returns true if app should quit.
fn handle_search_input(app: &mut App, key: event::KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.searching = false;
        }
        KeyCode::Enter => {
            app.searching = false;
            if key.modifiers.contains(event::KeyModifiers::SHIFT) {
                handle_play_next(app);
            } else if key.modifiers.contains(event::KeyModifiers::ALT) {
                handle_enqueue_and_play(app);
            } else {
                handle_enter(app);
            }
        }
        KeyCode::Backspace => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    view.search_query.pop();
                    app.remote_search_pending =
                        Some((view.search_query.clone(), std::time::Instant::now()));
                }
            } else {
                app.search_query.pop();
                app.run_search();
            }
        }
        KeyCode::Up => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    if view.search_cursor > 0 {
                        view.search_cursor -= 1;
                    }
                }
            } else if app.search_cursor > 0 {
                app.search_cursor -= 1;
            }
        }
        KeyCode::Down => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    if !view.search_results.is_empty()
                        && view.search_cursor + 1 < view.search_results.len()
                    {
                        view.search_cursor += 1;
                    }
                }
            } else if !app.search_results.is_empty()
                && app.search_cursor + 1 < app.search_results.len()
            {
                app.search_cursor += 1;
            }
        }
        KeyCode::Char(c) if !key.modifiers.contains(event::KeyModifiers::CONTROL) => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    view.search_query.push(c);
                    app.remote_search_pending =
                        Some((view.search_query.clone(), std::time::Instant::now()));
                }
            } else {
                app.search_query.push(c);
                app.run_search();
            }
        }
        KeyCode::Char('u') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    view.search_query.clear();
                    app.remote_search_pending =
                        Some((view.search_query.clone(), std::time::Instant::now()));
                }
            } else {
                app.search_query.clear();
                app.run_search();
            }
        }
        _ => {}
    }
    false
}

/// Handle directory input during first-run setup.
fn handle_dir_input(app: &mut App, key: event::KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => return true,
        KeyCode::Enter => {
            app.finalize_dir_input();
        }
        KeyCode::Backspace => {
            app.dir_input.pop();
        }
        KeyCode::Char(c) if !key.modifiers.contains(event::KeyModifiers::CONTROL) => {
            app.dir_input.push(c);
        }
        KeyCode::Char('u') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
            app.dir_input.clear();
        }
        _ => {}
    }
    false
}

/// Lines moved by PageUp / PageDown in the help view
const HELP_PAGE: usize = 10;

fn scroll_up(app: &mut App) {
    match app.active_panel {
        ActivePanel::Queue => {
            app.queue_cursor = app.playlist.neighbor_in_play_order(app.queue_cursor, false);
        }
        ActivePanel::Library => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    if view.cursor > 0 {
                        view.cursor -= 1;
                    }
                }
            } else if app.library_cursor > 0 {
                app.library_cursor -= 1;
            }
        }
        ActivePanel::Search => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    if view.search_cursor > 0 {
                        view.search_cursor -= 1;
                    }
                }
            } else if app.search_cursor > 0 {
                app.search_cursor -= 1;
            }
        }
        ActivePanel::NowPlaying if app.show_full_lyrics && app.lyrics_scroll > 0 => {
            app.lyrics_scroll -= 1;
        }
        ActivePanel::Help => {
            app.help_scroll = app
                .help_scroll
                .min(app.help_scroll_max.get())
                .saturating_sub(1);
        }
        _ => {}
    }
}

fn scroll_down(app: &mut App) {
    match app.active_panel {
        ActivePanel::Help => app.help_scroll = (app.help_scroll + 1).min(app.help_scroll_max.get()),
        ActivePanel::Queue => {
            app.queue_cursor = app.playlist.neighbor_in_play_order(app.queue_cursor, true);
        }
        ActivePanel::Library => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    let max = view.flat.len().saturating_sub(1);
                    if view.cursor < max {
                        view.cursor += 1;
                    }
                }
            } else {
                let max = app.flat_library.len();
                if app.library_cursor < max {
                    app.library_cursor += 1;
                }
            }
        }
        ActivePanel::Search => {
            if app.source == crate::app::SourceTab::Spotify
                || app.source == crate::app::SourceTab::YouTube
            {
                if let Some(view) = app.active_source_view_mut() {
                    let max = view.search_results.len().saturating_sub(1);
                    if view.search_cursor < max {
                        view.search_cursor += 1;
                    }
                }
            } else if !app.search_results.is_empty()
                && app.search_cursor + 1 < app.search_results.len()
            {
                app.search_cursor += 1;
            }
        }
        ActivePanel::NowPlaying if app.show_full_lyrics => {
            let total_lines = app
                .current_lyrics
                .as_ref()
                .map(|l| l.lines.len())
                .or_else(|| app.current_plain_lyrics.as_ref().map(Vec::len))
                .or_else(|| {
                    app.playlist
                        .current_entry()
                        .and_then(|e| match &e.metadata.lyrics {
                            crate::data::metadata::LyricsKind::Timed(lines) => Some(lines.len()),
                            crate::data::metadata::LyricsKind::Untimed(lines) => Some(lines.len()),
                            crate::data::metadata::LyricsKind::None => None,
                        })
                })
                .unwrap_or(0);
            if (app.lyrics_scroll as usize) + 1 < total_lines {
                app.lyrics_scroll += 1;
            }
        }
        _ => {}
    }
}

fn handle_enter(app: &mut App) {
    if (app.source == crate::app::SourceTab::Spotify
        || app.source == crate::app::SourceTab::YouTube)
        && (app.active_panel == ActivePanel::Library || app.active_panel == ActivePanel::Search)
    {
        app.remote_enqueue_selected(false, false);
        return;
    }
    match app.active_panel {
        ActivePanel::Queue => {
            if app.queue_cursor < app.playlist.len() {
                if let Some(pos) = app
                    .playlist
                    .play_order
                    .iter()
                    .position(|&o| o == app.queue_cursor)
                {
                    app.playlist.current = pos;
                } else {
                    app.playlist.current = app.queue_cursor;
                }
                app.play_current();
            }
        }
        ActivePanel::Library => {
            app.library_enqueue_selected(false);
        }
        ActivePanel::Search => {
            app.search_enqueue_selected(false);
        }
        _ => {}
    }
}

fn handle_enqueue_and_play(app: &mut App) {
    if (app.source == crate::app::SourceTab::Spotify
        || app.source == crate::app::SourceTab::YouTube)
        && (app.active_panel == ActivePanel::Library || app.active_panel == ActivePanel::Search)
    {
        app.remote_enqueue_selected(true, false);
        return;
    }
    match app.active_panel {
        ActivePanel::Library => {
            app.library_enqueue_selected(true);
        }
        ActivePanel::Search => {
            app.search_enqueue_selected(true);
        }
        _ => {}
    }
}

fn handle_play_next(app: &mut App) {
    if (app.source == crate::app::SourceTab::Spotify
        || app.source == crate::app::SourceTab::YouTube)
        && (app.active_panel == ActivePanel::Library || app.active_panel == ActivePanel::Search)
    {
        app.remote_enqueue_selected(false, true);
        return;
    }
    let entry = match app.active_panel {
        // Row 0 is the library header; entries start at cursor 1
        ActivePanel::Library => app
            .library_cursor
            .checked_sub(1)
            .and_then(|idx| app.flat_library.get(idx))
            .map(|item| item.entry.clone()),
        ActivePanel::Search => app.search_results.get(app.search_cursor).cloned(),
        _ => None,
    };
    let Some(entry) = entry else {
        return;
    };
    let is_dir = entry.is_dir();
    let tracks: Vec<_> = entry
        .get_all_tracks()
        .into_iter()
        .filter(|(id, _)| !app.playlist.entry_ids.contains(id))
        .collect();
    if tracks.is_empty() {
        return;
    }

    if app.playlist.is_empty() {
        // Nothing is playing: queue in listed order and start from the first track
        for (id, meta) in tracks {
            app.playlist.add(id, meta);
        }
        app.playlist.current = 0;
        app.play_current();
    } else {
        // Insert in reverse so the first listed track ends up directly after the current one
        for (id, meta) in tracks.into_iter().rev() {
            app.playlist.play_next(id, meta);
        }
    }
    app.set_status(if is_dir {
        "Folder queued next"
    } else {
        "Track queued next"
    });
    app.rebuild_flat_library_view();
}

fn handle_delete(app: &mut App) {
    if app.active_panel == ActivePanel::Queue && app.queue_cursor < app.playlist.len() {
        let removed = app.queue_cursor;
        let is_current = Some(removed) == app.playlist.current_real_index();
        // The cursor moves to the next row shown (the previous one at the end of the list)
        let mut keep = app.playlist.neighbor_in_play_order(removed, true);
        if keep == removed {
            keep = app.playlist.neighbor_in_play_order(removed, false);
        }
        let queue_over = app.playlist.remove(removed);
        if app.playlist.is_empty() {
            app.clear_playlist();
            return;
        }
        app.queue_cursor = if keep > removed { keep - 1 } else { keep };
        if queue_over {
            app.stop();
        } else if is_current {
            app.play_current();
        }
        app.rebuild_flat_library_view();
    }
}

/// Handle mouse events.
pub fn handle_mouse(app: &mut App, mouse: event::MouseEvent) {
    let x = mouse.column;
    let y = mouse.row;
    if app.active_panel != ActivePanel::Help {
        app.help_filtering = false;
    }

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Drag(MouseButton::Left) => {
            if matches!(mouse.kind, MouseEventKind::Down(_)) {
                app.bar_drag = false;
            }
            // 1. Scrollbar click & drag (Queue / Library / Search)
            if let Some(sb_rect) = app.ui_bounds.scrollbar_rect {
                if x >= sb_rect.x
                    && x < sb_rect.x + sb_rect.width
                    && y >= sb_rect.y
                    && y < sb_rect.y + sb_rect.height
                {
                    let rel_y = (y - sb_rect.y) as f64;
                    let ratio = (rel_y / (sb_rect.height.max(1) as f64)).clamp(0.0, 1.0);
                    match app.active_panel {
                        ActivePanel::Queue => {
                            let total = app.playlist.len();
                            if total > 0 {
                                let target = (ratio * total as f64).round() as usize;
                                let pos = target.min(total.saturating_sub(1));
                                app.queue_cursor =
                                    app.playlist.play_order.get(pos).copied().unwrap_or(pos);
                            }
                        }
                        ActivePanel::Library if app.active_source_view().is_some() => {
                            if let Some(view) = app.active_source_view_mut() {
                                let total = view.flat.len();
                                if total > 0 {
                                    let target = (ratio * total as f64).round() as usize;
                                    view.cursor = target.min(total - 1);
                                }
                            }
                        }
                        ActivePanel::Library => {
                            let total = app.flat_library.len() + 1;
                            if total > 0 {
                                let target = (ratio * total as f64).round() as usize;
                                app.library_cursor = target.min(total.saturating_sub(1));
                            }
                        }
                        ActivePanel::Search => {
                            let remote = matches!(
                                app.source,
                                crate::app::SourceTab::Spotify | crate::app::SourceTab::YouTube
                            );
                            if remote {
                                if let Some(view) = app.active_source_view_mut() {
                                    let total = view.search_results.len();
                                    if total > 0 {
                                        let target = (ratio * total as f64).round() as usize;
                                        view.search_cursor = target.min(total - 1);
                                    }
                                }
                            } else {
                                let total = app.search_results.len();
                                if total > 0 {
                                    let target = (ratio * total as f64).round() as usize;
                                    app.search_cursor = target.min(total - 1);
                                }
                            }
                        }
                        _ => {}
                    }
                    app.refresh_needed = true;
                    return;
                }
            }

            // 2. Progress bar click & drag (direct seek)
            if let Some(bar_rect) = app.ui_bounds.progress_bar_rect {
                let pressed = matches!(mouse.kind, MouseEventKind::Down(_));
                if (pressed || app.bar_drag)
                    && y == bar_rect.y
                    && x >= bar_rect.x
                    && x < bar_rect.x + bar_rect.width
                {
                    app.bar_drag = true;
                    let denom = bar_rect.width.saturating_sub(1).max(1);
                    let ratio = ((x.saturating_sub(bar_rect.x) as f64) / (denom as f64)).min(1.0);
                    app.seek_to_ratio(ratio);
                    app.refresh_needed = true;
                    return;
                }
            }

            // For discrete click actions (tabs, mini-controls, web search, item play):
            // Only process on Down, not on Drag
            if let MouseEventKind::Drag(_) = mouse.kind {
                return;
            }

            // 3a. Footer source tab click
            if app.status_msg.is_none() {
                if let Some(source_rect) = app.ui_bounds.footer_source_rect {
                    if y == source_rect.y
                        && x >= source_rect.x
                        && x < source_rect.x + source_rect.width
                    {
                        const TOTAL_LEN: u16 = 39;
                        if source_rect.width >= TOTAL_LEN {
                            let start_x = source_rect.x + (source_rect.width - TOTAL_LEN) / 2;
                            if x >= start_x && x < start_x + TOTAL_LEN {
                                let offset = x - start_x;
                                let tab = if offset < 8 {
                                    Some(crate::app::SourceTab::Local)
                                } else if offset < 20 {
                                    Some(crate::app::SourceTab::Spotify)
                                } else if offset < 32 {
                                    Some(crate::app::SourceTab::YouTube)
                                } else {
                                    Some(crate::app::SourceTab::Unified)
                                };
                                if let Some(tab) = tab {
                                    app.switch_source(tab);
                                    return;
                                }
                            }
                        } else {
                            let tab_width = source_rect.width / 4;
                            let rel_x = x - source_rect.x;
                            if let Some(div) = rel_x.checked_div(tab_width) {
                                let selected = div.min(3) as usize;
                                if let Some(tab) = crate::app::SourceTab::from_index(selected) {
                                    app.switch_source(tab);
                                    return;
                                }
                            }
                        }
                    }
                }
            }

            // 3b. Footer tab click: each tab's drawn x range
            if app.ui_bounds.footer_tabs_rect.is_some_and(|r| y == r.y) {
                let hit = app
                    .ui_bounds
                    .footer_tabs
                    .iter()
                    .find(|(x0, x1, _)| x >= *x0 && x < *x1)
                    .map(|(_, _, panel)| *panel);
                if let Some(panel) = hit {
                    let prev_panel = app.active_panel;
                    if panel == ActivePanel::Search {
                        app.active_panel = ActivePanel::Search;
                        app.searching = true;
                        app.search_query.clear();
                    } else {
                        app.active_panel = panel;
                    }

                    if prev_panel == ActivePanel::Search && app.active_panel != ActivePanel::Search
                    {
                        app.searching = false;
                        app.search_query.clear();
                    }
                    app.refresh_needed = true;
                    return;
                }
            }

            // 4. Mini-controls click (rendered in left pane directly below album art in Queue/Library/Search/Help)
            if let Some(mini_rect) = app.ui_bounds.mini_controls_rect {
                if y == mini_rect.y && x >= mini_rect.x && x < mini_rect.x + mini_rect.width {
                    // Total width of "⏮   ▶   ⏭   +   -   ∅" is 21 cells
                    let total_w: u16 = 21;
                    let indent = mini_rect.x + (mini_rect.width.saturating_sub(total_w)) / 2;

                    // Button layout with 4-cell centers:
                    // col 0: ⏮  (cols 0..1)
                    // col 4: ▶/⏸ (cols 2..5)
                    // col 8: ⏭  (cols 6..9)
                    // col 12: +  (cols 10..13)
                    // col 16: -  (cols 14..17)
                    // col 20: ∅  (cols 18..20)
                    if x < indent || x >= indent + total_w {
                        return;
                    }

                    if x < indent + 2 {
                        app.prev_track();
                    } else if x < indent + 6 {
                        app.toggle_pause();
                    } else if x < indent + 10 {
                        app.skip_to_next();
                    } else if x < indent + 14 {
                        app.volume_up();
                    } else if x < indent + 18 {
                        app.volume_down();
                    } else {
                        app.clear_playlist();
                    }
                    app.refresh_needed = true;
                    return;
                }
            }

            // 5. Song Title & Artist click -> Google search ONLY in Track tab (NowPlaying)
            if app.active_panel == ActivePanel::NowPlaying {
                if let Some(title_rect) = app.ui_bounds.title_rect {
                    if y == title_rect.y && x >= title_rect.x && x < title_rect.x + title_rect.width
                    {
                        app.search_song_web();
                        return;
                    }
                }

                if let Some(artist_rect) = app.ui_bounds.artist_rect {
                    if y == artist_rect.y
                        && x >= artist_rect.x
                        && x < artist_rect.x + artist_rect.width
                    {
                        app.search_artist_web();
                        return;
                    }
                }
            }

            // 6. List row click (Queue / Library / Search): each drawn row recorded
            // which cursor position it stands for
            let in_list = app.ui_bounds.left_panel_rect.is_some_and(|r| {
                x >= r.x && x + 1 < r.x + r.width && y >= r.y && y < r.y + r.height
            }) && !app.ui_bounds.scrollbar_rect.is_some_and(|sb| x >= sb.x);
            let target = app
                .ui_bounds
                .rows
                .iter()
                .find(|(row_y, _)| *row_y == y)
                .map(|&(_, target)| target);
            if let (true, Some(target)) = (in_list, target) {
                let remote = matches!(
                    app.source,
                    crate::app::SourceTab::Spotify | crate::app::SourceTab::YouTube
                );
                let cursor = match (app.active_panel, remote) {
                    (ActivePanel::Queue, _) => Some(&mut app.queue_cursor),
                    (ActivePanel::Library, false) => Some(&mut app.library_cursor),
                    (ActivePanel::Search, false) => Some(&mut app.search_cursor),
                    (ActivePanel::Library, true) => {
                        app.active_source_view_mut().map(|view| &mut view.cursor)
                    }
                    (ActivePanel::Search, true) => app
                        .active_source_view_mut()
                        .map(|view| &mut view.search_cursor),
                    _ => None,
                };
                // A click on the selected row opens or plays it
                let selected = cursor.is_some_and(|cursor| {
                    let selected = *cursor == target;
                    *cursor = target;
                    selected
                });
                if selected {
                    handle_enter(app);
                }
                app.refresh_needed = true;
            }
        }
        MouseEventKind::ScrollUp => scroll_up(app),
        MouseEventKind::ScrollDown => scroll_down(app),
        _ => {}
    }
}
