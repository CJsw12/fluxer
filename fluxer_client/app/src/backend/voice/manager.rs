//! `VoiceManager` session state machine, owned media tasks and gateway payload parsing.

use super::*;

/// Room + microphone + screen share + per-track playback tasks owned by the current voice attempt.
pub(super) struct OwnedVoiceMedia {
    pub(super) room: Arc<dyn VoiceRoom>,
    pub(super) mic_task: Option<JoinHandle<()>>,
    pub(super) screen_share_video_task: Option<JoinHandle<()>>,
    pub(super) screen_share_audio_task: Option<JoinHandle<()>>,
    pub(super) event_task: Option<JoinHandle<()>>,
    pub(super) playback_tasks: BTreeMap<TrackSubscriptionKey, JoinHandle<()>>,
    pub(super) closed: bool,
}

impl OwnedVoiceMedia {
    pub(super) fn new(room: Arc<dyn VoiceRoom>) -> Self {
        Self {
            room,
            mic_task: None,
            screen_share_video_task: None,
            screen_share_audio_task: None,
            event_task: None,
            playback_tasks: BTreeMap::new(),
            closed: false,
        }
    }

    pub(super) fn set_event_task(&mut self, task: JoinHandle<()>) {
        if let Some(prev) = self.event_task.replace(task) {
            prev.abort();
        }
    }

    #[allow(dead_code)]
    pub(super) fn set_mic_task(&mut self, task: JoinHandle<()>) {
        if let Some(prev) = self.mic_task.replace(task) {
            prev.abort();
        }
    }

    #[allow(dead_code)]
    pub(super) fn set_screen_share_tasks(
        &mut self,
        video_task: Option<JoinHandle<()>>,
        audio_task: Option<JoinHandle<()>>,
    ) {
        if let Some(prev) = std::mem::replace(&mut self.screen_share_video_task, video_task) {
            prev.abort();
        }
        if let Some(prev) = std::mem::replace(&mut self.screen_share_audio_task, audio_task) {
            prev.abort();
        }
    }

    pub(super) fn stop_screen_share_audio(&mut self) -> Option<JoinHandle<()>> {
        let task = self.screen_share_audio_task.take()?;
        task.abort();
        Some(task)
    }

    pub(super) fn stop_screen_share(&mut self) -> Vec<JoinHandle<()>> {
        let mut handles = Vec::new();
        if let Some(task) = self.screen_share_video_task.take() {
            task.abort();
            handles.push(task);
        }
        if let Some(task) = self.screen_share_audio_task.take() {
            task.abort();
            handles.push(task);
        }
        handles
    }

    #[allow(dead_code)]
    pub(super) fn insert_playback_task(&mut self, key: TrackSubscriptionKey, task: JoinHandle<()>) {
        if let Some(prev) = self.playback_tasks.insert(key, task) {
            prev.abort();
        }
    }

    #[allow(dead_code)]
    pub(super) fn remove_playback_task(&mut self, key: &TrackSubscriptionKey) -> bool {
        if let Some(task) = self.playback_tasks.remove(key) {
            task.abort();
            true
        } else {
            false
        }
    }

    pub(super) fn subscribed_keys(&self) -> Vec<TrackSubscriptionKey> {
        let mut keys: BTreeSet<TrackSubscriptionKey> = self.playback_tasks.keys().cloned().collect();
        keys.extend(self.room.subscribed_tracks());
        keys.into_iter().collect()
    }

    pub(super) fn published_keys(&self) -> Vec<TrackSubscriptionKey> {
        let mut keys: BTreeSet<TrackSubscriptionKey> = self.playback_tasks.keys().cloned().collect();
        keys.extend(self.room.published_tracks());
        keys.into_iter().collect()
    }

    pub(super) fn shutdown(&mut self) -> Vec<JoinHandle<()>> {
        let mut handles = Vec::new();
        if let Some(task) = self.mic_task.take() {
            task.abort();
            handles.push(task);
        }
        if let Some(task) = self.event_task.take() {
            task.abort();
            handles.push(task);
        }
        handles.extend(self.stop_screen_share());
        for (_, task) in std::mem::take(&mut self.playback_tasks) {
            task.abort();
            handles.push(task);
        }
        if !self.closed {
            self.closed = true;
            self.room.close();
        }
        handles
    }
}

impl Drop for OwnedVoiceMedia {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

pub(super) enum ParsedVoiceServerUpdate {
    UnsupportedE2ee {
        guild_id: Option<Snowflake>,
        channel_id: Option<Snowflake>,
    },
    UnsupportedP2pMesh {
        guild_id: Option<Snowflake>,
        channel_id: Option<Snowflake>,
    },
    Sfu {
        guild_id: Option<Snowflake>,
        channel_id: Option<Snowflake>,
        endpoint: String,
        token: SecretToken,
        connection_id: String,
    },
}

impl ParsedVoiceServerUpdate {
    pub(super) fn guild_id(&self) -> Option<Snowflake> {
        match self {
            Self::UnsupportedE2ee { guild_id, .. }
            | Self::UnsupportedP2pMesh { guild_id, .. }
            | Self::Sfu { guild_id, .. } => *guild_id,
        }
    }

    pub(super) fn channel_id(&self) -> Option<Snowflake> {
        match self {
            Self::UnsupportedE2ee { channel_id, .. }
            | Self::UnsupportedP2pMesh { channel_id, .. }
            | Self::Sfu { channel_id, .. } => *channel_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedVoiceStateUpdate {
    pub(super) user_id: Snowflake,
    pub(super) guild_id: Option<Snowflake>,
    pub(super) channel_id: Option<Snowflake>,
    pub(super) session_id: String,
    pub(super) connection_id: Option<String>,
    pub(super) self_mute: bool,
    pub(super) self_deaf: bool,
    pub(super) self_video: bool,
    pub(super) self_stream: bool,
    pub(super) mute: bool,
    pub(super) deaf: bool,
    pub(super) suppress: bool,
    pub(super) viewer_stream_keys: Vec<String>,
}

/// Backend-owned voice state machine and media handle owner.
pub(crate) struct VoiceManager {
    pub(super) transport: Arc<dyn VoiceTransport>,
    pub(super) gateway_session_id: Option<String>,
    pub(super) state: VoiceConnectionState,
    pub(super) guild_id: Option<Snowflake>,
    pub(super) channel_id: Option<Snowflake>,
    pub(super) connection_id: Option<String>,
    /// Last accepted voice server endpoint (kept private, never exposed in `VoiceSnapshot`).
    pub(super) endpoint: Option<String>,
    pub(super) attempt_id: u64,
    pub(super) self_mute: bool,
    pub(super) self_deaf: bool,
    pub(super) should_unmute_on_undeafen: bool,
    pub(super) self_video: bool,
    pub(super) self_stream: bool,
    pub(super) screen_share_audio: bool,
    pub(super) server_mute: bool,
    pub(super) server_deaf: bool,
    pub(super) speak_denied: bool,
    pub(super) screen_share_codec: ScreenShareCodecTracker,
    pub(super) audio_settings: VoiceAudioSettings,
    pub(super) connect_task: Option<JoinHandle<()>>,
    pub(super) media: Option<OwnedVoiceMedia>,
    pub(super) watched_video_track: Option<TrackSubscriptionKey>,
    pub(super) watched_video_tracks: Vec<TrackSubscriptionKey>,
    pub(super) video_frame_queue: LatestVideoFrameQueue,
    pub(super) extra_video_frames: std::collections::BTreeMap<String, DecodedVideoFrame>,
    pub(super) viewer_stream_keys: BTreeMap<Snowflake, Vec<String>>,
    pub(super) local_screen_preview: Option<(u64, DecodedVideoFrame)>,
    pub(super) local_camera_preview: Option<(u64, DecodedVideoFrame)>,
    pub(super) last_screen_preview_upload: Option<std::time::Instant>,
    pub(super) screen_preview_request_task: Option<JoinHandle<()>>,
    pub(super) screen_sources: Vec<ScreenSourceInfo>,
    pub(super) camera_devices: Vec<CameraDeviceInfo>,
    pub(super) last_camera_options: CameraOptions,
    pub(super) standalone_camera_preview: Option<crate::backend::voice_ipc::StandaloneCameraPreview>,
    pub(super) standalone_camera_frame: Option<DecodedVideoFrame>,
    pub(super) standalone_camera_error: Option<String>,
    screen_source_thumbnails: BTreeMap<(String, u64), Arc<gpui_kit::RenderImage>>,
    pub(super) active_speakers: BTreeSet<Snowflake>,
    pub(super) audio_levels: BTreeMap<Snowflake, u16>,
    pub(super) last_screen_share_options: ScreenShareOptions,
    /// Advanced > Encoder path / SVC mode / Content hint, applied to every screen share this backend starts.
    pub(super) screen_share_encoder: ScreenShareEncoderPrefs,
    pub(super) channel_members: BTreeMap<(Option<Snowflake>, Snowflake), ChannelVoiceMember>,
    pub(super) playback_muted_users: BTreeSet<Snowflake>,
    pub(super) user_volumes: BTreeMap<Snowflake, u16>,
    /// Push-to-talk gate: `None` = voice activity mode, `Some(open)` = PTT mode with the key state.
    pub(super) ptt_gate: Option<bool>,
    /// Push-to-mute key held (`HoldSources.pushToMuteHeld`): reported as `self_mute` without touching the manual mute.
    pub(super) ptm_held: bool,
    pub(super) reconnect: VoiceReconnectPolicy,
    pub(super) preview_cleaner: Option<PreviewCleaner>,
    /// Screen share (source and quality) that was live when the transport dropped;
    /// restarted once the automatic rejoin is connected again (official
    /// `prepareScreenShareReconnect` / `restoreScreenShareAfterReconnect`).
    pub(super) pending_screen_share_restore: Option<ScreenShareOptions>,
    /// When the transport dropped with a screen share to restore (timing log only).
    pub(super) screen_share_drop_at: Option<std::time::Instant>,
}

impl VoiceManager {
    pub(crate) fn new(transport: Arc<dyn VoiceTransport>) -> Self {
        Self {
            transport,
            gateway_session_id: None,
            state: VoiceConnectionState::Disconnected,
            guild_id: None,
            channel_id: None,
            connection_id: None,
            endpoint: None,
            attempt_id: 0,
            self_mute: false,
            self_deaf: false,
            should_unmute_on_undeafen: false,
            self_video: false,
            self_stream: false,
            screen_share_audio: false,
            server_mute: false,
            server_deaf: false,
            speak_denied: false,
            screen_share_codec: ScreenShareCodecTracker::default(),
            audio_settings: VoiceAudioSettings::default(),
            connect_task: None,
            media: None,
            watched_video_track: None,
            watched_video_tracks: Vec::new(),
            video_frame_queue: LatestVideoFrameQueue::new(),
            extra_video_frames: std::collections::BTreeMap::new(),
            viewer_stream_keys: BTreeMap::new(),
            local_screen_preview: None,
            local_camera_preview: None,
            last_screen_preview_upload: None,
            screen_preview_request_task: None,
            screen_sources: Vec::new(),
            camera_devices: Vec::new(),
            last_camera_options: CameraOptions::default(),
            standalone_camera_preview: None,
            standalone_camera_frame: None,
            standalone_camera_error: None,
            screen_source_thumbnails: BTreeMap::new(),
            active_speakers: BTreeSet::new(),
            audio_levels: BTreeMap::new(),
            last_screen_share_options: ScreenShareOptions::default(),
            screen_share_encoder: ScreenShareEncoderPrefs::default(),
            channel_members: BTreeMap::new(),
            playback_muted_users: BTreeSet::new(),
            user_volumes: BTreeMap::new(),
            ptt_gate: None,
            ptm_held: false,
            reconnect: VoiceReconnectPolicy::default(),
            preview_cleaner: None,
            pending_screen_share_restore: None,
            screen_share_drop_at: None,
        }
    }

    pub(crate) fn snapshot(&self) -> VoiceSnapshot {
        VoiceSnapshot {
            state: self.state.clone(),
            guild_id: self.guild_id,
            channel_id: self.channel_id,
            connection_id: self.connection_id.clone(),
            attempt_id: self.attempt_id,
            self_mute: self.self_mute,
            self_deaf: self.self_deaf,
            should_unmute_on_undeafen: self.should_unmute_on_undeafen,
            push_to_mute: self.ptm_held,
            self_video: self.self_video,
            self_stream: self.self_stream,
            screen_share_audio: self.screen_share_audio,
            server_mute: self.server_mute,
            server_deaf: self.server_deaf,
            speak_denied: self.speak_denied,
            screen_share_codec: self.screen_share_codec.clone(),
            subscribed_tracks: self.media.as_ref().map_or_else(Vec::new, OwnedVoiceMedia::subscribed_keys),
            published_tracks: self.media.as_ref().map_or_else(Vec::new, OwnedVoiceMedia::published_keys),
            watched_video_track: self.watched_video_track.clone(),
            watched_video_tracks: self.watched_video_tracks.clone(),
            viewer_stream_keys: self.viewer_stream_keys.clone(),
            screen_sources: self.screen_sources.clone(),
            camera_devices: self.camera_devices.clone(),
            screen_source_thumbnails: self.screen_source_thumbnails.clone(),
            active_speakers: self.active_speakers.clone(),
            entrance_speaking_until: std::collections::BTreeMap::new(),
            audio_levels: self.audio_levels.clone(),
            channel_members: self.channel_members.clone(),
            playback_muted_users: self.playback_muted_users.clone(),
            user_volumes: self.user_volumes.clone(),
            reconnect_attempt: self.reconnect.attempts(),
        }
    }

    fn sync_watched_tracks_to_room(&self) {
        if let Some(media) = &self.media {
            let sids: Vec<String> = self.watched_video_tracks.iter().map(|t| t.track_sid.clone()).collect();
            media.room.set_watched_video_tracks(sids);
        }
    }

    pub(super) fn watch_video_track(
        &mut self,
        key: TrackSubscriptionKey,
    ) -> Result<LatestVideoFrameQueue, &'static str> {
        if self.state != VoiceConnectionState::Connected {
            return Err("voice session is not connected");
        }
        if !matches!(key.source, VoiceTrackSource::ScreenShare | VoiceTrackSource::Camera) {
            return Err("only video tracks can be watched");
        }
        let published = self
            .media
            .as_ref()
            .map_or_else(Vec::new, OwnedVoiceMedia::published_keys);
        if !published.is_empty() && !published.contains(&key) {
            return Err("video track is not published");
        }
        self.video_frame_queue.close();
        let queue = LatestVideoFrameQueue::new();
        self.video_frame_queue = queue.clone();
        self.watched_video_tracks.retain(|t| t.track_sid != key.track_sid);
        if self.watched_video_tracks.len() >= 6 {
            self.watched_video_tracks.pop();
        }
        self.watched_video_tracks.insert(0, key.clone());
        self.watched_video_track = Some(key);
        self.sync_watched_tracks_to_room();
        Ok(queue)
    }

    pub(super) fn add_watched_video_track(&mut self, key: TrackSubscriptionKey) -> Result<(), &'static str> {
        if self.state != VoiceConnectionState::Connected {
            return Err("voice session is not connected");
        }
        if !matches!(key.source, VoiceTrackSource::ScreenShare | VoiceTrackSource::Camera) {
            return Err("only video tracks can be watched");
        }
        if self.watched_video_tracks.iter().any(|t| t.track_sid == key.track_sid) {
            return Ok(());
        }
        if self.watched_video_tracks.len() >= 6 {
            return Err("maximum concurrent watched streams reached");
        }
        self.watched_video_tracks.push(key);
        self.sync_watched_tracks_to_room();
        Ok(())
    }

    pub(super) fn remove_watched_video_track(&mut self, track_sid: &str) -> bool {
        let before = self.watched_video_tracks.len();
        self.watched_video_tracks.retain(|t| t.track_sid != track_sid);
        self.extra_video_frames.remove(track_sid);
        let removed_primary = self
            .watched_video_track
            .as_ref()
            .is_some_and(|t| t.track_sid == track_sid);
        if removed_primary {
            self.video_frame_queue.close();
            self.watched_video_track = None;
        }
        let changed = self.watched_video_tracks.len() != before || removed_primary;
        if changed {
            self.sync_watched_tracks_to_room();
        }
        changed
    }

    pub(super) fn stop_watching_video(&mut self) -> bool {
        if let Some(sid) = self.watched_video_track.as_ref().map(|track| track.track_sid.clone()) {
            return self.remove_watched_video_track(&sid);
        }
        self.video_frame_queue.close();
        if self.watched_video_tracks.is_empty() {
            return false;
        }
        self.watched_video_tracks.clear();
        self.extra_video_frames.clear();
        self.sync_watched_tracks_to_room();
        true
    }

    /// Removes the server-side preview JPEG of this connection's screen share
    /// (leave, channel switch, crash, reconnect) so other users' sidebars stop
    /// showing a dead stream. A DELETE for a missing preview is harmless.
    pub(super) fn delete_remote_stream_preview(&mut self) {
        let streaming = (self.self_stream && self.last_screen_share_options.with_preview)
            || self.last_screen_preview_upload.is_some();
        if !streaming {
            return;
        }
        let (Some(channel), Some(connection), Some(cleaner)) =
            (self.channel_id, self.connection_id.clone(), self.preview_cleaner.clone())
        else {
            return;
        };
        let previous = self.screen_preview_request_task.take();
        self.screen_preview_request_task = Some(cleaner(self.guild_id, channel, connection, previous));
    }

    pub(crate) fn set_preview_cleaner(&mut self, cleaner: PreviewCleaner) {
        self.preview_cleaner = Some(cleaner);
    }

    pub(super) fn abort_active_media(&mut self) -> Vec<JoinHandle<()>> {
        self.delete_remote_stream_preview();
        self.stop_watching_video();
        self.self_video = false;
        self.local_screen_preview = None;
        self.local_camera_preview = None;
        self.last_screen_preview_upload = None;
        self.screen_sources.clear();
        self.screen_source_thumbnails.clear();
        self.active_speakers.clear();
        self.audio_levels.clear();
        let mut handles = Vec::new();
        if let Some(task) = self.connect_task.take() {
            task.abort();
            handles.push(task);
        }
        if let Some(mut media) = self.media.take() {
            handles.extend(media.shutdown());
        }
        handles
    }

    pub(super) fn stop_screen_share_media(&mut self) -> Vec<JoinHandle<()>> {
        self.self_stream = false;
        self.local_screen_preview = None;
        self.last_screen_preview_upload = None;
        self.screen_share_audio = false;
        self.screen_share_codec.reset();
        if let Some(media) = &mut self.media {
            let handles = media.stop_screen_share();
            media.room.set_screen_share(false, false);
            handles
        } else {
            Vec::new()
        }
    }

    pub(super) fn current_self_flags(&self) -> (bool, bool) {
        (self.self_mute || self.ptm_held, self.self_deaf)
    }

    /// Worker-side microphone mute: the user/server flags plus the 0% input volume and a closed push-to-talk gate.
    pub(super) fn microphone_gated_off(&self) -> bool {
        self.self_mute
            || self.self_deaf
            || self.server_mute
            || self.speak_denied
            || self.audio_settings.input_volume == 0
            || self.ptt_gate == Some(false)
            || self.ptm_held
    }

    pub(super) fn apply_audio_mute_flags(&self) {
        if let Some(media) = &self.media {
            media.room.set_microphone_muted(self.microphone_gated_off());
            media.room.set_playback_muted(self.self_deaf || self.server_deaf);
        }
    }

    /// Starts a new join attempt, or returns `None` if an active attempt for the
    /// exact same `(guild_id, channel_id)` is already in progress or connected
    /// (same-channel retry serialization).
    pub(super) fn begin_join(&mut self, guild_id: Option<Snowflake>, channel_id: Snowflake) -> Option<(VoiceStateUpdate, Vec<JoinHandle<()>>)> {
        if self.guild_id == guild_id
            && self.channel_id == Some(channel_id)
            && matches!(
                self.state,
                VoiceConnectionState::Connecting
                    | VoiceConnectionState::Connected
                    | VoiceConnectionState::Reconnecting
            )
        {
            return None;
        }
        let handles = self.abort_active_media();
        self.reconnect.reset();
        self.pending_screen_share_restore = None;
        self.attempt_id = self.attempt_id.saturating_add(1);
        self.guild_id = guild_id;
        self.channel_id = Some(channel_id);
        self.connection_id = None;
        self.endpoint = None;
        self.self_stream = false;
        self.screen_share_audio = false;
        self.server_mute = false;
        self.server_deaf = false;
        self.speak_denied = false;
        self.screen_share_codec.reset();
        self.state = VoiceConnectionState::Connecting;

        let mut payload = VoiceStateUpdate::join(
            guild_id.map(|id| id.to_string()),
            channel_id.to_string(),
            None,
        );
        payload.self_mute = self.self_mute;
        payload.self_deaf = self.self_deaf;
        payload.self_stream = self.self_stream;
        Some((payload, handles))
    }

    pub(super) fn begin_leave(&mut self) -> (Option<VoiceStateUpdate>, Vec<JoinHandle<()>>) {
        let was_active = self.channel_id.is_some() || self.state != VoiceConnectionState::Disconnected;
        let guild_id = self.guild_id;
        let connection_id = self.connection_id.clone();

        let handles = self.abort_active_media();
        self.reconnect.reset();
        self.pending_screen_share_restore = None;
        self.attempt_id = self.attempt_id.saturating_add(1);
        self.guild_id = None;
        self.channel_id = None;
        self.connection_id = None;
        self.endpoint = None;
        self.self_stream = false;
        self.screen_share_audio = false;
        self.server_mute = false;
        self.server_deaf = false;
        self.speak_denied = false;
        self.screen_share_codec.reset();
        self.state = VoiceConnectionState::Disconnected;

        let payload = if was_active {
            Some(VoiceStateUpdate::leave(guild_id.map(|id| id.to_string()), connection_id))
        } else {
            None
        };
        (payload, handles)
    }

    pub(super) fn begin_leave_if_attempt(
        &mut self,
        expected_attempt_id: u64,
    ) -> (Option<VoiceStateUpdate>, Vec<JoinHandle<()>>) {
        if self.attempt_id != expected_attempt_id {
            return (None, Vec::new());
        }
        self.begin_leave()
    }

    pub(super) fn mute_denied(&self) -> bool {
        self.server_mute || self.server_deaf || self.speak_denied
    }

    /// Official `LocalVoiceStateMachine.ts:toggleSelfMute` 1:1 transition.
    pub(super) fn toggle_self_mute(&mut self) -> Option<VoiceStateUpdate> {
        let mic_denied = self.mute_denied();
        let new_self_mute = !self.self_mute;
        if self.self_deaf && !new_self_mute {
            if mic_denied {
                self.self_deaf = false;
                self.self_mute = true;
                self.should_unmute_on_undeafen = false;
            } else {
                self.self_mute = false;
                self.self_deaf = false;
                self.should_unmute_on_undeafen = false;
            }
        } else if mic_denied && !new_self_mute {
            self.self_mute = true;
        } else {
            self.self_mute = new_self_mute;
            if !self.self_deaf {
                self.should_unmute_on_undeafen = false;
            }
        }
        self.apply_audio_mute_flags();
        self.current_state_update_payload()
    }

    /// Official `LocalVoiceStateMachine.ts:toggleSelfDeaf` 1:1 transition.
    pub(super) fn toggle_self_deaf(&mut self) -> Option<VoiceStateUpdate> {
        let mic_denied = self.mute_denied();
        let new_self_deaf = !self.self_deaf;
        if new_self_deaf {
            let was_muted_before = self.self_mute || mic_denied;
            self.self_deaf = true;
            self.self_mute = true;
            self.should_unmute_on_undeafen = !was_muted_before;
        } else {
            self.self_deaf = false;
            if self.should_unmute_on_undeafen && !mic_denied {
                self.self_mute = false;
            }
            self.should_unmute_on_undeafen = false;
        }
        self.apply_audio_mute_flags();
        self.current_state_update_payload()
    }

    #[allow(dead_code)]
    pub(super) fn set_self_mute(&mut self, muted: bool) -> Option<VoiceStateUpdate> {
        let mic_denied = self.mute_denied();
        if self.self_deaf && !muted {
            if mic_denied {
                self.self_deaf = false;
                self.self_mute = true;
                self.should_unmute_on_undeafen = false;
            } else {
                self.self_mute = false;
                self.self_deaf = false;
                self.should_unmute_on_undeafen = false;
            }
        } else if mic_denied && !muted {
            self.self_mute = true;
        } else {
            self.self_mute = muted;
            if !self.self_deaf {
                self.should_unmute_on_undeafen = false;
            }
        }
        self.apply_audio_mute_flags();
        self.current_state_update_payload()
    }

    #[allow(dead_code)]
    pub(super) fn set_self_deaf(&mut self, deafened: bool) -> Option<VoiceStateUpdate> {
        let mic_denied = self.mute_denied();
        if deafened {
            if !self.self_deaf {
                let was_muted_before = self.self_mute || mic_denied;
                self.should_unmute_on_undeafen = !was_muted_before;
            }
            self.self_deaf = true;
            self.self_mute = true;
        } else {
            self.self_deaf = false;
            if self.should_unmute_on_undeafen && !mic_denied {
                self.self_mute = false;
            }
            self.should_unmute_on_undeafen = false;
        }
        self.apply_audio_mute_flags();
        self.current_state_update_payload()
    }

    pub(super) fn current_state_update_payload(&self) -> Option<VoiceStateUpdate> {
        let channel_id = self.channel_id?;
        let mut payload = VoiceStateUpdate::join(
            self.guild_id.map(|id| id.to_string()),
            channel_id.to_string(),
            self.connection_id.clone(),
        );
        let (self_mute, self_deaf) = self.current_self_flags();
        payload.self_mute = self_mute;
        payload.self_deaf = self_deaf;
        payload.self_video = self.self_video;
        payload.self_stream = self.self_stream;
        Some(payload)
    }

    pub(super) fn replace_guild_voice_states(&mut self, guild_id: Snowflake, voice_states: &[Value]) {
        self.channel_members.retain(|(g, _), _| *g != Some(guild_id));
        for item in voice_states {
            let Some(mut update) = parse_voice_state_update(item) else {
                continue;
            };
            if update.guild_id.is_none() {
                update.guild_id = Some(guild_id);
            }
            if let Some(channel_id) = update.channel_id {
                if update.viewer_stream_keys.is_empty() {
                    self.viewer_stream_keys.remove(&update.user_id);
                } else {
                    self.viewer_stream_keys.insert(update.user_id, update.viewer_stream_keys);
                }
                self.channel_members.insert(
                    (update.guild_id, update.user_id),
                    ChannelVoiceMember {
                        user_id: update.user_id,
                        guild_id: update.guild_id,
                        channel_id,
                        session_id: update.session_id,
                        connection_id: update.connection_id,
                        self_mute: update.self_mute,
                        self_deaf: update.self_deaf,
                        self_video: update.self_video,
                        self_stream: update.self_stream,
                        mute: update.mute,
                        deaf: update.deaf,
                        suppress: update.suppress,
                    },
                );
            }
        }
    }

    /// Handles a fresh `READY` session. Prunes stale voice members, shuts down
    /// any media from a previous gateway session, and returns a recovery opcode 4
    /// join payload if the user was actively in a voice channel before the drop.
    pub(super) fn handle_gateway_ready(&mut self, session_id: String) -> (bool, Option<VoiceStateUpdate>, Vec<JoinHandle<()>>) {
        let previous = self.gateway_session_id.replace(session_id);
        let mut changed = !self.channel_members.is_empty();
        self.channel_members.clear();
        if previous.is_some() && self.stop_watching_video() {
            changed = true;
        }
        if previous.is_some()
            && let Some(channel_id) = self.channel_id
            && matches!(
                self.state,
                VoiceConnectionState::Connecting
                    | VoiceConnectionState::Connected
                    | VoiceConnectionState::Reconnecting
            )
        {
            let guild_id = self.guild_id;
            self.remember_screen_share_for_restore();
            let handles = self.abort_active_media();
            self.attempt_id = self.attempt_id.saturating_add(1);
            self.connection_id = None;
            self.endpoint = None;
            self.self_stream = false;
            self.screen_share_audio = false;
            self.server_mute = false;
            self.server_deaf = false;
            self.speak_denied = false;
            self.screen_share_codec.reset();
            self.state = VoiceConnectionState::Reconnecting;
            let mut payload = VoiceStateUpdate::join(
                guild_id.map(|id| id.to_string()),
                channel_id.to_string(),
                None,
            );
            payload.self_mute = self.self_mute;
            payload.self_deaf = self.self_deaf;
            payload.self_stream = self.self_stream;
            return (true, Some(payload), handles);
        }
        if previous.is_some() && self.media.is_some() {
            let handles = self.abort_active_media();
            self.attempt_id = self.attempt_id.saturating_add(1);
            self.guild_id = None;
            self.channel_id = None;
            self.connection_id = None;
            self.endpoint = None;
            self.self_stream = false;
            self.screen_share_audio = false;
            self.speak_denied = false;
            self.screen_share_codec.reset();
            self.state = VoiceConnectionState::Disconnected;
            changed = true;
            return (changed, None, handles);
        }
        (changed, None, Vec::new())
    }

    pub(super) fn handle_gateway_reset(&mut self) -> (bool, Vec<JoinHandle<()>>) {
        self.gateway_session_id = None;
        self.reconnect.reset();
        self.pending_screen_share_restore = None;
        let changed = self.channel_id.is_some()
            || self.media.is_some()
            || self.state != VoiceConnectionState::Disconnected
            || !self.channel_members.is_empty();
        let handles = self.abort_active_media();
        self.attempt_id = self.attempt_id.saturating_add(1);
        self.guild_id = None;
        self.channel_id = None;
        self.connection_id = None;
        self.endpoint = None;
        self.self_stream = false;
        self.screen_share_audio = false;
        self.server_mute = false;
        self.server_deaf = false;
        self.speak_denied = false;
        self.screen_share_codec.reset();
        self.state = VoiceConnectionState::Disconnected;
        self.channel_members.clear();
        (changed, handles)
    }

    pub(super) fn handle_voice_state_dispatch(
        &mut self,
        payload: &Value,
        current_user_id: Option<Snowflake>,
    ) -> bool {
        let Some(update) = parse_voice_state_update(payload) else {
            return false;
        };
        let key = (update.guild_id, update.user_id);
        let is_self = current_user_id == Some(update.user_id);
        let session_matches = !is_self
            || self
                .gateway_session_id
                .as_deref()
                .is_none_or(|sid| sid == update.session_id);
        match update.channel_id {
            Some(channel_id) => {
                // Keep our own active session entry when another device connects in the same guild.
                let skip_member_overwrite = is_self
                    && self.guild_id == update.guild_id
                    && self.channel_id.is_some()
                    && !session_matches
                    && self.channel_members.contains_key(&key);
                if !skip_member_overwrite {
                    if update.viewer_stream_keys.is_empty() {
                        self.viewer_stream_keys.remove(&update.user_id);
                    } else {
                        self.viewer_stream_keys.insert(update.user_id, update.viewer_stream_keys.clone());
                    }
                    self.channel_members.insert(
                        key,
                        ChannelVoiceMember {
                            user_id: update.user_id,
                            guild_id: update.guild_id,
                            channel_id,
                            session_id: update.session_id.clone(),
                            connection_id: update.connection_id.clone(),
                            self_mute: update.self_mute,
                            self_deaf: update.self_deaf,
                            self_video: update.self_video,
                            self_stream: update.self_stream,
                            mute: update.mute,
                            deaf: update.deaf,
                            suppress: update.suppress,
                        },
                    );
                }
            }
            None => {
                let remove_member = match self.channel_members.get(&key) {
                    Some(existing) => {
                        let same_session = existing.session_id.is_empty()
                            || update.session_id.is_empty()
                            || existing.session_id == update.session_id;
                        let same_conn = match (&existing.connection_id, &update.connection_id) {
                            (Some(a), Some(b)) => a == b,
                            _ => true,
                        };
                        same_session && same_conn
                    }
                    None => false,
                };
                if remove_member {
                    self.channel_members.remove(&key);
                    self.viewer_stream_keys.remove(&update.user_id);
                }
            }
        }

        if is_self {
            if session_matches {
                self.server_mute = update.mute;
                self.server_deaf = update.deaf;
                self.apply_audio_mute_flags();

                match update.channel_id {
                    None if self.guild_id == update.guild_id && self.channel_id.is_some() => {
                        let conn_matches = match (&self.connection_id, &update.connection_id) {
                            (Some(current), Some(incoming)) => current == incoming,
                            _ => true,
                        };
                        if conn_matches {
                            let _ = self.abort_active_media();
                            self.attempt_id = self.attempt_id.saturating_add(1);
                            self.guild_id = None;
                            self.channel_id = None;
                            self.connection_id = None;
                            self.endpoint = None;
                            self.self_stream = false;
                            self.screen_share_audio = false;
                            self.speak_denied = false;
                            self.screen_share_codec.reset();
                            self.state = VoiceConnectionState::Disconnected;
                        }
                    }
                    Some(new_channel_id)
                        if self.guild_id == update.guild_id
                            && self.channel_id.is_some()
                            && self.channel_id != Some(new_channel_id) =>
                    {
                        self.channel_id = Some(new_channel_id);
                    }
                    _ => {}
                }
            }
        }
        true
    }

    pub(super) fn accept_voice_server_dispatch(&mut self, payload: &Value) -> Result<Option<VoiceCredentials>, VoiceFailure> {
        let parsed = match parse_voice_server_update(payload) {
            Ok(parsed) => parsed,
            Err(reason) => {
                tracing::warn!(reason, "ignoring malformed VOICE_SERVER_UPDATE");
                return Err(VoiceFailure::InvalidServerUpdate(reason));
            }
        };

        let Some(expected_channel_id) = self.channel_id else {
            return Ok(None);
        };
        if self.guild_id != parsed.guild_id() {
            return Ok(None);
        }

        let parsed_channel_id = parsed.channel_id();
        let is_channel_move = parsed_channel_id.is_some_and(|ch| ch != expected_channel_id);
        if is_channel_move && self.state != VoiceConnectionState::Connected {
            return Ok(None);
        }

        let (guild_id, endpoint, token, connection_id) = match parsed {
            ParsedVoiceServerUpdate::UnsupportedE2ee { .. } => {
                let _ = self.abort_active_media();
                self.attempt_id = self.attempt_id.saturating_add(1);
                self.guild_id = None;
                self.channel_id = None;
                self.connection_id = None;
                self.endpoint = None;
                self.self_stream = false;
                self.screen_share_audio = false;
                self.speak_denied = false;
                self.screen_share_codec.reset();
                self.state = VoiceConnectionState::Failed(VoiceFailure::UnsupportedE2ee);
                return Err(VoiceFailure::UnsupportedE2ee);
            }
            ParsedVoiceServerUpdate::UnsupportedP2pMesh { .. } => {
                let _ = self.abort_active_media();
                self.attempt_id = self.attempt_id.saturating_add(1);
                self.guild_id = None;
                self.channel_id = None;
                self.connection_id = None;
                self.endpoint = None;
                self.self_stream = false;
                self.screen_share_audio = false;
                self.speak_denied = false;
                self.screen_share_codec.reset();
                self.state = VoiceConnectionState::Failed(VoiceFailure::UnsupportedP2pMesh);
                return Err(VoiceFailure::UnsupportedP2pMesh);
            }
            ParsedVoiceServerUpdate::Sfu {
                guild_id,
                channel_id: _,
                endpoint,
                token,
                connection_id,
            } => (guild_id, endpoint, token, connection_id),
        };

        let resolved_channel_id = parsed_channel_id.unwrap_or(expected_channel_id);
        // Deduplicate repeated VOICE_SERVER_UPDATE frames for the exact same active connection.
        if !is_channel_move
            && matches!(self.state, VoiceConnectionState::Connecting | VoiceConnectionState::Connected)
            && self.connection_id.as_deref() == Some(connection_id.as_str())
            && self.endpoint.as_deref() == Some(endpoint.as_str())
        {
            return Ok(None);
        }

        if self.connect_task.is_some() || self.media.is_some() || is_channel_move {
            self.attempt_id = self.attempt_id.saturating_add(1);
        }
        self.channel_id = Some(resolved_channel_id);
        self.connection_id = Some(connection_id.clone());
        self.endpoint = Some(endpoint.clone());
        self.state = VoiceConnectionState::Connecting;

        if let Some(task) = self.connect_task.take() {
            task.abort();
        }
        if is_channel_move
            && let Some(mut media) = self.media.take()
        {
            self.stop_watching_video();
            let _ = media.shutdown();
            self.self_stream = false;
            self.screen_share_audio = false;
            self.speak_denied = false;
            self.screen_share_codec.reset();
        }

        Ok(Some(VoiceCredentials {
            attempt_id: self.attempt_id,
            guild_id,
            channel_id: resolved_channel_id,
            connection_id,
            endpoint,
            token,
            initial_mic_muted: self.self_mute
                || self.self_deaf
                || self.server_mute
                || self.speak_denied,
            initial_playback_muted: self.self_deaf || self.server_deaf,
        }))
    }

    pub(super) fn finish_connect(
        &mut self,
        attempt_id: u64,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        connection_id: &str,
        result: Result<Arc<dyn VoiceRoom>, String>,
    ) -> bool {
        let still_current = self.attempt_id == attempt_id
            && self.guild_id == guild_id
            && self.channel_id == Some(channel_id)
            && self.connection_id.as_deref() == Some(connection_id);
        if !still_current {
            if let Ok(room) = result {
                room.close();
            }
            return false;
        }
        self.connect_task = None;
        match result {
            Ok(room) => {
                if let Some(mut previous) = self.media.take() {
                    let _ = previous.shutdown();
                }
                room.set_audio_settings(&self.audio_settings);
                for user_id in &self.playback_muted_users {
                    room.set_user_playback_muted(&user_id.to_string(), true);
                }
                for (user_id, volume) in &self.user_volumes {
                    room.set_user_volume(&user_id.to_string(), *volume);
                }
                self.media = Some(OwnedVoiceMedia::new(room));
                self.reconnect.reset();
                self.state = VoiceConnectionState::Connected;
                self.apply_audio_mute_flags();
                true
            }
            Err(err) => {
                tracing::warn!(attempt_id, error = %err, "voice room connect failed");
                self.stop_watching_video();
                if let Some(mut previous) = self.media.take() {
                    let _ = previous.shutdown();
                }
                self.self_stream = false;
                self.screen_share_audio = false;
                self.screen_share_codec.reset();
                self.state = VoiceConnectionState::Failed(VoiceFailure::TransportFailed(err));
                true
            }
        }
    }

    pub(super) fn handle_room_disconnected(
        &mut self,
        attempt_id: u64,
        connection_id: &str,
        reason: String,
    ) -> bool {
        let still_current = self.attempt_id == attempt_id
            && self.connection_id.as_deref() == Some(connection_id)
            && self.state == VoiceConnectionState::Connected;
        if !still_current {
            return false;
        }
        self.delete_remote_stream_preview();
        self.remember_screen_share_for_restore();
        if let Some(mut media) = self.media.take() {
            let _ = media.event_task.take();
            let _ = media.shutdown();
        }
        self.stop_watching_video();
        self.self_video = false;
        self.local_camera_preview = None;
        self.self_stream = false;
        self.local_screen_preview = None;
        self.last_screen_preview_upload = None;
        self.screen_share_audio = false;
        self.screen_share_codec.reset();
        self.state = VoiceConnectionState::Failed(VoiceFailure::TransportFailed(reason));
        true
    }

    /// Remembers the live screen share so the automatic rejoin can restart it.
    pub(super) fn remember_screen_share_for_restore(&mut self) {
        if self.self_stream {
            self.pending_screen_share_restore = Some(self.last_screen_share_options.clone());
            self.screen_share_drop_at = Some(std::time::Instant::now());
        }
    }

    /// Restarts the screen share remembered by a transport drop once the rejoin
    /// is connected. Returns the voice state update announcing the stream.
    pub(super) fn restore_screen_share_after_reconnect(&mut self) -> Option<VoiceStateUpdate> {
        if self.state != VoiceConnectionState::Connected || self.media.is_none() {
            return None;
        }
        let opts = self.pending_screen_share_restore.take()?;
        if let Some(dropped) = self.screen_share_drop_at.take() {
            tracing::info!(elapsed_ms = dropped.elapsed().as_millis() as u64, "screen share restore requested after voice transport drop");
        }
        self.last_screen_preview_upload = None;
        self.self_stream = true;
        self.screen_share_audio = opts.with_audio;
        self.last_screen_share_options = opts.clone();
        if let Some(media) = &self.media {
            media.room.set_screen_share_with_options(true, &opts);
        }
        self.current_state_update_payload()
    }

    /// Decides whether a failed transport (`Failed(TransportFailed)` with a
    /// remembered channel) is rejoined automatically. `first_drop` is true for
    /// a drop of an established session and false for a failed rejoin attempt,
    /// which only continues an outage already in progress. Returns the
    /// attempt id and delay to rejoin after; the state becomes `Reconnecting`.
    pub(super) fn plan_auto_reconnect(
        &mut self,
        now: std::time::Instant,
        first_drop: bool,
    ) -> Option<(u64, std::time::Duration)> {
        if !matches!(self.state, VoiceConnectionState::Failed(VoiceFailure::TransportFailed(_)))
            || self.channel_id.is_none()
            || (!first_drop && !self.reconnect.in_progress())
        {
            return None;
        }
        let Some(delay) = self.reconnect.next_delay(now) else {
            self.pending_screen_share_restore = None;
            return None;
        };
        self.state = VoiceConnectionState::Reconnecting;
        Some((self.attempt_id, delay))
    }

    /// Starts the planned rejoin: a fresh join payload (new connection id)
    /// under a new attempt id, or `None` if the plan went stale (left the
    /// channel, gateway recovery already restarted the join, ...).
    pub(super) fn begin_reconnect_attempt(&mut self, planned_attempt_id: u64) -> Option<(u64, VoiceStateUpdate)> {
        if self.attempt_id != planned_attempt_id || self.state != VoiceConnectionState::Reconnecting {
            return None;
        }
        let channel_id = self.channel_id?;
        self.attempt_id = self.attempt_id.saturating_add(1);
        self.connection_id = None;
        self.endpoint = None;
        let mut payload = VoiceStateUpdate::join(self.guild_id.map(|id| id.to_string()), channel_id.to_string(), None);
        let (self_mute, self_deaf) = self.current_self_flags();
        payload.self_mute = self_mute;
        payload.self_deaf = self_deaf;
        Some((self.attempt_id, payload))
    }

    /// True while a rejoin attempt's room connect is running (the worker is
    /// starting and owns its own handshake timeout).
    pub(super) fn reconnect_attempt_is_connecting(&self, attempt_id: u64) -> bool {
        self.attempt_id == attempt_id && self.state == VoiceConnectionState::Connecting
    }

    /// Fails a rejoin attempt that never produced a connected room. The first
    /// watchdog (`RECONNECT_ATTEMPT_TIMEOUT`) only covers the wait for
    /// `VOICE_SERVER_UPDATE` (`include_connecting == false`); once the room
    /// connect is running it gets `RECONNECT_CONNECT_GRACE` before it is
    /// abandoned, so a slow worker start is not thrown away mid-handshake.
    /// Returns true if it was stuck.
    // fluxer patch: core25 split the watchdog so it no longer aborts a running worker handshake.
    pub(super) fn fail_stuck_reconnect_attempt(&mut self, attempt_id: u64, include_connecting: bool) -> bool {
        let stuck_state = match self.state {
            VoiceConnectionState::Reconnecting => true,
            VoiceConnectionState::Connecting => include_connecting,
            _ => false,
        };
        if self.attempt_id != attempt_id || !self.reconnect.in_progress() || !stuck_state {
            return false;
        }
        let _handles = self.abort_active_media();
        self.state =
            VoiceConnectionState::Failed(VoiceFailure::TransportFailed("reconnect attempt timed out".to_owned()));
        true
    }

    pub(super) fn handle_room_event(&mut self, event: VoiceRoomEvent) -> bool {
        match event {
            VoiceRoomEvent::ScreenShareAudio { request, active, .. } => {
                if !self.self_stream || !self.last_screen_share_options.with_audio
                    || self.media.as_ref().and_then(|media| media.room.screen_share_request_id()) != Some(request)
                {
                    return false;
                }
                self.screen_share_audio = active;
                true
            }
            VoiceRoomEvent::TracksChanged => {
                let published = self
                    .media
                    .as_ref()
                    .map_or_else(Vec::new, OwnedVoiceMedia::published_keys);
                if let Some(watched) = &self.watched_video_track
                    && !published.contains(watched)
                {
                    self.stop_watching_video();
                }
                let before = self.watched_video_tracks.len();
                self.watched_video_tracks.retain(|t| published.contains(t));
                if self.watched_video_tracks.len() != before {
                    let keep: BTreeSet<&str> = self.watched_video_tracks.iter().map(|t| t.track_sid.as_str()).collect();
                    self.extra_video_frames.retain(|sid, _| keep.contains(sid.as_str()));
                    self.sync_watched_tracks_to_room();
                }
                true
            }
            VoiceRoomEvent::ScreenSources(sources) => {
                self.screen_source_thumbnails.clear();
                self.screen_sources = sources;
                true
            }
            VoiceRoomEvent::CameraDevices(devices) => {
                self.camera_devices = devices;
                true
            }
            VoiceRoomEvent::CameraState { request, active, .. } => {
                if self
                    .media
                    .as_ref()
                    .and_then(|media| media.room.camera_request_id())
                    != Some(request)
                {
                    return false;
                }
                if !active {
                    self.self_video = false;
                    self.local_camera_preview = None;
                }
                true
            }
            VoiceRoomEvent::ScreenSourceThumbnail { id, kind, image } => {
                // `<kind>-icon` entries carry the application icon of a window source.
                let source_kind = kind.strip_suffix("-icon").unwrap_or(&kind);
                if self
                    .screen_sources
                    .iter()
                    .any(|source| source.id == id && source.kind == source_kind)
                {
                    self.screen_source_thumbnails.insert((kind, id), image);
                    return true;
                }
                false
            }
            VoiceRoomEvent::ActiveSpeakers(speakers) => {
                self.active_speakers.clear();
                self.audio_levels.clear();
                for s in speakers {
                    if let Some(uid) = parse_participant_user_id(&s.participant_identity) {
                        let milli = (s.audio_level.clamp(0.0, 1.0) * 1000.0).round() as u16;
                        self.active_speakers.insert(uid);
                        self.audio_levels.insert(uid, milli);
                    }
                }
                true
            }
            VoiceRoomEvent::Disconnected(_) => false,
            VoiceRoomEvent::VideoFrameReady => {
                let Some(media) = &self.media else {
                    return false;
                };
                let remotes = media.room.take_pending_video_frames();
                let mut changed = false;
                if let Some((request, width, height, rgba)) =
                    media.room.take_pending_local_video_frame()
                    && self.self_stream
                    && media.room.screen_share_request_id() == Some(request)
                {
                    self.local_screen_preview = Some((
                        request,
                        DecodedVideoFrame {
                            width,
                            height,
                            timestamp_us: 0,
                            codec: None,
                            data: rgba,
                        },
                    ));
                    changed = true;
                }
                if let Some((request, width, height, rgba)) =
                    media.room.take_pending_local_camera_frame()
                    && self.self_video
                    && media.room.camera_request_id() == Some(request)
                {
                    self.local_camera_preview = Some((
                        request,
                        DecodedVideoFrame {
                            width,
                            height,
                            timestamp_us: 0,
                            codec: None,
                            data: rgba,
                        },
                    ));
                    changed = true;
                }
                for (track_sid, width, height, rgba) in remotes {
                    let frame = DecodedVideoFrame {
                        width,
                        height,
                        timestamp_us: 0,
                        codec: None,
                        data: rgba,
                    };
                    if self
                        .watched_video_track
                        .as_ref()
                        .is_some_and(|t| t.track_sid == track_sid)
                    {
                        changed |= self.video_frame_queue.push(frame);
                    } else if self.watched_video_tracks.iter().any(|t| t.track_sid == track_sid) {
                        if self.extra_video_frames.len() >= 6 && !self.extra_video_frames.contains_key(&track_sid) {
                            let _ = self.extra_video_frames.pop_first();
                        }
                        self.extra_video_frames.insert(track_sid, frame);
                        changed = true;
                    }
                }
                changed
            }
            #[cfg(test)]
            VoiceRoomEvent::VideoFrame {
                track_sid,
                width,
                height,
                rgba,
            } => {
                if self
                    .watched_video_track
                    .as_ref()
                    .is_some_and(|t| t.track_sid == track_sid)
                {
                    return self.video_frame_queue.push(DecodedVideoFrame {
                        width,
                        height,
                        timestamp_us: 0,
                        codec: None,
                        data: rgba,
                    });
                }
                false
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) fn attach_mic_task(&mut self, attempt_id: u64, task: JoinHandle<()>) -> bool {
        if self.attempt_id != attempt_id {
            task.abort();
            return false;
        }
        let Some(media) = &mut self.media else {
            task.abort();
            return false;
        };
        media.set_mic_task(task);
        true
    }

    #[allow(dead_code)]
    pub(crate) fn attach_screen_share_tasks(
        &mut self,
        attempt_id: u64,
        video_task: Option<JoinHandle<()>>,
        audio_task: Option<JoinHandle<()>>,
    ) -> bool {
        if self.attempt_id != attempt_id {
            if let Some(task) = video_task {
                task.abort();
            }
            if let Some(task) = audio_task {
                task.abort();
            }
            return false;
        }
        let Some(media) = &mut self.media else {
            if let Some(task) = video_task {
                task.abort();
            }
            if let Some(task) = audio_task {
                task.abort();
            }
            return false;
        };
        media.set_screen_share_tasks(video_task, audio_task);
        true
    }

    #[allow(dead_code)]
    pub(crate) fn attach_playback_task(
        &mut self,
        attempt_id: u64,
        key: TrackSubscriptionKey,
        task: JoinHandle<()>,
    ) -> bool {
        if self.attempt_id != attempt_id {
            task.abort();
            return false;
        }
        let Some(media) = &mut self.media else {
            task.abort();
            return false;
        };
        media.insert_playback_task(key, task);
        true
    }

    #[allow(dead_code)]
    pub(crate) fn detach_playback_task(&mut self, key: &TrackSubscriptionKey) -> bool {
        self.media
            .as_mut()
            .is_some_and(|media| media.remove_playback_task(key))
    }
}
