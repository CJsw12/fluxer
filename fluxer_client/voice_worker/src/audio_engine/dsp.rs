//! Pure PCM helpers for the native audio engine (no cpal, no LiveKit): gain, VAD gate, limiter,
//! 10 ms framing, resampling and the per-participant playout mixer.

use std::collections::{HashMap, VecDeque};

/// Engine-internal sample rate (mono). APM and LiveKit both take 10 ms frames of this size.
pub const RATE: u32 = 48_000;
/// Samples per 10 ms mono frame at [`RATE`].
pub const FRAME: usize = 480;

/// Converts a 0..=200 percent setting into a linear multiplier.
pub fn gain_from_percent(percent: u16) -> f32 {
    f32::from(percent.min(200)) / 100.0
}

/// Soft knee above 0.8 full scale so 200% input gain saturates smoothly instead of hard-clipping.
pub fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let a = x.abs();
    if a <= KNEE {
        return x;
    }
    let y = KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh();
    y.copysign(x)
}

/// Multiplies PCM by `gain`; gains above 1.0 go through the soft clip, the result always fits i16.
pub fn apply_gain_i16(samples: &mut [i16], gain: f32) {
    if (gain - 1.0).abs() < f32::EPSILON {
        return;
    }
    for s in samples {
        let x = f32::from(*s) / 32768.0 * gain;
        let y = if gain > 1.0 { soft_clip(x) } else { x };
        *s = (y * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
    }
}

/// RMS of an i16 buffer, normalized to 0..=1.
pub fn rms_i16(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| (f64::from(*s) / 32768.0).powi(2)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

#[cfg(test)]
pub fn rms_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

const LOCAL_MIN_RMS: f32 = 0.0003;
const LOCAL_DEFAULT_RMS: f32 = 0.008;
const LOCAL_MAX_RMS: f32 = 0.04;
/// Lowest threshold the auto mode may pick (official `LOCAL_AUTO_MIN_RMS`).
const AUTO_MIN_RMS: f32 = 0.000_003;

/// Official `getLocalSpeakingThresholdRms`: slider 0..=100 to a linear RMS threshold.
pub fn slider_to_rms(slider: u8) -> f32 {
    let v = f32::from(slider.min(100));
    if v <= 50.0 {
        LOCAL_MIN_RMS * (LOCAL_DEFAULT_RMS / LOCAL_MIN_RMS).powf(v / 50.0)
    } else {
        LOCAL_DEFAULT_RMS + (LOCAL_MAX_RMS - LOCAL_DEFAULT_RMS) * ((v - 50.0) / 50.0)
    }
}

/// Frames the gate stays open after the signal drops below the threshold (180 ms, official hold).
const GATE_HOLD_FRAMES: u32 = 18;

/// Voice-activity gate with hold time and an optional noise-floor tracking auto threshold.
#[derive(Debug, Clone)]
pub struct Gate {
    pub enabled: bool,
    pub auto: bool,
    manual_rms: f32,
    floor: f32,
    /// Minimum RMS inside the current window and the minima of the last completed windows.
    window_min: f32,
    window_frames: u32,
    window_mins: [f32; FLOOR_WINDOWS],
    completed_windows: usize,
    open: bool,
    below_frames: u32,
}

/// Noise-floor tracker: the floor is the quietest 10 ms frame of the last few 2 s windows, so
/// sustained speech (which still dips between words) or a steady tone cannot drag it upward fast.
const FLOOR_WINDOWS: usize = 4;
const FLOOR_WINDOW_FRAMES: u32 = 200;
const FLOOR_INITIAL: f32 = 0.002;

impl Default for Gate {
    fn default() -> Self {
        Self {
            enabled: false,
            auto: true,
            manual_rms: slider_to_rms(50),
            floor: FLOOR_INITIAL,
            window_min: f32::MAX,
            window_frames: 0,
            window_mins: [f32::MAX; FLOOR_WINDOWS],
            completed_windows: 0,
            open: true,
            below_frames: 0,
        }
    }
}

impl Gate {
    pub fn set_slider(&mut self, slider: u8) {
        self.manual_rms = slider_to_rms(slider);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Threshold currently in force (manual slider value, or tracked floor + about 12 dB in auto mode).
    pub fn threshold(&self) -> f32 {
        if self.auto { (self.floor * 4.0).clamp(AUTO_MIN_RMS, LOCAL_MAX_RMS) } else { self.manual_rms }
    }

    fn track_floor(&mut self, rms: f32) {
        self.window_min = self.window_min.min(rms);
        self.window_frames += 1;
        if self.window_frames >= FLOOR_WINDOW_FRAMES {
            self.window_mins.rotate_left(1);
            self.window_mins[FLOOR_WINDOWS - 1] = self.window_min;
            self.completed_windows = (self.completed_windows + 1).min(FLOOR_WINDOWS);
            self.window_min = f32::MAX;
            self.window_frames = 0;
        }
        let quietest = self.window_mins.iter().copied().fold(self.window_min, f32::min);
        self.floor = if self.completed_windows == 0 { quietest.min(FLOOR_INITIAL) } else { quietest };
    }

    /// Feeds one 10 ms frame RMS and returns whether the frame should be transmitted.
    pub fn process(&mut self, rms: f32) -> bool {
        if !self.enabled {
            self.open = true;
            self.below_frames = 0;
            return true;
        }
        if self.auto {
            self.track_floor(rms);
        }
        if rms >= self.threshold() {
            self.open = true;
            self.below_frames = 0;
        } else if self.open {
            self.below_frames += 1;
            if self.below_frames >= GATE_HOLD_FRAMES {
                self.open = false;
            }
        }
        self.open
    }
}

/// Peak limiter: gain drops immediately to keep the sample under the ceiling and recovers slowly.
#[derive(Debug, Clone)]
pub struct Limiter {
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { gain: 1.0 }
    }
}

impl Limiter {
    const CEILING: f32 = 0.98;
    const RELEASE: f32 = 0.0005;

    pub fn process(&mut self, samples: &mut [f32]) {
        for s in samples {
            let peak = s.abs();
            let recovered = (self.gain + Self::RELEASE).min(1.0);
            self.gain = if peak * recovered > Self::CEILING { Self::CEILING / peak } else { recovered };
            *s = (*s * self.gain).clamp(-1.0, 1.0);
        }
    }
}

/// Collects arbitrary-size chunks into fixed-size frames.
#[derive(Debug, Clone)]
pub struct Framer<T: Copy> {
    size: usize,
    pending: Vec<T>,
}

impl<T: Copy> Framer<T> {
    pub fn new(size: usize) -> Self {
        Self { size, pending: Vec::with_capacity(size * 2) }
    }

    /// Appends `data` and calls `emit` for every completed frame.
    pub fn push(&mut self, data: &[T], mut emit: impl FnMut(&[T])) {
        self.pending.extend_from_slice(data);
        let mut start = 0;
        while self.pending.len() - start >= self.size {
            emit(&self.pending[start..start + self.size]);
            start += self.size;
        }
        self.pending.drain(..start);
    }
}

/// Maximum clock drift compensation (±0.5% = ±5000 ppm).
pub const MAX_DRIFT_PPM: f64 = 5000.0;

/// Streaming linear-interpolation resampler for mono f32 audio with optional clock-drift ppm nudge.
#[derive(Debug, Clone)]
pub struct Resampler {
    base_step: f64,
    step: f64,
    ppm: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        let base_step = f64::from(from_rate) / f64::from(to_rate);
        Self { base_step, step: base_step, ppm: 0.0, pos: 0.0, last: 0.0 }
    }

    /// Adjusts the resampling ratio by `ppm` parts per million (clamped to ±[`MAX_DRIFT_PPM`]).
    pub fn set_ppm(&mut self, ppm: f64) {
        let clamped = if ppm.is_finite() { ppm.clamp(-MAX_DRIFT_PPM, MAX_DRIFT_PPM) } else { 0.0 };
        self.ppm = clamped;
        self.step = self.base_step * (1.0 + clamped * 1e-6);
    }

    pub fn ppm(&self) -> f64 {
        self.ppm
    }

    /// Resamples `input`, appending to `out`. State carries across calls so chunk borders are seamless.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        // Fast path: 1:1 bypass (e.g. 48 kHz device with 0 ppm drift).
        if (self.step - 1.0).abs() < 1e-9 && self.pos.abs() < 1e-9 {
            out.extend_from_slice(input);
            self.last = *input.last().unwrap_or(&self.last);
            return;
        }
        // `pos` is the fractional read position relative to the sample before `input[0]` (`last`).
        for &cur in input {
            while self.pos < 1.0 {
                out.push(self.last + (cur - self.last) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.last = cur;
        }
    }
}

/// Dynamic AEC stream-delay estimator (always quantized to a 10 ms multiple for WebRTC APM).
#[derive(Debug, Clone)]
pub struct DelayEstimator {
    smoothed_ms: f64,
    out_pending_ms: f64,
    out_device_ms: f64,
    in_device_ms: f64,
    mixer_ms: f64,
}

impl Default for DelayEstimator {
    fn default() -> Self {
        Self {
            smoothed_ms: 40.0,
            out_pending_ms: 0.0,
            out_device_ms: 10.0,
            in_device_ms: 10.0,
            mixer_ms: 20.0,
        }
    }
}

impl DelayEstimator {
    const MIN_MS: i32 = 10;
    const MAX_MS: i32 = 250;
    const ALPHA: f64 = 0.2;

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn observe_output(&mut self, pending_samples: usize, out_rate: u32, device_delay_ms: u32) {
        if out_rate > 0 {
            self.out_pending_ms = (pending_samples as f64 / f64::from(out_rate)) * 1000.0;
        }
        self.out_device_ms = f64::from(device_delay_ms.clamp(5, 120));
    }

    pub fn observe_input(&mut self, device_delay_ms: u32) {
        self.in_device_ms = f64::from(device_delay_ms.clamp(5, 120));
    }

    pub fn observe_mixer(&mut self, buffered_samples: usize, track_count: usize) {
        let per_track = if track_count > 0 {
            buffered_samples as f64 / track_count as f64
        } else {
            0.0
        };
        self.mixer_ms = (per_track / f64::from(RATE)) * 1000.0;
    }

    /// Updates the smoothed estimate (call roughly every 500 ms).
    pub fn tick(&mut self) -> i32 {
        let raw = (self.out_pending_ms + self.mixer_ms + self.out_device_ms + self.in_device_ms)
            .clamp(f64::from(Self::MIN_MS), f64::from(Self::MAX_MS));
        self.smoothed_ms += Self::ALPHA * (raw - self.smoothed_ms);
        self.delay_ms()
    }

    /// Quantized stream delay in milliseconds, guaranteed to be a multiple of 10 ms.
    pub fn delay_ms(&self) -> i32 {
        let tens = (self.smoothed_ms / 10.0).ceil() as i32;
        (tens * 10).clamp(Self::MIN_MS, Self::MAX_MS)
    }
}

/// 10-second sliding-window clock drift estimator comparing capture vs playback sample rates.
#[derive(Debug, Clone)]
pub struct DriftTracker {
    buckets: VecDeque<(f64, f64)>, // (capture_sec, render_sec) per 1 s bucket
    cur_cap: f64,
    cur_ren: f64,
    ppm: f64,
}

impl Default for DriftTracker {
    fn default() -> Self {
        Self { buckets: VecDeque::with_capacity(11), cur_cap: 0.0, cur_ren: 0.0, ppm: 0.0 }
    }
}

impl DriftTracker {
    const WINDOW_SECS: usize = 10;
    const MIN_SECS: usize = 3;
    const ALPHA: f64 = 0.2;

    pub fn reset(&mut self) {
        self.buckets.clear();
        self.cur_cap = 0.0;
        self.cur_ren = 0.0;
        self.ppm = 0.0;
    }

    pub fn record_capture(&mut self, samples: usize, rate: u32) {
        if rate > 0 {
            self.cur_cap += samples as f64 / f64::from(rate);
        }
    }

    pub fn record_render(&mut self, samples: usize, rate: u32) {
        if rate > 0 {
            self.cur_ren += samples as f64 / f64::from(rate);
        }
    }

    /// Closes the current 1 s bucket and updates the smoothed ppm estimate.
    pub fn tick_1s(&mut self) -> i32 {
        let cap = std::mem::take(&mut self.cur_cap);
        let ren = std::mem::take(&mut self.cur_ren);
        // Ignore silent/stalled intervals where either stream was not running.
        if cap < 0.2 || ren < 0.2 {
            return self.ppm_i32();
        }
        self.buckets.push_back((cap, ren));
        while self.buckets.len() > Self::WINDOW_SECS {
            self.buckets.pop_front();
        }
        if self.buckets.len() >= Self::MIN_SECS {
            let sum_cap: f64 = self.buckets.iter().map(|(c, _)| *c).sum();
            let sum_ren: f64 = self.buckets.iter().map(|(_, r)| *r).sum();
            if sum_cap > 0.5 && sum_ren > 0.5 {
                let raw_ppm = ((sum_ren - sum_cap) / sum_cap * 1e6)
                    .clamp(-MAX_DRIFT_PPM, MAX_DRIFT_PPM);
                self.ppm = (self.ppm + Self::ALPHA * (raw_ppm - self.ppm))
                    .clamp(-MAX_DRIFT_PPM, MAX_DRIFT_PPM);
            }
        }
        self.ppm_i32()
    }

    pub fn ppm_i32(&self) -> i32 {
        self.ppm.round() as i32
    }
}

/// Averages interleaved channels into mono.
pub fn downmix_to_mono(data: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels <= 1 {
        out.extend_from_slice(data);
        return;
    }
    for chunk in data.chunks_exact(channels) {
        out.push(chunk.iter().sum::<f32>() / channels as f32);
    }
}

pub fn f32_to_i16(x: f32) -> i16 {
    (x * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

/// Frames a participant ring needs before playback starts (jitter absorption).
const PRIME_FRAMES: usize = 2;
/// Aim for 30 ms before a pull (20 ms left afterwards) to absorb packet and callback jitter.
const TARGET_BUFFER_FRAMES: usize = 3;
const MAX_BUFFER_FRAMES: usize = 8;
const MIXER_RATE_LIMIT: f64 = 0.005;
const FADE_SAMPLES: usize = FRAME / 10; // 1 ms

struct TrackBuf {
    user_id: String,
    ring: VecDeque<f32>,
    primed: bool,
    phase: f64,
    integral: f64,
    ratio: f64,
    last: f32,
    fade_in: usize,
    fade_from: f32,
    dropped_samples: u64,
    underruns: u64,
}

impl TrackBuf {
    fn mix_into(&mut self, mix: &mut [f32; FRAME], gain: f32) -> f32 {
        if !self.primed {
            if self.ring.len() < PRIME_FRAMES * FRAME {
                return 0.0;
            }
            self.primed = true;
            self.fade_in = FADE_SAMPLES;
            self.fade_from = 0.0;
        }

        let error = self.ring.len() as f64 / FRAME as f64 - TARGET_BUFFER_FRAMES as f64;
        let proportional = 0.002 * error;
        // Integrate every 10 ms. Stop winding up when the output ratio saturates.
        let wanted = 1.0 + proportional + self.integral;
        if (wanted < 1.0 + MIXER_RATE_LIMIT || error < 0.0)
            && (wanted > 1.0 - MIXER_RATE_LIMIT || error > 0.0)
        {
            self.integral = (self.integral + 0.000_001 * error)
                .clamp(-MIXER_RATE_LIMIT, MIXER_RATE_LIMIT);
        }
        self.ratio = (1.0 + proportional + self.integral)
            .clamp(1.0 - MIXER_RATE_LIMIT, 1.0 + MIXER_RATE_LIMIT);

        let available = self.ring.len() as f64;
        let fade_start = if self.phase + self.ratio * FRAME as f64 >= available {
            let playable = ((available - self.phase) / self.ratio).ceil() as usize;
            playable.min(FRAME).saturating_sub(FADE_SAMPLES)
        } else {
            FRAME
        };
        let mut raw = self.last;
        let mut level = 0.0_f64;
        for (i, slot) in mix.iter_mut().enumerate() {
            let remaining = self.ring.len();
            if let Some(&a) = self.ring.front() {
                let b = self.ring.get(1).copied().unwrap_or(a);
                raw = a + (b - a) * self.phase as f32;
                self.phase += self.ratio;
                let consumed = (self.phase as usize).min(remaining);
                for _ in 0..consumed {
                    self.ring.pop_front();
                }
                self.phase -= consumed as f64;
            }
            let mut sample = raw;
            if self.fade_in > 0 {
                self.fade_in -= 1;
                let weight = self.fade_in as f32 / FADE_SAMPLES as f32;
                sample += (self.fade_from - sample) * weight;
            }
            if i >= fade_start {
                let left = (fade_start + FADE_SAMPLES).saturating_sub(i + 1);
                sample *= left as f32 / FADE_SAMPLES as f32;
            }
            self.last = sample;
            let value = sample * gain;
            *slot += value;
            level += f64::from(value * value);
        }
        if self.ring.is_empty() {
            self.primed = false;
            self.phase = 0.0;
            self.integral = 0.0;
            self.ratio = 1.0;
            self.underruns += 1;
        }
        (level / FRAME as f64).sqrt() as f32
    }
}

#[derive(serde::Serialize)]
pub(super) struct TrackDiag {
    buffer_frames: f64,
    resample_ratio: f64,
    dropped_samples: u64,
    underruns: u64,
}

/// Sums remote participants with per-user volume, applies output volume and a limiter.
pub struct Mixer {
    tracks: HashMap<String, TrackBuf>,
    user_gains: HashMap<String, f32>,
    output_gain: f32,
    limiter: Limiter,
    /// RMS of the last pulled frame per user (after the user gain), for diagnostics.
    #[cfg(test)]
    user_levels: HashMap<String, f32>,
    /// Highest per-user frame RMS since the last `take_peaks` (diagnostics).
    peaks: HashMap<String, f32>,
    pushed: u64,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            tracks: HashMap::new(),
            user_gains: HashMap::new(),
            output_gain: 1.0,
            limiter: Limiter::default(),
            #[cfg(test)]
            user_levels: HashMap::new(),
            peaks: HashMap::new(),
            pushed: 0,
        }
    }
}

impl Mixer {
    pub fn add_track(&mut self, sid: &str, user_id: &str) {
        self.tracks.insert(
            sid.to_owned(),
            TrackBuf {
                user_id: user_id.to_owned(),
                ring: VecDeque::new(),
                primed: false,
                phase: 0.0,
                integral: 0.0,
                ratio: 1.0,
                last: 0.0,
                fade_in: 0,
                fade_from: 0.0,
                dropped_samples: 0,
                underruns: 0,
            },
        );
    }

    pub fn remove_track(&mut self, sid: &str) {
        let removed = self.tracks.remove(sid);
        #[cfg(test)]
        if let Some(track) = removed {
            self.user_levels.remove(&track.user_id);
        }
        #[cfg(not(test))]
        let _ = removed;
    }

    pub fn set_user_volume(&mut self, user_id: &str, percent: u16) {
        if percent == 100 {
            self.user_gains.remove(user_id);
        } else {
            self.user_gains.insert(user_id.to_owned(), gain_from_percent(percent));
        }
    }

    #[cfg(test)]
    pub fn user_gain(&self, user_id: &str) -> f32 {
        self.user_gains.get(user_id).copied().unwrap_or(1.0)
    }

    pub fn set_output_volume(&mut self, percent: u16) {
        self.output_gain = gain_from_percent(percent);
    }

    pub fn push(&mut self, sid: &str, samples: &[i16]) {
        let Some(track) = self.tracks.get_mut(sid) else { return };
        self.pushed += samples.len() as u64;
        track.ring.extend(samples.iter().map(|s| f32::from(*s) / 32768.0));
        let cap = MAX_BUFFER_FRAMES * FRAME;
        if track.ring.len() > cap {
            let excess = track.ring.len() - TARGET_BUFFER_FRAMES * FRAME;
            track.ring.drain(..excess);
            track.dropped_samples += excess as u64;
            track.phase = 0.0;
            track.fade_from = track.last;
            track.fade_in = FADE_SAMPLES;
        }
    }

    /// Mixes the next 10 ms: per-user gain, sum, output gain, limiter.
    pub fn pull_frame(&mut self) -> [f32; FRAME] {
        let mut mix = [0.0_f32; FRAME];
        for track in self.tracks.values_mut() {
            let gain = self.user_gains.get(&track.user_id).copied().unwrap_or(1.0);
            let level = track.mix_into(&mut mix, gain);
            let peak = self.peaks.entry(track.user_id.clone()).or_insert(0.0);
            *peak = peak.max(level);
            #[cfg(test)]
            self.user_levels.insert(track.user_id.clone(), level);
        }
        for s in mix.iter_mut() {
            *s *= self.output_gain;
        }
        self.limiter.process(&mut mix);
        mix
    }

    /// (track count, buffered samples, total samples ever pushed) for diagnostics.
    pub fn stats(&self) -> (usize, usize, u64) {
        (self.tracks.len(), self.tracks.values().map(|t| t.ring.len()).sum(), self.pushed)
    }

    pub(super) fn track_diag(&self) -> HashMap<&str, TrackDiag> {
        self.tracks
            .iter()
            .map(|(sid, track)| {
                (sid.as_str(), TrackDiag {
                    buffer_frames: track.ring.len() as f64 / FRAME as f64,
                    resample_ratio: track.ratio,
                    dropped_samples: track.dropped_samples,
                    underruns: track.underruns,
                })
            })
            .collect()
    }

    pub fn take_peaks(&mut self) -> HashMap<String, f32> {
        std::mem::take(&mut self.peaks)
    }

    #[cfg(test)]
    pub fn user_levels(&self) -> &HashMap<String, f32> {
        &self.user_levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(amp: f32, n: usize) -> Vec<i16> {
        (0..n).map(|i| f32_to_i16(amp * (i as f32 * 0.1).sin())).collect()
    }

    #[test]
    fn gain_scales_linearly_and_zero_silences() {
        let mut half = vec![1000_i16, -2000, 0];
        apply_gain_i16(&mut half, 0.5);
        assert_eq!(half, [500, -1000, 0]);
        let mut zero = vec![1000_i16, -2000];
        apply_gain_i16(&mut zero, 0.0);
        assert_eq!(zero, [0, 0]);
        assert_eq!(gain_from_percent(200), 2.0);
        assert_eq!(gain_from_percent(999), 2.0);
    }

    #[test]
    fn double_gain_doubles_small_signals_and_never_overflows() {
        let mut quiet = vec![1000_i16, -1000];
        apply_gain_i16(&mut quiet, 2.0);
        assert_eq!(quiet, [2000, -2000]);
        let mut loud = vec![i16::MAX, i16::MIN, 30_000, -30_000];
        apply_gain_i16(&mut loud, 2.0);
        assert!(loud.iter().all(|s| s.unsigned_abs() >= 29_000));
        assert!(loud[2] > 29_000);
        assert!(loud[3] < -29_000);
    }

    #[test]
    fn soft_clip_is_continuous_monotone_and_bounded() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert!((soft_clip(0.8) - 0.8).abs() < 1e-6);
        let mut prev = 0.0;
        for i in 0..400 {
            let y = soft_clip(i as f32 * 0.01);
            assert!(y >= prev && y < 1.0001);
            prev = y;
        }
        assert_eq!(soft_clip(-0.5), -0.5);
        assert!(soft_clip(-4.0) > -1.0001);
    }

    #[test]
    fn slider_maps_to_official_thresholds() {
        assert!((slider_to_rms(0) - 0.0003).abs() < 1e-7);
        assert!((slider_to_rms(50) - 0.008).abs() < 1e-6);
        assert!((slider_to_rms(100) - 0.04).abs() < 1e-6);
        assert!(slider_to_rms(25) > slider_to_rms(10));
        assert!(slider_to_rms(75) > slider_to_rms(50));
    }

    #[test]
    fn gate_disabled_always_passes() {
        let mut gate = Gate::default();
        assert!(gate.process(0.0));
    }

    #[test]
    fn gate_opens_above_threshold_and_holds_before_closing() {
        let mut gate = Gate { enabled: true, auto: false, ..Gate::default() };
        gate.set_slider(50); // 0.008
        gate.open = false;
        assert!(!gate.process(0.001));
        assert!(gate.process(0.02));
        for _ in 0..GATE_HOLD_FRAMES - 1 {
            assert!(gate.process(0.001), "hold time keeps the gate open");
        }
        assert!(!gate.process(0.001), "closes after the hold time");
        assert!(gate.process(0.02), "reopens on speech");
    }

    #[test]
    fn gate_threshold_slider_changes_decision() {
        let mut loose = Gate { enabled: true, auto: false, open: false, ..Gate::default() };
        loose.set_slider(0);
        let mut strict = Gate { enabled: true, auto: false, open: false, ..Gate::default() };
        strict.set_slider(100);
        assert!(loose.process(0.01));
        assert!(!strict.process(0.01));
    }

    #[test]
    fn auto_threshold_converges_to_noise_floor_plus_margin() {
        let mut gate = Gate { enabled: true, auto: true, ..Gate::default() };
        for _ in 0..2000 {
            gate.process(0.001);
        }
        let thr = gate.threshold();
        assert!((thr - 0.004).abs() < 0.0006, "threshold {thr}");
        for _ in 0..500 {
            gate.process(0.0005);
        }
        assert!((gate.threshold() - 0.002).abs() < 0.0006, "follows a quieter room");
        assert!(!gate.is_open());
        assert!(gate.process(0.05), "speech opens the gate");
        let thr_after_speech = gate.threshold();
        assert!(thr_after_speech < 0.01, "speech barely moves the floor: {thr_after_speech}");
        // Continuous speech with word gaps keeps the floor at the gap level.
        for i in 0..3000 {
            gate.process(if i % 25 == 0 { 0.0015 } else { 0.05 });
        }
        assert!(gate.threshold() < 0.01 && gate.is_open());
    }

    #[test]
    fn limiter_keeps_peaks_under_ceiling_and_recovers() {
        let mut limiter = Limiter::default();
        let mut loud: Vec<f32> = (0..480).map(|i| 3.0 * (i as f32 * 0.2).sin()).collect();
        limiter.process(&mut loud);
        assert!(loud.iter().all(|s| s.abs() <= 0.98 + 1e-6));
        let mut quiet = vec![0.1_f32; 48_000];
        limiter.process(&mut quiet);
        assert!((quiet[47_999] - 0.1).abs() < 1e-4, "gain recovers to unity");
    }

    #[test]
    fn framer_splits_across_chunk_boundaries() {
        let mut framer = Framer::new(480);
        let mut frames = Vec::new();
        for chunk in [441_usize, 441, 441, 441] {
            framer.push(&vec![1_i16; chunk], |f| frames.push(f.len()));
        }
        assert_eq!(frames, [480, 480, 480]); // 1764 samples = 3 frames + 324 pending
        framer.push(&vec![1_i16; 156], |f| frames.push(f.len()));
        assert_eq!(frames.len(), 4);
    }

    #[test]
    fn resampler_scales_length_and_keeps_dc() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        for _ in 0..100 {
            r.process(&vec![0.5_f32; 441], &mut out);
        }
        assert!((out.len() as i64 - 48_000).abs() <= 2, "len {}", out.len());
        assert!(out[10..].iter().all(|s| (s - 0.5).abs() < 1e-5));
        let mut down = Resampler::new(48_000, 44_100);
        let mut out2 = Vec::new();
        for _ in 0..100 {
            down.process(&vec![0.25_f32; 480], &mut out2);
        }
        assert!((out2.len() as i64 - 44_100).abs() <= 2, "len {}", out2.len());
    }

    #[test]
    fn downmix_averages_channels() {
        let mut out = Vec::new();
        downmix_to_mono(&[1.0, 0.0, 0.5, 0.5], 2, &mut out);
        assert_eq!(out, [0.5, 0.5]);
    }

    fn primed_mixer(users: &[(&str, &str, u16)]) -> Mixer {
        let mut mixer = Mixer::default();
        for (sid, user, vol) in users {
            mixer.add_track(sid, user);
            mixer.set_user_volume(user, *vol);
            mixer.push(sid, &sine(0.1, FRAME * 4));
        }
        mixer
    }

    #[test]
    fn per_user_volume_scales_mix_level() {
        let base = rms_f32(&primed_mixer(&[("t", "u1", 100)]).pull_frame());
        let half = rms_f32(&primed_mixer(&[("t", "u1", 50)]).pull_frame());
        let double = rms_f32(&primed_mixer(&[("t", "u1", 200)]).pull_frame());
        let muted = rms_f32(&primed_mixer(&[("t", "u1", 0)]).pull_frame());
        assert!((half / base - 0.5).abs() < 0.01);
        assert!((double / base - 2.0).abs() < 0.01);
        assert_eq!(muted, 0.0);
    }

    #[test]
    fn per_user_volume_applies_only_to_that_user() {
        let mut mixer = primed_mixer(&[("a", "u1", 200), ("b", "u2", 100)]);
        mixer.pull_frame();
        let lv = mixer.user_levels();
        assert!((lv["u1"] / lv["u2"] - 2.0).abs() < 0.02);
        assert_eq!(mixer.user_gain("u2"), 1.0);
    }

    #[test]
    fn output_volume_above_100_is_limited_not_clipped() {
        let mut mixer = Mixer::default();
        mixer.add_track("t", "u1");
        mixer.set_output_volume(200);
        mixer.push("t", &sine(0.8, FRAME * 4));
        let frame = mixer.pull_frame();
        assert!(frame.iter().all(|s| s.abs() <= 1.0));
        assert!(rms_f32(&frame) > 0.4, "louder than the 100% level");
    }

    #[test]
    fn mixer_primes_before_playing_and_drops_removed_tracks() {
        let mut mixer = Mixer::default();
        mixer.add_track("t", "u1");
        mixer.push("t", &sine(0.1, FRAME));
        assert_eq!(rms_f32(&mixer.pull_frame()), 0.0, "one frame is not enough to start");
        mixer.push("t", &sine(0.1, FRAME));
        assert!(rms_f32(&mixer.pull_frame()) > 0.0);
        mixer.remove_track("t");
        mixer.push("t", &sine(0.1, FRAME * 4));
        assert_eq!(rms_f32(&mixer.pull_frame()), 0.0);
    }

    #[test]
    fn mixer_bounds_buffered_latency() {
        let mut mixer = Mixer::default();
        mixer.add_track("t", "u1");
        let audio = [16_000; FRAME * 4];
        mixer.push("t", &audio);
        let before_drop = mixer.pull_frame()[FRAME - 1];
        mixer.push("t", &[-16_000; FRAME * MAX_BUFFER_FRAMES]);
        let track = &mixer.tracks["t"];
        assert_eq!(track.ring.len(), TARGET_BUFFER_FRAMES * FRAME);
        assert!(track.dropped_samples > 0);
        let after_drop = mixer.pull_frame();
        assert!((after_drop[0] - before_drop).abs() < 0.03);
        assert!(after_drop[FADE_SAMPLES] < -0.4);

        // With no more input, playout fades to zero before the ring re-primes.
        mixer.pull_frame();
        mixer.pull_frame();
        let underflow = mixer.pull_frame();
        assert!(underflow.windows(2).all(|s| (s[1] - s[0]).abs() < 0.03));
        assert_eq!(underflow[FRAME - 1], 0.0);
        assert_eq!(mixer.tracks["t"].underruns, 1);
        assert_eq!(mixer.pull_frame(), [0.0; FRAME]);
    }

    #[test]
    fn mixer_converges_for_opposing_track_clocks_over_ten_minutes() {
        let mut mixer = Mixer::default();
        mixer.add_track("fast", "u1");
        mixer.add_track("slow", "u2");
        let packet = [1_000; FRAME];
        // Packet delivery is quantized to 10 ms, with one extra or missing packet every 20 s.
        for tick in 0..60_000 {
            mixer.push("fast", &packet);
            if tick % 2_000 == 0 {
                mixer.push("fast", &packet);
            }
            if tick % 2_000 != 1_999 {
                mixer.push("slow", &packet);
            }
            mixer.pull_frame();
            if tick >= 48_000 {
                for track in mixer.tracks.values() {
                    assert!((FRAME..=FRAME * 3).contains(&track.ring.len()));
                }
            }
        }
        for (sid, ppm) in [("fast", 500.0), ("slow", -500.0)] {
            let track = &mixer.tracks[sid];
            assert_eq!(track.underruns, 0, "{sid}");
            assert_eq!(track.dropped_samples, 0, "{sid}");
            assert!(((track.integral - ppm / 1e6) * 1e6).abs() < 150.0, "{sid}");
        }
    }

    #[test]
    fn resampler_48k_bypass_is_exact() {
        let mut r = Resampler::new(48_000, 48_000);
        let src: Vec<f32> = (0..480).map(|i| (i as f32 * 0.01).sin()).collect();
        let mut out = Vec::new();
        r.process(&src, &mut out);
        assert_eq!(out, src);
    }

    #[test]
    fn resampler_ppm_nudge_adjusts_output_length() {
        let mut r = Resampler::new(48_000, 48_000);
        r.set_ppm(2000.0); // +0.2% faster read step -> ~0.2% fewer output samples
        let mut out = Vec::new();
        for _ in 0..100 {
            r.process(&vec![0.25_f32; 480], &mut out);
        }
        // 48000 / 1.002 ~= 47904
        assert!((out.len() as i64 - 47_904).abs() <= 4, "len {}", out.len());
        r.set_ppm(99_999.0);
        assert_eq!(r.ppm(), MAX_DRIFT_PPM);
    }

    #[test]
    fn delay_estimator_is_always_multiple_of_10ms_and_smooths() {
        let mut est = DelayEstimator::default();
        assert_eq!(est.delay_ms() % 10, 0);
        est.observe_input(15);
        est.observe_output(480, 48_000, 20); // 10ms pending + 20ms out + 15ms in
        est.observe_mixer(FRAME * 3, 1); // 30ms mixer -> total raw 75ms
        let mut last = 40;
        for _ in 0..20 {
            let d = est.tick();
            assert_eq!(d % 10, 0, "delay must be multiple of 10ms: {d}");
            assert!((10..=250).contains(&d));
            last = d;
        }
        assert_eq!(last, 80); // ceil(75/10)*10
        est.reset();
        assert_eq!(est.delay_ms(), 40);
    }

    #[test]
    fn drift_tracker_converges_clamps_and_resets() {
        let mut dt = DriftTracker::default();
        // Simulate playback running +500 ppm faster than capture for 10 seconds
        for _ in 0..10 {
            dt.record_capture(48_000, 48_000);
            dt.record_render(48_024, 48_000); // +500 ppm
            dt.tick_1s();
        }
        let ppm = dt.ppm_i32();
        assert!((350..=520).contains(&ppm), "expected ~+500ppm convergence, got {ppm}");
        dt.reset();
        assert_eq!(dt.ppm_i32(), 0);
    }
}
