use super::{SourceEvent, SourceRequest, SourceTab};
use crate::data::track::TrackRef;
use crossbeam_channel::{Receiver, Sender};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

/// Background network runtime controller.
pub struct SourceRuntime {
    request_tx: Sender<SourceRequest>,
    event_rx: Receiver<SourceEvent>,
    shutdown: Arc<AtomicBool>,
    /// Told when the runtime thread has wound down (its child processes are killed).
    stopped_rx: Receiver<()>,
}

impl SourceRuntime {
    /// Spawn a new background network runtime thread with default configuration.
    pub fn spawn() -> Self {
        Self::spawn_with_config(&crate::config::app_config::AppConfig::default())
    }

    /// Spawn a new background network runtime thread with explicit configuration.
    pub fn spawn_with_config(config: &crate::config::app_config::AppConfig) -> Self {
        let (request_tx, request_rx) = crossbeam_channel::unbounded::<SourceRequest>();
        let (event_tx, event_rx) = crossbeam_channel::unbounded::<SourceEvent>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_clone = shutdown.clone();

        let creds = crate::config::credentials::Credentials::load();
        let yt_cookie = creds.youtube_cookie.clone();
        // Older versions signed in to the Web API with the streaming client ID.
        // Those tokens are dropped, so that the next sign-in replaces them.
        let usable_id = |id: &&str| {
            !id.is_empty() && *id != crate::sources::spotify::SPOTIFY_STREAMING_CLIENT_ID
        };
        let stored_client_id = creds.spotify_client_id.as_deref().filter(usable_id);
        // credentials.json wins; config.json can name a client ID too
        let sp_client_id = Some(
            stored_client_id
                .or(config
                    .spotify_client_id
                    .as_deref()
                    .map(str::trim)
                    .filter(usable_id))
                .unwrap_or(crate::sources::spotify::DEFAULT_SPOTIFY_CLIENT_ID)
                .to_string(),
        );
        let (sp_access, sp_refresh) = creds
            .spotify_token_cache
            .as_deref()
            .filter(|_| stored_client_id.is_some())
            .map(|cache_str| {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(cache_str) {
                    let acc = val
                        .get("access_token")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(ToString::to_string);
                    let ref_tok = val
                        .get("refresh_token")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(ToString::to_string);
                    (acc, ref_tok)
                } else if !cache_str.trim().is_empty() {
                    (Some(cache_str.to_string()), None)
                } else {
                    (None, None)
                }
            })
            .unwrap_or((None, None));

        let yt_cache_mb = config.yt_cache_mb;
        let yt_dlp_path = config.yt_dlp_path.clone();
        let yt_dlp_args = config.yt_dlp_args.clone();
        let yt_quality = config.yt_audio_quality.clone();
        let (stopped_tx, stopped_rx) = crossbeam_channel::bounded::<()>(1);

        // Evict stale YouTube cache at startup
        crate::sources::ytdlp::YtDlp::evict_cache(yt_cache_mb);

        thread::Builder::new()
            .name("mixed-net-runtime".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = event_tx.send(SourceEvent::Error {
                            source: SourceTab::Unified,
                            error: format!("Failed to initialize async network runtime: {}", e),
                        });
                        return;
                    }
                };

                rt.block_on(async move {
                    // The clients start up (network) while holding their locks, so the
                    // request loop runs at once and each request waits only for its own.
                    let yt_client = Arc::new(tokio::sync::Mutex::new(
                        crate::sources::youtube::YouTubeClient::blank(),
                    ));
                    let yt_starting = yt_client.clone().lock_owned().await;
                    tokio::spawn(async move {
                        let mut yt = yt_starting;
                        yt.start(yt_cookie.as_deref()).await;
                    });
                    let spotify_client = Arc::new(tokio::sync::Mutex::new(
                        crate::sources::spotify::SpotifyClient::new(
                            sp_client_id,
                            sp_access,
                            sp_refresh,
                        ),
                    ));
                    let sp_starting = spotify_client.clone().lock_owned().await;
                    tokio::spawn(async move {
                        let mut sp = sp_starting;
                        sp.verify_saved_session().await;
                    });
                    let ytdlp = crate::sources::ytdlp::YtDlp::new(yt_dlp_path, yt_dlp_args)
                        .with_quality(&yt_quality);
                    let in_flight_downloads: InFlightDownloads = Arc::default();

                    let mut last_spotify_refresh = std::time::Instant::now();
                    let mut lyrics_task: Option<(TrackRef, tokio::task::AbortHandle)> = None;

                    while !shutdown_clone.load(Ordering::Relaxed) {
                        // Periodically ensure token stays fresh (every 15 minutes)
                        if last_spotify_refresh.elapsed() >= std::time::Duration::from_secs(15 * 60)
                        {
                            last_spotify_refresh = std::time::Instant::now();
                            let spotify_client = spotify_client.clone();
                            tokio::spawn(async move {
                                let mut sp = spotify_client.lock().await;
                                sp.ensure_fresh_token().await;
                            });
                        }

                        // Receive request or poll shutdown every 100ms
                        let req =
                            match request_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                                Ok(req) => req,
                                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                            };

                        let event_tx = event_tx.clone();
                        let yt_client = yt_client.clone();
                        let spotify_client = spotify_client.clone();
                        let ytdlp = ytdlp.clone();
                        let in_flight = in_flight_downloads.clone();
                        let lyrics_track = match &req {
                            SourceRequest::FetchLyrics { track, .. } => Some(track.clone()),
                            _ => None,
                        };
                        if let Some(track) = &lyrics_track {
                            if !supersede_lyrics_task(&mut lyrics_task, track) {
                                continue;
                            }
                        }
                        let task = tokio::spawn(async move {
                            handle_request(
                                req,
                                event_tx,
                                yt_client,
                                spotify_client,
                                ytdlp,
                                in_flight,
                                yt_cache_mb,
                            )
                            .await;
                        });
                        if let Some(track) = lyrics_track {
                            lyrics_task = Some((track, task.abort_handle()));
                        }
                    }
                });
                // Dropping the tasks kills the yt-dlp processes they wait for
                rt.shutdown_timeout(std::time::Duration::from_secs(1));
                let _ = stopped_tx.send(());
            })
            .expect("Failed to spawn mixed-net-runtime thread");

        Self {
            request_tx,
            event_rx,
            shutdown,
            stopped_rx,
        }
    }

    /// Send a request to the background runtime.
    pub fn send(
        &self,
        req: SourceRequest,
    ) -> Result<(), crossbeam_channel::SendError<SourceRequest>> {
        self.request_tx.send(req)
    }

    /// Borrow the incoming event receiver for select! in main event loop.
    pub fn event_rx(&self) -> &Receiver<SourceEvent> {
        &self.event_rx
    }
}

impl Drop for SourceRuntime {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        // Give the thread a moment to stop its downloads before the process exits
        let _ = self
            .stopped_rx
            .recv_timeout(std::time::Duration::from_secs(3));
    }
}

/// A YouTube download that has not finished yet.
struct InFlightDownload {
    progress: Arc<crate::audio::growing_file::DownloadProgress>,
    /// The partial file, once enough of it exists to start playback.
    streamable: Option<PathBuf>,
}

/// Downloads currently running, keyed by video id. Guarded by a std mutex: it is
/// only held for map updates, never across an await.
type InFlightDownloads = Arc<std::sync::Mutex<std::collections::HashMap<String, InFlightDownload>>>;

#[cfg(feature = "spotify")]
const SPOTIFY_SEARCH_PAGE_SIZE: usize = crate::sources::spotify::SEARCH_PAGE_SIZE;
#[cfg(not(feature = "spotify"))]
const SPOTIFY_SEARCH_PAGE_SIZE: usize = 10;

/// A copy of the Spotify client with a fresh token, for requests that may take
/// long: they run without the client's lock.
async fn fresh_spotify(
    client: &tokio::sync::Mutex<crate::sources::spotify::SpotifyClient>,
) -> crate::sources::spotify::SpotifyClient {
    let mut sp = client.lock().await;
    sp.ensure_fresh_token().await;
    sp.clone()
}

/// Sign in to YouTube Music with `cookie`, and keep it for the next start.
async fn youtube_login(
    yt_client: &tokio::sync::Mutex<crate::sources::youtube::YouTubeClient>,
    cookie: String,
    event_tx: &Sender<SourceEvent>,
) {
    let source = SourceTab::YouTube;
    let mut yt = yt_client.lock().await;
    match yt.login(&cookie).await {
        Ok(_) => {
            let mut creds = crate::config::credentials::Credentials::load();
            creds.youtube_cookie = Some(cookie);
            let _ = creds.save();
            let _ = event_tx.send(SourceEvent::AuthState {
                source,
                connected: true,
                user_name: Some("YouTube Music".to_string()),
                error: None,
            });
            let _ = event_tx.send(SourceEvent::Roots {
                source,
                items: yt.library_roots(),
            });
        }
        Err(err) => {
            let _ = event_tx.send(SourceEvent::AuthState {
                source,
                connected: false,
                user_name: None,
                error: Some(err),
            });
        }
    }
}

/// Make room for a lyrics lookup of `track`: a lookup still running for another track
/// is stopped (its answer is no longer wanted). False if one for `track` is running.
fn supersede_lyrics_task(
    running: &mut Option<(TrackRef, tokio::task::AbortHandle)>,
    track: &TrackRef,
) -> bool {
    if let Some((old, handle)) = running.take_if(|(_, h)| !h.is_finished()) {
        if old == *track {
            *running = Some((old, handle));
            return false;
        }
        handle.abort();
    }
    true
}

async fn handle_request(
    req: SourceRequest,
    event_tx: Sender<SourceEvent>,
    yt_client: Arc<tokio::sync::Mutex<crate::sources::youtube::YouTubeClient>>,
    spotify_client: Arc<tokio::sync::Mutex<crate::sources::spotify::SpotifyClient>>,
    ytdlp: crate::sources::ytdlp::YtDlp,
    in_flight_downloads: InFlightDownloads,
    yt_cache_mb: usize,
) {
    match req {
        SourceRequest::CheckAuth(source) => match source {
            SourceTab::Spotify => {
                let mut sp = spotify_client.lock().await;
                sp.ensure_fresh_token().await;
                let connected = sp.is_authenticated() && sp.can_stream();
                let user_name = sp.user_name().map(|s| s.to_string());
                let error = if connected {
                    None
                } else if sp.is_authenticated() {
                    Some("Playback is not signed in yet. Press Enter to finish.".to_string())
                } else {
                    sp.last_error().map(|s| s.to_string())
                };
                let _ = event_tx.send(SourceEvent::AuthState {
                    source,
                    connected,
                    user_name,
                    error,
                });
                let items = sp.library_roots();
                let _ = event_tx.send(SourceEvent::Roots { source, items });
            }
            SourceTab::YouTube => {
                let yt = yt_client.lock().await;
                let connected = yt.is_authenticated();
                let user_name = if connected {
                    Some("YouTube Music".to_string())
                } else {
                    None
                };
                let error = yt.sign_in_expired().then(|| {
                    "Your YouTube Music sign-in has expired. Press Enter to sign in again."
                        .to_string()
                });
                let _ = event_tx.send(SourceEvent::AuthState {
                    source,
                    connected,
                    user_name,
                    error,
                });
                let items = yt.library_roots();
                let _ = event_tx.send(SourceEvent::Roots { source, items });
            }
            _ => {}
        },
        SourceRequest::Login { source, payload } => match source {
            SourceTab::Spotify => {
                // Signing in takes minutes: do it on a copy (it shares the tokens), so
                // the client stays usable, and put the result back afterwards.
                let mut sp = spotify_client.lock().await.clone();
                let progress = |message: &str| {
                    let _ = event_tx.send(SourceEvent::LoginProgress {
                        source,
                        message: message.to_string(),
                    });
                };
                let result = sp.login(&payload, progress).await;
                *spotify_client.lock().await = sp.clone();
                match result {
                    Ok(user_info) => {
                        let _ = event_tx.send(SourceEvent::AuthState {
                            source,
                            connected: true,
                            user_name: sp.user_name().map(|s| s.to_string()).or(Some(user_info)),
                            error: None,
                        });
                        let roots = sp.library_roots();
                        let _ = event_tx.send(SourceEvent::Roots {
                            source,
                            items: roots,
                        });
                    }
                    Err(err) => {
                        let _ = event_tx.send(SourceEvent::AuthState {
                            source,
                            connected: false,
                            user_name: None,
                            error: Some(err),
                        });
                    }
                }
            }
            SourceTab::YouTube => youtube_login(&yt_client, payload, &event_tx).await,
            _ => {}
        },
        SourceRequest::StreamYouTubeTrack {
            video_id,
            generation,
        } => match ytdlp.stream_url(&video_id, &ytdlp.audio_format).await {
            Ok((url, ext)) => {
                let _ = event_tx.send(SourceEvent::YouTubeTrackUrl { video_id, url, ext });
            }
            Err(e) => {
                log::info!(
                    "Streaming {} failed ({}), downloading it instead",
                    video_id,
                    e
                );
                Box::pin(handle_request(
                    SourceRequest::DownloadYouTubeTrack {
                        video_id,
                        generation,
                    },
                    event_tx,
                    yt_client,
                    spotify_client,
                    ytdlp,
                    in_flight_downloads,
                    yt_cache_mb,
                ))
                .await;
            }
        },
        SourceRequest::PrepareYouTubeTracks { video_ids } => {
            // One after another: each is a yt-dlp run
            for video_id in video_ids {
                if crate::sources::ytdlp::YtDlp::find_cached(&video_id).is_none() {
                    let _ = ytdlp.stream_url(&video_id, &ytdlp.audio_format).await;
                }
            }
        }
        SourceRequest::Radio { seed } => {
            let result = match &seed {
                #[cfg(feature = "spotify")]
                crate::data::track::TrackRef::Spotify(uri) => {
                    // Taken out of the client, so the radio does not hold its lock
                    let catalog = spotify_client.lock().await.catalog();
                    catalog.radio(uri).await
                }
                crate::data::track::TrackRef::YouTube(video_id) => {
                    yt_client.lock().await.radio(video_id).await
                }
                _ => Err("Radio works with Spotify and YouTube tracks".to_string()),
            };
            let _ = event_tx.send(SourceEvent::Radio { seed, result });
        }
        SourceRequest::BrowserLogin(source) => {
            #[cfg(feature = "youtube")]
            if source == SourceTab::YouTube {
                let progress = |message: &str| {
                    let _ = event_tx.send(SourceEvent::LoginProgress {
                        source,
                        message: message.to_string(),
                    });
                };
                let browser = crate::config::app_config::AppConfig::load().youtube_browser;
                let yt_dlp = ytdlp.custom_path.as_deref().unwrap_or("yt-dlp");
                match crate::sources::youtube_login::sign_in(browser.as_deref(), yt_dlp, progress)
                    .await
                {
                    Ok(cookie) => youtube_login(&yt_client, cookie, &event_tx).await,
                    Err(error) => {
                        let _ = event_tx.send(SourceEvent::AuthState {
                            source,
                            connected: false,
                            user_name: None,
                            error: Some(error),
                        });
                    }
                }
            }
            #[cfg(not(feature = "youtube"))]
            let _ = source;
        }
        SourceRequest::FetchRoots(source) => match source {
            SourceTab::Spotify => {
                let sp = spotify_client.lock().await;
                let items = sp.library_roots();
                let _ = event_tx.send(SourceEvent::Roots { source, items });
            }
            SourceTab::YouTube => {
                let yt = yt_client.lock().await;
                let items = yt.library_roots();
                let _ = event_tx.send(SourceEvent::Roots { source, items });
            }
            _ => {}
        },
        SourceRequest::FetchChildren {
            source,
            parent_id,
            page,
        } => match source {
            SourceTab::Spotify => {
                let sp = fresh_spotify(&spotify_client).await;
                if let Err(e) = sp
                    .stream_children(&parent_id, event_tx.clone(), source)
                    .await
                {
                    let _ = event_tx.send(SourceEvent::Error { source, error: e });
                }
            }
            SourceTab::YouTube => {
                let yt = yt_client.lock().await;
                match yt.children(&parent_id).await {
                    Ok(items) => {
                        let _ = event_tx.send(SourceEvent::Children {
                            source,
                            parent_id,
                            items,
                            page,
                            has_more: false,
                        });
                    }
                    Err(e) => {
                        let _ = event_tx.send(SourceEvent::Error { source, error: e });
                    }
                }
            }
            _ => {}
        },
        SourceRequest::Search {
            source,
            query,
            generation,
            page,
        } => {
            if query.trim().is_empty() {
                let _ = event_tx.send(SourceEvent::SearchResults {
                    source,
                    query,
                    generation,
                    items: Vec::new(),
                    page,
                    has_more: false,
                });
                return;
            }
            match source {
                SourceTab::Spotify => {
                    let sp = fresh_spotify(&spotify_client).await;
                    match sp.search(&query, page).await {
                        Ok(items) => {
                            // A full page of any one result type means there may be more.
                            let has_more = items.len() >= SPOTIFY_SEARCH_PAGE_SIZE;
                            let _ = event_tx.send(SourceEvent::SearchResults {
                                source,
                                query,
                                generation,
                                items,
                                page,
                                has_more,
                            });
                        }
                        Err(e) => {
                            let _ = event_tx.send(SourceEvent::Error { source, error: e });
                        }
                    }
                }
                SourceTab::YouTube => {
                    let yt = yt_client.lock().await;
                    match yt.search(&query).await {
                        Ok(items) => {
                            let _ = event_tx.send(SourceEvent::SearchResults {
                                source,
                                query,
                                generation,
                                items,
                                page,
                                has_more: false,
                            });
                        }
                        Err(e) => {
                            let _ = event_tx.send(SourceEvent::Error { source, error: e });
                        }
                    }
                }
                _ => {}
            }
        }
        SourceRequest::FetchCover { url } => {
            if let Some(path) = fetch_and_cache_cover(&url).await {
                let _ = event_tx.send(SourceEvent::CoverFetched { url, path });
            }
        }
        SourceRequest::FetchLyrics { track, query } => {
            #[cfg(any(feature = "spotify", feature = "youtube"))]
            let result = match lyrics_http() {
                Ok(http) => {
                    crate::sources::lyrics::find(
                        &http,
                        &query,
                        youtube_lyrics(&yt_client, &track, &query),
                    )
                    .await
                }
                Err(e) => Err(e),
            };
            #[cfg(not(any(feature = "spotify", feature = "youtube")))]
            let result = {
                let _ = query;
                Err(NO_ONLINE_LYRICS.to_string())
            };
            let _ = event_tx.send(SourceEvent::LyricsFetched { track, result });
        }
        SourceRequest::SearchLyrics { track, query, text } => {
            #[cfg(any(feature = "spotify", feature = "youtube"))]
            let result = match lyrics_http() {
                Ok(http) => {
                    let extra = youtube_lyrics(&yt_client, &track, &query);
                    crate::sources::lyrics::search(&http, &query, text.as_deref(), extra).await
                }
                Err(e) => Err(e),
            };
            #[cfg(not(any(feature = "spotify", feature = "youtube")))]
            let result = {
                let _ = (query, text);
                Err(NO_ONLINE_LYRICS.to_string())
            };
            let _ = event_tx.send(SourceEvent::LyricsMatches { track, result });
        }
        SourceRequest::DownloadYouTubeTrack {
            video_id,
            generation,
        } => {
            let progress = {
                let Ok(mut active) = in_flight_downloads.lock() else {
                    return;
                };
                if let Some(running) = active.get(&video_id) {
                    // Already downloading (e.g. as a prefetch). If it is playable by
                    // now, say so again for this request; otherwise the running
                    // download reports it when it gets there.
                    if let Some(path) = running.streamable.clone() {
                        let _ = event_tx.send(SourceEvent::YouTubeTrackStreamable {
                            video_id,
                            path,
                            progress: running.progress.clone(),
                        });
                    }
                    return;
                }
                let progress = Arc::new(crate::audio::growing_file::DownloadProgress::default());
                active.insert(
                    video_id.clone(),
                    InFlightDownload {
                        progress: progress.clone(),
                        streamable: None,
                    },
                );
                progress
            };

            let format = ytdlp.audio_format.clone();
            let res = ytdlp
                .download_audio(&video_id, &format, &progress, |path| {
                    if let Ok(mut active) = in_flight_downloads.lock() {
                        if let Some(running) = active.get_mut(&video_id) {
                            running.streamable = Some(path.clone());
                        }
                    }
                    let _ = event_tx.send(SourceEvent::YouTubeTrackStreamable {
                        video_id: video_id.clone(),
                        path,
                        progress: progress.clone(),
                    });
                })
                .await;
            if let Ok(mut active) = in_flight_downloads.lock() {
                active.remove(&video_id);
            }

            match res {
                Ok(path) => {
                    crate::sources::ytdlp::YtDlp::evict_cache(yt_cache_mb);
                    let _ = event_tx.send(SourceEvent::YouTubeTrackDownloaded {
                        video_id,
                        path,
                        generation,
                    });
                }
                Err(error) => {
                    let _ = event_tx.send(SourceEvent::YouTubeDownloadFailed {
                        video_id,
                        error,
                        generation,
                    });
                }
            }
        }
    }
}

#[cfg(not(any(feature = "spotify", feature = "youtube")))]
const NO_ONLINE_LYRICS: &str = "This build has no online lyrics";

/// YouTube Music's lyrics of the track, if it is a YouTube one: a lookup the
/// lyrics services are asked beside.
#[cfg(any(feature = "spotify", feature = "youtube"))]
fn youtube_lyrics(
    yt_client: &Arc<tokio::sync::Mutex<crate::sources::youtube::YouTubeClient>>,
    track: &crate::data::track::TrackRef,
    query: &crate::sources::LyricsQuery,
) -> Option<crate::sources::lyrics::Lookup> {
    let crate::data::track::TrackRef::YouTube(video_id) = track else {
        return None;
    };
    let (yt_client, video_id, query) = (yt_client.clone(), video_id.clone(), query.clone());
    Some(Box::pin(async move {
        let found = yt_client.lock().await.lyrics(&video_id).await?;
        Ok(found.and_then(|text| crate::sources::lyrics::youtube_candidate(&text, &query)))
    }))
}

#[cfg(any(feature = "spotify", feature = "youtube"))]
fn lyrics_http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())
}

async fn fetch_and_cache_cover(url: &str) -> Option<PathBuf> {
    #[cfg(any(feature = "spotify", feature = "youtube"))]
    {
        use crate::utils::hash::fnv1a_hex;
        let cover_hash = fnv1a_hex(url);
        let mut cache_dir = directories::ProjectDirs::from("", "", "mixed")
            .map(|d| d.cache_dir().to_path_buf())
            .unwrap_or_else(std::env::temp_dir);
        cache_dir.push("covers");
        let _ = tokio::fs::create_dir_all(&cache_dir).await;
        let file_path = cache_dir.join(format!("{}.jpg", cover_hash));

        if file_path.exists() {
            return Some(file_path);
        }

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .ok()?;
        let resp = client.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }

        let bytes = resp.bytes().await.ok()?;
        let tmp_path = file_path.with_extension("tmp");
        if tokio::fs::write(&tmp_path, &bytes).await.is_ok() {
            let _ = tokio::fs::rename(&tmp_path, &file_path).await;
            return Some(file_path);
        }
        None
    }
    #[cfg(not(any(feature = "spotify", feature = "youtube")))]
    {
        let _ = url;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_new_lyrics_lookup_stops_the_one_for_the_previous_track() {
        let (a, b) = (TrackRef::YouTube("a".into()), TrackRef::YouTube("b".into()));
        let first = tokio::spawn(std::future::pending::<()>());
        let mut running = Some((a.clone(), first.abort_handle()));

        assert!(
            !supersede_lyrics_task(&mut running, &a),
            "same track keeps running"
        );
        assert!(!first.is_finished());

        assert!(supersede_lyrics_task(&mut running, &b));
        assert!(first.await.unwrap_err().is_cancelled());
    }
}
