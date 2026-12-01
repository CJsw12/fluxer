//! Camera device enumeration and frame capture for `fluxer_voice_worker`.
//!
//! Uses Windows Media Foundation (`IMFSourceReader`) for real webcams and provides
//! an opt-in synthetic test camera (`FLUXER_FAKE_CAMERA=1`) for headless verification.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const FAKE_CAMERA_ID: &str = "fake-camera";
pub const FAKE_CAMERA_NAME: &str = "Fluxer Test Camera (Fake)";

/// Enumerated camera capture device returned to `fluxer_client`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CameraDeviceInfo {
    pub id: String,
    pub name: String,
}

const FAKE_CAMERA_FLAG_FILE: &str = "fake_camera.flag";

/// Returns `true` when the opt-in synthetic test camera is enabled via `FLUXER_FAKE_CAMERA=1`
/// or a `fake_camera.flag` marker file next to the worker executable.
pub fn fake_camera_enabled() -> bool {
    if std::env::var("FLUXER_FAKE_CAMERA")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(FAKE_CAMERA_FLAG_FILE)))
        .is_some_and(|path| path.is_file())
}

/// Lists available camera devices on the host, appending the synthetic test camera
/// when `FLUXER_FAKE_CAMERA=1` is set.
pub fn list_camera_devices() -> Vec<CameraDeviceInfo> {
    let mut devices = enumerate_platform_cameras();
    if fake_camera_enabled() {
        devices.push(CameraDeviceInfo {
            id: FAKE_CAMERA_ID.to_owned(),
            name: FAKE_CAMERA_NAME.to_owned(),
        });
    }
    devices
}

/// Active camera capture thread handle.
pub struct CameraCaptureHandle {
    pub stop_flag: Arc<AtomicBool>,
    pub stopped: Arc<tokio::sync::Notify>,
    pub error: Arc<Mutex<Option<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CameraCaptureHandle {
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            // Detach rather than blocking the async runtime if a driver hangs on close.
            let _ = handle;
        }
    }

    pub fn last_error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|g| g.clone())
    }
}

impl Drop for CameraCaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts capturing BGRA frames from the requested camera (or default camera when `device_id` is `None`).
pub fn start_camera_capture<F>(
    device_id: Option<String>,
    target_w: u32,
    target_h: u32,
    fps: u32,
    on_frame: F,
) -> Result<CameraCaptureHandle, String>
where
    F: FnMut(&[u8], usize, u32, u32) + Send + 'static,
{
    let target_w = (target_w & !1).clamp(16, 1920);
    let target_h = (target_h & !1).clamp(16, 1080);
    let fps = fps.clamp(5, 60);
    let requested = device_id.filter(|s| !s.trim().is_empty());

    let use_fake = match requested.as_deref() {
        Some(FAKE_CAMERA_ID) => {
            if fake_camera_enabled() {
                true
            } else {
                return Err("Test camera is disabled".to_owned());
            }
        }
        None => {
            let real = enumerate_platform_cameras();
            real.is_empty() && fake_camera_enabled()
        }
        Some(_) => false,
    };

    if use_fake {
        return Ok(spawn_fake_camera(target_w, target_h, fps, on_frame));
    }

    spawn_platform_camera(requested, target_w, target_h, fps, on_frame)
}

fn spawn_fake_camera<F>(
    width: u32,
    height: u32,
    fps: u32,
    mut on_frame: F,
) -> CameraCaptureHandle
where
    F: FnMut(&[u8], usize, u32, u32) + Send + 'static,
{
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(tokio::sync::Notify::new());
    let error = Arc::new(Mutex::new(None));
    let t_stop = Arc::clone(&stop_flag);
    let t_stopped = Arc::clone(&stopped);
    let interval = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)));
    let stride = (width as usize) * 4;

    let thread = std::thread::spawn(move || {
        let mut frame_idx = 0_u64;
        let mut buf = vec![0_u8; stride * (height as usize)];
        while !t_stop.load(Ordering::Acquire) {
            let tick = Instant::now();
            fill_fake_camera_bgra(&mut buf, width, height, frame_idx);
            on_frame(&buf, stride, width, height);
            frame_idx = frame_idx.wrapping_add(1);
            if t_stop.load(Ordering::Acquire) {
                break;
            }
            if let Some(remaining) = interval.checked_sub(tick.elapsed()) {
                std::thread::sleep(remaining);
            }
        }
        t_stopped.notify_one();
    });

    CameraCaptureHandle {
        stop_flag,
        stopped,
        error,
        thread: Some(thread),
    }
}

/// Generates an animated BGRA test pattern (moving SMPTE-style color bars + frame counter).
pub fn fill_fake_camera_bgra(buf: &mut [u8], width: u32, height: u32, frame_idx: u64) {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || buf.len() < w * h * 4 {
        return;
    }
    // 8 color bars in BGRA order.
    const BARS: [[u8; 4]; 8] = [
        [235, 235, 235, 255], // White
        [16, 235, 235, 255],  // Yellow
        [235, 235, 16, 255],  // Cyan
        [16, 235, 16, 255],   // Green
        [235, 16, 235, 255],  // Magenta
        [16, 16, 235, 255],   // Red
        [235, 16, 16, 255],   // Blue
        [24, 24, 24, 255],    // Dark gray
    ];

    let shift = ((frame_idx as usize) * 4) % w;
    let bar_band_h = (h * 3) / 4;

    for y in 0..h {
        let row_offset = y * w * 4;
        if y < bar_band_h {
            for x in 0..w {
                let sx = (x + shift) % w;
                let bar = (sx * BARS.len()) / w;
                let px = BARS[bar.min(BARS.len() - 1)];
                let at = row_offset + x * 4;
                buf[at..at + 4].copy_from_slice(&px);
            }
        } else {
            // Lower banner: dark slate with a moving bright accent sweep.
            let sweep_x = ((frame_idx as usize) * 10) % w;
            for x in 0..w {
                let dist = x.abs_diff(sweep_x);
                let px = if dist < 12 {
                    [255, 210, 88, 255] // Fluxer-like accent sweep in BGRA
                } else {
                    [36, 30, 28, 255]
                };
                let at = row_offset + x * 4;
                buf[at..at + 4].copy_from_slice(&px);
            }
        }
    }

    // Draw frame number digits in the center-lower area using a simple 3x5 bitmap font.
    let label = format!("{frame_idx:05}");
    let scale = (width / 160).clamp(2, 6) as usize;
    let glyph_w = 3 * scale;
    let glyph_h = 5 * scale;
    let gap = scale;
    let total_w = label.len() * glyph_w + label.len().saturating_sub(1) * gap;
    let start_x = w.saturating_sub(total_w) / 2;
    let start_y = bar_band_h + (h.saturating_sub(bar_band_h)).saturating_sub(glyph_h) / 2;

    for (idx, ch) in label.chars().enumerate() {
        let bits = digit_bitmap(ch);
        let gx = start_x + idx * (glyph_w + gap);
        for gy in 0..5 {
            for col in 0..3 {
                if (bits[gy] & (1 << (2 - col))) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = gx + col * scale + sx;
                            let py = start_y + gy * scale + sy;
                            if px < w && py < h {
                                let at = (py * w + px) * 4;
                                buf[at..at + 4].copy_from_slice(&[255, 255, 255, 255]);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn digit_bitmap(ch: char) -> [u8; 5] {
    match ch {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b001, 0b001, 0b001],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        _ => [0; 5],
    }
}

#[cfg(not(windows))]
fn enumerate_platform_cameras() -> Vec<CameraDeviceInfo> {
    Vec::new()
}

#[cfg(not(windows))]
fn spawn_platform_camera<F>(
    _device_id: Option<String>,
    _target_w: u32,
    _target_h: u32,
    _fps: u32,
    _on_frame: F,
) -> Result<CameraCaptureHandle, String>
where
    F: FnMut(&[u8], usize, u32, u32) + Send + 'static,
{
    Err("Camera capture is not supported on this platform yet".to_owned())
}

#[cfg(windows)]
mod win_mf {
    use super::*;
    use std::sync::mpsc as std_mpsc;
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, IMFMediaSource, IMFMediaType, IMFSourceReader, MFCreateAttributes,
        MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFShutdown,
        MFStartup, MFSTARTUP_LITE, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_MT_DEFAULT_STRIDE,
        MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION, MFMediaType_Video,
        MFVideoFormat_RGB32,
    };
    use windows::Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };

    struct ComMfGuard {
        com_uninit: bool,
        mf_started: bool,
    }

    impl ComMfGuard {
        fn init() -> Result<Self, String> {
            // SAFETY: Standard COM MTA + Media Foundation initialization on the current thread.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let com_uninit = hr.is_ok();
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
                .map_err(|e| format!("MFStartup failed: {e}"))?;
            Ok(Self {
                com_uninit,
                mf_started: true,
            })
        }
    }

    impl Drop for ComMfGuard {
        fn drop(&mut self) {
            if self.mf_started {
                // SAFETY: Paired with successful `MFStartup` on this thread.
                unsafe {
                    let _ = MFShutdown();
                }
            }
            if self.com_uninit {
                // SAFETY: Paired with successful `CoInitializeEx` on this thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    fn read_activate_string(activate: &IMFActivate, key: &windows::core::GUID) -> Option<String> {
        // SAFETY: `GetAllocatedString` allocates a CoTaskMem UTF-16 buffer freed below.
        unsafe {
            let mut ptr = windows::core::PWSTR::null();
            let mut len = 0_u32;
            if activate.GetAllocatedString(key, &mut ptr, &mut len).is_err() || ptr.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(ptr.0, len as usize);
            let value = String::from_utf16_lossy(slice);
            CoTaskMemFree(Some(ptr.0.cast()));
            if value.trim().is_empty() {
                None
            } else {
                Some(value)
            }
        }
    }

    fn enum_activates() -> Result<Vec<IMFActivate>, String> {
        // SAFETY: Standard Media Foundation device enumeration with CoTaskMem array cleanup.
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)
                .map_err(|e| format!("MFCreateAttributes failed: {e}"))?;
            let attrs = attrs.ok_or_else(|| "MFCreateAttributes returned null".to_owned())?;
            attrs
                .SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .map_err(|e| format!("SetGUID failed: {e}"))?;

            let mut raw_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0_u32;
            MFEnumDeviceSources(&attrs, &mut raw_ptr, &mut count)
                .map_err(|e| format!("MFEnumDeviceSources failed: {e}"))?;

            let mut out = Vec::with_capacity(count as usize);
            if !raw_ptr.is_null() && count > 0 {
                let slice = std::slice::from_raw_parts_mut(raw_ptr, count as usize);
                for slot in slice.iter_mut() {
                    if let Some(act) = slot.take() {
                        out.push(act);
                    }
                }
                CoTaskMemFree(Some(raw_ptr.cast()));
            }
            Ok(out)
        }
    }

    pub fn enumerate_platform_cameras() -> Vec<CameraDeviceInfo> {
        let Ok(_guard) = ComMfGuard::init() else {
            return Vec::new();
        };
        let Ok(activates) = enum_activates() else {
            return Vec::new();
        };
        let mut devices = Vec::with_capacity(activates.len());
        for (idx, act) in activates.iter().enumerate() {
            let name = read_activate_string(act, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                .unwrap_or_else(|| format!("Camera {}", idx + 1));
            let id = read_activate_string(
                act,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            )
            .unwrap_or_else(|| format!("camera-{idx}"));
            devices.push(CameraDeviceInfo { id, name });
        }
        devices
    }

    pub fn spawn_platform_camera<F>(
        device_id: Option<String>,
        _target_w: u32,
        _target_h: u32,
        fps: u32,
        mut on_frame: F,
    ) -> Result<CameraCaptureHandle, String>
    where
        F: FnMut(&[u8], usize, u32, u32) + Send + 'static,
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(tokio::sync::Notify::new());
        let error = Arc::new(Mutex::new(None));
        let t_stop = Arc::clone(&stop_flag);
        let t_stopped = Arc::clone(&stopped);
        let t_error = Arc::clone(&error);
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<(), String>>(1);
        let interval = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)));

        let thread = std::thread::spawn(move || {
            let result = run_mf_capture(
                device_id.as_deref(),
                interval,
                &t_stop,
                &init_tx,
                &mut on_frame,
            );
            if let Err(err) = result {
                let _ = init_tx.try_send(Err(err.clone()));
                if let Ok(mut guard) = t_error.lock() {
                    *guard = Some(err);
                }
            }
            t_stopped.notify_one();
        });

        match init_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(CameraCaptureHandle {
                stop_flag,
                stopped,
                error,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                stop_flag.store(true, Ordering::Release);
                Err(err)
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Release);
                Err("Timed out opening camera device".to_owned())
            }
        }
    }

    fn run_mf_capture<F>(
        device_id: Option<&str>,
        interval: Duration,
        stop_flag: &AtomicBool,
        init_tx: &std_mpsc::SyncSender<Result<(), String>>,
        on_frame: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(&[u8], usize, u32, u32),
    {
        let _guard = ComMfGuard::init()?;
        let activates = enum_activates()?;
        if activates.is_empty() {
            return Err("No camera device found".to_owned());
        }

        let selected = if let Some(req_id) = device_id {
            activates
                .iter()
                .find(|act| {
                    read_activate_string(
                        act,
                        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                    )
                    .as_deref()
                        == Some(req_id)
                })
                .or_else(|| activates.first())
        } else {
            activates.first()
        }
        .ok_or_else(|| "No camera device found".to_owned())?;

        // SAFETY: Activating the chosen video capture device and configuring an RGB32 source reader.
        let (reader, width, height, bottom_up, abs_stride): (IMFSourceReader, u32, u32, bool, usize) =
            unsafe {
                let media_source: IMFMediaSource = selected
                    .ActivateObject()
                    .map_err(|e| format!("Failed to open camera device: {e}"))?;

                let mut reader_attrs = None;
                MFCreateAttributes(&mut reader_attrs, 1)
                    .map_err(|e| format!("MFCreateAttributes failed: {e}"))?;
                let reader_attrs =
                    reader_attrs.ok_or_else(|| "MFCreateAttributes returned null".to_owned())?;
                reader_attrs
                    .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                    .map_err(|e| format!("Failed to enable video processing: {e}"))?;

                let reader =
                    MFCreateSourceReaderFromMediaSource(&media_source, &reader_attrs)
                        .map_err(|e| format!("Failed to create camera reader: {e}"))?;

                let req_type: IMFMediaType = MFCreateMediaType()
                    .map_err(|e| format!("MFCreateMediaType failed: {e}"))?;
                req_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| format!("SetGUID(major) failed: {e}"))?;
                req_type
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                    .map_err(|e| format!("SetGUID(subtype) failed: {e}"))?;
                reader
                    .SetCurrentMediaType(
                        MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                        None,
                        &req_type,
                    )
                    .map_err(|e| format!("Failed to configure RGB32 camera format: {e}"))?;

                let cur_type = reader
                    .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                    .map_err(|e| format!("GetCurrentMediaType failed: {e}"))?;
                let packed = cur_type
                    .GetUINT64(&MF_MT_FRAME_SIZE)
                    .map_err(|e| format!("Failed to read camera frame size: {e}"))?;
                let w = (packed >> 32) as u32;
                let h = (packed & 0xffff_ffff) as u32;
                if w < 2 || h < 2 {
                    return Err("Camera reported invalid frame dimensions".to_owned());
                }
                let raw_stride = cur_type
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map(|v| v as i32)
                    .unwrap_or((w * 4) as i32);
                let bottom_up = raw_stride < 0;
                let abs_stride = raw_stride.unsigned_abs().max(w * 4) as usize;
                (reader, w, h, bottom_up, abs_stride)
            };

        let _ = init_tx.try_send(Ok(()));

        let row_bytes = (width as usize) * 4;
        let mut flipped = if bottom_up {
            vec![0_u8; row_bytes * (height as usize)]
        } else {
            Vec::new()
        };

        while !stop_flag.load(Ordering::Acquire) {
            let tick = Instant::now();
            // SAFETY: Synchronous Media Foundation sample read and contiguous buffer lock.
            unsafe {
                let mut stream_flags = 0_u32;
                let mut sample = None;
                if let Err(err) = reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut stream_flags),
                    None,
                    Some(&mut sample),
                ) {
                    return Err(format!("Camera read failed: {err}"));
                }
                if (stream_flags & (MF_SOURCE_READERF_ERROR.0 as u32)) != 0
                    || (stream_flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32)) != 0
                {
                    return Err("Camera stream ended".to_owned());
                }
                if let Some(sample) = sample
                    && let Ok(buffer) = sample.ConvertToContiguousBuffer()
                {
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut cur_len = 0_u32;
                    if buffer.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() && !ptr.is_null() {
                        let data = std::slice::from_raw_parts(ptr, cur_len as usize);
                        let needed = abs_stride.saturating_mul(height as usize);
                        if data.len() >= needed {
                            if bottom_up {
                                for y in 0..(height as usize) {
                                    let src_row = (height as usize - 1 - y) * abs_stride;
                                    let dst_row = y * row_bytes;
                                    flipped[dst_row..dst_row + row_bytes]
                                        .copy_from_slice(&data[src_row..src_row + row_bytes]);
                                }
                                on_frame(&flipped, row_bytes, width, height);
                            } else {
                                on_frame(data, abs_stride, width, height);
                            }
                        }
                        let _ = buffer.Unlock();
                    }
                }
            }
            if stop_flag.load(Ordering::Acquire) {
                break;
            }
            if let Some(remaining) = interval.checked_sub(tick.elapsed()) {
                std::thread::sleep(remaining);
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
use win_mf::{enumerate_platform_cameras, spawn_platform_camera};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_camera_pattern_animates_across_frames() {
        let mut f0 = vec![0_u8; 320 * 180 * 4];
        let mut f1 = vec![0_u8; 320 * 180 * 4];
        fill_fake_camera_bgra(&mut f0, 320, 180, 0);
        fill_fake_camera_bgra(&mut f1, 320, 180, 5);
        assert_ne!(f0, f1);
        assert_eq!(f0[3], 255);
    }

    #[test]
    fn camera_device_info_roundtrips_json() {
        let info = CameraDeviceInfo {
            id: FAKE_CAMERA_ID.to_owned(),
            name: FAKE_CAMERA_NAME.to_owned(),
        };
        let raw = serde_json::to_string(&info).expect("serialize");
        let parsed: CameraDeviceInfo = serde_json::from_str(&raw).expect("deserialize");
        assert_eq!(parsed, info);
    }
}
