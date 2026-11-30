//! Native audio engine (opt-in, `FLUXER_NATIVE_AUDIO=1`): cpal capture, an independent WebRTC APM,
//! input gain and VAD gate, a `NativeAudioSource` uplink and a per-participant playout mixer.
//!
//! The default path stays `PlatformAudio`; the SDK exposes neither a PCM hook nor per-track volume
//! there, and `PlatformAudio` cannot coexist with `NativeAudioStream` playback (see the core15 design).

pub(crate) mod dsp;

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle as ThreadHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use futures_util::StreamExt as _;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::{NativeAudioStream, NativeAudioStreamOptions};
use livekit::webrtc::native::apm::AudioProcessingModule;
use livekit::webrtc::prelude::RtcAudioTrack;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use dsp::{FRAME, Framer, Gate, Mixer, RATE, Resampler};

/// Environment flag that switches the worker to this engine.
pub(crate) const ENV_FLAG: &str = "FLUXER_NATIVE_AUDIO";
/// Marker file next to the worker executable; same effect as the environment flag, no client restart
/// needed (the worker starts per voice join). Optional `key=value` lines: `test_tone=<amp>`, `diag=<path>`.
const FLAG_FILE: &str = "native_audio.flag";
/// Optional deterministic uplink: a quiet sine replaces the microphone (APM bypassed) for measurements.
const ENV_TEST_TONE: &str = "FLUXER_NATIVE_AUDIO_TEST_TONE";
/// Optional path that receives a JSON diagnostics snapshot twice a second.
const ENV_DIAG_FILE: &str = "FLUXER_NATIVE_AUDIO_DIAG_FILE";

fn flag_file_lines() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    std::fs::read_to_string(exe.parent()?.join(FLAG_FILE)).ok()
}

fn flag_file_value(contents: &str, key: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

pub(crate) fn enabled() -> bool {
    std::env::var(ENV_FLAG).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "on")) || flag_file_lines().is_some()
}

fn setting(env_key: &str, file_key: &str) -> Option<String> {
    std::env::var(env_key).ok().or_else(|| flag_file_value(&flag_file_lines()?, file_key)).filter(|v| !v.trim().is_empty())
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

enum Msg {
    /// Mono capture samples at the device rate.
    Capture(Vec<f32>, u32),
    /// 10 ms of the rendered mix at 48 kHz, fed to the APM reverse stream.
    Render(Vec<i16>),
    Settings(EngineSettings),
    StreamError(&'static str),
    Stop,
}

pub(crate) struct Engine {
    tx: SyncSender<Msg>,
    thread: Option<ThreadHandle<()>>,
    mixer: Arc<Mutex<Mixer>>,
    source: NativeAudioSource,
    forwarder: JoinHandle<()>,
    remote_tasks: HashMap<String, JoinHandle<()>>,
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
        let (tx, rx) = sync_channel::<Msg>(512);
        let thread = {
            let tx = tx.clone();
            let mixer = Arc::clone(&mixer);
            std::thread::Builder::new()
                .name("fluxer-audio-engine".into())
                .spawn(move || run_engine(rx, tx, mixer, pcm_tx, settings))
                .ok()
        };
        Self { tx, thread, mixer, source, forwarder, remote_tasks: HashMap::new() }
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
        let key = sid.to_owned();
        let task = tokio::spawn(async move {
            let mut stream = NativeAudioStream::with_options(
                track,
                RATE as i32,
                1,
                NativeAudioStreamOptions { queue_size_frames: Some(5) },
            );
            while let Some(frame) = stream.next().await {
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
    rebuild_at: Option<Instant>,
    tone_phase: f32,
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    pre_apm: f32,
    post_apm: f32,
    sent: f32,
    frames: u64,
    dropped: u64,
    last_error: Option<&'static str>,
}

fn new_apm() -> AudioProcessingModule {
    // Echo canceller, noise suppression and high-pass on; AGC stays off (the user gain is explicit).
    let mut apm = AudioProcessingModule::new(true, false, true, true);
    let _ = apm.set_stream_delay_ms(40);
    apm
}

fn run_engine(
    rx: Receiver<Msg>,
    tx: SyncSender<Msg>,
    mixer: Arc<Mutex<Mixer>>,
    pcm_tx: mpsc::Sender<Vec<i16>>,
    settings: EngineSettings,
) {
    let tone_amp = setting(ENV_TEST_TONE, "test_tone").and_then(|v| v.trim().parse::<f32>().ok());
    let diag_path = setting(ENV_DIAG_FILE, "diag");
    let mut st = EngineState {
        settings: settings.clone(),
        apm: new_apm(),
        gate: Gate::default(),
        framer: Framer::new(FRAME),
        resampled: Vec::new(),
        resampler: None,
        input: None,
        output: None,
        rebuild_at: Some(Instant::now()),
        tone_phase: 0.0,
        stats: Stats::default(),
    };
    configure_gate(&mut st);
    if let Ok(mut mixer) = mixer.lock() {
        mixer.set_output_volume(settings.output_volume);
    }
    let mut next_tone = Instant::now();
    let mut next_diag = Instant::now() + Duration::from_millis(500);
    loop {
        let now = Instant::now();
        if st.rebuild_at.is_some_and(|at| at <= now) {
            st.rebuild_at = None;
            rebuild_streams(&mut st, &tx, &mixer, tone_amp.is_some());
        }
        let mut timeout = Duration::from_millis(20);
        if tone_amp.is_some() {
            timeout = next_tone.saturating_duration_since(now).min(timeout);
        }
        match rx.recv_timeout(timeout) {
            Ok(Msg::Capture(samples, rate)) => capture_chunk(&mut st, &samples, rate, &pcm_tx),
            Ok(Msg::Render(mut frame)) => {
                let _ = st.apm.process_reverse_stream(&mut frame, RATE as i32, 1);
            }
            Ok(Msg::Settings(next)) => {
                let devices_changed = next.input_device != st.settings.input_device
                    || next.output_device != st.settings.output_device;
                st.settings = next;
                configure_gate(&mut st);
                if devices_changed {
                    st.rebuild_at = Some(Instant::now());
                }
            }
            Ok(Msg::StreamError(reason)) => {
                st.stats.last_error = Some(reason);
                st.input = None;
                st.output = None;
                st.rebuild_at = Some(Instant::now() + Duration::from_secs(1));
            }
            Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some(amp) = tone_amp {
            let now = Instant::now();
            while next_tone <= now {
                next_tone += Duration::from_millis(10);
                let mut frame = [0_i16; FRAME];
                for s in frame.iter_mut() {
                    *s = dsp::f32_to_i16(amp * st.tone_phase.sin());
                    st.tone_phase = (st.tone_phase + 2.0 * std::f32::consts::PI * 440.0 / RATE as f32)
                        % (2.0 * std::f32::consts::PI);
                }
                send_frame(&mut st, &mut frame, &pcm_tx, false);
            }
        }
        if let Some(path) = &diag_path
            && Instant::now() >= next_diag
        {
            next_diag = Instant::now() + Duration::from_millis(500);
            write_diag(path, &st, &mixer);
        }
    }
    drop(st.input.take());
    drop(st.output.take());
}

fn configure_gate(st: &mut EngineState) {
    st.gate.enabled = st.settings.vad_enabled;
    st.gate.auto = st.settings.vad_auto;
    st.gate.set_slider(st.settings.vad_threshold);
}

fn find_device(devices: impl Iterator<Item = Device>, requested: Option<&str>) -> Option<Device> {
    let devices: Vec<Device> = devices.collect();
    let names: Vec<String> = devices
        .iter()
        .map(|d| d.description().map(|desc| desc.name().to_owned()).unwrap_or_default())
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let idx = crate::match_device_index(requested, &refs)?;
    devices.into_iter().nth(idx)
}

fn rebuild_streams(st: &mut EngineState, tx: &SyncSender<Msg>, mixer: &Arc<Mutex<Mixer>>, tone: bool) {
    st.input = None;
    st.output = None;
    st.resampler = None;
    st.framer = Framer::new(FRAME);
    let host = cpal::default_host();
    if !tone {
        let device = host
            .input_devices()
            .ok()
            .and_then(|devices| find_device(devices, st.settings.input_device.as_deref()))
            .or_else(|| host.default_input_device());
        match device.map(|d| build_input(&d, tx)) {
            Some(Ok(stream)) => st.input = Some(stream),
            Some(Err(reason)) => st.stats.last_error = Some(reason),
            None => st.stats.last_error = Some("No Windows capture device"),
        }
    }
    let device = host
        .output_devices()
        .ok()
        .and_then(|devices| find_device(devices, st.settings.output_device.as_deref()))
        .or_else(|| host.default_output_device());
    match device.map(|d| build_output(&d, tx, mixer)) {
        Some(Ok(stream)) => st.output = Some(stream),
        Some(Err(reason)) => st.stats.last_error = Some(reason),
        None => st.stats.last_error = Some("No Windows playback device"),
    }
    if st.input.is_none() && st.output.is_none() {
        st.rebuild_at = Some(Instant::now() + Duration::from_secs(3));
    }
}

fn error_sink(tx: &SyncSender<Msg>, what: &'static str) -> impl FnMut(cpal::Error) + Send + 'static {
    let tx = tx.clone();
    move |err: cpal::Error| {
        use cpal::ErrorKind;
        match err.kind() {
            ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
            _ => {
                let _ = tx.try_send(Msg::StreamError(what));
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

fn input_stream<T>(device: &Device, config: StreamConfig, tx: &SyncSender<Msg>) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    let data_tx = tx.clone();
    let mut scratch: Vec<f32> = Vec::new();
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            scratch.clear();
            scratch.extend(data.iter().map(|s| (*s).to_sample::<f32>()));
            let mut mono = Vec::with_capacity(scratch.len() / channels.max(1));
            dsp::downmix_to_mono(&scratch, channels, &mut mono);
            let _ = data_tx.try_send(Msg::Capture(mono, rate));
        },
        error_sink(tx, "Windows capture device stopped"),
        None,
    )
}

fn build_output(device: &Device, tx: &SyncSender<Msg>, mixer: &Arc<Mutex<Mixer>>) -> Result<Stream, &'static str> {
    let format = device.default_output_config().map_err(|_| "Could not read the playback format")?;
    let config = format.config();
    let stream = match format.sample_format() {
        SampleFormat::I16 => output_stream::<i16>(device, config, tx, mixer),
        SampleFormat::I32 => output_stream::<i32>(device, config, tx, mixer),
        SampleFormat::F32 => output_stream::<f32>(device, config, tx, mixer),
        _ => return Err("Unsupported playback sample format"),
    }
    .map_err(|_| "Could not open the playback device")?;
    stream.play().map_err(|_| "Could not start the playback device")?;
    Ok(stream)
}

fn output_stream<T>(
    device: &Device,
    config: StreamConfig,
    tx: &SyncSender<Msg>,
    mixer: &Arc<Mutex<Mixer>>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let mut resampler = Resampler::new(RATE, config.sample_rate);
    let mut pending: Vec<f32> = Vec::new();
    let render_tx = tx.clone();
    let mixer = Arc::clone(mixer);
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            let frames = data.len() / channels;
            while pending.len() < frames {
                let frame = match mixer.lock() {
                    Ok(mut mixer) => mixer.pull_frame(),
                    Err(_) => [0.0; FRAME],
                };
                let reverse: Vec<i16> = frame.iter().map(|s| dsp::f32_to_i16(*s)).collect();
                let _ = render_tx.try_send(Msg::Render(reverse));
                resampler.process(&frame, &mut pending);
            }
            for (i, chunk) in data.chunks_exact_mut(channels).enumerate() {
                let v: T = pending[i].to_sample();
                chunk.fill(v);
            }
            pending.drain(..frames);
        },
        error_sink(tx, "Windows playback device stopped"),
        None,
    )
}

/// Resamples a capture chunk to 48 kHz and processes every completed 10 ms frame.
fn capture_chunk(st: &mut EngineState, samples: &[f32], rate: u32, pcm_tx: &mpsc::Sender<Vec<i16>>) {
    if st.resampler.as_ref().is_none_or(|(r, _)| *r != rate) {
        st.resampler = Some((rate, Resampler::new(rate, RATE)));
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
        let _ = st.apm.process_stream(frame, RATE as i32, 1);
    }
    let post = dsp::rms_i16(frame);
    if st.gate.process(post) {
        dsp::apply_gain_i16(frame, dsp::gain_from_percent(st.settings.input_volume));
    } else {
        frame.fill(0);
    }
    let sent = dsp::rms_i16(frame);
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
    let (mix_levels, mixer_stats) = match mixer.lock() {
        Ok(mut mixer) => (mixer.take_peaks(), mixer.stats()),
        Err(_) => (HashMap::new(), (0, 0, 0)),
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
        "buffered_samples": mixer_stats.1,
        "pushed_samples": mixer_stats.2,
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
