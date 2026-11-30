//! Real input level for the Settings -> Voice & Video "Test Microphone" meter.
//!
//! Captures the selected (or default) input device with `cpal` on a short-lived thread while the test
//! runs and publishes a smoothed 0..1000 level. Nothing is recorded or sent: the samples are only
//! reduced to a level in the callback. The thread ends when the [`MicMeter`] is dropped.

#![cfg_attr(test, allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use gpui_kit::Context;

use crate::client_view::ClientView;

/// Repaint interval of the meter while the test runs.
const REFRESH: Duration = Duration::from_millis(60);
/// Level (per mille) the meter treats as full scale: -60 dBFS maps to 0 and 0 dBFS to 1000.
const FLOOR_DB: f32 = -60.0;

#[derive(Debug)]
pub(crate) struct MicMeter {
    level: Arc<AtomicU32>,
    /// Input callbacks seen so far: proves the device is delivering audio even when the room is silent.
    callbacks: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
}

impl MicMeter {
    /// Starts capturing `device` (by name; `None` or an unknown name falls back to the default input).
    pub(crate) fn start(device: Option<String>) -> Self {
        let meter = Self {
            level: Arc::new(AtomicU32::new(0)),
            callbacks: Arc::new(AtomicU32::new(0)),
            stop: Arc::new(AtomicBool::new(false)),
            error: Arc::new(Mutex::new(None)),
        };
        let (level, callbacks, stop, error) = (meter.level.clone(), meter.callbacks.clone(), meter.stop.clone(), meter.error.clone());
        let spawned = std::thread::Builder::new().name("fluxer-mic-meter".to_owned()).spawn(move || {
            if let Err(message) = capture(device.as_deref(), &level, &callbacks, &stop) {
                tracing::warn!(%message, "microphone test could not capture");
                *error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(message);
            }
        });
        if let Err(err) = spawned {
            *meter.error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(err.to_string());
        }
        meter
    }

    /// Smoothed input level, 0.0..=1.0.
    pub(crate) fn level(&self) -> f32 {
        self.level.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub(crate) fn callbacks(&self) -> u32 {
        self.callbacks.load(Ordering::Relaxed)
    }

    /// Why capturing is not running (no device, permission denied, unsupported format).
    pub(crate) fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

impl Drop for MicMeter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn capture(name: Option<&str>, level: &Arc<AtomicU32>, callbacks: &Arc<AtomicU32>, stop: &Arc<AtomicBool>) -> Result<(), String> {
    let host = cpal::default_host();
    let named = name.and_then(|wanted| {
        host.input_devices().ok()?.find(|d| d.description().is_ok_and(|desc| desc.name() == wanted))
    });
    let device = named.or_else(|| host.default_input_device()).ok_or("No input device")?;
    let format = device.default_input_config().map_err(|err| format!("Could not read the input format: {err}"))?;
    let config = format.config();
    let stream = match format.sample_format() {
        SampleFormat::U8 => stream::<u8>(&device, config, level, callbacks),
        SampleFormat::I16 => stream::<i16>(&device, config, level, callbacks),
        SampleFormat::I32 => stream::<i32>(&device, config, level, callbacks),
        SampleFormat::F32 => stream::<f32>(&device, config, level, callbacks),
        SampleFormat::F64 => stream::<f64>(&device, config, level, callbacks),
        other => return Err(format!("Unsupported input format {other:?}")),
    }?;
    stream.play().map_err(|err| format!("Could not start the input stream: {err}"))?;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(40));
    }
    drop(stream);
    level.store(0, Ordering::Relaxed);
    Ok(())
}

fn stream<T>(device: &cpal::Device, config: StreamConfig, level: &Arc<AtomicU32>, callbacks: &Arc<AtomicU32>) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let (level, callbacks) = (level.clone(), callbacks.clone());
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                callbacks.fetch_add(1, Ordering::Relaxed);
                if data.is_empty() {
                    return;
                }
                let sum: f32 = data
                    .iter()
                    .map(|s| {
                        let v: f32 = (*s).to_sample();
                        v * v
                    })
                    .sum();
                let now = level_from_rms((sum / data.len() as f32).sqrt());
                let old = level.load(Ordering::Relaxed);
                // Fast attack, slow release so the bar is readable.
                let next = if now >= old { now } else { old - (old - now).div_ceil(6) };
                level.store(next, Ordering::Relaxed);
            },
            |err| tracing::debug!(%err, "microphone test stream error"),
            None,
        )
        .map_err(|err| format!("Could not open the input device: {err}"))
}

/// RMS (0..1 full scale) to the meter's per-mille level on a dB scale.
fn level_from_rms(rms: f32) -> u32 {
    if rms <= 0.0 {
        return 0;
    }
    let db = 20.0 * rms.log10();
    (((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0) * 1000.0).round() as u32
}

impl ClientView {
    /// Starts or stops the microphone test (the Settings button). The meter only runs while the settings
    /// modal is open: a poll task repaints it and stops the capture when the modal or the test ends.
    pub(crate) fn toggle_mic_test(&mut self, cx: &mut Context<Self>) {
        self.mic_test_active = !self.mic_test_active;
        if !self.mic_test_active {
            self.stop_mic_test();
            cx.notify();
            return;
        }
        self.start_mic_capture(cx);
        cx.notify();
    }

    /// The capture is only needed while Settings is open and the mic test runs or the voice tab shows the
    /// manual-sensitivity level meter.
    fn mic_capture_wanted(&self) -> bool {
        use crate::ui::overlay::Overlay;
        match &self.overlay {
            Overlay::Settings(modal) => {
                self.mic_test_active
                    || (modal.active_tab == crate::ui::settings::SettingsTab::VoiceVideo
                        && !self.prefs.data.voice_vad_auto_threshold)
            }
            _ => false,
        }
    }

    /// Called every render: starts the level capture for the manual-sensitivity meter while the voice tab is
    /// visible and releases it again as soon as nothing needs it (the poll task also stops it on close).
    pub(crate) fn sync_vad_meter(&mut self, cx: &mut Context<Self>) {
        if self.mic_test_active {
            return;
        }
        let wanted = self.mic_capture_wanted();
        if wanted && self.mic_meter.is_none() {
            self.start_mic_capture(cx);
        } else if !wanted && self.mic_meter.is_some() {
            self.stop_mic_test();
        }
    }

    fn start_mic_capture(&mut self, cx: &mut Context<Self>) {
        #[cfg(not(test))]
        {
            self.mic_meter = Some(MicMeter::start(self.prefs.data.voice_input_device.clone()));
            self._mic_meter_task = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(REFRESH).await;
                    let keep = this
                        .update(cx, |view, cx| {
                            let keep = view.mic_capture_wanted();
                            if !keep {
                                view.mic_test_active = false;
                                view.stop_mic_test();
                            }
                            cx.notify();
                            keep
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            }));
        }
        #[cfg(test)]
        let _ = cx;
    }

    pub(crate) fn stop_mic_test(&mut self) {
        self.mic_meter = None;
        self._mic_meter_task = None;
    }

    /// Meter fill (0..1) for the Settings voice tab: the captured input level while the test runs.
    pub(crate) fn mic_meter_level(&self) -> f32 {
        self.mic_meter.as_ref().map_or(0.0, MicMeter::level)
    }

    pub(crate) fn mic_meter_error(&self) -> Option<String> {
        self.mic_meter.as_ref().and_then(MicMeter::error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_follows_a_db_scale() {
        assert_eq!(level_from_rms(0.0), 0);
        assert_eq!(level_from_rms(1.0), 1000);
        assert_eq!(level_from_rms(0.001), 0, "-60 dBFS is the floor");
        let half = level_from_rms(0.1); // -20 dBFS
        assert!((660..=670).contains(&half), "{half}");
    }
}
