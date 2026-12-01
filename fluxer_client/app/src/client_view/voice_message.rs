//! Voice message recording modal (cpal -> 16-bit PCM mono WAV -> waveform + upload)
//! and received voice message playback engine (download to tempfile -> rodio).

use std::collections::HashMap;
use std::io::BufReader;
use std::num::NonZero;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use base64::Engine as _;
use bytes::Bytes;
use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use fluxer_client_core::rest::{UploadFile, UploadSource};
use fluxer_client_core::state::message_flags;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, Task,
    Window, div, prelude::*, px,
};
use rodio::Source as _;
use rodio::buffer::SamplesBuffer;
use rodio::{Decoder, DeviceSinkBuilder, Player};

use super::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::tts::parse_pcm_wav;
use crate::ui::{l10n, overlay};

/// Minimum voice message duration (`VoiceMessageConstants.ts`).
pub(crate) const MIN_DURATION_MS: u64 = 500;
/// Minimum trimmed selection duration in seconds.
pub(crate) const MIN_SELECTION_SECS: f32 = 0.5;
/// Fixed pixel width of the review-phase trim waveform track.
const TRIM_TRACK_WIDTH: f32 = 280.0;
/// Maximum waveform points sent in `attachments[].waveform` (`VoiceMessageRecordingUtils.ts`).
pub(crate) const MAX_WAVEFORM_POINTS: usize = 256;
/// Sampling interval for waveform RMS buckets (0.1 s).
const WAVEFORM_INTERVAL_SECS: f64 = 0.1;
/// Number of visual waveform bars rendered in the player and modal (`VoiceMessagePlayer.tsx`).
pub(crate) const PLAYER_BAR_COUNT: usize = 32;
/// Official playback speed cycle (`VoiceMessagePlayer.tsx`).
pub(crate) const PLAYBACK_RATES: [f32; 4] = [0.75, 1.0, 1.5, 2.0];
/// Maximum decoded audio tracks cached in memory.
const MAX_CACHED_TRACKS: usize = 16;
/// Maximum audio download size (25 MiB).
const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;

/// Formats seconds as `m:ss` (e.g. `0:05`, `1:23`).
pub(crate) fn format_duration(secs: f32) -> String {
    let total = secs.max(0.0).floor() as u32;
    let mins = total / 60;
    let rem = total % 60;
    format!("{mins}:{rem:02}")
}

/// Encodes mono `f32` samples (`-1.0..=1.0`) as a 16-bit signed LE RIFF/WAVE file.
pub(crate) fn encode_mono_pcm16_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let sample_rate = sample_rate.max(8_000);
    let data_bytes = (samples.len() as u32).saturating_mul(2);
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate.saturating_mul(2);
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // audio_format = PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align (1ch * 16bit / 8)
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let pcm = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

/// Computes `(duration_ceil_secs, waveform_base64, raw_bytes)` from mono `f32` samples.
/// Buckets are 0.1 s RMS mapped to `0..=255`, capped at [`MAX_WAVEFORM_POINTS`] (256).
pub(crate) fn compute_waveform(samples: &[f32], sample_rate: u32) -> (u32, String, Vec<u8>) {
    let sr = sample_rate.max(1) as f64;
    if samples.is_empty() {
        let bytes = vec![0u8; 1];
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return (1, b64, bytes);
    }
    let duration_secs = samples.len() as f64 / sr;
    let duration_ceil = (duration_secs.ceil() as u32).max(1);
    let desired_points = ((duration_secs / WAVEFORM_INTERVAL_SECS).ceil() as usize)
        .clamp(1, MAX_WAVEFORM_POINTS);
    let mut bytes = Vec::with_capacity(desired_points);
    for i in 0..desired_points {
        let start = i * samples.len() / desired_points;
        let end = ((i + 1) * samples.len() / desired_points).max(start + 1).min(samples.len());
        let slice = &samples[start..end];
        let sum_sq: f64 = slice.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        let rms = (sum_sq / slice.len() as f64).sqrt();
        // Slight boost for typical speech RMS so bars are visually informative, clamped to 0..=255.
        let byte = (rms.clamp(0.0, 1.0) * 255.0).round() as u8;
        bytes.push(byte);
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    (duration_ceil, b64, bytes)
}

/// Decodes a base64 waveform string and resamples it to `bar_count` normalized floats (`0.0..=1.0`).
pub(crate) fn decode_waveform_bars(waveform_b64: &str, bar_count: usize) -> Vec<f32> {
    let count = bar_count.max(1);
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(waveform_b64.trim()) else {
        return vec![0.15; count];
    };
    if raw.is_empty() {
        return vec![0.15; count];
    }
    let mut bars = Vec::with_capacity(count);
    for i in 0..count {
        let start = i * raw.len() / count;
        let end = ((i + 1) * raw.len() / count).max(start + 1).min(raw.len());
        let avg = raw[start..end].iter().map(|&b| f32::from(b) / 255.0).sum::<f32>() / (end - start) as f32;
        bars.push(avg.clamp(0.0, 1.0));
    }
    bars
}

// ---------------------------------------------------------------------------
// Recording (cpal input -> mono f32 buffer)
// ---------------------------------------------------------------------------

struct CapturedAudio {
    samples: Vec<f32>,
    sample_rate: u32,
    live_bars: Vec<f32>,
    error: Option<String>,
}

pub(crate) struct VoiceRecorder {
    shared: Arc<Mutex<CapturedAudio>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl VoiceRecorder {
    pub(crate) fn start(device_name: Option<String>) -> Self {
        let shared = Arc::new(Mutex::new(CapturedAudio {
            samples: Vec::with_capacity(48_000 * 10),
            sample_rate: 48_000,
            live_bars: vec![0.05; PLAYER_BAR_COUNT],
            error: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared_bg, stop_bg) = (shared.clone(), stop.clone());
        let handle = std::thread::Builder::new()
            .name("fluxer-voice-recorder".to_owned())
            .spawn(move || {
                if let Err(err) = run_capture(device_name.as_deref(), &shared_bg, &stop_bg) {
                    tracing::warn!(%err, "voice message capture failed");
                    shared_bg.lock().unwrap_or_else(std::sync::PoisonError::into_inner).error = Some(err);
                }
            })
            .ok();
        Self { shared, stop, handle }
    }

    pub(crate) fn live_bars(&self) -> Vec<f32> {
        self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner).live_bars.clone()
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner).error.clone()
    }

    pub(crate) fn finish(mut self) -> Result<(Vec<f32>, u32), String> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let mut guard = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(err) = guard.error.clone() {
            return Err(err);
        }
        let sr = guard.sample_rate;
        let samples = std::mem::take(&mut guard.samples);
        Ok((samples, sr))
    }
}

impl Drop for VoiceRecorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run_capture(name: Option<&str>, shared: &Arc<Mutex<CapturedAudio>>, stop: &Arc<AtomicBool>) -> Result<(), String> {
    let host = cpal::default_host();
    let named = name.and_then(|wanted| {
        host.input_devices()
            .ok()?
            .find(|d| d.description().is_ok_and(|desc| desc.name() == wanted))
    });
    let device = named.or_else(|| host.default_input_device()).ok_or("No microphone input device found")?;
    let format = device
        .default_input_config()
        .map_err(|err| format!("Could not read input format: {err}"))?;
    let config = format.config();
    let channels = config.channels.max(1) as usize;
    let sample_rate = config.sample_rate;
    {
        let mut guard = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sample_rate = sample_rate;
    }
    let stream = match format.sample_format() {
        SampleFormat::U8 => build_capture_stream::<u8>(&device, config, channels, shared),
        SampleFormat::I16 => build_capture_stream::<i16>(&device, config, channels, shared),
        SampleFormat::I32 => build_capture_stream::<i32>(&device, config, channels, shared),
        SampleFormat::F32 => build_capture_stream::<f32>(&device, config, channels, shared),
        SampleFormat::F64 => build_capture_stream::<f64>(&device, config, channels, shared),
        other => return Err(format!("Unsupported input sample format: {other:?}")),
    }?;
    stream.play().map_err(|err| format!("Could not start recording stream: {err}"))?;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(30));
    }
    drop(stream);
    Ok(())
}

fn build_capture_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    channels: usize,
    shared: &Arc<Mutex<CapturedAudio>>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let shared = shared.clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                if data.is_empty() {
                    return;
                }
                let mut mono = Vec::with_capacity(data.len() / channels + 1);
                let mut sum_sq = 0.0f32;
                for frame in data.chunks(channels) {
                    let sum: f32 = frame.iter().map(|s| {
                        let v: f32 = (*s).to_sample();
                        v
                    }).sum();
                    let avg = sum / frame.len() as f32;
                    sum_sq += avg * avg;
                    mono.push(avg);
                }
                let rms = (sum_sq / mono.len().max(1) as f32).sqrt();
                let bar = (rms * 3.0).clamp(0.05, 1.0);
                let mut guard = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                // Cap at 5 minutes of 48kHz mono (~57 MB f32) to prevent unbounded memory growth.
                if guard.samples.len() < 48_000 * 300 {
                    guard.samples.extend_from_slice(&mono);
                }
                if guard.live_bars.len() >= PLAYER_BAR_COUNT {
                    guard.live_bars.remove(0);
                }
                guard.live_bars.push(bar);
            },
            |err| tracing::debug!(%err, "voice recorder stream error"),
            None,
        )
        .map_err(|err| format!("Could not open input device: {err}"))
}

// ---------------------------------------------------------------------------
// Recording Modal State
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrimHandle {
    Start,
    End,
}

/// Slices mono PCM samples to `[start_secs, end_secs]` clamped to valid bounds.
pub(crate) fn slice_pcm_samples(samples: &[f32], sample_rate: u32, start_secs: f32, end_secs: f32) -> &[f32] {
    if samples.is_empty() || sample_rate == 0 {
        return samples;
    }
    let start_idx = ((start_secs.max(0.0) * sample_rate as f32).round() as usize).min(samples.len());
    let end_idx = ((end_secs.max(0.0) * sample_rate as f32).round() as usize).clamp(start_idx, samples.len());
    if start_idx >= end_idx {
        return samples;
    }
    &samples[start_idx..end_idx]
}

pub(crate) enum VoiceModalPhase {
    Recording {
        recorder: VoiceRecorder,
        started_at: Instant,
    },
    Review {
        samples: Vec<f32>,
        sample_rate: u32,
        exact_duration: f32,
        bars: Vec<f32>,
        trim_start: f32,
        trim_end: f32,
        dragging: Option<(TrimHandle, f32, f32)>,
    },
    Error(String),
}

pub(crate) struct VoiceMessageModal {
    pub(crate) channel_id: fluxer_client_core::state::Snowflake,
    pub(crate) phase: VoiceModalPhase,
}

// ---------------------------------------------------------------------------
// Received Voice Message Playback Engine (download -> tempfile -> rodio)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct DecodedAudio {
    channels: u16,
    sample_rate: u32,
    samples: Vec<f32>,
    duration_secs: f32,
}

enum PlayerCmd {
    Play { audio: Arc<DecodedAudio>, start_secs: f32, speed: f32, volume: f32 },
    Pause,
    Resume,
    SetSpeed(f32),
    SetVolume(f32),
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlaybackSnapshot {
    pub(crate) is_active: bool,
    pub(crate) is_playing: bool,
    pub(crate) is_loading: bool,
    pub(crate) position_secs: f32,
    pub(crate) duration_secs: f32,
    pub(crate) rate: f32,
    pub(crate) volume: f32,
    pub(crate) muted: bool,
    pub(crate) error: Option<SharedString>,
}

struct PlaybackStatus {
    pos_ms: AtomicU32,
    is_playing: AtomicBool,
    finished: AtomicBool,
}

pub(crate) struct VoiceMessagePlayer {
    active_id: Option<String>,
    loading_id: Option<String>,
    duration_secs: f32,
    rate_index: usize,
    volume: f32,
    muted: bool,
    error: Option<SharedString>,
    cache: HashMap<String, Arc<DecodedAudio>>,
    cmd_tx: Option<mpsc::Sender<PlayerCmd>>,
    status: Arc<PlaybackStatus>,
    _download_task: Option<Task<()>>,
    _tick_task: Option<Task<()>>,
}

impl Default for VoiceMessagePlayer {
    fn default() -> Self {
        Self {
            active_id: None,
            loading_id: None,
            duration_secs: 0.0,
            rate_index: 1, // 1.0x
            volume: 1.0,
            muted: false,
            error: None,
            cache: HashMap::new(),
            cmd_tx: None,
            status: Arc::new(PlaybackStatus {
                pos_ms: AtomicU32::new(0),
                is_playing: AtomicBool::new(false),
                finished: AtomicBool::new(false),
            }),
            _download_task: None,
            _tick_task: None,
        }
    }
}

impl VoiceMessagePlayer {
    pub(crate) fn rate(&self) -> f32 {
        PLAYBACK_RATES[self.rate_index % PLAYBACK_RATES.len()]
    }

    pub(crate) fn volume(&self) -> f32 {
        self.volume
    }

    pub(crate) fn is_muted(&self) -> bool {
        self.muted
    }

    pub(crate) fn effective_volume(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume.clamp(0.0, 1.0) }
    }

    pub(crate) fn snapshot(&self, id: &str, fallback_duration: f32) -> PlaybackSnapshot {
        let is_active = self.active_id.as_deref() == Some(id);
        let is_loading = self.loading_id.as_deref() == Some(id);
        if !is_active && !is_loading {
            return PlaybackSnapshot {
                is_active: false,
                is_playing: false,
                is_loading: false,
                position_secs: 0.0,
                duration_secs: fallback_duration,
                rate: self.rate(),
                volume: self.volume,
                muted: self.muted,
                error: None,
            };
        }
        let duration = if self.duration_secs > 0.0 { self.duration_secs } else { fallback_duration };
        let pos = if self.status.finished.load(Ordering::Relaxed) {
            0.0
        } else {
            (self.status.pos_ms.load(Ordering::Relaxed) as f32 / 1000.0).min(duration.max(0.01))
        };
        PlaybackSnapshot {
            is_active,
            is_playing: is_active && self.status.is_playing.load(Ordering::Relaxed) && !self.status.finished.load(Ordering::Relaxed),
            is_loading,
            position_secs: pos,
            duration_secs: duration,
            rate: self.rate(),
            volume: self.volume,
            muted: self.muted,
            error: if is_active { self.error.clone() } else { None },
        }
    }

    fn ensure_worker(&mut self) -> Option<&mpsc::Sender<PlayerCmd>> {
        if self.cmd_tx.is_none() {
            let (tx, rx) = mpsc::channel::<PlayerCmd>();
            let status = self.status.clone();
            let spawned = std::thread::Builder::new()
                .name("fluxer-voice-player".to_owned())
                .spawn(move || run_player_thread(rx, status));
            if spawned.is_ok() {
                self.cmd_tx = Some(tx);
            }
        }
        self.cmd_tx.as_ref()
    }

    pub(crate) fn stop(&mut self) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(PlayerCmd::Stop);
        }
        self.status.is_playing.store(false, Ordering::Relaxed);
        self.status.pos_ms.store(0, Ordering::Relaxed);
        self.status.finished.store(false, Ordering::Relaxed);
        self.active_id = None;
        self.loading_id = None;
        self.error = None;
        self._download_task = None;
        self._tick_task = None;
    }

    fn play_decoded(&mut self, id: String, audio: Arc<DecodedAudio>, start_secs: f32) {
        self.active_id = Some(id);
        self.loading_id = None;
        self.duration_secs = audio.duration_secs;
        self.error = None;
        self.status.finished.store(false, Ordering::Relaxed);
        self.status.pos_ms.store((start_secs.max(0.0) * 1000.0) as u32, Ordering::Relaxed);
        self.status.is_playing.store(true, Ordering::Relaxed);
        let speed = self.rate();
        let volume = self.effective_volume();
        if let Some(tx) = self.ensure_worker() {
            let _ = tx.send(PlayerCmd::Play { audio, start_secs, speed, volume });
        }
    }
}

impl Drop for VoiceMessagePlayer {
    fn drop(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(PlayerCmd::Stop);
        }
    }
}

fn run_player_thread(rx: mpsc::Receiver<PlayerCmd>, status: Arc<PlaybackStatus>) {
    let mut sink = match DeviceSinkBuilder::open_default_sink() {
        Ok(mut s) => {
            s.log_on_drop(false);
            s
        }
        Err(err) => {
            tracing::warn!(%err, "voice message player could not open audio output");
            status.is_playing.store(false, Ordering::Relaxed);
            return;
        }
    };
    let mut player: Option<Player> = None;
    let mut current_pos_secs: f32 = 0.0;
    let mut current_duration: f32 = 0.0;
    let mut current_speed: f32 = 1.0;
    let mut current_volume: f32 = 1.0;
    let mut is_paused = false;
    let mut last_tick = Instant::now();

    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(cmd) => match cmd {
                PlayerCmd::Play { audio, start_secs, speed, volume } => {
                    if let Some(p) = player.take() {
                        p.stop();
                    }
                    let Some(ch) = NonZero::new(audio.channels) else { continue };
                    let Some(sr) = NonZero::new(audio.sample_rate) else { continue };
                    let start = start_secs.clamp(0.0, audio.duration_secs);
                    let start_frame = (start * audio.sample_rate as f32) as usize;
                    let start_idx = (start_frame * audio.channels as usize).min(audio.samples.len());
                    let slice = audio.samples[start_idx..].to_vec();
                    let p = Player::connect_new(sink.mixer());
                    p.set_speed(speed);
                    p.set_volume(volume);
                    p.append(SamplesBuffer::new(ch, sr, slice));
                    p.play();
                    player = Some(p);
                    current_pos_secs = start;
                    current_duration = audio.duration_secs;
                    current_speed = speed;
                    current_volume = volume;
                    is_paused = false;
                    last_tick = Instant::now();
                    status.finished.store(false, Ordering::Relaxed);
                    status.is_playing.store(true, Ordering::Relaxed);
                    status.pos_ms.store((current_pos_secs * 1000.0) as u32, Ordering::Relaxed);
                }
                PlayerCmd::Pause => {
                    if let Some(p) = &player {
                        p.pause();
                    }
                    is_paused = true;
                    status.is_playing.store(false, Ordering::Relaxed);
                }
                PlayerCmd::Resume => {
                    if let Some(p) = &player {
                        p.play();
                    }
                    is_paused = false;
                    last_tick = Instant::now();
                    status.is_playing.store(true, Ordering::Relaxed);
                }
                PlayerCmd::SetSpeed(speed) => {
                    current_speed = speed;
                    if let Some(p) = &player {
                        p.set_speed(speed);
                    }
                }
                PlayerCmd::SetVolume(volume) => {
                    current_volume = volume.clamp(0.0, 1.0);
                    if let Some(p) = &player {
                        p.set_volume(current_volume);
                    }
                }
                PlayerCmd::Stop => {
                    if let Some(p) = player.take() {
                        p.stop();
                    }
                    is_paused = false;
                    current_pos_secs = 0.0;
                    status.is_playing.store(false, Ordering::Relaxed);
                    status.pos_ms.store(0, Ordering::Relaxed);
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let Some(p) = &player {
            let now = Instant::now();
            if !is_paused {
                let dt = now.duration_since(last_tick).as_secs_f32() * current_speed;
                current_pos_secs = (current_pos_secs + dt).min(current_duration);
                status.pos_ms.store((current_pos_secs * 1000.0) as u32, Ordering::Relaxed);
                if p.empty() {
                    status.is_playing.store(false, Ordering::Relaxed);
                    status.finished.store(true, Ordering::Relaxed);
                    status.pos_ms.store(0, Ordering::Relaxed);
                    player = None;
                }
            }
            last_tick = now;
        }
        let _ = &mut sink;
    }
}

fn download_and_decode_audio(url: &str) -> Result<DecodedAudio, String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("FluxerRust/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Runtime error: {e}"))?;
    let bytes = rt.block_on(async {
        let resp = client.get(url).send().await.map_err(|e| format!("Download failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Download HTTP {}", resp.status()));
        }
        let data = resp.bytes().await.map_err(|e| format!("Read failed: {e}"))?;
        if data.len() > MAX_AUDIO_BYTES {
            return Err("Audio file is too large".to_owned());
        }
        Ok(data.to_vec())
    })?;

    // Write to a temporary file so rodio's Decoder can seek/sniff if needed.
    let mut temp = tempfile::NamedTempFile::new().map_err(|e| format!("Temp file error: {e}"))?;
    std::io::Write::write_all(&mut temp, &bytes).map_err(|e| format!("Temp write error: {e}"))?;

    if let Ok((channels, sample_rate, samples)) = parse_pcm_wav(&bytes) {
        let frames = samples.len() / channels.max(1) as usize;
        let duration_secs = frames as f32 / sample_rate.max(1) as f32;
        return Ok(DecodedAudio { channels, sample_rate, samples, duration_secs });
    }

    let file = std::fs::File::open(temp.path()).map_err(|e| format!("Temp open error: {e}"))?;
    let decoder = Decoder::new(BufReader::new(file))
        .map_err(|e| format!("Unsupported audio format: {e}"))?;
    let channels = decoder.channels().get();
    let sample_rate = decoder.sample_rate().get();
    let samples: Vec<f32> = decoder.collect();
    let frames = samples.len() / channels.max(1) as usize;
    let duration_secs = frames as f32 / sample_rate.max(1) as f32;
    Ok(DecodedAudio { channels, sample_rate, samples, duration_secs })
}

// ---------------------------------------------------------------------------
// ClientView integration (Recording Modal + Playback Actions)
// ---------------------------------------------------------------------------

impl ClientView {
    /// Opens the desktop Voice Message composer modal and starts recording immediately.
    pub(crate) fn open_voice_message_modal(&mut self, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected_channel else {
            return;
        };
        let can_attach = {
            let state = self.backend.state();
            state.current_user_id().is_some() && state.can_attach_files(channel_id)
        };
        if !can_attach {
            self.error = Some(l10n::tr("You do not have permission to attach files in this channel.").into());
            cx.notify();
            return;
        }
        // Close any open popover (e.g. composer `+` menu) before showing the modal.
        if self.overlay.is_open() {
            self.prepare_overlay_replace(cx);
            self.overlay = crate::ui::overlay::Overlay::None;
            self.overlay_parent = None;
        }
        self.voice_message_player.stop();
        let recorder = VoiceRecorder::start(self.prefs.data.voice_input_device.clone());
        self.voice_message_modal = Some(VoiceMessageModal {
            channel_id,
            phase: VoiceModalPhase::Recording { recorder, started_at: Instant::now() },
        });
        self._voice_record_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let keep_going = this
                    .update(cx, |v, cx| {
                        let recording = matches!(
                            v.voice_message_modal.as_ref().map(|m| &m.phase),
                            Some(VoiceModalPhase::Recording { .. })
                        );
                        if recording {
                            cx.notify();
                        }
                        recording
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Stops recording and transitions to the review phase (or discards if < 500ms).
    pub(crate) fn stop_voice_message_recording(&mut self, cx: &mut Context<Self>) {
        self._voice_record_timer = None;
        let Some(modal) = self.voice_message_modal.take() else { return };
        let VoiceModalPhase::Recording { recorder, started_at } = modal.phase else {
            self.voice_message_modal = Some(modal);
            return;
        };
        let elapsed_ms = started_at.elapsed().as_millis() as u64;
        match recorder.finish() {
            Err(err) => {
                self.voice_message_modal = Some(VoiceMessageModal {
                    channel_id: modal.channel_id,
                    phase: VoiceModalPhase::Error(err),
                });
            }
            Ok((samples, sample_rate)) => {
                let sample_ms = if sample_rate > 0 {
                    (samples.len() as u64 * 1000) / sample_rate as u64
                } else {
                    0
                };
                if elapsed_ms < MIN_DURATION_MS && sample_ms < MIN_DURATION_MS {
                    self.show_toast(l10n::tr("Voice message is too short"), cx);
                    cx.notify();
                    return;
                }
                // If the input device delivered 0 callbacks (e.g. muted/virtual device), synthesize
                // silent samples matching elapsed duration so the recording/send path still works.
                let (final_samples, final_sr) = if samples.is_empty() {
                    let sr = sample_rate.max(16_000);
                    let len = ((elapsed_ms.max(MIN_DURATION_MS) as usize) * sr as usize) / 1000;
                    (vec![0.0f32; len], sr)
                } else {
                    (samples, sample_rate)
                };
                let exact_duration = final_samples.len() as f32 / final_sr.max(1) as f32;
                let (_, waveform_b64, _) = compute_waveform(&final_samples, final_sr);
                let bars = decode_waveform_bars(&waveform_b64, PLAYER_BAR_COUNT);
                self.voice_message_modal = Some(VoiceMessageModal {
                    channel_id: modal.channel_id,
                    phase: VoiceModalPhase::Review {
                        samples: final_samples,
                        sample_rate: final_sr,
                        exact_duration,
                        bars,
                        trim_start: 0.0,
                        trim_end: exact_duration,
                        dragging: None,
                    },
                });
            }
        }
        cx.notify();
    }

    /// Sets the review-phase trim window `[start_secs, end_secs]`, clamping to `[0, exact_duration]`
    /// and enforcing `MIN_SELECTION_SECS`.
    pub(crate) fn set_voice_message_trim(&mut self, start_secs: f32, end_secs: f32, cx: &mut Context<Self>) -> bool {
        let Some(modal) = self.voice_message_modal.as_mut() else { return false };
        let VoiceModalPhase::Review { exact_duration, trim_start, trim_end, .. } = &mut modal.phase else {
            return false;
        };
        let total = *exact_duration;
        let min_len = MIN_SELECTION_SECS.min(total);
        let s = start_secs.clamp(0.0, (total - min_len).max(0.0));
        let e = end_secs.clamp(s + min_len, total);
        *trim_start = s;
        *trim_end = e;
        cx.notify();
        true
    }

    /// Uploads the trimmed WAV with `VOICE_MESSAGE` flag, `waveform`, and `duration`.
    pub(crate) fn send_voice_message_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.voice_message_modal.take() else { return };
        let VoiceModalPhase::Review { samples, sample_rate, trim_start, trim_end, .. } = modal.phase else {
            self.voice_message_modal = Some(modal);
            return;
        };
        let trimmed = slice_pcm_samples(&samples, sample_rate, trim_start, trim_end);
        let wav_bytes = encode_mono_pcm16_wav(trimmed, sample_rate);
        let (duration_secs, waveform_b64, _) = compute_waveform(trimmed, sample_rate);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let file = UploadFile {
            source: UploadSource::Bytes(Bytes::from(wav_bytes)),
            filename: format!("voice-message-{ts}.wav"),
            content_type: Some("audio/wav".to_owned()),
            description: None,
            flags: 0,
            duration: Some(duration_secs.max(1)),
            waveform: Some(waveform_b64),
        };
        let max_size = self.attachments.max_file_size;
        let flags = message_flags::VOICE_MESSAGE as u32;
        if self
            .backend
            .send_with_files_flagged(modal.channel_id, String::new(), vec![file], None, max_size, flags)
            .is_some()
        {
            self.after_send(window, cx);
        } else {
            self.not_ready(cx);
        }
        cx.notify();
    }

    /// Closes the voice message modal and stops any active recording.
    pub(crate) fn close_voice_message_modal(&mut self, cx: &mut Context<Self>) {
        self._voice_record_timer = None;
        if self.voice_message_modal.take().is_some() {
            cx.notify();
        }
    }

    /// Renders the official-style `Voice message` composer modal when open.
    pub(crate) fn render_voice_message_modal(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.voice_message_modal.as_ref()?;
        let on_dismiss = cx.listener(|v, _, _, cx| v.close_voice_message_modal(cx));
        let (subtitle, body, footer): (SharedString, AnyElement, AnyElement) = match &modal.phase {
            VoiceModalPhase::Recording { recorder, started_at } => {
                let elapsed = started_at.elapsed().as_secs_f32();
                let bars = recorder.live_bars();
                let err = recorder.error();
                let body = div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .py_3()
                            .rounded(px(8.))
                            .bg(theme.background_tertiary)
                            .border_1()
                            .border_color(theme.border)
                            .flx("voice.voice-message-composer-modal.waveform")
                            .child(div().size(px(10.)).rounded(px(5.)).bg(theme.danger))
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(36.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(2.))
                                    .children(bars.into_iter().map(|amp| {
                                        let h = (amp * 30.0).clamp(4.0, 30.0);
                                        div()
                                            .flex_1()
                                            .h(px(h))
                                            .rounded(px(2.))
                                            .bg(theme.brand)
                                    })),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(format_duration(elapsed)),
                            ),
                    )
                    .when_some(err, |d, msg| {
                        d.child(div().text_xs().text_color(theme.danger).child(msg))
                    })
                    .into_any_element();
                let footer = div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("voice-msg-cancel")
                            .ghost()
                            .label(l10n::tr("Cancel"))
                            .on_click(cx.listener(|v, _, _, cx| v.close_voice_message_modal(cx))),
                    )
                    .child(
                        div()
                            .flx("voice.voice-message-composer-modal.stop-button")
                            .child(
                                Button::new("voice-msg-stop")
                                    .danger()
                                    .icon(AppIcon::StopCircleFill)
                                    .label(l10n::tr("Stop"))
                                    .on_click(cx.listener(|v, _, _, cx| v.stop_voice_message_recording(cx))),
                            ),
                    )
                    .into_any_element();
                (
                    l10n::tr("Speak now. Press Stop when you are done, and you can trim the recording afterwards.").into(),
                    body,
                    footer,
                )
            }
            VoiceModalPhase::Review { exact_duration, bars, trim_start, trim_end, .. } => {
                let total = exact_duration.max(0.01);
                let start_frac = (*trim_start / total).clamp(0.0, 1.0);
                let end_frac = (*trim_end / total).clamp(start_frac, 1.0);
                let selected_dur = (*trim_end - *trim_start).max(0.0);
                let bar_count = bars.len().max(1);
                let start_px = start_frac * TRIM_TRACK_WIDTH;
                let end_px = end_frac * TRIM_TRACK_WIDTH;
                let start_val = *trim_start;
                let end_val = *trim_end;

                let waveform_track = div()
                    .id("voice-msg-trim-track")
                    .relative()
                    .w(px(TRIM_TRACK_WIDTH))
                    .h(px(40.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .on_mouse_move(cx.listener(move |v, ev: &MouseMoveEvent, _, cx| {
                        let Some(modal) = v.voice_message_modal.as_mut() else { return };
                        let VoiceModalPhase::Review {
                            exact_duration,
                            trim_start,
                            trim_end,
                            dragging,
                            ..
                        } = &mut modal.phase
                        else {
                            return;
                        };
                        let Some((handle, start_x, init_sec)) = *dragging else { return };
                        let x: f32 = ev.position.x.into();
                        let delta_secs = ((x - start_x) / TRIM_TRACK_WIDTH) * exact_duration.max(0.01);
                        let min_len = MIN_SELECTION_SECS.min(*exact_duration);
                        match handle {
                            TrimHandle::Start => {
                                *trim_start = (init_sec + delta_secs).clamp(0.0, (*trim_end - min_len).max(0.0));
                            }
                            TrimHandle::End => {
                                *trim_end = (init_sec + delta_secs).clamp(*trim_start + min_len, *exact_duration);
                            }
                        }
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|v, _: &MouseUpEvent, _, _| {
                            if let Some(modal) = v.voice_message_modal.as_mut()
                                && let VoiceModalPhase::Review { dragging, .. } = &mut modal.phase
                            {
                                *dragging = None;
                            }
                        }),
                    )
                    .children(bars.iter().enumerate().map(|(bi, &amp)| {
                        let h = (amp * 30.0).clamp(4.0, 30.0);
                        let frac = (bi as f32 + 0.5) / bar_count as f32;
                        let in_range = frac >= start_frac && frac <= end_frac;
                        div()
                            .flex_1()
                            .h(px(h))
                            .rounded(px(2.))
                            .bg(if in_range { theme.brand } else { theme.text_tertiary })
                            .when(!in_range, |d| d.opacity(0.35))
                    }))
                    .child(
                        div()
                            .id("voice-msg-trim-start")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px((start_px - 4.0).max(0.0)))
                            .w(px(8.))
                            .rounded(px(3.))
                            .bg(theme.foreground)
                            .border_1()
                            .border_color(theme.brand)
                            .cursor_ew_resize()
                            .flx("voice.voice-message-composer-modal.trim-handle-start")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, ev: &MouseDownEvent, _, cx| {
                                    if let Some(modal) = v.voice_message_modal.as_mut()
                                        && let VoiceModalPhase::Review { dragging, .. } = &mut modal.phase
                                    {
                                        let x: f32 = ev.position.x.into();
                                        *dragging = Some((TrimHandle::Start, x, start_val));
                                        cx.stop_propagation();
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("voice-msg-trim-end")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px((end_px - 4.0).clamp(0.0, TRIM_TRACK_WIDTH - 8.0)))
                            .w(px(8.))
                            .rounded(px(3.))
                            .bg(theme.foreground)
                            .border_1()
                            .border_color(theme.brand)
                            .cursor_ew_resize()
                            .flx("voice.voice-message-composer-modal.trim-handle-end")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, ev: &MouseDownEvent, _, cx| {
                                    if let Some(modal) = v.voice_message_modal.as_mut()
                                        && let VoiceModalPhase::Review { dragging, .. } = &mut modal.phase
                                    {
                                        let x: f32 = ev.position.x.into();
                                        *dragging = Some((TrimHandle::End, x, end_val));
                                        cx.stop_propagation();
                                    }
                                }),
                            ),
                    );

                let body = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .py_3()
                            .rounded(px(8.))
                            .bg(theme.background_tertiary)
                            .border_1()
                            .border_color(theme.border)
                            .flx("voice.voice-message-composer-modal.waveform")
                            .child(
                                Icon::new(AppIcon::MicrophoneBold)
                                    .with_size(px(16.))
                                    .text_color(theme.brand),
                            )
                            .child(waveform_track)
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(format!("{selected_dur:.2}s")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{:.2}s – {:.2}s", *trim_start, *trim_end))
                            .child(format_duration(total)),
                    )
                    .into_any_element();
                let footer = div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("voice-msg-discard")
                            .ghost()
                            .icon(AppIcon::Trash)
                            .label(l10n::tr("Discard"))
                            .on_click(cx.listener(|v, _, _, cx| v.close_voice_message_modal(cx))),
                    )
                    .child(
                        div()
                            .flx("voice.voice-message-composer-modal.send-button")
                            .child(
                                Button::new("voice-msg-send")
                                    .primary()
                                    .icon(AppIcon::PaperPlaneRight)
                                    .label(l10n::tr("Send"))
                                    .on_click(cx.listener(|v, _, window, cx| {
                                        v.send_voice_message_recording(window, cx);
                                    })),
                            ),
                    )
                    .into_any_element();
                (
                    l10n::tr("Drag the handles to trim, then press Send.").into(),
                    body,
                    footer,
                )
            }
            VoiceModalPhase::Error(msg) => {
                let body = div()
                    .px_3()
                    .py_3()
                    .rounded(px(8.))
                    .bg(theme.background_tertiary)
                    .text_sm()
                    .text_color(theme.danger)
                    .child(msg.clone())
                    .into_any_element();
                let footer = div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .child(
                        Button::new("voice-msg-error-close")
                            .primary()
                            .label(l10n::tr("Close"))
                            .on_click(cx.listener(|v, _, _, cx| v.close_voice_message_modal(cx))),
                    )
                    .into_any_element();
                (l10n::tr("Could not record voice message.").into(), body, footer)
            }
        };

        let content = div()
            .flex()
            .flex_col()
            .gap_4()
            .p_5()
            .flx("voice.voice-message-composer-modal.root")
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(l10n::tr("Voice message")),
                    )
                    .child(
                        Button::new("voice-msg-close")
                            .ghost()
                            .small()
                            .icon(AppIcon::X)
                            .on_click(cx.listener(|v, _, _, cx| v.close_voice_message_modal(cx))),
                    ),
            )
            .child(div().text_sm().text_color(theme.muted_foreground).child(subtitle))
            .child(body)
            .child(footer);

        Some(overlay::modal(content, theme, move |window, cx| {
            on_dismiss(&gpui_kit::ClickEvent::default(), window, cx);
        }))
    }

    /// Toggles play/pause for a voice message attachment.
    pub(crate) fn toggle_voice_message_play(
        &mut self,
        id: String,
        url: String,
        duration_secs: f32,
        cx: &mut Context<Self>,
    ) {
        if self.voice_message_player.active_id.as_deref() == Some(&id) {
            if self.voice_message_player.status.finished.load(Ordering::Relaxed) {
                if let Some(audio) = self.voice_message_player.cache.get(&id).cloned() {
                    self.voice_message_player.play_decoded(id, audio, 0.0);
                    self.arm_voice_play_timer(cx);
                    cx.notify();
                    return;
                }
            } else if self.voice_message_player.status.is_playing.load(Ordering::Relaxed) {
                if let Some(tx) = &self.voice_message_player.cmd_tx {
                    let _ = tx.send(PlayerCmd::Pause);
                }
                self.voice_message_player.status.is_playing.store(false, Ordering::Relaxed);
                self.voice_message_player._tick_task = None;
                cx.notify();
                return;
            } else if self.voice_message_player.loading_id.is_none() && self.voice_message_player.error.is_none() {
                if let Some(tx) = &self.voice_message_player.cmd_tx {
                    let _ = tx.send(PlayerCmd::Resume);
                }
                self.voice_message_player.status.is_playing.store(true, Ordering::Relaxed);
                self.arm_voice_play_timer(cx);
                cx.notify();
                return;
            }
        }
        self.start_voice_message_at(id, url, duration_secs, 0.0, cx);
    }

    /// Seeks to `fraction` (`0.0..=1.0`) of a voice message and starts playing from there.
    pub(crate) fn seek_voice_message(
        &mut self,
        id: String,
        url: String,
        duration_secs: f32,
        fraction: f32,
        cx: &mut Context<Self>,
    ) {
        let start = fraction.clamp(0.0, 1.0) * duration_secs.max(0.1);
        self.start_voice_message_at(id, url, duration_secs, start, cx);
    }

    /// Cycles playback speed through `[0.75, 1.0, 1.5, 2.0]`.
    pub(crate) fn cycle_voice_message_speed(&mut self, cx: &mut Context<Self>) {
        self.voice_message_player.rate_index = (self.voice_message_player.rate_index + 1) % PLAYBACK_RATES.len();
        let rate = self.voice_message_player.rate();
        if let Some(tx) = &self.voice_message_player.cmd_tx {
            let _ = tx.send(PlayerCmd::SetSpeed(rate));
        }
        cx.notify();
    }

    /// Sets voice message player volume (`0.0..=1.0`) and unmutes when `volume > 0`.
    pub(crate) fn set_voice_message_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        let clamped = volume.clamp(0.0, 1.0);
        self.voice_message_player.volume = clamped;
        if clamped > 0.0 {
            self.voice_message_player.muted = false;
        }
        let eff = self.voice_message_player.effective_volume();
        if let Some(tx) = &self.voice_message_player.cmd_tx {
            let _ = tx.send(PlayerCmd::SetVolume(eff));
        }
        cx.notify();
    }

    /// Toggles voice message player mute state.
    pub(crate) fn toggle_voice_message_mute(&mut self, cx: &mut Context<Self>) {
        self.voice_message_player.muted = !self.voice_message_player.muted;
        let eff = self.voice_message_player.effective_volume();
        if let Some(tx) = &self.voice_message_player.cmd_tx {
            let _ = tx.send(PlayerCmd::SetVolume(eff));
        }
        cx.notify();
    }

    /// Stops any active voice message playback.
    #[allow(dead_code)]
    pub(crate) fn stop_voice_message_playback(&mut self, cx: &mut Context<Self>) {
        self.voice_message_player.stop();
        cx.notify();
    }

    pub(crate) fn voice_message_snapshot(&self, id: &str, fallback_duration: f32) -> PlaybackSnapshot {
        self.voice_message_player.snapshot(id, fallback_duration)
    }

    fn start_voice_message_at(
        &mut self,
        id: String,
        url: String,
        duration_secs: f32,
        start_secs: f32,
        cx: &mut Context<Self>,
    ) {
        if let Some(audio) = self.voice_message_player.cache.get(&id).cloned() {
            self.voice_message_player.play_decoded(id, audio, start_secs);
            self.arm_voice_play_timer(cx);
            cx.notify();
            return;
        }
        if url.is_empty() {
            return;
        }
        self.voice_message_player.stop();
        self.voice_message_player.active_id = Some(id.clone());
        self.voice_message_player.loading_id = Some(id.clone());
        self.voice_message_player.duration_secs = duration_secs;
        self.voice_message_player.error = None;
        let id_bg = id.clone();
        self.voice_message_player._download_task = Some(cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { download_and_decode_audio(&url) })
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.voice_message_player.loading_id.as_deref() != Some(&id_bg) {
                    return;
                }
                v.voice_message_player.loading_id = None;
                match decoded {
                    Ok(audio) => {
                        let audio = Arc::new(audio);
                        if v.voice_message_player.cache.len() >= MAX_CACHED_TRACKS {
                            v.voice_message_player.cache.clear();
                        }
                        v.voice_message_player.cache.insert(id_bg.clone(), audio.clone());
                        v.voice_message_player.play_decoded(id_bg, audio, start_secs);
                        v.arm_voice_play_timer(cx);
                    }
                    Err(err) => {
                        v.voice_message_player.error = Some(err.into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn arm_voice_play_timer(&mut self, cx: &mut Context<Self>) {
        self.voice_message_player._tick_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let keep_going = this
                    .update(cx, |v, cx| {
                        let playing = v.voice_message_player.status.is_playing.load(Ordering::Relaxed);
                        let finished = v.voice_message_player.status.finished.load(Ordering::Relaxed);
                        cx.notify();
                        playing && !finished
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_roundtrips_through_parse_pcm_wav() {
        let sr = 16_000u32;
        let samples: Vec<f32> = (0..1600)
            .map(|i| ((i as f32 * 440.0 * std::f32::consts::TAU) / sr as f32).sin() * 0.5)
            .collect();
        let wav = encode_mono_pcm16_wav(&samples, sr);
        let (ch, parsed_sr, parsed) = parse_pcm_wav(&wav).expect("valid pcm wav");
        assert_eq!(ch, 1);
        assert_eq!(parsed_sr, sr);
        assert_eq!(parsed.len(), samples.len());
        let max_err = samples
            .iter()
            .zip(parsed.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_err < 0.001, "max_err={max_err}");
    }

    #[test]
    fn waveform_computes_expected_points_and_decodes_to_32_bars() {
        let sr = 16_000u32;
        // 2.5 seconds of sine wave -> ceil(2.5) = 3s, 25 points (0.1s each)
        let samples: Vec<f32> = (0..(sr as usize * 5 / 2))
            .map(|i| ((i as f32 * 220.0 * std::f32::consts::TAU) / sr as f32).sin() * 0.8)
            .collect();
        let (dur, b64, raw) = compute_waveform(&samples, sr);
        assert_eq!(dur, 3);
        assert_eq!(raw.len(), 25);
        assert!(raw.iter().all(|&b| b > 100));
        let bars = decode_waveform_bars(&b64, PLAYER_BAR_COUNT);
        assert_eq!(bars.len(), PLAYER_BAR_COUNT);
        assert!(bars.iter().all(|&v| v > 0.4));
    }

    #[test]
    fn waveform_caps_at_256_points_for_long_recordings() {
        let sr = 8_000u32;
        let samples = vec![0.25f32; sr as usize * 60]; // 60 seconds
        let (dur, _, raw) = compute_waveform(&samples, sr);
        assert_eq!(dur, 60);
        assert_eq!(raw.len(), MAX_WAVEFORM_POINTS);
    }

    #[test]
    fn format_duration_formats_minutes_and_seconds() {
        assert_eq!(format_duration(0.0), "0:00");
        assert_eq!(format_duration(5.9), "0:05");
        assert_eq!(format_duration(65.0), "1:05");
    }

    #[test]
    fn trim_slice_reduces_duration_and_waveform_length() {
        let sr = 16_000u32;
        let samples = vec![0.4f32; sr as usize * 3]; // 3.0s
        let (full_dur, full_wf, _) = compute_waveform(&samples, sr);
        let trimmed = slice_pcm_samples(&samples, sr, 1.0, 2.0);
        assert_eq!(trimmed.len(), sr as usize);
        let (trim_dur, trim_wf, _) = compute_waveform(trimmed, sr);
        assert_eq!(full_dur, 3);
        assert_eq!(trim_dur, 1);
        assert!(trim_wf.len() < full_wf.len());
    }
}
