//! Windows output volume for the voice worker process.
//!
//! The LiveKit SDK plays remote audio through the platform audio device module and exposes no
//! volume API, so the worker scales its own audio sessions with the Windows per-application
//! session volume (`ISimpleAudioVolume`). The scale is capped at 100% because a session volume
//! cannot amplify.

use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::Interface;

/// Result of one pass over the playback sessions owned by this process.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct OutputVolumeReport {
    /// Number of this process's playback sessions that received the volume.
    pub(super) sessions: u32,
    /// Highest post-volume session peak (0.0..=1.0) read right after applying.
    pub(super) peak: f32,
}

/// Maps the 0..=200 UI percentage to a session volume scalar (capped at unity gain).
pub(super) fn session_scalar(output_volume: u16) -> f32 {
    f32::from(output_volume.min(100)) / 100.0
}

/// Applies `output_volume` to every active playback session of this process.
pub(super) fn apply_output_volume(output_volume: u16) -> OutputVolumeReport {
    let scalar = session_scalar(output_volume);
    // S_FALSE (already initialized) and RPC_E_CHANGED_MODE both leave COM usable on this thread;
    // only a successful initialization needs a matching uninitialize.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let report = unsafe { apply_on_all_endpoints(scalar) }.unwrap_or_default();
    if initialized {
        unsafe { CoUninitialize() };
    }
    report
}

unsafe fn apply_on_all_endpoints(scalar: f32) -> windows::core::Result<OutputVolumeReport> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let own_pid = std::process::id();
        let mut report = OutputVolumeReport::default();
        for index in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(index) else { continue };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for session_index in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(session_index) else { continue };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else { continue };
                if control2.GetProcessId().ok() != Some(own_pid) {
                    continue;
                }
                let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { continue };
                if volume.SetMasterVolume(scalar, std::ptr::null()).is_err() {
                    continue;
                }
                report.sessions += 1;
                if let Ok(meter) = control.cast::<IAudioMeterInformation>() {
                    report.peak = report.peak.max(meter.GetPeakValue().unwrap_or(0.0));
                }
            }
        }
        Ok(report)
    }
}

/// One playback session as seen by the Windows audio engine (read-only audit for measurements).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SessionAudit {
    pub(super) pid: u32,
    pub(super) volume: f32,
    pub(super) peak: f32,
}

/// Lists every active playback session with its session volume and current peak so that a second
/// process can verify what the running worker applied (`fluxer_voice_worker --audit-sessions`).
pub(super) fn audit_sessions() -> (Vec<SessionAudit>, Vec<f32>) {
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let audits = unsafe { audit_all_endpoints() }.unwrap_or_default();
    if initialized {
        unsafe { CoUninitialize() };
    }
    audits
}

/// Sessions plus each endpoint's post-mix peak (the endpoint meter includes session volumes).
unsafe fn audit_all_endpoints() -> windows::core::Result<(Vec<SessionAudit>, Vec<f32>)> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let mut audits = Vec::new();
        let mut endpoint_peaks = Vec::new();
        for index in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(index) else { continue };
            if let Ok(meter) = device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) {
                endpoint_peaks.push(meter.GetPeakValue().unwrap_or(-1.0));
            }
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for session_index in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(session_index) else { continue };
                let (Ok(control2), Ok(volume), Ok(meter)) = (
                    control.cast::<IAudioSessionControl2>(),
                    control.cast::<ISimpleAudioVolume>(),
                    control.cast::<IAudioMeterInformation>(),
                ) else {
                    continue;
                };
                audits.push(SessionAudit {
                    pid: control2.GetProcessId().unwrap_or(0),
                    volume: volume.GetMasterVolume().unwrap_or(-1.0),
                    peak: meter.GetPeakValue().unwrap_or(-1.0),
                });
            }
        }
        Ok((audits, endpoint_peaks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_scalar_follows_percent_and_caps_at_unity() {
        assert_eq!(session_scalar(0), 0.0);
        assert_eq!(session_scalar(50), 0.5);
        assert_eq!(session_scalar(100), 1.0);
        assert_eq!(session_scalar(200), 1.0);
    }
}
