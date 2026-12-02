//! WASAPI process loopback (`PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE`) for screen-share audio.
//!
//! Mirrors the official desktop addon (`win-process-loopback`): the whole system mix is captured
//! except the audio rendered by one process tree, so the call audio this app plays (the other
//! participants' voices) never re-enters the shared audio track.

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::mpsc;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, WAVE_FORMAT_PCM, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IAgileObject, IAgileObject_Impl,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Interface, PCWSTR, implement, w};

/// Capture format requested from the process loopback device (WASAPI converts to it).
pub(super) const SAMPLE_RATE: u32 = 48_000;
pub(super) const CHANNELS: u16 = 2;

const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(8);
const WAIT_SLICE_MS: u32 = 100;

/// Oldest Windows build whose process loopback activation is expected to work.
pub(super) const MIN_PROCESS_LOOPBACK_BUILD: u32 = 19_041;

#[repr(C)]
struct OsVersionInfoW {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    csd: [u16; 128],
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
}

/// Windows build number reported by `RtlGetVersion`, or `None` if the call fails.
pub(super) fn windows_build() -> Option<u32> {
    let mut info = OsVersionInfoW {
        size: size_of::<OsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        csd: [0; 128],
    };
    // SAFETY: `info` is a correctly sized, writable OSVERSIONINFOW for the duration of the call.
    let status = unsafe { RtlGetVersion(&mut info) };
    (status >= 0).then_some(info.build)
}

/// Running capture thread; dropping it stops capture and joins the thread.
pub(super) struct Handle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts capturing everything except `exclude_pid`'s process tree.
///
/// 10 ms stereo frames are pushed through `queue` (`SAMPLE_RATE / 100 * CHANNELS` samples each).
/// Returns once the capture client is running, or the reason it could not start.
pub(super) fn start(
    exclude_pid: u32,
    pcm: mpsc::Sender<Vec<i16>>,
    errors: mpsc::Sender<&'static str>,
) -> Result<Handle, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = std_mpsc::channel::<Result<(), String>>();
    let thread_stop = stop.clone();
    let thread = std::thread::Builder::new()
        .name("fluxer-screen-audio-loopback".to_owned())
        .spawn(move || run(exclude_pid, pcm, errors, thread_stop, ready_tx))
        .map_err(|err| format!("could not spawn capture thread: {err}"))?;
    let handle = Handle { stop, thread: Some(thread) };
    match ready_rx.recv_timeout(STARTUP_TIMEOUT) {
        Ok(Ok(())) => Ok(handle),
        Ok(Err(reason)) => Err(reason),
        Err(_) => {
            // Dropping `handle` flags the thread to stop; the join happens there.
            handle.stop.store(true, Ordering::Release);
            Err("process loopback startup timed out".to_owned())
        }
    }
}

fn run(
    exclude_pid: u32,
    pcm: mpsc::Sender<Vec<i16>>,
    errors: mpsc::Sender<&'static str>,
    stop: Arc<AtomicBool>,
    ready: std_mpsc::Sender<Result<(), String>>,
) {
    // S_FALSE / RPC_E_CHANGED_MODE leave COM usable; only a success needs a matching uninitialize.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    match Session::open(exclude_pid) {
        Ok(session) => {
            let _ = ready.send(Ok(()));
            if let Err(reason) = session.pump(&pcm, &stop) {
                eprintln!("screen share audio: process loopback capture failed: {reason}");
                let _ = errors.try_send("Windows loopback capture stopped");
            }
        }
        Err(reason) => {
            let _ = ready.send(Err(reason));
        }
    }
    if initialized {
        unsafe { CoUninitialize() };
    }
}

struct EventHandle(HANDLE);

impl Drop for EventHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateEventW` and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Session {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: EventHandle,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn hr(context: &str, err: windows::core::Error) -> String {
    format!("{context} failed: hr=0x{:08x}", err.code().0 as u32)
}

impl Session {
    fn open(exclude_pid: u32) -> Result<Self, String> {
        let client = activate(exclude_pid)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(CHANNELS) * 2,
            nBlockAlign: CHANNELS * 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &format, None) }
            .map_err(|err| hr("IAudioClient::Initialize", err))?;
        let event = EventHandle(
            unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
                .map_err(|err| hr("CreateEventW", err))?,
        );
        unsafe { client.SetEventHandle(event.0) }.map_err(|err| hr("SetEventHandle", err))?;
        let capture = unsafe { client.GetService::<IAudioCaptureClient>() }
            .map_err(|err| hr("GetService(IAudioCaptureClient)", err))?;
        unsafe { client.Start() }.map_err(|err| hr("IAudioClient::Start", err))?;
        Ok(Self { client, capture, event })
    }

    fn pump(&self, pcm: &mpsc::Sender<Vec<i16>>, stop: &AtomicBool) -> Result<(), String> {
        let frame_samples = (SAMPLE_RATE / 100) as usize * usize::from(CHANNELS);
        let mut frame = Vec::with_capacity(frame_samples);
        while !stop.load(Ordering::Acquire) {
            if unsafe { WaitForSingleObject(self.event.0, WAIT_SLICE_MS) } != WAIT_OBJECT_0 {
                continue;
            }
            loop {
                let packet = unsafe { self.capture.GetNextPacketSize() }
                    .map_err(|err| hr("GetNextPacketSize", err))?;
                if packet == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0_u32;
                let mut flags = 0_u32;
                unsafe { self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }
                    .map_err(|err| hr("GetBuffer", err))?;
                let samples = frames as usize * usize::from(CHANNELS);
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
                if silent {
                    super::screen_audio::queue_pcm(&vec![0_i16; samples], frame_samples, &mut frame, pcm);
                } else {
                    // SAFETY: WASAPI returns `frames` interleaved i16 frames (the PCM16 format
                    // requested above), valid until `ReleaseBuffer`.
                    let slice = unsafe { std::slice::from_raw_parts(data.cast::<i16>(), samples) };
                    super::screen_audio::queue_pcm(slice, frame_samples, &mut frame, pcm);
                }
                unsafe { self.capture.ReleaseBuffer(frames) }
                    .map_err(|err| hr("ReleaseBuffer", err))?;
            }
        }
        Ok(())
    }
}

type ActivationResult = Result<IAudioClient, i32>;

struct SendResult(ActivationResult);

// SAFETY: the activated client is an agile COM object handed to exactly one receiving thread.
unsafe impl Send for SendResult {}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct CompletionHandler {
    tx: Mutex<std_mpsc::Sender<SendResult>>,
}

impl IAgileObject_Impl for CompletionHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for CompletionHandler_Impl {
    fn ActivateCompleted(
        &self,
        operation: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let outcome = (|| {
            let op = operation.as_ref().ok_or(0)?;
            let mut result = windows::core::HRESULT(0);
            let mut unknown: Option<windows::core::IUnknown> = None;
            unsafe { op.GetActivateResult(&mut result, &mut unknown) }.map_err(|err| err.code().0)?;
            if result.0 < 0 {
                return Err(result.0);
            }
            unknown
                .ok_or(0)?
                .cast::<IAudioClient>()
                .map_err(|err| err.code().0)
        })();
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(SendResult(outcome));
        }
        Ok(())
    }
}

fn activate(exclude_pid: u32) -> Result<IAudioClient, String> {
    let (tx, rx) = std_mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler =
        CompletionHandler { tx: Mutex::new(tx) }.into();
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: exclude_pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw mut params).cast::<u8>(),
                    },
                },
            }),
        },
    });
    let _operation = unsafe {
        ActivateAudioInterfaceAsync(
            w!("VAD\\Process_Loopback"),
            &IAudioClient::IID,
            Some(&*prop),
            &handler,
        )
    }
    .map_err(|err| hr("ActivateAudioInterfaceAsync", err))?;
    match rx.recv_timeout(ACTIVATION_TIMEOUT) {
        Ok(SendResult(Ok(client))) => Ok(client),
        Ok(SendResult(Err(code))) => Err(format!("GetActivateResult failed: hr=0x{:08x}", code as u32)),
        Err(_) => Err("process loopback activation timed out".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    fn capture_rms(exclude_pid: u32) -> (usize, f64) {
        let (pcm_tx, mut pcm) = mpsc::channel(512);
        let (error_tx, _errors) = mpsc::channel(1);
        let handle = start(exclude_pid, pcm_tx, error_tx).expect("process loopback starts");
        let started = std::time::Instant::now();
        let (mut frames, mut energy, mut samples) = (0_usize, 0.0_f64, 0_usize);
        while started.elapsed() < Duration::from_millis(1_500) {
            while let Ok(frame) = pcm.try_recv() {
                frames += 1;
                samples += frame.len();
                energy += frame.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(handle);
        (frames, if samples == 0 { 0.0 } else { (energy / samples as f64).sqrt() / 32_768.0 })
    }

    /// Manual device test (plays a 440 Hz tone through the speakers):
    /// `cargo test -- --ignored process_loopback_excludes_only_the_target_tree`.
    #[test]
    #[ignore = "needs a Windows playback device and makes sound"]
    fn process_loopback_excludes_only_the_target_tree() {
        let device = cpal::default_host().default_output_device().expect("output device");
        let config = device.default_output_config().expect("output config");
        assert_eq!(config.sample_format(), cpal::SampleFormat::F32, "test tone needs an f32 endpoint");
        let stream_config = config.config();
        let channels = usize::from(stream_config.channels);
        let rate = stream_config.sample_rate as f32;
        let mut phase = 0.0_f32;
        let stream = device
            .build_output_stream(
                stream_config,
                move |data: &mut [f32], _| {
                    for frame in data.chunks_mut(channels) {
                        phase = (phase + 440.0 / rate).fract();
                        frame.fill(0.3 * (phase * std::f32::consts::TAU).sin());
                    }
                },
                |err: cpal::Error| eprintln!("tone stream: {err}"),
                None,
            )
            .expect("tone stream");
        let mut other = std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null()).spawn().expect("dummy process");
        // Ambient system audio (other apps) before the tone starts.
        let (ambient_frames, ambient_rms) = capture_rms(other.id());
        eprintln!("ambient (tone off): frames={ambient_frames} rms={ambient_rms:.5}");
        stream.play().expect("tone plays");
        std::thread::sleep(Duration::from_millis(500));

        let (self_frames, self_rms) = capture_rms(std::process::id());
        let (other_frames, other_rms) = capture_rms(other.id());
        let _ = other.kill();
        eprintln!("excluding self: frames={self_frames} rms={self_rms:.5}; excluding other: frames={other_frames} rms={other_rms:.5}");
        assert!(self_rms <= ambient_rms + 0.002, "own tone leaked into the capture: {self_rms}");
        assert!(other_frames > 0 && other_rms > 0.05, "other apps' audio must stay captured: {other_rms}");
    }
}
