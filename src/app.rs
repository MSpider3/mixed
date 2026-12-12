use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

use crate::audio::player::Player;
use crate::audio::visualizer::VisualizerEngine;
use crate::audio::visualizer::VisualizerMode;
use crate::config::app_config::AppConfig;
use crate::config::session::{self, SessionState};
use crate::data::library::{self, LibraryEntry};
use crate::data::lyrics::LyricsData;
use crate::data::metadata::{self, TrackMetadata};
use crate::data::playlist::{Playlist, RepeatMode};
use crate::data::track::TrackRef;
#[cfg(target_os = "linux")]
use crate::sys::mpris::{self, SharedMprisState};
use crate::sys::MediaCommand;

mod track_lyrics;
pub use track_lyrics::{LyricsPicker, PICKER_FIXED_ROWS};

use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;

/// Which panel is currently active / focused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePanel {
    Queue,
    Library,
    NowPlaying,
    Search,
    Help,
}

pub use crate::sources::SourceTab;

/// Saved panel view and cursors per source tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelMemory {
    pub panel: ActivePanel,
    pub queue_cursor: usize,
    pub library_cursor: usize,
    pub search_cursor: usize,
}

impl Default for PanelMemory {
    fn default() -> Self {
        Self {
            panel: ActivePanel::Library,
            queue_cursor: 0,
            library_cursor: 0,
            search_cursor: 0,
        }
    }
}

pub fn tabs_for(source: SourceTab) -> &'static [(&'static str, &'static str, ActivePanel)] {
    match source {
        SourceTab::Unified => &[
            ("F2", "Queue", ActivePanel::Queue),
            ("F4", "Track", ActivePanel::NowPlaying),
            ("F6", "Help", ActivePanel::Help),
        ],
        _ => &[
            ("F2", "Playlist", ActivePanel::Queue),
            ("F3", "Library", ActivePanel::Library),
            ("F4", "Track", ActivePanel::NowPlaying),
            ("F5", "Search", ActivePanel::Search),
            ("F6", "Help", ActivePanel::Help),
        ],
    }
}

/// Central application state.
pub struct App {
    // -- Modules --
    pub player: Option<Player>,
    pub playlist: Playlist,
    pub config: AppConfig,
    pub visualizer_bars: Arc<RwLock<Vec<f32>>>,
    pub visualizer_mode: VisualizerMode,
    #[allow(dead_code)]
    pub visualizer_enabled: bool,

    // -- Library --
    pub library: Vec<LibraryEntry>,
    pub flat_library: Vec<library::FlatLibraryItem>,
    /// Full-expanded flat library (all dirs open) — used for search to avoid per-keystroke tree-walk.
    pub full_flat_library: Vec<library::FlatLibraryItem>,
    pub collapsed_dirs: std::collections::HashSet<std::path::PathBuf>,
    pub library_loading: bool,
    pub library_rx: Option<crossbeam_channel::Receiver<Vec<LibraryEntry>>>,
    pub local_nav_stack: Vec<(std::path::PathBuf, String, usize)>,
    pub pending_container_enqueue: Option<(SourceTab, String, bool)>,

    // -- UI State --
    pub active_panel: ActivePanel,
    pub queue_cursor: usize,
    pub library_cursor: usize,
    pub lyrics_scroll: u16,
    pub show_folders: bool,
    pub refresh_needed: bool,
    pub terminal_focused: bool,
    /// True while the audio engine is still initializing on a background thread.
    /// The keybind router silently swallows playback keys in this state.
    pub player_loading: bool,
    pub player_rx: Option<crossbeam_channel::Receiver<Player>>,
    pub player_event_rx: Option<crossbeam_channel::Receiver<crate::audio::player::PlayerEvent>>,
    pub load_generation: u64,
    pub consecutive_failures: u8,
    pub buffering: bool,

    // -- Search --
    pub searching: bool,
    pub search_query: String,
    /// What is shown of `search_all`: the current scope's results, grouped.
    pub search_results: Vec<LibraryEntry>,
    pub search_cursor: usize,
    /// Every result of the local search, best match first.
    pub search_all: Vec<LibraryEntry>,
    /// Which group of local results is shown; `None` shows them all.
    pub search_scope: Option<crate::sources::ResultGroup>,
    /// The help view's filter, while one is typed or kept.
    pub help_filter: String,
    pub help_filtering: bool,
    /// A mouse drag that began on the progress bar (only that drag seeks)
    pub bar_drag: bool,
    /// First line of the help view that is shown, and the most it can be
    /// (set by the drawing, which knows the height).
    pub help_scroll: usize,
    pub help_scroll_max: std::cell::Cell<usize>,
    /// Format and quality of the playing audio, e.g. "FLAC · 16-bit · 44.1 kHz".
    pub audio_summary: Option<String>,

    // -- Lyrics --
    pub current_lyrics: Option<LyricsData>,
    /// Plain (unsynced) lyrics of the playing track; `current_lyrics` holds synced ones.
    pub current_plain_lyrics: Option<Vec<String>>,
    /// Provider the playing track's lyrics came from, when known.
    pub lyrics_source: Option<String>,
    /// Shift of the lyrics timing for the playing track in ms (positive: lyrics later).
    pub lyrics_offset_ms: i64,
    /// Last player position seen by the lyrics and when, to move smoothly between updates.
    lyrics_clock: std::cell::Cell<Option<(u64, std::time::Instant)>>,
    /// True while the playing track's lyrics are being looked up online.
    pub lyrics_searching: bool,
    /// The list of other lyrics for the playing track, while it is open.
    pub lyrics_picker: Option<LyricsPicker>,
    pub now_playing_meta: Option<TrackMetadata>,
    pub show_full_lyrics: bool,

    // -- First-run --
    pub awaiting_dir_input: bool,
    pub dir_input: String,

    // -- MPRIS (Linux only) --
    #[cfg(target_os = "linux")]
    pub mpris_state: Option<SharedMprisState>,
    #[cfg(target_os = "linux")]
    pub mpris_update_tx: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    pub pending_mpris_update: bool,
    pub last_mpris_trigger: Option<std::time::Instant>,

    // -- Status message --
    pub status_msg: Option<String>,
    pub status_msg_at: Option<std::time::Instant>,
    pub stopped: bool,
    /// Pause pressed while a track was still loading; applied once it is loaded.
    pending_pause: bool,
    pub pending_seek: Option<std::time::Duration>,
    pub last_seek_input: Option<std::time::Instant>,

    // -- Search --
    pub fuzzy_matcher: SkimMatcherV2,

    // -- Image Picker --
    pub picker: Option<ratatui_image::picker::Picker>,
    pub current_cover_protocol: Option<ratatui_image::protocol::StatefulProtocol>,
    /// Decoded cover of the current track, kept to rebuild the protocol on resize.
    pub cover_image: Option<image::DynamicImage>,
    cover_rx: Option<crossbeam_channel::Receiver<CoverResult>>,
    cover_generation: u64,
    /// Last /tmp cover art PNG path — tracked for cleanup on track change.
    pub last_cover_tmp_path: Option<String>,

    // -- Source Tabs & State Memory --
    pub source: SourceTab,
    pub source_memory: [PanelMemory; 4],

    // -- Remote Sources (Phase 4) --
    pub spotify_view: crate::sources::SourceView,
    pub youtube_view: crate::sources::SourceView,
    pub source_runtime: Option<std::sync::Arc<crate::sources::runtime::SourceRuntime>>,
    pub source_event_rx: Option<crossbeam_channel::Receiver<crate::sources::SourceEvent>>,
    pub remote_search_pending: Option<(String, std::time::Instant)>,
    pub prefetched_video_id: Option<String>,
    pub prefetched_spotify_uri: Option<String>,
    /// Set while the current YouTube track plays from a partial download.
    pub streaming: Option<StreamingTrack>,

    // -- Visualizer wake-up channel --
    /// Non-blocking sender that the FFT thread fires after each spectrum frame
    /// (~34ms). The main select! loop receives on the paired Receiver and sets
    /// refresh_needed = true, giving ~30 fps to the visualizer without tying
    /// the main tick to a 34 ms sleep.
    pub vis_wake_tx: Option<crossbeam_channel::Sender<()>>,
    /// Trigger an explicit terminal clear on seek or lyric line change to prevent CTL cursor desync.
    pub force_terminal_clear: bool,
    /// Last active lyric line index (tracked for clean repaint on line transition).
    pub last_lyric_line: Option<usize>,
    /// Bounding boxes of interactive UI elements for mouse hit testing.
    pub ui_bounds: UiBounds,
}

/// A YouTube track that started playing before its download finished.
#[derive(Debug, Clone)]
pub struct StreamingTrack {
    pub video_id: String,
    /// Player load generation of the progressive playback attempt.
    pub generation: u64,
    pub progress: Arc<crate::audio::growing_file::DownloadProgress>,
}

/// Hit-test regions recorded during render for mouse click routing.
#[derive(Debug, Clone, Default)]
pub struct UiBounds {
    pub left_panel_rect: Option<ratatui::layout::Rect>,
    pub mini_controls_rect: Option<ratatui::layout::Rect>,
    pub progress_bar_rect: Option<ratatui::layout::Rect>,
    pub title_rect: Option<ratatui::layout::Rect>,
    pub artist_rect: Option<ratatui::layout::Rect>,
    pub footer_source_rect: Option<ratatui::layout::Rect>,
    pub footer_tabs_rect: Option<ratatui::layout::Rect>,
    /// Where each footer tab is drawn: first x, one past the last x, and its panel.
    pub footer_tabs: Vec<(u16, u16, ActivePanel)>,
    pub scrollbar_rect: Option<ratatui::layout::Rect>,
    /// The list rows on screen: their y and the cursor position each one selects.
    pub rows: Vec<(u16, usize)>,
}

impl UiBounds {
    pub fn reset(&mut self) {
        self.left_panel_rect = None;
        self.mini_controls_rect = None;
        self.progress_bar_rect = None;
        self.title_rect = None;
        self.artist_rect = None;
        self.footer_source_rect = None;
        self.footer_tabs_rect = None;
        self.footer_tabs.clear();
        self.scrollbar_rect = None;
        self.rows.clear();
    }
}

impl App {
    pub fn new(
        config: AppConfig,
        command_tx: crossbeam_channel::Sender<MediaCommand>,
        vis_wake_tx: crossbeam_channel::Sender<()>,
    ) -> Self {
        let awaiting = config.music_dir.is_none();

        // Cover art: what `theme::detect_terminal` found, or halfblocks with a typical cell
        let (protocol, cell) = crate::ui::theme::image_support();
        let mut picker = ratatui_image::picker::Picker::from_fontsize(cell.unwrap_or((8, 16)));
        if let Some(protocol) = protocol {
            picker.set_protocol_type(protocol);
        }
        let picker = Some(picker);

        let visualizer_bars = Arc::new(RwLock::new(vec![0.0f32; 32]));

        // Spawn background thread to initialize the audio player
        let (player_tx, player_rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            if let Some(player) = Player::new() {
                let _ = player_tx.send(player);
            }
        });

        let mut app = Self {
            player: None,
            playlist: Playlist::new(),
            config: config.clone(),
            visualizer_bars: visualizer_bars.clone(),
            visualizer_mode: VisualizerMode::Spectrum,
            visualizer_enabled: config.visualizer_enabled,
            library: Vec::new(),
            flat_library: Vec::new(),
            full_flat_library: Vec::new(),
            collapsed_dirs: std::collections::HashSet::new(),
            library_loading: false,
            library_rx: None,
            local_nav_stack: Vec::new(),
            pending_container_enqueue: None,
            active_panel: ActivePanel::Library,
            queue_cursor: 0,
            library_cursor: 0,
            lyrics_scroll: 0,
            show_folders: false,
            refresh_needed: true,
            terminal_focused: true,
            player_loading: true,
            pending_pause: false,
            player_rx: Some(player_rx),
            player_event_rx: None,
            load_generation: 0,
            consecutive_failures: 0,
            buffering: false,
            searching: false,
            search_query: String::new(),
            search_results: Vec::new(),
            search_cursor: 0,
            search_all: Vec::new(),
            search_scope: None,
            help_filter: String::new(),
            help_filtering: false,
            bar_drag: false,
            help_scroll: 0,
            help_scroll_max: std::cell::Cell::new(0),
            audio_summary: None,
            current_lyrics: None,
            current_plain_lyrics: None,
            lyrics_source: None,
            lyrics_offset_ms: 0,
            lyrics_clock: std::cell::Cell::new(None),
            lyrics_searching: false,
            lyrics_picker: None,
            now_playing_meta: None,
            show_full_lyrics: false,
            awaiting_dir_input: awaiting,
            dir_input: config.music_dir.clone().unwrap_or_default(),
            #[cfg(target_os = "linux")]
            mpris_state: None,
            #[cfg(target_os = "linux")]
            mpris_update_tx: None,
            pending_mpris_update: false,
            last_mpris_trigger: None,
            status_msg: None,
            status_msg_at: None,
            stopped: true,
            pending_seek: None,
            last_seek_input: None,
            fuzzy_matcher: fuzzy_matcher::skim::SkimMatcherV2::default(),
            picker,
            current_cover_protocol: None,
            cover_image: None,
            cover_rx: None,
            cover_generation: 0,
            last_cover_tmp_path: None,
            source: SourceTab::Local,
            source_memory: [
                PanelMemory {
                    panel: ActivePanel::Library,
                    ..Default::default()
                },
                PanelMemory {
                    panel: ActivePanel::Library,
                    ..Default::default()
                },
                PanelMemory {
                    panel: ActivePanel::Library,
                    ..Default::default()
                },
                PanelMemory {
                    panel: ActivePanel::Queue,
                    ..Default::default()
                },
            ],
            spotify_view: crate::sources::SourceView::default(),
            youtube_view: crate::sources::SourceView::default(),
            source_runtime: None,
            source_event_rx: None,
            remote_search_pending: None,
            prefetched_video_id: None,
            prefetched_spotify_uri: None,
            streaming: None,
            vis_wake_tx: Some(vis_wake_tx),
            force_terminal_clear: false,
            last_lyric_line: None,
            ui_bounds: UiBounds::default(),
        };

        // Load library: use cache for instant display, rescan in background for freshness
        if let Some(ref dir) = config.music_dir {
            // Load cache immediately so the library tab is populated on first render
            if let Some(cached) = App::load_library_cache(dir) {
                app.library = cached;
                app.rebuild_flat_library();
                // Mark not loading — cache is sufficient until rescan completes
                app.library_loading = false;
            }
            // Always rescan in background to pick up added/removed files
            app.scan_library(dir);
        }

        // Start MPRIS (Linux only)
        #[cfg(target_os = "linux")]
        {
            let (mpris_state, mpris_update_tx) = mpris::start_mpris(command_tx);
            app.mpris_state = Some(mpris_state);
            app.mpris_update_tx = Some(mpris_update_tx);
        }

        // Suppress unused warning on non-Linux platforms
        #[cfg(not(target_os = "linux"))]
        let _ = command_tx;

        if let Err(e) = crate::config::credentials::Credentials::load_result() {
            app.set_status(e);
        }
        if app.config.recovered_from_bad_file {
            app.set_status("config.json had an error; saved as config.json.bad, using defaults");
        }

        app
    }

    /// Set an auto-dismissing status message.
    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status_msg = Some(msg.into());
        self.status_msg_at = Some(std::time::Instant::now());
        self.refresh_needed = true;
    }

    /// True once audio start-up has finished without a player.
    pub fn audio_missing(&self) -> bool {
        self.player.is_none() && !self.player_loading
    }

    /// Show the "No audio device" message when there is no player; true if shown.
    fn warn_if_no_audio(&mut self) -> bool {
        let missing = self.audio_missing();
        if missing {
            self.set_status(NO_AUDIO_MSG);
        }
        missing
    }

    pub fn player(&self) -> Option<&Player> {
        self.player.as_ref()
    }

    pub fn player_mut(&mut self) -> Option<&mut Player> {
        self.player.as_mut()
    }

    pub fn display_elapsed_ms(&self) -> u64 {
        if self.stopped {
            return 0;
        }
        let elapsed = if let Some(seek) = self.pending_seek {
            seek.as_millis() as u64
        } else {
            self.player().map(|p| p.elapsed_ms()).unwrap_or(0)
        };
        let duration = self.player().map(|p| p.duration_ms()).unwrap_or(0);
        if duration > 0 {
            elapsed.min(duration)
        } else {
            elapsed
        }
    }

    pub fn display_elapsed_secs(&self) -> f64 {
        let elapsed = if let Some(seek) = self.pending_seek {
            seek.as_secs_f64()
        } else {
            self.player().map(|p| p.elapsed_secs()).unwrap_or(0.0)
        };
        let duration = self.player().map(|p| p.duration_ms()).unwrap_or(0);
        if duration > 0 {
            elapsed.min(duration as f64 / 1000.0)
        } else {
            elapsed
        }
    }

    /// Position for the lyrics at draw time: the player's, moved on by the time since
    /// it was last updated (the audio thread updates it only every few tens of ms),
    /// minus the track's lyrics offset.
    pub fn lyrics_time_secs(&self) -> f64 {
        let ms = self.display_elapsed_ms();
        let running = self.pending_seek.is_none()
            && self
                .player()
                .is_some_and(|p| p.is_playing() && !p.is_paused());
        let now = std::time::Instant::now();
        let (anchor_ms, since) = match self.lyrics_clock.get() {
            Some((a, at)) if a == ms => (a, at),
            _ => (ms, now),
        };
        self.lyrics_clock.set(Some((anchor_ms, since)));
        let moved = if running {
            now.duration_since(since)
                .min(std::time::Duration::from_millis(100))
        } else {
            std::time::Duration::ZERO
        };
        ms as f64 / 1000.0 + moved.as_secs_f64() - self.lyrics_offset_ms as f64 / 1000.0
    }

    /// True while the visible lyrics move with the music and need frequent redraws.
    pub fn lyrics_animating(&self) -> bool {
        self.active_panel == ActivePanel::NowPlaying
            && self.lyrics_picker.is_none()
            && self
                .current_lyrics
                .as_ref()
                .is_some_and(|l| l.has_word_timestamps())
            && self
                .player()
                .is_some_and(|p| p.is_playing() && !p.is_paused())
    }

    pub fn finalize_player_init(&mut self, mut player: Player) {
        player.set_volume(self.config.volume);

        // Spawn background FFT visualizer thread only if visualizer is enabled (A3).
        // After each spectrum frame it fires a non-blocking try_send on vis_wake_tx
        // so the main select! loop can immediately redraw the visualizer bars at
        // ~30 fps (34 ms cadence) without the main tick needing to run that fast.
        if self.config.visualizer_enabled {
            let visualizer_bars_clone = self.visualizer_bars.clone();
            let sample_buffer = player.sample_buffer.clone();
            let is_paused = player.is_paused.clone();
            let is_playing = player.is_playing.clone();
            // Clone the sender so the FFT thread owns it; the App retains a copy too.
            let vis_wake_tx = self.vis_wake_tx.clone();

            std::thread::spawn(move || {
                let mut engine = VisualizerEngine::new(2048, 32);
                // Pre-allocated scratch buffer reused every frame — eliminates the
                // 8 KB Vec<f32> heap allocation that read_latest() previously caused
                // ~30 times per second. (Item 9)
                let mut sample_scratch = vec![0.0f32; 2048];
                let mut idle = false;
                loop {
                    // Idle (not playing, bars at rest): poll slowly and leave the UI asleep.
                    let nap = if idle { 150 } else { 34 };
                    std::thread::sleep(std::time::Duration::from_millis(nap));

                    let playing = is_playing.load(Ordering::Acquire);
                    let paused = is_paused.load(Ordering::Acquire);
                    let active = playing && !paused;
                    if idle && !active {
                        continue;
                    }

                    if active {
                        if let Ok(buf) = sample_buffer.lock() {
                            buf.read_latest_into(&mut sample_scratch);
                            let sr = buf.sample_rate;
                            drop(buf);
                            engine.process(&sample_scratch, sr);
                        }
                    } else {
                        // Fall to rest; `decay` reaches exactly zero, unlike silence input.
                        engine.decay();
                    }
                    idle = !active && engine.bars.iter().all(|&b| b == 0.0);

                    // Publish the new bar data. try_write() is non-blocking:
                    // if the render loop currently holds a read lock (i.e., is
                    // actively drawing), we simply skip this write cycle rather
                    // than stalling the FFT thread and causing ALSA underruns.
                    if let Ok(mut shared) = visualizer_bars_clone.try_write() {
                        if shared.len() == engine.bars.len() {
                            shared.copy_from_slice(&engine.bars);
                        } else {
                            *shared = engine.bars.clone();
                        }
                    }

                    // Wake up the main render loop. try_send is non-blocking and
                    // discards the signal if the channel is already full (bounded(1)),
                    // which naturally rate-limits wake-ups to one per render cycle.
                    // If receiver dropped (main loop exited), shut down this thread (B2).
                    if let Some(ref tx) = vis_wake_tx {
                        if let Err(crossbeam_channel::TrySendError::Disconnected(_)) =
                            tx.try_send(())
                        {
                            break;
                        }
                    }
                }
            });
        }

        self.player_event_rx = Some(player.event_rx.clone());
        self.player = Some(player);
        self.player_loading = false;
        self.player_rx = None;
    }

    /// Handle events emitted asynchronously by the audio player thread.
    pub fn handle_player_event(&mut self, event: crate::audio::player::PlayerEvent) {
        use crate::audio::player::PlayerEvent;
        match event {
            PlayerEvent::Loaded { generation } => {
                if generation == self.load_generation {
                    self.buffering = false;
                    self.consecutive_failures = 0;
                    if std::mem::take(&mut self.pending_pause) {
                        if let Some(p) = self.player.as_mut() {
                            p.pause();
                        }
                    }
                    self.refresh_needed = true;
                }
            }
            PlayerEvent::Buffering { generation } => {
                if generation == self.load_generation {
                    self.buffering = true;
                    self.refresh_needed = true;
                }
            }
            PlayerEvent::Failed { generation, error } => {
                if generation == self.load_generation {
                    // The partial file could not be decoded as it arrives (e.g. its
                    // index sits at the end): play the complete download instead.
                    if let Some(stream) = self.streaming.take_if(|s| s.generation == generation) {
                        if let Some(path) =
                            crate::sources::ytdlp::YtDlp::find_cached(&stream.video_id)
                        {
                            self.load_youtube_audio(crate::audio::player::PlayInput::File(path));
                            self.refresh_needed = true;
                            return;
                        }
                        if !stream.progress.is_done() {
                            self.buffering = true;
                            self.refresh_needed = true;
                            return;
                        }
                    }
                    self.buffering = false;
                    self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                    self.set_status(format!("Playback error: {}", error));
                    if self.consecutive_failures >= 3 {
                        self.stop();
                        self.set_status("Playback stopped: 3 consecutive track failures");
                    } else if !self.playlist.is_empty() {
                        self.next_track();
                    }
                    self.refresh_needed = true;
                }
            }
            PlayerEvent::SpotifyLyrics { uri, lyrics } => self.handle_spotify_lyrics(uri, lyrics),
            PlayerEvent::SpotifySignInLost => {
                self.spotify_view.connected = false;
                self.spotify_view.error = Some(
                    "Playback sign-in is no longer valid. Press Enter to sign in again.".into(),
                );
                self.refresh_needed = true;
            }
            PlayerEvent::Finished { generation } => {
                if generation == self.load_generation {
                    self.consecutive_failures = 0;
                    if !self.stopped && !self.playlist.is_empty() {
                        self.next_track();
                    }
                    self.refresh_needed = true;
                }
            }
            PlayerEvent::Position {
                generation,
                position_ms,
            } => {
                if generation == self.load_generation {
                    if let Some(ref player) = self.player {
                        player.elapsed_ms.store(position_ms, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// Initialize the background async network runtime.
    pub fn init_source_runtime(
        &mut self,
        rt: std::sync::Arc<crate::sources::runtime::SourceRuntime>,
    ) {
        let _ = rt.send(crate::sources::SourceRequest::CheckAuth(SourceTab::Spotify));
        let _ = rt.send(crate::sources::SourceRequest::CheckAuth(SourceTab::YouTube));
        self.source_event_rx = Some(rt.event_rx().clone());
        self.source_runtime = Some(rt);
    }

    /// Access the SourceView for the currently active source (if remote).
    pub fn active_source_view(&self) -> Option<&crate::sources::SourceView> {
        match self.source {
            SourceTab::Spotify => Some(&self.spotify_view),
            SourceTab::YouTube => Some(&self.youtube_view),
            _ => None,
        }
    }

    /// Mutably access the SourceView for the currently active source (if remote).
    pub fn active_source_view_mut(&mut self) -> Option<&mut crate::sources::SourceView> {
        match self.source {
            SourceTab::Spotify => Some(&mut self.spotify_view),
            SourceTab::YouTube => Some(&mut self.youtube_view),
            _ => None,
        }
    }

    /// Mutably access the SourceView for a specific source tab.
    pub fn source_view_mut(
        &mut self,
        source: SourceTab,
    ) -> Option<&mut crate::sources::SourceView> {
        match source {
            SourceTab::Spotify => Some(&mut self.spotify_view),
            SourceTab::YouTube => Some(&mut self.youtube_view),
            _ => None,
        }
    }

    /// Dispatch remote search to the async network runtime.
    pub fn dispatch_remote_search(&mut self, query: String) {
        let source = self.source;
        if let Some(view) = self.source_view_mut(source) {
            view.search_query = query.clone();
            if query.trim().is_empty() {
                view.search_results.clear();
                view.search_all.clear();
                view.loading = false;
                view.search_cursor = 0;
                self.refresh_needed = true;
                return;
            }
            view.loading = true;
            view.search_cursor = 0;
            view.search_generation = view.search_generation.wrapping_add(1);
            let gen = view.search_generation;
            if let Some(ref rt) = self.source_runtime {
                let _ = rt.send(crate::sources::SourceRequest::Search {
                    source,
                    query,
                    generation: gen,
                    page: 0,
                });
            }
        }
        self.refresh_needed = true;
    }

    /// True while playback of the current track is waiting on this video's download.
    fn awaiting_youtube_download(&self, video_id: &str) -> bool {
        self.buffering
            && !self.stopped
            && matches!(
                self.playlist.current_entry().map(|e| &e.id),
                Some(TrackRef::YouTube(v)) if v == video_id
            )
    }

    /// Load the current YouTube track's audio (complete or still downloading).
    fn load_youtube_audio(&mut self, input: crate::audio::player::PlayInput) {
        self.buffering = false;
        self.audio_summary = match &input {
            crate::audio::player::PlayInput::File(path)
            | crate::audio::player::PlayInput::Growing { path, .. }
            // Not saved yet: the format, from the extension
            | crate::audio::player::PlayInput::Stream { save_to: path, .. } => {
                metadata::audio_summary(path)
            }
            _ => None,
        };
        self.streaming = None;
        let duration_ms = self
            .playlist
            .current_entry()
            .and_then(|e| e.metadata.duration)
            .map(|d| d.as_millis() as u64);
        if let Some(player) = self.player.as_mut() {
            let _ = player.load_with_pos_and_duration(input, None, duration_ms);
            self.load_generation = player.generation;
            if std::mem::take(&mut self.pending_pause) {
                player.pause();
            }
        }
        self.load_lyrics_for_current();
        self.generate_cover_art_protocol();
        self.push_mpris_metadata();
        self.push_mpris_playback();
    }

    /// Handle events emitted asynchronously by the network runtime.
    pub fn handle_source_event(&mut self, event: crate::sources::SourceEvent) {
        use crate::sources::SourceEvent;
        match event {
            SourceEvent::AuthState {
                source,
                connected,
                user_name,
                error,
            } => {
                if let Some(view) = self.source_view_mut(source) {
                    view.connected = connected;
                    view.user_name = user_name;
                    view.error = error;
                    view.login_status = None;
                    self.refresh_needed = true;
                }
            }
            SourceEvent::LoginProgress { source, message } => {
                if let Some(view) = self.source_view_mut(source) {
                    view.error = None;
                    view.login_status = Some(message);
                    self.refresh_needed = true;
                }
            }
            SourceEvent::Roots { source, items } => {
                if let Some(view) = self.source_view_mut(source) {
                    view.roots = items.clone();
                    view.flat = items;
                    view.nav_stack.clear();
                    view.cursor = 0;
                    view.loading = false;
                    self.refresh_needed = true;
                }
            }
            SourceEvent::Children {
                source,
                parent_id,
                items,
                page,
                has_more,
            } => {
                if let Some(view) = self.source_view_mut(source) {
                    if page == 0 {
                        view.expand(&parent_id, items.clone());
                    } else {
                        view.append_page(&parent_id, items.clone());
                    }
                    view.note_page(&parent_id, has_more);
                    view.loading = false;
                }
                if let Some((pending_source, pending_id, play_now)) =
                    self.pending_container_enqueue.clone()
                {
                    if pending_source == source && pending_id == parent_id {
                        let tracks: Vec<(TrackRef, TrackMetadata)> = items
                            .into_iter()
                            .filter_map(crate::sources::BrowseItem::queue_entry)
                            .collect();
                        if !tracks.is_empty() {
                            let count = tracks.len();
                            self.toggle_enqueue_tracks(&tracks, play_now && page == 0);
                            self.set_status(format!("Enqueued {} tracks", count));
                        }
                        if !has_more {
                            self.pending_container_enqueue = None;
                        }
                    }
                }
                self.refresh_needed = true;
            }
            SourceEvent::SearchResults {
                source,
                generation,
                items,
                page,
                ..
            } => {
                if let Some(view) = self.source_view_mut(source) {
                    if view.search_generation == generation {
                        if page == 0 {
                            view.search_all = items;
                            view.search_results.clear();
                            view.arrange_search();
                        } else {
                            view.search_all.extend(items);
                            view.arrange_search();
                        }
                        view.loading = false;
                        self.refresh_needed = true;
                    }
                }
            }
            SourceEvent::LyricsFetched { track, result } => {
                self.handle_lyrics_fetched(track, result)
            }
            SourceEvent::LyricsMatches { track, result } => {
                self.handle_lyrics_matches(track, result)
            }
            SourceEvent::YouTubeTrackUrl { video_id, url, ext } => {
                if self.awaiting_youtube_download(&video_id) {
                    let save_to = crate::sources::ytdlp::YtDlp::cache_dir()
                        .join(format!("{}.{}", video_id, ext));
                    self.load_youtube_audio(crate::audio::player::PlayInput::Stream {
                        url,
                        save_to,
                    });
                    self.refresh_needed = true;
                }
            }
            SourceEvent::Radio { seed, result } => {
                self.radio_loaded(seed, result);
                self.refresh_needed = true;
            }
            SourceEvent::CoverFetched { .. } => {
                self.generate_cover_art_protocol();
                #[cfg(target_os = "linux")]
                self.push_mpris_metadata();
                self.refresh_needed = true;
            }
            SourceEvent::YouTubeTrackDownloaded { video_id, path, .. } => {
                // Matched by video id: a prefetch already in flight for this track
                // absorbs the foreground request, so its generation is not ours.
                if self.awaiting_youtube_download(&video_id) {
                    self.load_youtube_audio(crate::audio::player::PlayInput::File(path));
                    self.refresh_needed = true;
                } else if self
                    .streaming
                    .as_ref()
                    .is_some_and(|st| st.video_id == video_id)
                {
                    // Playing while it downloaded: the whole file tells its quality
                    self.audio_summary = metadata::audio_summary(&path);
                    self.refresh_needed = true;
                }
            }
            SourceEvent::YouTubeTrackStreamable {
                video_id,
                path,
                progress,
            } => {
                // Start playing the partial file; the reader waits for the rest.
                if self.awaiting_youtube_download(&video_id) {
                    self.load_youtube_audio(crate::audio::player::PlayInput::Growing {
                        path,
                        progress: progress.clone(),
                    });
                    self.streaming = Some(StreamingTrack {
                        video_id,
                        generation: self.load_generation,
                        progress,
                    });
                    self.refresh_needed = true;
                }
            }
            SourceEvent::YouTubeDownloadFailed {
                video_id, error, ..
            } => {
                if self.awaiting_youtube_download(&video_id) {
                    self.buffering = false;
                    self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                    self.set_status(format!("YouTube download failed: {}", error));
                    if self.consecutive_failures >= 3 {
                        self.stop();
                        self.set_status("Playback stopped: 3 consecutive track failures");
                    } else if !self.playlist.is_empty() {
                        self.next_track();
                    }
                    self.refresh_needed = true;
                } else if self
                    .streaming
                    .as_ref()
                    .is_some_and(|st| st.video_id == video_id)
                {
                    // Already playing the partial file: it will end where the data stops
                    self.set_status(format!("YouTube download interrupted: {}", error));
                }
            }
            SourceEvent::Error { source, error } => {
                if let Some(view) = self.source_view_mut(source) {
                    view.loading = false;
                    view.error = Some(error.clone());
                    view.drop_partial();
                }
                // The pending enqueue's remaining pages will not arrive
                if self
                    .pending_container_enqueue
                    .as_ref()
                    .is_some_and(|(pending_source, ..)| *pending_source == source)
                {
                    self.pending_container_enqueue = None;
                }
                self.set_status(format!("Remote error: {}", error));
                self.refresh_needed = true;
            }
        }
    }

    /// Scan the music library directory asynchronously.
    pub fn scan_library(&mut self, dir: &str) {
        if self.library.is_empty() {
            self.library_loading = true;
        }
        self.refresh_needed = true;
        let (library_tx, library_rx) = crossbeam_channel::bounded::<Vec<LibraryEntry>>(1);
        self.library_rx = Some(library_rx);
        let dir = dir.to_string();
        let strip = self.config.strip_track_numbers;
        let previous = self.library.clone();
        std::thread::spawn(move || {
            let path = Path::new(&dir);
            if path.is_dir() {
                let lib = library::scan_library(path, strip, &previous);
                // Nothing changed: drop the sender without sending, so the UI keeps
                // its library and the cache file is not rewritten.
                if previous.is_empty() || !library::same_library(&lib, &previous) {
                    let _ = library_tx.send(lib);
                }
            }
        });
    }

    /// Returns the path to the library JSON cache file for the given music directory.
    fn library_cache_path(music_dir: &str) -> Option<std::path::PathBuf> {
        let proj = directories::ProjectDirs::from("", "", "mixed")?;
        let cache_dir = proj.cache_dir().to_path_buf();
        std::fs::create_dir_all(&cache_dir).ok()?;
        // Stable deterministic FNV-1a hash of the music dir path (B3)
        let hash = crate::utils::hash::fnv1a_hex(music_dir);
        Some(cache_dir.join(format!("library_{}.json", hash)))
    }

    /// Load the library from a JSON cache file (fast, no audio-file I/O).
    pub fn load_library_cache(music_dir: &str) -> Option<Vec<LibraryEntry>> {
        let path = Self::library_cache_path(music_dir)?;
        let file = std::fs::File::open(path).ok()?;
        serde_json::from_reader(std::io::BufReader::new(file)).ok()
    }

    /// Save the library to a JSON cache file on a background thread.
    ///
    /// Uses `serde_json::to_writer` + `BufWriter` to stream JSON directly to
    /// disk without materialising a multi-MB string in memory (Item 12).
    /// Spawning a detached thread means the main event loop is never blocked by
    /// disk I/O after a scan completes (Item 13).
    /// Atomic write via temp file + rename prevents corrupted cache on kill/power loss (B7).
    pub fn save_library_cache(library: &[LibraryEntry], music_dir: &str) {
        if let Some(path) = Self::library_cache_path(music_dir) {
            // Clone the library for the background thread. Cover art bytes are
            // excluded from serialization via #[serde(skip)], so this clone is
            // only metadata strings and pathbufs — much smaller than it looks.
            let library_clone: Vec<LibraryEntry> = library.to_vec();
            std::thread::spawn(move || {
                let tmp_path = path.with_extension("json.tmp");
                if let Ok(file) = std::fs::File::create(&tmp_path) {
                    let mut writer = std::io::BufWriter::new(file);
                    use std::io::Write;
                    if serde_json::to_writer(&mut writer, &library_clone).is_ok()
                        && writer.flush().is_ok()
                    {
                        let _ = std::fs::rename(&tmp_path, &path);
                    }
                }
            });
        }
    }

    /// Returns the entries for the currently active directory in local browsing.
    pub fn current_local_entries(&self) -> &[LibraryEntry] {
        let mut cur = self.library.as_slice();
        for (path, _, _) in &self.local_nav_stack {
            let mut found = None;
            for entry in cur {
                if let LibraryEntry::Directory {
                    path: p, children, ..
                } = entry
                {
                    if p == path {
                        found = Some(children.as_slice());
                        break;
                    }
                }
            }
            if let Some(children) = found {
                cur = children;
            } else {
                return &[];
            }
        }
        cur
    }

    /// Returns the breadcrumb string for the current local directory navigation state.
    pub fn current_local_path_display(&self) -> String {
        if self.local_nav_stack.is_empty() {
            "📁 Local Library".to_string()
        } else {
            let trail = self
                .local_nav_stack
                .iter()
                .map(|(_, name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(" / ");
            format!("📁 Local / {}", trail)
        }
    }

    /// Rebuild only the UI-visible flat library (respects current directory level and
    /// the current playlist's enqueue state).
    pub fn rebuild_flat_library_view(&mut self) {
        self.flat_library = self
            .current_local_entries()
            .iter()
            .cloned()
            .map(|entry| {
                let enqueued = entry.all_tracks_enqueued(&self.playlist.entry_ids);
                let (tracks, duration_secs) = entry.totals();
                library::FlatLibraryItem {
                    entry,
                    depth: 0,
                    is_last: false,
                    ancestor_last: Vec::new(),
                    enqueued,
                    tracks,
                    duration_secs,
                }
            })
            .collect();
        if self.library_cursor > self.flat_library.len() {
            self.library_cursor = self.flat_library.len();
        }
    }

    /// Rebuild BOTH flat views. Called only when the raw library data changes
    /// (initial cache load or background scan completion).
    pub fn rebuild_flat_library(&mut self) {
        self.rebuild_flat_library_view();
        // full_flat_library: fully expanded, used for instant fuzzy search.
        self.full_flat_library = library::flatten_library(
            &self.library,
            0,
            Vec::new(),
            &std::collections::HashSet::new(),
            &self.playlist.entry_ids,
        );
    }

    /// Expand a collapsed directory path.
    pub fn expand_dir(&mut self, path: std::path::PathBuf) {
        if self.collapsed_dirs.remove(&path) {
            // Only rebuild the view (not full_flat_library) — dir expand/collapse
            // doesn't change the underlying library data. (Item 7)
            self.rebuild_flat_library_view();
        }
    }

    /// Collapse an expanded directory path.
    pub fn collapse_dir(&mut self, path: std::path::PathBuf) {
        if self.collapsed_dirs.insert(path) {
            self.rebuild_flat_library_view();
        }
    }

    /// Load a saved session, restoring the queue and seeking to saved position.
    pub fn load_session(&mut self) {
        if let Some(mut state) = session::load_session() {
            // Rebuild playlist from saved entries if present, else fallback to legacy paths.
            // `new_index[old]` is where a saved entry landed once missing files are left out.
            let mut new_index: Vec<Option<usize>> = Vec::new();
            if !state.queue.is_empty() {
                for entry in std::mem::take(&mut state.queue) {
                    // Remote tracks are restored without network calls
                    if entry.id.local_path().is_none_or(|path| path.exists()) {
                        new_index.push(Some(self.playlist.len()));
                        self.playlist.add(entry.id, entry.metadata);
                    } else {
                        new_index.push(None);
                    }
                }
            } else {
                use rayon::prelude::*;
                let items: Vec<_> = state
                    .playlist_paths
                    .par_iter()
                    .map(|p| p.exists().then(|| (p.clone(), metadata::read_metadata(p))))
                    .collect();
                for item in items {
                    match item {
                        Some((path, meta)) => {
                            new_index.push(Some(self.playlist.len()));
                            self.playlist.add(path, meta);
                        }
                        None => new_index.push(None),
                    }
                }
            }

            let current = new_index.get(state.current_index).copied().flatten();
            if current.is_none() {
                // The saved track is gone: start at the top, paused, from the beginning
                state.position_ms = 0;
                state.was_playing = false;
            }

            if !self.playlist.is_empty() {
                let current = current.unwrap_or(0).min(self.playlist.len() - 1);
                self.playlist.repeat = state.repeat_mode;
                let order: Vec<usize> = state
                    .play_order
                    .iter()
                    .filter_map(|&old| new_index.get(old).copied().flatten())
                    .collect();
                let mut seen = vec![false; self.playlist.len()];
                let valid_order = order.len() == self.playlist.len()
                    && order
                        .iter()
                        .all(|&i| !std::mem::replace(&mut seen[i], true));
                if valid_order {
                    // Keeps "play next" and the shuffle order across restarts
                    self.playlist.shuffle = state.shuffle;
                    self.playlist.current = order.iter().position(|&i| i == current).unwrap_or(0);
                    self.playlist.play_order = order;
                    *self.playlist.cached_visual_items.borrow_mut() = None;
                } else {
                    self.playlist.current = current;
                    self.playlist.set_shuffle(state.shuffle);
                }
                if let Some(p) = self.player.as_mut() {
                    p.set_volume(state.volume)
                };

                // Sync queue cursor with loaded track
                self.queue_cursor = self.playlist.current_real_index().unwrap_or(0);

                // Load the track but always start paused
                if let Some(entry) = self.playlist.current_entry() {
                    let start_pos = if state.position_ms > 0 {
                        Some(state.position_ms)
                    } else {
                        None
                    };
                    let load_ok = if let Some(path) = entry.id.local_path() {
                        if let Some(player) = self.player.as_mut() {
                            let ok = player.load_track_with_pos(path, start_pos).is_ok();
                            self.load_generation = player.generation;
                            ok
                        } else {
                            false
                        }
                    } else {
                        false
                    };

                    if load_ok {
                        self.stopped = false;
                        self.set_now_playing_meta();
                        self.load_lyrics_for_current();
                        self.generate_cover_art_protocol();
                        if let Some(player) = self.player.as_mut() {
                            if !state.was_playing {
                                player.pause(); // restore paused state
                            }
                        }
                        // Set duration from metadata if rodio didn't report it
                        let duration = self.player.as_ref().map(|p| p.duration_ms()).unwrap_or(0);
                        if duration == 0 {
                            if let Some(ref meta) = self.now_playing_meta {
                                if let Some(dur) = meta.duration {
                                    if let Some(player) = self.player.as_mut() {
                                        player.set_duration_ms(dur.as_millis() as u64);
                                    }
                                }
                            }
                        }
                        self.push_mpris_metadata();
                        self.push_mpris_playback();
                        self.active_panel = ActivePanel::NowPlaying;
                        self.refresh_needed = true;
                    } else if !entry.id.is_local() {
                        // A streamed track is not loaded at startup: show it, and let
                        // Play start it (it begins from the start).
                        self.stopped = true;
                        self.set_now_playing_meta();
                        self.generate_cover_art_protocol();
                        self.push_mpris_metadata();
                        self.refresh_needed = true;
                    }
                }
            }
        }
    }

    /// Save current state as a session.
    pub fn save_state(&self) {
        let state = SessionState {
            queue: self.playlist.entries.clone(),
            playlist_paths: self.playlist.paths(),
            current_index: self.playlist.current_real_index().unwrap_or(0),
            play_order: self.playlist.play_order.clone(),
            position_ms: self.player().map(|p| p.elapsed_ms()).unwrap_or(0),
            was_playing: self.player().map(|p| p.is_playing()).unwrap_or(false),
            volume: self.player().map(|p| p.volume()).unwrap_or(100),
            repeat_mode: self.playlist.repeat,
            shuffle: self.playlist.shuffle,
        };
        session::save_session(&state);
    }

    /// Set the now-playing metadata from current playlist entry.
    fn set_now_playing_meta(&mut self) {
        self.now_playing_meta = self.playlist.current_entry().map(|e| e.metadata.clone());
        self.audio_summary = match self.playlist.current_entry().map(|e| &e.id) {
            Some(TrackRef::Local(path)) => metadata::audio_summary(path),
            // The quality the Spotify player asks for (see spotify_backend)
            Some(TrackRef::Spotify(_)) => Some("Ogg Vorbis · 320 kbps".to_string()),
            // Known once its download starts (see load_youtube_audio)
            _ => None,
        };
    }

    /// Start loading the cover of the current track. Decoding and the PNG save run on a
    /// worker thread; `poll_cover` installs the result.
    pub fn generate_cover_art_protocol(&mut self) {
        self.current_cover_protocol = None;
        self.cover_image = None;
        self.cover_generation = self.cover_generation.wrapping_add(1);
        let generation = self.cover_generation;

        let Some(entry) = self.playlist.current_entry() else {
            self.cover_rx = None;
            self.push_cover_art_url(String::new());
            return;
        };
        let local = entry.id.local_path().map(|p| p.to_path_buf());
        let title_key = entry
            .metadata
            .title
            .clone()
            .unwrap_or_else(|| "unknown".to_string());
        let remote_url = entry
            .metadata
            .cover_url
            .as_deref()
            .map(crate::sources::youtube::full_size_cover);

        let (tx, rx) = crossbeam_channel::bounded(1);
        if let Some(path) = local {
            self.cover_rx = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(load_local_cover(generation, &path, &title_key));
            });
        } else if let Some(cover_url) = remote_url {
            let cached_path = remote_cover_cache_path(&cover_url);
            if cached_path.exists() {
                self.cover_rx = Some(rx);
                std::thread::spawn(move || {
                    let image = image::open(&cached_path).ok();
                    let _ = tx.send(CoverResult {
                        generation,
                        art_path: image.is_some().then_some(cached_path),
                        image,
                        is_temp: false,
                    });
                });
            } else {
                self.cover_rx = None;
                self.push_cover_art_url(String::new());
                if let Some(ref rt) = self.source_runtime {
                    let _ = rt.send(crate::sources::SourceRequest::FetchCover { url: cover_url });
                }
            }
        } else {
            self.cover_rx = None;
            self.push_cover_art_url(String::new());
        }
    }

    /// Install a finished cover load (called every tick).
    fn poll_cover(&mut self) {
        let Some(result) = self.cover_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.cover_rx = None;
        if result.generation != self.cover_generation {
            return;
        }
        // A new temp cover replaces (and cleans up) the previous one
        let new_temp = result.is_temp.then(|| result.art_path.clone()).flatten();
        if let Some(old) = self.last_cover_tmp_path.take() {
            if new_temp.as_deref().map(|p| p.to_string_lossy()) != Some(old.as_str().into()) {
                let _ = std::fs::remove_file(&old);
            }
        }
        self.last_cover_tmp_path = new_temp.map(|p| p.to_string_lossy().into_owned());
        self.cover_image = result.image;
        self.rebuild_cover_protocol();
        self.push_cover_art_url(result.art_path.map(|p| file_url(&p)).unwrap_or_default());
        self.refresh_needed = true;
    }

    /// Rebuild the render protocol from the decoded cover (e.g. after a resize).
    pub fn rebuild_cover_protocol(&mut self) {
        self.current_cover_protocol = match (&self.picker, &self.cover_image) {
            (Some(picker), Some(img)) => Some(picker.new_resize_protocol(img.clone())),
            _ => None,
        };
    }

    /// Push the cover's URL to MPRIS (Linux only).
    fn push_cover_art_url(&mut self, art_url: String) {
        #[cfg(target_os = "linux")]
        if let Some(ref state) = self.mpris_state {
            if let Ok(mut meta) = state.metadata.write() {
                meta.art_url = art_url;
            }
            self.trigger_mpris_update();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = art_url;
    }

    pub fn play_current(&mut self) {
        self.warn_if_no_audio();
        self.stopped = false;
        self.pending_pause = false;
        self.prefetched_video_id = None;
        self.prefetched_spotify_uri = None;
        self.streaming = None;
        self.lyrics_scroll = 0;
        self.pending_seek = None;
        self.last_seek_input = None;
        self.last_lyric_line = None;
        self.force_terminal_clear = true;
        let current_track = self.playlist.current_entry().map(|e| e.id.clone());
        // Whatever plays now, the YouTube tracks after it get ready
        self.prepare_upcoming_youtube();
        if let Some(track_ref) = current_track {
            match track_ref {
                TrackRef::Local(path) => {
                    let mut gen = 0;
                    let load_res = self.player.as_mut().map(|player| {
                        let res = player.load_with_pos(path.clone(), None);
                        gen = player.generation;
                        res
                    });
                    self.load_generation = gen;

                    if let Some(res) = load_res {
                        match res {
                            Ok(()) => {
                                self.buffering = false;
                                self.set_now_playing_meta();
                                self.load_lyrics_for_current();
                                self.generate_cover_art_protocol();
                                self.push_mpris_metadata();
                                self.push_mpris_playback();

                                // Sync queue cursor with currently playing track
                                self.queue_cursor = self.playlist.current_real_index().unwrap_or(0);

                                // Send native desktop notification if enabled
                                if self.config.desktop_notifications {
                                    if let Some(ref meta) = self.now_playing_meta {
                                        let title =
                                            meta.display_title(self.config.strip_track_numbers);
                                        let artist = meta.display_artist();
                                        let album = meta.display_album();
                                        crate::sys::notifications::show_notification(
                                            title, artist, album,
                                        );
                                    }
                                }

                                // Update terminal title
                                if let Some(ref meta) = self.now_playing_meta {
                                    let title = format!(
                                        "mixed: {} - {}",
                                        meta.display_artist(),
                                        meta.display_title(self.config.strip_track_numbers)
                                    );
                                    let safe_title =
                                        crate::utils::sanitizer::sanitize_terminal_title(&title);
                                    print!("\x1b]0;{}\x07", safe_title);
                                    let _ = std::io::Write::flush(&mut std::io::stdout());
                                }

                                // Set duration from metadata if rodio didn't report it
                                let duration =
                                    self.player.as_ref().map(|p| p.duration_ms()).unwrap_or(0);
                                if duration == 0 {
                                    if let Some(ref meta) = self.now_playing_meta {
                                        if let Some(dur) = meta.duration {
                                            if let Some(player) = self.player.as_mut() {
                                                player.set_duration_ms(dur.as_millis() as u64);
                                            }
                                        }
                                    }
                                }
                                self.refresh_needed = true;
                            }
                            Err(e) => {
                                self.set_status(format!("Error: {}", e));
                            }
                        }
                    }
                }
                TrackRef::Spotify(uri) => {
                    self.set_now_playing_meta();
                    self.queue_cursor = self.playlist.current_real_index().unwrap_or(0);
                    if !self.spotify_view.connected {
                        self.stop();
                        self.buffering = false;
                        self.set_status(
                            "Spotify not connected. Switch to Spotify (Ctrl+2/Alt+2) to log in.",
                        );
                        self.push_mpris_metadata();
                        self.push_mpris_playback();
                        self.refresh_needed = true;
                        return;
                    }
                    self.buffering = true;
                    if let Some(player) = self.player.as_mut() {
                        let dur_ms = self
                            .now_playing_meta
                            .as_ref()
                            .and_then(|m| m.duration)
                            .map(|d| d.as_millis() as u64);
                        let _ = player.load_with_pos_and_duration(
                            crate::audio::player::PlayInput::Spotify(uri.clone()),
                            None,
                            dur_ms,
                        );
                        self.load_generation = player.generation;
                    }
                    // Clears what the previous track showed and requests this track's
                    // lyrics and cover. Spotify's own lyrics need the session that the
                    // load above connects, so this comes after it.
                    self.load_lyrics_for_current();
                    self.generate_cover_art_protocol();
                    self.push_mpris_metadata();
                    self.push_mpris_playback();
                    self.refresh_needed = true;
                }
                TrackRef::YouTube(vid) => {
                    self.queue_cursor = self.playlist.current_real_index().unwrap_or(0);
                    self.set_now_playing_meta();
                    self.push_mpris_metadata();
                    self.push_mpris_playback();

                    if let Some(cached_path) = crate::sources::ytdlp::YtDlp::find_cached(&vid) {
                        crate::sources::ytdlp::YtDlp::mark_played(&cached_path);
                        self.load_youtube_audio(crate::audio::player::PlayInput::File(cached_path));
                    } else {
                        self.buffering = true;
                        let next_gen = if let Some(player) = self.player.as_mut() {
                            player.stop();
                            player.next_generation()
                        } else {
                            self.load_generation.wrapping_add(1)
                        };
                        self.load_generation = next_gen;
                        if let Some(ref runtime) = self.source_runtime {
                            let _ =
                                runtime.send(crate::sources::SourceRequest::StreamYouTubeTrack {
                                    video_id: vid.clone(),
                                    generation: next_gen,
                                });
                        }
                    }
                    self.refresh_needed = true;
                }
            }
        } else {
            self.stop();
            self.now_playing_meta = None;
            self.current_cover_protocol = None;
            self.clear_lyrics();
            self.refresh_needed = true;
        }
    }

    /// After a stop nothing is loaded any more, so playing means starting the
    /// current track again. Returns false if playback was not stopped.
    fn restart_if_stopped(&mut self) -> bool {
        let restart = self.stopped && !self.playlist.is_empty();
        if restart {
            self.play_current();
            self.refresh_needed = true;
        }
        restart
    }

    pub fn play(&mut self) {
        if self.restart_if_stopped() {
            return;
        }
        self.stopped = false;
        self.pending_pause = false;
        if let Some(p) = self.player.as_mut() {
            p.play()
        };
        self.push_mpris_playback();
        self.refresh_needed = true;
    }

    pub fn pause(&mut self) {
        self.pending_pause = self.buffering;
        if let Some(p) = self.player.as_mut() {
            p.pause()
        };
        self.push_mpris_playback();
        self.refresh_needed = true;
    }

    pub fn stop(&mut self) {
        self.stopped = true;
        self.lyrics_scroll = 0;
        if let Some(p) = self.player.as_mut() {
            p.stop()
        };
        self.push_mpris_playback();
        self.refresh_needed = true;
    }

    pub fn volume_up(&mut self) {
        self.warn_if_no_audio();
        if let Some(p) = self.player.as_mut() {
            p.volume_up()
        };
        self.push_mpris_playback();
        self.refresh_needed = true;
    }

    pub fn volume_down(&mut self) {
        self.warn_if_no_audio();
        if let Some(p) = self.player.as_mut() {
            p.volume_down()
        };
        self.push_mpris_playback();
        self.refresh_needed = true;
    }

    pub fn seek(&mut self, pos_ms: u64) {
        if let Some(p) = self.player.as_mut() {
            p.seek(pos_ms)
        };
        #[cfg(target_os = "linux")]
        if let Some(ref state) = self.mpris_state {
            let pos_us = pos_ms as i64 * 1000;
            state.position_us.store(pos_us, Ordering::Relaxed);
            state.seek_target.store(pos_us, Ordering::Relaxed);
        }
        self.trigger_mpris_update();
        self.force_terminal_clear = true;
        self.refresh_needed = true;
    }

    pub fn trigger_mpris_update(&mut self) {
        #[cfg(target_os = "linux")]
        {
            // Idempotent: only reset the debounce timer if this is a *new* trigger.
            // Prevents chained calls (e.g. push_mpris_metadata → push_mpris_playback)
            // from resetting the timer and delaying the actual D-Bus emit. (Item 8)
            if !self.pending_mpris_update {
                self.last_mpris_trigger = Some(std::time::Instant::now());
            }
            self.pending_mpris_update = true;
        }
    }

    pub fn toggle_pause(&mut self) {
        self.warn_if_no_audio();
        if self.restart_if_stopped() {
            return;
        }
        if self.buffering {
            self.pending_pause = !self.pending_pause;
        }
        if let Some(p) = self.player.as_mut() {
            let was_paused = p.is_paused();
            p.toggle_pause();
            if was_paused {
                self.stopped = false;
            }
        };
        self.push_mpris_playback();
        self.refresh_needed = true;
    }

    /// Skip to the next track at the user's request. Unlike the end of a track,
    /// this leaves the last track of the queue playing.
    pub fn skip_to_next(&mut self) {
        if !self.playlist.is_empty() && !self.playlist.can_go_next() {
            self.set_status("This is the last track of the queue");
            return;
        }
        if self.playlist.is_empty() || !self.playlist.skip_next() {
            self.next_track();
            return;
        }
        self.play_current();
        self.refresh_needed = true;
    }

    pub fn next_track(&mut self) {
        if self.playlist.is_empty() {
            self.stop();
            print!("\x1b]0;mixed\x07");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            self.refresh_needed = true;
            return;
        }

        if !self.playlist.advance_track() {
            self.stop();
            self.refresh_needed = true;
            return;
        }

        self.play_current();
        self.refresh_needed = true;
    }

    pub fn prev_track(&mut self) {
        if self.playlist.is_empty() {
            return;
        }
        // If track has been playing for more than 3 seconds, restart current track
        // (not when stopped/finished or the length is unknown: elapsed is meaningless).
        let duration_known = self.player().is_some_and(|p| p.duration_ms() > 0);
        if !self.stopped && duration_known && self.display_elapsed_secs() > 3.0 {
            self.seek_to_ratio(0.0);
            self.refresh_needed = true;
            return;
        }
        self.playlist.skip_prev();
        self.play_current();
        self.refresh_needed = true;
    }

    pub fn toggle_shuffle(&mut self) {
        self.playlist.set_shuffle(!self.playlist.shuffle);
        #[cfg(target_os = "linux")]
        if let Some(ref mpris) = self.mpris_state {
            mpris
                .shuffle
                .store(self.playlist.shuffle, Ordering::Relaxed);
            mpris
                .can_go_next
                .store(self.playlist.can_go_next(), Ordering::Relaxed);
            mpris
                .can_go_previous
                .store(self.playlist.can_go_previous(), Ordering::Relaxed);
            self.trigger_mpris_update();
        }
        self.refresh_needed = true;
    }

    pub fn cycle_repeat(&mut self) {
        self.playlist.repeat = self.playlist.repeat.next();
        #[cfg(target_os = "linux")]
        if let Some(ref mpris) = self.mpris_state {
            let loop_status = match self.playlist.repeat {
                RepeatMode::Off => 0,
                RepeatMode::Track => 1,
                RepeatMode::Queue => 2,
            };
            mpris.loop_status.store(loop_status, Ordering::Relaxed);
            mpris
                .can_go_next
                .store(self.playlist.can_go_next(), Ordering::Relaxed);
            mpris
                .can_go_previous
                .store(self.playlist.can_go_previous(), Ordering::Relaxed);
            self.trigger_mpris_update();
        }
        self.refresh_needed = true;
    }

    pub fn toggle_visualizer(&mut self) {
        self.visualizer_mode = self.visualizer_mode.toggle();
        self.refresh_needed = true;
    }

    pub fn switch_source(&mut self, new_source: SourceTab) {
        if self.source == new_source {
            return;
        }

        // Save current panel and cursors
        let cur_idx = self.source.index();
        self.source_memory[cur_idx] = PanelMemory {
            panel: self.active_panel,
            queue_cursor: self.queue_cursor,
            library_cursor: self.library_cursor,
            search_cursor: self.search_cursor,
        };

        // Switch source
        self.source = new_source;

        // Restore panel and cursors from memory
        let new_idx = new_source.index();
        let mem = self.source_memory[new_idx];
        self.active_panel = mem.panel;
        self.queue_cursor = mem.queue_cursor;
        self.library_cursor = mem.library_cursor;
        self.search_cursor = mem.search_cursor;

        if self.searching {
            self.searching = false;
            self.search_query.clear();
        }

        if self.source == SourceTab::Unified
            && (self.active_panel == ActivePanel::Library
                || self.active_panel == ActivePanel::Search)
        {
            self.active_panel = ActivePanel::Queue;
        }

        self.refresh_needed = true;
    }

    pub fn next_panel(&mut self) {
        let tabs = tabs_for(self.source);
        if let Some(pos) = tabs.iter().position(|(_, _, p)| *p == self.active_panel) {
            let next_idx = (pos + 1) % tabs.len();
            self.active_panel = tabs[next_idx].2;
        } else if let Some(first) = tabs.first() {
            self.active_panel = first.2;
        }
        self.refresh_needed = true;
    }

    pub fn prev_panel(&mut self) {
        let tabs = tabs_for(self.source);
        if let Some(pos) = tabs.iter().position(|(_, _, p)| *p == self.active_panel) {
            let prev_idx = if pos == 0 { tabs.len() - 1 } else { pos - 1 };
            self.active_panel = tabs[prev_idx].2;
        } else if let Some(first) = tabs.first() {
            self.active_panel = first.2;
        }
        self.refresh_needed = true;
    }

    /// Tick update — called every 250 ms (progress bar + auto-advance).
    pub fn tick(&mut self) {
        self.poll_cover();
        // Read player state once per tick into locals — avoids calling self.player()
        // 4–6 times with redundant atomic loads and Option unwraps. (Item 4)
        let (is_playing, is_paused) = self
            .player()
            .map(|p| (p.is_playing(), p.is_paused()))
            .unwrap_or((false, false));
        let playing_and_not_paused = is_playing && !is_paused;

        // Mark dirty when actively playing (progress bar must advance)
        // OR when the visualizer has non-trivial energy (bars still decaying).
        if playing_and_not_paused {
            self.refresh_needed = true;
        } else if let Ok(bars) = self.visualizer_bars.try_read() {
            if bars.iter().any(|&b| b > 0.001) {
                self.refresh_needed = true;
            }
        }

        // Track lyric line transition for clean repaint without cursor drift
        let active_lyric = self
            .current_lyrics
            .as_ref()
            .map(|l| l.find_active_line(self.display_elapsed_secs()));

        if active_lyric != self.last_lyric_line {
            self.last_lyric_line = active_lyric;
            self.refresh_needed = true;
            if self.show_full_lyrics {
                self.force_terminal_clear = true;
            }
        }

        // Auto-advance is handled event-driven via PlayerEvent::Finished (Phase 3)

        // Prefetch next YouTube track or preload next Spotify track if current track progress > 50%
        let duration = self.player.as_ref().map(|p| p.duration_ms()).unwrap_or(0);
        let elapsed = self.player.as_ref().map(|p| p.elapsed_ms()).unwrap_or(0);
        if duration > 0 && elapsed * 2 >= duration {
            if let Some(next_entry) = self.playlist.peek_next_entry() {
                match next_entry.id {
                    TrackRef::YouTube(ref next_vid) => {
                        if self.prefetched_video_id.as_deref() != Some(next_vid.as_str()) {
                            self.prefetched_video_id = Some(next_vid.clone());
                            if crate::sources::ytdlp::YtDlp::find_cached(next_vid).is_some() {
                                // already cached: nothing to download
                            } else if let Some(ref runtime) = self.source_runtime {
                                let _ = runtime.send(
                                    crate::sources::SourceRequest::DownloadYouTubeTrack {
                                        video_id: next_vid.clone(),
                                        generation: 0,
                                    },
                                );
                            }
                        }
                    }
                    TrackRef::Spotify(ref uri)
                        if self.prefetched_spotify_uri.as_deref() != Some(uri.as_str()) =>
                    {
                        self.prefetched_spotify_uri = Some(uri.clone());
                        if let Some(ref player) = self.player {
                            player.preload_spotify(uri.clone());
                        }
                    }
                    _ => {}
                }
            }
        }

        // Update MPRIS position (Linux only)
        #[cfg(target_os = "linux")]
        self.push_mpris_position();

        // Debounce MPRIS properties changed signal (Linux only)
        #[cfg(target_os = "linux")]
        if self.pending_mpris_update {
            if let Some(last) = self.last_mpris_trigger {
                if last.elapsed().as_millis() > 300 {
                    if let Some(ref tx) = self.mpris_update_tx {
                        let _ = tx.send(());
                    }
                    self.pending_mpris_update = false;
                }
            }
        }

        // Auto-dismiss status message after 3 seconds (B1/Q1)
        if let Some(at) = self.status_msg_at {
            let sticky = self.audio_missing() && self.status_msg.as_deref() == Some(NO_AUDIO_MSG);
            if at.elapsed().as_secs() >= 3 && !sticky {
                self.status_msg = None;
                self.status_msg_at = None;
                self.refresh_needed = true;
            }
        }
    }

    /// Push metadata to MPRIS (Linux only).
    #[cfg(target_os = "linux")]
    fn push_mpris_metadata(&mut self) {
        if let Some(ref state) = self.mpris_state {
            if let Some(ref meta) = self.now_playing_meta {
                {
                    if let Ok(mut s) = state.metadata.write() {
                        s.title = meta
                            .display_title(self.config.strip_track_numbers)
                            .to_string();
                        s.artist = meta.display_artist().to_string();
                        s.album = meta.display_album().to_string();
                        if let Some(entry) = self.playlist.current_entry() {
                            let (url, id_suffix) = match &entry.id {
                                TrackRef::Local(p) => {
                                    let u = file_url(p);
                                    use std::hash::{Hash, Hasher};
                                    let mut hasher =
                                        std::collections::hash_map::DefaultHasher::new();
                                    p.hash(&mut hasher);
                                    (u, format!("local_{:016x}", hasher.finish()))
                                }
                                TrackRef::Spotify(uri) => {
                                    let id = uri.strip_prefix("spotify:track:").unwrap_or(uri);
                                    let u = format!("https://open.spotify.com/track/{}", id);
                                    let safe_id: String = id
                                        .chars()
                                        .map(|c| if c.is_alphanumeric() { c } else { '_' })
                                        .collect();
                                    (u, format!("spotify_{}", safe_id))
                                }
                                TrackRef::YouTube(id) => {
                                    let u = format!("https://music.youtube.com/watch?v={}", id);
                                    let safe_id: String = id
                                        .chars()
                                        .map(|c| if c.is_alphanumeric() { c } else { '_' })
                                        .collect();
                                    (u, format!("youtube_{}", safe_id))
                                }
                            };
                            s.url = url;
                            s.track_id = format!("/org/mpris/MediaPlayer2/Track/{}", id_suffix);
                        }
                        // art_url is set by generate_cover_art_protocol
                    }
                }

                state.length_us.store(
                    meta.duration
                        .map(|d| d.as_micros() as i64)
                        .unwrap_or_else(|| {
                            (self.player().map(|p| p.duration_ms()).unwrap_or(0) * 1000) as i64
                        }),
                    Ordering::Relaxed,
                );
                state.loop_status.store(
                    match self.playlist.repeat {
                        RepeatMode::Off => 0,
                        RepeatMode::Track => 1,
                        RepeatMode::Queue => 2,
                    },
                    Ordering::Relaxed,
                );
                state.can_play.store(true, Ordering::Relaxed);
                state.can_pause.store(true, Ordering::Relaxed);
                state
                    .can_go_next
                    .store(self.playlist.can_go_next(), Ordering::Relaxed);
                state
                    .can_go_previous
                    .store(self.playlist.can_go_previous(), Ordering::Relaxed);
            }
            self.trigger_mpris_update();
        }
    }

    /// Push playback status to MPRIS (Linux only).
    #[cfg(target_os = "linux")]
    pub fn push_mpris_playback(&mut self) {
        if let Some(ref state) = self.mpris_state {
            let status = if self.player().map(|p| p.is_paused()).unwrap_or(false) {
                2 // Paused
            } else if self.player().map(|p| p.is_playing()).unwrap_or(false) {
                1 // Playing
            } else {
                0 // Stopped
            };
            state.playback_status.store(status, Ordering::Relaxed);
            state.volume.store(
                (self.player().map(|p| p.volume()).unwrap_or(100) as f64 / 100.0).to_bits(),
                Ordering::Relaxed,
            );
            self.trigger_mpris_update();
        }
    }

    /// Push position to MPRIS (Linux only).
    #[cfg(target_os = "linux")]
    fn push_mpris_position(&mut self) {
        let mut length_changed = false;
        if let Some(ref state) = self.mpris_state {
            state.position_us.store(
                (self.player().map(|p| p.elapsed_ms()).unwrap_or(0) * 1000) as i64,
                Ordering::Relaxed,
            );
            let decoded_length_us =
                (self.player().map(|p| p.duration_ms()).unwrap_or(0) * 1000) as i64;
            if decoded_length_us > 0 && state.length_us.load(Ordering::Relaxed) != decoded_length_us
            {
                state.length_us.store(decoded_length_us, Ordering::Relaxed);
                length_changed = true;
            }
        }
        if length_changed {
            self.trigger_mpris_update();
        }
    }

    // ── Non-Linux no-op stubs so call sites compile on all platforms ─────────

    #[cfg(not(target_os = "linux"))]
    fn push_mpris_metadata(&mut self) {}

    #[cfg(not(target_os = "linux"))]
    pub fn push_mpris_playback(&mut self) {}

    #[cfg(not(target_os = "linux"))]
    fn push_mpris_position(&mut self) {}

    // ── Android notification helpers ──────────────────────────────────────────

    /// Unified helper to toggle enqueuing a slice of tracks.
    /// If all tracks are already in the playlist, they are dequeued.
    /// Otherwise, any missing tracks are sorted by album and enqueued.
    pub fn toggle_enqueue_tracks(&mut self, tracks: &[(TrackRef, TrackMetadata)], play_now: bool) {
        if tracks.is_empty() {
            return;
        }

        let all_enqueued = tracks
            .iter()
            .all(|(id, _)| self.playlist.entry_ids.contains(id));
        let was_empty = self.playlist.is_empty();
        let old_len = self.playlist.len();

        if all_enqueued && play_now {
            // Play now never dequeues: jump to the first of these tracks.
            let first = &tracks[0].0;
            if let Some(real) = self.playlist.entries.iter().position(|e| &e.id == first) {
                if let Some(pos) = self.playlist.play_order.iter().position(|&o| o == real) {
                    self.playlist.current = pos;
                    self.play_current();
                    self.active_panel = ActivePanel::NowPlaying;
                }
            }
        } else if all_enqueued {
            // Dequeue: remove all matching tracks from the playlist
            let remove_set: std::collections::HashSet<_> =
                tracks.iter().map(|(id, _)| id.clone()).collect();
            let mut i = 0;
            let mut current_removed = false;
            let mut queue_over = false;
            while i < self.playlist.len() {
                if remove_set.contains(&self.playlist.entries[i].id) {
                    let is_current = Some(i) == self.playlist.current_real_index();
                    let over = self.playlist.remove(i);
                    if is_current {
                        current_removed = true;
                        queue_over |= over;
                    }
                } else {
                    i += 1;
                }
            }
            if self.playlist.is_empty() {
                self.clear_playlist();
                return;
            }
            if queue_over {
                self.stop();
            } else if current_removed {
                self.play_current();
            }
            if self.queue_cursor >= self.playlist.len() && !self.playlist.is_empty() {
                self.queue_cursor = self.playlist.len() - 1;
            }
        } else {
            // Enqueue: add all tracks not already in the playlist
            let mut to_add: Vec<(TrackRef, TrackMetadata)> = tracks
                .iter()
                .filter(|(id, _)| !self.playlist.entry_ids.contains(id))
                .cloned()
                .collect();

            // Sort tracks by album (A1)
            crate::data::playlist::sort_tracks_by_album(&mut to_add);

            for (id, meta) in to_add {
                self.playlist.add(id, meta);
            }

            if play_now && self.playlist.len() > old_len {
                if let Some(pos) = self.playlist.play_order.iter().position(|&o| o == old_len) {
                    self.playlist.current = pos;
                } else {
                    self.playlist.current = old_len;
                }
                self.play_current();
                self.active_panel = ActivePanel::NowPlaying;
            } else if was_empty && !self.playlist.is_empty() {
                self.play_current();
                self.active_panel = ActivePanel::NowPlaying;
            }
        }
    }

    /// Enqueue the selected library entry.
    pub fn library_enqueue_selected(&mut self, play_now: bool) {
        self.refresh_needed = true;

        if self.library_cursor == 0 {
            // ".." or root: toggle all library tracks
            let all_tracks: Vec<(TrackRef, TrackMetadata)> = self
                .flat_library
                .iter()
                .filter_map(|item| {
                    if let LibraryEntry::Track { path, metadata, .. } = &item.entry {
                        Some((TrackRef::Local(path.clone()), metadata.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            self.toggle_enqueue_tracks(&all_tracks, play_now);
            self.rebuild_flat_library_view();
            return;
        }

        let entry_idx = self.library_cursor - 1;
        if entry_idx >= self.flat_library.len() {
            return;
        }

        let entry = self.flat_library[entry_idx].entry.clone();
        match entry {
            LibraryEntry::Directory { .. } => {
                let tracks = entry.get_all_tracks();
                self.toggle_enqueue_tracks(&tracks, play_now);
            }
            LibraryEntry::Track { path, metadata, .. } => {
                let tracks = [(TrackRef::Local(path), metadata)];
                self.toggle_enqueue_tracks(&tracks, play_now);
            }
        }
        self.rebuild_flat_library_view();
    }

    /// Enqueue the selected search result.
    pub fn search_enqueue_selected(&mut self, play_now: bool) {
        self.refresh_needed = true;
        if self.search_cursor >= self.search_results.len() {
            return;
        }

        let entry = self.search_results[self.search_cursor].clone();
        match entry {
            LibraryEntry::Directory { .. } => {
                let tracks = entry.get_all_tracks();
                self.toggle_enqueue_tracks(&tracks, play_now);
            }
            LibraryEntry::Track { path, metadata, .. } => {
                let tracks = [(TrackRef::Local(path), metadata)];
                self.toggle_enqueue_tracks(&tracks, play_now);
            }
        }
        self.rebuild_flat_library_view();
    }

    /// Navigate up one directory level ("cd .."). Returns true if handled.
    pub fn navigate_folder_up(&mut self) -> bool {
        if self.active_panel != ActivePanel::Library {
            return false;
        }
        if self.source == SourceTab::Local {
            if let Some((_, _, saved_cursor)) = self.local_nav_stack.pop() {
                self.rebuild_flat_library_view();
                self.library_cursor = saved_cursor.min(self.flat_library.len().max(1));
                self.refresh_needed = true;
                return true;
            }
        } else if self.source == SourceTab::Spotify || self.source == SourceTab::YouTube {
            if let Some(view) = self.active_source_view_mut() {
                if view.navigate_up() {
                    self.refresh_needed = true;
                    return true;
                }
            }
        }
        false
    }

    pub fn toggle_container_expansion(&mut self) -> bool {
        if self.active_panel == ActivePanel::Library && self.source == SourceTab::Local {
            if self.library_cursor > 0 {
                let idx = self.library_cursor - 1;
                if idx < self.flat_library.len() {
                    let entry = &self.flat_library[idx].entry;
                    if entry.is_dir() {
                        let path = entry.path().to_path_buf();
                        let name = entry.name().to_string();
                        // Drill down ("cd") into the local directory
                        self.local_nav_stack.push((path, name, self.library_cursor));
                        self.library_cursor = 1;
                        self.rebuild_flat_library_view();
                        self.refresh_needed = true;
                        return true;
                    }
                }
            }
        } else if (self.source == SourceTab::Spotify || self.source == SourceTab::YouTube)
            && (self.active_panel == ActivePanel::Library
                || self.active_panel == ActivePanel::Search)
        {
            let panel = self.active_panel;
            let item = match self.active_source_view_mut() {
                Some(view) => {
                    if panel == ActivePanel::Search {
                        view.search_results.get(view.search_cursor).cloned()
                    } else {
                        view.flat.get(view.cursor).cloned()
                    }
                }
                None => None,
            };

            if let Some(item) = item {
                if item.is_container {
                    if let Some(view) = self.active_source_view_mut() {
                        let in_cache = view.drill_down(&item);
                        if !in_cache {
                            if let Some(ref rt) = self.source_runtime {
                                let _ = rt.send(crate::sources::SourceRequest::FetchChildren {
                                    source: self.source,
                                    parent_id: item.id.clone(),
                                    page: 0,
                                });
                            }
                        }
                    }
                    self.refresh_needed = true;
                    return true;
                }
            }
        }
        false
    }

    /// Enqueue or interact with the selected remote item (Spotify or YouTube).
    pub fn remote_enqueue_selected(&mut self, play_now: bool, play_next: bool) {
        let panel = self.active_panel;
        let source = self.source;
        let (item, is_login_action) = match self.active_source_view_mut() {
            Some(view) => {
                if panel == ActivePanel::Search {
                    if source == SourceTab::Spotify && !view.connected {
                        self.set_status(
                            "Spotify not connected. Switch to Library (F3) to sign in.",
                        );
                        (None, false)
                    } else {
                        let item = view.search_results.get(view.search_cursor).cloned();
                        (item, false)
                    }
                } else if view.awaiting_login_input {
                    let input = view.login_input.trim().to_string();
                    view.awaiting_login_input = false;
                    view.loading = true;
                    // Signing in again (Spotify, with another Client ID) replaces the session
                    view.connected = false;
                    if let Some(ref rt) = self.source_runtime {
                        let _ = rt.send(crate::sources::SourceRequest::Login {
                            source,
                            payload: input,
                        });
                    }
                    (None, true)
                } else if !view.connected {
                    if source == SourceTab::Spotify {
                        // Immediately launch browser OAuth with default official client ID
                        view.loading = true;
                        if let Some(ref rt) = self.source_runtime {
                            let _ = rt.send(crate::sources::SourceRequest::Login {
                                source,
                                payload: String::new(),
                            });
                        }
                    } else {
                        // A browser window that only mixed uses; `c` pastes a cookie instead
                        view.loading = true;
                        view.error = None;
                        view.login_status = Some("Opening a browser window…".to_string());
                        if let Some(ref rt) = self.source_runtime {
                            let _ = rt.send(crate::sources::SourceRequest::BrowserLogin(source));
                        }
                    }
                    (None, true)
                } else {
                    let item = view.flat.get(view.cursor).cloned();
                    (item, false)
                }
            }
            None => (None, false),
        };

        if is_login_action {
            self.refresh_needed = true;
            return;
        }

        // The "add all" row of an open folder stands for the folder itself
        let item = item.map(
            |item| match item.id.strip_prefix(crate::sources::ADD_ALL_PREFIX) {
                Some(folder) => crate::sources::BrowseItem {
                    id: folder.to_string(),
                    is_container: true,
                    ..item
                },
                None => item,
            },
        );

        if let Some(item) = item {
            if item.is_container {
                // If container tracks are cached, enqueue them immediately
                let tracks_in_cache: Vec<(TrackRef, TrackMetadata)> = self
                    .active_source_view()
                    .and_then(|v| v.cache.get(&item.id))
                    .map(|children| {
                        children
                            .iter()
                            .cloned()
                            .filter_map(crate::sources::BrowseItem::queue_entry)
                            .collect()
                    })
                    .unwrap_or_default();

                if !tracks_in_cache.is_empty() {
                    let count = tracks_in_cache.len();
                    // Enter on a folder whose tracks are all queued takes them out again
                    let all_queued = tracks_in_cache
                        .iter()
                        .all(|(id, _)| self.playlist.entry_ids.contains(id));
                    self.toggle_enqueue_tracks(&tracks_in_cache, play_now);
                    self.set_status(if all_queued {
                        format!("Removed {} tracks from the queue", count)
                    } else {
                        format!("Enqueued {} tracks", count)
                    });
                } else {
                    self.set_status(format!("Loading tracks for {}...", item.title));
                    self.pending_container_enqueue = Some((self.source, item.id.clone(), play_now));
                    if let Some(ref rt) = self.source_runtime {
                        let _ = rt.send(crate::sources::SourceRequest::FetchChildren {
                            source: self.source,
                            parent_id: item.id.clone(),
                            page: 0,
                        });
                    }
                }
                self.refresh_needed = true;
            } else if let Some((tr, meta)) = item.queue_entry() {
                if play_next {
                    let was_empty = self.playlist.is_empty();
                    if !self.playlist.entry_ids.contains(&tr) {
                        self.playlist.play_next(tr, meta);
                        self.set_status("Track queued next");
                        if was_empty && !self.playlist.is_empty() {
                            self.play_current();
                        }
                    }
                } else {
                    self.toggle_enqueue_tracks(&[(tr, meta)], play_now);
                }
            }
        }
        self.refresh_needed = true;
    }

    /// Find the audio URLs of the next YouTube tracks in the play order that are not
    /// cached, so that skipping to them starts at once.
    fn prepare_upcoming_youtube(&self) {
        const AHEAD: usize = 3;
        let start = self.playlist.current + 1;
        let video_ids: Vec<String> = self
            .playlist
            .play_order
            .iter()
            .skip(start)
            .filter_map(|&i| match &self.playlist.entries.get(i)?.id {
                TrackRef::YouTube(vid) => Some(vid.clone()),
                _ => None,
            })
            .filter(|vid| crate::sources::ytdlp::YtDlp::find_cached(vid).is_none())
            .take(AHEAD)
            .collect();
        if let (false, Some(rt)) = (video_ids.is_empty(), self.source_runtime.as_ref()) {
            let _ = rt.send(crate::sources::SourceRequest::PrepareYouTubeTracks { video_ids });
        }
    }

    /// The track a radio would start from: the selected one, or the playing one in
    /// the Now Playing view.
    fn radio_seed(&self) -> Option<(TrackRef, String)> {
        let entry_seed = |entry: &crate::data::playlist::PlaylistEntry| {
            (
                entry.id.clone(),
                entry
                    .metadata
                    .display_title(self.config.strip_track_numbers)
                    .to_string(),
            )
        };
        match self.active_panel {
            ActivePanel::NowPlaying => self.playlist.current_entry().map(entry_seed),
            ActivePanel::Queue => self.playlist.entries.get(self.queue_cursor).map(entry_seed),
            ActivePanel::Library | ActivePanel::Search => {
                let view = self.active_source_view()?;
                let item = if self.active_panel == ActivePanel::Search {
                    view.search_results.get(view.search_cursor)
                } else {
                    view.flat.get(view.cursor)
                }?;
                Some((item.track_ref.clone()?, item.title.clone()))
            }
            ActivePanel::Help => None,
        }
    }

    /// Ask for the radio of the selected track (`R`).
    pub fn start_radio(&mut self) {
        self.refresh_needed = true;
        let Some((seed, title)) = self.radio_seed() else {
            self.set_status("Select a Spotify or YouTube track to start its radio");
            return;
        };
        if seed.is_local() {
            self.set_status("Radio works with Spotify and YouTube tracks");
            return;
        }
        if let Some(ref rt) = self.source_runtime {
            let _ = rt.send(crate::sources::SourceRequest::Radio { seed });
            self.set_status(format!("Starting the radio of {}…", title));
        }
    }

    /// Queue a radio's tracks right after the playing one (or start it when nothing
    /// plays). Tracks already in the queue are left where they are.
    fn radio_loaded(
        &mut self,
        seed: TrackRef,
        result: Result<Vec<crate::sources::BrowseItem>, String>,
    ) {
        let items = match result {
            Ok(items) => items,
            Err(e) => {
                self.set_status(format!("Error: {}", e));
                return;
            }
        };
        let tracks: Vec<_> = items
            .into_iter()
            .filter_map(crate::sources::BrowseItem::queue_entry)
            .filter(|(id, _)| !self.playlist.entry_ids.contains(id))
            .collect();
        if tracks.is_empty() {
            self.set_status("The radio holds no tracks that are not queued already");
            return;
        }
        let count = tracks.len();
        if self.playlist.is_empty() {
            for (id, meta) in tracks {
                self.playlist.add(id, meta);
            }
            self.playlist.current = 0;
            self.play_current();
        } else {
            // In reverse, so that the radio keeps its order after the current track
            for (id, meta) in tracks.into_iter().rev() {
                self.playlist.play_next(id, meta);
            }
        }
        let source = match seed {
            TrackRef::Spotify(_) => "Spotify",
            _ => "YouTube Music",
        };
        self.set_status(format!(
            "Radio: {} tracks from {} queued next",
            count, source
        ));
        self.rebuild_flat_library_view();
    }

    /// Run fuzzy search against the flat library.
    pub fn run_search(&mut self) {
        self.refresh_needed = true;
        if self.search_query.is_empty() {
            self.search_results.clear();
            self.search_all.clear();
            self.search_cursor = 0;
            return;
        }

        // Reuse the pre-computed fully-expanded flat library with cached matcher (B5)
        let mut scored: Vec<(i64, LibraryEntry)> = self
            .full_flat_library
            .iter()
            .filter_map(|item| {
                self.fuzzy_matcher
                    .fuzzy_match(item.entry.name(), &self.search_query)
                    .map(|score| (score, item.entry.clone()))
            })
            .collect();

        scored.sort_by_key(|b| std::cmp::Reverse(b.0));
        self.search_all = scored.into_iter().map(|(_, e)| e).collect();
        self.search_results = crate::sources::arrange_results(
            &self.search_all,
            self.search_scope,
            crate::sources::ResultGroup::of_library,
        );
        self.search_cursor = 0;
    }

    /// Show the next group of search results (Tab in the search view): all, then each group.
    pub fn cycle_search_scope(&mut self) {
        use crate::sources::{arrange_results, next_scope, result_groups, ResultGroup};
        self.refresh_needed = true;
        if let Some(view) = self.active_source_view_mut() {
            let groups = result_groups(&view.search_all, ResultGroup::of_browse);
            view.search_scope = next_scope(view.search_scope, &groups);
            view.arrange_search();
            return;
        }
        let groups = result_groups(&self.search_all, ResultGroup::of_library);
        self.search_scope = next_scope(self.search_scope, &groups);
        self.search_results =
            arrange_results(&self.search_all, self.search_scope, ResultGroup::of_library);
        self.search_cursor = 0;
    }

    /// Finalize directory input from first-run setup.
    pub fn finalize_dir_input(&mut self) {
        self.refresh_needed = true;
        let dir = self.dir_input.trim().to_string();
        if Path::new(&dir).is_dir() {
            self.config.music_dir = Some(dir.clone());
            self.config.save();
            self.scan_library(&dir);
            self.awaiting_dir_input = false;
            self.active_panel = ActivePanel::Library;
        } else {
            self.set_status("Invalid directory path");
        }
    }

    /// Halt playback and purge all playlist items.
    pub fn clear_playlist(&mut self) {
        self.playlist.clear();
        self.prefetched_video_id = None;
        self.prefetched_spotify_uri = None;
        if let Some(p) = self.player.as_mut() {
            p.stop()
        };
        self.queue_cursor = 0;
        self.now_playing_meta = None;
        self.current_cover_protocol = None;
        self.show_full_lyrics = false;
        self.lyrics_scroll = 0;
        self.refresh_needed = true;
        self.rebuild_flat_library_view();

        // Push Stopped state to MPRIS so the control center shows no track
        self.push_mpris_playback();

        // Clean up dangling tmp cover art file
        if let Some(old_path) = self.last_cover_tmp_path.take() {
            let _ = std::fs::remove_file(&old_path);
        }

        // Clear terminal title
        print!("\x1b]0;mixed\x07");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }

    /// Seek directly to a position specified as a ratio [0.0, 1.0] of total duration.
    pub fn seek_to_ratio(&mut self, ratio: f64) {
        let duration_ms = self.player.as_ref().map(|p| p.duration_ms()).unwrap_or(0);
        if duration_ms > 0 {
            let target_ms = (duration_ms as f64 * ratio.clamp(0.0, 1.0)) as u64;
            self.pending_seek = Some(std::time::Duration::from_millis(target_ms));
            self.last_seek_input = Some(std::time::Instant::now());
            self.refresh_needed = true;
        }
    }

    /// Launch web browser searching Google for the current artist: "Artist: <name>"
    pub fn search_artist_web(&self) {
        if let Some(ref meta) = self.now_playing_meta {
            let artist = meta.display_artist();
            if !artist.is_empty() && artist != "Unknown Artist" {
                let query = format!("Artist: {}", artist);
                let encoded = url_encode(&query);
                let url = format!("https://www.google.com/search?q={}", encoded);
                open_browser_url(url);
            }
        }
    }

    /// Launch web browser searching Google for the current song: "Song: <title> <artist>"
    pub fn search_song_web(&self) {
        if let Some(ref meta) = self.now_playing_meta {
            let title = meta.display_title(self.config.strip_track_numbers);
            let artist = meta.display_artist();
            let query = if !artist.is_empty() && artist != "Unknown Artist" {
                format!("Song: {} {}", title, artist)
            } else {
                format!("Song: {}", title)
            };
            let encoded = url_encode(&query);
            let url = format!("https://www.google.com/search?q={}", encoded);
            open_browser_url(url);
        }
    }
}

/// Helper to percent-encode query strings for search URLs.
fn url_encode(s: &str) -> String {
    let mut result = String::new();
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                result.push(b as char);
            }
            b' ' => result.push('+'),
            _ => {
                result.push_str(&format!("%{:02X}", b));
            }
        }
    }
    result
}

/// Open a URL in the user's default browser on a detached thread without blocking TUI or bleeding output.
fn open_browser_url(url: String) {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return;
    }
    std::thread::spawn(move || {
        #[cfg(target_os = "linux")]
        {
            let _ = std::process::Command::new("xdg-open")
                .arg(&url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open")
                .arg(&url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("rundll32")
                .args(["url.dll,FileProtocolHandler", &url])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
    });
}

/// Status shown while no audio device is available.
pub const NO_AUDIO_MSG: &str = "No audio device";

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> App {
        let (mpris_tx, _mpris_rx) = crossbeam_channel::bounded(8);
        let (vis_tx, _vis_rx) = crossbeam_channel::bounded(1);
        App::new(AppConfig::default(), mpris_tx, vis_tx)
    }

    fn tracks(names: &[&str]) -> Vec<(TrackRef, TrackMetadata)> {
        names
            .iter()
            .map(|n| {
                (
                    TrackRef::Local(std::path::PathBuf::from(n)),
                    TrackMetadata::default(),
                )
            })
            .collect()
    }

    #[test]
    fn play_now_on_a_queued_track_keeps_it_and_jumps_to_it() {
        let mut app = test_app();
        let all = tracks(&["a.mp3", "b.mp3", "c.mp3"]);
        app.toggle_enqueue_tracks(&all, false);
        app.toggle_enqueue_tracks(&all[2..], true);
        assert_eq!(app.playlist.len(), 3);
        assert_eq!(app.playlist.current_real_index(), Some(2));
        // Without play-now the same call still dequeues
        app.toggle_enqueue_tracks(&all[2..], false);
        assert_eq!(app.playlist.len(), 2);
    }

    #[test]
    fn test_source_tab_indices_and_labels() {
        assert_eq!(SourceTab::Local.index(), 0);
        assert_eq!(SourceTab::Spotify.index(), 1);
        assert_eq!(SourceTab::YouTube.index(), 2);
        assert_eq!(SourceTab::Unified.index(), 3);

        assert_eq!(SourceTab::from_index(0), Some(SourceTab::Local));
        assert_eq!(SourceTab::from_index(1), Some(SourceTab::Spotify));
        assert_eq!(SourceTab::from_index(2), Some(SourceTab::YouTube));
        assert_eq!(SourceTab::from_index(3), Some(SourceTab::Unified));
        assert_eq!(SourceTab::from_index(4), None);

        assert_eq!(SourceTab::Local.label(), "local");
        assert_eq!(SourceTab::Spotify.label(), "spotify");
        assert_eq!(SourceTab::YouTube.label(), "youtube");
        assert_eq!(SourceTab::Unified.label(), "queue");
    }

    #[test]
    fn test_tabs_for_sources() {
        let local_tabs = tabs_for(SourceTab::Local);
        assert_eq!(local_tabs.len(), 5);

        let unified_tabs = tabs_for(SourceTab::Unified);
        assert_eq!(unified_tabs.len(), 3);
        assert_eq!(unified_tabs[0].1, "Queue");
        assert_eq!(unified_tabs[1].1, "Track");
        assert_eq!(unified_tabs[2].1, "Help");
    }
}

/// `file://` URL for a path, percent-encoding everything but unreserved bytes and '/'.
fn file_url(path: &std::path::Path) -> String {
    let mut url = String::from("file://");
    for &b in path.to_string_lossy().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

#[cfg(test)]
mod file_url_tests {
    use super::file_url;

    #[test]
    fn file_url_encodes_spaces_and_hash() {
        let url = file_url(std::path::Path::new("/m/a b#c/é.mp3"));
        assert_eq!(url, "file:///m/a%20b%23c/%C3%A9.mp3");
    }
}

/// A cover decoded off the UI thread.
struct CoverResult {
    generation: u64,
    image: Option<image::DynamicImage>,
    /// File holding the cover, for the MPRIS art URL.
    art_path: Option<std::path::PathBuf>,
    /// `art_path` is a temporary PNG written by us (removed on the next track).
    is_temp: bool,
}

/// Cache file for a downloaded remote cover.
fn remote_cover_cache_path(cover_url: &str) -> std::path::PathBuf {
    let cover_hash = crate::utils::hash::fnv1a_hex(cover_url);
    directories::ProjectDirs::from("", "", "mixed")
        .map(|p| p.cache_dir().to_path_buf())
        .unwrap_or_else(std::env::temp_dir)
        .join("covers")
        .join(format!("{}.jpg", cover_hash))
}

/// Read, decode and (once) save the embedded cover of a local track.
fn load_local_cover(generation: u64, path: &Path, title_key: &str) -> CoverResult {
    let none = CoverResult {
        generation,
        image: None,
        art_path: None,
        is_temp: false,
    };
    let Some(cover_bytes) = metadata::read_cover_art(path) else {
        return none;
    };
    let mut reader =
        match image::ImageReader::new(std::io::Cursor::new(&cover_bytes)).with_guessed_format() {
            Ok(reader) => reader,
            Err(_) => return none,
        };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let Ok(image) = reader.decode() else {
        return none;
    };

    let cache_dir = directories::ProjectDirs::from("", "", "mixed")
        .map(|p| p.cache_dir().to_path_buf())
        .unwrap_or_else(|| {
            let user = std::env::var("USER").unwrap_or_else(|_| "default".to_string());
            let dir = std::env::temp_dir().join(format!("mixed-{}", user));
            let _ = std::fs::create_dir_all(&dir);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            }
            dir
        });
    let _ = std::fs::create_dir_all(&cache_dir);
    let cover_hash = crate::utils::hash::fnv1a_hex(&format!("{}:{}", path.display(), title_key));
    let tmp_path = cache_dir.join(format!("mixed_cover_{}.png", cover_hash));
    let saved = tmp_path.exists() || image.save(&tmp_path).is_ok();
    CoverResult {
        generation,
        image: Some(image),
        art_path: saved.then_some(tmp_path),
        is_temp: saved,
    }
}
