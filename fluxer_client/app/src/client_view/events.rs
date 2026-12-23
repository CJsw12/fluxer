//! Gateway event batches and the main `refresh` state rebuild.

use super::*;

/// A viewport whose top item is within this many items of the list end counts as at the newest messages.
const NEAR_END_ITEMS: usize = 8;

fn guild_scopes_valid(
    state: &fluxer_client_core::state::ClientState,
    guild_scopes: &[(Snowflake, u64)],
) -> bool {
    guild_scopes.is_empty()
        || guild_scopes.iter().any(|&(guild_id, expected_guild_gen)| {
            (state.guilds.get(&guild_id).is_some_and(|g| !g.visiting)
                || state.unavailable_guilds.contains(&guild_id))
                && state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_guild_gen
        })
}

fn guild_left_is_current(
    state: &fluxer_client_core::state::ClientState,
    guild_id: Snowflake,
    user_id: Option<Snowflake>,
    ready_gen: u64,
    membership_gen: u64,
    left: bool,
) -> bool {
    if user_id.is_none() || state.current_user_id() != user_id || state.ready_generation() != ready_gen {
        return false;
    }
    let current_gen = state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0);
    if current_gen == membership_gen {
        return true;
    }
    // A gateway GUILD_DELETE echo for this same leave can bump the generation again
    // after the local delete (or cleanup-failure error) while the guild stays gone;
    // keep the leave result instead of dropping it as stale.
    left
        && current_gen == membership_gen.wrapping_add(1)
        && !state.guilds.contains_key(&guild_id)
        && !state.unavailable_guilds.contains(&guild_id)
}

impl ClientView {
    fn handle_action_failed(&mut self, error: String, always_toast: bool, cx: &mut Context<Self>) -> SharedString {
        self.session_error_scope = None;
        let lower = error.to_lowercase();
        if lower.contains("429") || lower.contains("too quickly") || lower.contains("rate limit") {
            let msg: SharedString =
                l10n::tr("You're doing that too quickly. Please wait a moment and try again.").into();
            self.error = Some(msg.clone());
            self.show_error_toast(msg.clone(), cx);
            msg
        } else {
            let msg: SharedString = error.into();
            self.error = Some(msg.clone());
            if always_toast || self.overlay.is_open() {
                self.show_error_toast(msg.clone(), cx);
            }
            msg
        }
    }

    pub(crate) fn clear_stale_session_error(&mut self) {
        if self.session_error_scope.is_none() && self.session_toast_scope.is_none() {
            return;
        }
        let closed = self.backend.is_closed();
        let st = (!closed).then(|| self.backend.state());
        if let Some((user_id, ready_gen, ref guild_scopes, ref text)) = self.session_error_scope
            && st.as_ref().is_none_or(|s| {
                s.current_user_id() != user_id
                    || s.ready_generation() != ready_gen
                    || !guild_scopes_valid(s, guild_scopes)
            })
        {
            let text = text.clone();
            self.session_error_scope = None;
            if self.error.as_ref() == Some(&text) {
                self.error = None;
            }
        }
        if let Some((user_id, ready_gen, ref guild_scopes, toast_epoch)) = self.session_toast_scope
            && st.as_ref().is_none_or(|s| {
                s.current_user_id() != user_id
                    || s.ready_generation() != ready_gen
                    || !guild_scopes_valid(s, guild_scopes)
            })
        {
            self.session_toast_scope = None;
            if self.toast_epoch == toast_epoch {
                self.toast = None;
                self.toast_error = false;
                self._toast_timer = None;
            }
        }
    }

    pub(crate) fn handle_events(&mut self, batch: Vec<UiEvent>, cx: &mut Context<Self>) {
        let mut connected = false;
        let mut guild_available = false;
        for event in batch {
            match event {
                UiEvent::StateChanged => {
                    if matches!(self.overlay, Overlay::EmojiPicker(_)) {
                        self.refresh_picker_memes(cx);
                    }
                    if let Overlay::ReactionsModal(modal) = &self.overlay {
                        let (channel_id, message_id) = (modal.channel_id, modal.message_id);
                        let gone_or_empty = self
                            .backend
                            .state()
                            .messages
                            .message(channel_id, message_id)
                            .is_none_or(|m| m.reactions.is_empty());
                        if gone_or_empty {
                            self.overlay = Overlay::None;
                        }
                    }
                }
                UiEvent::VoiceChanged => {
                    let next = self.backend.voice_snapshot();
                    for (key, image) in &self.voice.screen_source_thumbnails {
                        if next.screen_source_thumbnails.get(key) != Some(image) {
                            cx.drop_image(image.clone(), None);
                        }
                    }
                    self.set_voice(next);
                    self.sync_entrance_tick(cx);
                    self.sync_voice_afk_timer(cx);
                    self.sync_call_popout(cx);
                    self.flush_dm_video_notice(cx);
                    self.sync_watched_video_frame();
                    self.sync_incoming_call();
                }
                UiEvent::EntranceSoundPlay { user_id, channel_id, hash, url, duration_ms } => {
                    self.on_entrance_sound_play(user_id, channel_id, &hash, &url, duration_ms);
                    self.sync_entrance_tick(cx);
                    cx.notify();
                }
                UiEvent::GuildAvailable { guild_id } => {
                    guild_available |= self.place == Place::Guild(guild_id);
                }
                UiEvent::Gateway(status) => {
                    self.probe.record_gateway(&status);
                    // READY/RESUMED: subscriptions are sent again (with
                    // `sync`) by the refresh below.
                    if status == GatewayStatus::Ready {
                        self.clear_stale_session_error();
                        let ready_gen = self.backend.state().ready_generation();
                        if ready_gen != self.last_ready_generation {
                            self.gif_favorite_pending.clear();
                            self.last_ready_generation = ready_gen;
                        }
                        self.gateway_ever_ready = true;
                        self.member_subscriptions.reset_session();
                        connected = true;
                        if !self.backend.state().saved_messages_loaded {
                            self.backend.load_saved_messages();
                        }
                        // The own entrance sound is requested on every voice join, so the library
                        // must be loaded without opening Settings first.
                        self.refresh_entrance_sounds(cx);
                    }
                    self.connection = match status {
                        GatewayStatus::Ready => Connection::Online,
                        GatewayStatus::Connecting | GatewayStatus::Reconnecting { .. } => Connection::Connecting,
                        GatewayStatus::Closed { .. } => Connection::Offline,
                    };
                    self.gateway_status = status;
                    self.refresh_status_text();
                }
                UiEvent::HistoryLoaded { channel_id, stamp, error } => {
                    // A page of a channel left meanwhile neither ends this
                    // channel's load nor shows its error here.
                    if Some(channel_id) == self.selected_channel && self.backend.history_stamp(channel_id) == stamp {
                        self.loading_history = false;
                        if let Some(error) = error {
                            if self.pending_jump.is_some_and(|(ch, _)| ch == channel_id) {
                                self.pending_jump = None;
                            }
                            let msg: SharedString =
                                format!("{}: {error}", l10n::tr("Messages failed to load")).into();
                            self.history_load_error = Some(msg.clone());
                            self.error = Some(msg);
                        } else {
                            self.history_load_error = None;
                        }
                    }
                }
                UiEvent::SendFailed { error } => {
                    if self.overlay.is_open() {
                        self.error = Some(format!("{}: {error}", l10n::tr("Failed to send message.")).into());
                    } else {
                        self.open_error_modal(ErrorModalKind::SendFailed { attachments: false }, cx);
                    }
                }
                UiEvent::ErrorModal(kind) => self.open_error_modal(kind, cx),
                UiEvent::GifsLoaded { seq, result } => self.gifs_loaded(seq, result, cx),
                UiEvent::ActionFailed { error } => {
                    let _ = self.handle_action_failed(error, false, cx);
                }
                UiEvent::SessionActionFailed { user_id, ready_gen, guild_scopes, error } => {
                    if !self.backend.is_closed() {
                        let backend = self.backend.clone();
                        let st = backend.state();
                        if st.current_user_id() == user_id
                            && st.ready_generation() == ready_gen
                            && guild_scopes_valid(&st, &guild_scopes)
                        {
                            let msg = self.handle_action_failed(error, true, cx);
                            self.session_error_scope = Some((user_id, ready_gen, guild_scopes.clone(), msg));
                            self.session_toast_scope = Some((user_id, ready_gen, guild_scopes, self.toast_epoch));
                        }
                        drop(st);
                    }
                }
                UiEvent::DmOpened { channel_id } => self.open_channel(None, channel_id, cx),
                UiEvent::Notify(notification) => self.notify(&notification, cx),
                UiEvent::NotifyRelationship(rel) => self.notify_relationship(&rel, cx),
                UiEvent::Narrate(speech) => {
                    if !self.voice.effective_deafened() && speech.should_play(self.prefs.data.tts_notification_mode) {
                        let rate = fluxer_client_core::rest::UserSettingsPatch::tts_rate(
                            &self.backend.state().user_settings.raw,
                        );
                        match self.tts.narrate(
                            speech.message_id,
                            speech.text,
                            self.prefs.data.notification_volume,
                            rate,
                        ) {
                            Ok(true) => self.probe.record_narration(speech.message_id),
                            Ok(false) => {}
                            Err(err) => tracing::warn!(%err, "text-to-speech notification failed"),
                        }
                    }
                }
                UiEvent::NotificationClicked { guild_id, channel_id, message_id } => {
                    self.notification_clicked(guild_id, channel_id, message_id, cx);
                }
                UiEvent::RelationshipNotificationClicked { open_pending } => {
                    self.relationship_notification_clicked(open_pending, cx);
                }
                UiEvent::UploadProgress { nonce, percent } => {
                    self.uploads.insert(nonce, percent);
                }
                UiEvent::UploadEnded { nonce, error } => self.upload_ended(nonce, error, cx),
                UiEvent::ProfileLoaded { user_id, guild_id, result } => {
                    self.profile_loaded(user_id, guild_id, result, cx);
                }
                UiEvent::NoteSaved { user_id, error } => {
                    if let Some(error) = error {
                        self.error = Some(error.into());
                        self.sync_profile_note_from_state(user_id);
                    }
                }
                UiEvent::AvatarUpdated { error } => {
                    if error.is_none() {
                        self.profile_cache = Default::default();
                    }
                    if let Overlay::Settings(modal) = &mut self.overlay {
                        modal.avatar_saving = false;
                        modal.avatar_error = error.clone().map(SharedString::from);
                    }
                    if let Some(error) = error {
                        self.error = Some(error.into());
                    }
                }
                UiEvent::EmojiCloned { source, target, error } => match error {
                    None => self.show_toast(l10n::tr("Cloned :{sourceName}: to {targetName}")
                        .replace("{sourceName}", &source)
                        .replace("{targetName}", &target), cx),
                    Some(error) => self.show_error_toast(format!("{}: {error}", l10n::tr("Could not clone the emoji")), cx),
                },
                UiEvent::FriendRequestSent { input, error } => {
                    self.friends_status = Some(match error {
                        Some(err) => Err(err),
                        None => {
                            if self.add_friend_input.read(cx).value().trim() == input.trim() {
                                let (input_entity, handle) = (self.add_friend_input.clone(), self.window_handle);
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        input_entity.update(cx, |s, cx| s.set_value("", window, cx));
                                    });
                                });
                            }
                            Ok(l10n::tr("Friend request sent!"))
                        }
                    });
                }
                UiEvent::InvitePreviewLoaded { code, result } => {
                    if let Overlay::JoinGuild(modal) = &mut self.overlay {
                        let current = modal.input.read(cx).value().to_string();
                        if crate::backend::extract_invite_code(&current).as_deref() != Some(code.as_str()) {
                            continue;
                        }
                        modal.loading = false;
                        match result {
                            Ok(preview) => {
                                modal.preview = Some(preview);
                                modal.error = None;
                            }
                            Err(err) => {
                                modal.preview = None;
                                modal.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::InviteAccepted { code, result } => {
                    let is_current = self.pending_accept_code.as_deref() == Some(code.as_str())
                        && match &self.overlay {
                            Overlay::JoinGuild(modal) => {
                                crate::backend::extract_invite_code(&modal.input.read(cx).value()).as_deref()
                                    == Some(code.as_str())
                            }
                            _ => false,
                        };
                    if !is_current {
                        continue;
                    }
                    self.pending_accept_code = None;
                    match result {
                        Ok(accepted) => {
                            if matches!(self.overlay, Overlay::JoinGuild(_)) {
                                self.overlay = Overlay::None;
                                let composer = self.composer.clone();
                                let handle = self.window_handle;
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        let focus = composer.read(cx).focus_handle(cx);
                                        window.focus(&focus, cx);
                                    });
                                });
                            }
                            if let Some(id) = accepted.guild_id {
                                self.pending_joined_channel = None;
                                if self.backend.state().guilds.contains_key(&id) {
                                    self.pending_joined_guild = None;
                                    self.select_place(Place::Guild(id), cx);
                                } else {
                                    self.pending_joined_guild = Some(id);
                                }
                            } else if let Some(ch) = accepted.channel_id {
                                self.pending_joined_guild = None;
                                if self.backend.state().channels.contains_key(&ch) {
                                    self.pending_joined_channel = None;
                                    self.open_channel(None, ch, cx);
                                } else {
                                    self.pending_joined_channel = Some(ch);
                                }
                            }
                        }
                        Err(err) => {
                            let formatted = ui::guild_modal::format_invite_accept_error(&err);
                            if let Overlay::JoinGuild(modal) = &mut self.overlay {
                                modal.loading = false;
                                modal.error = Some(formatted);
                            } else {
                                self.error = Some(formatted.into());
                            }
                        }
                    }
                }
                UiEvent::GuildCreated { seq, result } => {
                    let is_current = matches!(
                        &self.overlay,
                        Overlay::CreateGuild(modal) if modal.submitting_seq == Some(seq)
                    );
                    if !is_current {
                        continue;
                    }
                    match result {
                        Ok(created) => {
                            self.overlay = Overlay::None;
                            let composer = self.composer.clone();
                            let handle = self.window_handle;
                            cx.defer(move |cx| {
                                let _ = handle.update(cx, |_, window, cx| {
                                    let focus = composer.read(cx).focus_handle(cx);
                                    window.focus(&focus, cx);
                                });
                            });
                            self.pending_joined_channel = None;
                            let (has_guild, has_sys_ch) = {
                                let state = self.backend.state();
                                (
                                    state.guilds.contains_key(&created.guild_id),
                                    created.system_channel_id.is_some_and(|ch| state.channels.contains_key(&ch)),
                                )
                            };
                            if has_guild {
                                self.pending_joined_guild = None;
                                if let Some(ch) = created.system_channel_id.filter(|_| has_sys_ch) {
                                    self.open_channel(Some(created.guild_id), ch, cx);
                                } else {
                                    self.select_place(Place::Guild(created.guild_id), cx);
                                }
                            } else {
                                self.pending_joined_guild = Some(created.guild_id);
                            }
                        }
                        Err(err) => {
                            if let Overlay::CreateGuild(modal) = &mut self.overlay {
                                modal.submitting_seq = None;
                                modal.error = Some(err);
                            } else {
                                self.error = Some(err.into());
                            }
                        }
                    }
                }
                UiEvent::GuildLeft { guild_id, user_id, ready_gen, membership_gen, left, error } => {
                    let current = if self.backend.is_closed() {
                        false
                    } else {
                        let state = self.backend.state();
                        guild_left_is_current(
                            &state,
                            guild_id,
                            user_id,
                            ready_gen,
                            membership_gen,
                            left,
                        )
                    };
                    if !current {
                        continue;
                    }
                    if let Some(err) = error {
                        self.error = Some(err.into());
                        let guild_gone = !self.backend.is_closed()
                            && !self.backend.state().guilds.contains_key(&guild_id);
                        if guild_gone {
                            self.last_channel.remove(&Some(guild_id));
                            if self.last_guild == Some(guild_id) {
                                self.last_guild = None;
                            }
                            if self.place == Place::Guild(guild_id) {
                                self.place = Place::Home;
                                self.selected_channel = None;
                            }
                        }
                    } else {
                        self.last_channel.remove(&Some(guild_id));
                        if self.last_guild == Some(guild_id) {
                            self.last_guild = None;
                        }
                        if self.place == Place::Guild(guild_id) {
                            self.place = Place::Home;
                            self.selected_channel = None;
                        }
                        self.show_toast(l10n::tr("Left community"), cx);
                    }
                }
                UiEvent::SearchLoaded { seq, result } => {
                    self.search_loaded(seq, result, cx);
                }
                UiEvent::GroupDmCreated { seq, result } => {
                    self.group_dm_created(seq, result, cx);
                }
                UiEvent::GroupDmLeft { channel_id, error } => {
                    if let Some(err) = error {
                        self.error = Some(err.into());
                    } else {
                        if self.last_channel.get(&None).copied() == Some(channel_id) {
                            self.last_channel.remove(&None);
                        }
                        if self.selected_channel == Some(channel_id) {
                            self.clear_selection(cx);
                        }
                    }
                }
                UiEvent::ChannelCreated { seq, guild_id, result } => {
                    if !matches!(&self.overlay, Overlay::CreateChannel(m) if m.seq == seq) {
                        continue;
                    }
                    match result {
                        Ok(channel_id) => {
                            self.overlay = Overlay::None;
                            self.focus_composer_later(cx);
                            if self.place == Place::Guild(guild_id) {
                                let opens = self
                                    .backend
                                    .state()
                                    .channels
                                    .get(&channel_id)
                                    .is_some_and(|c| opens_message_pane(c.kind));
                                if opens {
                                    self.select_channel(channel_id, cx);
                                }
                            }
                        }
                        Err(err) => {
                            if let Overlay::CreateChannel(modal) = &mut self.overlay {
                                modal.submitting = false;
                                modal.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::RtcRegionsLoaded { channel_id, regions } => self.finish_rtc_regions(channel_id, regions, cx),
                UiEvent::ChannelUpdated { seq, error, .. } => {
                    if !matches!(&self.overlay, Overlay::EditChannel(m) if m.seq == seq) {
                        if self.channel_mgmt_seq == seq && let Some(error) = error {
                            self.error = Some(error.into());
                        }
                        continue;
                    }
                    match error {
                        None => {
                            self.overlay = Overlay::None;
                            self.focus_composer_later(cx);
                        }
                        Some(err) => {
                            if let Overlay::EditChannel(modal) = &mut self.overlay {
                                modal.submitting = false;
                                modal.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::AccessChanged { seq, error } => self.finish_access_change(seq, error, cx),
                UiEvent::FavoriteMemesLoaded { seq, result } => {
                    self.favorite_memes_loaded(seq, result, cx);
                }
                UiEvent::FavoriteMemeSaved { meme_id, attachment_id, url, error } => {
                    self.gif_favorite_pending.remove(&url);
                    self.finish_favorite_meme_saved(meme_id, attachment_id, url, error, cx);
                }
                UiEvent::FavoriteMemeDeleted { meme_id, error } => {
                    let completed: Vec<String> = self
                        .gif_favorite_pending
                        .iter()
                        .filter(|(_, pending_meme)| pending_meme.as_deref() == Some(meme_id.as_str()))
                        .map(|(url, _)| url.clone())
                        .collect();
                    for url in completed {
                        self.gif_favorite_pending.remove(&url);
                    }
                    self.finish_favorite_meme_deleted(meme_id, error, cx);
                }
                UiEvent::FavoriteGifsEdited { url, error } => {
                    if let Some(url) = url {
                        self.gif_favorite_pending.remove(&url);
                    }
                    if let Some(error) = error {
                        self.show_error_toast(error, cx);
                    }
                    cx.notify();
                }
                UiEvent::AttachmentDeleted { channel_id, message_id, attachment_id, error } => {
                    self.finish_attachment_deleted(channel_id, message_id, attachment_id, error, cx);
                }
                UiEvent::ChannelDeleted { seq, channel_id, error } => {
                    match error {
                        Some(err) => {
                            if let Overlay::EditChannel(modal) = &mut self.overlay {
                                if modal.seq != seq {
                                    continue;
                                }
                                modal.submitting = false;
                                modal.confirming_delete = false;
                                modal.error = Some(err);
                            } else {
                                self.error = Some(err.into());
                            }
                        }
                        None => {
                            self.drafts.remove(&channel_id);
                            self.forget_saved_draft(channel_id);
                            self.last_channel.retain(|_, v| *v != channel_id);
                            if matches!(&self.overlay, Overlay::EditChannel(m) if m.channel_id == channel_id) {
                                self.overlay = Overlay::None;
                                self.focus_composer_later(cx);
                            }
                            if self.selected_channel == Some(channel_id) {
                                let next = {
                                    let state = self.backend.state();
                                    channel_items_with_active(
                                        &state,
                                        self.place,
                                        self.backend.media(),
                                        self.selected_channel,
                                        self.voice.channel_id,
                                    )
                                    .into_iter()
                                    .find(|c| c.has_messages && c.id != channel_id)
                                    .map(|c| c.id)
                                };
                                match next {
                                    Some(id) => self.select_channel(id, cx),
                                    None => self.clear_selection(cx),
                                }
                            }
                        }
                    }
                }
                UiEvent::MemberModerated { seq, guild_id, user_id, error } => {
                    if matches!(&self.overlay, Overlay::MemberModeration(m) if m.seq == seq) {
                        match error {
                            None => {
                                if let Overlay::MemberModeration(modal) = &self.overlay
                                    && modal.kind == ui::moderation_modal::ModerationKind::RemoveTimeout
                                {
                                    let toast = l10n::tr_args(
                                        "Removed timeout from {targetUserTag}",
                                        &[("targetUserTag", modal.display_name.as_ref())],
                                    );
                                    self.show_toast(toast, cx);
                                }
                                self.profile_cache.remove(&(user_id, Some(guild_id)));
                                // Opened from the member menu over the Members modal: return to it.
                                match self.overlay_parent.take() {
                                    Some(parent) => {
                                        self.overlay = parent;
                                        // Refresh the member list: the target may be gone or renamed.
                                        self.run_member_search(cx);
                                    }
                                    None => {
                                        self.overlay = Overlay::None;
                                        self.focus_composer_later(cx);
                                    }
                                }
                            }
                            Some(err) => {
                                if let Overlay::MemberModeration(modal) = &mut self.overlay {
                                    modal.submitting = false;
                                    modal.error = Some(err);
                                }
                            }
                        }
                    } else if matches!(&self.overlay, Overlay::GuildProfile(m) if m.seq == seq) {
                        match error {
                            None => {
                                self.profile_cache.remove(&(user_id, Some(guild_id)));
                                self.overlay = Overlay::None;
                                self.focus_composer_later(cx);
                            }
                            Some(err) => {
                                if let Overlay::GuildProfile(modal) = &mut self.overlay {
                                    modal.submitting = false;
                                    modal.error = Some(err);
                                }
                            }
                        }
                    } else if seq == self.moderation_seq && matches!(self.overlay, Overlay::None) {
                        if let Some(err) = error {
                            self.error = Some(err.into());
                        } else {
                            self.profile_cache.remove(&(user_id, Some(guild_id)));
                        }
                    }
                }
                UiEvent::GuildMembersSearched { seq, guild_id, result } => {
                    if matches!(self.overlay, Overlay::Access(_)) {
                        self.finish_access_member_search(seq, guild_id, result, cx);
                    } else {
                        self.finish_member_search(seq, guild_id, result, cx);
                    }
                }
                UiEvent::GuildBansLoaded { seq, guild_id, result } => {
                    let Overlay::GuildBans(modal) = &mut self.overlay else {
                        continue;
                    };
                    if modal.seq != seq || modal.guild_id != guild_id {
                        continue;
                    }
                    modal.loading = false;
                    match result {
                        Ok(mut bans) => {
                            bans.retain(|b| !modal.recently_unbanned.get(&b.user.id).is_some_and(|&u_seq| u_seq > seq));
                            modal.recently_unbanned.retain(|_, &mut u_seq| u_seq > seq);
                            modal.bans = bans;
                            modal.error = None;
                        }
                        Err(err) => {
                            modal.error = Some(err);
                        }
                    }
                }
                UiEvent::MemberUnbanned { seq, guild_id, user_id, error } => {
                    let Overlay::GuildBans(modal) = &mut self.overlay else {
                        continue;
                    };
                    if modal.guild_id != guild_id || modal.unban_seqs.remove(&user_id) != Some(seq) {
                        continue;
                    }
                    modal.unbanning.remove(&user_id);
                    match error {
                        None => {
                            modal.bans.retain(|b| b.user.id != user_id);
                            modal.recently_unbanned.insert(user_id, seq);
                            modal.error = None;
                        }
                        Some(err) => {
                            modal.error = Some(err);
                        }
                    }
                }
                UiEvent::TotpActionFinished { request, kind, result } => self.settings_totp_finished(request, kind, result, cx),
                UiEvent::AuthSessionsLoaded { request, result } => self.settings_devices_loaded(request, result),
                UiEvent::OtherDevicesLoggedOut { request, result } => self.settings_devices_logout_finished(request, result),
                UiEvent::WebAuthnCredentialsLoaded { result } => {
                    if let Overlay::Settings(modal) = &mut self.overlay {
                        modal.passkey_loading = false;
                        match result {
                            Ok(creds) => {
                                modal.passkeys = creds;
                                modal.passkey_error = None;
                            }
                            Err(err) => {
                                modal.passkey_error = Some(err.into());
                            }
                        }
                    }
                }
                UiEvent::WebAuthnMutationFinished { status, error } => {
                    if let Overlay::Settings(modal) = &mut self.overlay {
                        modal.passkey_busy = false;
                        modal.passkey_status = status.map(Into::into);
                        modal.passkey_error = error.clone().map(Into::into);
                        if error.is_none() {
                            modal.passkey_loading = true;
                            self.backend.load_webauthn_credentials();
                        }
                    }
                }
                UiEvent::ConnectionsLoaded { result } => {
                    if let Overlay::Settings(modal) = &mut self.overlay {
                        modal.connections_loading = false;
                        modal.connections_loaded = true;
                        match result {
                            Ok(mut items) => {
                                items.sort_by_key(|c| c.sort_order);
                                modal.connections = items;
                                modal.connections_error = None;
                            }
                            Err(err) => {
                                modal.connections_error = Some(err.into());
                            }
                        }
                    }
                }
                UiEvent::ConnectionUpdated { result } => {
                    if let Overlay::Settings(modal) = &mut self.overlay {
                        match result {
                            Ok(updated) => {
                                if let Some(slot) = modal.connections.iter_mut().find(|c| c.id == updated.id) {
                                    *slot = updated;
                                } else {
                                    modal.connections.push(updated);
                                }
                                modal.connections.sort_by_key(|c| c.sort_order);
                                modal.connections_error = None;
                            }
                            Err(err) => {
                                modal.connections_error = Some(err.into());
                            }
                        }
                    }
                }
                UiEvent::ApplicationsLoaded { result } => {
                    if let Overlay::Settings(modal) = &mut self.overlay {
                        modal.applications_loading = false;
                        modal.applications_loaded = true;
                        match result {
                            Ok(items) => {
                                modal.applications = items;
                                modal.applications_error = None;
                            }
                            Err(err) => {
                                modal.applications_error = Some(err.into());
                            }
                        }
                    }
                }
                UiEvent::ApplicationLoaded { app_id, result } => {
                    if let Overlay::Settings(modal) = &mut self.overlay
                        && modal.selected_application_id.as_deref() == Some(app_id.as_str())
                    {
                        modal.selected_application_loading = false;
                        match result {
                            Ok(app) => {
                                if let Some(slot) = modal.applications.iter_mut().find(|a| a.id == app.id) {
                                    *slot = app;
                                } else {
                                    modal.applications.push(app);
                                }
                                modal.applications_error = None;
                            }
                            Err(err) => {
                                modal.applications_error = Some(err.into());
                            }
                        }
                    }
                }
                UiEvent::PinsLoaded { seq, channel_id, result } => {
                    if let Overlay::ChannelPopout(pop) = &mut self.overlay
                        && let crate::ui::channel_popouts::ChannelPopoutKind::PinnedMessages {
                            channel_id: pop_ch,
                            seq: pop_seq,
                            loading,
                            items,
                            error: pop_err,
                        } = &mut pop.kind
                        && *pop_seq == seq
                        && *pop_ch == channel_id
                    {
                        *loading = false;
                        match result {
                            Ok(msgs) => {
                                *items = msgs;
                                *pop_err = None;
                            }
                            Err(err) => {
                                *pop_err = Some(err);
                            }
                        }
                    }
                }
                UiEvent::SavedMessagesLoaded { error } => {
                    if let Some(err) = error
                        && matches!(
                            &self.overlay,
                            Overlay::ChannelPopout(pop)
                                if matches!(pop.kind, crate::ui::channel_popouts::ChannelPopoutKind::Inbox { tab: crate::ui::channel_popouts::InboxTab::Bookmarks })
                        )
                    {
                        self.error = Some(err.into());
                    }
                }
                UiEvent::MessageForwarded { seq, target_channels: _, error } => {
                    if matches!(&self.overlay, Overlay::ForwardMessage(m) if m.seq == seq) {
                        match error {
                            None => {
                                self.overlay = Overlay::None;
                                self.focus_composer_later(cx);
                            }
                            Some(err) => {
                                if let Overlay::ForwardMessage(modal) = &mut self.overlay {
                                    modal.submitting = false;
                                    modal.error = Some(err);
                                }
                            }
                        }
                    }
                }
                UiEvent::ThreadCreated { seq, result } => {
                    if matches!(&self.overlay, Overlay::CreateThread(m) if m.seq == seq) {
                        match result {
                            Ok(thread_id) => {
                                self.overlay = Overlay::None;
                                let handle = self.window_handle;
                                let weak = cx.weak_entity();
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.open_thread_panel(thread_id, window, cx);
                                        });
                                    });
                                });
                            }
                            Err(err) => {
                                if let Overlay::CreateThread(modal) = &mut self.overlay {
                                    modal.submitting = false;
                                    modal.error = Some(err);
                                }
                            }
                        }
                    }
                }
                UiEvent::ThreadMembersLoaded { seq, thread_id, result } => {
                    self.apply_thread_members_loaded(seq, thread_id, result);
                }
                UiEvent::ThreadSettingsUpdated { thread_id: _, muted, error } => {
                    if let Some(err) = error {
                        self.show_error_toast(err, cx);
                    } else {
                        let msg = if muted {
                            crate::ui::l10n::tr("Thread muted")
                        } else {
                            crate::ui::l10n::tr("Thread unmuted")
                        };
                        self.show_toast(msg, cx);
                    }
                }
                UiEvent::MessagePublished { channel_id: _, message_id: _, error } => {
                    if let Some(err) = error {
                        self.show_error_toast(err, cx);
                    } else {
                        self.show_toast(crate::ui::l10n::tr("Message published"), cx);
                    }
                }
                UiEvent::ReportFlowLoaded { seq, result } => {
                    self.apply_report_flow_loaded(seq, result);
                }
                UiEvent::ReportSubmitted { seq, error } => {
                    self.apply_report_submitted(seq, error, cx);
                }
                UiEvent::InviteCreated { seq, channel_id, result } => {
                    if let Overlay::InviteMembers(modal) = &mut self.overlay
                        && modal.seq == seq
                        && modal.channel_id == Some(channel_id)
                    {
                        modal.loading = false;
                        match result {
                            Ok(inv) => {
                                modal.invite = Some(inv);
                                modal.error = None;
                            }
                            Err(err) => {
                                modal.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::GuildExpressionsLoaded { seq, guild_id, sticker, result } => {
                    self.guild_expressions_loaded(seq, guild_id, sticker, result, cx);
                }
                UiEvent::GuildExpressionChanged { seq, guild_id, sticker, error } => {
                    self.guild_expression_changed(seq, guild_id, sticker, error, cx);
                }
                UiEvent::GuildInvitesLoaded { seq, guild_id, result } => {
                    if let Overlay::GuildInvites(modal) = &mut self.overlay
                        && modal.seq == seq
                        && modal.guild_id == guild_id
                    {
                        modal.loading = false;
                        match result {
                            Ok(invites) => {
                                modal.invites = invites;
                                modal.error = None;
                            }
                            Err(err) => {
                                modal.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::GuildInviteDeleted { seq: _, guild_id, code, error } => {
                    if let Overlay::GuildInvites(modal) = &mut self.overlay
                        && modal.guild_id == guild_id
                    {
                        modal.revoking.remove(&code);
                        match error {
                            None => {
                                modal.invites.retain(|i| i.code != code);
                                modal.error = None;
                            }
                            Some(err) => {
                                modal.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::GuildInvitesPausedUpdated { seq, guild_id, disabled: _, error } => {
                    if let Overlay::GuildInvites(modal) = &mut self.overlay
                        && modal.guild_id == guild_id
                        && modal.pause_seq == Some(seq)
                    {
                        modal.pausing = false;
                        modal.pause_seq = None;
                        if let Some(err) = error {
                            modal.error = Some(err);
                        }
                    }
                }
                UiEvent::GuildCloneAllowedUpdated { seq, guild_id, sticker, allowed, error } => {
                    self.guild_clone_allowed_updated(seq, guild_id, sticker, allowed, error, cx);
                }
                UiEvent::GuildVanityUrlLoaded { seq, guild_id, result } => {
                    self.guild_vanity_url_loaded(seq, guild_id, result, cx);
                }
                UiEvent::GuildVanityUrlUpdated { seq, guild_id, result } => {
                    self.guild_vanity_url_updated(seq, guild_id, result, cx);
                }
                UiEvent::GuildAuditLogsLoaded { seq, guild_id, append, result } => {
                    self.guild_audit_logs_loaded(seq, guild_id, append, result, cx);
                }
                UiEvent::GuildWebhooksLoaded { seq, guild_id, result } => {
                    self.guild_webhooks_loaded(seq, guild_id, result, cx);
                }
                UiEvent::GuildWebhookSaved { seq, guild_id, result } => {
                    self.guild_webhook_saved(seq, guild_id, result, cx);
                }
                UiEvent::GuildUpdated { seq, guild_id, error } => {
                    if matches!(&self.overlay, Overlay::MessageHistory(m) if m.guild_id == guild_id) {
                        self.message_history_saved(seq, error, cx);
                    } else if let Overlay::GuildOverview(modal) = &mut self.overlay
                        && modal.guild_id == guild_id
                        && modal.saving_seq == Some(seq)
                    {
                        modal.saving_seq = None;
                        match error {
                            None => {
                                modal.pending_icon = None;
                                modal.icon_preview = None;
                                modal.clear_wide_asset_drafts();
                                modal.saved_notice = true;
                                modal.error = None;
                            }
                            Some(err) => {
                                modal.saved_notice = false;
                                modal.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::OwnerTransferCandidatesLoaded { seq, guild_id, result } => {
                    if let Overlay::GuildOverview(modal) = &mut self.overlay
                        && modal.guild_id == guild_id
                        && modal.owner_search_seq == seq
                    {
                        modal.owner_search_loading = false;
                        match result {
                            Ok(members) => {
                                modal.owner_candidates = members;
                            }
                            Err(err) => {
                                modal.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::GuildMessagesBulkDeleted { seq, guild_id, error } => {
                    if matches!(
                        &self.overlay,
                        Overlay::DeleteMyGuildMessages(m) if m.seq == seq && m.guild_id == guild_id
                    ) {
                        match error {
                            None => {
                                self.overlay = Overlay::None;
                                self.focus_composer_later(cx);
                            }
                            Some(err) => {
                                if let Overlay::DeleteMyGuildMessages(modal) = &mut self.overlay {
                                    modal.submitting = false;
                                    modal.error = Some(err);
                                }
                            }
                        }
                    }
                }
                UiEvent::PersonalNotesPurged { seq, channel_id, result } => {
                    if matches!(
                        &self.overlay,
                        Overlay::PurgePersonalNotes(m) if m.seq == seq && m.channel_id == channel_id
                    ) {
                        match result {
                            Ok(_) => {
                                self.overlay = Overlay::None;
                                self.focus_composer_later(cx);
                            }
                            Err(err) => {
                                if let Overlay::PurgePersonalNotes(modal) = &mut self.overlay {
                                    modal.submitting = false;
                                    modal.error = Some(err);
                                }
                            }
                        }
                    }
                }
                UiEvent::DiscoveryCategoriesLoaded { result } => {
                    if let Ok(cats) = result && !cats.is_empty() {
                        self.explore.categories = cats;
                    }
                }
                UiEvent::DiscoveryGuildsLoaded { seq, offset, result } => {
                    if self.explore.search_seq == seq {
                        self.explore.loading = false;
                        self.explore.has_loaded = true;
                        match result {
                            Ok(page) => {
                                if offset == 0 {
                                    self.explore.guilds = page.guilds;
                                } else {
                                    for g in page.guilds {
                                        if self.explore.guilds.iter().all(|existing| existing.id != g.id) {
                                            self.explore.guilds.push(g);
                                        }
                                    }
                                }
                                self.explore.total = page.total;
                                self.explore.error = None;
                            }
                            Err(err) => {
                                self.explore.error = Some(err);
                            }
                        }
                    }
                }
                UiEvent::DiscoveryGuildJoined { seq, guild_id, error } => {
                    if matches!(&self.overlay, Overlay::DiscoveryPreview(m) if m.join_seq == Some(seq)) {
                        match error {
                            None => {
                                self.overlay = Overlay::None;
                                self.focus_composer_later(cx);
                                self.pending_joined_channel = None;
                                if self.backend.state().guilds.contains_key(&guild_id) {
                                    self.pending_joined_guild = None;
                                    self.select_place(Place::Guild(guild_id), cx);
                                } else {
                                    self.pending_joined_guild = Some(guild_id);
                                }
                            }
                            Some(err) => {
                                if let Overlay::DiscoveryPreview(modal) = &mut self.overlay {
                                    modal.joining = false;
                                    modal.join_seq = None;
                                    modal.error = Some(err);
                                }
                            }
                        }
                    }
                }
            }
        }
        if connected || guild_available {
            self.reload_cleared_channel();
        }
        self.refresh(cx);
        if self.user.is_some()
            && let Some((link, queued_at)) = self.pending_deep_link.take()
        {
            let expired = queued_at.elapsed() >= std::time::Duration::from_secs(10);
            let (view, handle) = (cx.weak_entity(), self.window_handle);
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = view.update(cx, |v, cx| {
                        if !v.try_apply_deep_link(&link, expired, window, cx) && !expired {
                            v.pending_deep_link = Some((link, queued_at));
                        }
                    });
                });
            });
        }
        if let Some((jump_ch, target)) = self.pending_jump
            && Some(jump_ch) == self.selected_channel
            && !self.guild_unavailable
            && !self.loading_history
        {
            self.pending_jump = None;
            if !self.reveal_jump(jump_ch, target, cx) && self.error.is_none() {
                self.error = Some(l10n::tr(target.missing_label()).into());
            }
            cx.notify();
        }
    }

    /// Called when the OS window returns to the foreground: after a long idle
    /// or while reconnecting, probes gateway health (immediate heartbeat or
    /// waking reconnect backoff) and reloads the active channel if its message
    /// window was cleared.
    pub(super) fn on_foreground_return(&mut self) {
        const IDLE_PROBE_THRESHOLD: std::time::Duration = std::time::Duration::from_secs(15);
        let long_idle = self
            .last_deactivated_at
            .take()
            .is_some_and(|at| at.elapsed() >= IDLE_PROBE_THRESHOLD);
        if long_idle || self.connection != Connection::Online {
            self.backend.probe_gateway_connection();
        }
        if self.connection == Connection::Online && !self.loading_history {
            self.reload_cleared_channel();
        }
    }

    /// After READY the windows of a new session are cleared (and those of
    /// the same session invalidated): retry a pending jump or reload the
    /// current channel's latest page.
    fn reload_cleared_channel(&mut self) {
        let Some(channel_id) = self.selected_channel else { return };
        let (can_view, cleared) = {
            let state = self.backend.state();
            if state.is_unavailable_channel(channel_id) {
                return;
            }
            (state.can_view_channel(channel_id), state.messages.window(channel_id).is_none_or(|w| !w.ready))
        };
        if !can_view {
            self.loading_history = false;
            self.pending_jump = None;
            return;
        }
        if cleared {
            self.loading_history = true;
            if let Some((channel, target)) = self.pending_jump
                && channel == channel_id
            {
                self.backend.load_around(channel_id, target.anchor());
            } else {
                self.backend.load_messages(channel_id, None);
            }
        }
    }

    /// The message list scrolled (or its rows changed): remember whether it
    /// shows the newest message (incoming messages trim the far side only
    /// then), and load older / newer pages at either end.
    pub(crate) fn scrolled(&mut self, scrolled_up: bool, at_top: bool, cx: &mut Context<Self>) {
        if self.suppress_jump_scroll {
            if scrolled_up && !at_top {
                self.suppress_jump_scroll = false;
            } else {
                return;
            }
        }
        // Right after a splice the list can report "not scrolled up" for a frame while the new rows are
        // unmeasured; trust it only when the viewport is also within the last few items. Otherwise a page
        // load would chain into the next one and the trim of the far side would drop the rows being read.
        let near_end = {
            let scroller = self.scroller.read(cx);
            scroller.logical_scroll_top().item_ix + NEAR_END_ITEMS >= scroller.item_count()
        };
        let at_end = !scrolled_up && near_end;
        if let Some(channel_id) = self.selected_channel {
            self.backend.state().messages.set_pinned_to_end(channel_id, at_end);
        }
        if at_top {
            self.load_older(cx);
        } else if at_end {
            self.load_newer(cx);
        }
        self.maybe_ack(cx);
    }

    /// Applies the server `time_format`, `timestamp_format` and `regional_format` user settings to the
    /// timestamp formatting before rows are built; without server values the local 12/24-hour pref is kept.
    #[inline(never)]
    pub(crate) fn sync_format_settings(&self) {
        let state = self.backend.state();
        let settings = &state.user_settings;
        let time_format = if settings.raw.get("time_format").is_some() {
            settings.time_format()
        } else if self.prefs.data.time_format_24h {
            2
        } else {
            0
        };
        crate::format::set_format_settings(time_format, settings.timestamp_format(), settings.regional_format().as_deref());
        ui::rail_tooltip::set_hide_keyboard_hints(fluxer_client_core::rest::UserSettingsPatch::hide_keyboard_hints(&settings.raw));
    }

    /// Re-reads the state and updates every snapshot, the scroller rows and
    /// the composer.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.clear_stale_session_error();
        if self.reconcile_favorites_selection(cx) {
            return;
        }
        self.sync_format_settings();
        self.set_voice(self.backend.voice_snapshot());
        self.sync_media_playback(cx);
        let mut edit_restore = None;
        let (
            pane,
            can_send,
            title,
            topic,
            glyph,
            typing_text,
            can_manage_guild,
            can_manage_selected,
            dismiss_modal,
            joined_ready,
            joined_channel_ready,
        ) = {
            let state = self.backend.state();
            let joined_ready = self.pending_joined_guild.filter(|id| state.guilds.contains_key(id));
            if !fluxer_client_core::rest::UserSettingsPatch::show_favorites(&state.user_settings.raw) {
                self.favorites_selected = false;
            }
            let joined_channel_ready = self.pending_joined_channel.filter(|id| state.channels.contains_key(id));
            if state.user_settings.raw.is_object() {
                if state.user_settings.raw.get("message_display_compact").is_some() {
                    let server_compact = state.user_settings.message_display_compact();
                    if self.prefs.data.compact != server_compact {
                        self.prefs.set_compact(server_compact);
                    }
                }
                if state.user_settings.raw.get("time_format").is_some() {
                    // Server `timeFormat`: 1 = 12-hour, 2 = 24-hour; auto keeps the current clock.
                    let server_24h = match state.user_settings.time_format() {
                        1 => Some(false),
                        2 => Some(true),
                        _ => None,
                    };
                    if let Some(server_24h) = server_24h
                        && self.prefs.data.time_format_24h != server_24h
                    {
                        self.prefs.set_time_format_24h(server_24h);
                    }
                }
                if let Some(server_muted) = state.favorites_settings.as_ref().and_then(|s| s.raw.get("muted")).and_then(|v| v.as_bool())
                    && self.prefs.data.favorites_muted != server_muted
                {
                    self.prefs.set_favorites_muted(server_muted);
                }
                if let Some(raw_domains) = state.user_settings.raw.get("trusted_domains") {
                    if raw_domains.is_array() {
                        let domains = state.user_settings.trusted_domains();
                        if crate::trusted_domains::is_trust_all(&domains) {
                            // Never write wildcard `*` into shared device prefs.json so another
                            // account cannot inherit trust-all before its own settings load.
                            self.prefs.clear_trusted_domains();
                        } else {
                            self.prefs.set_trusted_domains(domains);
                        }
                    } else {
                        // Explicit `null`/non-array from the server clears device-local fallback so
                        // another account's individual trusted domains cannot leak across accounts.
                        self.prefs.clear_trusted_domains();
                    }
                }
            }
            self.guild_unavailable = matches!(self.place, Place::Guild(id) if state.unavailable_guilds.contains(&id));
            if self.guild_unavailable {
                self.loading_history = false;
            }
            if let Place::Guild(id) = self.place
                && !state.guilds.contains_key(&id)
                && !self.guild_unavailable
            {
                self.place = Place::Home;
                self.selected_channel = None;
                self.last_channel.remove(&Some(id));
                if self.last_guild == Some(id) {
                    self.last_guild = None;
                }
            }
            let mut fallback_guild_channel: Option<Option<Snowflake>> = None;
            let retains_channel = |id: Snowflake| state.channels.contains_key(&id) || state.is_unavailable_channel(id);
            if let Some(removed_id) = self.selected_channel.filter(|id| !retains_channel(*id)) {
                self.drafts.remove(&removed_id);
                if self.prefs.set_draft(removed_id, None) {
                    self.prefs.persist();
                }
                self.last_channel.retain(|_, v| *v != removed_id);
                self.selected_channel = None;
                if matches!(self.place, Place::Guild(_)) {
                    let next = channel_items_with_active(
                        &state,
                        self.place,
                        self.backend.media(),
                        self.selected_channel,
                        self.voice.channel_id,
                    )
                    .into_iter()
                    .find(|c| c.has_messages)
                    .map(|c| c.id);
                    fallback_guild_channel = Some(next);
                }
            } else if self.selected_channel.is_some_and(|id| !state.can_view_channel(id))
                && matches!(self.place, Place::Guild(_))
                && !self.guild_unavailable
            {
                let next = channel_items_with_active(
                    &state,
                    self.place,
                    self.backend.media(),
                    self.selected_channel,
                    self.voice.channel_id,
                )
                .into_iter()
                .find(|c| c.has_messages)
                .map(|c| c.id);
                fallback_guild_channel = Some(next);
            }
            if state.current_user_id().is_some() {
                self.drafts.retain(|id, _| retains_channel(*id));
                self.last_channel.retain(|_, v| retains_channel(*v));
            }
            self.attachments.retain_channels(retains_channel);
            let dismiss_modal = match &self.overlay {
                Overlay::CreateChannel(m) => {
                    !state.guilds.contains_key(&m.guild_id)
                        || match m.parent_id {
                            None => !state.can_manage_guild_channels(m.guild_id),
                            Some(pid) => {
                                !state
                                    .channels
                                    .get(&pid)
                                    .is_some_and(|c| c.guild_id == Some(m.guild_id) && c.kind.is_category())
                                    || !state.can_manage_channel(pid)
                            }
                        }
                }
                Overlay::EditChannel(m) => {
                    !state.guilds.contains_key(&m.guild_id)
                        || !state.channels.contains_key(&m.channel_id)
                        || !state.can_manage_channel(m.channel_id)
                }
                Overlay::MemberModeration(m) => {
                    let now = i64::try_from(crate::accounts::now_ms()).unwrap_or(i64::MAX);
                    !state.guilds.contains_key(&m.guild_id)
                        || !match &m.kind {
                            ui::moderation_modal::ModerationKind::Kick => state.can_kick_member(m.guild_id, m.user_id),
                            ui::moderation_modal::ModerationKind::Ban => state.can_ban_member(m.guild_id, m.user_id),
                            ui::moderation_modal::ModerationKind::Timeout | ui::moderation_modal::ModerationKind::RemoveTimeout => {
                                state.can_timeout_member(m.guild_id, m.user_id)
                            }
                            ui::moderation_modal::ModerationKind::Nickname { .. } => {
                                state.can_edit_member_nickname(m.guild_id, m.user_id, now)
                            }
                        }
                }
                Overlay::GuildBans(m) => {
                    self.place != Place::Guild(m.guild_id)
                        || !state.guilds.contains_key(&m.guild_id)
                        || !state.can_ban_members(m.guild_id)
                }
                Overlay::GuildMembers(m) => {
                    self.place != Place::Guild(m.guild_id)
                        || !state.guilds.contains_key(&m.guild_id)
                        || !ui::guild_members_modal::can_search_members(&state, m.guild_id)
                }
                Overlay::GuildExpressions(m) => {
                    self.place != Place::Guild(m.guild_id)
                        || !state.guilds.contains_key(&m.guild_id)
                        || state.guild_permissions(m.guild_id)
                            & (fluxer_client_core::state::bits::CREATE_EXPRESSIONS
                                | fluxer_client_core::state::bits::MANAGE_EXPRESSIONS)
                            == 0
                }
                Overlay::GuildInvites(m) => {
                    self.place != Place::Guild(m.guild_id)
                        || !state.guilds.contains_key(&m.guild_id)
                        || !state.can_manage_guild(m.guild_id)
                }
                Overlay::GuildAuditLog(m) => {
                    self.place != Place::Guild(m.guild_id)
                        || !state.guilds.contains_key(&m.guild_id)
                        || state.guild_permissions(m.guild_id)
                            & fluxer_client_core::state::bits::VIEW_AUDIT_LOG
                            == 0
                }
                Overlay::GuildWebhooks(m) => {
                    self.place != Place::Guild(m.guild_id)
                        || !state.guilds.contains_key(&m.guild_id)
                        || state.guild_permissions(m.guild_id)
                            & fluxer_client_core::state::bits::MANAGE_WEBHOOKS
                            == 0
                }
                Overlay::GuildOverview(m) => {
                    self.place != Place::Guild(m.guild_id)
                        || !state.guilds.contains_key(&m.guild_id)
                        || !state.can_manage_guild(m.guild_id)
                }
                Overlay::Access(m) => !m.allowed(self.place, &state),
                Overlay::InviteMembers(m) => !state.guilds.contains_key(&m.guild_id),
                Overlay::GuildNotifications(m) => !state.guilds.contains_key(&m.guild_id),
                Overlay::GuildPrivacy(m) => !state.guilds.contains_key(&m.guild_id),
                Overlay::GuildProfile(m) => !state.guilds.contains_key(&m.guild_id),
                Overlay::DeleteMyGuildMessages(m) => {
                    !state.guilds.contains_key(&m.guild_id)
                        || state
                            .current_user_id()
                            .is_some_and(|me| state.guilds.get(&m.guild_id).is_some_and(|g| g.owner_id == Some(me)))
                }
                _ => false,
            };
            if dismiss_modal {
                // A moderation modal stacked over the Members modal (the target left or the
                // permission was lost) only drops itself; the modal underneath stays.
                match self.overlay_parent.take().filter(|_| matches!(self.overlay, Overlay::MemberModeration(_))) {
                    Some(parent) => self.overlay = parent,
                    None => {
                        self.overlay = Overlay::None;
                        self.focus_composer_later(cx);
                    }
                }
            }
            if let Some(next_opt) = fallback_guild_channel {
                drop(state);
                match next_opt {
                    Some(id) => self.select_channel(id, cx),
                    None => self.clear_selection(cx),
                }
                return;
            }
            if !dismiss_modal && let Overlay::EditChannel(m) = &mut self.overlay {
                m.sync_state(&state);
            }
            self.guilds = guild_items_with_media(&state, self.backend.media());
            self.home_unread = dm_unread(&state);
            self.mention_total = self
                .guilds
                .iter()
                .fold(self.home_unread.mention_count, |n, g| n.saturating_add(g.unread.mention_count));
            self.user = current_user(&state, self.backend.media());
            self.pending_incoming = friends::pending_incoming_count(&state);
            self.friend_rows = if self.place == Place::Home && self.selected_channel.is_none() {
                friends::build_friend_rows(&state, self.backend.media(), self.friends_tab)
            } else {
                Vec::new()
            };
            self.channels = channel_items_with_active(
                &state,
                self.place,
                self.backend.media(),
                self.selected_channel,
                self.voice.channel_id,
            );
            let target = match (self.place, self.selected_channel) {
                (Place::Guild(guild_id), Some(channel_id))
                    if state.channels.get(&channel_id).is_some_and(|c| c.guild_id == Some(guild_id)) =>
                {
                    Some((guild_id, channel_id))
                }
                _ => None,
            };
            if target != self.member_target {
                // Another channel: start at the top with nothing reported.
                self.member_target = target;
                self.member_visible.set(None);
                self.member_scroll = UniformListScrollHandle::new();
            }
            *self.member_panel.borrow_mut() = match target {
                Some((guild_id, channel_id)) => {
                    member_list::member_panel(&state, guild_id, channel_id, self.backend.media())
                }
                None => MemberPanel::default(),
            };
            let include_addable = self.group_dm_panel_open && self.search.is_none() && self.group_dm_adding;
            self.group_dm = match (self.place, self.selected_channel) {
                (Place::Home, Some(id)) => ui::group_dm::build_snapshot(&state, self.backend.media(), id, include_addable),
                _ => None,
            };
            // A reply or edit whose target was deleted is dropped; an edit gives the stashed draft back.
            let target_gone = self.composer_mode.missing_target(|channel_id, message_id| {
                state
                    .messages
                    .window(channel_id)
                    .filter(|window| window.ready)
                    .map(|window| window.messages.iter().any(|message| message.id == message_id))
            });
            if let Some(id) = target_gone {
                edit_restore = self.composer_mode.message_deleted(id);
            }
            self.can_ban_members = match self.place {
                Place::Guild(gid) => state.can_ban_members(gid),
                Place::Home | Place::Explore => false,
            };
            let can_manage_guild = match self.place {
                Place::Guild(gid) => state.can_manage_guild_channels(gid),
                Place::Home | Place::Explore => false,
            };
            let can_manage_selected = self
                .selected_channel
                .filter(|_| matches!(self.place, Place::Guild(_)))
                .is_some_and(|id| state.can_manage_channel(id));
            match self.selected_channel {
                Some(id) => {
                    if self.unread_anchor.is_none() && self.scroller.read(cx).is_scrolled_up() {
                        self.unread_anchor = state.unread_anchor(id);
                    }
                    let channel = state.channels.get(&id);
                    let topic = channel
                        .and_then(|c| c.topic.as_deref())
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(SharedString::from);
                    (
                        crate::view_model::message_pane_with_options(
                            &state,
                            id,
                            self.backend.media(),
                            self.unread_anchor,
                            self.prefs.data.hide_blocked_messages,
                        ),
                        !self.guild_unavailable && state.can_send_messages(id),
                        channel.map(channel_name).unwrap_or_default(),
                        topic,
                        channel.map_or("", |c| ChannelIcon::of(c.kind).glyph()),
                        ui::typing::channel_typing_text(&state, id),
                        can_manage_guild,
                        can_manage_selected,
                        dismiss_modal,
                        joined_ready,
                        joined_channel_ready,
                    )
                }
                None => (
                    Default::default(),
                    false,
                    String::new(),
                    None,
                    "",
                    None,
                    can_manage_guild,
                    false,
                    dismiss_modal,
                    joined_ready,
                    joined_channel_ready,
                ),
            }
        };
        if self.guild_unavailable {
            self.cancel_ack();
        }
        if dismiss_modal {
            self.overlay = Overlay::None;
            self.focus_composer_later(cx);
        }
        if let Some(joined) = joined_ready {
            self.pending_joined_guild = None;
            self.pending_joined_channel = None;
            self.select_place(Place::Guild(joined), cx);
            self.refresh_open_profile();
            return;
        }
        if let Some(ch) = joined_channel_ready {
            self.pending_joined_channel = None;
            self.open_channel(None, ch, cx);
            self.refresh_open_profile();
            return;
        }
        theme::sync_display_global(self.prefs.data.display(), cx);
        self.typing_text = typing_text;
        self._typing_timer = ui::typing::schedule_expiry(&self.backend, cx, Self::refresh);
        self.has_more_before = pane.has_more_before;
        let was_historical = std::mem::replace(&mut self.has_more_after, pane.has_more_after);
        self.channel_title = title.into();
        self.channel_topic = topic;
        self.channel_glyph = glyph;
        self.can_manage_guild_channels = can_manage_guild;
        self.can_manage_selected_channel = can_manage_selected;
        self.backend.notify_focus().set_viewing(self.selected_channel.filter(|_| !self.guild_unavailable));
        let mut rows = pane.rows;
        for row in &rows {
            if let Some(ui::reply::ReplyLine::NotLoaded { channel_id, message_id }) = row.reply {
                drop(self.backend.fetch_reply_target(channel_id, message_id));
            }
        }
        if !self.uploads.is_empty() {
            for row in rows.iter_mut().filter(|r| r.state == MessageState::Sending) {
                row.upload_percent = self.uploads.get(&row.id).copied();
            }
        }
        self.sync_rows(rows, was_historical, cx);
        self.set_can_send(can_send, cx);
        self.own_status = self.backend.own_status();
        self.refresh_create_group_dm_candidates();
        let next_sync = self.group_dm.as_ref().map(|g| (g.channel_id, g.custom_name.clone()));
        if next_sync != self.group_dm_rename_synced {
            let old_channel = self.group_dm_rename_synced.as_ref().map(|(id, _)| *id);
            let new_channel = next_sync.as_ref().map(|(id, _)| *id);
            let channel_changed = old_channel != new_channel;
            self.group_dm_rename_synced = next_sync;
            if channel_changed {
                self.group_dm_adding = false;
            }
            let text = self
                .group_dm
                .as_ref()
                .and_then(|g| g.custom_name.clone())
                .unwrap_or_default();
            let (entity, handle) = (self.group_dm_rename.clone(), self.window_handle);
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    if channel_changed || !entity.read(cx).focus_handle(cx).is_focused(window) {
                        entity.update(cx, |s, cx| s.set_value(text, window, cx));
                    }
                });
            });
        }
        if let Some(restore) = edit_restore {
            let (view, handle) = (cx.weak_entity(), self.window_handle);
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = view.update(cx, |v, cx| v.set_composer(restore, window, cx));
                });
            });
        }
        self.refresh_open_profile();
        self.subscribe_member_list();
        self.maybe_ack(cx);
        self.sync_incoming_call();
        self.sync_app_badge(cx);
        cx.notify();
    }
}
