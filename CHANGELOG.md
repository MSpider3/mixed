# Changelog

All notable changes to the **mixed** music player will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.9.2] - 2026-12-13

### Fixed
- **Spotify with your own Client ID**: every account signed in with its own Client ID was refused with "Spotify Premium is required". Since February 2026 Spotify no longer tells Development Mode apps which plan an account has; only an account Spotify says is not Premium is refused now.
- **Sound stopping for good after an audio device error**: when the audio device failed (for example after the sound system restarted), playback went silent until `mixed` was restarted, and the same error was written to `mixed.log` about 1,200 times a second (one log reached 394 MB). The error is now logged once, the device is opened again, and the track continues where it stopped, paused or not, at the same volume. A device that stops playing without any error (as when PipeWire restarts) is noticed within 2 seconds, and a seek made at the moment the device dies no longer freezes playback.
- **Left and right swapped on Spotify** after a seek or a skip, until the next track.
- **Broken terminal after a crash**: a crash outside the main thread left the terminal without a cursor and with mouse and raw mode still on.
- **Your own `.lrc` files**: an automatic lyrics lookup could overwrite a `.lrc` file you made, when `mixed` could not read it (for example one not saved as UTF-8). It is now only replaced when you choose other lyrics with `y`.
- **Lyrics**:
  - Masked words split into timed syllables were filled in wrongly.
  - "No lyrics" was remembered for a track when most lyrics services were down at the time.
  - Lookups for skipped tracks kept running.
  - KuGou accepted songs that only shared part of the title.
  - One slow server could make LyricsPlus or LRCLIB miss lyrics they had.
  - A byte-order mark could hide the first line.
  - Lines with several timestamps kept the word timing of their first one.
- **YouTube search**: a music video or audiobook among the results made the whole song or album search come back empty.
- **YouTube streams**: opening a stream from a server that did not answer held playback controls for up to 80 seconds; it now gives up after about 12 seconds.
- **Spotify playback**: the stall watchdog gave up on a long track after three stalls even when each one had recovered, and a seek could briefly jump the clock back.
- **Mouse**:
  - Clicking a footer tab (F2 to F6) often opened the tab next to it.
  - A drag that crossed the progress bar seeked.
  - The scrollbar of Spotify and YouTube libraries could not be clicked.
- **Queue**:
  - Deleting the playing track when it was the last one replayed the track before it.
  - After a delete, the cursor jumped to an unrelated row when shuffle was on.
- **Help view**:
  - While typing a filter, `←` and `→` skipped tracks.
  - Leaving Help in the middle of a filter kept it in typing mode.
  - After the window grew, `↑` needed many presses before it moved.
- **Small windows**:
  - At 50 to 57 columns, library rows inside folders lost their time.
  - At 10 or 11 rows, the Track view was blank; it now says the window is too short.
- **Keys**:
  - `/` opened a search in the Unified view, which has none.
  - F5 on the first-start screen sent your typing to search.
- **Terminals that do not report their colours**: switching back to `mixed` made it ignore keys for a moment.
- **Visualizer**: could show the wrong channel after a seek.

---

## [1.9.1] - 2026-12-08

### Fixed
- **Help view**: the list of keys grew taller than most windows and the rest could not be reached. It now scrolls with `↑`/`↓` (or `j`/`k`), the mouse wheel, `PgUp`/`PgDn` and `Home`/`End`, and shows a scrollbar. A new filter starts at the top.

---

## [1.9.0] - 2026-12-03

### Added
- **Opus playback**: `.opus` files and Opus in `.webm` now play. The audio library `mixed` uses has no Opus decoder, so the reference libopus decoder is built in (compiled from source, no system library needed).
- **More lyrics services**: KuGou, Apple Music and QQ Music (through LyricsPlus and Better Lyrics), YouTube Music's own lyrics for YouTube tracks, and Genius. All services are asked at the same time and the best match is used: word-synced before line-synced before plain text.
- **Uncensored lyrics**: words masked as `f***` are filled in from Genius. Each hidden word is found by the words around it, so this works with syllable-timed lyrics and with lines that differ by an ad-lib; when Genius is unclear, the mask is kept.
- **Lyrics view**: word-synced lyrics fill word by word as they are sung, the current line stays centred, dots count down through instrumental gaps, and the header names the lyrics' source and sync level.
- **Lyrics timing**: `,` / `.` show the synced lyrics 0.1 s earlier / later; the offset is kept for the track.
- **Narrow terminals**: `mixed` works from 50 columns (was 90). Below 90 columns the cover is hidden and a one-line "now playing" sits above the footer; the footer tabs shorten to fit.
- **Spotify stall recovery**: when Spotify sends no audio for 20 s while playing, the track reloads at the same position; after three failed tries an error is shown instead of silence.

### Changed
- **Library folders**: `→` (or `Space`) opens an album, playlist or folder and `←` goes back; `Enter` queues all its tracks (again: takes them out).
- **Queue order**: the queue lists tracks in the order they will play (after "play next" and shuffle); the cursor, reordering and scrollbar follow it.
- **Durations** show seconds (`47 s`, `1 min 48 s`).
- **Lower CPU use**: the screen is redrawn for lyrics only while they animate, the queue panel no longer walks the whole queue on every frame, the spectrum is not computed while paused, and cover art is decoded off the UI thread.

### Fixed
- **Keys in tmux**: every key was ignored inside tmux, because the cover-art terminal probe kept reading the keyboard.
- **Left and right channels**: could swap after seeking in some files.
- **Playback errors**: a missing audio device or a file that cannot be decoded is reported instead of failing silently; rapid skips load only the last track.
- **Play now** (`Alt+Enter`) on a queued track jumps to it instead of taking it out of the queue.
- **Spotify and YouTube sessions**: expired tokens are refreshed (also after a 401), YouTube paging past the first page works, and a folder whose pages failed part-way is fetched again next time.
- **YouTube cache**: cut-off downloads no longer make the cache delete every saved track, and playing a cached track counts as using it.
- **Lyrics**: one failing service no longer makes every play search again; choosing other lyrics resets the timing offset; LRC offsets, byte-order marks and empty lines are read correctly.
- **MPRIS**: seeking and quitting are reported to media controls.
- **Config**: a broken `config.json` is kept as `config.json.bad` and a message says so; `--dir` and `--play` paths must exist.
- **Notifications**: track titles are shown as plain text.

---

## [1.8.1] - 2026-10-31

### Fixed
- **YouTube sign-in**: signing in failed after the browser window was closed, even with the account signed in there, and a pasted cookie failed the same way. YouTube Music now answers the HTTP/2 requests of the `ytmapi-rs` library with a protocol error, so every YouTube Music request failed, signed in or not. `mixed` now gives the library an HTTP/1.1 connection, which YouTube Music answers normally.
- **Empty YouTube library folders**: Albums (or Liked Songs) with nothing saved showed a parse error. They now open as an empty folder.

## [1.8.0] - 2026-10-27

### Added
- **Radio**: `R` (Shift+R) on a Spotify or YouTube track, in the queue, a library, search or the Now Playing view, queues its radio (about 50 similar songs) right after the current track.
- **Made for you**: a folder at the top of the Spotify and YouTube libraries.
  - Spotify: the playlists Spotify made that you saved (Daily Mix, Discover Weekly, …) and the radio of your six most played tracks.
  - YouTube Music: My Supermix, Moods & moments and Genres.
- **Spotify's own playlists**: playlists the Web API refuses to apps since November 2024 (Daily Mix, radio, editorial playlists) are read through `librespot`, the way the desktop app reads them.
- **YouTube streaming**: tracks play from their audio URL, fetched in 512 KB pieces with range requests, as YouTube Music apps do. Seeking anywhere is immediate, and the complete file is still saved to the cache. When a track starts, the audio URLs of the next three YouTube tracks are found, so skipping to them does not wait for `yt-dlp`. Downloading stays as the fallback.
- **YouTube sign-in in a browser window**: `Enter` in the YouTube Library tab opens Brave, Chrome, Chromium, Vivaldi or Firefox with a profile that only `mixed` uses. After signing in and closing the window, its cookies are read with `yt-dlp`. Since nothing else uses that profile, its cookies are not replaced and the sign-in lasts, unlike a cookie copied from an everyday browser. `c` still takes a pasted cookie. New `youtube_browser` setting.
- **Expired YouTube sign-in**: noticed at start (YouTube Music reports the session signed out). The tab says so, and search and playback continue signed out. A pasted cookie that is already signed out is refused.
- **Queue columns**: position, title, artist, album, source and length. Played tracks are dimmed, the playing one is marked with `▶` and the accent colour, the selected row has a soft background, and the header shows how much is still to come.
- **Compact now-playing bar**: under the cover and the mini-controls in every view but Track: the track, a progress line that seeks when clicked, shuffle, repeat and volume.
- **Library breadcrumbs**: the path of the open folder (`Spotify › Playlists › Road Trip`) with its track count and length. Folders show theirs, queued items a check mark.
- **Grouped search**: results are grouped into Songs, Albums, Artists and Playlists (Songs and Folders for local files), with a chip per group; `Tab` in the search view shows one group at a time. Remote results show their length.
- **Audio quality**: the Track view shows the format and quality of what plays, e.g. `FLAC · 16-bit · 44.1 kHz`.
- **Help filter**: `/` in the help view filters the keys.
- **Add all tracks**: an open Spotify or YouTube folder starts with an "Add all N tracks" row; `Enter` on it queues the folder, `Enter` again takes it out.
- **More lyrics sources**: Better Lyrics' community database (Unison) and LyricsPlus, asked after LRCLIB.
- **Theme-proof colours**: the terminal is asked for its colours at startup and whenever its window regains focus. Any colour with too little contrast on the background is replaced, and secondary text is shaded from the terminal's own foreground.
- **Indian scripts in kitty**: in kitty 0.40 and later, clusters such as "या" are drawn at their full width through kitty's text sizing protocol.

### Changed
- **Hints**: the line under the logo shows short key and action pairs instead of sentences that were cut off on narrower terminals.
- **Track view**: the title is in the accent colour and the artist underlined; the album line includes the year. The cover stands alone on the left.
- **Help & Docs**: the `F6` help and the README list the new keys; `docs/youtube.md` describes the browser sign-in, streaming, radio and Made for you.

### Fixed
- **Session**: closing the terminal window (or any SIGTERM / SIGHUP) ended `mixed` without saving, so the next start brought back the queue of an earlier session. A queue whose files had partly gone missing also resumed at the wrong track, and a restored Spotify or YouTube track could not be started with Play.
- **Readability**: text was drawn in fixed white and grey and accents in fixed palette colours, which can vanish on light or generated terminal themes.
- **Hindi in kitty**: Devanagari clusters with a vowel sign were squeezed into one cell, leaving stray letters and gaps after them.
- **Mouse**: a click in the Spotify or YouTube library selected the row below the one clicked.
- **YouTube playlists**: playlists whose id came without the `VL` prefix (moods, genres, YouTube Music's own playlists) failed to open; those whose page `ytmapi-rs` cannot read now open as a mix.

---

## [1.7.0] - 2026-10-03

### Added
- **Multi-Source Streaming System**:
  - Full multi-source playback architecture supporting **Local Files**, **Spotify**, and **YouTube Music** inside a **Unified Queue**.
  - Fast source switching via `Ctrl+1..4` (Local, Spotify, YouTube Music, Unified) with `Alt+1..4` fallback support for all terminal emulators.
  - Per-source panel memory: switching between sources preserves active tab (Queue, Library, Search) and cursor locations independently.
  - Search routing: active source panel isolates search queries to the currently viewed source with monotonic generation counters discarding stale async replies.
- **Spotify Streaming Integration (`librespot` & Web API)**:
  - Direct PCM streaming backend (`SpotifyBackend`) feeding into Rodio's sink via lock-free bounded `PcmSource` ring buffer.
  - Spotify Web API client (`SpotifyClient`) with automated PKCE OAuth token refresh and HTTP 429 `Retry-After` backoff retry.
  - Support for browsing saved tracks, saved albums, user playlists, and searching Spotify's catalog (search pages of 10, playlist contents via `/playlists/{id}/items`).
  - Playback clock synchronised to librespot's reported position, so elapsed time no longer runs ahead while a track buffers.
  - Remote libraries and search results render as an indented tree; `Enter` opens and closes albums, playlists and folders.
  - Disconnected and expired session guards: preserved remote tracks remain in the queue and inform users with helpful setup guidance without crashing or dropping items.
- **YouTube Music Streaming Integration (`ytmapi-rs` & `yt-dlp`)**:
  - High-performance YouTube Music search and browse client isolated behind the `MusicSource` trait.
  - Background audio download and caching with LRU cache eviction and automatic 50% sequential prefetch.
  - Clear `downloading…` progress status display during cold-start audio caching.
  - Progressive playback: a track starts playing from the partial `yt-dlp` download as soon as the first ~190 KB have arrived, with seeking limited to the downloaded range until the file is complete (`--fixup never` keeps the file byte-stable while it plays). Falls back to download-then-play when the partial file cannot be decoded.
  - Isolated smoke test suite for live API drift detection.
- **Shared UI Kit & Theme Token System**:
  - Extracted shared design tokens into `src/ui/theme.rs` and modular widgets into `src/ui/widgets.rs`.
  - Data-driven footer tabs and header badges with mouse hit-testing.
- **MPRIS Enhancement & Remote Source Support**:
  - Extended MPRIS D-Bus interface with support for `https` and `spotify` URI schemes.
  - Generated unique, specification-compliant `mpris:trackid` and `xesam:url` attributes for local, Spotify, and YouTube tracks.
- **Safe Background Logging**:
  - Redirected background diagnostics and error outputs cleanly to `~/.cache/mixed/mixed.log`, protecting terminal raw mode from screen corruption.

- **Spotify Streaming & Full Playlist Support**:
  - Playback signs in through `librespot` with Spotify's desktop player client ID, while search and library use a separate Web API client ID (the one ncspot, spotify-player and spotatui share, or your own). Signing in therefore takes two approvals in the browser.
  - Removed arbitrary 500-track cap on Liked Songs and user playlists; implemented full pagination so libraries with thousands of tracks load completely.
  - Isolated test harness credentials to ensure `cargo test` never overwrites or wipes user `credentials.json`.
  - Simplified login flow: users can press `Enter` to sign in directly via browser with no developer account required.
- **Audit Hardening & Core Stability**:
  - Eliminated main thread blocking and unbounded channel allocation in audio/visualizer pipelines.
  - Resolved visualizer wake-up storms via `crossbeam_channel::bounded(1)` throttling.
  - Enforced atomic state exports and batched ring buffer flushes (`BATCH_SIZE = 64`), reducing mutex contention by 64×.
  - Fixed duplicate seek race conditions and out-of-bounds lyrics view panics.
  - Resolved startup panic in player thread by initializing an isolated Tokio runtime (`mixed-spotify-rt`) for the `librespot` session.
  - Implemented backpressure via `AtomicBool` on the Spotify sink buffer to prevent sample dropping.
  - Added session auto-connect and persistent refresh token storage to `credentials.json`.
  - Fixed track auto-advance and audio starvation (`take_source()` one-shot depletion) for Spotify streams.
  - Mitigated YouTube playback hijacking race conditions using strict generation tracking.
  - Implemented in-flight download deduplication and cache eviction limits for `yt-dlp`.
  - Corrected layout and event routing: decoupled `play_next` from `play_now`, fixed mouse hit-testing offsets, stabilized remote search cursors, and eliminated keyboard freezes on disconnected states.
  - Refined fallback codec selection for `yt-dlp` to ensure native Symphonia decoding support (`m4a`, `mp3`, `aac`).
  - Adjusted error reporting and panic hooks to restore terminal state and output to `stdout` securely.
- **Lyrics for Every Source** (see `docs/lyrics.md`):
  - Tracks without lyrics of their own are looked up online when they start: Spotify's own lyrics for Spotify tracks, then [Karalyr](https://www.karalyr.com) (word-synced), then [LRCLIB](https://lrclib.net).
  - Lyrics found online are saved: as `Song.lrc` next to a local song, and in `~/.cache/mixed/lyrics/` for Spotify and YouTube tracks. `save_lyrics_next_to_songs` in `config.json` turns the first off.
  - Files written by `mixed` start with `[re:mixed]`. A `.lrc` file without that line is treated as the user's own and is only replaced after confirmation.
  - Plain (unsynced) lyrics are shown when nothing synced exists, including from a `.lrc` file or embedded tags.
  - A track for which nothing is found is remembered and not searched again on later plays.
  - `y` in the Now Playing view opens a list of other lyrics for the playing track, with "search again", "no lyrics" and a search with the user's own words (`/`).
- **Spotify Sign-In & Metadata**:
  - Own OAuth callback server: it listens before the browser opens, ignores the browser's favicon and idle connections, gives up after three minutes, and writes the sign-in URL to `mixed.log`.
  - The Library tab shows which of the two approvals is pending; an approval that already succeeded is not repeated when sign-in is retried.
  - `c` in the Spotify Library tab signs in with your own Client ID, also while signed in; entering `default` returns to the built-in one.
  - A rejected playback sign-in is detected during playback and can be renewed from the Library tab without restarting.
  - Spotify tracks carry their album name and cover art, including tracks opened from an album.
- **YouTube Downloads Behind Sign-In**:
  - When YouTube answers a download with "Sign in to confirm you're not a bot", `yt-dlp` is run again with the user's cookie, which is then used for the rest of the session.
  - New `yt_dlp_args` setting for extra `yt-dlp` arguments, needed to enable a JavaScript runtime (Deno or Node.js) and the challenge solver. `docs/youtube.md` has the exact lines.
  - YouTube Music tracks carry their album name, and covers are requested at 544 pixels instead of 120.
- **Diagnostics**:
  - Log records of `mixed` and `librespot` are now written to `mixed.log`; before, they were discarded.
  - Failed Spotify requests are logged with Spotify's own explanation, and failed `yt-dlp` runs with everything `yt-dlp` printed.

### Changed
- **Playback Controls**:
  - Next (`n` / `l` / `→`) on the last track of the queue leaves it playing. The queue ending by itself still stops.
  - Play / Pause after a stop starts the current track again.
- **Spotify**:
  - A track counts as loaded once its audio starts, so the stop after three failed tracks in a row also applies to Spotify.
  - A track that fails to load is loaded up to three times before it is skipped.
  - Playlist contents are fetched 50 tracks per request.
  - A rate limit is waited out for as long as Spotify asks, up to 30 seconds; longer ones are reported.
  - The `librespot` audio cache is limited to 1 GB and kept in its own `files` folder.
- **YouTube Music**:
  - Search runs separate song, album and playlist searches (up to 20 results each); the combined search no longer returned results.
- **Dependencies**: `librespot-oauth` is replaced by `oauth2` and `open`.
- **Help & Docs**: the `F6` help lists the new keys and no longer names `p` as "previous track"; new `docs/lyrics.md`.

### Fixed
- **Spotify**:
  - The session was lost about an hour after sign-in, because a token refresh that returned no new refresh token overwrote the stored one.
  - A track whose decryption key did not arrive in time was reported as "unavailable (regional or format restriction)" and skipped; on a connection that loses packets this skipped whole playlists.
  - A failed preload of the next track stopped the track that was playing.
  - One `null` entry in a response made a whole search or library page fail.
  - Cover art was never requested for Spotify tracks, and the previous track's cover and lyrics stayed on screen.
  - A failed connection attempt could leave the session unusable until restart.
- **YouTube Music**:
  - Downloads failed with "Sign in to confirm you're not a bot" even with a cookie set, because the cookie was not passed to `yt-dlp`.
  - Search returned nothing or a parse error.
- **Remote Browsing**: a sign-in that completed while a playlist was open left a stale folder trail above the root list.

---

## [1.6.0] - 2026-09-19

### Fixed
- **Session Restore Playback State & Auto-Advance**:
  - Fixed an issue where restoring the last played track left the player in a stopped state (`self.stopped = false` was not cleared), preventing auto-advancing to the next song upon track completion.
  - Clamped displayed elapsed playback time in the progress bar and Rodio audio backend to the total track duration, preventing the elapsed timer from continuing to increment past track end.
  - Populated fallback track duration from metadata when the audio stream does not report container length.
- **Full Lyrics Scrolling & Panic Prevention**:
  - Fixed an out-of-bounds slice range panic (`start > end`) in `render_untimed_lyrics()` and `render_full_timed_lyrics()` when scrolling past the available lyric lines.
  - Clamped keyboard and mouse scroll actions against total lyric lines to keep lyrics visible on screen without scrolling into blank void space.
  - Automatically reset lyrics scroll offset to top when switching tracks or stopping playback.

### Security & Hardening
- **Windows Command Injection & Shell Metacharacter Protection (SEC-01)**:
  - Replaced shell execution (`cmd /c start`) in browser search invocations with direct OS handler (`rundll32 url.dll,FileProtocolHandler`), and added URL protocol validation (`http://`/`https://` only) to eliminate command execution risks from crafted song titles.
- **Terminal Title ANSI/OSC Escape Injection Sanitization (SEC-02)**:
  - Added `sanitize_terminal_title` stripping all ASCII and C1 control characters (`< 0x20`, `\x7f`, `\x1b`, `\x07`, `\x9b`) from track metadata before writing terminal window title sequences.
- **Secure Isolated Temporary Directory Fallback (SEC-03)**:
  - Replaced static shared `/tmp/mixed_cover_...` and `/tmp/mixed_config.json` fallbacks with user-isolated, private subdirectories (`mode 0o700` on Unix), eliminating symlink overwrite vulnerabilities in multi-user environments.
- **Cover Art Filename Hashing & Filesystem Boundary Protection (SEC-04)**:
  - Replaced raw title-based cover art filenames with 64-bit hexadecimal hashes (`mixed_cover_<hash>.png`), avoiding `NAME_MAX` (255 byte) filesystem exhaustion on long track names.
- **Image Decompression Bomb & Memory Exhaustion Safeguards (SEC-05)**:
  - Enforced a 10 MB buffer cap on embedded cover art reads in `read_cover_art()`.
  - Configured strict decode limits ($4096 \times 4096$ maximum width and height) on `ImageReader` to prevent decompression bombs from consuming gigabytes of heap memory.
- **Dynamic Audio Decoder Zero-Rate / Zero-Channel Protection (SEC-06)**:
  - Added non-zero guards for dynamic sample rate (`spec.rate > 0`) and channel count (`spec.channels.count() > 0`) updates during Symphonia frame decoding to prevent divide-by-zero panics in the Rodio mixer thread.
- **Integer Overflow Defense in MPRIS Seek Conversion (SEC-07)**:
  - Used `saturating_add` when converting microsecond seek offsets to milliseconds in D-Bus/MPRIS commands.
- **Unicode-Safe Extension Stripping (SEC-08)**:
  - Refactored file extension stripping to locate dot boundaries directly on UTF-8 character boundaries and compare case-insensitively without length mismatch or mid-codepoint slicing panics.
- **Mini-Controls Click Bounding & Playlist Protection (SEC-09)**:
  - Added strict horizontal boundary validation to mini-controls mouse click handling, preventing clicks in adjacent padding whitespace from accidentally triggering playlist clearing.
- **Cover Art Path Traversal Elimination**:
  - Sanitized backslashes (`\`), forward slashes (`/`), colons (`:`), and dots (`.`) in song title keys used for cover art cache file generation, preventing potential path traversal outside the cache directory on Windows.
- **Timestamp Parsing DoS Mitigation**:
  - Hardened timestamp parser to strictly validate finite and non-negative values (`t.is_finite() && t >= 0.0`), rejecting `NaN`, `-NaN`, `inf`, and `-inf` inputs that could cause panics in sorting or arithmetic operations.
- **Memory Amplification Protection on LRC Parsing**:
  - Enforced bounds on lyrics files: maximum file size of 256 KiB (`MAX_LRC_FILE_BYTES`), maximum 32 timestamps per line (`MAX_TIMESTAMPS_PER_LINE`), and maximum 20,000 lyric lines (`MAX_TOTAL_LYRIC_LINES`).
  - Switched lyric sorting to `total_cmp()` for robust IEEE 754 float comparison.
- **Audio Decoder Zero-Division & Seek Assertions**:
  - Added non-zero validation for sample rate and channel count when opening streams in `SymphoniaSource` to prevent zero division in `TimeBase::new`.
  - Clamped seek target durations and restricted seek `Time.frac` strictly to `[0.0, 1.0)` to eliminate assertion panics in Symphonia time conversions.
- **Library Scanning Memory Optimization**:
  - Configured metadata reader options (`read_cover_art(false)`) during directory scanning, significantly reducing RAM usage during large music library scans.

---

## [1.5.0] - 2026-09-03

### Added
- **Interactive Mini-Controls in Left Pane**:
  - Compact, responsive transport widget (`[⏮  ▶/⏸  ⏭  +  -  ∅]`) displayed directly below the album art in the left pane across Playlist (F2), Library (F3), Search (F5), and Help (F6) tabs.
  - Album art and mini-controls are vertically centered together as a cohesive block in the middle of the left pane.
  - Dedicated mouse click targets with exact column periodic alignment for Previous, Play/Pause, Next, Volume Up/Down, and Clear Playlist (`∅`).
- **Visual Scrollbars on Lists**:
  - Vertical scrollbars (`ratatui::widgets::Scrollbar`) rendered alongside Playlist, Library, and Search result lists when content overflows screen height.
  - Clean, line-free aesthetic: track lines and arrows removed, keeping only the solid thumb handle block (`█`) moving with scroll position.
  - Full mouse click and drag seeking supported along the scrollbar track.
- **Native Desktop Notifications (Linux)**:
  - Track change notifications sent over D-Bus (`org.freedesktop.Notifications`) displaying song title, artist, and album.
- **Instant Browser Web Search for Song & Artist**:
  - Search the current track title or artist directly in your default web browser (Google Search).
  - Press `b` / `B` from anywhere to look up the currently playing artist.
  - In the Track (Now Playing, F4) tab, click directly on the song title to search for the song, or click on the artist name to search for the artist.
  - Fully isolated process execution: subprocess stdio is redirected to `/dev/null` to prevent browser warnings and D-Bus diagnostic logs from bleeding into the terminal.
- **Self-Contained Integration Test Suite**:
  - Added comprehensive test suite documentation in `tests/README.md` and automated headless tests for mini-controls, scrollbar interactions, and playback edge cases.

### Fixed
- **Playlist End Loop on Repeat Off**:
  - Fixed an issue where reaching the end of the playlist with `RepeatMode::Off` restarted the final track indefinitely instead of halting playback.
- **Smart `prev_track` Behavior**:
  - Pressing Previous Track (`⏮`) now restarts the current track from `0:00` if more than 3 seconds have elapsed (matching standard media player behavior), and skips to the previous song otherwise.
- **Queue Deletion & Dequeue Ghost State**:
  - Deleting or dequeueing the final track in the playlist now cleanly halts playback, cleans up temporary cover files, and resets UI/MPRIS state.
- **Search Cursor Clamping**:
  - Clamped `search_cursor` on `Down` key presses, preventing cursor drift past search results.
- **Directory Collapse Cursor Stranding**:
  - Clamped `library_cursor` to visible items when collapsing parent directories.
- **Progress Bar 100% Edge Seeking**:
  - Fixed denominator calculation to allow clicking the rightmost cell to seek to 100%.
- **Browser Search Terminal Output Bleed**:
  - Redirected `stdin`, `stdout`, and `stderr` to null when opening web search URLs, preventing browser diagnostic output from corrupting the TUI.
- **Terminal Height Underflow Guard**:
  - Added safety guard when terminal height is < 10 rows to prevent vertical layout split underflows.

---

## [1.4.3] - 2026-08-26

### Fixed
- **Indic / Hindi Character Duplication & Seeking Distortion**:
  - Resolved character duplication (e.g. `दिदिल`, `पपस`, `रहतीती`, `साँसाँस`) caused by 30 FPS terminal cursor desynchronization when rendering complex combining marks and matras.
  - Implemented automatic full-canvas clearing (`force_terminal_clear`) upon seeking, forwarding, rewinding, or active lyric line transitions to ensure a clean repaint.
  - Throttled visualizer redraws in Full Lyrics Mode to eliminate rapid partial diff artifacts while maintaining responsive 250ms lyric updates.
  - Sanitized escaped quotes and backslashes in LRC files.

---

## [1.4.2] - 2026-08-26

### Fixed
- **Hindi & Indic Script Font Readability**:
  - Resolved font distortion on Hindi (Devanagari) and other Indic scripts (Bengali, Tamil, Telugu, Gujarati, etc.) caused by synthetic bolding in terminal font shapers. Active lyric lines now render cleanly without ligature/matra corruption.
- **Visualizer Bleeding Prevention**:
  - Added explicit buffer clearing (`Clear` widget) to both lyrics and visualizer render regions, preventing visualizer characters from bleeding or ghosting into lyrics during window resize or track changes.
- **Word-by-Word Lyrics & Enhanced LRC Timestamp Stripping**:
  - Fixed an issue where word-by-word synced lyrics displayed raw inline timestamps (e.g., `<00:12.34>`, `[00:12.80]`, `(00:12.34,400)`, `{\k50}`).
  - Built an advanced LRC tokenizer supporting `<mm:ss.xx>`, `[mm:ss.xx]`, QRC `(mm:ss.xx,dur)`, and karaoke tags for both external `.lrc` files and embedded metadata tags.
  - Implemented smooth word-by-word highlighting during playback.

---

## [1.4.1] - 2026-08-24

### Fixed
- **Visualizer Shared Sample Buffer & Calibration Bug**:
  - Fixed a regression where `RodioBackend` created an isolated, unshared audio sample buffer rather than writing into the `Player`'s shared sample buffer.
  - Corrected FFT magnitude normalization by calibrating against Blackman-Harris window coherent gain, resolving the issue where bars saturated at maximum height on song start.
  - Implemented 32 logarithmic musical frequency bands (25 Hz - 18 kHz) across the entire spectrum.
  - Introduced hybrid peak/RMS transient detection with dynamic range expansion (`x^1.35`) and snappy attack / fluid decay ballistics to ensure bars bounce dynamically with the beat and rhythm.
  - Enhanced Braille visualizer with 8-dot vertical resolution patterns for continuous waveform rendering.
  - Added unit test suite in `tests/audio_playback_tests.rs` for visualizer frequency selectivity, silence decay, and sample pipeline flow.

### Changed
- **Pure Desktop PC Architecture**:
  - Completely removed Android/Termux experimental backends, scripts, and documentation in favor of a strictly optimized, unified PC desktop codebase (Linux, macOS, Windows).
  - Streamlined `release.yml` GitHub Actions CI workflow to build optimized binaries for Linux x86_64, macOS Apple Silicon, macOS Intel, and Windows x86_64.

---

## [0.1.4] - 2026-08-21

### Added
- **Command-Line Interface (CLI) Support**:
  - `--help` / `-h`: Displays formatted help documentation with usage, options, and keyboard shortcuts.
  - `--version` / `-v` / `-V`: Displays application version information (`mixed 0.1.4`).
  - `--dir <PATH>` / `-d <PATH>`: Launch directly into a specified music library folder.
  - `--play <FILE>` / `-p <FILE>`: Launch directly and immediately play a specified audio file.
  - Positional argument `mixed [PATH]`: Automatically opens the folder or plays the audio file on startup.
- **Dedicated Panic-Free Symphonia Audio Engine (`SymphoniaSource`)**:
  - Direct integration with `symphonia` for audio decoding and format probing.
  - `SizedFileSource` preserves exact file byte lengths to prevent container probes from failing with `Unseekable`.
  - Extension hints provided directly during format probing for instant container detection.
  - Full native seeking support across all codecs (M4A/AAC, MP3, FLAC, WAV, Ogg Vorbis, Opus, ALAC).
  - Robust error handling returning clean `Result<SymphoniaSource, String>` without uncatchable panics.
- **Automated Audio Integration Tests**:
  - Added test suite for empty (0-byte), corrupted, non-existent, and real `.m4a` audio files.

### Fixed
- Fixed an unhandled thread panic (`internal error: entered unreachable code: Seek errors should not occur during initialization`) in rodio's symphonia wrapper when opening `.m4a`/ISO MP4 audio files.
- Prevented application crashes on 0-byte or corrupted audio files during library scanning and playback.

---

## [0.1.3] - 2026-08-15

### Added
- MPRIS D-Bus integration for Linux desktop environments with real-time metadata and control signals.
- Sixel image caching and high-performance album art rendering.
- Batch sample accumulation buffer (`BATCH_SIZE = 64`) for lock-free audio visualization.
- Rayon parallel library scanner for multi-core directory indexing.

### Fixed
- Terminal raw mode clean restoration on unexpected panics via custom panic hook.
- CPU idle usage optimizations when music is paused.

---

## [0.1.2] - 2026-07-20

### Added
- Real-time FFT audio visualizer with Braille characters.
- Session state persistence (restoring playback position, volume, shuffle, repeat mode).
- Fuzzy search across library tracks and artists.

---

## [0.1.1] - 2026-06-10

### Added
- Synced LRC and unsynced lyrics parser with auto-scrolling.
- Hybrid seek engine with backward fast-forwarding.
- Keyboard shortcuts for playlist navigation and volume control.
