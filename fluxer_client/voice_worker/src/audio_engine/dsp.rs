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

/// Streaming linear-interpolation resampler for mono f32 audio.
#[derive(Debug, Clone)]
pub struct Resampler {
    step: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self { step: f64::from(from_rate) / f64::from(to_rate), pos: 0.0, last: 0.0 }
    }

    /// Resamples `input`, appending to `out`. State carries across calls so chunk borders are seamless.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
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
/// Ring cap; older audio is dropped beyond this to keep latency bounded.
const MAX_BUFFER_FRAMES: usize = 20;

struct TrackBuf {
    user_id: String,
    ring: VecDeque<f32>,
    primed: bool,
}

/// Sums remote participants with per-user volume, applies output volume and a limiter.
pub struct Mixer {
    tracks: HashMap<String, TrackBuf>,
    user_gains: HashMap<String, f32>,
    output_gain: f32,
    limiter: Limiter,
    /// RMS of the last pulled frame per user (after the user gain), for diagnostics.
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
            TrackBuf { user_id: user_id.to_owned(), ring: VecDeque::new(), primed: false },
        );
    }

    pub fn remove_track(&mut self, sid: &str) {
        if let Some(track) = self.tracks.remove(sid) {
            self.user_levels.remove(&track.user_id);
        }
    }

    pub fn set_user_volume(&mut self, user_id: &str, percent: u16) {
        if percent == 100 {
            self.user_gains.remove(user_id);
        } else {
            self.user_gains.insert(user_id.to_owned(), gain_from_percent(percent));
        }
    }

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
            let excess = track.ring.len() - cap;
            track.ring.drain(..excess);
        }
    }

    /// Mixes the next 10 ms: per-user gain, sum, output gain, limiter.
    pub fn pull_frame(&mut self) -> [f32; FRAME] {
        let mut mix = [0.0_f32; FRAME];
        for track in self.tracks.values_mut() {
            if !track.primed {
                if track.ring.len() >= PRIME_FRAMES * FRAME {
                    track.primed = true;
                } else {
                    continue;
                }
            }
            let gain = self.user_gains.get(&track.user_id).copied().unwrap_or(1.0);
            let mut level_acc = 0.0_f64;
            for slot in mix.iter_mut() {
                let Some(s) = track.ring.pop_front() else {
                    track.primed = false;
                    break;
                };
                let v = s * gain;
                level_acc += f64::from(v * v);
                *slot += v;
            }
            let level = (level_acc / FRAME as f64).sqrt() as f32;
            let peak = self.peaks.entry(track.user_id.clone()).or_insert(0.0);
            *peak = peak.max(level);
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

    pub fn take_peaks(&mut self) -> HashMap<String, f32> {
        std::mem::take(&mut self.peaks)
    }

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
        mixer.push("t", &sine(0.1, FRAME * 100));
        assert_eq!(mixer.tracks["t"].ring.len(), MAX_BUFFER_FRAMES * FRAME);
    }
}
