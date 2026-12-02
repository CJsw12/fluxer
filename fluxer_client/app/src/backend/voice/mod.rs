//! Voice session ownership, gateway `VOICE_SERVER_UPDATE` / `VOICE_STATE_UPDATE`
//! routing, and media task lifecycle.
//!
//! Credentials (`VoiceCredentials`) issued by `VOICE_SERVER_UPDATE` are kept
//! strictly private to this module, redacted in `Debug`, and never placed in
//! `ClientState`, `VoiceSnapshot`, `UiEvent`, or logs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use fluxer_client_core::gateway::{GatewayHandle, VoiceStateUpdate};
use fluxer_client_core::rest::SecretToken;
use fluxer_client_core::state::{ClientState, Snowflake, bits};
use fluxer_client_core::voice::{
    DecodedVideoFrame, LatestVideoFrameQueue, ScreenShareCodecTracker, VideoCodec,
};
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use url::Url;

use super::{Backend, UiEvent, lock};
use reconnect::VoiceReconnectPolicy;

/// Deletes the server-side stream preview JPEG of a connection. Arguments are
/// `(guild, channel, connection_id, previous upload task to wait for)`.
pub(crate) type PreviewCleaner =
    Arc<dyn Fn(Option<Snowflake>, Snowflake, String, Option<JoinHandle<()>>) -> JoinHandle<()> + Send + Sync>;

/// Public, UI-safe voice connection phase (contains no credentials).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum VoiceConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
    Failed(VoiceFailure),
}

/// Explicit failure reasons for a voice connection attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceFailure {
    UnsupportedE2ee,
    UnsupportedP2pMesh,
    InvalidServerUpdate(&'static str),
    TransportFailed(String),
    GatewayUnavailable,
}

impl fmt::Display for VoiceFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedE2ee => write!(f, "End-to-end encrypted voice channels are not supported yet"),
            Self::UnsupportedP2pMesh => write!(f, "Peer-to-peer mesh voice channels are not supported yet"),
            Self::InvalidServerUpdate(reason) => write!(f, "Invalid voice server update: {reason}"),
            Self::TransportFailed(reason) => write!(f, "Voice transport failed: {reason}"),
            Self::GatewayUnavailable => write!(f, "Gateway connection is not available"),
        }
    }
}

/// Source kind of a subscribed remote track, matching LiveKit `TrackSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[allow(dead_code)]
pub enum VoiceTrackSource {
    Microphone,
    Camera,
    ScreenShare,
    ScreenShareAudio,
    Unknown,
}

/// Parses a LiveKit participant identity (`"user_<uid>_<session>"`, `"<uid>:<session>"`,
/// or `"<uid>"`) into the corresponding Fluxer user `Snowflake`.
pub fn parse_participant_user_id(identity: &str) -> Option<Snowflake> {
    let trimmed = identity.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("user_") {
        let uid_part = rest.split(['_', ':']).next()?;
        return Snowflake::parse(uid_part);
    }
    let uid_part = trimmed.split(':').next()?;
    Snowflake::parse(uid_part)
}

/// Enumerated desktop/window capture source returned by `fluxer_voice_worker`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScreenSourceInfo {
    pub id: u64,
    pub kind: String,
    pub title: String,
    pub display_id: i64,
}

/// Enumerated camera capture device returned by `fluxer_voice_worker`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CameraDeviceInfo {
    pub id: String,
    pub name: String,
}

/// Camera capture and encoding options sent to `fluxer_voice_worker`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CameraOptions {
    pub device_id: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub codec: Option<String>,
    pub max_bitrate: Option<u64>,
}

/// Screen-share encoding and capture source options sent to `fluxer_voice_worker`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenShareOptions {
    pub with_audio: bool,
    pub with_preview: bool,
    pub source_id: Option<u64>,
    pub source_kind: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub codec: Option<String>,
    pub max_bitrate: Option<u64>,
    /// Advanced > Encoder path as `hardware` | `software` (filled from [`ScreenShareEncoderPrefs`]).
    pub video_encoder: Option<String>,
    /// Advanced > SVC mode as an RTP scalability mode (`L1T1`, `L1T3`).
    pub scalability_mode: Option<String>,
    /// Advanced > Content hint (`motion` | `detail` | `text`).
    pub content_hint: Option<String>,
}

/// Advanced-tab screen share encoder picks (`screenShareEncoderMode` / `screenShareScalabilityMode` /
/// `screenShareContentHint`), applied to every share the backend starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenShareEncoderPrefs {
    pub video_encoder: Option<String>,
    pub scalability_mode: Option<String>,
    pub content_hint: Option<String>,
}

impl ScreenShareEncoderPrefs {
    /// Maps the stored combobox labels (`Prefer hardware`, `Single layer`, `Motion`, ...) to wire values.
    pub fn from_choices(encoder_path: &str, svc_mode: &str, content_hint: &str) -> Self {
        Self {
            video_encoder: match encoder_path {
                "Prefer hardware" => Some("hardware"),
                "Prefer software" => Some("software"),
                _ => None,
            }
            .map(str::to_owned),
            scalability_mode: match svc_mode {
                "Single layer" => Some("L1T1"),
                "Temporal layers" => Some("L1T3"),
                _ => None,
            }
            .map(str::to_owned),
            content_hint: match content_hint {
                "Motion" => Some("motion"),
                "Detail" => Some("detail"),
                "Text" => Some("text"),
                _ => None,
            }
            .map(str::to_owned),
        }
    }
}

/// Active speaker audio-level entry forwarded from LiveKit `ActiveSpeakersChanged`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SpeakerInfo {
    pub participant_identity: String,
    pub audio_level: f32,
}

/// Stable ownership key for a remote track subscription.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TrackSubscriptionKey {
    pub participant_identity: String,
    pub participant_sid: String,
    pub track_sid: String,
    pub source: VoiceTrackSource,
}

/// Public voice presence for one user in a guild or DM voice channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelVoiceMember {
    pub user_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub channel_id: Snowflake,
    pub session_id: String,
    pub connection_id: Option<String>,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub self_video: bool,
    pub self_stream: bool,
    pub mute: bool,
    pub deaf: bool,
    pub suppress: bool,
}

/// UI-safe snapshot of the current voice session and channel members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceSnapshot {
    pub state: VoiceConnectionState,
    pub guild_id: Option<Snowflake>,
    pub channel_id: Option<Snowflake>,
    pub connection_id: Option<String>,
    pub attempt_id: u64,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub should_unmute_on_undeafen: bool,
    /// Push-to-mute key currently held (official `UserAreaState.effectiveMuted`).
    pub push_to_mute: bool,
    pub self_video: bool,
    pub self_stream: bool,
    pub screen_share_audio: bool,
    pub server_mute: bool,
    pub server_deaf: bool,
    pub speak_denied: bool,
    pub screen_share_codec: ScreenShareCodecTracker,
    pub subscribed_tracks: Vec<TrackSubscriptionKey>,
    pub published_tracks: Vec<TrackSubscriptionKey>,
    pub watched_video_track: Option<TrackSubscriptionKey>,
    /// All actively watched remote video tracks (multi-stream + auto-played remote cameras, capped at 6).
    pub watched_video_tracks: Vec<TrackSubscriptionKey>,
    /// Per-user `viewer_stream_keys` reported by gateway `VOICE_STATE_UPDATE` (spectator list).
    pub viewer_stream_keys: BTreeMap<Snowflake, Vec<String>>,
    pub screen_sources: Vec<ScreenSourceInfo>,
    pub camera_devices: Vec<CameraDeviceInfo>,
    pub screen_source_thumbnails: BTreeMap<(String, u64), Arc<gpui_kit::RenderImage>>,
    pub active_speakers: BTreeSet<Snowflake>,
    /// Entrance-effect playback keeps the speaking ring on until this instant (`EntranceSoundPlaybackEngine`:
    /// effect duration + 80 ms). Owned by the view, so a manager snapshot starts empty.
    pub entrance_speaking_until: BTreeMap<Snowflake, std::time::Instant>,
    /// Quantized audio level per speaking participant (`0..=1000`, representing `0.0..=1.0`).
    pub audio_levels: BTreeMap<Snowflake, u16>,
    pub channel_members: BTreeMap<(Option<Snowflake>, Snowflake), ChannelVoiceMember>,
    /// Users whose playback the local user muted (session memory only, like the official client's per-user mute).
    pub playback_muted_users: BTreeSet<Snowflake>,
    /// Per-user playback volumes other than 100% (session memory only).
    pub user_volumes: BTreeMap<Snowflake, u16>,
    /// Rejoin attempts started in the current automatic-reconnect outage (0 when healthy).
    pub reconnect_attempt: u32,
}

impl Default for VoiceSnapshot {
    fn default() -> Self {
        Self {
            state: VoiceConnectionState::Disconnected,
            guild_id: None,
            channel_id: None,
            connection_id: None,
            attempt_id: 0,
            self_mute: false,
            self_deaf: false,
            should_unmute_on_undeafen: false,
            push_to_mute: false,
            self_video: false,
            self_stream: false,
            screen_share_audio: false,
            server_mute: false,
            server_deaf: false,
            speak_denied: false,
            screen_share_codec: ScreenShareCodecTracker::default(),
            subscribed_tracks: Vec::new(),
            published_tracks: Vec::new(),
            watched_video_track: None,
            watched_video_tracks: Vec::new(),
            viewer_stream_keys: BTreeMap::new(),
            screen_sources: Vec::new(),
            camera_devices: Vec::new(),
            screen_source_thumbnails: BTreeMap::new(),
            active_speakers: BTreeSet::new(),
            entrance_speaking_until: BTreeMap::new(),
            audio_levels: BTreeMap::new(),
            channel_members: BTreeMap::new(),
            playback_muted_users: BTreeSet::new(),
            user_volumes: BTreeMap::new(),
            reconnect_attempt: 0,
        }
    }
}

impl VoiceSnapshot {
    /// Returns users currently watching `streamer_user_id`'s screen share (`useStreamSpectators.ts`).
    pub fn stream_spectators(&self, streamer_user_id: Snowflake) -> Vec<Snowflake> {
        let streamer = self
            .channel_members
            .values()
            .find(|m| m.user_id == streamer_user_id && m.self_stream);
        let Some(conn_id) = streamer.and_then(|m| m.connection_id.as_deref()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (&uid, keys) in &self.viewer_stream_keys {
            if uid == streamer_user_id {
                continue;
            }
            if keys.iter().any(|k| k == conn_id || k.contains(conn_id)) {
                out.push(uid);
            }
        }
        out
    }

    /// True while the session is rejoining after an unexpected drop
    /// (shown as "Reconnecting…" instead of "Connecting…").
    pub fn is_reconnecting(&self) -> bool {
        self.state == VoiceConnectionState::Reconnecting
            || (self.state == VoiceConnectionState::Connecting && self.reconnect_attempt > 0)
    }

    /// True when `user_id` is currently reported in LiveKit `ActiveSpeakersChanged` or while an entrance
    /// effect of that user is playing.
    pub fn is_speaking(&self, user_id: Snowflake) -> bool {
        self.active_speakers.contains(&user_id) || self.is_entrance_speaking(user_id, std::time::Instant::now())
    }

    /// True while `user_id`'s entrance effect keeps the speaking indicator on at `now`.
    pub fn is_entrance_speaking(&self, user_id: Snowflake, now: std::time::Instant) -> bool {
        self.entrance_speaking_until.get(&user_id).is_some_and(|until| *until > now)
    }

    /// Quantized audio level (`0..=1000`) for `user_id` (`0` when not speaking).
    pub fn audio_level_milli(&self, user_id: Snowflake) -> u16 {
        self.audio_levels.get(&user_id).copied().unwrap_or(0)
    }
    /// Members currently present in `channel_id`, sorted by user id.
    pub fn members_in_channel(&self, channel_id: Snowflake) -> Vec<ChannelVoiceMember> {
        self.channel_members
            .values()
            .filter(|m| m.channel_id == channel_id)
            .cloned()
            .collect()
    }

    /// Effective microphone muted state (`UserAreaState.ts:selectUserAreaMicrophoneState`).
    pub fn effective_muted(&self) -> bool {
        self.self_mute
            || self.push_to_mute
            || self.self_deaf
            || self.server_mute
            || self.server_deaf
            || self.speak_denied
    }

    /// Effective speaker deafened state.
    pub fn effective_deafened(&self) -> bool {
        self.self_deaf || self.server_deaf
    }

    /// True when moderator mute/deaf or channel permissions lock local unmute (`UserAreaState.ts:30`).
    pub fn mute_toggle_locked(&self) -> bool {
        self.server_mute || self.server_deaf || self.speak_denied
    }
}

/// Server-issued LiveKit credentials for a single voice attempt.
/// Never exposed to UI, `ClientState`, or logs.
#[allow(dead_code)]
pub(crate) struct VoiceCredentials {
    pub(crate) attempt_id: u64,
    pub(crate) guild_id: Option<Snowflake>,
    pub(crate) channel_id: Snowflake,
    pub(crate) connection_id: String,
    pub(crate) endpoint: String,
    pub(crate) token: SecretToken,
    pub(crate) initial_mic_muted: bool,
    pub(crate) initial_playback_muted: bool,
}

impl fmt::Debug for VoiceCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceCredentials")
            .field("attempt_id", &self.attempt_id)
            .field("guild_id", &self.guild_id)
            .field("channel_id", &self.channel_id)
            .field("connection_id", &self.connection_id)
            .field("endpoint", &"<redacted>")
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Events emitted by an active `VoiceRoom` implementation (e.g. remote track
/// subscription changes or unexpected worker termination).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum VoiceRoomEvent {
    TracksChanged,
    ScreenShareAudio { request: u64, active: bool, error: Option<String> },
    Disconnected(String),
    VideoFrameReady,
    ScreenSources(Vec<ScreenSourceInfo>),
    CameraDevices(Vec<CameraDeviceInfo>),
    CameraState { request: u64, active: bool, error: Option<String> },
    ScreenSourceThumbnail {
        id: u64,
        kind: String,
        image: Arc<gpui_kit::RenderImage>,
    },
    ActiveSpeakers(Vec<SpeakerInfo>),
    #[cfg(test)]
    VideoFrame {
        track_sid: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
}

/// User-configured voice input/output devices and volumes (`0..=200`).
///
/// The VAD fields only take effect in the native audio engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceAudioSettings {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub input_volume: u16,
    pub output_volume: u16,
    /// Voice-activity gate on (transmit mode is voice activity, not push-to-talk).
    pub vad_enabled: bool,
    /// Auto-set activity threshold from the tracked noise floor.
    pub vad_auto: bool,
    /// Official threshold slider (`0..=100`).
    pub vad_threshold: u8,
}

impl Default for VoiceAudioSettings {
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

impl VoiceAudioSettings {
    fn normalize_device(device: Option<String>) -> Option<String> {
        device.and_then(|d| {
            if d.trim().is_empty() {
                None
            } else {
                Some(d)
            }
        })
    }

    pub(crate) fn normalized(self) -> Self {
        Self {
            input_device: Self::normalize_device(self.input_device),
            output_device: Self::normalize_device(self.output_device),
            input_volume: self.input_volume.min(200),
            output_volume: self.output_volume.min(200),
            vad_enabled: self.vad_enabled,
            vad_auto: self.vad_auto,
            vad_threshold: self.vad_threshold.min(100),
        }
    }
}

/// Active media room handle owned by the backend session.
pub(crate) trait VoiceRoom: Send + Sync {
    fn set_microphone_muted(&self, muted: bool);
    fn set_playback_muted(&self, muted: bool);
    fn set_screen_share(&self, active: bool, with_audio: bool);
    fn set_screen_share_with_options(&self, active: bool, opts: &ScreenShareOptions) {
        self.set_screen_share(active, opts.with_audio);
    }
    fn request_screen_sources(&self) {}
    fn screen_share_request_id(&self) -> Option<u64> {
        None
    }
    fn set_camera(&self, _active: bool, _opts: &CameraOptions) {}
    fn request_camera_devices(&self) {}
    fn camera_request_id(&self) -> Option<u64> {
        None
    }
    fn take_pending_local_camera_frame(&self) -> Option<(u64, u32, u32, Vec<u8>)> {
        None
    }
    fn set_audio_settings(&self, _settings: &VoiceAudioSettings) {}
    /// Mutes or unmutes one remote participant's playback (the worker matches `user_id` to identities).
    fn set_user_playback_muted(&self, _user_id: &str, _muted: bool) {}
    /// Sets one remote participant's playback volume (`0..=200`; native audio engine only).
    fn set_user_volume(&self, _user_id: &str, _volume: u16) {}
    fn set_watched_video_track(&self, _track_sid: Option<String>) {}
    fn set_watched_video_tracks(&self, track_sids: Vec<String>) {
        self.set_watched_video_track(track_sids.into_iter().next());
    }
    fn subscribed_tracks(&self) -> Vec<TrackSubscriptionKey> {
        Vec::new()
    }
    fn published_tracks(&self) -> Vec<TrackSubscriptionKey> {
        self.subscribed_tracks()
    }
    fn take_event_rx(&self) -> Option<mpsc::UnboundedReceiver<VoiceRoomEvent>> {
        None
    }
    fn take_pending_video_frame(&self) -> Option<(String, u32, u32, Vec<u8>)> {
        None
    }
    fn take_pending_video_frames(&self) -> Vec<(String, u32, u32, Vec<u8>)> {
        self.take_pending_video_frame().into_iter().collect()
    }
    fn take_pending_local_video_frame(&self) -> Option<(u64, u32, u32, Vec<u8>)> {
        None
    }
    fn close(&self);
}

/// Factory that turns server-issued credentials into an active `VoiceRoom`.
pub(crate) trait VoiceTransport: Send + Sync {
    fn connect(
        &self,
        credentials: VoiceCredentials,
    ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn VoiceRoom>, String>> + Send>>;
}

/// Test transport whose joins always fail (the app uses `MissingWorkerVoiceTransport` instead).
#[cfg(test)]
pub(crate) struct UnconfiguredVoiceTransport;

#[cfg(test)]
impl VoiceTransport for UnconfiguredVoiceTransport {
    fn connect(
        &self,
        _credentials: VoiceCredentials,
    ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn VoiceRoom>, String>> + Send>> {
        Box::pin(async { Err("native LiveKit voice transport is not wired yet".to_owned()) })
    }
}

/// Transport used when the voice worker executable could not be found at startup: every join fails with
/// the places that were tried (see `voice_ipc::WorkerLookup::failure_message`).
pub(crate) struct MissingWorkerVoiceTransport {
    message: String,
}

impl MissingWorkerVoiceTransport {
    pub(crate) fn new(message: String) -> Self {
        Self { message }
    }
}

impl VoiceTransport for MissingWorkerVoiceTransport {
    fn connect(
        &self,
        _credentials: VoiceCredentials,
    ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn VoiceRoom>, String>> + Send>> {
        let message = self.message.clone();
        Box::pin(async move { Err(message) })
    }
}
mod backend_api;
mod camera;
mod gateway;
mod manager;
mod reconnect;
mod screen_share;
#[cfg(test)]
mod tests;

pub(crate) use gateway::{on_gateway_dispatch, on_gateway_ready, on_gateway_reset};
pub(crate) use manager::VoiceManager;
use gateway::*;
use manager::*;

