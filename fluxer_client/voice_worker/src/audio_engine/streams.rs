//! cpal stream lifecycle, independent retry backoff, and DeviceChanged recovery.

use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    Device, FromSample, InputCallbackInfo, OutputCallbackInfo, Sample, SampleFormat, SizedSample,
    Stream, StreamConfig,
};

use super::Msg;
use super::dsp::{self, FRAME, Mixer, RATE, Resampler};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamSide {
    Input,
    Output,
}

/// Independent exponential-backoff retry scheduler (1s -> 2s -> 4s -> ... -> 30s).
#[derive(Debug, Clone)]
pub(super) struct RetryState {
    backoff_secs: u64,
    next_at: Option<Instant>,
}

impl Default for RetryState {
    fn default() -> Self {
        Self { backoff_secs: 1, next_at: Some(Instant::now()) }
    }
}

impl RetryState {
    const MAX_BACKOFF_SECS: u64 = 30;

    pub(super) fn schedule_now(&mut self) {
        self.backoff_secs = 1;
        self.next_at = Some(Instant::now());
    }

    pub(super) fn schedule_backoff(&mut self, now: Instant) {
        let wait = self.backoff_secs.clamp(1, Self::MAX_BACKOFF_SECS);
        self.next_at = Some(now + Duration::from_secs(wait));
        self.backoff_secs = (wait.saturating_mul(2)).min(Self::MAX_BACKOFF_SECS);
    }

    pub(super) fn on_success(&mut self) {
        self.backoff_secs = 1;
        self.next_at = None;
    }

    pub(super) fn is_due(&self, now: Instant) -> bool {
        self.next_at.is_some_and(|at| at <= now)
    }

    pub(super) fn clear_due(&mut self) {
        self.next_at = None;
    }
}

/// Follows the Windows default endpoint while the user selection is "System default".
///
/// The name recorded at open time is compared with the current default once per tick; a
/// reopen is requested only after two consecutive mismatches because Windows can briefly
/// report an empty or stale name while the endpoint switches.
#[derive(Debug, Default)]
pub(super) struct DefaultTracker {
    opened: Option<String>,
    mismatches: u8,
}

impl DefaultTracker {
    pub(super) fn on_opened(&mut self, default_name: Option<String>) {
        self.opened = default_name.map(|name| name.trim().to_owned()).filter(|name| !name.is_empty());
        self.mismatches = 0;
    }

    pub(super) fn clear(&mut self) {
        self.on_opened(None);
    }

    /// Returns true when the stream should be reopened on the new default device.
    pub(super) fn observe(&mut self, current: Option<&str>) -> bool {
        let Some(opened) = self.opened.as_deref() else {
            return false;
        };
        let current = current.map(str::trim).filter(|name| !name.is_empty());
        match current {
            Some(name) if name != opened => {
                self.mismatches += 1;
                if self.mismatches >= 2 {
                    self.mismatches = 0;
                    return true;
                }
                false
            }
            _ => {
                self.mismatches = 0;
                false
            }
        }
    }
}

fn device_name(device: &Device) -> Option<String> {
    device.description().ok().map(|desc| desc.name().to_owned())
}

pub(super) fn default_input_name() -> Option<String> {
    cpal::default_host().default_input_device().as_ref().and_then(device_name)
}

pub(super) fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device().as_ref().and_then(device_name)
}

pub(super) fn find_device(
    devices: impl Iterator<Item = Device>,
    requested: Option<&str>,
) -> Option<Device> {
    let devices: Vec<Device> = devices.collect();
    let names: Vec<String> = devices
        .iter()
        .map(|d| d.description().map(|desc| desc.name().to_owned()).unwrap_or_default())
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let idx = crate::match_device_index(requested, &refs)?;
    devices.into_iter().nth(idx)
}

pub(super) fn open_input(
    requested: Option<&str>,
    tx: &SyncSender<Msg>,
) -> Result<(Stream, Option<&'static str>), &'static str> {
    let host = cpal::default_host();
    let mut fallback_note = None;
    let matched = requested.and_then(|_| {
        host.input_devices()
            .ok()
            .and_then(|devices| find_device(devices, requested))
    });
    let device = match matched {
        Some(d) => Some(d),
        None => {
            if requested.is_some() {
                fallback_note = Some("Requested capture device unavailable; using default");
            }
            host.default_input_device()
        }
    };
    let device = device.ok_or("No Windows capture device")?;
    let stream = build_input(&device, tx)?;
    Ok((stream, fallback_note))
}

pub(super) fn open_output(
    requested: Option<&str>,
    tx: &SyncSender<Msg>,
    mixer: &Arc<Mutex<Mixer>>,
    drift_ppm: &Arc<AtomicI32>,
    out_pending: &Arc<AtomicUsize>,
) -> Result<(Stream, Option<&'static str>), &'static str> {
    let host = cpal::default_host();
    let mut fallback_note = None;
    let matched = requested.and_then(|_| {
        host.output_devices()
            .ok()
            .and_then(|devices| find_device(devices, requested))
    });
    let device = match matched {
        Some(d) => Some(d),
        None => {
            if requested.is_some() {
                fallback_note = Some("Requested playback device unavailable; using default");
            }
            host.default_output_device()
        }
    };
    let device = device.ok_or("No Windows playback device")?;
    let stream = build_output(&device, tx, mixer, drift_ppm, out_pending)?;
    Ok((stream, fallback_note))
}

fn error_sink(
    tx: &SyncSender<Msg>,
    side: StreamSide,
    what: &'static str,
) -> impl FnMut(cpal::Error) + Send + 'static {
    let tx = tx.clone();
    move |err: cpal::Error| {
        use cpal::ErrorKind;
        match err.kind() {
            ErrorKind::Xrun | ErrorKind::RealtimeDenied => {}
            ErrorKind::DeviceChanged => {
                let _ = tx.try_send(Msg::DeviceChanged(side));
            }
            _ => {
                let _ = tx.try_send(Msg::StreamError(side, what));
            }
        }
    }
}

fn build_input(device: &Device, tx: &SyncSender<Msg>) -> Result<Stream, &'static str> {
    let format = device.default_input_config().map_err(|_| "Could not read the capture format")?;
    let config = format.config();
    let stream = match format.sample_format() {
        SampleFormat::I16 => input_stream::<i16>(device, config, tx),
        SampleFormat::I32 => input_stream::<i32>(device, config, tx),
        SampleFormat::F32 => input_stream::<f32>(device, config, tx),
        _ => return Err("Unsupported capture sample format"),
    }
    .map_err(|_| "Could not open the capture device")?;
    stream.play().map_err(|_| "Could not start the capture device")?;
    Ok(stream)
}

fn input_delay_ms(info: &InputCallbackInfo, frames: usize, rate: u32) -> u32 {
    let ts = info.timestamp();
    if ts.callback >= ts.capture {
        let ms = ts.callback.duration_since(ts.capture).as_millis() as u32;
        if (1..=200).contains(&ms) {
            return ms;
        }
    }
    ((frames as u64 * 1000) / u64::from(rate.max(1))).clamp(10, 40) as u32
}

fn input_stream<T>(
    device: &Device,
    config: StreamConfig,
    tx: &SyncSender<Msg>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let rate = config.sample_rate;
    let data_tx = tx.clone();
    let mut scratch: Vec<f32> = Vec::new();
    device.build_input_stream(
        config,
        move |data: &[T], info: &InputCallbackInfo| {
            scratch.clear();
            scratch.extend(data.iter().map(|s| (*s).to_sample::<f32>()));
            let frames = scratch.len() / channels;
            let mut mono = Vec::with_capacity(frames);
            dsp::downmix_to_mono(&scratch, channels, &mut mono);
            let delay_ms = input_delay_ms(info, frames, rate);
            let _ = data_tx.try_send(Msg::Capture { samples: mono, rate, delay_ms });
        },
        error_sink(tx, StreamSide::Input, "Windows capture device stopped"),
        None,
    )
}

fn build_output(
    device: &Device,
    tx: &SyncSender<Msg>,
    mixer: &Arc<Mutex<Mixer>>,
    drift_ppm: &Arc<AtomicI32>,
    out_pending: &Arc<AtomicUsize>,
) -> Result<Stream, &'static str> {
    let format = device.default_output_config().map_err(|_| "Could not read the playback format")?;
    let config = format.config();
    let stream = match format.sample_format() {
        SampleFormat::I16 => output_stream::<i16>(device, config, tx, mixer, drift_ppm, out_pending),
        SampleFormat::I32 => output_stream::<i32>(device, config, tx, mixer, drift_ppm, out_pending),
        SampleFormat::F32 => output_stream::<f32>(device, config, tx, mixer, drift_ppm, out_pending),
        _ => return Err("Unsupported playback sample format"),
    }
    .map_err(|_| "Could not open the playback device")?;
    stream.play().map_err(|_| "Could not start the playback device")?;
    Ok(stream)
}

fn output_delay_ms(info: &OutputCallbackInfo, frames: usize, rate: u32) -> u32 {
    let ts = info.timestamp();
    if ts.playback >= ts.callback {
        let ms = ts.playback.duration_since(ts.callback).as_millis() as u32;
        if (1..=200).contains(&ms) {
            return ms;
        }
    }
    ((frames as u64 * 1000) / u64::from(rate.max(1))).clamp(10, 40) as u32
}

fn output_stream<T>(
    device: &Device,
    config: StreamConfig,
    tx: &SyncSender<Msg>,
    mixer: &Arc<Mutex<Mixer>>,
    drift_ppm: &Arc<AtomicI32>,
    out_pending: &Arc<AtomicUsize>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let out_rate = config.sample_rate;
    let mut resampler = Resampler::new(RATE, out_rate);
    let mut pending: Vec<f32> = Vec::new();
    let render_tx = tx.clone();
    let mixer = Arc::clone(mixer);
    let drift_ppm = Arc::clone(drift_ppm);
    let out_pending = Arc::clone(out_pending);
    device.build_output_stream(
        config,
        move |data: &mut [T], info: &OutputCallbackInfo| {
            let frames = data.len() / channels;
            let ppm = f64::from(drift_ppm.load(Ordering::Relaxed));
            if (resampler.ppm() - ppm).abs() >= 1.0 {
                resampler.set_ppm(ppm);
            }
            let out_delay_ms = output_delay_ms(info, frames, out_rate);
            let mut reverse_frames: Vec<Vec<i16>> = Vec::new();
            while pending.len() < frames {
                let frame = match mixer.lock() {
                    Ok(mut mixer) => mixer.pull_frame(),
                    Err(_) => [0.0; FRAME],
                };
                let reverse: Vec<i16> = frame.iter().map(|s| dsp::f32_to_i16(*s)).collect();
                reverse_frames.push(reverse);
                resampler.process(&frame, &mut pending);
            }
            for (i, chunk) in data.chunks_exact_mut(channels).enumerate() {
                let v: T = pending[i].to_sample();
                chunk.fill(v);
            }
            pending.drain(..frames);
            let rem = pending.len();
            out_pending.store(rem, Ordering::Relaxed);
            let total = reverse_frames.len();
            for (idx, reverse) in reverse_frames.into_iter().enumerate() {
                let played = if idx + 1 == total { frames } else { 0 };
                let _ = render_tx.try_send(Msg::Render {
                    frame: reverse,
                    out_pending: rem,
                    out_rate,
                    out_delay_ms,
                    played_frames: played,
                });
            }
            if total == 0 {
                let _ = render_tx.try_send(Msg::RenderTick {
                    out_pending: rem,
                    out_rate,
                    out_delay_ms,
                    played_frames: frames,
                });
            }
        },
        error_sink(tx, StreamSide::Output, "Windows playback device stopped"),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tracker_reopens_only_after_two_consecutive_changes() {
        let mut t = DefaultTracker::default();
        assert!(!t.observe(Some("A")), "untracked");
        t.on_opened(Some(" A ".to_owned()));
        assert!(!t.observe(Some("A")));
        assert!(!t.observe(Some("B")));
        assert!(!t.observe(Some("A")), "flapping resets");
        assert!(!t.observe(Some("")), "empty name ignored");
        assert!(!t.observe(Some("B")));
        assert!(t.observe(Some("B")));
        assert!(!t.observe(Some("B")), "counter restarts after trigger");
        t.on_opened(Some("B".to_owned()));
        assert!(!t.observe(Some("B")));
        t.clear();
        assert!(!t.observe(Some("C")) && !t.observe(Some("C")));
    }

    #[test]
    fn retry_backoff_doubles_and_caps_at_30s_and_resets() {
        let mut r = RetryState::default();
        let t0 = Instant::now();
        assert!(r.is_due(t0));
        r.on_success();
        assert!(!r.is_due(t0));
        let mut expected = [1_u64, 2, 4, 8, 16, 30, 30].into_iter();
        for _ in 0..7 {
            let exp = expected.next().unwrap();
            r.schedule_backoff(t0);
            let due = r.next_at.unwrap().duration_since(t0);
            assert_eq!(due, Duration::from_secs(exp));
        }
        r.on_success();
        r.schedule_backoff(t0);
        assert_eq!(r.next_at.unwrap().duration_since(t0), Duration::from_secs(1));
    }
}
