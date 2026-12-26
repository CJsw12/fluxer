//! Voice popouts, voice/DM calls, screen share picker and voice name lookups.

use super::*;
use gpui_kit::component::WindowExt as _;

impl ClientView {
    pub(crate) fn toggle_user_area_popout(&mut self, cx: &mut Context<Self>) {
        self.user_area_popout_open = !self.user_area_popout_open;
        self.user_area_submenu = None;
        if self.user_area_popout_open {
            self.voice_popout = None;
            self.guild_header_popout_open = false;
        }
        cx.notify();
    }

    pub(crate) fn toggle_guild_header_popout(&mut self, cx: &mut Context<Self>) {
        self.guild_header_popout_open = !self.guild_header_popout_open;
        if self.guild_header_popout_open {
            self.user_area_popout_open = false;
            self.voice_popout = None;
        }
        cx.notify();
    }

    pub(crate) fn toggle_voice_popout(&mut self, kind: VoicePopoutKind, cx: &mut Context<Self>) {
        if self.voice_popout == Some(kind) {
            self.voice_popout = None;
        } else {
            self.voice_popout = Some(kind);
            self.voice_details_advanced_open = false;
            self.user_area_popout_open = false;
            self.guild_header_popout_open = false;
            self.voice_context_menu = None;
            self.refresh_audio_devices(cx);
            if kind == VoicePopoutKind::Camera {
                self.backend.request_camera_devices();
            }
        }
        cx.notify();
    }

    /// Mouse-down outside an open `VoiceDetailsPopout`. Deferred so the button under the pointer
    /// can switch or reopen the popout on the same click without being dismissed afterwards.
    pub(crate) fn dismiss_voice_popup_outside(
        &mut self,
        _: &gpui_kit::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open_kind = self.voice_popout;
        cx.defer_in(window, move |this, _, cx| {
            if matches!(
                open_kind,
                Some(VoicePopoutKind::Details | VoicePopoutKind::StageDetails)
            ) && this.voice_popout == open_kind
            {
                this.voice_popout = None;
                cx.notify();
            }
        });
    }

    pub(crate) fn dismiss_voice_popout_outside(&mut self, _: &gpui_kit::MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let open_kind = self.voice_popout;
        cx.defer_in(window, move |this, _, cx| {
            // A control pressed outside the popout can switch to a different popout.
            if open_kind.is_some() && this.voice_popout == open_kind {
                this.voice_popout = None;
                cx.notify();
            }
        });
    }

    pub(crate) fn open_voice_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.voice_popout = None;
        self.user_area_popout_open = false;
        self.backend.request_camera_devices();
        if !matches!(self.overlay, Overlay::Settings(_)) {
            self.open_settings(window, cx);
        }
        self.select_settings_tab(ui::settings::SettingsTab::VoiceVideo, cx);
    }

    /// Opens Voice & video settings on its Video sub-section (`openVoiceVideoSettings(..., 'video')`).
    pub(crate) fn open_voice_video_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_voice_settings(window, cx);
        if let Overlay::Settings(modal) = &mut self.overlay {
            modal.active_section = Some("video");
        }
        cx.notify();
    }

    /// Stores the new voice snapshot and plays the voice/screen-share sounds its change implies.
    pub(crate) fn set_voice(&mut self, next: crate::backend::voice::VoiceSnapshot) {
        let now = std::time::Instant::now();
        let me = self.backend.state().current_user_id();
        let settled = self
            .voice_joined_at
            .is_none_or(|at| now.saturating_duration_since(at) >= crate::notify::voice_sounds::ROSTER_SETTLE);
        let joined_remotes = crate::notify::voice_sounds::joined_remote_users(&self.voice, &next, me, settled);
        let sounds = crate::notify::voice_sounds::voice_sounds(&self.voice, &next, me, settled);
        // The channel id is set while still connecting, so a real join arrives as `Connected` with an
        // unchanged channel id: compare the connection state too, or the own entrance sound never fires.
        let was_connected = self.voice.state == crate::backend::voice::VoiceConnectionState::Connected;
        let local_join = sounds.contains(&crate::notify::Sound::UserJoin)
            && (!was_connected || next.channel_id != self.voice.channel_id);
        if local_join {
            self.voice_joined_at = Some(now);
            self.last_input_at = now;
        }
        if !next.self_mute && !next.self_deaf && me.is_some_and(|id| next.is_speaking(id)) {
            self.last_input_at = now;
        }
        let lost_primary = self.voice.watched_video_track.as_ref().filter(|_| next.watched_video_track.is_none());
        let lost_local = self.voice_focus_local_screen && !next.self_stream;
        let mut next = next;
        let same_channel = next.state == crate::backend::voice::VoiceConnectionState::Connected
            && self.voice.channel_id == next.channel_id;
        let restore_focus = same_channel && (lost_primary.is_some() || lost_local);
        let previous_sid = lost_primary.map(|track| track.track_sid.clone());
        if lost_local {
            self.voice_focus_local_screen = false;
        }
        if same_channel {
            next.entrance_speaking_until = std::mem::take(&mut self.voice.entrance_speaking_until);
        } else if next.state != crate::backend::voice::VoiceConnectionState::Connecting {
            // Left the channel (a reconnect keeps it): effects waiting for a chime are void.
            self.entrance_gate.clear();
        }
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay
            && modal.selected_device_id.as_ref().is_some_and(|id| {
                !next.camera_devices.iter().any(|device| &device.id == id)
            })
        {
            modal.selected_device_id = None;
        }
        self.voice = next;
        let voice_connected = matches!(
            self.voice.state,
            crate::backend::voice::VoiceConnectionState::Connected
        );
        let channel_label = if voice_connected {
            self.voice.channel_id.and_then(|cid| {
                let state = self.backend.state();
                state.channels.get(&cid).map(crate::view_model::channel_name)
            })
        } else {
            None
        };
        crate::tray::sync_voice_state(crate::tray::TrayVoiceState {
            connected: voice_connected,
            channel_label,
            self_mute: self.voice.self_mute,
            self_deaf: self.voice.self_deaf,
        });
        self.start_pending_dm_video();
        self.start_pending_watch_stream();
        self.auto_watch_remote_cameras();
        if restore_focus {
            self.restore_voice_focus(previous_sid.as_deref());
        }
        if local_join {
            self.maybe_play_local_entrance_sound();
        }
        for sound in sounds {
            if sound == crate::notify::Sound::UserJoin && !local_join && !joined_remotes.is_empty() {
                let max_vol = joined_remotes
                    .iter()
                    .filter(|&&uid| !self.prefs.is_entrance_sound_muted(uid))
                    .map(|&uid| self.prefs.entrance_sound_volume(uid))
                    .max()
                    .unwrap_or(0);
                if max_vol > 0 {
                    self.notifier.play_voice_scaled(sound, max_vol, now);
                }
            } else {
                self.notifier.play_voice(sound, now);
            }
        }
        // The chimes started above: entrance effects of the same users play after them.
        let mut chimed = joined_remotes;
        if local_join {
            chimed.extend(me);
        }
        if !chimed.is_empty() {
            crate::notify::entrance::record_event(format!("join chime started for {} user(s)", chimed.len()));
            for request in self.entrance_gate.chime_started(&chimed, now) {
                self.start_entrance_effect(request, now);
            }
        }
    }

    /// Why an entrance effect must not play now (`EntranceSoundPlay.ts` + `EntranceSoundPlaybackEngine.play`).
    fn entrance_skip_reason(&self, user_id: Snowflake, channel_id: Snowflake) -> Option<&'static str> {
        if self.voice.state != crate::backend::voice::VoiceConnectionState::Connected
            || self.voice.channel_id != Some(channel_id)
        {
            Some("other channel")
        } else if self.prefs.is_entrance_sound_muted(user_id) {
            Some("muted sender")
        } else if self.voice.self_deaf || self.voice.server_deaf {
            Some("deafened")
        } else if self.notifier.streamer_disable_sounds {
            Some("streamer mode")
        } else if !self.notifier.sounds_enabled {
            Some("sounds off")
        } else {
            None
        }
    }

    /// Plays one entrance effect now and keeps the sender's speaking ring on for its duration + 80 ms.
    fn start_entrance_effect(&mut self, request: crate::notify::entrance::PendingEntrance, now: std::time::Instant) {
        if let Some(reason) = self.entrance_skip_reason(request.user_id, request.channel_id) {
            crate::notify::entrance::record_event(format!("user {}: dropped after chime ({reason})", request.user_id));
            return;
        }
        crate::notify::entrance::record_event(format!(
            "user {} channel {}: play {}ms after the event",
            request.user_id,
            request.channel_id,
            now.saturating_duration_since(request.received_at).as_millis()
        ));
        self.backend.play_entrance_sound_clip(request.url, request.hash, request.volume);
        let until = now
            + std::time::Duration::from_millis(request.duration_ms)
            + crate::notify::entrance::SPEAKING_RELEASE_PADDING;
        self.voice.entrance_speaking_until.insert(request.user_id, until);
    }

    /// Keeps a short timer alive while an effect waits for its chime or a speaking ring is on, so the ring
    /// turns off at `duration + 80 ms` without a state change in render.
    pub(crate) fn sync_entrance_tick(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        let active = !self.voice.entrance_speaking_until.is_empty() || self.entrance_gate.has_pending(now);
        if !active {
            self._entrance_tick = None;
        } else if self._entrance_tick.is_none() {
            self._entrance_tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(40)).await;
                    let keep_running = this.update(cx, |view, cx| view.entrance_tick(cx)).unwrap_or(false);
                    if !keep_running {
                        break;
                    }
                }
            }));
        }
    }

    fn entrance_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let now = std::time::Instant::now();
        let before = self.voice.entrance_speaking_until.len();
        self.voice.entrance_speaking_until.retain(|_, until| *until > now);
        if self.voice.entrance_speaking_until.len() != before {
            cx.notify();
        }
        let keep = !self.voice.entrance_speaking_until.is_empty() || self.entrance_gate.has_pending(now);
        if !keep {
            self._entrance_tick = None;
        }
        keep
    }

    /// `ENTRANCE_SOUND_PLAY` (`EntranceSoundPlay.ts` + `EntranceSoundPlaybackEngine.play`): only for the
    /// connected channel, then skipped for a muted sender, a deafened listener, streamer mode or
    /// sounds off, played at listener volume x output volume after the sender's join chime started.
    pub(crate) fn on_entrance_sound_play(
        &mut self,
        user_id: Snowflake,
        channel_id: Snowflake,
        hash: &str,
        url: &str,
        duration_ms: u64,
    ) {
        let skip = self.entrance_skip_reason(user_id, channel_id);
        crate::notify::entrance::record_event(format!("user {user_id} channel {channel_id}: {}", skip.unwrap_or("play")));
        if skip.is_some() {
            return;
        }
        let listener = u32::from(self.prefs.entrance_sound_volume(user_id));
        let output = u32::from(self.prefs.data.voice_output_volume);
        let now = std::time::Instant::now();
        let request = crate::notify::entrance::PendingEntrance {
            user_id,
            channel_id,
            hash: hash.to_owned(),
            url: url.to_owned(),
            volume: u16::try_from(listener * output / 100).unwrap_or(u16::MAX),
            duration_ms,
            received_at: now,
        };
        if let Some(ready) = self.entrance_gate.submit(request, now) {
            self.start_entrance_effect(ready, now);
        }
    }

    fn maybe_play_local_entrance_sound(&self) {
        // The official app has no "Where it plays" switch: the scope sounds alone decide (None = default chime).
        let Some(channel_id) = self.voice.channel_id else { return };
        let scope = {
            let state = self.backend.state();
            match state.channels.get(&channel_id).and_then(|c| c.guild_id) {
                Some(guild_id) => fluxer_client_core::rest::EntranceSoundScope::Community(guild_id),
                None => fluxer_client_core::rest::EntranceSoundScope::DirectMessages,
            }
        };
        if let Some(sound) = self.entrance_sound_library.resolve(scope) {
            self.backend.play_entrance_sound(channel_id, sound.id.clone());
        }
    }

    /// Default focus target (`usePinnedTrackRef.ts` `defaultFocusTrack`): when the focused stream
    /// ends (it left the published tracks, as opposed to the user stopping it), the first remaining
    /// remote screen share in publish order takes the focus; with none left the stage is back on
    /// the grid (the manager already released the watch).
    fn restore_voice_focus(&mut self, previous_sid: Option<&str>) {
        if self.voice_stream_grid
            || self.voice.state != crate::backend::voice::VoiceConnectionState::Connected
            || self.voice.watched_video_track.is_some()
            || self.voice_focus_local_screen
        {
            return;
        }
        let track = pick_default_voice_focus(
            &self.voice.published_tracks,
            self.user.as_ref().map(|u| u.id),
            &self.voice_locally_disabled_videos,
            previous_sid,
        );
        if self.voice.self_stream && track.as_ref().is_none_or(|t| t.source != crate::backend::voice::VoiceTrackSource::ScreenShare) {
            self.voice_focus_local_screen = true;
            return;
        }
        let Some(track) = track else {
            return;
        };
        match self.backend.watch_video_track(track) {
            Ok(_) => {
                self.voice_watch_error = None;
                self.voice = self.backend.voice_snapshot();
                self.sync_watched_video_frame();
            }
            Err(err) => tracing::debug!(%err, "default voice focus failed"),
        }
    }

    /// Auto-subscribes to remote camera tracks so they play without clicking Watch (`useVoiceCallTracksAndLayout.ts`).
    fn auto_watch_remote_cameras(&mut self) {
        if self.voice.state != crate::backend::voice::VoiceConnectionState::Connected {
            return;
        }
        let me = self.user.as_ref().map(|u| u.id);
        let cameras: Vec<_> = self
            .voice
            .published_tracks
            .iter()
            .filter(|t| t.source == crate::backend::voice::VoiceTrackSource::Camera)
            .filter(|t| {
                let uid = crate::backend::voice::parse_participant_user_id(&t.participant_identity);
                uid != me && uid.is_none_or(|u| !self.voice_locally_disabled_videos.contains(&u))
            })
            .filter(|t| !self.voice.watched_video_tracks.iter().any(|w| w.track_sid == t.track_sid))
            .cloned()
            .collect();
        let mut added = false;
        for cam in cameras {
            if self.backend.add_watched_video_track(cam).is_ok() {
                added = true;
            }
        }
        if added {
            self.voice = self.backend.voice_snapshot();
        }
    }

    /// Completes a deferred sidebar double-click / hover-card watch once the voice channel connects
    /// and publishes the streamer's video track (`useStreamWatchDoubleClick.ts`).
    fn start_pending_watch_stream(&mut self) {
        let Some((channel_id, user_id)) = self.pending_watch_stream else { return };
        if self.voice.channel_id.is_some() && self.voice.channel_id != Some(channel_id) {
            self.pending_watch_stream = None;
            return;
        }
        if self.voice.channel_id != Some(channel_id) {
            return;
        }
        let track = self
            .voice
            .published_tracks
            .iter()
            .find(|t| {
                t.source == crate::backend::voice::VoiceTrackSource::ScreenShare
                    && crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id)
            })
            .or_else(|| {
                self.voice.published_tracks.iter().find(|t| {
                    t.source == crate::backend::voice::VoiceTrackSource::Camera
                        && crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id)
                })
            })
            .cloned();
        let Some(track) = track else { return };
        self.pending_watch_stream = None;
        self.voice_focus_local_screen = false;
        self.voice_stream_grid = false;
        self.voice_stage_open = true;
        let watched = match self.backend.watch_video_track(track.clone()) {
            Ok(_) => {
                self.voice_watch_error = None;
                self.error = None;
                true
            }
            Err(err) => {
                let msg = l10n::tr(err);
                self.voice_watch_error = Some((track.track_sid, msg.clone()));
                self.error = Some(msg.into());
                false
            }
        };
        self.voice = self.backend.voice_snapshot();
        if watched {
            self.play_watch_sound(crate::notify::Sound::ViewerJoin);
        }
        self.sync_watched_video_frame();
    }

    /// A participant row was dropped on voice channel `target` (drag to move,
    /// `ChannelItem.tsx:346-368`); the context menu's "Move to" shares the REST call.
    pub(crate) fn drop_voice_member(
        &mut self,
        drag: &crate::ui::channel_list::VoiceMemberDragPayload,
        target: Snowflake,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::channel_list::{VoiceDropAction, voice_drop_action};
        self.channel_drag.member_dragging = None;
        let me = self.backend.state().current_user_id();
        let action = {
            let state = self.backend.state();
            let target_is_voice = state
                .channels
                .get(&target)
                .is_some_and(|c| c.kind == fluxer_client_core::state::ChannelKind::GuildVoice && c.guild_id == Some(drag.guild_id));
            voice_drop_action(
                state.can_move_members(drag.guild_id),
                drag.current_channel_id,
                target,
                target_is_voice,
                me == Some(drag.user_id),
                state.member_can_connect(drag.user_id, target),
            )
        };
        match action {
            Some(VoiceDropAction::JoinSelf) => self.join_voice_channel(target, cx),
            Some(VoiceDropAction::MoveMember) => {
                let seq = self.next_moderation_seq();
                let patch = fluxer_client_core::rest::GuildMemberPatch {
                    channel_id: Some(Some(target)),
                    ..Default::default()
                };
                self.backend.update_guild_member_moderation(seq, drag.guild_id, drag.user_id, false, patch, None);
            }
            None => {}
        }
        cx.notify();
    }

    pub(crate) fn join_voice_channel(&mut self, channel_id: Snowflake, cx: &mut Context<Self>) {
        self.voice_join_preview = None;
        if self.voice.channel_id == Some(channel_id)
            && matches!(
                self.voice.state,
                crate::backend::voice::VoiceConnectionState::Connected
                    | crate::backend::voice::VoiceConnectionState::Connecting
                    | crate::backend::voice::VoiceConnectionState::Reconnecting
            )
        {
            self.voice_stage_open = true;
            cx.notify();
            return;
        }
        let target = {
            let state = self.backend.state();
            let Some(ch) = state.channels.get(&channel_id) else { return };
            if ch.kind != fluxer_client_core::state::ChannelKind::GuildVoice && ch.guild_id.is_some() {
                return;
            }
            if ch.guild_id.is_some() {
                let perms = state.channel_permissions(channel_id);
                let required = fluxer_client_core::state::bits::VIEW_CHANNEL
                    | fluxer_client_core::state::bits::CONNECT;
                if (perms & required) != required {
                    self.error = Some(l10n::tr("You do not have permission to connect to this voice channel.").into());
                    cx.notify();
                    return;
                }
                let me = state.current_user_id();
                if voice_channel_full(ch.user_limit.unwrap_or(0), &self.voice.members_in_channel(channel_id), me) {
                    self.error = Some(
                        l10n::tr("Voice channel full: this voice channel is at its user limit.").into(),
                    );
                    cx.notify();
                    return;
                }
            }
            ch.guild_id
        };
        self.error = None;
        // Saved device/volume/VAD prefs reach the backend only on change, so push them before every join.
        self.sync_voice_audio_settings();
        self.backend.join_voice(target, channel_id);
        self.set_voice(self.backend.voice_snapshot());
        self.sync_voice_afk_timer(cx);
        self.voice_stage_open = target.is_some() && self.voice.channel_id.is_some();
        cx.notify();
    }

    /// Official `AFK_CHECK_INTERVAL_MS` (`media_engine_facade/shared.ts:43`).
    pub(crate) const AFK_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

    pub(crate) fn note_user_activity(&mut self) {
        self.last_input_at = std::time::Instant::now();
    }

    /// Starts or stops the 10-second guild voice AFK check timer
    /// (`MediaEngineFacade.ts:2368,2392,2418-2453`).
    pub(crate) fn sync_voice_afk_timer(&mut self, cx: &mut Context<Self>) {
        let in_guild_voice = self.voice.state == crate::backend::voice::VoiceConnectionState::Connected
            && self.voice.guild_id.is_some()
            && self.voice.channel_id.is_some();
        if in_guild_voice {
            if self._afk_timer.is_none() {
                self._afk_timer = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Self::AFK_CHECK_INTERVAL).await;
                        let keep_running = this.update(cx, |view, cx| view.check_voice_afk(cx)).unwrap_or(false);
                        if !keep_running {
                            break;
                        }
                    }
                }));
            }
        } else {
            self._afk_timer = None;
        }
    }

    /// Evaluates whether the local user should be moved to the guild AFK voice
    /// channel (`VoiceAfkTracking.ts:10-32`). Returns `false` when the timer
    /// should stop.
    pub(crate) fn check_voice_afk(&mut self, cx: &mut Context<Self>) -> bool {
        if self.voice.state != crate::backend::voice::VoiceConnectionState::Connected
            || self.voice.guild_id.is_none()
            || self.voice.channel_id.is_none()
        {
            self._afk_timer = None;
            return false;
        }
        let me = self.backend.state().current_user_id();
        if !self.voice.self_mute && !self.voice.self_deaf && me.is_some_and(|id| self.voice.active_speakers.contains(&id)) {
            self.last_input_at = std::time::Instant::now();
            return true;
        }
        let target = {
            let state = self.backend.state();
            afk_move_target(&self.voice, &state, self.last_input_at.elapsed())
        };
        if let Some(afk_channel_id) = target {
            self.last_input_at = std::time::Instant::now();
            self.join_voice_channel(afk_channel_id, cx);
        }
        true
    }

    fn start_dm_call(&mut self, channel_id: Snowflake, allow_ring: bool, cx: &mut Context<Self>) {
        let was_active = self.voice.channel_id == Some(channel_id)
            && matches!(
                self.voice.state,
                crate::backend::voice::VoiceConnectionState::Connected
                    | crate::backend::voice::VoiceConnectionState::Connecting
                    | crate::backend::voice::VoiceConnectionState::Reconnecting
            );
        let (can_ring, targets, call_exists) = {
            let state = self.backend.state();
            let me = state.current_user_id();
            let Some(ch) = state.channels.get(&channel_id) else { return };
            let can_ring = matches!(
                ch.kind,
                fluxer_client_core::state::ChannelKind::Dm | fluxer_client_core::state::ChannelKind::GroupDm
            );
            let recipients: Vec<Snowflake> = ch
                .recipients
                .iter()
                .map(|u| u.id)
                .filter(|id| Some(*id) != me)
                .collect();
            (can_ring, (!recipients.is_empty()).then_some(recipients), state.calls.contains_key(&channel_id))
        };
        self.join_voice_channel(channel_id, cx);
        if allow_ring && !was_active && !call_exists && can_ring && self.voice.channel_id == Some(channel_id) {
            if let Some(targets) = targets.clone() {
                self.outgoing_ring_targets.insert(channel_id, targets);
            }
            self.backend.ring_dm_call(channel_id, targets);
        }
    }

    pub(crate) fn ring_dm_user(&mut self, channel_id: Snowflake, user_id: Snowflake, cx: &mut Context<Self>) {
        self.backend.ring_dm_call(channel_id, Some(vec![user_id]));
        let targets = self.outgoing_ring_targets.entry(channel_id).or_default();
        if !targets.contains(&user_id) {
            targets.push(user_id);
        }
        cx.notify();
    }

    pub(crate) fn stop_ringing_dm_user(&mut self, channel_id: Snowflake, user_id: Snowflake, cx: &mut Context<Self>) {
        self.backend.stop_ringing_dm_call(channel_id, Some(vec![user_id]));
        if let Some(targets) = self.outgoing_ring_targets.get_mut(&channel_id) {
            targets.retain(|id| *id != user_id);
            if targets.is_empty() {
                self.outgoing_ring_targets.remove(&channel_id);
            }
        }
        cx.notify();
    }

    fn is_dm_call_channel(&self, channel_id: Snowflake) -> bool {
        self.backend.state().channels.get(&channel_id).is_some_and(|ch| {
            matches!(
                ch.kind,
                fluxer_client_core::state::ChannelKind::Dm | fluxer_client_core::state::ChannelKind::GroupDm
            )
        })
    }

    /// Returns `(needs_confirm, allow_ring)` for initiating or joining a DM call.
    /// Existing active calls skip confirmation with `allow_ring = false`, preventing a
    /// `CALL_DELETE` race between the check and `start_dm_call` from ringing unconfirmed.
    fn dm_call_confirm_plan(&self, channel_id: Snowflake, bypass_confirm: bool) -> (bool, bool) {
        if bypass_confirm {
            return (false, true);
        }
        let already_in_call = self.voice.channel_id == Some(channel_id)
            && matches!(
                self.voice.state,
                crate::backend::voice::VoiceConnectionState::Connected
                    | crate::backend::voice::VoiceConnectionState::Connecting
                    | crate::backend::voice::VoiceConnectionState::Reconnecting
            );
        if already_in_call {
            return (false, false);
        }
        let state = self.backend.state();
        if state.calls.contains_key(&channel_id) {
            return (false, false);
        }
        let confirm =
            fluxer_client_core::rest::UserSettingsPatch::confirm_before_starting_calls(&state.user_settings.raw);
        (confirm, true)
    }

    fn open_start_dm_call_confirm(
        &mut self,
        channel_id: Snowflake,
        video: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        let (title, description) = if video {
            (l10n::tr("Start video call"), l10n::tr("Start a video call?"))
        } else {
            (l10n::tr("Start voice call"), l10n::tr("Start a voice call?"))
        };
        window.open_alert_dialog(cx, move |alert, window, _| {
            let view = view.clone();
            alert
                .confirm()
                .margin_top(crate::ui::alert_center::alert_margin_top(window, &description, 0.0))
                .title(title.clone())
                .description(description.clone())
                .ok_text(title.clone())
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |v, cx| {
                        if video {
                            v.start_dm_video_call_in(channel_id, true, cx);
                        } else {
                            v.start_dm_voice_call_in(channel_id, true, cx);
                        }
                    });
                    true
                })
        });
    }

    /// Official `CallUtils.requestStartCall` (voice): confirms before starting a new call when enabled.
    pub(crate) fn request_start_dm_voice_call(
        &mut self,
        bypass_confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel_id) = self.selected_channel else { return };
        self.request_start_dm_voice_call_in(channel_id, bypass_confirm, window, cx);
    }

    pub(crate) fn request_start_dm_voice_call_in(
        &mut self,
        channel_id: Snowflake,
        bypass_confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_dm_call_channel(channel_id) {
            return;
        }
        let (needs_confirm, allow_ring) = self.dm_call_confirm_plan(channel_id, bypass_confirm);
        if needs_confirm {
            self.open_start_dm_call_confirm(channel_id, false, window, cx);
        } else {
            self.start_dm_voice_call_in(channel_id, allow_ring, cx);
        }
    }

    /// Official `CallUtils.requestStartCall` (video): confirms before starting a new call when enabled.
    pub(crate) fn request_start_dm_video_call(
        &mut self,
        bypass_confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel_id) = self.selected_channel else { return };
        if !self.is_dm_call_channel(channel_id) {
            return;
        }
        let (needs_confirm, allow_ring) = self.dm_call_confirm_plan(channel_id, bypass_confirm);
        if needs_confirm {
            self.open_start_dm_call_confirm(channel_id, true, window, cx);
        } else {
            self.start_dm_video_call_in(channel_id, allow_ring, cx);
        }
    }

    pub(crate) fn start_dm_voice_call_in(&mut self, channel_id: Snowflake, allow_ring: bool, cx: &mut Context<Self>) {
        self.start_dm_call(channel_id, allow_ring, cx);
    }

    pub(crate) fn start_dm_video_call_in(&mut self, channel_id: Snowflake, allow_ring: bool, cx: &mut Context<Self>) {
        // Warm the device list so the connected-state check below knows whether a camera exists.
        self.backend.request_camera_devices();
        self.start_dm_call(channel_id, allow_ring, cx);
        if self.voice.channel_id == Some(channel_id) {
            self.pending_dm_video_call = Some(channel_id);
            self.start_pending_dm_video();
            self.flush_dm_video_notice(cx);
            cx.notify();
        }
    }

    /// Starts the camera for a pending DM video call once its voice session is connected. Without a
    /// camera device the call stays up and only a notice is shown.
    pub(crate) fn start_pending_dm_video(&mut self) {
        use crate::backend::voice::VoiceConnectionState as S;
        let Some(channel_id) = self.pending_dm_video_call else { return };
        if self.voice.channel_id != Some(channel_id) || matches!(self.voice.state, S::Disconnected | S::Failed(_)) {
            self.pending_dm_video_call = None;
            return;
        }
        if self.voice.state != S::Connected {
            return;
        }
        self.pending_dm_video_call = None;
        if self.voice.self_video {
            return;
        }
        if self.voice.camera_devices.is_empty() {
            self.dm_video_notice = Some(l10n::tr("No camera found"));
            return;
        }
        let opts = self.camera_options_from_prefs();
        if let Err(err) = self.backend.start_camera(opts) {
            self.dm_video_notice = Some(l10n::tr(err));
        }
    }

    /// Shows the camera notice a DM video call left behind (the call itself stays up).
    pub(crate) fn flush_dm_video_notice(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.dm_video_notice.take() {
            self.show_error_toast(text, cx);
        }
    }

    /// Recomputes the incoming call banner and synchronizes the looping ringtone
    /// with gateway `CALL_CREATE`/`CALL_UPDATE`/`CALL_DELETE` and voice state.
    pub(crate) fn sync_incoming_call(&mut self) {
        let next = {
            let state = self.backend.state();
            let incoming = state.incoming_call_channels();
            self.ignored_incoming_calls.retain(|ch| incoming.contains(ch));
            let active_voice_channel = match self.voice.state {
                crate::backend::voice::VoiceConnectionState::Connected
                | crate::backend::voice::VoiceConnectionState::Connecting
                | crate::backend::voice::VoiceConnectionState::Reconnecting => self.voice.channel_id,
                _ => None,
            };
            self.outgoing_ring_targets
                .retain(|ch, _| state.calls.contains_key(ch) || active_voice_channel == Some(*ch));
            let me = state.current_user_id();
            incoming
                .into_iter()
                .find(|ch| !self.ignored_incoming_calls.contains(ch) && active_voice_channel != Some(*ch))
                .map(|channel_id| {
                    let caller_name = state
                        .channels
                        .get(&channel_id)
                        .and_then(|ch| {
                            if let Some(name) = ch.name.as_deref().filter(|s| !s.trim().is_empty()) {
                                return Some(name.to_owned());
                            }
                            let names: Vec<String> = ch
                                .recipients
                                .iter()
                                .filter(|u| Some(u.id) != me)
                                .map(|u| u.display_name().to_owned())
                                .collect();
                            (!names.is_empty()).then(|| names.join(", "))
                        })
                        .unwrap_or_else(|| crate::ui::l10n::tr("Incoming call"));
                    crate::ui::incoming_call::IncomingCallBanner {
                        channel_id,
                        caller_name: caller_name.into(),
                    }
                })
        };
        self.active_incoming_call = next;
        if self.active_incoming_call.is_some() {
            self.notifier.start_incoming_ring();
        } else {
            self.notifier.stop_incoming_ring();
        }
    }

    /// Accepts an incoming DM/group DM call: stops the ringtone, opens the DM, and joins voice.
    pub(crate) fn accept_incoming_call(&mut self, channel_id: Snowflake, cx: &mut Context<Self>) {
        self.notifier.stop_incoming_ring();
        self.active_incoming_call = None;
        self.ignored_incoming_calls.insert(channel_id);
        self.open_channel(None, channel_id, cx);
        self.join_voice_channel(channel_id, cx);
    }

    /// Rejects an incoming DM/group DM call: stops the ringtone and sends `stop-ringing`.
    pub(crate) fn reject_incoming_call(&mut self, channel_id: Snowflake, cx: &mut Context<Self>) {
        self.notifier.stop_incoming_ring();
        self.active_incoming_call = None;
        self.ignored_incoming_calls.insert(channel_id);
        let me = self.backend.state().current_user_id();
        self.backend.stop_ringing_dm_call(channel_id, me.map(|id| vec![id]));
        cx.notify();
    }

    /// Ignores an incoming DM/group DM call locally without calling `stop-ringing`.
    pub(crate) fn ignore_incoming_call(&mut self, channel_id: Snowflake, cx: &mut Context<Self>) {
        self.notifier.stop_incoming_ring();
        self.active_incoming_call = None;
        self.ignored_incoming_calls.insert(channel_id);
        cx.notify();
    }

    pub(crate) fn leave_voice_channel(&mut self, cx: &mut Context<Self>) {
        if let Some(channel_id) = self.voice.channel_id
            && let Some(targets) = self.outgoing_ring_targets.remove(&channel_id)
        {
            let still_ringing: Vec<Snowflake> = {
                let state = self.backend.state();
                if let Some(call) = state.calls.get(&channel_id) {
                    targets.into_iter().filter(|id| call.ringing.contains(id)).collect()
                } else {
                    targets
                }
            };
            if !still_ringing.is_empty() {
                self.backend.stop_ringing_dm_call(channel_id, Some(still_ringing));
            }
        }
        self.backend.leave_voice();
        self.set_voice(self.backend.voice_snapshot());
        self.voice_stage_open = false;
        self.voice_popout = None;
        self.close_connection_bound_popouts(cx);
        self.sync_watched_video_frame();
        cx.notify();
    }

    /// Participant context menu "Mute playback": silences one remote user for the local user only.
    pub(crate) fn toggle_user_playback_mute(&mut self, user_id: Snowflake, cx: &mut Context<Self>) {
        let muted = !self.voice.playback_muted_users.contains(&user_id);
        self.prefs.set_voice_user_playback_muted(user_id, muted);
        self.backend.set_voice_user_playback_muted(user_id, muted);
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }

    pub(crate) fn set_voice_user_volume(&mut self, user_id: Snowflake, volume: u16) {
        self.prefs.set_voice_user_volume(user_id, volume);
        self.backend.set_voice_user_volume(user_id, volume);
        self.set_voice(self.backend.voice_snapshot());
    }

    pub(crate) fn toggle_voice_mute(&mut self, cx: &mut Context<Self>) {
        self.backend.toggle_voice_mute();
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }

    pub(crate) fn toggle_voice_deaf(&mut self, cx: &mut Context<Self>) {
        self.backend.toggle_voice_deaf();
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }

    pub(crate) fn handle_screen_share_button(&mut self, cx: &mut Context<Self>) {
        if self.voice.self_stream {
            self.backend.stop_screen_share();
            self.error = None;
            self.set_voice(self.backend.voice_snapshot());
            cx.notify();
        } else {
            self.open_screen_share_picker(cx);
        }
    }

    pub(crate) fn open_screen_share_picker(&mut self, cx: &mut Context<Self>) {
        if self.voice.state != crate::backend::voice::VoiceConnectionState::Connected {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.backend.request_screen_sources();
        self.backend.request_camera_devices();
        let mut modal = ui::screen_share_modal::ScreenSharePickerModal::from_prefs_mode(
            &self.prefs.data.streaming_mode,
            &self.prefs.data.video_resolution,
            self.prefs.data.video_fps,
            self.prefs.effective_screen_share_codec(),
        );
        modal.include_audio = self.prefs.data.share_app_audio;
        modal.include_preview = !self.prefs.data.disable_stream_previews;
        self.overlay = Overlay::ScreenSharePicker(modal);
        cx.notify();
    }

    pub(crate) fn set_screen_share_picker_tab(
        &mut self,
        tab: ui::screen_share_modal::ScreenShareTab,
        cx: &mut Context<Self>,
    ) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.tab = tab;
            modal.include_audio = match tab {
                ui::screen_share_modal::ScreenShareTab::Applications => self.prefs.data.share_app_audio,
                ui::screen_share_modal::ScreenShareTab::Screens => self.prefs.data.share_desktop_audio,
                ui::screen_share_modal::ScreenShareTab::Devices => self.prefs.data.share_device_audio,
            };
            modal.selected_source_kind = match tab {
                ui::screen_share_modal::ScreenShareTab::Screens => "screen".to_owned(),
                ui::screen_share_modal::ScreenShareTab::Applications => "window".to_owned(),
                ui::screen_share_modal::ScreenShareTab::Devices => "device".to_owned(),
            };
            modal.selected_source_id = None;
            modal.menu = None;
        } else {
            return;
        }
        if tab == ui::screen_share_modal::ScreenShareTab::Devices {
            // Refresh the camera list every time the Devices tab opens (official `autoRefresh`).
            self.backend.request_camera_devices();
        }
        cx.notify();
    }

    /// Devices tab card click: only selects the device; the footer `Stream` button starts it.
    pub(crate) fn select_screen_share_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.selected_device_id = Some(device_id);
            cx.notify();
        }
    }

    /// Footer `Stream` on the Devices tab: publishes the selected camera / capture device through
    /// the camera path (`SetCamera`) instead of a screen capture.
    pub(crate) fn start_camera_from_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::ScreenSharePicker(modal) = &self.overlay else { return };
        if modal.tab != ui::screen_share_modal::ScreenShareTab::Devices {
            return;
        }
        let Some(device_id) = modal.selected_device_id.clone() else { return };
        if !self.voice.camera_devices.iter().any(|d| d.id == device_id) {
            return;
        }
        let mut opts = self.camera_options_from_prefs();
        opts.device_id = Some(device_id);
        match self.backend.start_camera(opts) {
            Ok(()) => {
                self.error = None;
                self.voice_stage_open = true;
                self.close_overlay(window, cx);
            }
            Err(err) => self.error = Some(l10n::tr(err).into()),
        }
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }

    pub(crate) fn select_screen_share_source(
        &mut self,
        source_id: u64,
        source_kind: String,
        cx: &mut Context<Self>,
    ) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.selected_source_id = Some(source_id);
            modal.selected_source_kind = source_kind;
            cx.notify();
        }
    }

    /// A source card was clicked: select it and start sharing with the current settings.
    pub(crate) fn start_screen_share_from_picker(
        &mut self,
        source_id: u64,
        source_kind: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_screen_share_source(source_id, source_kind, cx);
        self.confirm_screen_share_picker(window, cx);
    }

    pub(crate) fn toggle_screen_share_picker_menu(&mut self, cx: &mut Context<Self>) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.menu = if modal.menu.is_some() {
                None
            } else {
                Some(ui::screen_share_modal::ShareMenu::Settings)
            };
            cx.notify();
        }
    }

    pub(crate) fn set_screen_share_picker_menu(
        &mut self,
        menu: Option<ui::screen_share_modal::ShareMenu>,
        cx: &mut Context<Self>,
    ) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.menu = menu;
            cx.notify();
        }
    }

    pub(crate) fn set_screen_share_picker_mode(
        &mut self,
        mode: ui::screen_share_modal::StreamMode,
        cx: &mut Context<Self>,
    ) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.mode = mode;
            modal.apply_mode_preset();
            modal.menu = Some(ui::screen_share_modal::ShareMenu::Settings);
            let (resolution, fps) = (modal.resolution.clone(), modal.fps);
            self.prefs.set_streaming_mode(mode.pref_key());
            if mode == ui::screen_share_modal::StreamMode::Custom {
                self.prefs.set_video_resolution(&resolution);
                self.prefs.set_video_fps(u8::try_from(fps).unwrap_or(30));
            }
            cx.notify();
        }
    }

    pub(crate) fn set_screen_share_picker_resolution(
        &mut self,
        resolution: String,
        cx: &mut Context<Self>,
    ) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.resolution = resolution;
            modal.mode = ui::screen_share_modal::StreamMode::Custom;
            self.prefs.set_video_resolution(&modal.resolution);
            cx.notify();
        }
    }

    pub(crate) fn set_screen_share_picker_fps(&mut self, fps: u32, cx: &mut Context<Self>) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.fps = fps;
            modal.mode = ui::screen_share_modal::StreamMode::Custom;
            self.prefs.set_video_fps(u8::try_from(fps).unwrap_or(30));
            cx.notify();
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn set_screen_share_picker_codec(&mut self, codec: String, cx: &mut Context<Self>) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.codec = codec;
            cx.notify();
        }
    }

    pub(crate) fn set_screen_share_picker_audio(
        &mut self,
        include_audio: bool,
        cx: &mut Context<Self>,
    ) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.include_audio = include_audio;
            match modal.tab {
                ui::screen_share_modal::ScreenShareTab::Applications => self.prefs.data.share_app_audio = include_audio,
                ui::screen_share_modal::ScreenShareTab::Screens => self.prefs.data.share_desktop_audio = include_audio,
                ui::screen_share_modal::ScreenShareTab::Devices => self.prefs.data.share_device_audio = include_audio,
            }
            self.prefs.persist();
            cx.notify();
        }
    }

    /// `Hide preview thumbnail` checkbox: `hidden` is the new state of that checkbox.
    pub(crate) fn set_screen_share_picker_preview(&mut self, hidden: bool, cx: &mut Context<Self>) {
        if let Overlay::ScreenSharePicker(modal) = &mut self.overlay {
            modal.include_preview = !hidden;
            cx.notify();
        }
    }

    pub(crate) fn confirm_screen_share_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = (match &self.overlay {
            Overlay::ScreenSharePicker(m) => Some(m.clone()),
            _ => None,
        }) else {
            return;
        };
        let tab_sources = ui::screen_share_modal::sources_for_tab(&self.voice.screen_sources, modal.tab);
        let mut modal = modal;
        match ui::screen_share_modal::resolve_selection(&tab_sources, modal.selected_source_id) {
            ui::screen_share_modal::Selection::Ok(id) => modal.selected_source_id = Some(id),
            ui::screen_share_modal::Selection::Missing | ui::screen_share_modal::Selection::Empty => return,
        }
        let opts = modal.to_options(self.prefs.data.video_bitrate_kbps);
        // Official `resolveScreenShareContentHintForMode`: Gaming -> Motion, Screen share -> Text,
        // Custom -> Advanced content hint setting.
        let content_hint = match modal.mode {
            ui::screen_share_modal::StreamMode::Gaming => "Motion",
            ui::screen_share_modal::StreamMode::ScreenShare => "Text",
            ui::screen_share_modal::StreamMode::Custom => {
                self.prefs.advanced_choice("advanced-content-hint", "Text")
            }
        };
        // Advanced > Encoder path / SVC mode / Content hint apply to new shares.
        self.backend.set_screen_share_encoder(crate::backend::voice::ScreenShareEncoderPrefs::from_choices(
            self.prefs.advanced_choice("advanced-encoder-path", "Automatic"),
            self.prefs.advanced_choice("advanced-svc-mode", "Automatic"),
            content_hint,
        ));
        match self.backend.start_screen_share_with_options(opts) {
            Ok(()) => {
                self.error = None;
                self.voice_stage_open = true;
                self.close_overlay(window, cx);
            }
            Err(err) => {
                self.error = Some(l10n::tr(err).into());
            }
        }
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn toggle_screen_share(&mut self, include_audio: bool, cx: &mut Context<Self>) {
        if self.voice.self_stream {
            self.backend.stop_screen_share();
            self.error = None;
        } else {
            match self.backend.start_screen_share(include_audio) {
                Ok(()) => self.error = None,
                Err(err) => self.error = Some(l10n::tr(err).into()),
            }
        }
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }

    pub(crate) fn toggle_screen_share_audio(&mut self, cx: &mut Context<Self>) {
        if !self.voice.self_stream {
            return;
        }
        match self.backend.start_screen_share(!self.voice.screen_share_audio) {
            Ok(()) => self.error = None,
            Err(err) => self.error = Some(l10n::tr(err).into()),
        }
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }

    /// Plays a stream-watch chime unless self-deafened
    /// (`useStreamWatchState.ts`, `VoiceControlBar.tsx`, `Sound.ts` viewer sounds).
    fn play_watch_sound(&mut self, sound: crate::notify::Sound) {
        if self.voice.effective_deafened() {
            return;
        }
        self.notifier.play_voice(sound, std::time::Instant::now());
    }

    pub(crate) fn toggle_watch_video_track(
        &mut self,
        key: crate::backend::voice::TrackSubscriptionKey,
        cx: &mut Context<Self>,
    ) {
        if self.voice.watched_video_track.as_ref() == Some(&key) {
            self.backend.stop_watching_video();
            self.watched_video_track_sid = None;
            self.voice_watch_error = None;
            self.error = None;
            self.play_watch_sound(crate::notify::Sound::ViewerLeave);
        } else {
            self.voice_stream_grid = false;
            self.voice_focus_local_screen = false;
            let track_sid = key.track_sid.clone();
            match self.backend.watch_video_track(key) {
                Ok(_) => {
                    self.voice_watch_error = None;
                    self.error = None;
                    self.play_watch_sound(crate::notify::Sound::ViewerJoin);
                }
                Err(err) => {
                    let msg = l10n::tr(err);
                    self.voice_watch_error = Some((track_sid, msg.clone()));
                    self.error = Some(msg.into());
                }
            }
        }
        self.set_voice(self.backend.voice_snapshot());
        self.sync_watched_video_frame();
        cx.notify();
    }

    /// Sidebar LIVE row double-click or hover-card Watch (`useStreamWatchDoubleClick.ts`):
    /// closes popouts, navigates to the voice channel, joins if needed, watches and focuses the stream.
    pub(crate) fn watch_and_focus_member_stream(
        &mut self,
        channel_id: Snowflake,
        user_id: Snowflake,
        cx: &mut Context<Self>,
    ) {
        self.voice_context_menu = None;
        self.voice_popout = None;
        self.close_connection_bound_popouts(cx);
        self.close_stream_hover(cx);
        if self.selected_channel != Some(channel_id) {
            self.select_channel(channel_id, cx);
        }
        self.voice_stage_open = true;
        let in_channel = self.voice.channel_id == Some(channel_id)
            && matches!(
                self.voice.state,
                crate::backend::voice::VoiceConnectionState::Connected
                    | crate::backend::voice::VoiceConnectionState::Connecting
                    | crate::backend::voice::VoiceConnectionState::Reconnecting
            );
        if !in_channel {
            self.pending_watch_stream = Some((channel_id, user_id));
            self.join_voice_channel(channel_id, cx);
            return;
        }
        let track = self
            .voice
            .published_tracks
            .iter()
            .find(|t| {
                t.source == crate::backend::voice::VoiceTrackSource::ScreenShare
                    && crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id)
            })
            .or_else(|| {
                self.voice.published_tracks.iter().find(|t| {
                    t.source == crate::backend::voice::VoiceTrackSource::Camera
                        && crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id)
                })
            })
            .cloned();
        let Some(track) = track else {
            self.pending_watch_stream = Some((channel_id, user_id));
            cx.notify();
            return;
        };
        self.pending_watch_stream = None;
        self.voice_focus_local_screen = false;
        self.voice_stream_grid = false;
        if self.voice.watched_video_track.as_ref() != Some(&track) {
            self.toggle_watch_video_track(track, cx);
        } else {
            cx.notify();
        }
    }

    /// Copies stream stats JSON to clipboard (`VoiceParticipantStreamMenuBuilder.tsx` "Copy stats JSON").
    pub(crate) fn copy_stream_stats_json(&mut self, user_id: Snowflake, cx: &mut Context<Self>) {
        let track = self.voice.published_tracks.iter().find(|t| {
            matches!(
                t.source,
                crate::backend::voice::VoiceTrackSource::ScreenShare
                    | crate::backend::voice::VoiceTrackSource::Camera
            ) && crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id)
        });
        let (width, height) = self
            .watched_video_frame
            .as_ref()
            .filter(|_| self.watched_video_owner == Some(user_id))
            .map(|(w, h, _)| (*w, *h))
            .unwrap_or((0, 0));
        let fps = if self.watched_video_owner == Some(user_id) {
            self.watched_video_fps
        } else {
            0
        };
        let payload = serde_json::json!({
            "user_id": user_id.0.to_string(),
            "track_sid": track.map(|t| t.track_sid.as_str()).unwrap_or(""),
            "source": track.map(|t| format!("{:?}", t.source)).unwrap_or_else(|| "Local".to_owned()),
            "width": width,
            "height": height,
            "fps": fps,
            "volume": self.voice.user_volumes.get(&user_id).copied().unwrap_or(100),
            "muted": self.voice.playback_muted_users.contains(&user_id),
        });
        if let Ok(text) = serde_json::to_string_pretty(&payload) {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        }
    }

    /// Adds another stream to the watched set without stopping the current stream ("Keep watching & add").
    pub(crate) fn add_watch_video_track(
        &mut self,
        key: crate::backend::voice::TrackSubscriptionKey,
        cx: &mut Context<Self>,
    ) {
        if self.voice.watched_video_track.is_none() {
            self.toggle_watch_video_track(key, cx);
            return;
        }
        let was_watched = self
            .voice
            .watched_video_tracks
            .iter()
            .any(|t| t.track_sid == key.track_sid);
        match self.backend.add_watched_video_track(key) {
            Ok(()) => {
                self.error = None;
                // The backend treats an already-watched track as a no-op.
                if !was_watched {
                    self.play_watch_sound(crate::notify::Sound::ViewerJoin);
                }
            }
            Err(err) => self.error = Some(l10n::tr(err).into()),
        }
        self.set_voice(self.backend.voice_snapshot());
        self.sync_watched_video_frame();
        cx.notify();
    }

    /// Removes one additional watched stream from the set
    /// (`VoiceStreamWatchState.ts` `stopWatchingStreamKey`).
    pub(crate) fn remove_watched_video_track(
        &mut self,
        track: &crate::backend::voice::TrackSubscriptionKey,
        cx: &mut Context<Self>,
    ) {
        let was_watched = self
            .voice
            .watched_video_tracks
            .iter()
            .any(|t| t.track_sid == track.track_sid);
        self.backend.remove_watched_video_track(&track.track_sid);
        if let Some((_, _, old)) = self.extra_video_frames.remove(&track.track_sid) {
            self.pending_drop_video_images.push(old);
        }
        if was_watched {
            self.play_watch_sound(crate::notify::Sound::ViewerLeave);
        }
        self.set_voice(self.backend.voice_snapshot());
        self.sync_watched_video_frame();
        cx.notify();
    }

    /// Toggles local video disable for a remote participant ("Disable video locally").
    pub(crate) fn toggle_local_video_disable(&mut self, user_id: Snowflake, cx: &mut Context<Self>) {
        if !self.voice_locally_disabled_videos.remove(&user_id) {
            self.voice_locally_disabled_videos.insert(user_id);
            let matching_sids: Vec<String> = self
                .voice
                .watched_video_tracks
                .iter()
                .filter(|t| crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id))
                .map(|t| t.track_sid.clone())
                .collect();
            for sid in matching_sids {
                self.backend.remove_watched_video_track(&sid);
                if let Some((_, _, old)) = self.extra_video_frames.remove(&sid) {
                    self.pending_drop_video_images.push(old);
                }
            }
            if let Some(watched) = self.voice.watched_video_track.clone()
                && crate::backend::voice::parse_participant_user_id(&watched.participant_identity) == Some(user_id)
            {
                self.backend.stop_watching_video();
                self.watched_video_track_sid = None;
            }
            self.set_voice(self.backend.voice_snapshot());
            self.sync_watched_video_frame();
        } else {
            self.auto_watch_remote_cameras();
        }
        cx.notify();
    }

    /// Tile click / Enter / Space on a stream tile (`VoiceParticipantTile.tsx` `handleTileClick`):
    /// an unwatched stream starts watching and takes the focus, the focused stream returns to the
    /// grid and a second click focuses it again.
    pub(crate) fn focus_stream_tile(&mut self, track: crate::backend::voice::TrackSubscriptionKey, cx: &mut Context<Self>) {
        let watching = self.voice.watched_video_track.as_ref() == Some(&track);
        if watching && !self.voice_focus_local_screen {
            self.voice_stream_grid = !self.voice_stream_grid;
            cx.notify();
            return;
        }
        self.voice_focus_local_screen = false;
        self.voice_stream_grid = false;
        if watching {
            cx.notify();
        } else {
            self.toggle_watch_video_track(track, cx);
        }
    }

    /// Remembers the clicked tile and moves keyboard focus to the stage so Enter / Space activate it.
    pub(crate) fn focus_stage_tile(
        &mut self,
        target: crate::ui::voice_stage::StageTile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.voice_tile_target = Some(target);
        window.focus(&self.voice_tile_focus, cx);
    }

    /// Enter / Space on the focused stage tile (`VoiceParticipantTile.tsx` `handleTileKeyDown`).
    pub(crate) fn activate_stage_tile(&mut self, cx: &mut Context<Self>) {
        match self.voice_tile_target.clone() {
            Some(crate::ui::voice_stage::StageTile::Stream(track)) => self.focus_stream_tile(track, cx),
            Some(crate::ui::voice_stage::StageTile::Local) => self.toggle_local_screen_focus(cx),
            None => {}
        }
    }

    /// Click on the user's own screen-share tile: focus it (big preview) or return to the grid.
    pub(crate) fn toggle_local_screen_focus(&mut self, cx: &mut Context<Self>) {
        self.voice_focus_local_screen = !self.voice_focus_local_screen;
        cx.notify();
    }

    /// Clears the "Stream ended" notice a few seconds after the stream stopped.
    pub(crate) fn arm_stream_ended_timer(&mut self, cx: &mut Context<Self>) {
        const NOTICE: std::time::Duration = std::time::Duration::from_secs(8);
        if self._stream_ended_task.is_some() {
            return;
        }
        let Some((_, at)) = self.stream_ended else {
            return;
        };
        let left = NOTICE.saturating_sub(at.elapsed());
        self._stream_ended_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(left).await;
            let _ = this.update(cx, |view, cx| {
                view.stream_ended = None;
                view._stream_ended_task = None;
                cx.notify();
            });
        }));
    }

    /// Official `VOICE_HUD_IDLE_TIMEOUT_MS`.
    const VOICE_HUD_IDLE: std::time::Duration = std::time::Duration::from_millis(2500);

    /// Whether call chrome is pinned open by an active popout, context menu, or split resize.
    pub(crate) fn voice_hud_pinned(&self) -> bool {
        self.voice_popout.is_some()
            || self.voice_context_menu.is_some()
            || matches!(self.active_resize, Some(super::ActiveResize::VoiceCallHeight { .. }))
    }

    /// Whether the call HUD (header, controls, corner buttons, tile pills) is shown.
    pub(crate) fn voice_hud_visible(&self) -> bool {
        self.voice_hud_pinned()
            || self.voice_hud_active_at.is_some_and(|at| at.elapsed() < Self::VOICE_HUD_IDLE)
    }

    /// Official `--voice-hud-transition-duration`.
    const VOICE_HUD_FADE: std::time::Duration = std::time::Duration::from_millis(220);

    /// Opacity of the call HUD: eases between 0 and 1 over 220ms (`cubic-bezier(.2,0,0,1)`) whenever
    /// `voice_hud_visible` flips, and keeps the view repainting until the transition ends.
    pub(crate) fn voice_hud_opacity(&self, cx: &mut Context<Self>) -> f32 {
        let target = self.voice_hud_visible();
        if cx.reduce_motion() {
            self.voice_hud_fade.set((target, None, if target { 1.0 } else { 0.0 }));
            return if target { 1.0 } else { 0.0 };
        }
        let now = std::time::Instant::now();
        let progress = |since: Option<std::time::Instant>| {
            since.map_or(1.0, |t| (now.saturating_duration_since(t).as_secs_f32() / Self::VOICE_HUD_FADE.as_secs_f32()).clamp(0.0, 1.0))
        };
        let value = |shown: bool, since: Option<std::time::Instant>, from: f32| {
            let to = if shown { 1.0 } else { 0.0 };
            from + (to - from) * hud_ease(progress(since))
        };
        let (mut shown, mut since, mut from) = self.voice_hud_fade.get();
        if shown != target {
            from = value(shown, since, from);
            shown = target;
            since = Some(now);
            self.voice_hud_fade.set((shown, since, from));
        }
        let opacity = value(shown, since, from);
        if progress(since) < 1.0 && !self.voice_hud_fade_running.get() {
            self.voice_hud_fade_running.set(true);
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                    let Ok(done) = this.update(cx, |view, cx| {
                        cx.notify();
                        let (_, since, _) = view.voice_hud_fade.get();
                        let done = since.is_none_or(|t| t.elapsed() >= Self::VOICE_HUD_FADE);
                        if done {
                            view.voice_hud_fade_running.set(false);
                        }
                        done
                    }) else {
                        return;
                    };
                    if done {
                        return;
                    }
                }
            })
            .detach();
        }
        opacity
    }

    /// Pointer moved over the call stage: show the HUD and hide it again after the idle timeout.
    pub(crate) fn note_voice_pointer_activity(&mut self, cx: &mut Context<Self>) {
        let was_visible = self.voice_hud_visible();
        self.voice_hud_active_at = Some(std::time::Instant::now());
        if was_visible && self._voice_hud_task.is_some() {
            return;
        }
        self._voice_hud_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Self::VOICE_HUD_IDLE).await;
                let Ok(remaining) = this.update(cx, |view, cx| {
                    let left = view
                        .voice_hud_active_at
                        .map_or(std::time::Duration::ZERO, |at| Self::VOICE_HUD_IDLE.saturating_sub(at.elapsed()));
                    if left.is_zero() {
                        view._voice_hud_task = None;
                        cx.notify();
                    }
                    left
                }) else {
                    return;
                };
                if remaining.is_zero() {
                    return;
                }
            }
        }));
        if !was_visible {
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn pointer_left_voice_stage(&mut self, cx: &mut Context<Self>) {
        if self.voice_hud_pinned() {
            return;
        }
        if self.voice_hud_active_at.take().is_some() {
            self._voice_hud_task = None;
            cx.notify();
        }
    }

    /// Enters or leaves the full-window call view (`useVoiceCallAppFullscreen`): OS fullscreen
    /// plus the call stage filling the window.
    pub(crate) fn set_voice_call_fullscreen(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_call_fullscreen == on {
            return;
        }
        self.voice_call_fullscreen = on;
        if window.is_fullscreen() != on {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    pub(crate) fn toggle_voice_call_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_voice_call_fullscreen(!self.voice_call_fullscreen, window, cx);
    }

    /// Official fullscreen ends when the call view goes away; the stream focus ends with its target.
    pub(crate) fn sync_voice_focus_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stage_visible = self.voice_stage_open
            && self.voice.channel_id.is_some()
            && self.voice.state != crate::backend::voice::VoiceConnectionState::Disconnected;
        if self.voice_call_fullscreen && !stage_visible {
            self.voice_call_fullscreen = false;
            if window.is_fullscreen() {
                window.defer(cx, |window, _| window.toggle_fullscreen());
            }
        }
        if self.voice_focus_local_screen && !self.voice.self_stream {
            self.voice_focus_local_screen = false;
        }
        if self.voice_stream_grid && self.voice.watched_video_track.is_none() {
            self.voice_stream_grid = false;
        }
    }

    pub(crate) fn sync_local_screen_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = match self.backend.take_local_screen_preview() {
            Some((request, _))
                if !window.is_window_active()
                    && self
                        .local_screen_preview
                        .as_ref()
                        .is_some_and(|(id, _)| *id == request) =>
            {
                return;
            }
            Some((request, Some(frame))) => {
                ui::video_viewer::decoded_frame_to_render_image(&frame).map(|img| (request, img))
            }
            Some((request, None))
                if self
                    .local_screen_preview
                    .as_ref()
                    .is_some_and(|(id, _)| *id == request) =>
            {
                return;
            }
            _ => None,
        };
        if let Some((_, previous)) = std::mem::replace(&mut self.local_screen_preview, next) {
            cx.drop_image(previous, Some(window));
        }
    }

    pub(crate) fn camera_options_from_prefs(&self) -> crate::backend::voice::CameraOptions {
        let (width, height) = match self.prefs.data.camera_resolution.as_str() {
            "480p" => (Some(640), Some(480)),
            "1080p" => (Some(1920), Some(1080)),
            _ => (Some(1280), Some(720)),
        };
        crate::backend::voice::CameraOptions {
            device_id: self.prefs.data.camera_device.clone(),
            width,
            height,
            fps: Some(30),
            codec: Some(self.prefs.effective_screen_share_codec().to_owned()),
            max_bitrate: None,
        }
    }

    pub(crate) fn toggle_voice_camera(&mut self, cx: &mut Context<Self>) {
        let opts = self.camera_options_from_prefs();
        match self.backend.toggle_camera(opts) {
            Ok(_) => self.error = None,
            Err(err) => self.error = Some(l10n::tr(err).into()),
        }
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }

    pub(crate) fn restart_active_camera(&mut self, cx: &mut Context<Self>) {
        if self.voice.self_video {
            let opts = self.camera_options_from_prefs();
            match self.backend.start_camera(opts) {
                Ok(()) => self.error = None,
                Err(err) => self.error = Some(l10n::tr(err).into()),
            }
            self.set_voice(self.backend.voice_snapshot());
            cx.notify();
        }
    }

    pub(crate) fn select_camera_device(&mut self, device_id: Option<String>, cx: &mut Context<Self>) {
        self.prefs.set_camera_device(device_id.clone());
        if self.voice.self_video {
            self.restart_active_camera(cx);
        } else if self.backend.is_camera_preview_running() {
            let _ = self.backend.start_camera_preview(device_id);
        }
        cx.notify();
    }

    pub(crate) fn toggle_standalone_camera_preview(&mut self, cx: &mut Context<Self>) {
        if self.backend.is_camera_preview_running() {
            self.backend.stop_camera_preview();
            self.standalone_camera_preview = None;
        } else if let Err(err) = self.backend.start_camera_preview(self.prefs.data.camera_device.clone()) {
            self.error = Some(err.into());
        }
        cx.notify();
    }

    pub(crate) fn sync_local_camera_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mirror = self.prefs.data.mirror_camera;
        let to_image = |mut frame: fluxer_client_core::voice::DecodedVideoFrame| {
            if mirror && frame.width > 1 && frame.height > 0 {
                let w = frame.width as usize;
                let h = frame.height as usize;
                if frame.data.len() >= w * h * 4 {
                    for y in 0..h {
                        let row = &mut frame.data[y * w * 4..(y + 1) * w * 4];
                        for x in 0..(w / 2) {
                            let a = x * 4;
                            let b = (w - 1 - x) * 4;
                            for c in 0..4 {
                                row.swap(a + c, b + c);
                            }
                        }
                    }
                }
            }
            ui::video_viewer::decoded_frame_to_render_image(&frame)
        };

        let next = match self.backend.take_local_camera_preview() {
            Some((request, _))
                if !window.is_window_active()
                    && self
                        .local_camera_preview
                        .as_ref()
                        .is_some_and(|(id, _)| *id == request) =>
            {
                self.local_camera_preview.clone()
            }
            Some((request, Some(frame))) => to_image(frame).map(|img| (request, img)),
            Some((request, None))
                if self
                    .local_camera_preview
                    .as_ref()
                    .is_some_and(|(id, _)| *id == request) =>
            {
                self.local_camera_preview.clone()
            }
            _ => None,
        };
        if let Some((_, previous)) = std::mem::replace(&mut self.local_camera_preview, next) {
            let still_used = self
                .local_camera_preview
                .as_ref()
                .is_some_and(|(_, cur)| Arc::ptr_eq(&previous, cur));
            if !still_used {
                cx.drop_image(previous, Some(window));
            }
        }

        if !matches!(self.overlay, Overlay::Settings(_) | Overlay::CameraPreview(_))
            && self.backend.is_camera_preview_running()
        {
            self.backend.stop_camera_preview();
        }
        if let Some(frame) = self.backend.take_standalone_camera_preview() {
            let next_standalone = to_image(frame);
            if let Some(previous) =
                std::mem::replace(&mut self.standalone_camera_preview, next_standalone)
            {
                cx.drop_image(previous, Some(window));
            }
        } else if !self.backend.is_camera_preview_running()
            && let Some(previous) = self.standalone_camera_preview.take()
        {
            cx.drop_image(previous, Some(window));
        }
    }

    pub(crate) fn sync_watched_video_frame(&mut self) {
        // Sync additional watched tracks (multi-stream + auto-played remote cameras).
        let active_sids: std::collections::BTreeSet<&str> = self
            .voice
            .watched_video_tracks
            .iter()
            .map(|t| t.track_sid.as_str())
            .collect();
        let stale_sids: Vec<String> = self
            .extra_video_frames
            .keys()
            .filter(|sid| !active_sids.contains(sid.as_str()))
            .cloned()
            .collect();
        for sid in stale_sids {
            if let Some((_, _, old)) = self.extra_video_frames.remove(&sid) {
                self.pending_drop_video_images.push(old);
            }
        }
        for (sid, frame) in self.backend.take_extra_video_frames() {
            let (fw, fh) = (frame.width, frame.height);
            if active_sids.contains(sid.as_str())
                && let Some(img) = ui::video_viewer::decoded_frame_into_render_image(frame)
                && let Some((_, _, old)) = self.extra_video_frames.insert(sid, (fw, fh, img))
            {
                self.pending_drop_video_images.push(old);
            }
        }
        let Some(track) = self.voice.watched_video_track.as_ref() else {
            // The watch ended without the user stopping it while still in the call: the sender stopped.
            if self.watched_video_track_sid.is_some()
                && self.voice.channel_id.is_some()
                && self.voice.state == crate::backend::voice::VoiceConnectionState::Connected
                && let Some(owner) = self.watched_video_owner
            {
                self.stream_ended = Some((owner, std::time::Instant::now()));
            }
            self.watched_video_track_sid = None;
            self.watched_video_frame_seq = 0;
            if let Some((_, _, old)) = self.watched_video_frame.take() {
                self.pending_drop_video_images.push(old);
            }
            self.watched_video_frame_times.clear();
            self.watched_video_fps = 0;
            return;
        };
        if self.watched_video_track_sid.as_deref() != Some(track.track_sid.as_str()) {
            self.watched_video_track_sid = Some(track.track_sid.clone());
            self.watched_video_owner = crate::backend::voice::parse_participant_user_id(&track.participant_identity);
            self.stream_ended = None;
            self.watched_video_frame_seq = 0;
            if let Some((_, _, old)) = self.watched_video_frame.take() {
                self.pending_drop_video_images.push(old);
            }
            self.watched_video_frame_times.clear();
            self.watched_video_fps = 0;
        }
        if let Some((gen_id, frame)) = self.backend.latest_video_frame(self.watched_video_frame_seq) {
            self.watched_video_frame_seq = gen_id;
            let now = std::time::Instant::now();
            self.watched_video_frame_times.push_back(now);
            while let Some(&front) = self.watched_video_frame_times.front() {
                if now.duration_since(front) > std::time::Duration::from_secs(2) {
                    self.watched_video_frame_times.pop_front();
                } else {
                    break;
                }
            }
            if self.watched_video_frame_times.len() >= 2
                && let (Some(&first), Some(&last)) = (
                    self.watched_video_frame_times.front(),
                    self.watched_video_frame_times.back(),
                )
            {
                let secs = last.duration_since(first).as_secs_f64();
                if secs > 0.05 {
                    let fps = ((self.watched_video_frame_times.len() - 1) as f64 / secs).round();
                    self.watched_video_fps = (fps as u32).clamp(1, 120);
                }
            }
            let (fw, fh) = (frame.width, frame.height);
            let next = ui::video_viewer::decoded_frame_into_render_image(frame)
                .map(|img| (fw, fh, img));
            if let Some((_, _, old)) = std::mem::replace(&mut self.watched_video_frame, next) {
                self.pending_drop_video_images.push(old);
            }
        }
    }

    pub(crate) fn voice_channel_name(&self, channel_id: Snowflake) -> SharedString {
        let state = self.backend.state();
        state
            .channels
            .get(&channel_id)
            .and_then(|c| c.name.as_deref())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| channel_id.to_string())
            .into()
    }

    pub(crate) fn voice_guild_name(
        &self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
    ) -> Option<SharedString> {
        let state = self.backend.state();
        let resolved_gid = guild_id.or_else(|| state.channels.get(&channel_id).and_then(|c| c.guild_id))?;
        state
            .guilds
            .get(&resolved_gid)
            .map(|g| SharedString::from(g.name.clone()))
    }

    pub(crate) fn voice_member_name(&self, guild_id: Option<Snowflake>, user_id: Snowflake) -> SharedString {
        let state = self.backend.state();
        if let Some(gid) = guild_id
            && let Some(nick) = state
                .members
                .get(&gid)
                .and_then(|m| m.get(&user_id))
                .and_then(|m| m.nick.as_deref())
                .filter(|n| !n.is_empty())
        {
            return nick.to_owned().into();
        }
        if let Some(user) = state.users.get(&user_id) {
            return user.display_name().to_owned().into();
        }
        user_id.to_string().into()
    }

    pub(crate) fn voice_member_avatar_url(
        &self,
        guild_id: Option<Snowflake>,
        user_id: Snowflake,
    ) -> Option<SharedString> {
        let media = self.backend.media()?;
        let state = self.backend.state();
        let user = guild_id
            .and_then(|gid| state.members.get(&gid)?.get(&user_id).map(|m| &m.user))
            .or_else(|| state.users.get(&user_id))
            .or_else(|| state.current_user.as_ref().filter(|u| u.id == user_id))?;
        crate::view_model::member_avatar_url(media, &state, guild_id, user).map(Into::into)
    }
}

/// `useVoiceJoinEligibility`: with a user limit set, a channel already holding that many
/// other connections (the joiner's own excluded) cannot be joined.
pub(crate) fn voice_channel_full(
    user_limit: u32,
    members: &[crate::backend::voice::ChannelVoiceMember],
    me: Option<Snowflake>,
) -> bool {
    user_limit > 0 && members.iter().filter(|m| Some(m.user_id) != me).count() >= user_limit as usize
}

/// Prefer remote screen shares over cameras when the selected focus target is gone.
fn pick_default_voice_focus(
    published: &[crate::backend::voice::TrackSubscriptionKey],
    me: Option<Snowflake>,
    disabled: &std::collections::BTreeSet<Snowflake>,
    previous_sid: Option<&str>,
) -> Option<crate::backend::voice::TrackSubscriptionKey> {
    use crate::backend::voice::VoiceTrackSource;
    published
        .iter()
        .filter(|t| matches!(t.source, VoiceTrackSource::ScreenShare | VoiceTrackSource::Camera))
        .filter(|t| {
            let uid = crate::backend::voice::parse_participant_user_id(&t.participant_identity);
            previous_sid != Some(t.track_sid.as_str())
                && uid != me
                && uid.is_none_or(|u| !disabled.contains(&u))
        })
        .min_by_key(|t| t.source != VoiceTrackSource::ScreenShare)
        .cloned()
}

/// Pure AFK move decision (`VoiceAfkTracking.ts:10-32`): returns the guild's
/// AFK channel when connected to a different voice channel in that guild and
/// `inactive >= guild.afk_timeout` seconds.
pub(crate) fn afk_move_target(
    voice: &crate::backend::voice::VoiceSnapshot,
    state: &fluxer_client_core::state::ClientState,
    inactive: std::time::Duration,
) -> Option<Snowflake> {
    if voice.state != crate::backend::voice::VoiceConnectionState::Connected {
        return None;
    }
    let guild_id = voice.guild_id?;
    let channel_id = voice.channel_id?;
    let guild = state.guilds.get(&guild_id)?;
    let afk_channel_id = guild.afk_channel_id?;
    if afk_channel_id == channel_id || guild.afk_timeout == 0 {
        return None;
    }
    if inactive < std::time::Duration::from_secs(u64::from(guild.afk_timeout)) {
        return None;
    }
    Some(afk_channel_id)
}

#[cfg(test)]
mod default_focus_tests {
    use super::*;
    use crate::backend::voice::{TrackSubscriptionKey, VoiceConnectionState, VoiceSnapshot, VoiceTrackSource};

    #[test]
    fn afk_move_target_checks_connection_channel_and_timeout() {
        let mut state = fluxer_client_core::state::ClientState::new();
        let guild_id = Snowflake(10);
        let voice_ch = Snowflake(20);
        let afk_ch = Snowflake(30);
        state.guilds.insert(
            guild_id,
            fluxer_client_core::state::Guild {
                features: Vec::new(),
                id: guild_id,
                name: "Test".to_owned(),
                icon: None,
                owner_id: None,
                mfa_level: None,
                joined_at: None,
                member_count: None,
                visiting: false,
                roles: Default::default(),
                default_message_notifications: 0,
                verification_level: 0,
                explicit_content_filter: 0,
                large_feature: false,
                member_dms_disabled: false,
                invites_disabled: false,
                text_channel_flexible_names: false,
                hide_owner_crown: false,
                banner: None,
                splash: None,
                embed_splash: None,
                splash_card_alignment: 0,
                has_banner_feature: false,
                has_invite_splash_feature: false,
                detached_banner: false,
                clone_emoji_allowed: false,
                clone_sticker_allowed: false,
                unlimited_emoji: false,
                system_channel_id: None,
                system_channel_flags: 0,
                afk_channel_id: Some(afk_ch),
                afk_timeout: 60,
                max_voice_bitrate: fluxer_client_core::state::VOICE_BITRATE_MAX_STANDARD,
                message_history_cutoff: None,
            },
        );
        let mut voice = VoiceSnapshot::default();
        voice.state = VoiceConnectionState::Connected;
        voice.guild_id = Some(guild_id);
        voice.channel_id = Some(voice_ch);

        // Below timeout -> no move.
        assert_eq!(afk_move_target(&voice, &state, std::time::Duration::from_secs(59)), None);
        // At timeout -> move to AFK channel.
        assert_eq!(afk_move_target(&voice, &state, std::time::Duration::from_secs(60)), Some(afk_ch));
        // Already in AFK channel -> no move.
        voice.channel_id = Some(afk_ch);
        assert_eq!(afk_move_target(&voice, &state, std::time::Duration::from_secs(120)), None);
        // Disconnected -> no move.
        voice.channel_id = Some(voice_ch);
        voice.state = VoiceConnectionState::Disconnected;
        assert_eq!(afk_move_target(&voice, &state, std::time::Duration::from_secs(120)), None);
    }

    fn key(user: u64, sid: &str, source: VoiceTrackSource) -> TrackSubscriptionKey {
        TrackSubscriptionKey {
            participant_identity: format!("user_{user}_conn"),
            participant_sid: format!("PA_{user}"),
            track_sid: sid.to_string(),
            source,
        }
    }

    #[test]
    fn screen_share_beats_camera_and_skips_own_and_disabled() {
        let published = vec![
            key(2, "cam", VoiceTrackSource::Camera),
            key(1, "mine", VoiceTrackSource::ScreenShare),
            key(3, "a", VoiceTrackSource::ScreenShare),
            key(4, "b", VoiceTrackSource::ScreenShare),
        ];
        let none = std::collections::BTreeSet::<Snowflake>::new();
        let me = Some(Snowflake(1));
        assert_eq!(pick_default_voice_focus(&published, me, &none, None).map(|t| t.track_sid), Some("a".into()));
        assert_eq!(pick_default_voice_focus(&published, me, &none, Some("a")).map(|t| t.track_sid), Some("b".into()));
        let disabled: std::collections::BTreeSet<Snowflake> = [Snowflake(3)].into();
        assert_eq!(pick_default_voice_focus(&published, me, &disabled, None).map(|t| t.track_sid), Some("b".into()));
        let both: std::collections::BTreeSet<Snowflake> = [Snowflake(3), Snowflake(4)].into();
        assert_eq!(pick_default_voice_focus(&published, me, &both, None).map(|t| t.track_sid), Some("cam".into()));
        assert_eq!(pick_default_voice_focus(&published[..2], me, &none, Some("cam")), None);
    }
}

/// `cubic-bezier(.2, 0, 0, 1)` (official `--voice-hud-transition-easing`) solved for `t` in `0..=1`.
fn hud_ease(t: f32) -> f32 {
    const P1X: f32 = 0.2;
    const P1Y: f32 = 0.0;
    const P2X: f32 = 0.0;
    const P2Y: f32 = 1.0;
    let bezier = |u: f32, a: f32, b: f32| 3.0 * (1.0 - u).powi(2) * u * a + 3.0 * (1.0 - u) * u * u * b + u.powi(3);
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..16 {
        let mid = (lo + hi) * 0.5;
        if bezier(mid, P1X, P2X) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bezier((lo + hi) * 0.5, P1Y, P2Y)
}

#[cfg(test)]
mod hud_ease_tests {
    use super::hud_ease;

    #[test]
    fn hud_ease_is_monotonic_and_front_loaded() {
        assert!(hud_ease(0.0).abs() < 1e-3);
        assert!((hud_ease(1.0) - 1.0).abs() < 1e-3);
        let mut prev = 0.0;
        for i in 1..=20 {
            let v = hud_ease(i as f32 / 20.0);
            assert!(v >= prev - 1e-4, "not monotonic at {i}");
            prev = v;
        }
        // cubic-bezier(.2, 0, 0, 1) is an ease-out: well past half way at 30% of the duration.
        assert!(hud_ease(0.3) > 0.6);
    }
}
