//! Lightweight WASAPI loopback RMS probe for A/B speaker output comparison.
//!
//! Only started when diagnostics (`diag=<path>` / `FLUXER_NATIVE_AUDIO_DIAG_FILE`) are active so
//! normal calls incur zero overhead. Fails gracefully when loopback cannot be opened.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

pub(crate) struct LoopbackProbe {
    rms_bits: Arc<AtomicU32>,
    _stream: Option<Stream>,
    open: bool,
}

impl LoopbackProbe {
    pub(crate) fn start() -> Self {
        let rms_bits = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let stream = open_default_loopback(&rms_bits).ok();
        let open = stream.is_some();
        Self { rms_bits, _stream: stream, open }
    }

    pub(crate) fn rms(&self) -> f32 {
        f32::from_bits(self.rms_bits.load(Ordering::Relaxed))
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }
}

/// Periodic diagnostics writer for the PlatformAudio path (only runs when diag is configured).
pub(crate) struct PlatformDiag {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PlatformDiag {
    pub(crate) fn start_if_configured() -> Option<Self> {
        let path = super::diag_path()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("fluxer-platform-diag".into())
            .spawn(move || {
                let probe = LoopbackProbe::start();
                while !stop_flag.load(Ordering::Relaxed) {
                    let json = serde_json::json!({
                        "engine": "platform",
                        "out_rms": probe.rms(),
                        "loopback_open": probe.is_open(),
                    });
                    let _ = std::fs::write(&path, json.to_string());
                    std::thread::sleep(Duration::from_millis(500));
                }
            })
            .ok();
        Some(Self { stop, thread })
    }

    pub(crate) fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn open_default_loopback(rms_bits: &Arc<AtomicU32>) -> Result<Stream, &'static str> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("No default playback device")?;
    let format = device.default_output_config().map_err(|_| "No default playback format")?;
    let config = format.config();
    let stream = match format.sample_format() {
        SampleFormat::I16 => build_loopback::<i16>(&device, config, rms_bits),
        SampleFormat::I32 => build_loopback::<i32>(&device, config, rms_bits),
        SampleFormat::F32 => build_loopback::<f32>(&device, config, rms_bits),
        _ => return Err("Unsupported loopback sample format"),
    }
    .map_err(|_| "Could not open loopback stream")?;
    stream.play().map_err(|_| "Could not start loopback stream")?;
    Ok(stream)
}

fn build_loopback<T>(
    device: &Device,
    config: StreamConfig,
    rms_bits: &Arc<AtomicU32>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let rms_bits = Arc::clone(rms_bits);
    let mut smoothed = 0.0_f32;
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            if data.is_empty() {
                return;
            }
            let sum: f64 = data
                .iter()
                .map(|s| {
                    let v = f64::from((*s).to_sample::<f32>());
                    v * v
                })
                .sum();
            let rms = (sum / data.len() as f64).sqrt() as f32;
            smoothed += (rms - smoothed) * 0.25;
            rms_bits.store(smoothed.to_bits(), Ordering::Relaxed);
        },
        |_err| {},
        None,
    )
}
