//! Isolated LiveKit voice worker process communicating over private stdio JSON-lines IPC.

use std::collections::HashSet;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::StreamExt as _;
use livekit::options::{
    DegradationPreference, TrackPublishOptions, VideoCodec, VideoEncoderBackend, VideoEncoding,
};
use livekit::prelude::*;
use livekit::webrtc::desktop_capturer::{
    CaptureError, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
};
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::video_frame::{EncodedVideoFrame, I420Buffer, VideoFormatType, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::{NativeVideoStream, NativeVideoStreamOptions};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use url::Url;

#[cfg(windows)]
mod audio_engine;
mod camera;
mod capture_pacing;
#[cfg(windows)]
mod dxgi_capture;
#[cfg(windows)]
mod hw_encode;
#[cfg(windows)]
mod process_loopback;
mod screen_audio;
#[cfg(windows)]
mod win_volume;
#[cfg(windows)]
mod window_icon;

use camera::CameraDeviceInfo;

const MAX_VIDEO_WIDTH: u32 = 1920;
const MAX_VIDEO_HEIGHT: u32 = 1080;
const MAX_SCREEN_PREVIEW_WIDTH: u32 = 1280;
const MAX_SCREEN_PREVIEW_HEIGHT: u32 = 720;
const MAX_CAMERA_PREVIEW_WIDTH: u32 = 640;
const MAX_CAMERA_PREVIEW_HEIGHT: u32 = 360;
const VIDEO_FRAME_MIN_INTERVAL: Duration = Duration::from_millis(16);
const LOCAL_PREVIEW_INTERVAL: Duration = Duration::from_millis(80);
/// The self screen preview is RGBA over the stdout pipe and the app repaints for each one, so it
/// runs at 5 fps; the encoded stream itself is not affected. 720p keeps text readable in the
/// focused viewer and gives the uploaded stream preview enough detail to downscale cleanly.
const SCREEN_PREVIEW_INTERVAL: Duration = Duration::from_millis(200);
const MAX_WORKER_COMMAND_LINE_BYTES: usize = 128 * 1024;

fn default_vad_threshold() -> u8 {
    50
}

fn default_true() -> bool {
    true
}

/// Enumerated desktop/window capture source returned to `fluxer_client`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ScreenSourceInfo {
    id: u64,
    kind: String,
    title: String,
    display_id: i64,
}

/// Active speaker audio-level entry forwarded from LiveKit `ActiveSpeakersChanged`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct SpeakerInfo {
    participant_identity: String,
    audio_level: f32,
}

/// Official ring rule: a participant shows as speaking when LiveKit's active speakers list contains it
/// OR the local audio-level meter does (`isVoiceEngineV2AppParticipantSpeaking`). Meter-only entries
/// carry a nominal level; the app only uses the level to refresh the ring.
fn merge_speakers(livekit: &[SpeakerInfo], local_identity: Option<&str>, local_speaking: bool, remote: &[String]) -> Vec<SpeakerInfo> {
    let mut merged = livekit.to_vec();
    let mut add = |user_id: &str, identity: &str| {
        if !merged.iter().any(|s| participant_user_id(&s.participant_identity) == user_id) {
            merged.push(SpeakerInfo { participant_identity: identity.to_owned(), audio_level: 0.5 });
        }
    };
    if local_speaking && let Some(identity) = local_identity {
        add(participant_user_id(identity), identity);
    }
    for user_id in remote {
        add(user_id, user_id);
    }
    merged
}

/// Sorted user ids of a speaker list, used to emit only when the speaking set changes.
fn speaker_user_ids(speakers: &[SpeakerInfo]) -> Vec<String> {
    let mut ids: Vec<String> = speakers.iter().map(|s| participant_user_id(&s.participant_identity).to_owned()).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Commands received from `fluxer_client` over private stdin.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WorkerCommand {
    Connect {
        endpoint: String,
        token: String,
        connection_id: String,
        #[serde(default = "default_true")]
        initial_mic_muted: bool,
        #[serde(default)]
        initial_playback_muted: bool,
    },
    SetMicMuted {
        muted: bool,
    },
    SetPlaybackMuted {
        muted: bool,
    },
    ListScreenSources,
    ListCameras,
    SetCamera {
        active: bool,
        #[serde(default)]
        device_id: Option<String>,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        fps: Option<u32>,
        #[serde(default)]
        codec: Option<String>,
        #[serde(default)]
        max_bitrate: Option<u64>,
    },
    SetScreenShare {
        active: bool,
        with_audio: bool,
        #[serde(default)]
        source_id: Option<u64>,
        #[serde(default)]
        source_kind: Option<String>,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        fps: Option<u32>,
        #[serde(default)]
        codec: Option<String>,
        #[serde(default)]
        max_bitrate: Option<u64>,
        /// Advanced > Encoder path: `auto` | `hardware` | `software`.
        #[serde(default)]
        video_encoder: Option<String>,
        /// Advanced > SVC mode as an RTP scalability mode (`L1T1`, `L1T3`); `None` keeps the SDK default.
        #[serde(default)]
        scalability_mode: Option<String>,
        /// Advanced > Content hint: `motion` | `detail` | `text`; `None` keeps the SDK default.
        #[serde(default)]
        content_hint: Option<String>,
    },
    SetAudioSettings {
        input_device: Option<String>,
        output_device: Option<String>,
        input_volume: u16,
        output_volume: u16,
        /// Voice-activity gate on (transmit mode is voice activity). Native engine only.
        #[serde(default)]
        vad_enabled: bool,
        /// Auto threshold from the tracked noise floor instead of `vad_threshold`.
        #[serde(default = "default_true")]
        vad_auto: bool,
        /// Official threshold slider, 0..=100.
        #[serde(default = "default_vad_threshold")]
        vad_threshold: u8,
    },
    /// Per-user playback volume (0..=200). Native engine only.
    SetParticipantVolume {
        user_id: String,
        volume: u16,
    },
    SetParticipantPlaybackMuted {
        user_id: String,
        muted: bool,
    },
    SetWatchedVideoTrack {
        track_sid: Option<String>,
    },
    SetWatchedVideoTracks {
        track_sids: Vec<String>,
    },
    Close,
}

impl fmt::Debug for WorkerCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect {
                connection_id,
                initial_mic_muted,
                initial_playback_muted,
                ..
            } => f
                .debug_struct("Connect")
                .field("endpoint", &"<redacted>")
                .field("token", &"<redacted>")
                .field("connection_id", connection_id)
                .field("initial_mic_muted", initial_mic_muted)
                .field("initial_playback_muted", initial_playback_muted)
                .finish(),
            Self::SetMicMuted { muted } => {
                f.debug_struct("SetMicMuted").field("muted", muted).finish()
            }
            Self::SetPlaybackMuted { muted } => f
                .debug_struct("SetPlaybackMuted")
                .field("muted", muted)
                .finish(),
            Self::ListScreenSources => f.write_str("ListScreenSources"),
            Self::ListCameras => f.write_str("ListCameras"),
            Self::SetCamera {
                active,
                device_id,
                width,
                height,
                fps,
                codec,
                max_bitrate,
            } => f
                .debug_struct("SetCamera")
                .field("active", active)
                .field("device_id", device_id)
                .field("width", width)
                .field("height", height)
                .field("fps", fps)
                .field("codec", codec)
                .field("max_bitrate", max_bitrate)
                .finish(),
            Self::SetScreenShare {
                active,
                with_audio,
                source_id,
                source_kind,
                width,
                height,
                fps,
                codec,
                max_bitrate,
                video_encoder,
                scalability_mode,
                content_hint,
            } => f
                .debug_struct("SetScreenShare")
                .field("active", active)
                .field("with_audio", with_audio)
                .field("source_id", source_id)
                .field("source_kind", source_kind)
                .field("width", width)
                .field("height", height)
                .field("fps", fps)
                .field("codec", codec)
                .field("max_bitrate", max_bitrate)
                .field("video_encoder", video_encoder)
                .field("scalability_mode", scalability_mode)
                .field("content_hint", content_hint)
                .finish(),
            Self::SetAudioSettings {
                input_device,
                output_device,
                input_volume,
                output_volume,
                vad_enabled,
                vad_auto,
                vad_threshold,
            } => f
                .debug_struct("SetAudioSettings")
                .field("input_device", input_device)
                .field("output_device", output_device)
                .field("input_volume", input_volume)
                .field("output_volume", output_volume)
                .field("vad_enabled", vad_enabled)
                .field("vad_auto", vad_auto)
                .field("vad_threshold", vad_threshold)
                .finish(),
            Self::SetParticipantVolume { user_id, volume } => f
                .debug_struct("SetParticipantVolume")
                .field("user_id", user_id)
                .field("volume", volume)
                .finish(),
            Self::SetParticipantPlaybackMuted { user_id, muted } => f
                .debug_struct("SetParticipantPlaybackMuted")
                .field("user_id", user_id)
                .field("muted", muted)
                .finish(),
            Self::SetWatchedVideoTrack { track_sid } => f
                .debug_struct("SetWatchedVideoTrack")
                .field("track_sid", track_sid)
                .finish(),
            Self::SetWatchedVideoTracks { track_sids } => f
                .debug_struct("SetWatchedVideoTracks")
                .field("track_sids", track_sids)
                .finish(),
            Self::Close => f.write_str("Close"),
        }
    }
}

/// Events emitted to `fluxer_client` over private stdout.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WorkerEvent {
    Connected,
    Error { message: String },
    ScreenShareAudio { request: u64, active: bool, error: Option<String> },
    Disconnected { reason: String },
    ScreenSources {
        sources: Vec<ScreenSourceInfo>,
    },
    CameraDevices {
        devices: Vec<CameraDeviceInfo>,
    },
    CameraState {
        request: u64,
        active: bool,
        error: Option<String>,
    },
    ScreenSourceThumbnail {
        id: u64,
        kind: String,
        width: u32,
        height: u32,
        rgba_b64: String,
    },
    ActiveSpeakers {
        speakers: Vec<SpeakerInfo>,
    },
    TrackPublished {
        participant_identity: String,
        participant_sid: String,
        track_sid: String,
        source: String,
    },
    TrackUnpublished {
        participant_identity: String,
        participant_sid: String,
        track_sid: String,
        source: String,
    },
    TrackSubscribed {
        participant_identity: String,
        participant_sid: String,
        track_sid: String,
        source: String,
    },
    TrackUnsubscribed {
        participant_identity: String,
        participant_sid: String,
        track_sid: String,
        source: String,
    },
    VideoFrame {
        track_sid: String,
        width: u32,
        height: u32,
        rgba_b64: String,
    },
}

fn compute_scaled_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 || max_w == 0 || max_h == 0 {
        return None;
    }
    if src_w <= max_w && src_h <= max_h {
        return Some((src_w, src_h));
    }
    let scale = (max_w as f64 / src_w as f64).min(max_h as f64 / src_h as f64);
    let dst_w = ((src_w as f64 * scale).round() as u32).clamp(1, max_w);
    let dst_h = ((src_h as f64 * scale).round() as u32).clamp(1, max_h);
    Some((dst_w, dst_h))
}

const MAX_WATCHED_VIDEO_TRACKS: usize = 6;

fn abort_all_video_tasks(active_video_tasks: &mut std::collections::HashMap<String, tokio::task::JoinHandle<()>>) {
    for (_, handle) in active_video_tasks.drain() {
        handle.abort();
    }
}

fn abort_video_task_sid(
    active_video_tasks: &mut std::collections::HashMap<String, tokio::task::JoinHandle<()>>,
    track_sid: &str,
) {
    if let Some(handle) = active_video_tasks.remove(track_sid) {
        handle.abort();
    }
}

struct ActiveScreenShare {
    video_options: WorkerCommand,
    pub_sid: TrackSid,
    preview_request: Arc<AtomicU64>,
    stop_flag: Arc<AtomicBool>,
    stopped: Arc<tokio::sync::Notify>,
    capture_thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(windows)]
    audio: Option<screen_audio::Capture>,
}

struct ActiveCamera {
    pub_sid: TrackSid,
    request: u64,
    capture: camera::CameraCaptureHandle,
}

async fn stop_camera(active_camera: &mut Option<ActiveCamera>, room: &Room) {
    if let Some(mut cam) = active_camera.take() {
        cam.capture.stop();
        let _ = room.local_participant().unpublish_track(&cam.pub_sid).await;
    }
}

async fn wait_for_camera_failure(cam: &mut Option<ActiveCamera>) -> String {
    let Some(cam) = cam else {
        return std::future::pending().await;
    };
    cam.capture.stopped.notified().await;
    cam.capture
        .last_error()
        .unwrap_or_else(|| "Camera capture stopped".to_owned())
}

fn scaled_preview_rgba(
    bgra: &[u8],
    stride: usize,
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    let (dst_width, dst_height) = compute_scaled_dimensions(width, height, max_width, max_height)?;
    let row_bytes = (width as usize).checked_mul(4)?;
    let end = stride
        .checked_mul(height as usize - 1)?
        .checked_add(row_bytes)?;
    if stride < row_bytes || bgra.len() < end {
        return None;
    }
    let mut rgba = vec![255_u8; (dst_width as usize) * (dst_height as usize) * 4];
    if dst_width == width && dst_height == height {
        for (y, out_row) in rgba.chunks_exact_mut(width as usize * 4).enumerate() {
            let row = &bgra[y * stride..y * stride + row_bytes];
            for (out, src) in out_row.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                out[0] = src[2];
                out[1] = src[1];
                out[2] = src[0];
            }
        }
        return Some((dst_width, dst_height, rgba));
    }
    // Area averaging (box filter) rather than nearest-neighbor sampling: downscaling a 1080p
    // desktop to a preview with nearest-neighbor aliases text into unreadable noise.
    let scale_x = f64::from(width) / f64::from(dst_width);
    let scale_y = f64::from(height) / f64::from(dst_height);
    let x_weights: Vec<Vec<(usize, f32)>> = (0..dst_width as usize)
        .map(|dx| {
            let start = dx as f64 * scale_x;
            let end = (dx + 1) as f64 * scale_x;
            let mut weights = Vec::new();
            let mut col = start.floor() as usize;
            let end_col = (end.ceil() as usize).min(width as usize);
            while col < end_col {
                let lo = start.max(col as f64);
                let hi = end.min((col + 1) as f64);
                let weight = (hi - lo).max(0.0) as f32;
                if weight > 0.0 {
                    weights.push((col, weight));
                }
                col += 1;
            }
            let total: f32 = weights.iter().map(|(_, weight)| *weight).sum();
            if total > 0.0 {
                for (_, weight) in &mut weights {
                    *weight /= total;
                }
            }
            weights
        })
        .collect();
    let mut accum = vec![[0.0_f32; 3]; dst_width as usize];
    for (dy, out_row) in rgba.chunks_exact_mut(dst_width as usize * 4).enumerate() {
        for px in accum.iter_mut() {
            *px = [0.0; 3];
        }
        let start = dy as f64 * scale_y;
        let end = (dy + 1) as f64 * scale_y;
        let mut row_idx = start.floor() as usize;
        let end_row = (end.ceil() as usize).min(height as usize);
        let mut total_y = 0.0_f32;
        while row_idx < end_row {
            let lo = start.max(row_idx as f64);
            let hi = end.min((row_idx + 1) as f64);
            let weight_y = (hi - lo).max(0.0) as f32;
            row_idx += 1;
            if weight_y <= 0.0 {
                continue;
            }
            total_y += weight_y;
            let row_start = (row_idx - 1) * stride;
            let row_slice = &bgra[row_start..row_start + row_bytes];
            for (dx, xw) in x_weights.iter().enumerate() {
                let (mut r, mut g, mut b) = (0.0_f32, 0.0_f32, 0.0_f32);
                for &(col, weight_x) in xw {
                    let at = col * 4;
                    r += f32::from(row_slice[at + 2]) * weight_x;
                    g += f32::from(row_slice[at + 1]) * weight_x;
                    b += f32::from(row_slice[at]) * weight_x;
                }
                accum[dx][0] += r * weight_y;
                accum[dx][1] += g * weight_y;
                accum[dx][2] += b * weight_y;
            }
        }
        let total_y = total_y.max(1e-6);
        for (out, px) in out_row.chunks_exact_mut(4).zip(accum.iter()) {
            out[0] = (px[0] / total_y).round().clamp(0.0, 255.0) as u8;
            out[1] = (px[1] / total_y).round().clamp(0.0, 255.0) as u8;
            out[2] = (px[2] / total_y).round().clamp(0.0, 255.0) as u8;
        }
    }
    Some((dst_width, dst_height, rgba))
}

async fn stop_screen_share(active_screen_share: &mut Option<ActiveScreenShare>, room: &Room) {
    if let Some(mut share) = active_screen_share.take() {
        capture_pacing::set_share_process_priority(false);
        share.stop_flag.store(true, Ordering::Release);
        drop(share.capture_thread.take());
        #[cfg(windows)]
        if let Some(audio) = share.audio.take() {
            audio.stop(room).await;
        }
        let _ = room.local_participant().unpublish_track(&share.pub_sid).await;
    }
}

async fn update_screen_share_audio_and_emit(
    _share: &mut ActiveScreenShare,
    with_audio: bool,
    _room: &Room,
    request: u64,
    stdout: &mut tokio::io::Stdout,
) {
    if !with_audio {
        #[cfg(windows)]
        if let Some(audio) = _share.audio.take() {
            audio.stop(_room).await;
        }
        return;
    }
    #[cfg(windows)]
    let result = if _share.audio.is_some() {
        Ok(())
    } else {
        screen_audio::Capture::start(_room).await.map(|audio| _share.audio = Some(audio))
    };
    #[cfg(not(windows))]
    let result: Result<(), &str> = Err("System audio capture is unavailable on this platform");
    emit_event(stdout, &WorkerEvent::ScreenShareAudio {
        request,
        active: result.is_ok(),
        error: result.err().map(str::to_owned),
    }).await;
}

/// libyuv names packed formats by 32-bit word order (little-endian), so the bytes in memory are
/// reversed: `VideoFormatType::ABGR` yields R, G, B, A in memory, while `RGBA` yields A, B, G, R.
/// The app's `VideoFrame` contract is RGBA bytes (it swaps R/B for GPUI's BGRA itself), so remote
/// frames must be converted with `ABGR`; using `RGBA` turned red into alpha and tinted video red.
const RGBA_MEMORY_ORDER: VideoFormatType = VideoFormatType::ABGR;

/// Converts a BGRA8888 buffer into planar I420 (YUV 4:2:0) using integer BT.601 math.
///
/// Returns `false` without panicking if dimensions are `< 2`, odd, or any buffer/stride
/// is smaller than required.
#[allow(clippy::too_many_arguments)]
fn bgra_to_i420(
    bgra: &[u8],
    stride: usize,
    width: u32,
    height: u32,
    y_plane: &mut [u8],
    y_stride: usize,
    u_plane: &mut [u8],
    u_stride: usize,
    v_plane: &mut [u8],
    v_stride: usize,
) -> bool {
    if width < 2 || height < 2 || (width & 1) != 0 || (height & 1) != 0 {
        return false;
    }
    let w = width as usize;
    let h = height as usize;
    let cw = w / 2;
    let ch = h / 2;

    let Some(min_bgra_row) = w.checked_mul(4) else {
        return false;
    };
    if stride < min_bgra_row || y_stride < w || u_stride < cw || v_stride < cw {
        return false;
    }

    let Some(req_bgra) = (h - 1).checked_mul(stride).and_then(|o| o.checked_add(min_bgra_row)) else {
        return false;
    };
    let Some(req_y) = (h - 1).checked_mul(y_stride).and_then(|o| o.checked_add(w)) else {
        return false;
    };
    let Some(req_u) = (ch - 1).checked_mul(u_stride).and_then(|o| o.checked_add(cw)) else {
        return false;
    };
    let Some(req_v) = (ch - 1).checked_mul(v_stride).and_then(|o| o.checked_add(cw)) else {
        return false;
    };

    if bgra.len() < req_bgra
        || y_plane.len() < req_y
        || u_plane.len() < req_u
        || v_plane.len() < req_v
    {
        return false;
    }

    for row in 0..h {
        let src_row = &bgra[row * stride..row * stride + min_bgra_row];
        let dst_y = &mut y_plane[row * y_stride..row * y_stride + w];
        for (px, y_out) in src_row.chunks_exact(4).zip(dst_y.iter_mut()) {
            let b = i32::from(px[0]);
            let g = i32::from(px[1]);
            let r = i32::from(px[2]);
            let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            *y_out = y.clamp(0, 255) as u8;
        }
    }

    for cy in 0..ch {
        let r0 = &bgra[(cy * 2) * stride..(cy * 2) * stride + min_bgra_row];
        let r1 = &bgra[(cy * 2 + 1) * stride..(cy * 2 + 1) * stride + min_bgra_row];
        let dst_u = &mut u_plane[cy * u_stride..cy * u_stride + cw];
        let dst_v = &mut v_plane[cy * v_stride..cy * v_stride + cw];

        for cx in 0..cw {
            let x0 = cx * 8;
            let b = (i32::from(r0[x0])
                + i32::from(r0[x0 + 4])
                + i32::from(r1[x0])
                + i32::from(r1[x0 + 4])
                + 2)
                >> 2;
            let g = (i32::from(r0[x0 + 1])
                + i32::from(r0[x0 + 5])
                + i32::from(r1[x0 + 1])
                + i32::from(r1[x0 + 5])
                + 2)
                >> 2;
            let r = (i32::from(r0[x0 + 2])
                + i32::from(r0[x0 + 6])
                + i32::from(r1[x0 + 2])
                + i32::from(r1[x0 + 6])
                + 2)
                >> 2;

            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            dst_u[cx] = u.clamp(0, 255) as u8;
            dst_v[cx] = v.clamp(0, 255) as u8;
        }
    }

    true
}

/// Converts a BGRA8888 buffer into scaled planar I420 (YUV 4:2:0) using integer BT.601 math.
/// Uses direct coordinate mapping so no intermediate BGRA allocation is required.
#[allow(clippy::too_many_arguments)]
fn bgra_to_i420_scaled(
    bgra: &[u8],
    stride: usize,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    y_plane: &mut [u8],
    y_stride: usize,
    u_plane: &mut [u8],
    u_stride: usize,
    v_plane: &mut [u8],
    v_stride: usize,
) -> bool {
    if src_w == dst_w && src_h == dst_h {
        return bgra_to_i420(
            bgra, stride, src_w, src_h, y_plane, y_stride, u_plane, u_stride, v_plane, v_stride,
        );
    }
    if src_w < 2
        || src_h < 2
        || dst_w < 2
        || dst_h < 2
        || (dst_w & 1) != 0
        || (dst_h & 1) != 0
    {
        return false;
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let cw = dw / 2;
    let ch = dh / 2;

    let Some(min_bgra_row) = sw.checked_mul(4) else {
        return false;
    };
    if stride < min_bgra_row || y_stride < dw || u_stride < cw || v_stride < cw {
        return false;
    }
    let Some(req_bgra) = (sh - 1).checked_mul(stride).and_then(|o| o.checked_add(min_bgra_row)) else {
        return false;
    };
    let Some(req_y) = (dh - 1).checked_mul(y_stride).and_then(|o| o.checked_add(dw)) else {
        return false;
    };
    let Some(req_u) = (ch - 1).checked_mul(u_stride).and_then(|o| o.checked_add(cw)) else {
        return false;
    };
    let Some(req_v) = (ch - 1).checked_mul(v_stride).and_then(|o| o.checked_add(cw)) else {
        return false;
    };
    if bgra.len() < req_bgra
        || y_plane.len() < req_y
        || u_plane.len() < req_u
        || v_plane.len() < req_v
    {
        return false;
    }

    for dy in 0..dh {
        let sy = (dy * sh) / dh;
        let src_row = &bgra[sy * stride..sy * stride + min_bgra_row];
        let dst_y = &mut y_plane[dy * y_stride..dy * y_stride + dw];
        for (dx, y_out) in dst_y.iter_mut().enumerate() {
            let sx = ((dx * sw) / dw) * 4;
            let b = i32::from(src_row[sx]);
            let g = i32::from(src_row[sx + 1]);
            let r = i32::from(src_row[sx + 2]);
            let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            *y_out = y.clamp(0, 255) as u8;
        }
    }

    for cy in 0..ch {
        let sy0 = ((cy * 2) * sh) / dh;
        let sy1 = ((cy * 2 + 1).min(dh - 1) * sh) / dh;
        let r0 = &bgra[sy0 * stride..sy0 * stride + min_bgra_row];
        let r1 = &bgra[sy1 * stride..sy1 * stride + min_bgra_row];
        let dst_u = &mut u_plane[cy * u_stride..cy * u_stride + cw];
        let dst_v = &mut v_plane[cy * v_stride..cy * v_stride + cw];

        for cx in 0..cw {
            let sx0 = (((cx * 2) * sw) / dw) * 4;
            let sx1 = ((((cx * 2 + 1).min(dw - 1)) * sw) / dw) * 4;
            let b = (i32::from(r0[sx0])
                + i32::from(r0[sx1])
                + i32::from(r1[sx0])
                + i32::from(r1[sx1])
                + 2)
                >> 2;
            let g = (i32::from(r0[sx0 + 1])
                + i32::from(r0[sx1 + 1])
                + i32::from(r1[sx0 + 1])
                + i32::from(r1[sx1 + 1])
                + 2)
                >> 2;
            let r = (i32::from(r0[sx0 + 2])
                + i32::from(r0[sx1 + 2])
                + i32::from(r1[sx0 + 2])
                + i32::from(r1[sx1 + 2])
                + 2)
                >> 2;

            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            dst_u[cx] = u.clamp(0, 255) as u8;
            dst_v[cx] = v.clamp(0, 255) as u8;
        }
    }

    true
}

/// BGRA (libyuv `ARGB`) to I420 through libyuv's SIMD converter, then a libyuv box-filter scale to
/// the target size. The scalar path above stays as the fallback for buffers libyuv would reject.
fn bgra_to_i420_libyuv(
    bgra: &[u8],
    stride: usize,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Option<I420Buffer> {
    let min_row = (src_w as usize).checked_mul(4)?;
    let required = stride.checked_mul(src_h as usize)?;
    if stride < min_row || bgra.len() < required || u32::try_from(stride).is_err() {
        return None;
    }
    let (w, h) = (i32::try_from(src_w).ok()?, i32::try_from(src_h).ok()?);
    let mut i420 = I420Buffer::new(src_w, src_h);
    let (y_stride, u_stride, v_stride) = i420.strides();
    let (y_plane, u_plane, v_plane) = i420.data_mut();
    yuv_helper::argb_to_i420(
        bgra, stride as u32, y_plane, y_stride, u_plane, u_stride, v_plane, v_stride, w, h,
    );
    if (src_w, src_h) == (dst_w, dst_h) {
        return Some(i420);
    }
    Some(i420.scale(i32::try_from(dst_w).ok()?, i32::try_from(dst_h).ok()?))
}

/// Preferred codec fallback order when the requested codec is unavailable on this host.
/// `livekit 0.10.1`'s `select_video_codec` jumps straight to VP8 (software `libvpx`) if the
/// requested codec is missing; preferring H264 -> VP9 -> VP8 matches the official app.
fn select_supported_video_codec(
    requested: VideoCodec,
    producible: &[livekit::webrtc::video_codec::VideoCodec],
) -> VideoCodec {
    let to_lk = |c: VideoCodec| -> livekit::webrtc::video_codec::VideoCodec {
        match c {
            VideoCodec::VP8 => livekit::webrtc::video_codec::VideoCodec::VP8,
            VideoCodec::H264 => livekit::webrtc::video_codec::VideoCodec::H264,
            VideoCodec::VP9 => livekit::webrtc::video_codec::VideoCodec::VP9,
            VideoCodec::AV1 => livekit::webrtc::video_codec::VideoCodec::AV1,
            VideoCodec::H265 => livekit::webrtc::video_codec::VideoCodec::H265,
        }
    };
    if producible.is_empty() || producible.contains(&to_lk(requested)) {
        return requested;
    }
    for candidate in [VideoCodec::H264, VideoCodec::VP9, VideoCodec::VP8] {
        if producible.contains(&to_lk(candidate)) {
            return candidate;
        }
    }
    VideoCodec::VP8
}

fn cached_producible_video_codecs() -> &'static [livekit::webrtc::video_codec::VideoCodec] {
    static CODECS: std::sync::OnceLock<Vec<livekit::webrtc::video_codec::VideoCodec>> =
        std::sync::OnceLock::new();
    CODECS
        .get_or_init(|| {
            let factory = livekit::webrtc::peer_connection_factory::PeerConnectionFactory::default();
            factory.video_encoder_codecs(VideoEncoderBackend::Auto)
        })
        .as_slice()
}

fn parse_video_codec(raw: Option<&str>) -> VideoCodec {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("h264") => VideoCodec::H264,
        Some("vp8") => VideoCodec::VP8,
        Some("vp9") => VideoCodec::VP9,
        Some("av1") => VideoCodec::AV1,
        Some("h265" | "hevc") => VideoCodec::H265,
        Some("auto") | None => VideoCodec::H264,
        _ => VideoCodec::H264,
    }
}

fn default_bitrate_for_resolution(width: Option<u32>, height: Option<u32>, fps: u32) -> u64 {
    let max_h = height.unwrap_or_else(|| {
        width.map_or(1080, |w| if w <= 1280 { 720 } else if w <= 1920 { 1080 } else { 1440 })
    });
    let high_fps = fps > 60;
    if max_h <= 720 {
        if high_fps { 4_000_000 } else { 3_000_000 }
    } else if max_h <= 1080 {
        if high_fps { 8_000_000 } else { 6_000_000 }
    } else if high_fps {
        12_000_000
    } else {
        10_000_000
    }
}

/// Advanced > Encoder path (`screenShareEncoderMode`): hardware/software preference, otherwise the SDK default.
fn parse_video_encoder(raw: Option<&str>) -> VideoEncoderBackend {
    match raw {
        Some("hardware") => VideoEncoderBackend::Hardware,
        Some("software") => VideoEncoderBackend::Software,
        _ => VideoEncoderBackend::Auto,
    }
}

/// Advanced > Content hint, mapped like the official `resolveScreenShareDegradationPreference`:
/// text/detail keep resolution; motion and default/auto keep the frame rate.
fn parse_content_hint(raw: Option<&str>) -> Option<DegradationPreference> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("text" | "detail") => Some(DegradationPreference::MaintainResolution),
        Some("motion" | "auto") | None => Some(DegradationPreference::MaintainFramerate),
        _ => Some(DegradationPreference::MaintainFramerate),
    }
}

/// Official `resolveScreenShareDegradationPreference`: source-resolution capture preserves
/// resolution unless the user explicitly requested motion.
fn resolve_screen_share_degradation(
    content_hint: Option<&str>,
    target_w: Option<u32>,
    target_h: Option<u32>,
) -> Option<DegradationPreference> {
    let hint = content_hint.map(|s| s.trim().to_ascii_lowercase());
    let is_source = target_w.is_none() && target_h.is_none();
    if is_source && !matches!(hint.as_deref(), Some("motion")) {
        return Some(DegradationPreference::MaintainResolution);
    }
    parse_content_hint(content_hint)
}

/// Official `resolveScreenShareLayering`: SVC `scalability_mode` only applies to AV1 and VP9.
fn resolve_scalability_mode(
    codec: VideoCodec,
    encoder: VideoEncoderBackend,
    raw: Option<&str>,
) -> Option<String> {
    if !matches!(codec, VideoCodec::AV1 | VideoCodec::VP9) {
        return None;
    }
    if let Some(mode) = raw.map(str::trim).filter(|m| !m.is_empty()) {
        return Some(mode.to_owned());
    }
    let default_mode = if encoder == VideoEncoderBackend::Hardware {
        "L1T1"
    } else {
        "L1T3"
    };
    Some(default_mode.to_owned())
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
async fn try_start_hw_screen_share(
    room: &Room,
    video_options: WorkerCommand,
    screen_share_request: u64,
    local_preview_tx: &mpsc::Sender<(u64, u32, u32, Vec<u8>)>,
    want_window: bool,
    display_index: usize,
    capturer: Option<DesktopCapturer>,
    selected_source: Option<livekit::webrtc::desktop_capturer::CaptureSource>,
    target_w: Option<u32>,
    target_h: Option<u32>,
    fps_clamped: u32,
    video_encoding: &VideoEncoding,
    requested_codec: VideoCodec,
    resolved_encoder: VideoEncoderBackend,
    resolved_degradation: Option<DegradationPreference>,
) -> Result<ActiveScreenShare, String> {
    if resolved_encoder == VideoEncoderBackend::Software {
        return Err("software encoder requested".to_owned());
    }
    // LiveKit SFU & Electron/browser viewers universally negotiate H.264. Prefer AMD/NVENC/QSV
    // hardware H.264 for PreEncoded streaming so WebRTC never falls back to a mismatched VP8 SDP.
    let candidates: Vec<hw_encode::HwCodec> = match requested_codec {
        VideoCodec::H264 | VideoCodec::H265 => vec![hw_encode::HwCodec::H264],
        VideoCodec::AV1 => vec![hw_encode::HwCodec::Av1, hw_encode::HwCodec::H264],
        VideoCodec::VP8 | VideoCodec::VP9 => return Err("codec not supported by MF HW MFT".to_owned()),
    };
    let adapter_match = if !want_window {
        dxgi_capture::find_output_adapter(display_index)
    } else {
        None
    };
    let (gpu, dxgi_out_idx, adapter_label) = match &adapter_match {
        Some((adapter, out_idx, name, w, h)) => {
            eprintln!("hw_encode: selected DXGI adapter '{name}' output {out_idx} ({w}x{h})");
            (hw_encode::GpuDevice::new_with_adapter(Some(adapter))?, *out_idx as usize, name.clone())
        }
        None => (hw_encode::GpuDevice::new()?, display_index, "default".to_owned()),
    };
    let (dxgi_opt, capturer) = if !want_window {
        // Drop any pre-created Screen DesktopCapturer before calling DXGI DuplicateOutput so
        // libwebrtc's internal duplicator never collides with our zero-copy duplicator.
        drop(capturer);
        match dxgi_capture::DxgiScreenCapturer::new(&gpu.device, dxgi_out_idx) {
            Ok(d) => {
                eprintln!(
                    "hw_encode: DXGI duplication active on '{adapter_label}' {}x{}",
                    d.width, d.height
                );
                (Some(d), None)
            }
            Err(e) => {
                eprintln!("hw_encode: DXGI duplication unavailable ({e}), falling back to DesktopCapturer GPU upload");
                let mut sopts = DesktopCapturerOptions::new(DesktopCaptureSourceType::Screen);
                sopts.set_include_cursor(true);
                (None, DesktopCapturer::new(sopts))
            }
        }
    } else {
        eprintln!("hw_encode: window source selected, using DesktopCapturer GPU upload");
        (None, capturer)
    };
    if dxgi_opt.is_none() && capturer.is_none() {
        return Err("DXGI unavailable and no DesktopCapturer provided".to_owned());
    }
    let (src_w, src_h) = if let Some(d) = &dxgi_opt {
        (d.width, d.height)
    } else {
        (target_w.unwrap_or(1920), target_h.unwrap_or(1080))
    };
    let (dst_w, dst_h) = match (target_w, target_h) {
        (Some(tw), Some(th)) => compute_scaled_dimensions(src_w, src_h, tw, th)
            .map(|(sw, sh)| ((sw & !1).max(2), (sh & !1).max(2)))
            .unwrap_or((src_w, src_h)),
        _ => (src_w, src_h),
    };
    let mut enc_opt = None;
    let mut last_err = String::new();
    for cand in candidates {
        match hw_encode::MfHardwareEncoder::new(&gpu, cand, dst_w, dst_h, fps_clamped, video_encoding.max_bitrate) {
            Ok(e) => {
                enc_opt = Some(e);
                break;
            }
            Err(err) => {
                last_err = err;
            }
        }
    }
    let mut encoder = enc_opt.ok_or_else(|| {
        if last_err.is_empty() {
            "no MF hardware encoder available".to_owned()
        } else {
            last_err
        }
    })?;
    let hw_codec = encoder.codec();
    let capture_backend = if dxgi_opt.is_some() {
        "dxgi_duplication"
    } else {
        "desktop_capturer_gpu_upload"
    };
    let source = NativeVideoSource::new_encoded(VideoResolution {
        width: dst_w,
        height: dst_h,
    });
    let track = LocalVideoTrack::create_video_track(
        "screen_share",
        RtcVideoSource::Native(source.clone()),
    );
    let publish_opts = TrackPublishOptions {
        source: TrackSource::Screenshare,
        video_encoding: Some(video_encoding.clone()),
        video_codec: hw_codec.to_video_codec(),
        video_encoder: VideoEncoderBackend::PreEncoded,
        degradation_preference: resolved_degradation,
        simulcast: false,
        ..Default::default()
    };
    let publish_json = serde_json::json!({
        "pipeline": "windows_mf_hw_preencoded",
        "capture_backend": capture_backend,
        "hw_encoder_name": encoder.name,
        "requested_codec": format!("{requested_codec:?}"),
        "codec": format!("{:?}", hw_codec.to_video_codec()),
        "encoder": "PreEncoded",
        "degradation": resolved_degradation.map(|d| format!("{d:?}")),
        "fps": fps_clamped,
        "max_bitrate": video_encoding.max_bitrate,
        "src_width": src_w,
        "src_height": src_h,
        "width": dst_w,
        "height": dst_h,
        "simulcast": false,
    });
    eprintln!("publish_opts_json: {publish_json}");
    let pub_handle = room
        .local_participant()
        .publish_track(LocalTrack::Video(track), publish_opts)
        .await
        .map_err(|e| format!("publish_track(PreEncoded) failed: {e}"))?;
    let pub_sid = pub_handle.sid();
    let preview_request = Arc::new(AtomicU64::new(screen_share_request));
    let thread_preview_request = Arc::clone(&preview_request);
    let preview_tx = local_preview_tx.clone();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop_flag = Arc::clone(&stop_flag);
    let stopped = Arc::new(tokio::sync::Notify::new());
    let thread_stopped = stopped.clone();
    let capture_interval = Duration::from_nanos(1_000_000_000 / u64::from(fps_clamped));
    capture_pacing::set_share_process_priority(true);

    let capture_thread = std::thread::spawn(move || {
        hw_encode::ensure_com_and_mf();
        capture_pacing::raise_capture_thread_priority();
        let mut clock = capture_pacing::FrameClock::new(capture_interval);
        let mut stats = capture_pacing::CaptureStats::new();
        let start_instant = Instant::now();
        let mut last_preview = None::<Instant>;
        let mut scaler_opt: Option<hw_encode::GpuColorScaler> = None;

        if let Some(mut dxgi) = dxgi_opt {
            let mut frame_idx = 0u64;
            while !thread_stop_flag.load(Ordering::Acquire) {
                let t0 = Instant::now();
                let force_key = source.take_keyframe_request() || frame_idx == 0;
                if let Some(rc) = source.take_rate_control_request() {
                    encoder.set_bitrate(rc.target_bitrate_bps);
                }
                // Non-blocking after the first frame so FrameClock owns 100% of frame pacing
                // (avoids double-waiting AcquireNextFrame(16) + FrameClock::wait_next()).
                let timeout_ms = if frame_idx == 0 { 16 } else { 0 };
                match dxgi.capture_gpu_frame(&gpu.context, timeout_ms) {
                    Ok(Some((bgra_tex, cw, ch))) => {
                        let need_new = scaler_opt
                            .as_ref()
                            .is_none_or(|s| s.dims() != (cw, ch, dst_w, dst_h));
                        if need_new {
                            scaler_opt = hw_encode::GpuColorScaler::new(
                                &gpu.device,
                                &gpu.context,
                                cw,
                                ch,
                                dst_w,
                                dst_h,
                                fps_clamped,
                            )
                            .ok();
                        }
                        if let Some(scaler) = scaler_opt.as_mut() {
                            if let Ok(nv12_tex) = scaler.convert_to_nv12(&bgra_tex) {
                                let ts_us = i64::try_from(start_instant.elapsed().as_micros())
                                    .unwrap_or(i64::MAX);
                                let conv_took = t0.elapsed();
                                let enc_start = Instant::now();
                                match encoder.encode_nv12(nv12_tex, ts_us, force_key) {
                                    Ok(units) => {
                                        for au in units {
                                            let frame = EncodedVideoFrame {
                                                codec: hw_codec.to_encoded_codec(),
                                                payload: &au.payload,
                                                timestamp_us: au.timestamp_us,
                                                frame_type: au.frame_type,
                                                resolution: VideoResolution {
                                                    width: dst_w,
                                                    height: dst_h,
                                                },
                                                frame_metadata: None,
                                            };
                                            let _ = source.capture_encoded_frame(&frame);
                                        }
                                        frame_idx = frame_idx.wrapping_add(1);
                                        if stats.enabled() {
                                            stats.record_frame(conv_took, enc_start.elapsed());
                                            stats.flush_if_due();
                                        }
                                    }
                                    Err(err) => {
                                        eprintln!("hw_encode: encode_nv12 error: {err}");
                                        stats.record_skip();
                                    }
                                }
                                let now = Instant::now();
                                if last_preview
                                    .is_none_or(|last| now.duration_since(last) >= SCREEN_PREVIEW_INTERVAL)
                                    && let Ok(slot) = preview_tx.try_reserve()
                                    && let Some((pw, ph, rgba)) = scaler.readback_preview_rgba(
                                        &gpu.device,
                                        &gpu.context,
                                        &bgra_tex,
                                        MAX_SCREEN_PREVIEW_WIDTH,
                                        MAX_SCREEN_PREVIEW_HEIGHT,
                                    )
                                {
                                    last_preview = Some(now);
                                    slot.send((
                                        thread_preview_request.load(Ordering::Acquire),
                                        pw,
                                        ph,
                                        rgba,
                                    ));
                                }
                            } else {
                                stats.record_skip();
                            }
                        } else {
                            stats.record_skip();
                        }
                    }
                    Ok(None) => {
                        stats.record_skip();
                    }
                    Err(err) => {
                        eprintln!("hw_encode: DXGI capture error: {err}");
                        stats.record_skip();
                    }
                }
                if thread_stop_flag.load(Ordering::Acquire) {
                    break;
                }
                clock.wait_next();
            }
        } else if let Some(mut capturer) = capturer {
            let cb_stop = Arc::clone(&thread_stop_flag);
            let mut encoder = encoder;
            let mut frame_idx = 0u64;
            let cb_source = source;
            let cb_gpu = gpu;
            let mut cb_stats = capture_pacing::CaptureStats::new();
            let cb_preview_tx = preview_tx;
            let cb_preview_req = thread_preview_request;
            capturer.start_capture(selected_source, move |result| match result {
                Ok(frame) => {
                    if cb_stop.load(Ordering::Acquire) {
                        return;
                    }
                    let t0 = Instant::now();
                    let raw_w = frame.width();
                    let raw_h = frame.height();
                    if raw_w <= 0 || raw_h <= 0 {
                        return;
                    }
                    let cw = (raw_w as u32) & !1;
                    let ch = (raw_h as u32) & !1;
                    if cw < 2 || ch < 2 {
                        return;
                    }
                    let need_new = scaler_opt
                        .as_ref()
                        .is_none_or(|s| s.dims() != (cw, ch, dst_w, dst_h));
                    if need_new {
                        scaler_opt = hw_encode::GpuColorScaler::new(
                            &cb_gpu.device,
                            &cb_gpu.context,
                            cw,
                            ch,
                            dst_w,
                            dst_h,
                            fps_clamped,
                        )
                        .ok();
                    }
                    let Some(scaler) = scaler_opt.as_mut() else {
                        cb_stats.record_skip();
                        return;
                    };
                    let stride = frame.stride() as usize;
                    let src_data = frame.data();
                    let bgra_tex = match scaler.upload_bgra(&cb_gpu.device, &cb_gpu.context, src_data, stride, cw, ch) {
                        Ok(t) => t,
                        Err(e) => {
                            if frame_idx == 0 {
                                eprintln!("hw_encode: upload_bgra failed: {e}");
                            }
                            cb_stats.record_skip();
                            return;
                        }
                    };
                    let nv12_tex = match scaler.convert_to_nv12(&bgra_tex) {
                        Ok(t) => t,
                        Err(e) => {
                            if frame_idx == 0 {
                                eprintln!("hw_encode: convert_to_nv12 failed: {e}");
                            }
                            cb_stats.record_skip();
                            return;
                        }
                    };
                    let conv_took = t0.elapsed();
                    let force_key = cb_source.take_keyframe_request() || frame_idx == 0;
                    if let Some(rc) = cb_source.take_rate_control_request() {
                        encoder.set_bitrate(rc.target_bitrate_bps);
                    }
                    let ts_us = i64::try_from(start_instant.elapsed().as_micros()).unwrap_or(i64::MAX);
                    let enc_start = Instant::now();
                    match encoder.encode_nv12(nv12_tex, ts_us, force_key) {
                        Ok(units) => {
                            if frame_idx == 0 {
                                eprintln!(
                                    "hw_encode: first {:?} frame encoded ({} units, {} bytes)",
                                    hw_codec,
                                    units.len(),
                                    units.first().map_or(0, |u| u.payload.len())
                                );
                            }
                            for au in units {
                                let ef = EncodedVideoFrame {
                                    codec: hw_codec.to_encoded_codec(),
                                    payload: &au.payload,
                                    timestamp_us: au.timestamp_us,
                                    frame_type: au.frame_type,
                                    resolution: VideoResolution {
                                        width: dst_w,
                                        height: dst_h,
                                    },
                                    frame_metadata: None,
                                };
                                let _ = cb_source.capture_encoded_frame(&ef);
                            }
                            frame_idx = frame_idx.wrapping_add(1);
                            if cb_stats.enabled() {
                                cb_stats.record_frame(conv_took, enc_start.elapsed());
                                cb_stats.flush_if_due();
                            }
                        }
                        Err(err) => {
                            eprintln!("hw_encode: encode_nv12(window/desktop) error: {err}");
                            cb_stats.record_skip();
                        }
                    }
                    let now = Instant::now();
                    if last_preview.is_none_or(|last| now.duration_since(last) >= SCREEN_PREVIEW_INTERVAL)
                        && let Ok(slot) = cb_preview_tx.try_reserve()
                        && let Some((pw, ph, rgba)) = scaled_preview_rgba(
                            src_data,
                            stride,
                            cw,
                            ch,
                            MAX_SCREEN_PREVIEW_WIDTH,
                            MAX_SCREEN_PREVIEW_HEIGHT,
                        )
                    {
                        last_preview = Some(now);
                        slot.send((cb_preview_req.load(Ordering::Acquire), pw, ph, rgba));
                    }
                }
                Err(CaptureError::Temporary) => cb_stats.record_skip(),
                Err(CaptureError::Permanent) => cb_stop.store(true, Ordering::Release),
            });
            while !thread_stop_flag.load(Ordering::Acquire) {
                capturer.capture_frame();
                if thread_stop_flag.load(Ordering::Acquire) {
                    break;
                }
                clock.wait_next();
            }
        }
        thread_stopped.notify_one();
    });

    Ok(ActiveScreenShare {
        video_options,
        pub_sid,
        preview_request,
        stop_flag,
        stopped,
        capture_thread: Some(capture_thread),
        audio: None,
    })
}

fn format_webrtc_stats_json(
    publisher_stats: &[livekit::webrtc::stats::RtcStats],
    subscriber_stats: &[livekit::webrtc::stats::RtcStats],
) -> String {
    use livekit::webrtc::stats::RtcStats;
    use std::collections::HashMap;

    fn collect(entries: &[RtcStats]) -> Vec<serde_json::Value> {
        let mut codecs: HashMap<&str, &str> = HashMap::new();
        for s in entries {
            if let RtcStats::Codec(c) = s {
                codecs.insert(c.rtc.id.as_str(), c.codec.mime_type.as_str());
            }
        }
        let mut out = Vec::new();
        for s in entries {
            match s {
                RtcStats::OutboundRtp(o) if o.stream.kind == "video" => {
                    out.push(serde_json::json!({
                        "dir": "outbound",
                        "ssrc": o.stream.ssrc,
                        "codec": codecs.get(o.stream.codec_id.as_str()).copied().unwrap_or(""),
                        "encoder": o.outbound.encoder_implementation,
                        "power_efficient": o.outbound.power_efficient_encoder,
                        "width": o.outbound.frame_width,
                        "height": o.outbound.frame_height,
                        "fps": o.outbound.frames_per_second,
                        "target_bitrate_bps": o.outbound.target_bitrate,
                        "bytes_sent": o.sent.bytes_sent,
                        "frames_encoded": o.outbound.frames_encoded,
                        "frames_sent": o.outbound.frames_sent,
                        "key_frames": o.outbound.key_frames_encoded,
                        "encode_time_s": o.outbound.total_encode_time,
                        "quality_limitation": format!("{:?}", o.outbound.quality_limitation_reason),
                        "scalability_mode": o.outbound.scalibility_mode,
                        "pli": o.outbound.pli_count,
                        "nack": o.outbound.nack_count,
                    }));
                }
                RtcStats::InboundRtp(i) if i.stream.kind == "video" => {
                    out.push(serde_json::json!({
                        "dir": "inbound",
                        "ssrc": i.stream.ssrc,
                        "codec": codecs.get(i.stream.codec_id.as_str()).copied().unwrap_or(""),
                        "decoder": i.inbound.decoder_implementation,
                        "power_efficient": i.inbound.power_efficient_decoder,
                        "width": i.inbound.frame_width,
                        "height": i.inbound.frame_height,
                        "fps": i.inbound.frames_per_second,
                        "bytes_received": i.inbound.bytes_received,
                        "frames_decoded": i.inbound.frames_decoded,
                        "frames_rendered": i.inbound.frames_rendered,
                        "frames_dropped": i.inbound.frames_dropped,
                        "freeze_count": i.inbound.freeze_count,
                        "freeze_duration_s": i.inbound.total_freeze_duration,
                        "decode_time_s": i.inbound.total_decode_time,
                        "pli": i.inbound.pli_count,
                        "nack": i.inbound.nack_count,
                    }));
                }
                _ => {}
            }
        }
        out
    }

    let payload = serde_json::json!({
        "publisher": collect(publisher_stats),
        "subscriber": collect(subscriber_stats),
    });
    payload.to_string()
}

fn resolve_screen_share_encoding(
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    max_bitrate: Option<u64>,
) -> (u32, VideoEncoding) {
    let fps_clamped = fps.unwrap_or(30).clamp(5, 120);
    let bitrate = max_bitrate
        .filter(|&b| b >= 100_000)
        .unwrap_or_else(|| default_bitrate_for_resolution(width, height, fps_clamped));
    (
        fps_clamped,
        VideoEncoding {
            max_bitrate: bitrate,
            max_framerate: f64::from(fps_clamped),
        },
    )
}

fn enumerate_sources_for_type(
    source_type: DesktopCaptureSourceType,
    kind: &str,
) -> Vec<ScreenSourceInfo> {
    let mut opts = DesktopCapturerOptions::new(source_type);
    opts.set_include_cursor(true);
    let Some(capturer) = DesktopCapturer::new(opts) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, src) in capturer.get_source_list().into_iter().enumerate() {
        let raw_title = src.title();
        let trimmed = raw_title.trim();
        if kind == "window" && trimmed.is_empty() {
            continue;
        }
        let title = if trimmed.is_empty() {
            format!("Display {}", idx + 1)
        } else {
            trimmed.to_owned()
        };
        out.push(ScreenSourceInfo {
            id: src.id(),
            kind: kind.to_owned(),
            title,
            display_id: src.display_id(),
        });
    }
    out
}

/// Sends the application icon of every window source as a `window-icon` thumbnail event (32x32 RGBA).
#[cfg(windows)]
#[inline(never)]
fn send_window_icons(tx: &mpsc::Sender<WorkerEvent>, sources: &[ScreenSourceInfo]) {
    for source in sources.iter().filter(|source| source.kind == "window") {
        let Some(rgba) = window_icon::window_icon_rgba(source.id, &source.title) else {
            continue;
        };
        let event = WorkerEvent::ScreenSourceThumbnail {
            id: source.id,
            kind: "window-icon".to_owned(),
            width: window_icon::ICON_SIZE,
            height: window_icon::ICON_SIZE,
            rgba_b64: base64::engine::general_purpose::STANDARD.encode(rgba),
        };
        if tx.blocking_send(event).is_err() {
            return;
        }
    }
}

fn capture_screen_source_thumbnails(tx: mpsc::Sender<WorkerEvent>) {
    let mut sources = enumerate_sources_for_type(DesktopCaptureSourceType::Screen, "screen");
    sources.extend(enumerate_sources_for_type(
        DesktopCaptureSourceType::Window,
        "window",
    ));
    if tx
        .blocking_send(WorkerEvent::ScreenSources {
            sources: sources.clone(),
        })
        .is_err()
    {
        return;
    }

    #[cfg(windows)]
    send_window_icons(&tx, &sources);

    let deadline = Instant::now() + Duration::from_secs(2);
    for source in sources {
        if Instant::now() >= deadline || tx.is_closed() {
            break;
        }
        let source_type = if source.kind == "screen" {
            DesktopCaptureSourceType::Screen
        } else {
            DesktopCaptureSourceType::Window
        };
        let Some(mut capturer) = DesktopCapturer::new(DesktopCapturerOptions::new(source_type))
        else {
            continue;
        };
        let Some(capture_source) = capturer
            .get_source_list()
            .into_iter()
            .find(|item| item.id() == source.id)
        else {
            continue;
        };
        let (result_tx, result_rx) = std::sync::mpsc::sync_channel(1);
        capturer.start_capture(Some(capture_source), move |result| {
            let preview = result.ok().and_then(|frame| {
                scaled_preview_rgba(
                    frame.data(),
                    usize::try_from(frame.stride()).ok()?,
                    u32::try_from(frame.width()).ok()?,
                    u32::try_from(frame.height()).ok()?,
                    640,
                    360,
                )
            });
            let _ = result_tx.try_send(preview);
        });
        capturer.capture_frame();
        if let Ok(Some((width, height, rgba))) = result_rx.recv_timeout(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(40)),
        ) && tx
            .blocking_send(WorkerEvent::ScreenSourceThumbnail {
                id: source.id,
                kind: source.kind,
                width,
                height,
                rgba_b64: base64::engine::general_purpose::STANDARD.encode(rgba),
            })
            .is_err()
        {
            break;
        }
    }
}

fn spawn_video_decode_task(
    track: livekit::track::RemoteVideoTrack,
    track_sid: String,
    video_frame_tx: mpsc::Sender<WorkerEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut stream = NativeVideoStream::with_options(
            track.rtc_track(),
            NativeVideoStreamOptions {
                queue_size_frames: Some(1),
            },
        );
        let mut rgba = Vec::new();
        let mut last_emitted: Option<Instant> = None;
        while let Some(frame) = stream.next().await {
            let now = Instant::now();
            if let Some(prev) = last_emitted
                && now.duration_since(prev) < VIDEO_FRAME_MIN_INTERVAL
            {
                continue;
            }
            let src_w = frame.buffer.width();
            let src_h = frame.buffer.height();
            let Some((dst_w, dst_h)) =
                compute_scaled_dimensions(src_w, src_h, MAX_VIDEO_WIDTH, MAX_VIDEO_HEIGHT)
            else {
                continue;
            };
            let Some(byte_len) = (dst_w as usize)
                .checked_mul(dst_h as usize)
                .and_then(|px| px.checked_mul(4))
            else {
                continue;
            };
            let Some(stride) = dst_w.checked_mul(4) else {
                continue;
            };
            let (Ok(dst_w_i32), Ok(dst_h_i32)) = (i32::try_from(dst_w), i32::try_from(dst_h))
            else {
                continue;
            };
            let Ok(permit) = video_frame_tx.try_reserve() else {
                continue;
            };
            rgba.resize(byte_len, 0);
            frame.buffer.to_argb(
                RGBA_MEMORY_ORDER,
                &mut rgba,
                stride,
                dst_w_i32,
                dst_h_i32,
            );
            let rgba_b64 = base64::engine::general_purpose::STANDARD.encode(&rgba);
            last_emitted = Some(now);
            permit.send(WorkerEvent::VideoFrame {
                track_sid: track_sid.clone(),
                width: dst_w,
                height: dst_h,
                rgba_b64,
            });
        }
    })
}

fn track_source_label(source: TrackSource) -> &'static str {
    match source {
        TrackSource::Microphone => "microphone",
        TrackSource::Camera => "camera",
        TrackSource::Screenshare => "screen_share",
        TrackSource::ScreenshareAudio => "screen_share_audio",
        TrackSource::Unknown => "unknown",
    }
}

fn validate_connect(endpoint: &str, token: &str, connection_id: &str) -> Result<(), &'static str> {
    if token.trim().is_empty() {
        return Err("missing voice token");
    }
    if connection_id.trim().is_empty() {
        return Err("missing connection_id");
    }
    let parsed = Url::parse(endpoint).map_err(|_| "invalid voice endpoint url")?;
    let is_loopback = parsed.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if !(parsed.scheme() == "wss" || (parsed.scheme() == "ws" && is_loopback)) {
        return Err("voice endpoint requires wss (or loopback ws)");
    }
    if parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("voice endpoint contains unsupported URL fields");
    }
    Ok(())
}

fn format_room_connect_error(err: &RoomError) -> &'static str {
    match err {
        RoomError::Engine(_) => "livekit room connect failed: engine error",
        RoomError::Internal(_) => "livekit room connect failed: internal error",
        RoomError::Rtc(_) => "livekit room connect failed: rtc error",
        RoomError::TrackAlreadyPublished => {
            "livekit room connect failed: track already published"
        }
        RoomError::AlreadyClosed => "livekit room connect failed: already closed",
        RoomError::Request { .. } => "livekit room connect failed: request error",
    }
}

async fn read_line_limited<R>(
    reader: &mut BufReader<R>,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<Option<String>>
where
    R: AsyncRead + Unpin,
{
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(newline_pos) = available.iter().position(|&b| b == b'\n') {
            let needed = buf.len().saturating_add(newline_pos);
            if needed > max_bytes {
                reader.consume(newline_pos + 1);
                buf.clear();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "ipc line exceeds maximum length",
                ));
            }
            buf.extend_from_slice(&available[..newline_pos]);
            reader.consume(newline_pos + 1);
            break;
        }
        let needed = buf.len().saturating_add(available.len());
        if needed > max_bytes {
            let len = available.len();
            reader.consume(len);
            buf.clear();
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "ipc line exceeds maximum length",
            ));
        }
        buf.extend_from_slice(available);
        let len = available.len();
        reader.consume(len);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    let line_bytes = std::mem::take(buf);
    String::from_utf8(line_bytes).map(Some).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "ipc line is not valid utf-8",
        )
    })
}

async fn emit_event(stdout: &mut tokio::io::Stdout, event: &WorkerEvent) {
    // Only event names go to diagnostics. Payloads can contain private media or connection data.
    let diagnostic = match event {
        WorkerEvent::Connected => Some("connected"),
        WorkerEvent::Error { .. } => Some("connection error"),
        WorkerEvent::Disconnected { .. } => Some("disconnected"),
        WorkerEvent::ScreenShareAudio { error: Some(_), .. } => Some("screen share audio error"),
        WorkerEvent::CameraState { error: Some(_), .. } => Some("camera error"),
        _ => None,
    };
    if let Some(diagnostic) = diagnostic {
        eprintln!("voice_worker: {diagnostic}");
    }
    if let Ok(mut line) = serde_json::to_string(event) {
        line.push('\n');
        let _ = stdout.write_all(line.as_bytes()).await;
        let _ = stdout.flush().await;
    }
}

/// Extracts the user id from a LiveKit participant identity (`user_<id>_...`, `<id>:<conn>`).
fn participant_user_id(identity: &str) -> &str {
    let trimmed = identity.trim();
    let rest = trimmed.strip_prefix("user_").unwrap_or(trimmed);
    rest.split(['_', ':']).next().unwrap_or(rest)
}

/// Remote microphone audio is played back only when neither global deafen nor the per-user mute applies.
fn participant_playback_audible(
    identity: &str,
    playback_muted: bool,
    muted_users: &HashSet<String>,
) -> bool {
    !playback_muted && !muted_users.contains(participant_user_id(identity))
}

fn apply_playback_mute(room: &Room, playback_muted: bool, muted_users: &HashSet<String>) {
    for participant in room.remote_participants().values() {
        let audible = participant_playback_audible(participant.identity().as_str(), playback_muted, muted_users);
        for publication in participant.track_publications().values() {
            if publication.source() == TrackSource::Microphone {
                publication.set_subscribed(audible);
            }
        }
    }
}

fn apply_watched_video_tracks(room: &Room, watched_sids: &std::collections::BTreeSet<String>) {
    for participant in room.remote_participants().values() {
        for publication in participant.track_publications().values() {
            if matches!(publication.source(), TrackSource::Camera | TrackSource::Screenshare) {
                publication.set_subscribed(watched_sids.contains(publication.sid().as_str()));
            }
        }
    }
}

struct WorkerAudioState {
    input_device: Option<String>,
    output_device: Option<String>,
        /// Input volume reaches the worker for diagnostics; the backend folds 0% into the mic mute flag.
    #[allow(dead_code)]
    input_volume: u16,
    output_volume: u16,
}

/// Scales this process's Windows playback sessions; the SDK has no remote-audio volume API.
fn apply_output_volume(output_volume: u16) {
    #[cfg(windows)]
    {
        tokio::task::spawn_blocking(move || {
            let _ = win_volume::apply_output_volume(output_volume);
        });
    }
    #[cfg(not(windows))]
    let _ = output_volume;
}

fn match_device_index(requested: Option<&str>, available_names: &[&str]) -> Option<usize> {
    let query = requested?.trim();
    if query.is_empty() {
        return None;
    }

    let query_lower = query.to_lowercase();
    if let Some((idx, _)) = available_names
        .iter()
        .enumerate()
        .find(|(_, name)| name.to_lowercase() == query_lower)
    {
        return Some(idx);
    }

    let mut matches = available_names
        .iter()
        .enumerate()
        .filter(|(_, name)| name.to_lowercase().contains(&query_lower));
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first.0)
}

fn apply_audio_settings(platform_audio: Option<&PlatformAudio>, state: &WorkerAudioState) {
    let Some(audio) = platform_audio else {
        return;
    };

    if state.input_device.is_some() {
        let devices: Vec<_> = audio.recording_devices().collect();
        let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
        if let Some(idx) = match_device_index(state.input_device.as_deref(), &names) {
            if let Some(device) = devices.get(idx) {
                let _ = audio.switch_recording_device(&device.id);
            }
        }
    }

    if state.output_device.is_some() {
        let devices: Vec<_> = audio.playout_devices().collect();
        let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
        if let Some(idx) = match_device_index(state.output_device.as_deref(), &names) {
            if let Some(device) = devices.get(idx) {
                let _ = audio.switch_playout_device(&device.id);
            }
        }
    }
}

async fn run_worker() -> i32 {
    let mut stdout = tokio::io::stdout();
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut stdin_line_buf = Vec::new();

    let first_line =
        match read_line_limited(&mut reader, &mut stdin_line_buf, MAX_WORKER_COMMAND_LINE_BYTES)
            .await
        {
        Ok(Some(line)) => line,
        Ok(None) => return 0,
        Err(_) => {
            emit_event(
                &mut stdout,
                &WorkerEvent::Error {
                    message: "failed to read initial worker command".to_owned(),
                },
            )
            .await;
            return 1;
        }
    };

    let (endpoint, token, _connection_id, _initial_mic_muted, initial_playback_muted) =
        match serde_json::from_str::<WorkerCommand>(&first_line) {
            Ok(WorkerCommand::Connect {
                endpoint,
                token,
                connection_id,
                initial_mic_muted,
                initial_playback_muted,
            }) => (
                endpoint,
                token,
                connection_id,
                initial_mic_muted,
                initial_playback_muted,
            ),
            Ok(_) => {
                emit_event(
                    &mut stdout,
                    &WorkerEvent::Error {
                        message: "expected connect as first worker command".to_owned(),
                    },
                )
                .await;
                return 1;
            }
            Err(_) => {
                emit_event(
                    &mut stdout,
                    &WorkerEvent::Error {
                        message: "invalid connect command payload".to_owned(),
                    },
                )
                .await;
                return 1;
            }
        };

    if let Err(reason) = validate_connect(&endpoint, &token, &_connection_id) {
        emit_event(
            &mut stdout,
            &WorkerEvent::Error {
                message: reason.to_owned(),
            },
        )
        .await;
        return 1;
    }

    let mut options = RoomOptions::default();
    options.auto_subscribe = false;
    options.adaptive_stream = false;
    options.dynacast = true;

    let (room, mut room_events) = match Room::connect(&endpoint, &token, options).await {
        Ok(pair) => pair,
        Err(err) => {
            emit_event(
                &mut stdout,
                &WorkerEvent::Error {
                    message: format_room_connect_error(&err).to_owned(),
                },
            )
            .await;
            return 1;
        }
    };

    emit_event(&mut stdout, &WorkerEvent::Connected).await;

    // Best-effort microphone setup: if no capture device is available, keep
    // running so remote audio subscription/playback continues to work.
    // The native engine uses cpal, APM, gain/VAD and per-user mixing.
    let mut native_engine = audio_engine::enabled().then(|| audio_engine::Engine::start(Default::default()));
    let platform_audio = if native_engine.is_some() { None } else { PlatformAudio::new().ok() };
    let mut platform_diag = if native_engine.is_none() {
        audio_engine::probe::PlatformDiag::start_if_configured()
    } else {
        None
    };
    let mut mic_track: Option<LocalAudioTrack> = None;
    let mut mic_pub_sid: Option<TrackSid> = None;
    let mic_source = native_engine
        .as_ref()
        .map(|engine| engine.rtc_source())
        .or_else(|| platform_audio.as_ref().map(|audio| audio.rtc_source()));
    if let Some(source) = mic_source {
        let track = LocalAudioTrack::create_audio_track("microphone", source);
        // Fail closed: always publish muted and only unmute on explicit parent command.
        track.mute();
        let publish_opts = TrackPublishOptions {
            source: TrackSource::Microphone,
            ..Default::default()
        };
        if let Ok(pub_handle) = room
            .local_participant()
            .publish_track(LocalTrack::Audio(track.clone()), publish_opts)
            .await
        {
            mic_pub_sid = Some(pub_handle.sid());
            mic_track = Some(track);
        }
    }

    let mut playback_muted = initial_playback_muted;
    // `muted_users` is the effective set (per-user mute toggle plus a 0 % user volume, see below).
    let mut muted_users: HashSet<String> = HashSet::new();
    let mut manual_muted_users: HashSet<String> = HashSet::new();
    let mut zero_volume_users: HashSet<String> = HashSet::new();
    apply_playback_mute(&room, playback_muted, &muted_users);
    for participant in room.remote_participants().values() {
        for publication in participant.track_publications().values() {
            emit_event(
                &mut stdout,
                &WorkerEvent::TrackPublished {
                    participant_identity: participant.identity().to_string(),
                    participant_sid: participant.sid().to_string(),
                    track_sid: publication.sid().to_string(),
                    source: track_source_label(publication.source()).to_owned(),
                },
            )
            .await;
        }
    }
    let mut watched_video_track_sids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let (video_frame_tx, mut video_frame_rx) = mpsc::channel::<WorkerEvent>(MAX_WATCHED_VIDEO_TRACKS);
    let (local_preview_tx, mut local_preview_rx) = mpsc::channel(1);
    let (local_camera_preview_tx, mut local_camera_preview_rx) = mpsc::channel::<(u64, u32, u32, Vec<u8>)>(1);
    let (screen_sources_tx, mut screen_sources_rx) = mpsc::channel(1);
    let (camera_devices_tx, mut camera_devices_rx) = mpsc::channel::<WorkerEvent>(1);
    let mut screen_sources_task = None::<tokio::task::JoinHandle<()>>;
    let mut camera_devices_task = None::<tokio::task::JoinHandle<()>>;
    let mut active_video_tasks: std::collections::HashMap<String, tokio::task::JoinHandle<()>> =
        std::collections::HashMap::new();
    let mut active_screen_share: Option<ActiveScreenShare> = None;
    let mut active_camera: Option<ActiveCamera> = None;
    let mut screen_share_request = 0_u64;
    let mut camera_request = 0_u64;
    let mut audio_state = WorkerAudioState {
        input_device: None,
        output_device: None,
        input_volume: 100,
        output_volume: 100,
    };

    let mut output_volume_applied = false;
    // Local audio-level speaking (`audio_engine::speaking`), merged with LiveKit's list every 50 ms like the
    // official analyser tick.
    let mut speaking_tick = tokio::time::interval(Duration::from_millis(50));
    speaking_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let share_stats_enabled = std::env::var_os("FLUXER_SHARE_STATS").is_some();
    let mut webrtc_stats_tick = tokio::time::interval(Duration::from_secs(3));
    webrtc_stats_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut livekit_speakers: Vec<SpeakerInfo> = Vec::new();
    let mut emitted_speakers: Vec<String> = Vec::new();
    let mut mic_muted = _initial_mic_muted;
    let local_identity = room.local_participant().identity().to_string();
    // Playback sessions appear lazily (first remote audio, device switches), so re-apply periodically.
    let mut output_volume_tick = tokio::time::interval(Duration::from_secs(2));
    output_volume_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = speaking_tick.tick(), if native_engine.is_some() => {
                if let Some(engine) = native_engine.as_ref() {
                    let (local, remote) = engine.speaking_snapshot();
                    let local = local && !mic_muted && !playback_muted;
                    let merged = merge_speakers(&livekit_speakers, Some(&local_identity), local, &remote);
                    let ids = speaker_user_ids(&merged);
                    if ids != emitted_speakers {
                        emitted_speakers = ids;
                        emit_event(&mut stdout, &WorkerEvent::ActiveSpeakers { speakers: merged }).await;
                    }
                }
            }
            _ = output_volume_tick.tick(), if native_engine.is_none() && (audio_state.output_volume != 100 || output_volume_applied) => {
                output_volume_applied = audio_state.output_volume != 100;
                apply_output_volume(audio_state.output_volume);
            }
            line_res = read_line_limited(&mut reader, &mut stdin_line_buf, MAX_WORKER_COMMAND_LINE_BYTES) => {
                match line_res {
                    Ok(Some(line)) => {
                        let Ok(cmd) = serde_json::from_str::<WorkerCommand>(&line) else {
                            continue;
                        };
                        match cmd {
                            WorkerCommand::SetMicMuted { muted } => {
                                mic_muted = muted;
                                if let Some(track) = &mic_track {
                                    if muted {
                                        track.mute();
                                    } else {
                                        track.unmute();
                                    }
                                }
                            }
                            WorkerCommand::SetPlaybackMuted { muted } => {
                                playback_muted = muted;
                                apply_playback_mute(&room, playback_muted, &muted_users);
                            }
                            WorkerCommand::SetParticipantPlaybackMuted { user_id, muted } => {
                                let user_id = user_id.trim().to_owned();
                                if !user_id.is_empty() {
                                    if muted {
                                        manual_muted_users.insert(user_id);
                                    } else {
                                        manual_muted_users.remove(&user_id);
                                    }
                                    muted_users = manual_muted_users.union(&zero_volume_users).cloned().collect();
                                    apply_playback_mute(&room, playback_muted, &muted_users);
                                }
                            }
                            WorkerCommand::ListScreenSources => {
                                if screen_sources_task.as_ref().is_none_or(|task| task.is_finished()) {
                                    let tx = screen_sources_tx.clone();
                                    screen_sources_task = Some(tokio::task::spawn_blocking(move || {
                                        capture_screen_source_thumbnails(tx);
                                    }));
                                }
                            }
                            WorkerCommand::ListCameras => {
                                if camera_devices_task.as_ref().is_none_or(|task| task.is_finished()) {
                                    let tx = camera_devices_tx.clone();
                                    camera_devices_task = Some(tokio::task::spawn_blocking(move || {
                                        let devices = camera::list_camera_devices();
                                        let _ = tx.blocking_send(WorkerEvent::CameraDevices { devices });
                                    }));
                                }
                            }
                            WorkerCommand::SetCamera {
                                active,
                                device_id,
                                width,
                                height,
                                fps,
                                codec,
                                max_bitrate,
                            } => {
                                camera_request = camera_request.wrapping_add(1);
                                let req = camera_request;
                                stop_camera(&mut active_camera, &room).await;
                                if !active {
                                    emit_event(
                                        &mut stdout,
                                        &WorkerEvent::CameraState {
                                            request: req,
                                            active: false,
                                            error: None,
                                        },
                                    )
                                    .await;
                                    continue;
                                }
                                let target_w = width.filter(|&w| w >= 2).map(|w| w & !1).unwrap_or(1280);
                                let target_h = height.filter(|&h| h >= 2).map(|h| h & !1).unwrap_or(720);
                                let (fps_clamped, video_encoding) = resolve_screen_share_encoding(
                                    Some(target_w),
                                    Some(target_h),
                                    fps.or(Some(30)),
                                    max_bitrate,
                                );
                                let source = NativeVideoSource::new(
                                    VideoResolution {
                                        width: target_w,
                                        height: target_h,
                                    },
                                    false,
                                );
                                let preview_tx = local_camera_preview_tx.clone();
                                let cb_source = source.clone();
                                let start_instant = Instant::now();
                                let mut last_preview = None::<Instant>;
                                let capture = match camera::start_camera_capture(
                                    device_id,
                                    target_w,
                                    target_h,
                                    fps_clamped,
                                    move |bgra, stride, raw_w, raw_h| {
                                        let src_w = raw_w & !1;
                                        let src_h = raw_h & !1;
                                        if src_w < 2 || src_h < 2 {
                                            return;
                                        }
                                        let (dst_w, dst_h) = match compute_scaled_dimensions(
                                            src_w, src_h, target_w, target_h,
                                        ) {
                                            Some((sw, sh)) => ((sw & !1).max(2), (sh & !1).max(2)),
                                            None => (src_w, src_h),
                                        };
                                        let mut i420 = I420Buffer::new(dst_w, dst_h);
                                        let (y_stride, u_stride, v_stride) = i420.strides();
                                        let (y_plane, u_plane, v_plane) = i420.data_mut();
                                        if !bgra_to_i420_scaled(
                                            bgra,
                                            stride,
                                            src_w,
                                            src_h,
                                            dst_w,
                                            dst_h,
                                            y_plane,
                                            y_stride as usize,
                                            u_plane,
                                            u_stride as usize,
                                            v_plane,
                                            v_stride as usize,
                                        ) {
                                            return;
                                        }
                                        let timestamp_us =
                                            i64::try_from(start_instant.elapsed().as_micros())
                                                .unwrap_or(i64::MAX);
                                        let video_frame = VideoFrame {
                                            rotation: VideoRotation::VideoRotation0,
                                            timestamp_us,
                                            frame_metadata: None,
                                            buffer: i420,
                                        };
                                        let _ = cb_source.capture_frame(&video_frame);
                                        let now = Instant::now();
                                        if last_preview.is_none_or(|last| {
                                            now.duration_since(last) >= LOCAL_PREVIEW_INTERVAL
                                        }) && let Ok(slot) = preview_tx.try_reserve()
                                            && let Some((pw, ph, rgba)) = scaled_preview_rgba(
                                                bgra,
                                                stride,
                                                src_w,
                                                src_h,
                                                MAX_CAMERA_PREVIEW_WIDTH,
                                                MAX_CAMERA_PREVIEW_HEIGHT,
                                            )
                                        {
                                            last_preview = Some(now);
                                            slot.send((req, pw, ph, rgba));
                                        }
                                    },
                                ) {
                                    Ok(handle) => handle,
                                    Err(err) => {
                                        emit_event(
                                            &mut stdout,
                                            &WorkerEvent::CameraState {
                                                request: req,
                                                active: false,
                                                error: Some(err.clone()),
                                            },
                                        )
                                        .await;
                                        emit_event(&mut stdout, &WorkerEvent::Error { message: err })
                                            .await;
                                        continue;
                                    }
                                };
                                let track = LocalVideoTrack::create_video_track(
                                    "camera",
                                    RtcVideoSource::Native(source),
                                );
                                let publish_opts = TrackPublishOptions {
                                    source: TrackSource::Camera,
                                    video_encoding: Some(video_encoding),
                                    video_codec: parse_video_codec(codec.as_deref()),
                                    ..Default::default()
                                };
                                let pub_handle = match room
                                    .local_participant()
                                    .publish_track(LocalTrack::Video(track), publish_opts)
                                    .await
                                {
                                    Ok(handle) => handle,
                                    Err(_) => {
                                        drop(capture);
                                        let msg = "Failed to publish camera track".to_owned();
                                        emit_event(
                                            &mut stdout,
                                            &WorkerEvent::CameraState {
                                                request: req,
                                                active: false,
                                                error: Some(msg.clone()),
                                            },
                                        )
                                        .await;
                                        emit_event(&mut stdout, &WorkerEvent::Error { message: msg })
                                            .await;
                                        continue;
                                    }
                                };
                                active_camera = Some(ActiveCamera {
                                    pub_sid: pub_handle.sid(),
                                    request: req,
                                    capture,
                                });
                                emit_event(
                                    &mut stdout,
                                    &WorkerEvent::CameraState {
                                        request: req,
                                        active: true,
                                        error: None,
                                    },
                                )
                                .await;
                            }
                            WorkerCommand::SetScreenShare {
                                active,
                                with_audio,
                                source_id,
                                source_kind,
                                width,
                                height,
                                fps,
                                codec,
                                max_bitrate,
                                video_encoder,
                                scalability_mode,
                                content_hint,
                            } => {
                                screen_share_request = screen_share_request.wrapping_add(1);
                                if !active {
                                    stop_screen_share(&mut active_screen_share, &room).await;
                                } else {
                                    let video_options = WorkerCommand::SetScreenShare {
                                        active, with_audio: false, source_id, source_kind: source_kind.clone(),
                                        width, height, fps, codec: codec.clone(), max_bitrate,
                                        video_encoder: video_encoder.clone(),
                                        scalability_mode: scalability_mode.clone(),
                                        content_hint: content_hint.clone(),
                                    };
                                    if let Some(share) = &mut active_screen_share
                                        && share.video_options == video_options
                                        && !share.stop_flag.load(Ordering::Acquire)
                                    {
                                        share.preview_request.store(screen_share_request, Ordering::Release);
                                        update_screen_share_audio_and_emit(
                                            share, with_audio, &room, screen_share_request, &mut stdout,
                                        ).await;
                                        continue;
                                    }
                                    stop_screen_share(&mut active_screen_share, &room).await;
                                    let want_window = source_kind
                                        .as_deref()
                                        .is_some_and(|k| k.eq_ignore_ascii_case("window"));
                                    let mut capturer_opt = if want_window {
                                        let mut wopts = DesktopCapturerOptions::new(
                                            DesktopCaptureSourceType::Window,
                                        );
                                        wopts.set_include_cursor(true);
                                        DesktopCapturer::new(wopts)
                                    } else {
                                        None
                                    };
                                    if capturer_opt.is_none() {
                                        let mut sopts = DesktopCapturerOptions::new(
                                            DesktopCaptureSourceType::Screen,
                                        );
                                        sopts.set_include_cursor(true);
                                        capturer_opt = DesktopCapturer::new(sopts);
                                    }
                                    let Some(capturer) = capturer_opt else {
                                        if with_audio {
                                            emit_event(&mut stdout, &WorkerEvent::ScreenShareAudio {
                                                request: screen_share_request, active: false,
                                                error: Some("Screen capture unavailable".to_owned()),
                                            }).await;
                                        }
                                        emit_event(
                                            &mut stdout,
                                            &WorkerEvent::Error {
                                                message: "screen capture unavailable".to_owned(),
                                            },
                                        )
                                        .await;
                                        continue;
                                    };
                                    let mut source_list = capturer.get_source_list();
                                    let display_index = if !want_window {
                                        source_id
                                            .and_then(|req_id| source_list.iter().position(|s| s.id() == req_id))
                                            .unwrap_or(0)
                                    } else {
                                        0
                                    };
                                    let selected_source = if let Some(req_id) = source_id {
                                        if let Some(pos) =
                                            source_list.iter().position(|s| s.id() == req_id)
                                        {
                                            Some(source_list.swap_remove(pos))
                                        } else {
                                            source_list.into_iter().next()
                                        }
                                    } else {
                                        source_list.into_iter().next()
                                    };
                                    let target_w = width.filter(|&w| w >= 2).map(|w| w & !1);
                                    let target_h = height.filter(|&h| h >= 2).map(|h| h & !1);
                                    let (fps_clamped, video_encoding) =
                                        resolve_screen_share_encoding(
                                            target_w,
                                            target_h,
                                            fps,
                                            max_bitrate,
                                        );
                                    let capture_interval =
                                        Duration::from_nanos(1_000_000_000 / u64::from(fps_clamped));
                                    let requested_codec = parse_video_codec(codec.as_deref());
                                    let resolved_encoder = parse_video_encoder(video_encoder.as_deref());
                                    let resolved_degradation = resolve_screen_share_degradation(
                                        content_hint.as_deref(),
                                        target_w,
                                        target_h,
                                    );
                                    #[cfg(windows)]
                                    let (mut capturer, selected_source) = if resolved_encoder
                                        != VideoEncoderBackend::Software
                                        && matches!(
                                            requested_codec,
                                            VideoCodec::H264 | VideoCodec::H265 | VideoCodec::AV1
                                        )
                                    {
                                        match try_start_hw_screen_share(
                                            &room,
                                            video_options.clone(),
                                            screen_share_request,
                                            &local_preview_tx,
                                            want_window,
                                            display_index,
                                            Some(capturer),
                                            selected_source,
                                            target_w,
                                            target_h,
                                            fps_clamped,
                                            &video_encoding,
                                            requested_codec,
                                            resolved_encoder,
                                            resolved_degradation,
                                        )
                                        .await
                                        {
                                            Ok(mut share) => {
                                                update_screen_share_audio_and_emit(
                                                    &mut share,
                                                    with_audio,
                                                    &room,
                                                    screen_share_request,
                                                    &mut stdout,
                                                )
                                                .await;
                                                active_screen_share = Some(share);
                                                continue;
                                            }
                                            Err(err) => {
                                                eprintln!("hw_encode: unavailable ({err}), falling back to software libwebrtc pipeline");
                                                let stype = if want_window {
                                                    DesktopCaptureSourceType::Window
                                                } else {
                                                    DesktopCaptureSourceType::Screen
                                                };
                                                let mut opts = DesktopCapturerOptions::new(stype);
                                                opts.set_include_cursor(true);
                                                if let Some(c) = DesktopCapturer::new(opts) {
                                                    let mut sl = c.get_source_list();
                                                    let s = source_id
                                                        .and_then(|req_id| sl.iter().position(|s| s.id() == req_id))
                                                        .map(|pos| sl.swap_remove(pos))
                                                        .or_else(|| sl.into_iter().next());
                                                    (c, s)
                                                } else {
                                                    continue;
                                                }
                                            }
                                        }
                                    } else {
                                        (capturer, selected_source)
                                    };
                                    let source = NativeVideoSource::new(
                                        VideoResolution {
                                            width: target_w.unwrap_or(1920),
                                            height: target_h.unwrap_or(1080),
                                        },
                                        true,
                                    );
                                    let track = LocalVideoTrack::create_video_track(
                                        "screen_share",
                                        RtcVideoSource::Native(source.clone()),
                                    );
                                    let producible = cached_producible_video_codecs();
                                    let resolved_codec =
                                        select_supported_video_codec(requested_codec, producible);
                                    let resolved_scalability = resolve_scalability_mode(
                                        resolved_codec,
                                        resolved_encoder,
                                        scalability_mode.as_deref(),
                                    );
                                    let publish_opts = TrackPublishOptions {
                                        source: TrackSource::Screenshare,
                                        video_encoding: Some(video_encoding.clone()),
                                        video_codec: resolved_codec,
                                        video_encoder: resolved_encoder,
                                        scalability_mode: resolved_scalability.clone(),
                                        degradation_preference: resolved_degradation,
                                        // The official app never simulcasts a screen share. LiveKit's extra
                                        // layer is half size at 3 fps and viewers were handed that layer.
                                        simulcast: false,
                                        ..Default::default()
                                    };
                                    let publish_json = serde_json::json!({
                                        "requested_codec": format!("{requested_codec:?}"),
                                        "codec": format!("{resolved_codec:?}"),
                                        "producible": producible.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>(),
                                        "encoder": format!("{resolved_encoder:?}"),
                                        "degradation": resolved_degradation.map(|d| format!("{d:?}")),
                                        "scalability_mode": resolved_scalability,
                                        "fps": fps_clamped,
                                        "max_bitrate": video_encoding.max_bitrate,
                                        "width": target_w,
                                        "height": target_h,
                                        "simulcast": false,
                                    });
                                    eprintln!("publish_opts_json: {publish_json}");
                                    let pub_handle = match room
                                        .local_participant()
                                        .publish_track(LocalTrack::Video(track), publish_opts)
                                        .await
                                    {
                                        Ok(handle) => handle,
                                        Err(_) => {
                                            if with_audio {
                                                emit_event(&mut stdout, &WorkerEvent::ScreenShareAudio {
                                                    request: screen_share_request, active: false,
                                                    error: Some("Failed to publish screen share".to_owned()),
                                                }).await;
                                            }
                                            emit_event(
                                                &mut stdout,
                                                &WorkerEvent::Error {
                                                    message: "failed to publish screen share track"
                                                        .to_owned(),
                                                },
                                            )
                                            .await;
                                            continue;
                                        }
                                    };
                                    let pub_sid = pub_handle.sid();
                                    let preview_request = Arc::new(AtomicU64::new(screen_share_request));
                                    let callback_preview_request = Arc::clone(&preview_request);
                                    let preview_tx = local_preview_tx.clone();
                                    let mut last_preview = None::<Instant>;
                                    let stop_flag = Arc::new(AtomicBool::new(false));
                                    let thread_stop_flag = Arc::clone(&stop_flag);
                                    let callback_stop_flag = Arc::clone(&stop_flag);
                                    let start_instant = Instant::now();
                                    let mut stats = capture_pacing::CaptureStats::new();
                                    capturer.start_capture(selected_source, move |result| {
                                        match result {
                                            Ok(frame) => {
                                                if callback_stop_flag.load(Ordering::Acquire) {
                                                    return;
                                                }
                                                let convert_start = Instant::now();
                                                let raw_w = frame.width();
                                                let raw_h = frame.height();
                                                if raw_w <= 0 || raw_h <= 0 {
                                                    return;
                                                }
                                                let src_w = (raw_w as u32) & !1;
                                                let src_h = (raw_h as u32) & !1;
                                                if src_w < 2 || src_h < 2 {
                                                    return;
                                                }
                                                let (dst_w, dst_h) = match (target_w, target_h) {
                                                    (Some(tw), Some(th)) => {
                                                        match compute_scaled_dimensions(
                                                            src_w, src_h, tw, th,
                                                        ) {
                                                            Some((sw, sh)) => {
                                                                ((sw & !1).max(2), (sh & !1).max(2))
                                                            }
                                                            None => (src_w, src_h),
                                                        }
                                                    }
                                                    _ => (src_w, src_h),
                                                };
                                                let src_stride = frame.stride() as usize;
                                                let src_data = frame.data();
                                                let i420 = if let Some(buffer) = bgra_to_i420_libyuv(
                                                    src_data, src_stride, src_w, src_h, dst_w, dst_h,
                                                ) {
                                                    buffer
                                                } else {
                                                    let mut buffer = I420Buffer::new(dst_w, dst_h);
                                                    let (y_stride, u_stride, v_stride) = buffer.strides();
                                                    let (y_plane, u_plane, v_plane) = buffer.data_mut();
                                                    if !bgra_to_i420_scaled(
                                                        src_data,
                                                        src_stride,
                                                        src_w,
                                                        src_h,
                                                        dst_w,
                                                        dst_h,
                                                        y_plane,
                                                        y_stride as usize,
                                                        u_plane,
                                                        u_stride as usize,
                                                        v_plane,
                                                        v_stride as usize,
                                                    ) {
                                                        return;
                                                    }
                                                    buffer
                                                };
                                                let convert_took = convert_start.elapsed();
                                                let timestamp_us = i64::try_from(
                                                    start_instant.elapsed().as_micros(),
                                                )
                                                .unwrap_or(i64::MAX);
                                                let video_frame = VideoFrame {
                                                    rotation: VideoRotation::VideoRotation0,
                                                    timestamp_us,
                                                    frame_metadata: None,
                                                    buffer: i420,
                                                };
                                                let push_start = Instant::now();
                                                let _ = source.capture_frame(&video_frame);
                                                if stats.enabled() {
                                                    stats.record_frame(convert_took, push_start.elapsed());
                                                    stats.flush_if_due();
                                                }
                                                let now = Instant::now();
                                                if last_preview.is_none_or(|last| now.duration_since(last) >= SCREEN_PREVIEW_INTERVAL)
                                                    && let Ok(slot) = preview_tx.try_reserve()
                                                    && let Some((width, height, rgba)) = scaled_preview_rgba(
                                                        src_data,
                                                        src_stride,
                                                        src_w,
                                                        src_h,
                                                        MAX_SCREEN_PREVIEW_WIDTH,
                                                        MAX_SCREEN_PREVIEW_HEIGHT,
                                                    )
                                                {
                                                    last_preview = Some(now);
                                                    slot.send((callback_preview_request.load(Ordering::Acquire), width, height, rgba));
                                                }
                                            }
                                            Err(CaptureError::Temporary) => {
                                                stats.record_skip();
                                            }
                                            Err(CaptureError::Permanent) => {
                                                callback_stop_flag.store(true, Ordering::Release);
                                            }
                                        }
                                    });
                                    let stopped = Arc::new(tokio::sync::Notify::new());
                                    let thread_stopped = stopped.clone();
                                    capture_pacing::set_share_process_priority(true);
                                    let capture_thread = std::thread::spawn(move || {
                                        capture_pacing::raise_capture_thread_priority();
                                        let mut clock = capture_pacing::FrameClock::new(capture_interval);
                                        while !thread_stop_flag.load(Ordering::Acquire) {
                                            capturer.capture_frame();
                                            if thread_stop_flag.load(Ordering::Acquire) {
                                                break;
                                            }
                                            clock.wait_next();
                                        }
                                        thread_stopped.notify_one();
                                    });
                                    let mut share = ActiveScreenShare {
                                        video_options,
                                        pub_sid,
                                        preview_request,
                                        stop_flag,
                                        stopped,
                                        capture_thread: Some(capture_thread),
                                        #[cfg(windows)]
                                        audio: None,
                                    };
                                    update_screen_share_audio_and_emit(
                                        &mut share, with_audio, &room, screen_share_request, &mut stdout,
                                    ).await;
                                    active_screen_share = Some(share);
                                }
                            }
                            WorkerCommand::SetAudioSettings {
                                input_device,
                                output_device,
                                input_volume,
                                output_volume,
                                vad_enabled,
                                vad_auto,
                                vad_threshold,
                            } => {
                                audio_state.input_device = input_device.filter(|d| !d.trim().is_empty());
                                audio_state.output_device = output_device.filter(|d| !d.trim().is_empty());
                                audio_state.input_volume = input_volume.min(200);
                                audio_state.output_volume = output_volume.min(200);
                                if let Some(engine) = &native_engine {
                                    engine.apply_settings(audio_engine::EngineSettings {
                                        input_device: audio_state.input_device.clone(),
                                        output_device: audio_state.output_device.clone(),
                                        input_volume: audio_state.input_volume,
                                        output_volume: audio_state.output_volume,
                                        vad_enabled,
                                        vad_auto,
                                        vad_threshold: vad_threshold.min(100),
                                    });
                                } else {
                                    apply_audio_settings(platform_audio.as_ref(), &audio_state);
                                    apply_output_volume(audio_state.output_volume);
                                }
                            }
                            WorkerCommand::SetParticipantVolume { user_id, volume } => {
                                let user_id = user_id.trim().to_owned();
                                if let Some(engine) = &native_engine {
                                    engine.set_user_volume(&user_id, volume.min(200));
                                } else if !user_id.is_empty() {
                                    // PlatformAudio: the SDK exposes no per-track gain (livekit
                                    // 0.10.1 / libwebrtc 0.4 have no volume API) and the remote audio goes straight
                                    // to the OS device, so only 0 % (unsubscribe) and 100 % can take effect.
                                    if volume != 0 && volume != 100 {
                                        eprintln!("voice_worker: per-user volume {volume}% for {user_id} needs the native audio engine; only 0% and 100% apply on PlatformAudio");
                                    }
                                    if volume == 0 {
                                        zero_volume_users.insert(user_id);
                                    } else {
                                        zero_volume_users.remove(&user_id);
                                    }
                                    muted_users = manual_muted_users.union(&zero_volume_users).cloned().collect();
                                    apply_playback_mute(&room, playback_muted, &muted_users);
                                }
                            }
                            WorkerCommand::SetWatchedVideoTrack { track_sid } => {
                                let mut next_sids = std::collections::BTreeSet::new();
                                if let Some(sid) = track_sid.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
                                    next_sids.insert(sid);
                                }
                                active_video_tasks.retain(|sid, handle| {
                                    if next_sids.contains(sid) {
                                        true
                                    } else {
                                        handle.abort();
                                        false
                                    }
                                });
                                watched_video_track_sids = next_sids;
                                apply_watched_video_tracks(&room, &watched_video_track_sids);
                            }
                            WorkerCommand::SetWatchedVideoTracks { track_sids } => {
                                let next_sids: std::collections::BTreeSet<String> = track_sids
                                    .into_iter()
                                    .map(|s| s.trim().to_owned())
                                    .filter(|s| !s.is_empty())
                                    .take(MAX_WATCHED_VIDEO_TRACKS)
                                    .collect();
                                active_video_tasks.retain(|sid, handle| {
                                    if next_sids.contains(sid) {
                                        true
                                    } else {
                                        handle.abort();
                                        false
                                    }
                                });
                                watched_video_track_sids = next_sids;
                                apply_watched_video_tracks(&room, &watched_video_track_sids);
                            }
                            WorkerCommand::Close => {
                                abort_all_video_tasks(&mut active_video_tasks);
                                stop_screen_share(&mut active_screen_share, &room).await;
                                break;
                            }
                            WorkerCommand::Connect { .. } => {}
                        }
                    }
                    Ok(None) | Err(_) => {
                        abort_all_video_tasks(&mut active_video_tasks);
                        break;
                    }
                }
            }
            event_opt = room_events.recv() => {
                match event_opt {
                    Some(RoomEvent::TrackPublished {
                        publication,
                        participant,
                    }) => {
                        emit_event(
                            &mut stdout,
                            &WorkerEvent::TrackPublished {
                                participant_identity: participant.identity().to_string(),
                                participant_sid: participant.sid().to_string(),
                                track_sid: publication.sid().to_string(),
                                source: track_source_label(publication.source()).to_owned(),
                            },
                        )
                        .await;
                        if publication.source() == TrackSource::Microphone {
                            publication.set_subscribed(participant_playback_audible(
                                participant.identity().as_str(),
                                playback_muted,
                                &muted_users,
                            ));
                        } else if matches!(
                            publication.source(),
                            TrackSource::Camera | TrackSource::Screenshare
                        ) && watched_video_track_sids.contains(publication.sid().as_str())
                        {
                            publication.set_subscribed(true);
                        }
                    }
                    Some(RoomEvent::TrackUnpublished {
                        publication,
                        participant,
                    }) => {
                        let track_sid = publication.sid().to_string();
                        abort_video_task_sid(&mut active_video_tasks, &track_sid);
                        emit_event(
                            &mut stdout,
                            &WorkerEvent::TrackUnpublished {
                                participant_identity: participant.identity().to_string(),
                                participant_sid: participant.sid().to_string(),
                                track_sid,
                                source: track_source_label(publication.source()).to_owned(),
                            },
                        )
                        .await;
                    }
                    Some(RoomEvent::TrackSubscribed {
                        track,
                        publication,
                        participant,
                    }) => {
                        let track_sid = publication.sid().to_string();
                        emit_event(
                            &mut stdout,
                            &WorkerEvent::TrackSubscribed {
                                participant_identity: participant.identity().to_string(),
                                participant_sid: participant.sid().to_string(),
                                track_sid: track_sid.clone(),
                                source: track_source_label(publication.source()).to_owned(),
                            },
                        )
                        .await;
                        if let (RemoteTrack::Audio(audio_track), Some(engine)) = (&track, native_engine.as_mut()) {
                            engine.add_remote_track(
                                &track_sid,
                                participant_user_id(participant.identity().as_str()),
                                audio_track.rtc_track(),
                            );
                        }
                        if let RemoteTrack::Video(video_track) = track
                            && watched_video_track_sids.contains(track_sid.as_str())
                        {
                            abort_video_task_sid(&mut active_video_tasks, &track_sid);
                            let handle = spawn_video_decode_task(
                                video_track,
                                track_sid.clone(),
                                video_frame_tx.clone(),
                            );
                            active_video_tasks.insert(track_sid, handle);
                        }
                    }
                    Some(RoomEvent::TrackUnsubscribed {
                        publication,
                        participant,
                        ..
                    }) => {
                        let track_sid = publication.sid().to_string();
                        if let Some(engine) = native_engine.as_mut() {
                            engine.remove_remote_track(&track_sid);
                        }
                        abort_video_task_sid(&mut active_video_tasks, &track_sid);
                        emit_event(
                            &mut stdout,
                            &WorkerEvent::TrackUnsubscribed {
                                participant_identity: participant.identity().to_string(),
                                participant_sid: participant.sid().to_string(),
                                track_sid,
                                source: track_source_label(publication.source()).to_owned(),
                            },
                        )
                        .await;
                    }
                    Some(RoomEvent::ActiveSpeakersChanged { speakers }) => {
                        livekit_speakers = speakers
                            .into_iter()
                            .map(|p| SpeakerInfo {
                                participant_identity: p.identity().to_string(),
                                audio_level: p.audio_level(),
                            })
                            .collect();
                        let list = match native_engine.as_ref() {
                            Some(engine) => {
                                let (local, remote) = engine.speaking_snapshot();
                                let local = local && !mic_muted && !playback_muted;
                                merge_speakers(&livekit_speakers, Some(&local_identity), local, &remote)
                            }
                            None => livekit_speakers.clone(),
                        };
                        emitted_speakers = speaker_user_ids(&list);
                        emit_event(&mut stdout, &WorkerEvent::ActiveSpeakers { speakers: list })
                            .await;
                    }
                    Some(RoomEvent::Disconnected { reason }) => {
                        abort_all_video_tasks(&mut active_video_tasks);
                        stop_screen_share(&mut active_screen_share, &room).await;
                        stop_camera(&mut active_camera, &room).await;
                        emit_event(
                            &mut stdout,
                            &WorkerEvent::Disconnected {
                                reason: format!("{reason:?}"),
                            },
                        )
                        .await;
                        break;
                    }
                    Some(_) => {}
                    None => {
                        abort_all_video_tasks(&mut active_video_tasks);
                        break;
                    }
                }
            }
            Some(frame_ev) = video_frame_rx.recv() => {
                emit_event(&mut stdout, &frame_ev).await;
            }
            Some(source_ev) = screen_sources_rx.recv() => {
                emit_event(&mut stdout, &source_ev).await;
            }
            Some(cam_ev) = camera_devices_rx.recv() => {
                emit_event(&mut stdout, &cam_ev).await;
            }
            Some((request, width, height, rgba)) = local_camera_preview_rx.recv() => {
                if active_camera.as_ref().is_some_and(|cam| {
                    cam.request == request && !cam.capture.stop_flag.load(Ordering::Acquire)
                }) {
                    emit_event(&mut stdout, &WorkerEvent::VideoFrame {
                        track_sid: format!("local-camera:{request}"),
                        width,
                        height,
                        rgba_b64: base64::engine::general_purpose::STANDARD.encode(rgba),
                    }).await;
                }
            }
            reason = wait_for_camera_failure(&mut active_camera) => {
                stop_camera(&mut active_camera, &room).await;
                emit_event(&mut stdout, &WorkerEvent::CameraState {
                    request: camera_request,
                    active: false,
                    error: Some(reason),
                }).await;
            }
            Some((request, width, height, rgba)) = local_preview_rx.recv() => {
                if active_screen_share.as_ref().is_some_and(|share| {
                    share.preview_request.load(Ordering::Acquire) == request
                        && !share.stop_flag.load(Ordering::Acquire)
                }) {
                    emit_event(&mut stdout, &WorkerEvent::VideoFrame {
                        track_sid: format!("local-preview:{request}"),
                        width,
                        height,
                        rgba_b64: base64::engine::general_purpose::STANDARD.encode(rgba),
                    }).await;
                }
            }
            _ = webrtc_stats_tick.tick(), if share_stats_enabled && (active_screen_share.is_some() || !watched_video_track_sids.is_empty()) => {
                if let Ok(stats) = room.get_stats().await {
                    eprintln!("webrtc_stats_json: {}", format_webrtc_stats_json(&stats.publisher_stats, &stats.subscriber_stats));
                }
            }
            failure = wait_for_share_failure(&mut active_screen_share) => {
                match failure {
                    ShareFailure::Video => {
                        stop_screen_share(&mut active_screen_share, &room).await;
                        emit_event(&mut stdout, &WorkerEvent::ScreenShareAudio {
                            request: screen_share_request, active: false,
                            error: Some("Screen capture stopped".to_owned()),
                        }).await;
                    }
                    #[cfg(windows)]
                    ShareFailure::Audio(reason) => {
                        if let Some(audio) = active_screen_share.as_mut().and_then(|share| share.audio.take()) {
                            audio.stop(&room).await;
                        }
                        emit_event(&mut stdout, &WorkerEvent::ScreenShareAudio {
                            request: screen_share_request, active: false, error: Some(reason.to_owned()),
                        }).await;
                    }
                }
            }
        }
    }

    abort_all_video_tasks(&mut active_video_tasks);
    stop_screen_share(&mut active_screen_share, &room).await;
    stop_camera(&mut active_camera, &room).await;

    if let Some(sid) = mic_pub_sid {
        let _ = room.local_participant().unpublish_track(&sid).await;
    }
    drop(mic_track);
    if let Some(engine) = native_engine.take() {
        engine.shutdown();
    }
    if let Some(diag) = platform_diag.take() {
        diag.shutdown();
    }
    drop(platform_audio);
    let _ = room.close().await;
    0
}

enum ShareFailure {
    Video,
    #[cfg(windows)]
    Audio(&'static str),
}

async fn wait_for_share_failure(share: &mut Option<ActiveScreenShare>) -> ShareFailure {
    let Some(share) = share else {
        return std::future::pending().await;
    };
    #[cfg(windows)]
    if let Some(audio) = &mut share.audio {
        return tokio::select! {
            _ = share.stopped.notified() => ShareFailure::Video,
            reason = audio.forward_until_failure() => ShareFailure::Audio(reason),
        };
    }
    share.stopped.notified().await;
    ShareFailure::Video
}

async fn run_camera_preview_cli(device_id: Option<String>) -> i32 {
    let mut stdout = tokio::io::stdout();
    let (tx, mut rx) = mpsc::channel::<(u32, u32, Vec<u8>)>(1);
    let mut last_preview = None::<Instant>;
    let capture = match camera::start_camera_capture(device_id, 640, 360, 15, move |bgra, stride, raw_w, raw_h| {
        let src_w = raw_w & !1;
        let src_h = raw_h & !1;
        if src_w < 2 || src_h < 2 {
            return;
        }
        let now = Instant::now();
        if last_preview.is_none_or(|last| now.duration_since(last) >= LOCAL_PREVIEW_INTERVAL)
            && let Ok(slot) = tx.try_reserve()
            && let Some((pw, ph, rgba)) = scaled_preview_rgba(
                bgra,
                stride,
                src_w,
                src_h,
                MAX_CAMERA_PREVIEW_WIDTH,
                MAX_CAMERA_PREVIEW_HEIGHT,
            )
        {
            last_preview = Some(now);
            slot.send((pw, ph, rgba));
        }
    }) {
        Ok(handle) => handle,
        Err(err) => {
            emit_event(
                &mut stdout,
                &WorkerEvent::CameraState {
                    request: 0,
                    active: false,
                    error: Some(err),
                },
            )
            .await;
            return 1;
        }
    };
    emit_event(
        &mut stdout,
        &WorkerEvent::CameraState {
            request: 0,
            active: true,
            error: None,
        },
    )
    .await;

    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut line_buf = Vec::new();
    loop {
        tokio::select! {
            res = read_line_limited(&mut stdin, &mut line_buf, 1024) => {
                match res {
                    Ok(None) | Err(_) => break,
                    Ok(Some(line)) if line.trim() == "stop" => break,
                    Ok(Some(_)) => {}
                }
            }
            Some((width, height, rgba)) = rx.recv() => {
                emit_event(
                    &mut stdout,
                    &WorkerEvent::VideoFrame {
                        track_sid: "local-camera-preview".to_owned(),
                        width,
                        height,
                        rgba_b64: base64::engine::general_purpose::STANDARD.encode(rgba),
                    },
                )
                .await;
            }
            _ = capture.stopped.notified() => {
                let err = capture.last_error();
                emit_event(
                    &mut stdout,
                    &WorkerEvent::CameraState {
                        request: 0,
                        active: false,
                        error: err,
                    },
                )
                .await;
                break;
            }
        }
    }
    drop(capture);
    0
}

#[tokio::main]
async fn main() {
    let arg1 = std::env::args().nth(1);
    if arg1.as_deref() == Some("--list-cameras") {
        let devices = camera::list_camera_devices();
        if let Ok(json) = serde_json::to_string(&WorkerEvent::CameraDevices { devices }) {
            println!("{json}");
        }
        return;
    }
    if arg1.as_deref() == Some("--camera-preview") {
        let device_id = std::env::args().nth(2).filter(|s| !s.trim().is_empty());
        let code = run_camera_preview_cli(device_id).await;
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }
    #[cfg(windows)]
    if arg1.as_deref() == Some("--audit-sessions") {
        let (sessions, endpoint_peaks) = win_volume::audit_sessions();
        for s in sessions {
            println!("session pid={} volume={:.3} peak={:.4}", s.pid, s.volume, s.peak);
        }
        for (index, peak) in endpoint_peaks.iter().enumerate() {
            println!("endpoint index={index} peak={peak:.4}");
        }
        return;
    }
    eprintln!("voice_worker: started");
    let code = run_worker().await;
    eprintln!("voice_worker: exited ({code})");
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_speakers_union_livekit_and_the_local_meter_without_duplicates() {
        let lk = vec![SpeakerInfo { participant_identity: "user_1_conn".into(), audio_level: 0.9 }];
        let merged = merge_speakers(&lk, Some("user_2_conn"), true, &["1".to_owned(), "3".to_owned()]);
        assert_eq!(speaker_user_ids(&merged), vec!["1", "2", "3"]);
        assert_eq!(merged[0].audio_level, 0.9);
        let muted = merge_speakers(&[], Some("user_2_conn"), false, &[]);
        assert!(muted.is_empty());
    }

    #[test]
    fn participant_user_id_handles_identity_formats() {
        assert_eq!(participant_user_id("user_123_conn"), "123");
        assert_eq!(participant_user_id("user_123:conn"), "123");
        assert_eq!(participant_user_id("456:conn-9"), "456");
        assert_eq!(participant_user_id(" 789 "), "789");
    }

    #[test]
    fn per_user_mute_silences_only_that_participant() {
        let muted: HashSet<String> = ["123".to_owned()].into();
        assert!(!participant_playback_audible("user_123_a", false, &muted));
        assert!(participant_playback_audible("user_456_a", false, &muted));
        assert!(!participant_playback_audible("user_456_a", true, &muted));
        assert!(participant_playback_audible("user_123_a", false, &HashSet::new()));
    }

    #[test]
    fn set_participant_playback_muted_command_round_trips() {
        let cmd = WorkerCommand::SetParticipantPlaybackMuted { user_id: "123".to_owned(), muted: true };
        let json = serde_json::to_string(&cmd).unwrap();
        assert!(json.contains("\"type\":\"set_participant_playback_muted\""), "{json}");
        let WorkerCommand::SetParticipantPlaybackMuted { user_id, muted } = serde_json::from_str(&json).unwrap() else {
            panic!("wrong variant");
        };
        assert_eq!((user_id.as_str(), muted), ("123", true));
    }

    #[test]
    fn worker_command_and_event_json_match_voice_ipc_schema() {
        let cmd = WorkerCommand::Connect {
            endpoint: "wss://rtc.example.test".to_owned(),
            token: "jwt-1".to_owned(),
            connection_id: "conn-1".to_owned(),
            initial_mic_muted: true,
            initial_playback_muted: false,
        };
        let json_cmd = serde_json::to_string(&cmd).unwrap();
        assert!(json_cmd.contains("\"type\":\"connect\""));
        let decoded_cmd: WorkerCommand = serde_json::from_str(&json_cmd).unwrap();
        assert_eq!(decoded_cmd, cmd);

        let audio_cmd = WorkerCommand::SetAudioSettings {
            input_device: Some("Mic 1".to_owned()),
            output_device: None,
            input_volume: 120,
            output_volume: 85,
            vad_enabled: true,
            vad_auto: false,
            vad_threshold: 35,
        };
        let json_audio_cmd = serde_json::to_string(&audio_cmd).unwrap();
        assert!(json_audio_cmd.contains("\"type\":\"set_audio_settings\""));
        let decoded_audio_cmd: WorkerCommand = serde_json::from_str(&json_audio_cmd).unwrap();
        assert_eq!(decoded_audio_cmd, audio_cmd);

        // Older parents omit the VAD fields: they default to "gate off, auto, slider 50".
        let legacy: WorkerCommand = serde_json::from_str(
            "{\"type\":\"set_audio_settings\",\"input_device\":null,\"output_device\":null,\"input_volume\":100,\"output_volume\":100}",
        )
        .unwrap();
        assert_eq!(
            legacy,
            WorkerCommand::SetAudioSettings {
                input_device: None,
                output_device: None,
                input_volume: 100,
                output_volume: 100,
                vad_enabled: false,
                vad_auto: true,
                vad_threshold: 50,
            }
        );
        let volume: WorkerCommand =
            serde_json::from_str("{\"type\":\"set_participant_volume\",\"user_id\":\"42\",\"volume\":150}").unwrap();
        assert_eq!(volume, WorkerCommand::SetParticipantVolume { user_id: "42".to_owned(), volume: 150 });

        let watch_some: WorkerCommand =
            serde_json::from_str("{\"type\":\"set_watched_video_track\",\"track_sid\":\"TR_cam_1\"}")
                .unwrap();
        assert_eq!(
            watch_some,
            WorkerCommand::SetWatchedVideoTrack {
                track_sid: Some("TR_cam_1".to_owned()),
            }
        );
        let watch_none: WorkerCommand =
            serde_json::from_str("{\"type\":\"set_watched_video_track\",\"track_sid\":null}")
                .unwrap();
        assert_eq!(
            watch_none,
            WorkerCommand::SetWatchedVideoTrack { track_sid: None }
        );

        for (ev, expected_type) in [
            (WorkerEvent::Connected, "\"type\":\"connected\""),
            (
                WorkerEvent::ScreenShareAudio {
                    request: 2,
                    active: false,
                    error: Some("No Windows playback device".to_owned()),
                },
                "\"type\":\"screen_share_audio\"",
            ),
            (
                WorkerEvent::Error {
                    message: "boom".to_owned(),
                },
                "\"type\":\"error\"",
            ),
            (
                WorkerEvent::Disconnected {
                    reason: "ClientInitiated".to_owned(),
                },
                "\"type\":\"disconnected\"",
            ),
            (
                WorkerEvent::TrackPublished {
                    participant_identity: "user-1".to_owned(),
                    participant_sid: "PA_1".to_owned(),
                    track_sid: "TR_pub_1".to_owned(),
                    source: "screen_share".to_owned(),
                },
                "\"type\":\"track_published\"",
            ),
            (
                WorkerEvent::TrackUnpublished {
                    participant_identity: "user-1".to_owned(),
                    participant_sid: "PA_1".to_owned(),
                    track_sid: "TR_pub_1".to_owned(),
                    source: "camera".to_owned(),
                },
                "\"type\":\"track_unpublished\"",
            ),
            (
                WorkerEvent::TrackSubscribed {
                    participant_identity: "user-1".to_owned(),
                    participant_sid: "PA_1".to_owned(),
                    track_sid: "TR_1".to_owned(),
                    source: "microphone".to_owned(),
                },
                "\"type\":\"track_subscribed\"",
            ),
            (
                WorkerEvent::TrackUnsubscribed {
                    participant_identity: "user-1".to_owned(),
                    participant_sid: "PA_1".to_owned(),
                    track_sid: "TR_1".to_owned(),
                    source: "screen_share_audio".to_owned(),
                },
                "\"type\":\"track_unsubscribed\"",
            ),
            (
                WorkerEvent::VideoFrame {
                    track_sid: "TR_cam_1".to_owned(),
                    width: 640,
                    height: 360,
                    rgba_b64: "AAAA".to_owned(),
                },
                "\"type\":\"video_frame\"",
            ),
        ] {
            let encoded = serde_json::to_string(&ev).unwrap();
            assert!(encoded.contains(expected_type));
            let decoded: WorkerEvent = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, ev);
        }
    }

    #[test]
    fn validate_connect_rejects_unsafe_urls_and_empty_secrets_without_leaking() {
        let secret_token = "super-secret-jwt-token";
        for bad_endpoint in [
            "ws://rtc.example.test",
            "https://rtc.example.test",
            "wss://user:secret@rtc.example.test",
            "wss://rtc.example.test?token=secret",
            "wss://rtc.example.test#frag",
        ] {
            let err = validate_connect(bad_endpoint, secret_token, "conn-1")
                .err()
                .expect("unsafe endpoint must be rejected");
            assert!(!err.contains("secret"));
            assert!(!err.contains(secret_token));
        }

        assert!(validate_connect("wss://rtc.example.test", "", "conn-1").is_err());
        assert!(validate_connect("wss://rtc.example.test", secret_token, "   ").is_err());

        for ok_endpoint in [
            "wss://rtc.example.test/rtc",
            "ws://127.0.0.1:7880",
            "ws://[::1]:7880",
            "ws://localhost:7880",
        ] {
            assert!(validate_connect(ok_endpoint, secret_token, "conn-1").is_ok());
        }
    }

    #[test]
    fn match_device_index_handles_exact_substring_and_ambiguous_queries() {
        let devices = ["Built-in Mic", "USB Headset Mic", "USB Headset Pro"];

        assert_eq!(match_device_index(None, &devices), None);
        assert_eq!(match_device_index(Some(""), &devices), None);
        assert_eq!(match_device_index(Some("   "), &devices), None);
        assert_eq!(match_device_index(Some("Mic"), &[]), None);

        // Exact case-insensitive match (with surrounding whitespace trimmed).
        assert_eq!(
            match_device_index(Some("  usb headset mic "), &devices),
            Some(1)
        );

        // Exact match takes precedence over substring matches.
        let exact_vs_sub = ["Mic", "Mic (USB)"];
        assert_eq!(match_device_index(Some("mic"), &exact_vs_sub), Some(0));

        // Unique case-insensitive substring fallback.
        assert_eq!(match_device_index(Some("built-in"), &devices), Some(0));
        assert_eq!(match_device_index(Some("pro"), &devices), Some(2));

        // Ambiguous or missing substring returns None.
        assert_eq!(match_device_index(Some("usb headset"), &devices), None);
        assert_eq!(match_device_index(Some("mic"), &devices), None);
        assert_eq!(match_device_index(Some("nonexistent"), &devices), None);
    }

    #[test]
    fn scaled_preview_uses_bgra_rows_and_forces_opaque_alpha() {
        let bgra = [1, 2, 3, 0, 9, 9, 9, 9, 4, 5, 6, 0];
        assert_eq!(
            scaled_preview_rgba(&bgra, 8, 1, 2, 320, 180),
            Some((1, 2, vec![3, 2, 1, 255, 6, 5, 4, 255]))
        );
        assert!(scaled_preview_rgba(&bgra[..11], 8, 1, 2, 320, 180).is_none());
    }

    #[test]
    fn scaled_preview_downscale_averages_source_pixels() {
        // 4x4 BGRA checkerboard of blue (BGR 200,0,0) and red (BGR 0,0,200).
        // Downscaling to 2x2 averages each 2x2 group of 2 blue + 2 red to purple (100, 0, 100).
        let mut bgra = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let at = (y * 4 + x) * 4;
                if (x + y) % 2 == 0 {
                    bgra[at] = 200;
                } else {
                    bgra[at + 2] = 200;
                }
                bgra[at + 3] = 0;
            }
        }
        let (w, h, rgba) = scaled_preview_rgba(&bgra, 16, 4, 4, 2, 2).expect("scaled");
        assert_eq!((w, h), (2, 2));
        assert_eq!(rgba.len(), 2 * 2 * 4);
        for px in rgba.chunks_exact(4) {
            assert_eq!(px, [100, 0, 100, 255]);
        }
    }

    #[test]
    fn compute_scaled_dimensions_preserves_aspect_ratio_and_bounds() {
        assert_eq!(compute_scaled_dimensions(0, 720, 960, 540), None);
        assert_eq!(compute_scaled_dimensions(1280, 0, 960, 540), None);
        assert_eq!(compute_scaled_dimensions(1280, 720, 0, 540), None);
        assert_eq!(compute_scaled_dimensions(1280, 720, 960, 0), None);

        // Within bounds: unchanged.
        assert_eq!(compute_scaled_dimensions(640, 360, 960, 540), Some((640, 360)));
        assert_eq!(compute_scaled_dimensions(960, 540, 960, 540), Some((960, 540)));

        // Landscape downscale.
        assert_eq!(compute_scaled_dimensions(1920, 1080, 960, 540), Some((960, 540)));
        assert_eq!(compute_scaled_dimensions(1280, 720, 960, 540), Some((960, 540)));

        // Portrait downscale constrained by max_h.
        assert_eq!(compute_scaled_dimensions(1080, 1920, 960, 540), Some((304, 540)));

        // Extreme aspect ratio clamps smaller dimension to >= 1.
        assert_eq!(compute_scaled_dimensions(4000, 1, 960, 540), Some((960, 1)));
    }

    #[test]
    fn worker_command_connect_debug_redacts_endpoint_and_token() {
        let cmd = WorkerCommand::Connect {
            endpoint: "wss://secret-voice.example.test/rtc".to_owned(),
            token: "super-secret-livekit-jwt-token".to_owned(),
            connection_id: "conn-123".to_owned(),
            initial_mic_muted: true,
            initial_playback_muted: false,
        };
        let rendered = format!("{cmd:?}");
        assert!(!rendered.contains("secret-voice.example.test"));
        assert!(!rendered.contains("super-secret-livekit-jwt-token"));
        assert!(rendered.contains("<redacted>"));
        assert!(rendered.contains("conn-123"));
    }

    #[test]
    fn worker_command_connect_initial_mic_muted_defaults_to_true_when_omitted() {
        let json = r#"{"type":"connect","endpoint":"wss://rtc.example.test","token":"jwt-1","connection_id":"conn-1"}"#;
        let decoded: WorkerCommand = serde_json::from_str(json).unwrap();
        assert_eq!(
            decoded,
            WorkerCommand::Connect {
                endpoint: "wss://rtc.example.test".to_owned(),
                token: "jwt-1".to_owned(),
                connection_id: "conn-1".to_owned(),
                initial_mic_muted: true,
                initial_playback_muted: false,
            }
        );
    }

    #[test]
    fn read_line_limited_rejects_oversized_lines() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let data = b"hello\nworld_too_long\n";
            let mut reader = BufReader::new(&data[..]);
            let mut buf = Vec::new();
            assert_eq!(
                read_line_limited(&mut reader, &mut buf, 5)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("hello")
            );
            let err = read_line_limited(&mut reader, &mut buf, 5)
                .await
                .expect_err("oversized line must fail");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        });
    }

    #[test]
    fn read_line_limited_resumes_partial_line_across_select_cancellation() {
        use tokio::io::AsyncWriteExt;

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (mut writer, reader_half) = tokio::io::duplex(64);
            let mut reader = BufReader::new(reader_half);
            let mut buf = Vec::new();
            let (notify_tx, mut notify_rx) = mpsc::channel::<()>(1);

            writer.write_all(b"{\"type\":\"set_mic").await.unwrap();
            writer.flush().await.unwrap();
            notify_tx.send(()).await.unwrap();

            tokio::select! {
                biased;
                _ = read_line_limited(&mut reader, &mut buf, 128) => {
                    panic!("incomplete line should not resolve before newline");
                }
                _ = notify_rx.recv() => {}
            }
            assert!(!buf.is_empty(), "partial bytes must remain in caller buffer");

            writer.write_all(b"_muted\",\"muted\":false}\n").await.unwrap();
            writer.flush().await.unwrap();

            let line = read_line_limited(&mut reader, &mut buf, 128)
                .await
                .unwrap()
                .expect("completed line");
            assert_eq!(line, r#"{"type":"set_mic_muted","muted":false}"#);
            assert!(buf.is_empty(), "caller buffer must be cleared after completing line");
        });
    }

    fn make_solid_bgra_4x4(bgra_pixel: [u8; 4], stride: usize) -> Vec<u8> {
        let mut buf = vec![0xAAu8; stride * 4];
        for row in 0..4 {
            for col in 0..4 {
                let off = row * stride + col * 4;
                buf[off..off + 4].copy_from_slice(&bgra_pixel);
            }
        }
        buf
    }

    #[test]
    fn remote_frames_convert_to_rgba_byte_order() {
        use livekit::webrtc::video_frame::VideoBuffer;
        // Pure red in BT.601 limited range (same values bgra_to_i420 produces for red).
        let mut i420 = I420Buffer::new(2, 2);
        {
            let (y, u, v) = i420.data_mut();
            y.fill(82);
            u.fill(90);
            v.fill(240);
        }
        let mut out = vec![0u8; 2 * 2 * 4];
        // Same call shape as the decode path: remote frames arrive as `Box<dyn VideoBuffer>`.
        let boxed: Box<dyn VideoBuffer> = Box::new(i420);
        boxed.to_argb(RGBA_MEMORY_ORDER, &mut out, 2 * 4, 2, 2);
        let px = &out[0..4];
        assert!(px[0] > 230 && px[1] < 30 && px[2] < 30, "expected red first in memory, got {px:?}");
        assert_eq!(px[3], 255, "alpha must be the last byte, got {px:?}");
    }

    #[test]
    fn libyuv_conversion_matches_scalar_within_rounding_and_scales() {
        use livekit::webrtc::video_frame::VideoBuffer;
        let (w, h) = (16_u32, 8_u32);
        let stride = 16 * 4 + 8; // padded rows
        let mut bgra = vec![0u8; stride * h as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let at = y * stride + x * 4;
                bgra[at] = (x * 16) as u8;
                bgra[at + 1] = (y * 30) as u8;
                bgra[at + 2] = 200;
                bgra[at + 3] = 255;
            }
        }
        let fast = bgra_to_i420_libyuv(&bgra, stride, w, h, w, h).expect("libyuv path");
        let mut slow = I420Buffer::new(w, h);
        {
            let (ys, us, vs) = slow.strides();
            let (yp, up, vp) = slow.data_mut();
            assert!(bgra_to_i420(&bgra, stride, w, h, yp, ys as usize, up, us as usize, vp, vs as usize));
        }
        let (fy, fu, fv) = fast.data();
        let (sy, su, sv) = slow.data();
        let close = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= 3);
        assert!(close(&fy[..(w * h) as usize], &sy[..(w * h) as usize]), "luma differs");
        assert!(close(&fu[..32], &su[..32]) && close(&fv[..32], &sv[..32]), "chroma differs");
        let scaled = bgra_to_i420_libyuv(&bgra, stride, w, h, 8, 4).expect("scaled");
        assert_eq!((scaled.width(), scaled.height()), (8, 4));
        assert!(bgra_to_i420_libyuv(&bgra[..stride], stride, w, h, w, h).is_none(), "short buffer must fall back");
    }

    #[test]
    fn bgra_to_i420_converts_white_black_and_color_with_padded_stride() {
        let stride = 20; // 4 * 4 + 4 padding bytes
        let y_stride = 6; // 4 + 2 padding bytes
        let u_stride = 3; // 2 + 1 padding byte
        let v_stride = 3;

        for (pixel, exp_y, exp_u, exp_v) in [
            ([255, 255, 255, 255], 235u8, 128u8, 128u8), // pure white
            ([0, 0, 0, 255], 16u8, 128u8, 128u8),        // pure black
            ([0, 0, 255, 255], 82u8, 90u8, 240u8),       // pure red (BGRA)
            ([255, 0, 0, 255], 41u8, 240u8, 110u8),      // pure blue (BGRA)
        ] {
            let bgra = make_solid_bgra_4x4(pixel, stride);
            let mut y = vec![0x55u8; y_stride * 4];
            let mut u = vec![0x55u8; u_stride * 2];
            let mut v = vec![0x55u8; v_stride * 2];

            assert!(bgra_to_i420(
                &bgra, stride, 4, 4, &mut y, y_stride, &mut u, u_stride, &mut v, v_stride
            ));

            for row in 0..4 {
                for col in 0..4 {
                    assert_eq!(y[row * y_stride + col], exp_y);
                }
                assert_eq!(y[row * y_stride + 4], 0x55);
                assert_eq!(y[row * y_stride + 5], 0x55);
            }
            for crow in 0..2 {
                for ccol in 0..2 {
                    assert_eq!(u[crow * u_stride + ccol], exp_u);
                    assert_eq!(v[crow * v_stride + ccol], exp_v);
                }
                assert_eq!(u[crow * u_stride + 2], 0x55);
                assert_eq!(v[crow * v_stride + 2], 0x55);
            }
        }
    }

    #[test]
    fn bgra_to_i420_rejects_invalid_dimensions_and_short_buffers_without_panicking() {
        let mut y = vec![0u8; 16];
        let mut u = vec![0u8; 4];
        let mut v = vec![0u8; 4];
        let bgra = vec![0u8; 64];

        // Invalid dimensions (< 2 or odd).
        assert!(!bgra_to_i420(&bgra, 16, 0, 4, &mut y, 4, &mut u, 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 4, 0, &mut y, 4, &mut u, 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 1, 4, &mut y, 4, &mut u, 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 3, 4, &mut y, 4, &mut u, 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 4, 3, &mut y, 4, &mut u, 2, &mut v, 2));

        // Invalid strides.
        assert!(!bgra_to_i420(&bgra, 12, 4, 4, &mut y, 4, &mut u, 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 4, 4, &mut y, 3, &mut u, 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 4, 4, &mut y, 4, &mut u, 1, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 4, 4, &mut y, 4, &mut u, 2, &mut v, 1));

        // Short buffers.
        assert!(!bgra_to_i420(&bgra[..63], 16, 4, 4, &mut y, 4, &mut u, 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 4, 4, &mut y[..15], 4, &mut u, 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 4, 4, &mut y, 4, &mut u[..3], 2, &mut v, 2));
        assert!(!bgra_to_i420(&bgra, 16, 4, 4, &mut y, 4, &mut u, 2, &mut v[..3], 2));
    }

    #[test]
    fn screen_share_quality_list_sources_and_active_speakers_json_round_trip() {
        let list_cmd = WorkerCommand::ListScreenSources;
        let list_json = serde_json::to_string(&list_cmd).unwrap();
        assert!(list_json.contains("\"type\":\"list_screen_sources\""));
        assert_eq!(serde_json::from_str::<WorkerCommand>(&list_json).unwrap(), list_cmd);

        // Legacy minimal SetScreenShare payload still deserializes with None defaults.
        let legacy: WorkerCommand =
            serde_json::from_str(r#"{"type":"set_screen_share","active":true,"with_audio":false}"#)
                .unwrap();
        assert_eq!(
            legacy,
            WorkerCommand::SetScreenShare {
                active: true,
                with_audio: false,
                source_id: None,
                source_kind: None,
                width: None,
                height: None,
                fps: None,
                codec: None,
                max_bitrate: None,
                video_encoder: None,
                scalability_mode: None,
                content_hint: None,
            }
        );

        let full = WorkerCommand::SetScreenShare {
            active: true,
            with_audio: true,
            source_id: Some(42),
            source_kind: Some("window".to_owned()),
            width: Some(1920),
            height: Some(1080),
            fps: Some(60),
            codec: Some("h264".to_owned()),
            max_bitrate: Some(6_000_000),
            video_encoder: None,
            scalability_mode: None,
            content_hint: None,
        };
        let full_json = serde_json::to_string(&full).unwrap();
        assert_eq!(serde_json::from_str::<WorkerCommand>(&full_json).unwrap(), full);

        let sources_ev = WorkerEvent::ScreenSources {
            sources: vec![ScreenSourceInfo {
                id: 7,
                kind: "screen".to_owned(),
                title: "Display 1".to_owned(),
                display_id: 1,
            }],
        };
        let s_json = serde_json::to_string(&sources_ev).unwrap();
        assert!(s_json.contains("\"type\":\"screen_sources\""));
        assert_eq!(serde_json::from_str::<WorkerEvent>(&s_json).unwrap(), sources_ev);

        let speakers_ev = WorkerEvent::ActiveSpeakers {
            speakers: vec![SpeakerInfo {
                participant_identity: "user_12345_sess".to_owned(),
                audio_level: 0.75,
            }],
        };
        let sp_json = serde_json::to_string(&speakers_ev).unwrap();
        assert!(sp_json.contains("\"type\":\"active_speakers\""));
        assert_eq!(serde_json::from_str::<WorkerEvent>(&sp_json).unwrap(), speakers_ev);
    }

    #[test]
    fn bgra_to_i420_scaled_downscales_cleanly() {
        let bgra = make_solid_bgra_4x4([0, 0, 255, 255], 16); // 4x4 pure red
        let mut y = vec![0u8; 4];
        let mut u = vec![0u8; 1];
        let mut v = vec![0u8; 1];
        assert!(bgra_to_i420_scaled(
            &bgra, 16, 4, 4, 2, 2, &mut y, 2, &mut u, 1, &mut v, 1
        ));
        assert_eq!(y, vec![82, 82, 82, 82]);
        assert_eq!(u, vec![90]);
        assert_eq!(v, vec![240]);
    }

    #[test]
    fn parse_video_codec_and_encoding_defaults() {
        assert_eq!(parse_video_codec(Some("H264")), VideoCodec::H264);
        assert_eq!(parse_video_codec(Some("vp8")), VideoCodec::VP8);
        assert_eq!(parse_video_codec(Some("vp9")), VideoCodec::VP9);
        assert_eq!(parse_video_codec(Some("av1")), VideoCodec::AV1);
        assert_eq!(parse_video_codec(Some("h265")), VideoCodec::H265);
        assert_eq!(parse_video_codec(Some("auto")), VideoCodec::H264);
        assert_eq!(parse_video_codec(None), VideoCodec::H264);
        assert_eq!(parse_content_hint(None), Some(DegradationPreference::MaintainFramerate));
        assert_eq!(parse_content_hint(Some("auto")), Some(DegradationPreference::MaintainFramerate));
        assert_eq!(parse_content_hint(Some("motion")), Some(DegradationPreference::MaintainFramerate));
        assert_eq!(parse_content_hint(Some("text")), Some(DegradationPreference::MaintainResolution));
        assert_eq!(parse_content_hint(Some("detail")), Some(DegradationPreference::MaintainResolution));
        assert_eq!(
            resolve_screen_share_degradation(Some("auto"), None, None),
            Some(DegradationPreference::MaintainResolution)
        );
        assert_eq!(
            resolve_screen_share_degradation(Some("motion"), None, None),
            Some(DegradationPreference::MaintainFramerate)
        );
        assert_eq!(
            resolve_scalability_mode(VideoCodec::H264, VideoEncoderBackend::Auto, Some("L1T3")),
            None
        );
        assert_eq!(
            resolve_scalability_mode(VideoCodec::VP8, VideoEncoderBackend::Auto, Some("L1T3")),
            None
        );
        assert_eq!(
            resolve_scalability_mode(VideoCodec::AV1, VideoEncoderBackend::Auto, None).as_deref(),
            Some("L1T3")
        );
        assert_eq!(
            resolve_scalability_mode(VideoCodec::VP9, VideoEncoderBackend::Hardware, None).as_deref(),
            Some("L1T1")
        );
        use livekit::webrtc::video_codec::VideoCodec as RtcVideoCodec;
        assert_eq!(
            select_supported_video_codec(
                VideoCodec::H265,
                &[RtcVideoCodec::VP8, RtcVideoCodec::H264, RtcVideoCodec::VP9],
            ),
            VideoCodec::H264
        );
        assert_eq!(
            select_supported_video_codec(
                VideoCodec::AV1,
                &[RtcVideoCodec::VP8, RtcVideoCodec::VP9],
            ),
            VideoCodec::VP9
        );

        let (fps, enc) = resolve_screen_share_encoding(Some(1920), Some(1080), Some(60), None);
        assert_eq!(fps, 60);
        assert_eq!(enc.max_bitrate, 6_000_000);
        assert_eq!(enc.max_framerate, 60.0);

        let (fps120, enc120) = resolve_screen_share_encoding(Some(1920), Some(1080), Some(120), None);
        assert_eq!(fps120, 120);
        assert_eq!(enc120.max_bitrate, 8_000_000);
        assert_eq!(enc120.max_framerate, 120.0);
    }

    #[test]
    fn camera_commands_and_events_json_round_trip() {
        let list_cmd = WorkerCommand::ListCameras;
        let list_json = serde_json::to_string(&list_cmd).unwrap();
        assert!(list_json.contains("\"type\":\"list_cameras\""));
        assert_eq!(serde_json::from_str::<WorkerCommand>(&list_json).unwrap(), list_cmd);

        let set_cmd = WorkerCommand::SetCamera {
            active: true,
            device_id: Some("fake-camera".to_owned()),
            width: Some(1280),
            height: Some(720),
            fps: Some(30),
            codec: Some("vp8".to_owned()),
            max_bitrate: Some(2_500_000),
        };
        let set_json = serde_json::to_string(&set_cmd).unwrap();
        assert!(set_json.contains("\"type\":\"set_camera\""));
        assert_eq!(serde_json::from_str::<WorkerCommand>(&set_json).unwrap(), set_cmd);

        let devices_ev = WorkerEvent::CameraDevices {
            devices: vec![CameraDeviceInfo {
                id: "fake-camera".to_owned(),
                name: "Fluxer Test Camera (Fake)".to_owned(),
            }],
        };
        let d_json = serde_json::to_string(&devices_ev).unwrap();
        assert!(d_json.contains("\"type\":\"camera_devices\""));
        assert_eq!(serde_json::from_str::<WorkerEvent>(&d_json).unwrap(), devices_ev);

        let state_ev = WorkerEvent::CameraState {
            request: 3,
            active: false,
            error: Some("No camera device found".to_owned()),
        };
        let st_json = serde_json::to_string(&state_ev).unwrap();
        assert!(st_json.contains("\"type\":\"camera_state\""));
        assert_eq!(serde_json::from_str::<WorkerEvent>(&st_json).unwrap(), state_ev);
    }
}
