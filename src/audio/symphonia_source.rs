use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::Source;
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;

use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};
use symphonia::default::get_probe;

/// symphonia's decoders plus libopus for Opus, which symphonia 0.5 cannot decode.
fn codecs() -> &'static symphonia::core::codecs::CodecRegistry {
    static CODECS: std::sync::OnceLock<symphonia::core::codecs::CodecRegistry> =
        std::sync::OnceLock::new();
    CODECS.get_or_init(|| {
        let mut registry = symphonia::core::codecs::CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_all::<symphonia_adapter_libopus::OpusDecoder>();
        registry
    })
}

/// Where a source reports that it stopped on an error rather than at the end of the track.
pub type SourceError = Arc<Mutex<Option<String>>>;

/// Frames between where a seek was asked to land and where the format reader put us.
fn frames_to_discard(
    required_ts: u64,
    actual_ts: u64,
    time_base: Option<TimeBase>,
    sample_rate: u32,
) -> u64 {
    let delta = required_ts.saturating_sub(actual_ts);
    match time_base {
        Some(tb) => {
            let t = tb.calc_time(delta);
            ((t.seconds as f64 + t.frac) * f64::from(sample_rate)).round() as u64
        }
        None => delta,
    }
}

/// Custom MediaSource wrapper that preserves the stream's exact byte length
/// so Symphonia container probes (like ISO MP4/M4A, FLAC, WAV) never fail with Unseekable.
struct SizedFileSource {
    reader: BufReader<File>,
    byte_len: u64,
}

impl Read for SizedFileSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl Seek for SizedFileSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.reader.seek(pos)
    }
}

impl MediaSource for SizedFileSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.byte_len)
    }
}

/// A panic-free, fully-featured audio source powered directly by Symphonia.
///
/// Implements `rodio::Source<Item = f32>` so it can be played directly
/// through `rodio::Sink`, with support for all audio codecs (MP3, M4A/AAC, FLAC,
/// WAV, Vorbis, Opus, ALAC, etc.) and native sample-accurate seeking.
pub struct SymphoniaSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    channels: u16,
    sample_rate: u32,
    total_duration: Option<Duration>,

    conv_buf: Option<SampleBuffer<f32>>,
    current_spec: Option<SignalSpec>,
    sample_buf: Vec<f32>,
    sample_idx: usize,
    time_base: Option<TimeBase>,
    /// Samples still to drop after a seek that landed before the target.
    skip_samples: usize,
    error: SourceError,
}

impl SymphoniaSource {
    /// The slot this source writes to when it stops on an error.
    pub fn error_slot(&self) -> SourceError {
        self.error.clone()
    }

    fn fail(&self, message: String) {
        if let Ok(mut slot) = self.error.lock() {
            slot.get_or_insert(message);
        }
    }

    /// Opens an audio file at `path`, automatically detecting its format with
    /// extension hints, and preparing the decoder.
    pub fn open_file(path: &str) -> Result<Self, String> {
        let file_path = Path::new(path);
        let file = File::open(file_path).map_err(|e| format!("Failed to open file: {}", e))?;
        let metadata = file
            .metadata()
            .map_err(|e| format!("Failed to read file metadata: {}", e))?;
        let byte_len = metadata.len();

        if byte_len == 0 {
            return Err("Audio file is 0 bytes (empty)".to_string());
        }

        let reader = BufReader::new(file);
        let sized_source = Box::new(SizedFileSource { reader, byte_len });
        Self::from_media_source(sized_source, file_path.extension().and_then(|e| e.to_str()))
    }

    /// Opens a file that is still being downloaded. `path` is the partial file
    /// (e.g. `track.m4a.part`); decoding waits for data instead of ending when it
    /// catches up with the download.
    pub fn open_growing(
        path: &Path,
        progress: std::sync::Arc<crate::audio::growing_file::DownloadProgress>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Self, String> {
        let source = crate::audio::growing_file::GrowingFile::open(path, progress, cancel)
            .map_err(|e| format!("Failed to open file: {}", e))?;
        // The container extension sits in front of the downloader's `.part` suffix
        let ext = path
            .file_stem()
            .map(Path::new)
            .and_then(|stem| stem.extension())
            .and_then(|e| e.to_str());
        Self::from_media_source(Box::new(source), ext)
    }

    /// Decode a stream fetched in pieces (see `range_stream`).
    #[cfg(feature = "youtube")]
    pub fn open_stream(
        reader: crate::audio::range_stream::RangeStream,
        extension: Option<&str>,
    ) -> Result<Self, String> {
        Self::from_media_source(Box::new(reader), extension)
    }

    /// Probes `source` (using `extension` as a format hint) and prepares the decoder.
    fn from_media_source(
        source: Box<dyn MediaSource>,
        extension: Option<&str>,
    ) -> Result<Self, String> {
        let mss = MediaSourceStream::new(source, Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = extension {
            hint.with_extension(ext);
        }

        let format_opts = FormatOptions {
            enable_gapless: true,
            ..Default::default()
        };
        let metadata_opts = MetadataOptions::default();

        let probed = get_probe()
            .format(&hint, mss, &format_opts, &metadata_opts)
            .map_err(|e| format!("Unsupported or unrecognized audio format: {}", e))?;

        let format = probed.format;

        // Select the first supported audio track with a non-null codec
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| "No supported audio track found in file".to_string())?
            .clone();

        let track_id = track.id;
        let sample_rate = track
            .codec_params
            .sample_rate
            .filter(|&r| r > 0)
            .unwrap_or(44100);
        let channels = track
            .codec_params
            .channels
            .map(|c| c.count() as u16)
            .filter(|&c| c > 0)
            .unwrap_or(2);

        let time_base = track.codec_params.time_base;
        let total_duration =
            if let (Some(tb), Some(n_frames)) = (time_base, track.codec_params.n_frames) {
                let time = tb.calc_time(n_frames);
                Some(
                    Duration::from_secs(time.seconds)
                        + Duration::from_nanos((time.frac * 1_000_000_000.0) as u64),
                )
            } else {
                None
            };

        let decoder = codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("Failed to instantiate codec decoder: {}", e))?;

        let mut source = Self {
            format,
            decoder,
            track_id,
            channels,
            sample_rate,
            total_duration,
            conv_buf: None,
            current_spec: None,
            sample_buf: Vec::new(),
            sample_idx: 0,
            time_base,
            skip_samples: 0,
            error: SourceError::default(),
        };

        // Pre-decode the first audio packet so that sample_rate and channels
        // accurately reflect the decoded bitstream rather than container headers
        // (e.g. 96kHz AAC in M4A containers declaring 48kHz base headers).
        source.fill_buffer();

        Ok(source)
    }

    /// Attempts to decode the next packet and fill `sample_buf`.
    /// Returns `true` if samples were buffered, or `false` on EOF / unrecoverable error.
    fn fill_buffer(&mut self) -> bool {
        loop {
            match self.format.next_packet() {
                Ok(packet) => {
                    if packet.track_id() != self.track_id {
                        continue;
                    }
                    match self.decoder.decode(&packet) {
                        Ok(decoded) => {
                            let spec = *decoded.spec();
                            // Update sample rate and channels if non-zero to prevent divide-by-zero
                            if spec.rate > 0 {
                                self.sample_rate = spec.rate;
                            }
                            if spec.channels.count() > 0 {
                                self.channels = spec.channels.count() as u16;
                            }

                            if self.conv_buf.is_none()
                                || self.conv_buf.as_ref().unwrap().capacity() < decoded.capacity()
                                || self.current_spec != Some(spec)
                            {
                                self.conv_buf =
                                    Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
                                self.current_spec = Some(spec);
                            }
                            if let Some(ref mut conv) = self.conv_buf {
                                conv.copy_interleaved_ref(decoded);
                                self.sample_buf.clear();
                                self.sample_buf.extend_from_slice(conv.samples());
                                self.sample_idx = self.skip_samples.min(self.sample_buf.len());
                                self.skip_samples -= self.sample_idx;
                                if self.sample_idx == self.sample_buf.len() {
                                    // The whole packet lies before the seek target
                                    continue;
                                }
                                return true;
                            }
                        }
                        Err(Error::DecodeError(_)) => {
                            // Non-fatal frame decode error: skip to next packet
                            continue;
                        }
                        Err(e) => {
                            // Fatal decoder error
                            self.fail(format!("Decoding failed: {e}"));
                            return false;
                        }
                    }
                }
                Err(Error::IoError(ref e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return false;
                }
                Err(Error::IoError(e)) => {
                    self.fail(format!("Reading the audio failed: {e}"));
                    return false;
                }
                Err(_) => {
                    return false;
                }
            }
        }
    }
}

impl Iterator for SymphoniaSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.sample_idx < self.sample_buf.len() {
                let sample = self.sample_buf[self.sample_idx];
                self.sample_idx += 1;
                return Some(sample);
            }

            if !self.fill_buffer() {
                return None;
            }
        }
    }
}

impl Source for SymphoniaSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let target = if let Some(total) = self.total_duration {
            pos.min(total)
        } else {
            pos
        };
        let secs = target.as_secs();
        let frac = (target.subsec_nanos() as f64 / 1_000_000_000.0).min(0.999_999_999);
        let time = Time {
            seconds: secs,
            frac,
        };
        let seek_to = SeekTo::Time {
            time,
            track_id: Some(self.track_id),
        };

        match self.format.seek(SeekMode::Accurate, seek_to) {
            Ok(seeked) => {
                self.decoder.reset();
                self.sample_buf.clear();
                self.sample_idx = 0;
                // Accurate seeks can land on an earlier packet: drop the lead-in
                let frames = frames_to_discard(
                    seeked.required_ts,
                    seeked.actual_ts,
                    self.time_base,
                    self.sample_rate,
                );
                self.skip_samples = frames as usize * usize::from(self.channels);
                Ok(())
            }
            Err(_) => Err(SeekError::NotSupported {
                underlying_source: "symphonia",
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_lead_in_is_converted_to_frames() {
        let tb = Some(TimeBase::new(1, 44100));
        assert_eq!(frames_to_discard(44100, 43000, tb, 44100), 1100);
        // A reader that landed at or after the target discards nothing
        assert_eq!(frames_to_discard(100, 200, tb, 44100), 0);
        // Time base in milliseconds, 48 kHz audio
        let ms = Some(TimeBase::new(1, 1000));
        assert_eq!(frames_to_discard(2000, 1000, ms, 48000), 48000);
    }

    /// A stereo WAV with a tone on the left channel and silence on the right.
    fn left_only_wav(path: &Path) {
        let (rate, frames) = (44_100u32, 44_100u32 * 3);
        let data_len = frames * 4;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let t = i as f32 / rate as f32;
            let left = ((t * 440.0 * std::f32::consts::TAU).sin() * 16_000.0) as i16;
            wav.extend_from_slice(&left.to_le_bytes());
            wav.extend_from_slice(&0i16.to_le_bytes());
        }
        std::fs::write(path, wav).unwrap();
    }

    /// After seeks to odd positions the tone must still come out on the left only.
    fn assert_left_stays_left(path: &Path) {
        let mut source = SymphoniaSource::open_file(path.to_str().unwrap()).unwrap();
        assert_eq!(source.channels(), 2, "{}", path.display());
        for ms in [0u64, 333, 1_001, 777, 1_234, 2_009, 50] {
            source.try_seek(Duration::from_millis(ms)).unwrap();
            let samples: Vec<f32> = source.by_ref().skip(4_000).take(8_000).collect();
            assert_eq!(samples.len(), 8_000, "{} at {ms} ms", path.display());
            let energy = |channel: usize| -> f32 {
                samples
                    .iter()
                    .skip(channel)
                    .step_by(2)
                    .map(|s| s.abs())
                    .sum()
            };
            let (left, right) = (energy(0), energy(1));
            assert!(
                right < left * 0.05,
                "{} at {ms} ms: left {left}, right {right}",
                path.display()
            );
        }
    }

    #[test]
    fn seeking_keeps_the_left_channel_on_the_left() {
        let path = std::env::temp_dir().join(format!("mixed_left_{}.wav", std::process::id()));
        left_only_wav(&path);
        assert_left_stays_left(&path);
        std::fs::remove_file(&path).ok();
        // Other formats, made from that file (e.g. with ffmpeg): MIXED_LR_FILES=a.opus:b.mp3
        if let Ok(files) = std::env::var("MIXED_LR_FILES") {
            for file in files.split(':').filter(|f| !f.is_empty()) {
                assert_left_stays_left(Path::new(file));
            }
        }
    }
}
