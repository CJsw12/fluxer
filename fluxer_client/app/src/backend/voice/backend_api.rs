//! `Backend` voice API: session, mute/deafen, audio settings and DM ring.

use super::*;

/// Longest the leave update waits for the stream-preview DELETE.
const PREVIEW_CLEANUP_BEFORE_LEAVE: std::time::Duration = std::time::Duration::from_secs(2);

/// Runs `send` once the in-flight preview DELETE finished (or timed out); at once without one.
pub(super) fn send_after_preview_cleanup(
    runtime: &Handle,
    cleanup: Option<JoinHandle<()>>,
    send: impl FnOnce() + Send + 'static,
) {
    match cleanup {
        Some(cleanup) => {
            runtime.spawn(async move {
                let _ = tokio::time::timeout(PREVIEW_CLEANUP_BEFORE_LEAVE, cleanup).await;
                send();
            });
        }
        None => send(),
    }
}

impl Backend {
    /// Returns a UI-safe snapshot of the current voice session (never includes tokens).
    pub fn voice_snapshot(&self) -> VoiceSnapshot {
        lock(&self.voice).snapshot()
    }

    /// Starts joining a guild or DM voice channel via gateway opcode 4.
    /// Same-channel calls while already connecting/connected/reconnecting are serialized (no-op).
    pub fn join_voice(&self, guild_id: Option<Snowflake>, channel_id: Snowflake) -> bool {
        let (payload, attempt_id, preview_cleanup) = {
            let mut mgr = lock(&self.voice);
            let Some((payload, _handles)) = mgr.begin_join(guild_id, channel_id) else {
                return true;
            };
            // The server only accepts the previous channel's stream-preview DELETE while this
            // connection is still there, so the new join waits for it (bounded, like `leave_voice`).
            let cleanup = mgr.screen_preview_request_task.take().filter(|task| !task.is_finished());
            (payload, mgr.attempt_id, cleanup)
        };
        #[cfg(test)]
        lock(&self.sent_voice_states).push(payload.clone());
        let sent = if self.gateway.is_some() {
            if preview_cleanup.is_some() {
                let gateway = self.gateway.clone();
                let voice = self.voice.clone();
                send_after_preview_cleanup(&self.runtime, preview_cleanup, move || {
                    // A newer join or leave while waiting supersedes this one.
                    if lock(&voice).attempt_id == attempt_id {
                        let _ = send_voice_gateway_update(gateway.as_ref(), &payload);
                    }
                });
                true
            } else {
                send_voice_gateway_update(self.gateway.as_ref(), &payload)
            }
        } else {
            #[cfg(test)]
            {
                true
            }
            #[cfg(not(test))]
            {
                false
            }
        };
        if !sent {
            let mut mgr = lock(&self.voice);
            mgr.state = VoiceConnectionState::Failed(VoiceFailure::GatewayUnavailable);
            mgr.channel_id = None;
            mgr.guild_id = None;
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
        sent
    }

    /// Leaves the active voice channel (`channel_id: null`) and shuts down owned media tasks.
    pub fn leave_voice(&self) {
        let (payload, _handles, preview_cleanup) = {
            let mut mgr = lock(&self.voice);
            let (payload, handles) = mgr.begin_leave();
            // The server only accepts the stream-preview DELETE while this connection is
            // still in the channel, so the leave update has to wait for it.
            let cleanup = mgr.screen_preview_request_task.take().filter(|task| !task.is_finished());
            (payload, handles, cleanup)
        };
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let gateway = self.gateway.clone();
            send_after_preview_cleanup(&self.runtime, preview_cleanup, move || {
                let _ = send_voice_gateway_update(gateway.as_ref(), &payload);
            });
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Leaves the active voice channel and awaits termination of all owned media/connect tasks.
    #[allow(dead_code)]
    pub async fn leave_voice_and_wait(&self) {
        let (payload, handles) = lock(&self.voice).begin_leave();
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        for handle in handles {
            let _ = handle.await;
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Updates local self-mute state and forwards opcode 4 if currently in a voice channel.
    #[allow(dead_code)]
    pub fn set_voice_mute(&self, muted: bool) {
        let payload = lock(&self.voice).set_self_mute(muted);
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Toggles local self-mute using the official `LocalVoiceStateMachine` transition
    /// (unmuting while deafened automatically undeafens).
    pub fn toggle_voice_mute(&self) {
        let payload = lock(&self.voice).toggle_self_mute();
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Updates local self-deaf state and forwards opcode 4 if currently in a voice channel.
    #[allow(dead_code)]
    pub fn set_voice_deaf(&self, deafened: bool) {
        let payload = lock(&self.voice).set_self_deaf(deafened);
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Toggles local self-deaf using the official `LocalVoiceStateMachine` transition
    /// (deafening forces self-mute and records `should_unmute_on_undeafen`; undeafening restores prior unmute).
    pub fn toggle_voice_deaf(&self) {
        let payload = lock(&self.voice).toggle_self_deaf();
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Stores normalized voice device/volume settings and applies them to any active room.
    pub fn set_voice_audio_settings(&self, settings: VoiceAudioSettings) {
        let normalized = settings.normalized();
        let mut mgr = lock(&self.voice);
        mgr.audio_settings = normalized.clone();
        if let Some(media) = &mgr.media {
            media.room.set_audio_settings(&normalized);
        }
        // Input volume 0% silences the microphone, so the effective mute flag may change.
        mgr.apply_audio_mute_flags();
    }

    pub(crate) fn restore_voice_participants(&self, prefs: &crate::prefs::VoiceParticipantPrefs) -> VoiceSnapshot {
        let mut mgr = lock(&self.voice);
        mgr.user_volumes.clone_from(&prefs.volumes);
        mgr.playback_muted_users.clone_from(&prefs.local_mutes);
        mgr.snapshot()
    }

    /// Applies one remote user's local playback mute to the active room.
    pub fn set_voice_user_playback_muted(&self, user_id: Snowflake, muted: bool) {
        let mut mgr = lock(&self.voice);
        if muted {
            mgr.playback_muted_users.insert(user_id);
        } else {
            mgr.playback_muted_users.remove(&user_id);
        }
        if let Some(media) = &mgr.media {
            media.room.set_user_playback_muted(&user_id.to_string(), muted);
        }
        drop(mgr);
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Applies one remote user's local playback volume (`0..=200`, 100 = unchanged).
    pub fn set_voice_user_volume(&self, user_id: Snowflake, volume: u16) {
        let volume = volume.min(200);
        let mut mgr = lock(&self.voice);
        if volume == 100 {
            mgr.user_volumes.remove(&user_id);
        } else {
            mgr.user_volumes.insert(user_id, volume);
        }
        if let Some(media) = &mgr.media {
            media.room.set_user_volume(&user_id.to_string(), volume);
        }
        drop(mgr);
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Sets the keyboard microphone gate (`None` = no override, `Some(false)` = close).
    pub fn set_voice_ptt_gate(&self, gate: Option<bool>) {
        let mut mgr = lock(&self.voice);
        if mgr.ptt_gate == gate {
            return;
        }
        mgr.ptt_gate = gate;
        mgr.apply_audio_mute_flags();
    }

    /// Push-to-mute hold (`VoiceEngineV2AppMediaExecutionAdapter`): while held the mic is muted and
    /// `self_mute: true` is reported to the gateway; the manual mute state is left untouched.
    pub fn set_voice_push_to_mute(&self, held: bool) {
        let mut mgr = lock(&self.voice);
        if mgr.ptm_held == held {
            return;
        }
        mgr.ptm_held = held;
        mgr.apply_audio_mute_flags();
        let payload = mgr.current_state_update_payload();
        drop(mgr);
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    pub(crate) fn voice_microphone_gated_off(&self) -> bool {
        lock(&self.voice).microphone_gated_off()
    }

    #[cfg(test)]
    pub(crate) fn push_video_frame_for_test(&self, frame: DecodedVideoFrame) -> bool {
        let queue = lock(&self.voice).video_frame_queue.clone();
        queue.push(frame)
    }

    /// Tears down active voice media on session close/logout.
    pub(in crate::backend) fn shutdown_voice(&self) {
        self.leave_voice();
    }

    #[cfg(test)]
    pub(crate) fn set_voice_transport_for_test(&self, transport: Arc<dyn VoiceTransport>) {
        lock(&self.voice).transport = transport;
    }

    #[cfg(test)]
    pub(crate) fn feed_voice_dispatch_for_test(&self, dispatch: &fluxer_client_core::Dispatch) {
        on_gateway_dispatch_inner(
            dispatch,
            &self.state,
            &self.voice,
            self.gateway.as_ref(),
            &self.runtime,
            &self.events,
            Some(&self.sent_voice_states),
        );
    }

    /// Rings DM/group DM call recipients (`POST /channels/{channel_id}/call/ring`).
    pub fn ring_dm_call(&self, channel_id: Snowflake, recipients: Option<Vec<Snowflake>>) {
        #[cfg(test)]
        super::super::lock_sent(&self.sent_call_rings).push((channel_id, recipients.clone()));
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let recipient_strings: Option<Vec<String>> =
                recipients.map(|ids| ids.into_iter().map(|id| id.to_string()).collect());
            if let Err(err) = rest
                .ring_call_recipients(&channel_id.to_string(), recipient_strings.as_deref())
                .await
            {
                let _ = events.send(UiEvent::ActionFailed {
                    error: format!("Could not ring call recipients: {err}"),
                });
            }
        });
    }

    /// Stops ringing DM/group DM call recipients (`POST /channels/{channel_id}/call/stop-ringing`).
    pub fn stop_ringing_dm_call(&self, channel_id: Snowflake, recipients: Option<Vec<Snowflake>>) {
        #[cfg(test)]
        super::super::lock_sent(&self.sent_call_stop_rings).push((channel_id, recipients.clone()));
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let recipient_strings: Option<Vec<String>> =
                recipients.map(|ids| ids.into_iter().map(|id| id.to_string()).collect());
            if let Err(err) = rest
                .stop_ringing_call_recipients(&channel_id.to_string(), recipient_strings.as_deref())
                .await
            {
                let msg = err.to_string();
                if !msg.contains("NO_ACTIVE_CALL") && !msg.contains("HTTP 404") {
                    let _ = events.send(UiEvent::ActionFailed {
                        error: format!("Could not decline call: {err}"),
                    });
                }
            }
        });
    }
}
