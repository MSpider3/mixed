use std::io;
use std::time::{Duration, Instant};

use crossterm::{
    event::{
        self, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture,
        Event, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement, EnterAlternateScreen,
        LeaveAlternateScreen,
    },
};
use ratatui::{backend::CrosstermBackend, Terminal};

use mixed::app::App;
use mixed::config::app_config::AppConfig;
use mixed::data::library::LibraryEntry;
use mixed::sys::MediaCommand;
use mixed::ui::events;
use mixed::ui::layout;

/// Writes `log` records to stderr, which `main` redirects into `mixed.log`.
struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            eprintln!(
                "{} {:5} {}: {}",
                secs,
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "spotify")]
    let _ = rustls::crypto::ring::default_provider().install_default();

    if log::set_logger(&StderrLogger).is_ok() {
        log::set_max_level(if std::env::var("MIXED_DEBUG").is_ok() {
            log::LevelFilter::Debug
        } else {
            log::LevelFilter::Info
        });
    }

    // Parse CLI options before any terminal setup or audio redirection
    let cli_action = mixed::cli::CliOptions::parse(std::env::args());
    let cli_opts = match cli_action {
        mixed::cli::CliAction::Help => {
            mixed::cli::print_help();
            return Ok(());
        }
        mixed::cli::CliAction::Version => {
            mixed::cli::print_version();
            return Ok(());
        }
        mixed::cli::CliAction::Run(opts) => opts,
    };

    #[cfg(target_os = "linux")]
    if std::env::var("MIXED_DEBUG").is_err() {
        silence_alsa();
    }

    // Redirect stderr to log file before entering raw mode (B4)
    if std::env::var("MIXED_DEBUG").is_err() {
        if let Some(proj_dirs) = directories::ProjectDirs::from("", "", "mixed") {
            let log_dir = proj_dirs.cache_dir();
            let _ = std::fs::create_dir_all(log_dir);
            let log_path = log_dir.join("mixed.log");
            if let Ok(meta) = std::fs::metadata(&log_path) {
                if meta.len() > 5 * 1024 * 1024 {
                    let old_log = log_dir.join("mixed.log.1");
                    let _ = std::fs::rename(&log_path, old_log);
                }
            }
            if let Ok(log_file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
            {
                #[cfg(unix)]
                {
                    use std::os::unix::io::AsRawFd;
                    unsafe {
                        libc::dup2(log_file.as_raw_fd(), 2);
                    }
                }
            }
        }
    }

    let keyboard_enhanced = supports_keyboard_enhancement().unwrap_or(false);

    // Install panic hook BEFORE raw mode so any crash restores the terminal cleanly.
    // Without this, a panic leaves raw mode active and the cursor hidden.
    let original_hook = std::panic::take_hook();
    let main_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        // A panic on a worker thread (audio, network, MPRIS) ends the app only where
        // panics abort (the release build); otherwise the terminal must stay in TUI
        // mode and the report goes to the log only.
        if std::thread::current().id() != main_thread && !cfg!(panic = "abort") {
            original_hook(info);
            return;
        }
        if keyboard_enhanced {
            let _ = crossterm::execute!(
                std::io::stdout(),
                crossterm::event::PopKeyboardEnhancementFlags
            );
        }
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::terminal::LeaveAlternateScreen,
            crossterm::event::DisableMouseCapture,
            crossterm::cursor::Show, // restore cursor visibility
        );
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), "\n{}", info);
        let _ = std::io::stdout().flush();
        original_hook(info);
    }));

    // Load configuration and apply CLI overrides
    let mut config = AppConfig::load();
    if let Some(ref dir) = cli_opts.music_dir {
        config.music_dir = Some(dir.to_string_lossy().to_string());
    }

    let initial_play_file = cli_opts.play_file;

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableFocusChange
    )?;
    if keyboard_enhanced {
        execute!(
            stdout,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    let backend = mixed::ui::kitty_text::KittyText::new(CrosstermBackend::new(stdout));
    let mut terminal = Terminal::new(backend)?;

    // Set up crossbeam event channels for media commands (MPRIS on Linux)
    let (media_cmd_tx, media_cmd_rx) = crossbeam_channel::unbounded::<MediaCommand>();

    // Bounded(1) wake-up channel: the FFT visualizer thread fires try_send() after
    // each 34 ms spectrum frame. The main loop receives and repaints at ~30 fps
    // when music is playing, then drops back to 0% CPU when paused.
    let (vis_wake_tx, vis_wake_rx) = crossbeam_channel::bounded::<()>(1);

    // Try to restore previous session (deferred if player_loading; handled in select! loop)
    // Note: Actually deferred now, will load when player finishes initializing

    // Before the event thread starts reading the terminal, which would eat the replies,
    // and before App::new, which sets up the cover art from what it finds
    mixed::ui::theme::detect_terminal();

    // Create app
    let mut app = App::new(config, media_cmd_tx, vis_wake_tx);

    // SIGINT, SIGTERM and SIGHUP (terminal window closed) end the loop below, so the
    // session is saved; without it the queue of an earlier run would come back.
    let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    {
        let running_clone = running.clone();
        ctrlc::set_handler(move || {
            running_clone.store(false, std::sync::atomic::Ordering::Relaxed);
        })?;
    }

    // Set up crossbeam event channels
    let (event_tx, event_rx) = crossbeam_channel::bounded(100);
    std::thread::spawn(move || loop {
        if let Ok(ev) = event::read() {
            // The terminal's theme may have changed while another window had focus.
            // Asked here, where nothing else is reading the terminal's replies.
            if matches!(ev, Event::FocusGained) {
                mixed::ui::theme::redetect_colors();
            }
            if event_tx.send(ev).is_err() {
                break;
            }
        }
    });

    let (tick_tx, tick_rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || loop {
        // 250ms tick: sufficient for progress bar updates (4fps) while cutting
        // idle CPU usage from ~15% (34ms) down to <1%.
        std::thread::sleep(Duration::from_millis(250));
        if tick_tx.send(()).is_err() {
            break;
        }
    });

    // Frame clock for word-synced lyrics, whose fill must look smooth
    let frame_rx = crossbeam_channel::tick(Duration::from_millis(40));
    // Listened to only while lyrics animate, so an idle player is not woken 25 times a second
    let no_frames = crossbeam_channel::never::<Instant>();

    let mut resize_pending = false;
    let mut last_resize_time = Instant::now();

    // Track state to trigger terminal clears (prevent Sixel / visualizer / view ghosting)
    let mut last_panel = app.active_panel;
    let mut last_source = app.source;
    let mut last_track_id = app.playlist.current_entry().map(|e| e.id.clone());
    let mut last_show_full_lyrics = app.show_full_lyrics;
    let mut last_vis_mode = app.visualizer_mode;

    // Whether the saved queue was restored (or deliberately replaced): only then is the
    // session saved on exit, so a launch with a file or an early quit keeps the old queue.
    let mut session_ready = false;
    let never_rx = crossbeam_channel::never::<Vec<LibraryEntry>>();
    let never_player_rx = crossbeam_channel::never::<mixed::audio::player::Player>();
    let never_player_event_rx = crossbeam_channel::never::<mixed::audio::player::PlayerEvent>();
    let never_source_event_rx = crossbeam_channel::never::<mixed::sources::SourceEvent>();

    // Spawn async network runtime for remote sources
    let source_runtime = std::sync::Arc::new(
        mixed::sources::runtime::SourceRuntime::spawn_with_config(&app.config),
    );
    app.init_source_runtime(source_runtime);
    // Before the player arrives vis_wake_rx is the live channel; we always select on it.
    // After player init it stays live — the FFT thread keeps sending.

    while running.load(std::sync::atomic::Ordering::Relaxed) {
        // Clear terminal to wipe old Sixel graphic layers and visualizer bars if view state changed
        let current_panel = app.active_panel;
        let current_source = app.source;
        let current_track_id = app.playlist.current_entry().map(|e| &e.id);
        let current_show_full_lyrics = app.show_full_lyrics;
        let current_vis_mode = app.visualizer_mode;
        let mut force_clear = false;

        if current_panel != last_panel {
            force_clear = true;
            last_panel = current_panel;
        }
        if current_source != last_source {
            force_clear = true;
            last_source = current_source;
        }
        if current_track_id != last_track_id.as_ref() {
            force_clear = true;
            last_track_id = current_track_id.cloned();
        }
        if current_show_full_lyrics != last_show_full_lyrics {
            force_clear = true;
            last_show_full_lyrics = current_show_full_lyrics;
        }
        if current_vis_mode != last_vis_mode {
            force_clear = true;
            last_vis_mode = current_vis_mode;
        }

        if force_clear || app.force_terminal_clear {
            app.force_terminal_clear = false;
            // A terminal that went away ends the app, but only after saving the session
            if terminal.clear().is_err() {
                break;
            }
            app.refresh_needed = true;
        }

        if app.refresh_needed && !resize_pending {
            app.refresh_needed = false;
            if terminal.draw(|f| layout::draw(f, &mut app)).is_err() {
                break;
            }
        }

        let lib_rx = app.library_rx.as_ref().unwrap_or(&never_rx);
        let player_rx = app.player_rx.as_ref().unwrap_or(&never_player_rx);
        let player_event_rx = app
            .player_event_rx
            .as_ref()
            .unwrap_or(&never_player_event_rx);
        let source_event_rx = app
            .source_event_rx
            .as_ref()
            .unwrap_or(&never_source_event_rx);

        crossbeam_channel::select! {
            recv(player_rx) -> player_res => {
                if let Ok(player) = player_res {
                    app.finalize_player_init(player);
                    if let Some(ref target_file) = initial_play_file {
                        if target_file.exists() {
                            let meta = mixed::data::metadata::read_metadata(target_file);
                            app.playlist.add(target_file.clone(), meta);
                            app.playlist.current = app.playlist.len().saturating_sub(1);
                            app.queue_cursor = app.playlist.current;
                            app.active_panel = mixed::app::ActivePanel::NowPlaying;
                            app.play_current();
                        } else {
                            app.load_session();
                            session_ready = true;
                        }
                    } else {
                        app.load_session();
                        session_ready = true;
                    }
                    app.refresh_needed = true;
                } else {
                    // The player thread ended without a player; a closed channel is always
                    // ready, so drop it instead of spinning.
                    app.player_rx = None;
                    app.player_loading = false;
                    app.set_status(mixed::app::NO_AUDIO_MSG);
                    app.refresh_needed = true;
                }
            }
            recv(player_event_rx) -> pe => {
                match pe {
                    Ok(event) => app.handle_player_event(event),
                    Err(_) => {
                        // The audio thread is gone; a closed channel is always ready.
                        app.player_event_rx = None;
                        app.set_status(mixed::app::NO_AUDIO_MSG);
                        app.refresh_needed = true;
                    }
                }
            }
            recv(source_event_rx) -> se => {
                match se {
                    Ok(event) => app.handle_source_event(event),
                    Err(_) => app.source_event_rx = None,
                }
            }
            recv(event_rx) -> ev => {
                if let Ok(event) = ev {
                    match event {
                        Event::Key(key) => {
                            app.refresh_needed = true;
                            if events::handle_key(&mut app, key) {
                                break;
                            }
                        }
                        Event::Mouse(mouse) => {
                            app.refresh_needed = true;
                            events::handle_mouse(&mut app, mouse);
                        }
                        Event::Resize(_, _) => {
                            resize_pending = true;
                            last_resize_time = Instant::now();
                        }
                        Event::FocusGained => {
                            app.terminal_focused = true;
                            // Draw again in the colours read on focus
                            app.refresh_needed = true;
                        }
                        Event::FocusLost => {
                            app.terminal_focused = false;
                        }
                        _ => {}
                    }
                }
            }
            recv(tick_rx) -> _ => {
                app.tick();

                if resize_pending && last_resize_time.elapsed() >= Duration::from_millis(100) {
                    resize_pending = false;
                    app.rebuild_cover_protocol(); // Rescale the Sixel image; no re-decode
                    if terminal.clear().is_err() {
                        break;
                    }
                    app.refresh_needed = true;
                }
            }
            recv(if app.lyrics_animating() { &frame_rx } else { &no_frames }) -> _ => {
                app.refresh_needed = true;
            }
            // Visualizer wake-up: the FFT thread fires this after each spectrum frame
            // (~34 ms). When music is playing this gives the UI ~30 fps for smooth bars;
            // when in Full Lyrics Mode or other views, skip visualizer redraws to avoid
            // terminal cursor desync and high CPU.
            recv(vis_wake_rx) -> _ => {
                if app.active_panel == mixed::app::ActivePanel::NowPlaying && !app.show_full_lyrics {
                    app.refresh_needed = true;
                }
            }
            recv(lib_rx) -> res => {
                app.library_rx = None;
                app.library_loading = false;
                if let Ok(lib) = res {
                    app.library = lib;
                    app.rebuild_flat_library();
                    // Persist cache so next launch loads instantly without "Loading Library..."
                    if let Some(ref dir) = app.config.music_dir.clone() {
                        App::save_library_cache(&app.library, dir);
                    }
                }
                app.refresh_needed = true;
            }
            recv(media_cmd_rx) -> cmd => {
                if let Ok(command) = cmd {
                    app.refresh_needed = true;
                    match command {
                        MediaCommand::PlayPause => app.toggle_pause(),
                        MediaCommand::Play => app.play(),
                        MediaCommand::Pause => app.pause(),
                        MediaCommand::Stop => app.stop(),
                        MediaCommand::Next => app.skip_to_next(),
                        MediaCommand::Previous => app.prev_track(),
                        MediaCommand::Seek(offset) => {
                            let current = app.player().map(|p| p.elapsed_ms()).unwrap_or(0);
                            let target = (current as i64)
                                .saturating_add(offset / 1000)
                                .max(0) as u64;
                            app.seek(clamp_to_track(&app, target));
                        }
                        MediaCommand::SetPosition(pos) => {
                            let target = (pos / 1000).max(0) as u64;
                            app.seek(clamp_to_track(&app, target));
                        }
                        // Writable MPRIS properties — set state then push back to MPRIS
                        MediaCommand::SetLoopStatus(status) => {
                            use mixed::data::playlist::RepeatMode;
                            app.playlist.repeat = match status.as_str() {
                                "Track"    => RepeatMode::Track,
                                "Playlist" => RepeatMode::Queue,
                                _          => RepeatMode::Off,
                            };
                            #[cfg(target_os = "linux")]
                            if let Some(ref mpris) = app.mpris_state {
                                use std::sync::atomic::Ordering;
                                let loop_val = match app.playlist.repeat {
                                    RepeatMode::Off   => 0,
                                    RepeatMode::Track => 1,
                                    RepeatMode::Queue => 2,
                                };
                                mpris.loop_status.store(loop_val, Ordering::Relaxed);
                            }
                            app.trigger_mpris_update();
                        }
                        MediaCommand::SetShuffle(on) => {
                            app.playlist.set_shuffle(on);
                            #[cfg(target_os = "linux")]
                            if let Some(ref mpris) = app.mpris_state {
                                use std::sync::atomic::Ordering;
                                mpris.shuffle.store(on, Ordering::Relaxed);
                                mpris.can_go_next.store(
                                    app.playlist.can_go_next(),
                                    Ordering::Relaxed,
                                );
                                mpris.can_go_previous.store(
                                    app.playlist.can_go_previous(),
                                    Ordering::Relaxed,
                                );
                            }
                            app.trigger_mpris_update();
                        }
                        MediaCommand::SetVolume(vol_norm) => {
                            // vol_norm is 0.0–1.0; player expects 0–100
                            let vol_u8 = (vol_norm * 100.0).round().clamp(0.0, 100.0) as u8;
                            if let Some(player) = app.player_mut() {
                                player.set_volume(vol_u8);
                            }
                            #[cfg(target_os = "linux")]
                            if let Some(ref mpris) = app.mpris_state {
                                use std::sync::atomic::Ordering;
                                mpris.volume.store(vol_norm.to_bits(), Ordering::Relaxed);
                            }
                            app.trigger_mpris_update();
                        }
                        MediaCommand::Quit => {
                            break;
                        }
                    }
                }
            }
        }

        if let (Some(target), Some(last_input)) = (app.pending_seek, app.last_seek_input) {
            if last_input.elapsed() >= Duration::from_millis(250) {
                app.seek(target.as_millis() as u64);
                app.pending_seek = None;
                app.last_seek_input = None;
                app.refresh_needed = true;
            }
        }

        if let Some((ref query, instant)) = app.remote_search_pending {
            if instant.elapsed() >= Duration::from_millis(300) {
                let q = query.clone();
                app.remote_search_pending = None;
                app.dispatch_remote_search(q);
            }
        }
    }

    // Save state before exit
    if session_ready {
        app.save_state();
    }
    app.config.save();

    // Signal MPRIS background thread to release the D-Bus name gracefully.
    // Dropping update_tx closes the channel; the tokio select loop will also
    // catch the shutdown flag. Both paths converge to dropping the Connection,
    // which releases org.mpris.MediaPlayer2.mixed immediately.
    #[cfg(target_os = "linux")]
    {
        if let Some(ref state) = app.mpris_state {
            state
                .shutdown
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // Close the update channel so recv() in the tokio loop returns None
        drop(app.mpris_update_tx.take());
        // Brief wait to let the background thread release the D-Bus name before exit
        std::thread::sleep(Duration::from_millis(100));
    }

    // Restore terminal
    if keyboard_enhanced {
        let _ = execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags);
    }
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableFocusChange
    )?;
    terminal.show_cursor()?;

    // Reset terminal title
    print!("\x1b]0;Terminal\x07");
    let _ = std::io::Write::flush(&mut std::io::stdout());

    Ok(())
}

/// Keep an MPRIS seek target inside the track, so it cannot skip to the next one.
fn clamp_to_track(app: &App, target_ms: u64) -> u64 {
    match app.player().map(|p| p.duration_ms()) {
        Some(duration) if duration > 0 => target_ms.min(duration.saturating_sub(1000)),
        _ => target_ms,
    }
}

#[cfg(target_os = "linux")]
fn silence_alsa() {
    unsafe {
        let lib = libc::dlopen(c"libasound.so.2".as_ptr(), libc::RTLD_NOW);
        if !lib.is_null() {
            let set_handler = libc::dlsym(lib, c"snd_lib_error_set_handler".as_ptr());
            if !set_handler.is_null() {
                type HandlerFn = unsafe extern "C" fn(
                    *const libc::c_char,
                    libc::c_int,
                    *const libc::c_char,
                    libc::c_int,
                    *const libc::c_char,
                );
                let set_handler_fn: unsafe extern "C" fn(Option<HandlerFn>) -> libc::c_int =
                    std::mem::transmute(set_handler);

                unsafe extern "C" fn dummy_handler(
                    _file: *const libc::c_char,
                    _line: libc::c_int,
                    _function: *const libc::c_char,
                    _err: libc::c_int,
                    _fmt: *const libc::c_char,
                ) {
                }

                let _ = set_handler_fn(Some(dummy_handler));
            }
        }
    }
}
