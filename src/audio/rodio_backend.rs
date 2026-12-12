use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::dynamic_mixer::{DynamicMixer, DynamicMixerController};
use rodio::{Sink, Source};

use crate::audio::growing_file::DownloadProgress;
use crate::audio::symphonia_source::{SourceError, SymphoniaSource};
use crate::audio::viz_source::{SharedSampleBuffer, VisualizerSource};

/// `current_path` marker for a live PCM stream (no file behind it).
const PCM_STREAM_PATH: &str = "spotify:stream";

/// Minimum distance ahead of the playhead for an in-place seek on a partial file.
const FORWARD_SEEK_MARGIN_MS: u64 = 1000;

/// First wait before another attempt to open a failed output device; it doubles
/// with each attempt up to `REOPEN_MAX_DELAY`.
const REOPEN_FIRST_DELAY: Duration = Duration::from_millis(500);
const REOPEN_MAX_DELAY: Duration = Duration::from_secs(30);

/// The device stream and the mixer that feeds it: rodio's `OutputStream`, but with
/// an error callback of our own, as rodio's prints every error to stderr (the log).
struct Output {
    mixer: Arc<DynamicMixerController<f32>>,
    /// Set by the error callback: the stream is dead and must be opened again.
    failed: Arc<AtomicBool>,
    opened: Instant,
    /// When the device last asked for audio, in ms after `opened`
    last_pull_ms: Arc<AtomicU64>,
    _stream: rodio::cpal::Stream,
}

/// A device that has not asked for audio for this long is gone, even without an
/// error: after a PipeWire restart cpal waits on the old server forever. It asks
/// every few ms, paused or not.
const OUTPUT_SILENT_LIMIT: Duration = Duration::from_secs(2);

fn went_silent(opened: Instant, last_pull_ms: u64, now: Instant) -> bool {
    let since_open = now.saturating_duration_since(opened).as_millis() as u64;
    since_open > last_pull_ms + OUTPUT_SILENT_LIMIT.as_millis() as u64
}

impl Output {
    fn dead(&self, now: Instant) -> bool {
        if self.failed.load(Ordering::Acquire) {
            return true;
        }
        let silent = went_silent(self.opened, self.last_pull_ms.load(Ordering::Relaxed), now);
        if silent {
            log::error!("Audio output stopped asking for audio");
        }
        silent
    }
}

/// How often a seek that the device has not applied yet checks that the device lives
const SEEK_POLL: Duration = Duration::from_millis(50);

/// rodio 0.20's `Sink::try_seek` waits, with no timeout, for the device to apply the
/// seek, so it runs on a helper thread while this one watches `gone`. None: the device
/// is gone and the seek was dropped.
fn seek_unless_gone(
    sink: &Arc<Sink>,
    pos: Duration,
    mut gone: impl FnMut() -> bool,
) -> Option<Result<(), rodio::source::SeekError>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let helper_sink = sink.clone();
    // shortcut: when the device dies mid-seek this helper stays blocked for good (one
    // idle thread per such failure); drop the helper once rodio's seek can time out (0.21+).
    std::thread::spawn(move || {
        let _ = tx.send(helper_sink.try_seek(pos));
    });
    loop {
        match rx.recv_timeout(SEEK_POLL) {
            Ok(answer) => return Some(answer),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if gone() => return None,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Some(Ok(())),
        }
    }
}

/// Paces the attempts to open the output device again after it failed.
#[derive(Default)]
struct Reopen {
    last_try: Option<Instant>,
    delay: Duration,
}

impl Reopen {
    /// Whether to try now; counts the attempt.
    fn due(&mut self, now: Instant) -> bool {
        match self.last_try.map(|t| now.saturating_duration_since(t)) {
            Some(since) if since < self.delay => return false,
            Some(since) if since <= REOPEN_MAX_DELAY * 2 => {
                self.delay = (self.delay * 2).min(REOPEN_MAX_DELAY);
            }
            // First failure, or the device worked for a while since the last one
            _ => self.delay = REOPEN_FIRST_DELAY,
        }
        self.last_try = Some(now);
        true
    }
}

/// cpal calls this on every failure of the stream, over a thousand times a second
/// once ALSA reports POLLERR: flag it for the player thread and log it once.
fn on_stream_error(failed: Arc<AtomicBool>) -> impl FnMut(rodio::cpal::StreamError) + Send {
    move |err| {
        if !failed.swap(true, Ordering::AcqRel) {
            log::error!("Audio output failed: {err}");
        }
    }
}

/// Open the default output device, else any other (as `OutputStream::try_default`).
fn open_output() -> Option<Output> {
    let host = rodio::cpal::default_host();
    if let Some(output) = host.default_output_device().as_ref().and_then(open_device) {
        return Some(output);
    }
    host.output_devices().ok()?.find_map(|d| open_device(&d))
}

/// Open `device` with its default format, else the first other one it accepts.
fn open_device(device: &rodio::cpal::Device) -> Option<Output> {
    if let Some(output) = device
        .default_output_config()
        .ok()
        .and_then(|config| open_stream(device, config))
    {
        return Some(output);
    }
    device
        .supported_output_configs()
        .ok()?
        .find_map(|config| open_stream(device, config.with_max_sample_rate()))
}

fn open_stream(
    device: &rodio::cpal::Device,
    config: rodio::cpal::SupportedStreamConfig,
) -> Option<Output> {
    use rodio::cpal::SampleFormat as F;
    let (mixer, rx) = rodio::dynamic_mixer::mixer::<f32>(config.channels(), config.sample_rate().0);
    let failed = Arc::new(AtomicBool::new(false));
    let on_error = on_stream_error(failed.clone());
    let opened = Instant::now();
    let last_pull_ms = Arc::new(AtomicU64::new(0));
    let pulled = (opened, last_pull_ms.clone());
    let stream_config = config.config();
    let stream = match config.sample_format() {
        F::F32 => build_stream::<f32>(device, &stream_config, rx, on_error, pulled),
        F::F64 => build_stream::<f64>(device, &stream_config, rx, on_error, pulled),
        F::I8 => build_stream::<i8>(device, &stream_config, rx, on_error, pulled),
        F::I16 => build_stream::<i16>(device, &stream_config, rx, on_error, pulled),
        F::I32 => build_stream::<i32>(device, &stream_config, rx, on_error, pulled),
        F::I64 => build_stream::<i64>(device, &stream_config, rx, on_error, pulled),
        F::U8 => build_stream::<u8>(device, &stream_config, rx, on_error, pulled),
        F::U16 => build_stream::<u16>(device, &stream_config, rx, on_error, pulled),
        F::U32 => build_stream::<u32>(device, &stream_config, rx, on_error, pulled),
        F::U64 => build_stream::<u64>(device, &stream_config, rx, on_error, pulled),
        _ => return None,
    }
    .ok()?;
    stream.play().ok()?;
    Some(Output {
        mixer,
        failed,
        opened,
        last_pull_ms,
        _stream: stream,
    })
}

fn build_stream<T>(
    device: &rodio::cpal::Device,
    config: &rodio::cpal::StreamConfig,
    mut rx: DynamicMixer<f32>,
    on_error: impl FnMut(rodio::cpal::StreamError) + Send + 'static,
    (opened, last_pull_ms): (Instant, Arc<AtomicU64>),
) -> Result<rodio::cpal::Stream, rodio::cpal::BuildStreamError>
where
    T: rodio::cpal::SizedSample + rodio::cpal::FromSample<f32>,
{
    device.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], _| {
            last_pull_ms.store(opened.elapsed().as_millis() as u64, Ordering::Relaxed);
            for d in data.iter_mut() {
                *d = rx
                    .next()
                    .map_or(T::EQUILIBRIUM, <T as rodio::cpal::Sample>::from_sample);
            }
        },
        on_error,
        None,
    )
}

/// A track that is being played from a partially downloaded file.
struct Growing {
    part: PathBuf,
    progress: Arc<DownloadProgress>,
    /// Releases the active reader if it is waiting for more data.
    cancel: Arc<AtomicBool>,
}

/// The track being played from a URL (see `range_stream`).
#[cfg(feature = "youtube")]
struct Streaming {
    handle: crate::audio::range_stream::StreamHandle,
    extension: Option<String>,
    /// Releases the active reader if it is waiting for a piece.
    cancel: Arc<AtomicBool>,
}

/// Samples to discard to move `ms` forward: a whole number of frames, so the
/// channels stay aligned (a stray sample swaps left and right).
fn skip_samples(ms: u64, sample_rate: u32, channels: u16) -> u64 {
    ms * u64::from(sample_rate) / 1000 * u64::from(channels)
}

pub struct RodioBackend {
    /// Shared with the thread that waits on its seek (see `seek_unless_gone`)
    sink: Arc<Sink>,
    /// None while the device is lost and not yet opened again.
    output: Option<Output>,
    reopen: Reopen,
    current_channels: u16,
    pub current_sample_rate: u32,
    total_duration: Option<Duration>,
    pub sample_buffer: SharedSampleBuffer,
    skip_request: Arc<AtomicU64>,
    accumulated_ms: u64,
    start_instant: Option<Instant>,
    is_paused: bool,
    current_path: Option<String>,
    volume: u8,
    /// True while a PCM stream is loaded but has not reported its first position.
    clock_held: bool,
    growing: Option<Growing>,
    #[cfg(feature = "youtube")]
    streaming: Option<Streaming>,
    /// Set by the decoder when it stops on an error instead of the end of the track.
    source_error: SourceError,
}

impl RodioBackend {
    pub fn new(sample_buffer: SharedSampleBuffer) -> Option<Self> {
        let output = run_with_high_priority(open_output)?;
        let (sink, queue) = Sink::new_idle();
        output.mixer.add(queue);
        sink.set_volume(0.8);

        let skip_request = Arc::new(AtomicU64::new(0));

        Some(Self {
            sink: Arc::new(sink),
            output: Some(output),
            reopen: Reopen::default(),
            current_channels: 2,
            current_sample_rate: 44100,
            total_duration: None,
            sample_buffer,
            skip_request,
            accumulated_ms: 0,
            start_instant: None,
            is_paused: false,
            current_path: None,
            volume: 80,
            clock_held: false,
            growing: None,
            #[cfg(feature = "youtube")]
            streaming: None,
            source_error: SourceError::default(),
        })
    }

    pub fn play(&mut self, path: &str) -> Result<(), String> {
        self.release_current();
        self.sink.stop();
        self.current_path = Some(path.to_string());

        let source = SymphoniaSource::open_file(path)?;
        self.start_source(source, None)
    }

    /// Play a file that is still being downloaded (`part` is the partial file).
    /// `fallback_duration` is used when the container does not state a length.
    pub fn play_growing(
        &mut self,
        part: &Path,
        progress: Arc<DownloadProgress>,
        fallback_duration: Option<Duration>,
    ) -> Result<(), String> {
        self.release_current();
        self.sink.stop();
        self.current_path = Some(part.to_string_lossy().into_owned());

        let cancel = Arc::new(AtomicBool::new(false));
        let source = SymphoniaSource::open_growing(part, progress.clone(), cancel.clone())?;
        self.growing = Some(Growing {
            part: part.to_path_buf(),
            progress,
            cancel,
        });
        self.start_source(source, fallback_duration)
    }

    /// Play an audio URL while it is fetched in pieces; it is saved as `save_to`
    /// once complete.
    pub fn play_stream(
        &mut self,
        url: &str,
        save_to: PathBuf,
        fallback_duration: Option<Duration>,
    ) -> Result<(), String> {
        self.release_current();
        self.sink.stop();
        #[cfg(feature = "youtube")]
        {
            let extension = save_to
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_string);
            self.current_path = Some(save_to.to_string_lossy().into_owned());
            let handle = crate::audio::range_stream::StreamHandle::open(url, save_to)?;
            let cancel = Arc::new(AtomicBool::new(false));
            let source =
                SymphoniaSource::open_stream(handle.reader(cancel.clone()), extension.as_deref())?;
            self.streaming = Some(Streaming {
                handle,
                extension,
                cancel,
            });
            self.start_source(source, fallback_duration)
        }
        #[cfg(not(feature = "youtube"))]
        {
            let _ = (url, save_to, fallback_duration);
            Err("This build cannot stream".to_string())
        }
    }

    /// Append a freshly opened decoder to a new sink and start the clock.
    fn start_source(
        &mut self,
        source: SymphoniaSource,
        fallback_duration: Option<Duration>,
    ) -> Result<(), String> {
        let sr = source.sample_rate();
        let ch = source.channels();
        self.current_sample_rate = sr;
        self.current_channels = ch;
        self.source_error = source.error_slot();
        self.total_duration = source.total_duration().or(fallback_duration);

        if let Ok(mut buf) = self.sample_buffer.lock() {
            buf.sample_rate = sr;
        }

        self.skip_request.store(0, Ordering::Release);

        self.sink = self.new_sink();
        let viz_source = VisualizerSource::new(
            source,
            self.sample_buffer.clone(),
            self.skip_request.clone(),
        );
        self.sink.append(viz_source);
        self.sink.play();

        self.accumulated_ms = 0;
        // Without a device the clock waits for it, as the sound does
        self.clock_held = self.output.is_none();
        self.start_instant = self.output.is_some().then(Instant::now);
        self.is_paused = false;

        Ok(())
    }

    /// A sink on the output device, at the current volume. Without a device (it is
    /// being reopened) the sink plays nowhere until `resume_after_reopen` replaces it.
    fn new_sink(&self) -> Arc<Sink> {
        let (sink, queue) = Sink::new_idle();
        if let Some(output) = &self.output {
            output.mixer.add(queue);
        }
        sink.set_volume(self.volume as f32 / 100.0);
        Arc::new(sink)
    }

    /// Drop the stream once the device has failed; true while there is no device.
    fn output_lost(&mut self) -> bool {
        if self.output.as_ref().is_some_and(|o| o.dead(Instant::now())) {
            // Also ends cpal's thread, which spins on a failed ALSA device
            self.output = None;
            // Hold the clock where the sound stopped
            if let Some(start) = self.start_instant.take() {
                self.accumulated_ms += start.elapsed().as_millis() as u64;
            }
            self.clock_held = true;
        }
        self.output.is_none()
    }

    /// If the output device failed: drop its stream, then open the device again
    /// (paced by a back-off). True when it was reopened; the track is then picked
    /// up with `resume_after_reopen`.
    pub fn recover_output(&mut self, now: Instant) -> bool {
        if !self.output_lost() || !self.reopen.due(now) {
            return false;
        }
        self.output = run_with_high_priority(open_output);
        if self.output.is_some() {
            log::info!("Audio output opened again");
        }
        self.output.is_some()
    }

    /// Play the current track again on the reopened device, where it stopped and
    /// keeping its pause state. A live stream needs its fresh `pcm` source.
    pub fn resume_after_reopen(&mut self, pcm: Option<crate::audio::pcm_source::PcmSource>) {
        let pos_ms = self.clock_ms();
        let paused = self.is_paused;
        match pcm {
            Some(source) => {
                let _ = self.play_pcm_source(source, self.total_duration);
                self.sync_position(pos_ms);
                if paused {
                    self.pause();
                }
            }
            None => {
                self.clock_held = false;
                self.reopen_at(pos_ms);
            }
        }
    }

    pub fn play_pcm_source(
        &mut self,
        source: crate::audio::pcm_source::PcmSource,
        duration: Option<Duration>,
    ) -> Result<(), String> {
        self.release_current();
        self.sink.stop();
        self.current_path = Some(PCM_STREAM_PATH.to_string());
        self.current_sample_rate = 44100;
        self.current_channels = 2;
        self.total_duration = duration;

        if let Ok(mut buf) = self.sample_buffer.lock() {
            buf.sample_rate = 44100;
        }

        self.skip_request.store(0, Ordering::Release);

        self.sink = self.new_sink();
        let viz_source = VisualizerSource::new(
            source,
            self.sample_buffer.clone(),
            self.skip_request.clone(),
        );
        self.sink.append(viz_source);
        self.sink.play();

        // The stream is silent until the remote side starts delivering audio:
        // hold the clock at zero until `sync_position` reports the real position.
        self.accumulated_ms = 0;
        self.start_instant = None;
        self.clock_held = true;
        self.is_paused = false;

        Ok(())
    }

    /// Set the playback clock to a position reported by the stream itself.
    pub fn sync_position(&mut self, pos_ms: u64) {
        self.accumulated_ms = pos_ms;
        self.clock_held = false;
        self.start_instant = if self.is_paused {
            None
        } else {
            Some(Instant::now())
        };
    }

    /// Forget per-track state and release a reader blocked on a partial download.
    fn release_current(&mut self) {
        self.source_error = SourceError::default();
        if let Some(growing) = self.growing.take() {
            growing.cancel.store(true, Ordering::Release);
        }
        #[cfg(feature = "youtube")]
        if let Some(streaming) = self.streaming.take() {
            streaming.cancel.store(true, Ordering::Release);
            streaming.handle.stop();
        }
        self.clock_held = false;
    }

    pub fn pause(&mut self) {
        if let Some(start) = self.start_instant.take() {
            self.accumulated_ms += start.elapsed().as_millis() as u64;
            self.sink.pause();
            self.is_paused = true;
        } else if self.clock_held && !self.is_paused {
            self.sink.pause();
            self.is_paused = true;
        }
    }

    pub fn resume(&mut self) {
        if self.start_instant.is_none() {
            self.sink.play();
            if !self.clock_held {
                self.start_instant = Some(Instant::now());
            }
            self.is_paused = false;
        }
    }

    /// Current position on the playback clock, in milliseconds.
    fn clock_ms(&self) -> u64 {
        let running = match &self.start_instant {
            Some(start) if !self.is_paused => start.elapsed().as_millis() as u64,
            _ => 0,
        };
        self.accumulated_ms + running
    }

    /// Furthest position that is safely inside the downloaded part of a growing file.
    fn downloaded_limit_ms(&self, growing: &Growing) -> u64 {
        let have = match std::fs::metadata(&growing.part) {
            Ok(meta) => meta.len(),
            // Renamed to its final name: the download is complete
            Err(_) => return u64::MAX,
        };
        match (growing.progress.total_bytes(), self.total_duration) {
            (Some(total), Some(duration)) => {
                let duration_ms = duration.as_millis() as u64;
                // Assume a roughly constant bitrate and keep a 5% safety margin
                (duration_ms as u128 * have.min(total) as u128 * 95 / (total as u128 * 100)) as u64
            }
            // Without a known size there is no way to tell how far the data reaches
            _ => self.clock_ms(),
        }
    }

    /// Open a fresh decoder for the current track from its start.
    fn open_current(&mut self) -> Result<SymphoniaSource, String> {
        // A stream: a new reader of the same fetching, which then jumps to the seek
        #[cfg(feature = "youtube")]
        if let Some(streaming) = self.streaming.as_mut() {
            streaming.cancel.store(true, Ordering::Release);
            streaming.cancel = Arc::new(AtomicBool::new(false));
            let reader = streaming.handle.reader(streaming.cancel.clone());
            return SymphoniaSource::open_stream(reader, streaming.extension.as_deref());
        }
        if let Some(growing) = self.growing.take() {
            // Stop the previous reader in case it is waiting for data
            growing.cancel.store(true, Ordering::Release);

            let final_path = growing.part.with_extension("");
            if growing.progress.is_done() && final_path.is_file() {
                // Download finished: switch to the complete, fully seekable file
                let path = final_path.to_string_lossy().into_owned();
                let source = SymphoniaSource::open_file(&path)?;
                self.current_path = Some(path);
                return Ok(source);
            }

            let cancel = Arc::new(AtomicBool::new(false));
            let source = SymphoniaSource::open_growing(
                &growing.part,
                growing.progress.clone(),
                cancel.clone(),
            );
            self.growing = Some(Growing { cancel, ..growing });
            return source;
        }

        match self.current_path.as_deref() {
            Some(path) => SymphoniaSource::open_file(path),
            None => Err("No track loaded".to_string()),
        }
    }

    /// Restart the current track on a new sink, positioned at `pos_ms`.
    fn reopen_at(&mut self, pos_ms: u64) {
        let Ok(mut source) = self.open_current() else {
            return;
        };
        self.sink.stop();
        self.sink = self.new_sink();

        // Prefer the decoder's own seek; otherwise decode and discard up to the target.
        let seeked = source.try_seek(Duration::from_millis(pos_ms)).is_ok();
        let sr = source.sample_rate();
        let ch = source.channels();
        self.current_sample_rate = sr;
        self.current_channels = ch;
        self.source_error = source.error_slot();
        let samples_to_skip = if seeked {
            0
        } else {
            skip_samples(pos_ms, sr, ch)
        };

        self.skip_request.store(0, Ordering::Release);
        let viz_source = VisualizerSource::new(
            source,
            self.sample_buffer.clone(),
            self.skip_request.clone(),
        );
        self.skip_request.store(samples_to_skip, Ordering::Release);

        self.sink.append(viz_source);
        if !self.is_paused {
            self.sink.play();
            self.start_instant = Some(Instant::now());
        } else {
            self.sink.pause();
            self.start_instant = None;
        }
        self.accumulated_ms = pos_ms;
    }

    pub fn seek_to(&mut self, target: Duration) {
        let target = if let Some(total) = self.total_duration {
            target.min(total)
        } else {
            target
        };
        let mut pos_ms = target.as_millis() as u64;

        if self.current_path.as_deref() == Some(PCM_STREAM_PATH) {
            self.accumulated_ms = pos_ms;
            if self.start_instant.is_some() {
                self.start_instant = Some(Instant::now());
            }
            return;
        }
        // No device pulls the sink, so its seek would wait forever: move the clock,
        // which is where `resume_after_reopen` starts the track again.
        if self.output_lost() {
            self.accumulated_ms = pos_ms;
            return;
        }

        if let Some(growing) = &self.growing {
            if growing.progress.is_done() {
                // Switches to the finished file, which seeks anywhere
                self.reopen_at(pos_ms);
                return;
            }
            // Still downloading: stay inside the data that has arrived. The partial
            // file is read as a forward-only stream, so going back means reopening.
            let now_ms = self.clock_ms();
            let limit_ms = self.downloaded_limit_ms(growing);
            if pos_ms > limit_ms {
                if limit_ms <= now_ms {
                    // Nothing further ahead has arrived yet
                    return;
                }
                pos_ms = limit_ms;
            }
            // A forward-only reader cannot step back, and a target this close to the
            // playhead may already lie behind the decoder's read position.
            if pos_ms < now_ms + FORWARD_SEEK_MARGIN_MS {
                self.reopen_at(pos_ms);
                return;
            }
        }

        let duration = Duration::from_millis(pos_ms);
        let sink = self.sink.clone();
        let Some(answer) = seek_unless_gone(&sink, duration, || self.output_lost()) else {
            // The device died during the seek: the track starts again there once it is back
            self.accumulated_ms = pos_ms;
            return;
        };
        match answer {
            Ok(()) => {
                self.accumulated_ms = pos_ms;
                if self.start_instant.is_some() {
                    self.start_instant = Some(Instant::now());
                }
            }
            Err(_) => {
                // Native seek failed. Implement hybrid seek.
                let current_ms = self.clock_ms();
                if pos_ms >= current_ms {
                    // Forward seek: calculate samples to skip
                    let diff_ms = pos_ms - current_ms;
                    let channels = self.current_channels;
                    let sample_rate = self.current_sample_rate;
                    let samples_to_skip = skip_samples(diff_ms, sample_rate, channels);

                    self.skip_request
                        .fetch_add(samples_to_skip, Ordering::Release);

                    self.accumulated_ms = pos_ms;
                    if self.start_instant.is_some() {
                        self.start_instant = Some(Instant::now());
                    }
                } else {
                    // Backward seek: reopen and fast-forward
                    self.reopen_at(pos_ms);
                }
            }
        }
    }

    pub fn stop(&mut self) {
        self.release_current();
        self.sink.stop();
        self.start_instant = None;
        self.accumulated_ms = 0;
        self.is_paused = false;
    }

    pub fn set_volume(&mut self, volume: u8) {
        self.volume = volume;
        self.sink.set_volume(volume as f32 / 100.0);
    }

    pub fn get_volume(&mut self) -> Option<u8> {
        Some(self.volume)
    }

    pub fn get_position(&mut self) -> Duration {
        if self.is_finished() {
            if let Some(total) = self.total_duration {
                return total;
            }
        }
        let current = Duration::from_millis(self.clock_ms());
        if let Some(total) = self.total_duration {
            current.min(total)
        } else {
            current
        }
    }

    pub fn get_duration(&mut self) -> Option<Duration> {
        self.total_duration
    }

    pub fn is_finished(&mut self) -> bool {
        self.sink.empty()
    }

    /// Why the decoder ended the track early, if it did (cleared when read).
    pub fn take_source_error(&mut self) -> Option<String> {
        self.source_error.lock().ok()?.take()
    }
}

#[cfg(target_os = "linux")]
fn run_with_high_priority<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::pid_t;
        let old_priority = libc::getpriority(libc::PRIO_PROCESS, tid as libc::id_t);
        let _ = libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, -10);
        let result = f();
        let _ = libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, old_priority);
        result
    }
}

#[cfg(not(target_os = "linux"))]
fn run_with_high_priority<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_is_a_whole_number_of_frames() {
        // 1 ms at 44.1 kHz is 44.1 frames: 44 frames, never an odd stereo sample count
        assert_eq!(skip_samples(1, 44100, 2), 88);
        assert_eq!(skip_samples(1000, 48000, 2), 96000);
        assert_eq!(skip_samples(1000, 44100, 6) % 6, 0);
    }

    /// A backend whose output device is gone (as after `output_lost`).
    fn backend_without_device() -> RodioBackend {
        RodioBackend {
            sink: Arc::new(Sink::new_idle().0),
            output: None,
            reopen: Reopen::default(),
            current_channels: 2,
            current_sample_rate: 44100,
            total_duration: None,
            sample_buffer: crate::audio::viz_source::new_shared_buffer(64),
            skip_request: Arc::new(AtomicU64::new(0)),
            accumulated_ms: 0,
            start_instant: None,
            is_paused: false,
            current_path: None,
            volume: 80,
            clock_held: false,
            growing: None,
            #[cfg(feature = "youtube")]
            streaming: None,
            source_error: SourceError::default(),
        }
    }

    /// Five seconds of silent 44.1 kHz stereo WAV.
    fn silent_wav(path: &Path) {
        let data_len = 44_100u32 * 5 * 4;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        for v in [16u32, 0x0002_0001, 44_100, 44_100 * 4, 0x0010_0004] {
            wav.extend_from_slice(&v.to_le_bytes());
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(wav.len() + data_len as usize, 0);
        std::fs::write(path, wav).unwrap();
    }

    #[test]
    fn a_track_resumes_with_its_position_pause_and_volume_after_the_device_returns() {
        // Arrange: a track loaded, paused and moved while there is no device
        let path = std::env::temp_dir().join(format!("mixed_lost_{}.wav", std::process::id()));
        silent_wav(&path);
        let mut backend = backend_without_device();
        backend.set_volume(35);
        backend.play(path.to_str().unwrap()).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            backend.get_position(),
            Duration::ZERO,
            "no clock without sound"
        );
        backend.pause();
        backend.seek_to(Duration::from_millis(3000)); // must not wait for the sink

        // Act: the device is back (still none here: the new sink plays nowhere)
        backend.resume_after_reopen(None);

        // Assert
        assert_eq!(backend.get_position(), Duration::from_millis(3000));
        assert!(backend.is_paused);
        assert_eq!(backend.sink.volume(), 0.35);
        assert!(!backend.is_finished());
        backend.resume();
        std::thread::sleep(Duration::from_millis(50));
        assert!(backend.get_position() > Duration::from_millis(3000));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn reopen_attempts_back_off_and_start_over_after_a_quiet_spell() {
        let mut reopen = Reopen::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // The first failure is retried at once, then after 0.5 s, 1 s, 2 s...
        assert!(reopen.due(at(0)));
        assert!(!reopen.due(at(100)));
        assert!(reopen.due(at(500)));
        assert!(!reopen.due(at(1400)));
        assert!(reopen.due(at(1500)));
        assert!(!reopen.due(at(3400)));
        assert!(reopen.due(at(3500)));
        // ...never more than REOPEN_MAX_DELAY apart, however long it keeps failing
        let mut now = at(3500);
        for _ in 0..20 {
            now += REOPEN_MAX_DELAY;
            assert!(reopen.due(now));
        }
        assert!(!reopen.due(now + REOPEN_MAX_DELAY - Duration::from_millis(1)));
        now += REOPEN_MAX_DELAY;
        assert!(reopen.due(now));
        // A device that worked for a while is retried at once again
        let later = now + REOPEN_MAX_DELAY * 3;
        assert!(reopen.due(later));
        assert!(!reopen.due(later + Duration::from_millis(100)));
        assert!(reopen.due(later + REOPEN_FIRST_DELAY));
    }

    static STREAM_ERROR_LOGS: AtomicU64 = AtomicU64::new(0);

    struct CountingLogger;

    impl log::Log for CountingLogger {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            // The target is the module that logs: this test module's parent
            if record.target() == module_path!().trim_end_matches("::tests")
                && record.args().to_string().starts_with("Audio output failed")
            {
                STREAM_ERROR_LOGS.fetch_add(1, Ordering::Relaxed);
            }
        }
        fn flush(&self) {}
    }

    #[test]
    fn a_failing_stream_is_flagged_and_logged_once() {
        // Arrange: a stream error that cpal repeats about 1,200 times a second
        log::set_logger(&CountingLogger).expect("no other test installs a logger");
        log::set_max_level(log::LevelFilter::Info);
        let failed = Arc::new(AtomicBool::new(false));
        let mut on_error = on_stream_error(failed.clone());

        // Act
        for _ in 0..10_000 {
            on_error(rodio::cpal::StreamError::BackendSpecific {
                err: rodio::cpal::BackendSpecificError {
                    description: "`alsa::poll()` returned POLLERR".to_string(),
                },
            });
        }

        // Assert
        assert!(failed.load(Ordering::Acquire));
        assert_eq!(STREAM_ERROR_LOGS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_seek_gives_up_when_the_device_is_gone_instead_of_waiting_forever() {
        // Arrange: a sound that nothing pulls any more, as after a PipeWire restart
        let (sink, _queue) = Sink::new_idle();
        sink.append(rodio::source::SineWave::new(440.0));
        let sink = Arc::new(sink);

        // Act
        let started = Instant::now();
        let answer = seek_unless_gone(&sink, Duration::from_secs(5), || true);

        // Assert
        assert!(answer.is_none());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_seek_on_a_playing_device_is_applied() {
        // Arrange: a device that keeps pulling the sink
        let (sink, mut queue) = Sink::new_idle();
        sink.append(rodio::source::SineWave::new(440.0));
        let sink = Arc::new(sink);
        let done = Arc::new(AtomicBool::new(false));
        let pulling = done.clone();
        let device = std::thread::spawn(move || {
            while !pulling.load(Ordering::Relaxed) {
                queue.next();
            }
        });

        // Act
        let answer = seek_unless_gone(&sink, Duration::from_secs(5), || false);
        done.store(true, Ordering::Relaxed);
        device.join().unwrap();

        // Assert
        assert!(matches!(answer, Some(Ok(()))));
    }

    #[test]
    fn a_device_that_stops_asking_for_audio_counts_as_lost() {
        // Arrange: after a PipeWire restart cpal waits forever and reports no error
        let opened = Instant::now();
        let ms = |n| opened + Duration::from_millis(n);

        // Act / Assert: callbacks every few ms keep it alive, 2 s without one ends it
        assert!(!went_silent(opened, 0, ms(1_500)));
        assert!(!went_silent(opened, 4_000, ms(5_900)));
        assert!(went_silent(opened, 4_000, ms(6_100)));
        assert!(went_silent(opened, 0, ms(2_100)));
    }
}
