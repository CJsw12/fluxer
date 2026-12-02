//! WASAPI capture of the default render endpoint for a screen-share audio track.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use livekit::options::TrackPublishOptions;
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource, native::NativeAudioSource};
use tokio::sync::mpsc;

use super::process_loopback;

/// Environment variable the app sets to its own PID when it spawns the worker.
const APP_PID_ENV: &str = "FLUXER_APP_PID";

/// How screen-share audio is captured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureMode {
    /// Whole system mix except the audio rendered by this process tree (Windows process loopback).
    ExcludeProcessTree(u32),
    /// Legacy: the default render endpoint including this app's own call audio.
    DeviceLoopback,
}

/// Parses the app PID handed over by the app; zero and garbage are rejected.
fn parse_app_pid(value: Option<&str>) -> Option<u32> {
    value?.trim().parse::<u32>().ok().filter(|pid| *pid != 0)
}

/// Picks the capture mode. The excluded tree is rooted at the app (it owns the worker, which
/// plays the call audio); without a usable app PID the worker's own tree is excluded instead.
fn select_capture_mode(app_pid: Option<u32>, own_pid: u32, windows_build: Option<u32>) -> CaptureMode {
    match windows_build {
        Some(build) if build < process_loopback::MIN_PROCESS_LOOPBACK_BUILD => CaptureMode::DeviceLoopback,
        _ => CaptureMode::ExcludeProcessTree(app_pid.unwrap_or(own_pid)),
    }
}

/// Held only so dropping it stops the capture.
#[allow(dead_code)]
enum Backend {
    Device(Stream),
    Process(process_loopback::Handle),
}

pub(super) struct Capture {
    backend: Backend,
    source: NativeAudioSource,
    sid: TrackSid,
    pcm: mpsc::Receiver<Vec<i16>>,
    device_errors: mpsc::Receiver<&'static str>,
}

impl Capture {
    pub(super) async fn start(room: &Room) -> Result<Self, &'static str> {
        let (pcm_tx, pcm) = mpsc::channel(4);
        let (error_tx, device_errors) = mpsc::channel(1);
        let app_pid = parse_app_pid(std::env::var(APP_PID_ENV).ok().as_deref());
        let build = process_loopback::windows_build();
        let mode = select_capture_mode(app_pid, std::process::id(), build);
        let mut process_backend = None;
        match mode {
            CaptureMode::ExcludeProcessTree(pid) => {
                match process_loopback::start(pid, pcm_tx.clone(), error_tx.clone()) {
                    Ok(handle) => {
                        eprintln!("screen share audio: process loopback excluding pid {pid} (build {build:?})");
                        process_backend = Some(handle);
                    }
                    Err(reason) => eprintln!(
                        "screen share audio: process loopback unavailable ({reason}); \
                         falling back to the default playback device, which also carries call audio"
                    ),
                }
            }
            CaptureMode::DeviceLoopback => eprintln!(
                "screen share audio: Windows build {build:?} has no process loopback; \
                 capturing the default playback device, which also carries call audio"
            ),
        }
        let (backend, sample_rate, channels) = match process_backend {
            Some(handle) => (
                Backend::Process(handle),
                process_loopback::SAMPLE_RATE,
                u32::from(process_loopback::CHANNELS),
            ),
            None => {
                let (stream, rate, channels) = device_loopback(pcm_tx, error_tx)?;
                (Backend::Device(stream), rate, channels)
            }
        };
        let source = NativeAudioSource::new(AudioSourceOptions::default(), sample_rate, channels, 0);
        let participant = room.local_participant();
        let track = LocalAudioTrack::create_audio_track(
            "screen_share_audio", RtcAudioSource::Native(source.clone()),
        );
        let sid = participant.publish_track(LocalTrack::Audio(track), TrackPublishOptions {
            source: TrackSource::ScreenshareAudio,
            ..Default::default()
        }).await.map_err(|_| "Could not publish screen share audio")?.sid();
        if let Backend::Device(stream) = &backend && stream.play().is_err() {
            let _ = participant.unpublish_track(&sid).await;
            return Err("Could not start Windows loopback capture");
        }
        Ok(Self { backend, source, sid, pcm, device_errors })
    }

    pub(super) async fn stop(self, room: &Room) {
        drop(self.backend);
        let _ = room.local_participant().unpublish_track(&self.sid).await;
    }

    pub(super) async fn forward_until_failure(&mut self) -> &'static str {
        loop {
            tokio::select! {
                biased;
                reason = self.device_errors.recv() => return reason.unwrap_or("Windows loopback capture stopped"),
                samples = self.pcm.recv() => {
                    let Some(samples) = samples else { return "Windows loopback capture ended"; };
                    let frame = AudioFrame {
                        data: samples.into(),
                        sample_rate: self.source.sample_rate(),
                        num_channels: self.source.num_channels(),
                        samples_per_channel: self.source.sample_rate() / 100,
                    };
                    if self.source.capture_frame(&frame).await.is_err() {
                        return "Could not send screen share audio";
                    }
                }
            }
        }
    }
}

/// Opens the legacy default-render-endpoint loopback (not yet playing); returns rate and channels.
fn device_loopback(
    pcm_tx: mpsc::Sender<Vec<i16>>,
    error_tx: mpsc::Sender<&'static str>,
) -> Result<(Stream, u32, u32), &'static str> {
    let device = cpal::default_host().default_output_device().ok_or("No Windows playback device")?;
    let format = device.default_output_config().map_err(|_| "Could not read the Windows playback format")?;
    let config = format.config();
    // shortcut: capture mono/stereo render formats, add an explicit downmix for surround endpoints.
    if !matches!(config.channels, 1 | 2) || config.sample_rate < 8_000
        || config.sample_rate > 192_000 || config.sample_rate % 100 != 0
    {
        return Err("Unsupported Windows playback format for screen sharing");
    }
    let stream = match format.sample_format() {
        SampleFormat::U8 => loopback_stream::<u8>(&device, config, pcm_tx, error_tx),
        SampleFormat::I16 => loopback_stream::<i16>(&device, config, pcm_tx, error_tx),
        SampleFormat::I24 => loopback_stream::<cpal::I24>(&device, config, pcm_tx, error_tx),
        SampleFormat::I32 => loopback_stream::<i32>(&device, config, pcm_tx, error_tx),
        SampleFormat::I64 => loopback_stream::<i64>(&device, config, pcm_tx, error_tx),
        SampleFormat::F32 => loopback_stream::<f32>(&device, config, pcm_tx, error_tx),
        SampleFormat::F64 => loopback_stream::<f64>(&device, config, pcm_tx, error_tx),
        _ => return Err("Unsupported Windows playback sample format"),
    }.map_err(|_| "Could not open Windows loopback capture")?;
    Ok((stream, config.sample_rate, config.channels.into()))
}

fn loopback_stream<T>(
    device: &Device,
    config: StreamConfig,
    pcm: mpsc::Sender<Vec<i16>>,
    errors: mpsc::Sender<&'static str>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    i16: FromSample<T>,
{
    let frame_samples = (config.sample_rate / 100) as usize * usize::from(config.channels);
    let mut frame = Vec::with_capacity(frame_samples);
    device.build_input_stream(
        config,
        move |data: &[T], _| queue_pcm(data, frame_samples, &mut frame, &pcm),
        move |err: cpal::Error| match fatal_stream_error(err.kind()) {
            Some(reason) => { let _ = errors.try_send(reason); }
            // stdout carries the IPC protocol, so diagnostics go to stderr only.
            None => eprintln!("screen share audio: ignoring non-fatal capture event: {err}"),
        },
        None,
    )
}

/// Returns the user-facing stop reason for stream errors that end capture.
///
/// cpal reports glitches (`Xrun`), refused real-time priority and automatic default-device
/// rerouting through the same callback; the stream keeps running after those.
fn fatal_stream_error(kind: ErrorKind) -> Option<&'static str> {
    match kind {
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => None,
        ErrorKind::DeviceNotAvailable => Some("Windows playback device is no longer available"),
        ErrorKind::StreamInvalidated => Some("Windows playback format changed"),
        _ => Some("Windows loopback capture stopped"),
    }
}

pub(super) fn queue_pcm<T: SizedSample>(
    data: &[T],
    frame_samples: usize,
    frame: &mut Vec<i16>,
    pcm: &mpsc::Sender<Vec<i16>>,
) where
    i16: FromSample<T>,
{
    for sample in data {
        frame.push((*sample).to_sample());
        if frame.len() == frame_samples {
            if let Ok(slot) = pcm.try_reserve() {
                slot.send(std::mem::replace(frame, Vec::with_capacity(frame_samples)));
            } else {
                frame.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_pid_parsing_rejects_missing_zero_and_garbage() {
        assert_eq!(parse_app_pid(Some(" 1234 ")), Some(1234));
        for value in [None, Some(""), Some("0"), Some("abc"), Some("-5")] {
            assert_eq!(parse_app_pid(value), None, "{value:?}");
        }
    }

    #[test]
    fn capture_excludes_the_app_tree_and_falls_back_to_the_worker_tree() {
        assert_eq!(select_capture_mode(Some(10), 20, Some(22_631)), CaptureMode::ExcludeProcessTree(10));
        assert_eq!(select_capture_mode(None, 20, Some(22_631)), CaptureMode::ExcludeProcessTree(20));
        // An unreadable build still tries process loopback; activation failure falls back later.
        assert_eq!(select_capture_mode(Some(10), 20, None), CaptureMode::ExcludeProcessTree(10));
    }

    #[test]
    fn builds_without_process_loopback_use_the_device_loopback() {
        assert_eq!(select_capture_mode(Some(10), 20, Some(18_363)), CaptureMode::DeviceLoopback);
        assert_eq!(
            select_capture_mode(Some(10), 20, Some(process_loopback::MIN_PROCESS_LOOPBACK_BUILD)),
            CaptureMode::ExcludeProcessTree(10),
        );
    }

    #[test]
    fn glitches_priority_and_reroutes_keep_capturing() {
        for kind in [ErrorKind::Xrun, ErrorKind::RealtimeDenied, ErrorKind::DeviceChanged] {
            assert_eq!(fatal_stream_error(kind), None, "{kind:?}");
        }
    }

    #[test]
    fn device_loss_and_backend_failures_stop_capture() {
        assert_eq!(
            fatal_stream_error(ErrorKind::DeviceNotAvailable),
            Some("Windows playback device is no longer available"),
        );
        assert_eq!(fatal_stream_error(ErrorKind::StreamInvalidated), Some("Windows playback format changed"));
        for kind in [ErrorKind::BackendError, ErrorKind::DeviceBusy, ErrorKind::ResourceExhausted, ErrorKind::Other] {
            assert_eq!(fatal_stream_error(kind), Some("Windows loopback capture stopped"), "{kind:?}");
        }
    }

    #[test]
    fn pcm_packets_span_callbacks_and_drop_whole_frames_under_backpressure() {
        let (tx, mut rx) = mpsc::channel(1);
        let mut pending = Vec::new();
        queue_pcm(&[1_i16, 2], 4, &mut pending, &tx);
        assert!(rx.try_recv().is_err());
        queue_pcm(&[3_i16, 4, 5, 6, 7, 8, 9], 4, &mut pending, &tx);
        assert_eq!(rx.try_recv().unwrap(), [1, 2, 3, 4]);
        assert_eq!(pending, [9]);
        assert!(rx.try_recv().is_err());
    }
}
