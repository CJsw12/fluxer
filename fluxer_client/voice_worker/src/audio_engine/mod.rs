//! Native audio engine: cpal capture, an independent WebRTC APM,
//! dynamic AEC delay estimation, clock-drift resampling, independent stream recovery, input gain
//! and VAD gate, a `NativeAudioSource` uplink and a per-participant playout mixer.

pub(crate) mod dsp;
pub(crate) mod probe;
mod speaking;
mod streams;

use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle as ThreadHandle;
use std::time::{Duration, Instant};

use cpal::Stream;
use futures_util::StreamExt as _;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::{NativeAudioStream, NativeAudioStreamOptions};
use livekit::webrtc::native::apm::AudioProcessingModule;
use livekit::webrtc::prelude::RtcAudioTrack;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub(crate) use speaking::SpeakingMeter;
use dsp::{DelayEstimator, DriftTracker, FRAME, Framer, Gate, Mixer, RATE, Resampler};
use streams::{RetryState, StreamSide};

/// Environment flag that switches the worker to this engine (`1`/`true`/`on` or `0`/`false`/`off`).
pub(crate) const ENV_FLAG: &str = "FLUXER_NATIVE_AUDIO";
/// Marker file next to the worker executable; explicitly selects the native engine on the next join.
/// Optional `key=value` lines: `test_tone=<amp>`, `diag=<path>`.
const FLAG_FILE: &str = "native_audio.flag";
/// Optional marker file for legacy PlatformAudio diagnostics (`diag=<path>`) or explicit opt-out.
const PLATFORM_FLAG_FILE: &str = "platform_audio.flag";
/// Optional deterministic uplink: a quiet sine replaces the microphone (APM bypassed) for measurements.
const ENV_TEST_TONE: &str = "FLUXER_NATIVE_AUDIO_TEST_TONE";
/// Optional path whose content (a float amplitude, re-read every 10 ms) overrides the test tone amplitude,
/// so measurements can switch the synthetic microphone on and off at a known instant.
const ENV_TONE_FILE: &str = "FLUXER_NATIVE_AUDIO_TONE_FILE";
/// Optional path that receives a JSON diagnostics snapshot twice a second.
const ENV_DIAG_FILE: &str = "FLUXER_NATIVE_AUDIO_DIAG_FILE";

fn read_sibling_file(name: &str) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    std::fs::read_to_string(exe.parent()?.join(name)).ok()
}

fn flag_file_lines() -> Option<String> {
    read_sibling_file(FLAG_FILE)
}

fn flag_file_value(contents: &str, key: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

pub(crate) fn enabled() -> bool {
    let override_value = std::env::var(ENV_FLAG).ok();
    select_native_audio(
        override_value.as_deref(),
        flag_file_lines().is_some(),
        read_sibling_file(PLATFORM_FLAG_FILE).is_some(),
    )
}

fn select_native_audio(override_value: Option<&str>, native_flag: bool, platform_flag: bool) -> bool {
    match override_value.map(str::trim) {
        Some("1" | "true" | "on") => true,
        Some("0" | "false" | "off") => false,
        _ => native_flag || !platform_flag,
    }
}

fn setting(env_key: &str, file_key: &str) -> Option<String> {
    std::env::var(env_key)
        .ok()
        .or_else(|| {
            flag_file_lines()
                .and_then(|c| flag_file_value(&c, file_key))
                .or_else(|| read_sibling_file(PLATFORM_FLAG_FILE).and_then(|c| flag_file_value(&c, file_key)))
        })
        .filter(|v| !v.trim().is_empty())
}

pub(crate) fn diag_path() -> Option<String> {
    setting(ENV_DIAG_FILE, "diag")
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EngineSettings {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub input_volume: u16,
    pub output_volume: u16,
    pub vad_enabled: bool,
    pub vad_auto: bool,
    pub vad_threshold: u8,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            input_volume: 100,
            output_volume: 100,
            vad_enabled: false,
            vad_auto: true,
            vad_threshold: 50,
        }
    }
}

pub(super) enum Msg {
    /// Mono capture samples at the device rate plus estimated capture delay in ms.
    Capture { samples: Vec<f32>, rate: u32, delay_ms: u32 },
    /// 10 ms of the rendered mix at 48 kHz, fed to the APM reverse stream, with output timing stats.
    Render {
        frame: Vec<i16>,
        out_pending: usize,
        out_rate: u32,
        out_delay_ms: u32,
        played_frames: usize,
    },
    /// Output callback ran without pulling a new 10 ms mixer frame (pending buffer covered it).
    RenderTick {
        out_pending: usize,
        out_rate: u32,
        out_delay_ms: u32,
        played_frames: usize,
    },
    Settings(EngineSettings),
    DeviceChanged(StreamSide),
    StreamError(StreamSide, &'static str),
    Stop,
}

pub(crate) struct Engine {
    tx: SyncSender<Msg>,
    thread: Option<ThreadHandle<()>>,
    mixer: Arc<Mutex<Mixer>>,
    source: NativeAudioSource,
    forwarder: JoinHandle<()>,
    remote_tasks: HashMap<String, JoinHandle<()>>,
    speaking: Arc<SpeakingMeter>,
}

impl Engine {
    /// Spawns the engine thread and the uplink forwarder. Must run inside the tokio runtime.
    pub(crate) fn start(settings: EngineSettings) -> Self {
        let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 0);
        let (pcm_tx, mut pcm_rx) = mpsc::channel::<Vec<i16>>(8);
        let forward_source = source.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(frame) = pcm_rx.recv().await {
                let frame = AudioFrame {
                    data: frame.into(),
                    sample_rate: RATE,
                    num_channels: 1,
                    samples_per_channel: FRAME as u32,
                };
                if forward_source.capture_frame(&frame).await.is_err() {
                    eprintln!("native audio: could not send a microphone frame");
                }
            }
        });
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let speaking = Arc::new(SpeakingMeter::default());
        let (tx, rx) = sync_channel::<Msg>(512);
        let thread = {
            let tx = tx.clone();
            let mixer = Arc::clone(&mixer);
            let speaking = Arc::clone(&speaking);
            std::thread::Builder::new()
                .name("fluxer-audio-engine".into())
                .spawn(move || run_engine(rx, tx, mixer, pcm_tx, settings, speaking))
                .ok()
        };
        Self { tx, thread, mixer, source, forwarder, remote_tasks: HashMap::new(), speaking }
    }

    /// Local speaking flag and remote user ids whose audio level is currently above the speaking threshold.
    pub(crate) fn speaking_snapshot(&self) -> (bool, Vec<String>) {
        self.speaking.snapshot(Instant::now())
    }

    pub(crate) fn rtc_source(&self) -> RtcAudioSource {
        RtcAudioSource::Native(self.source.clone())
    }

    pub(crate) fn apply_settings(&self, settings: EngineSettings) {
        if let Ok(mut mixer) = self.mixer.lock() {
            mixer.set_output_volume(settings.output_volume);
        }
        let _ = self.tx.try_send(Msg::Settings(settings));
    }

    pub(crate) fn set_user_volume(&self, user_id: &str, percent: u16) {
        if let Ok(mut mixer) = self.mixer.lock() {
            mixer.set_user_volume(user_id, percent);
        }
    }

    pub(crate) fn add_remote_track(&mut self, sid: &str, user_id: &str, track: RtcAudioTrack) {
        self.remove_remote_track(sid);
        if let Ok(mut mixer) = self.mixer.lock() {
            mixer.add_track(sid, user_id);
        }
        let mixer = Arc::clone(&self.mixer);
        let speaking = Arc::clone(&self.speaking);
        let key = sid.to_owned();
        let user = user_id.to_owned();
        let task = tokio::spawn(async move {
            let mut stream = NativeAudioStream::with_options(
                track,
                RATE as i32,
                1,
                NativeAudioStreamOptions { queue_size_frames: Some(5) },
            );
            while let Some(frame) = stream.next().await {
                speaking.note_remote(&user, dsp::rms_i16(&frame.data), Instant::now());
                if let Ok(mut mixer) = mixer.lock() {
                    mixer.push(&key, &frame.data);
                }
            }
        });
        self.remote_tasks.insert(sid.to_owned(), task);
    }

    pub(crate) fn remove_remote_track(&mut self, sid: &str) {
        if let Some(task) = self.remote_tasks.remove(sid) {
            task.abort();
        }
        if let Ok(mut mixer) = self.mixer.lock() {
            mixer.remove_track(sid);
        }
    }

    pub(crate) fn shutdown(mut self) {
        for (_, task) in self.remote_tasks.drain() {
            task.abort();
        }
        self.forwarder.abort();
        let _ = self.tx.try_send(Msg::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Everything the engine thread owns (the APM and cpal streams are not `Send`).
struct EngineState {
    settings: EngineSettings,
    apm: AudioProcessingModule,
    gate: Gate,
    framer: Framer<f32>,
    resampled: Vec<f32>,
    resampler: Option<(u32, Resampler)>,
    input: Option<Stream>,
    output: Option<Stream>,
    input_retry: RetryState,
    output_retry: RetryState,
    input_default: streams::DefaultTracker,
    output_default: streams::DefaultTracker,
    delay: DelayEstimator,
    last_delay_ms: i32,
    drift: DriftTracker,
    drift_ppm: Arc<AtomicI32>,
    out_pending: Arc<AtomicUsize>,
    loopback: Option<probe::LoopbackProbe>,
    tone_phase: f32,
    stats: Stats,
    speaking: Arc<SpeakingMeter>,
}

#[derive(Default)]
struct Stats {
    pre_apm: f32,
    post_apm: f32,
    sent: f32,
    frames: u64,
    dropped: u64,
    rebuild_count: u64,
    last_error: Option<&'static str>,
}

fn new_apm() -> AudioProcessingModule {
    // Echo canceller, noise suppression and high-pass on; AGC stays off (the user gain is explicit).
    let mut apm = AudioProcessingModule::new(true, false, true, true);
    let _ = apm.set_stream_delay_ms(40);
    apm
}

fn reset_timing(st: &mut EngineState) {
    st.delay.reset();
    st.drift.reset();
    st.drift_ppm.store(0, Ordering::Relaxed);
    if let Some((_, resampler)) = st.resampler.as_mut() {
        resampler.set_ppm(0.0);
    }
}

fn rebuild_input(st: &mut EngineState, tx: &SyncSender<Msg>, tone: bool, now: Instant) {
    st.input = None;
    st.resampler = None;
    st.framer = Framer::new(FRAME);
    st.input_retry.clear_due();
    st.input_default.clear();
    if tone {
        st.input_retry.on_success();
        return;
    }
    st.stats.rebuild_count += 1;
    reset_timing(st);
    match streams::open_input(st.settings.input_device.as_deref(), tx) {
        Ok((stream, fallback)) => {
            st.input = Some(stream);
            st.input_retry.on_success();
            if st.settings.input_device.is_none() {
                st.input_default.on_opened(streams::default_input_name());
            }
            if let Some(note) = fallback {
                st.stats.last_error = Some(note);
            }
        }
        Err(reason) => {
            st.stats.last_error = Some(reason);
            st.input_retry.schedule_backoff(now);
        }
    }
}

fn rebuild_output(
    st: &mut EngineState,
    tx: &SyncSender<Msg>,
    mixer: &Arc<Mutex<Mixer>>,
    now: Instant,
) {
    st.output = None;
    st.out_pending.store(0, Ordering::Relaxed);
    st.output_retry.clear_due();
    st.output_default.clear();
    st.stats.rebuild_count += 1;
    reset_timing(st);
    match streams::open_output(
        st.settings.output_device.as_deref(),
        tx,
        mixer,
        &st.drift_ppm,
        &st.out_pending,
    ) {
        Ok((stream, fallback)) => {
            st.output = Some(stream);
            st.output_retry.on_success();
            if st.settings.output_device.is_none() {
                st.output_default.on_opened(streams::default_output_name());
            }
            if let Some(note) = fallback {
                st.stats.last_error = Some(note);
            }
        }
        Err(reason) => {
            st.stats.last_error = Some(reason);
            st.output_retry.schedule_backoff(now);
        }
    }
}

fn run_engine(
    rx: Receiver<Msg>,
    tx: SyncSender<Msg>,
    mixer: Arc<Mutex<Mixer>>,
    pcm_tx: mpsc::Sender<Vec<i16>>,
    settings: EngineSettings,
    speaking: Arc<SpeakingMeter>,
) {
    let tone_file = setting(ENV_TONE_FILE, "tone_file");
    let tone_amp = setting(ENV_TEST_TONE, "test_tone").and_then(|v| v.trim().parse::<f32>().ok());
    let diag_path = diag_path();
    let loopback = diag_path.as_ref().map(|_| probe::LoopbackProbe::start());
    let mut st = EngineState {
        settings: settings.clone(),
        apm: new_apm(),
        gate: Gate::default(),
        framer: Framer::new(FRAME),
        resampled: Vec::new(),
        resampler: None,
        input: None,
        output: None,
        input_retry: RetryState::default(),
        output_retry: RetryState::default(),
        input_default: streams::DefaultTracker::default(),
        output_default: streams::DefaultTracker::default(),
        delay: DelayEstimator::default(),
        last_delay_ms: 40,
        drift: DriftTracker::default(),
        drift_ppm: Arc::new(AtomicI32::new(0)),
        out_pending: Arc::new(AtomicUsize::new(0)),
        loopback,
        tone_phase: 0.0,
        stats: Stats::default(),
        speaking,
    };
    configure_gate(&mut st);
    if let Ok(mut mixer) = mixer.lock() {
        mixer.set_output_volume(settings.output_volume);
    }
    let mut next_tone = Instant::now();
    let mut next_500ms = Instant::now() + Duration::from_millis(500);
    let mut next_1s = Instant::now() + Duration::from_secs(1);
    loop {
        let now = Instant::now();
        if st.input_retry.is_due(now) {
            rebuild_input(&mut st, &tx, tone_amp.is_some(), now);
        }
        if st.output_retry.is_due(now) {
            rebuild_output(&mut st, &tx, &mixer, now);
        }
        let mut timeout = Duration::from_millis(20);
        if tone_amp.is_some() {
            timeout = next_tone.saturating_duration_since(now).min(timeout);
        }
        match rx.recv_timeout(timeout) {
            Ok(Msg::Capture { samples, rate, delay_ms }) => {
                st.delay.observe_input(delay_ms);
                st.drift.record_capture(samples.len(), rate);
                capture_chunk(&mut st, &samples, rate, &pcm_tx);
            }
            Ok(Msg::Render { mut frame, out_pending, out_rate, out_delay_ms, played_frames }) => {
                st.delay.observe_output(out_pending, out_rate, out_delay_ms);
                if played_frames > 0 {
                    st.drift.record_render(played_frames, out_rate);
                }
                let _ = st.apm.process_reverse_stream(&mut frame, RATE as i32, 1);
            }
            Ok(Msg::RenderTick { out_pending, out_rate, out_delay_ms, played_frames }) => {
                st.delay.observe_output(out_pending, out_rate, out_delay_ms);
                if played_frames > 0 {
                    st.drift.record_render(played_frames, out_rate);
                }
            }
            Ok(Msg::Settings(next)) => {
                let in_changed = next.input_device != st.settings.input_device;
                let out_changed = next.output_device != st.settings.output_device;
                st.settings = next;
                configure_gate(&mut st);
                if in_changed {
                    st.input_retry.schedule_now();
                }
                if out_changed {
                    st.output_retry.schedule_now();
                }
            }
            Ok(Msg::DeviceChanged(side)) => match side {
                StreamSide::Input => {
                    st.input = None;
                    st.input_retry.schedule_now();
                }
                StreamSide::Output => {
                    st.output = None;
                    st.output_retry.schedule_now();
                }
            },
            Ok(Msg::StreamError(side, reason)) => {
                st.stats.last_error = Some(reason);
                let now = Instant::now();
                match side {
                    StreamSide::Input => {
                        st.input = None;
                        st.input_retry.schedule_backoff(now);
                    }
                    StreamSide::Output => {
                        st.output = None;
                        st.output_retry.schedule_backoff(now);
                    }
                }
            }
            Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some(base_amp) = tone_amp {
            let now = Instant::now();
            let amp = tone_file
                .as_ref()
                .and_then(|path| std::fs::read_to_string(path).ok())
                .and_then(|v| v.trim().parse::<f32>().ok())
                .unwrap_or(base_amp);
            while next_tone <= now {
                next_tone += Duration::from_millis(10);
                let mut frame = [0_i16; FRAME];
                for s in frame.iter_mut() {
                    *s = dsp::f32_to_i16(amp * st.tone_phase.sin());
                    st.tone_phase =
                        (st.tone_phase + 2.0 * std::f32::consts::PI * 440.0 / RATE as f32)
                            % (2.0 * std::f32::consts::PI);
                }
                send_frame(&mut st, &mut frame, &pcm_tx, false);
            }
        }
        let now = Instant::now();
        if now >= next_1s {
            next_1s = now + Duration::from_secs(1);
            follow_default_devices(&mut st);
            let ppm = st.drift.tick_1s();
            st.drift_ppm.store(ppm, Ordering::Relaxed);
            if let Some((_, resampler)) = st.resampler.as_mut() {
                resampler.set_ppm(-f64::from(ppm));
            }
        }
        if now >= next_500ms {
            next_500ms = now + Duration::from_millis(500);
            if let Ok(mixer_guard) = mixer.lock() {
                let (tracks, buffered, _) = mixer_guard.stats();
                st.delay.observe_mixer(buffered, tracks);
            }
            st.delay.tick();
            if let Some(path) = &diag_path {
                write_diag(path, &st, &mixer);
            }
        }
    }
    drop(st.loopback.take());
    drop(st.input.take());
    drop(st.output.take());
}

/// Reopens a stream opened on "System default" when the Windows default endpoint changed.
fn follow_default_devices(st: &mut EngineState) {
    if st.input.is_some() && st.settings.input_device.is_none() {
        let current = streams::default_input_name();
        if st.input_default.observe(current.as_deref()) {
            st.input = None;
            st.input_retry.schedule_now();
        }
    }
    if st.output.is_some() && st.settings.output_device.is_none() {
        let current = streams::default_output_name();
        if st.output_default.observe(current.as_deref()) {
            st.output = None;
            st.output_retry.schedule_now();
        }
    }
}

fn configure_gate(st: &mut EngineState) {
    st.gate.enabled = st.settings.vad_enabled;
    st.gate.auto = st.settings.vad_auto;
    st.gate.set_slider(st.settings.vad_threshold);
}

/// Resamples a capture chunk to 48 kHz and processes every completed 10 ms frame.
fn capture_chunk(st: &mut EngineState, samples: &[f32], rate: u32, pcm_tx: &mpsc::Sender<Vec<i16>>) {
    if st.resampler.as_ref().is_none_or(|(r, _)| *r != rate) {
        let mut r = Resampler::new(rate, RATE);
        r.set_ppm(-f64::from(st.drift.ppm_i32()));
        st.resampler = Some((rate, r));
    }
    st.resampled.clear();
    if let Some((_, resampler)) = st.resampler.as_mut() {
        resampler.process(samples, &mut st.resampled);
    }
    let mut frames: Vec<[i16; FRAME]> = Vec::new();
    let resampled = std::mem::take(&mut st.resampled);
    st.framer.push(&resampled, |frame| {
        let mut out = [0_i16; FRAME];
        for (o, s) in out.iter_mut().zip(frame) {
            *o = dsp::f32_to_i16(*s);
        }
        frames.push(out);
    });
    st.resampled = resampled;
    for mut frame in frames {
        send_frame(st, &mut frame, pcm_tx, true);
    }
}

/// APM (optional) → VAD gate on the processed signal → input gain → uplink.
fn send_frame(st: &mut EngineState, frame: &mut [i16; FRAME], pcm_tx: &mpsc::Sender<Vec<i16>>, use_apm: bool) {
    let pre = dsp::rms_i16(frame);
    if use_apm {
        let d = st.delay.delay_ms();
        if d != st.last_delay_ms {
            let _ = st.apm.set_stream_delay_ms(d);
            st.last_delay_ms = d;
        }
        let _ = st.apm.process_stream(frame, RATE as i32, 1);
    }
    let post = dsp::rms_i16(frame);
    if st.gate.process(post) {
        dsp::apply_gain_i16(frame, dsp::gain_from_percent(st.settings.input_volume));
    } else {
        frame.fill(0);
    }
    let sent = dsp::rms_i16(frame);
    st.speaking.note_local(sent, st.gate.enabled.then(|| st.gate.is_open()), Instant::now());
    let stats = &mut st.stats;
    stats.frames += 1;
    stats.pre_apm += (pre - stats.pre_apm) * 0.1;
    stats.post_apm += (post - stats.post_apm) * 0.1;
    stats.sent += (sent - stats.sent) * 0.1;
    if pcm_tx.try_send(frame.to_vec()).is_err() {
        stats.dropped += 1;
    }
}

fn write_diag(path: &str, st: &EngineState, mixer: &Arc<Mutex<Mixer>>) {
    let (mix_levels, mixer_stats, mixer_tracks) = match mixer.lock() {
        Ok(mut mixer) => (mixer.take_peaks(), mixer.stats(), serde_json::json!(mixer.track_diag())),
        Err(_) => (HashMap::new(), (0, 0, 0), serde_json::json!({})),
    };
    let (out_rms, loopback_open) = match &st.loopback {
        Some(p) => (p.rms(), p.is_open()),
        None => (0.0, false),
    };
    let json = serde_json::json!({
        "engine": "native",
        "frames": st.stats.frames,
        "dropped": st.stats.dropped,
        "pre_apm_rms": st.stats.pre_apm,
        "post_apm_rms": st.stats.post_apm,
        "sent_rms": st.stats.sent,
        "gate_enabled": st.gate.enabled,
        "gate_open": st.gate.is_open(),
        "gate_threshold": st.gate.threshold(),
        "input_volume": st.settings.input_volume,
        "output_volume": st.settings.output_volume,
        "user_peaks": mix_levels,
        "tracks": mixer_stats.0,
        "mixer_tracks": mixer_tracks,
        "buffered_samples": mixer_stats.1,
        "pushed_samples": mixer_stats.2,
        "delay_ms": st.delay.delay_ms(),
        "drift_ppm": st.drift.ppm_i32(),
        "out_buffer": st.out_pending.load(Ordering::Relaxed),
        "out_rms": out_rms,
        "loopback_open": loopback_open,
        "rebuild_count": st.stats.rebuild_count,
        "input_open": st.input.is_some(),
        "output_open": st.output.is_some(),
        "last_error": st.stats.last_error,
    });
    let _ = std::fs::write(path, json.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_audio_is_default_and_platform_audio_can_be_selected() {
        assert!(select_native_audio(None, false, false));
        assert!(!select_native_audio(None, false, true));
        assert!(select_native_audio(None, true, true));
        assert!(!select_native_audio(Some(" off "), true, false));
        assert!(select_native_audio(Some("on"), false, true));
    }

    #[test]
    fn flag_file_values_are_key_value_lines() {
        let text = "# native engine
test_tone = 0.05
diag=C:/tmp/x.json
";
        assert_eq!(flag_file_value(text, "test_tone").as_deref(), Some("0.05"));
        assert_eq!(flag_file_value(text, "diag").as_deref(), Some("C:/tmp/x.json"));
        assert_eq!(flag_file_value(text, "missing"), None);
    }
}
