//! Composer, send/edit/reply/reaction actions and message jumps.

use super::*;

impl ClientView {
    pub(crate) fn composer_online(&self) -> bool {
        self.gateway_status == GatewayStatus::Ready
    }

    /// Enter in the composer: send, reply or save the edit as the composer
    /// mode decides.
    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit_inner(false, window, cx);
    }

    pub(crate) fn confirm_mass_mention_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_mass_mention = None;
        self.submit_inner(true, window, cx);
    }

    pub(crate) fn cancel_mass_mention(&mut self, cx: &mut Context<Self>) {
        if self.pending_mass_mention.take().is_some() {
            cx.notify();
        }
    }

    /// Remaining slowmode cooldown seconds for `channel_id` (0 when ready or bypassed).
    pub(crate) fn slowmode_remaining_secs(&self, channel_id: Snowflake) -> u32 {
        if self.backend.state().channel_slowmode_seconds(channel_id) == 0 {
            return 0;
        }
        let Some(until) = self.slowmode_until.get(&channel_id) else { return 0 };
        let now = std::time::Instant::now();
        if *until <= now {
            return 0;
        }
        until.duration_since(now).as_secs().min(u64::from(u32::MAX)) as u32 + 1
    }

    fn start_slowmode_cooldown(&mut self, channel_id: Snowflake, cx: &mut Context<Self>) {
        let secs = self.backend.state().channel_slowmode_seconds(channel_id);
        if secs == 0 {
            return;
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(u64::from(secs));
        self.slowmode_until.insert(channel_id, until);
        self._slowmode_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let keep_running = this
                    .update(cx, |view, cx| {
                        let now = std::time::Instant::now();
                        view.slowmode_until.retain(|_, exp| *exp > now);
                        cx.notify();
                        !view.slowmode_until.is_empty()
                    })
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
            }
        }));
    }

    fn submit_inner(&mut self, confirmed_mass_mention: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composer_online() {
            return;
        }
        // Enter during IME composition only commits the composition.
        if self.composer.update(cx, |s, cx| s.marked_text_range(window, cx)).is_some() {
            return;
        }
        let Some(channel_id) = self.selected_channel else { return };
        let editing = matches!(self.composer_mode.mode(), ComposerMode::Editing(_));
        let (can_submit, keep_attachments, can_mass_mention) = {
            let state = self.backend.state();
            let allowed = if editing {
                state.can_view_channel(channel_id)
            } else {
                self.can_send && state.can_send_messages(channel_id)
            };
            let keep_attachments = self.prefs.data.keep_attachments_on_empty_edit
                && matches!(self.composer_mode.mode(), ComposerMode::Editing(target)
                    if state.messages.message(target.channel_id, target.message_id).is_some_and(|m| !m.attachments.is_empty()));
            let is_guild_channel = state.channels.get(&channel_id).is_some_and(|c| c.guild_id.is_some());
            let can_mass_mention = is_guild_channel
                && fluxer_client_core::state::has(
                    state.channel_permissions(channel_id),
                    fluxer_client_core::state::bits::MENTION_EVERYONE,
                );
            (allowed, keep_attachments, can_mass_mention)
        };
        if !can_submit {
            return;
        }
        if !editing {
            let remaining = self.slowmode_remaining_secs(channel_id);
            if remaining > 0 {
                self.error = Some(
                    format!(
                        "{} ({})",
                        l10n::tr("Slowmode is enabled"),
                        ui::composer::format_slowmode_remaining(remaining)
                    )
                    .into(),
                );
                cx.notify();
                return;
            }
        }
        // Mention / channel / custom emoji tokens go out in wire form.
        let mut text = composer_text::wire_text(self.composer.read(cx));
        if !editing {
            match ui::slash_commands::expand_client_command(&text) {
                Ok(Some(expanded)) => text = expanded,
                Ok(None) => {}
                Err(reason) => {
                    self.error = Some(l10n::tr(reason).into());
                    cx.notify();
                    return;
                }
            }
        }
        // The server counts UTF-16 units; an over-long message keeps the
        // draft instead of failing after the input was cleared.
        if ui::attachments::is_long_text(text.trim()) {
            self.error = Some(l10n::tr("Message is too long").into());
            cx.notify();
            return;
        }
        if !editing
            && !confirmed_mass_mention
            && can_mass_mention
            && let Some(mention) = ui::composer::detects_mass_mention(&text)
        {
            self.pending_mass_mention = Some(mention.to_owned());
            cx.notify();
            return;
        }
        self.pending_mass_mention = None;
        if !editing && !self.attachments.files(channel_id).is_empty() {
            self.submit_with_files(channel_id, text, window, cx);
            return;
        }
        match self.composer_mode.submit(&text, keep_attachments) {
            Submit::Nothing => {}
            Submit::Send { content } => {
                if self.backend.send_message(channel_id, content) {
                    self.after_send(window, cx);
                } else {
                    self.not_ready(cx);
                }
            }
            Submit::Reply { content, target } => {
                let (reply_to, mention) = (target.message_id, target.mention);
                if self.backend.send_reply(target.channel_id, content, reply_to, mention) {
                    self.after_send(window, cx);
                } else {
                    self.composer_mode.start_reply(target);
                    self.not_ready(cx);
                }
            }
            Submit::Edit { channel_id, message_id, content, restore } => {
                self.backend.edit_message(channel_id, message_id, content);
                self.set_composer(restore, window, cx);
                self.error = None;
                self.refresh(cx);
            }
            Submit::EditUnchanged { restore } => {
                self.set_composer(restore, window, cx);
                cx.notify();
            }
            Submit::ConfirmDelete { channel_id, message_id } => {
                self.confirm_delete(channel_id, message_id, window, cx);
            }
        }
    }

    pub(crate) fn after_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.manual_unread_channel = None;
        self.pending_mass_mention = None;
        self.set_composer(String::new(), window, cx);
        if let Some(id) = self.selected_channel {
            self.drafts.remove(&id);
            self.forget_saved_draft(id);
            self.start_slowmode_cooldown(id, cx);
        }
        self.typing.message_sent();
        self.error = None;
        self.refresh(cx);
        if fluxer_client_core::rest::UserSettingsPatch::scroll_on_send(&self.backend.state().user_settings.raw) {
            self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        }
    }

    pub(crate) fn not_ready(&mut self, cx: &mut Context<Self>) {
        self.error = Some(l10n::tr("Check your connection and try again.").into());
        cx.notify();
    }

    /// Stores a non-empty draft for `channel_id` (evicting the lowest-ID
    /// entry if the `MAX_DRAFTS` map cap is reached).
    pub(super) fn stash_channel_draft(&mut self, channel_id: Snowflake, content: InputContent) {
        const MAX_DRAFTS: usize = 100;
        self.save_draft(channel_id, &content);
        if content.text().is_empty() && content.tokens().is_empty() {
            self.drafts.remove(&channel_id);
            return;
        }
        if !self.drafts.contains_key(&channel_id)
            && self.drafts.len() >= MAX_DRAFTS
            && let Some(oldest) = self.drafts.keys().next().copied()
        {
            self.drafts.remove(&oldest);
        }
        self.drafts.insert(channel_id, content);
    }

    /// Writes `content` as the saved draft of `channel_id` right away
    /// (an empty value deletes it, as `MessagingDrafts` does).
    pub(super) fn save_draft(&mut self, channel_id: Snowflake, content: &InputContent) {
        self._draft_flush = None;
        let record = crate::ui::composer::draft_record(content);
        if self.prefs.set_draft(channel_id, Some(record)) {
            self.prefs.persist();
        }
    }

    /// Deletes the saved draft of `channel_id` (sent, or the channel is gone).
    pub(super) fn forget_saved_draft(&mut self, channel_id: Snowflake) {
        self._draft_flush = None;
        if self.prefs.set_draft(channel_id, None) {
            self.prefs.persist();
        }
    }

    /// The draft saved by an earlier session, if `channel_id` has one.
    pub(super) fn saved_draft(&self, channel_id: Snowflake) -> Option<InputContent> {
        self.prefs.data.drafts.get(&channel_id).map(crate::ui::composer::draft_content)
    }

    pub(super) fn current_composer_content(&mut self, cx: &mut Context<Self>) -> InputContent {
        self.pending_composer.take().unwrap_or_else(|| self.composer.read(cx).content())
    }

    /// Replaces the input (text and tokens). `set_value` emits no change
    /// event, so the popup computed for the old text is dropped here: its
    /// byte range would otherwise be applied to the new text.
    pub(super) fn set_composer(&mut self, content: impl Into<InputContent>, window: &mut Window, cx: &mut Context<Self>) {
        self.autocomplete = None;
        self.composer_seq.set(self.composer_seq.get().wrapping_add(1));
        self.pending_composer = None;
        let content = content.into();
        self.composer.update(cx, |s, cx| s.set_value(content, window, cx));
    }

    /// [`Self::set_composer`] from a call without the window (channel
    /// switch): runs after the current update.
    pub(super) fn set_composer_later(&mut self, content: InputContent, cx: &mut Context<Self>) {
        self.autocomplete = None;
        let seq = self.composer_seq.get().wrapping_add(1);
        self.composer_seq.set(seq);
        self.pending_composer = Some(content.clone());
        let (composer_seq, view, composer, handle) =
            (self.composer_seq.clone(), cx.weak_entity(), self.composer.clone(), self.window_handle);
        cx.defer(move |cx| {
            if composer_seq.get() != seq {
                return;
            }
            let _ = view.update(cx, |v, _| v.pending_composer = None);
            let _ = handle.update(cx, |_, window, cx| composer.update(cx, |s, cx| s.set_value(content, window, cx)));
        });
    }

    /// IME composition in progress: Enter / Tab / arrows / Esc belong to
    /// the IME (`ComposerIME.ts`), not to the popup or the composer modes.
    pub(super) fn composing(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.composer.update(cx, |s, cx| s.marked_text_range(window, cx)).is_some()
    }

    pub(crate) fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    pub(crate) fn focus_textarea_from_message_cursor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keyboard_message = None;
        self.focus_composer(window, cx);
        self.scroller.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn resolve_keyboard_message_target(&self) -> Option<ActionTarget> {
        let rows = self.rows.borrow();
        let preferred = self.keyboard_message.or(self.hovered_message);
        if let Some(id) = preferred
            && let Some(row) = rows.iter().find(|r| r.id == id && r.system.is_none())
        {
            return Some(row.actions.clone());
        }
        rows.iter()
            .rev()
            .find(|r| r.system.is_none() && r.actions.sent)
            .map(|r| r.actions.clone())
    }

    pub(crate) fn trigger_cursor_message_action(
        &mut self,
        action: MessageAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.resolve_keyboard_message_target() else {
            return;
        };
        let allowed = match action {
            MessageAction::Reply
            | MessageAction::React
            | MessageAction::Forward
            | MessageAction::MarkUnread => target.sent,
            MessageAction::Edit => target.own && target.sent,
            MessageAction::Pin => target.sent && target.can_pin,
            MessageAction::CopyText | MessageAction::Speak => true,
            _ => false,
        };
        if !allowed {
            return;
        }
        self.keyboard_message = Some(target.message_id);
        self.message_action(action, &target, window, cx);
        self.scroller.update(cx, |_, cx| cx.notify());
    }

    pub(crate) fn step_cursor_message_action(
        &mut self,
        own_only: bool,
        delta: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next_target = {
            let rows = self.rows.borrow();
            let candidates: Vec<&crate::view_model::MessageRow> = rows
                .iter()
                .filter(|r| r.system.is_none() && r.actions.sent && (!own_only || r.actions.own))
                .collect();
            if candidates.is_empty() {
                return;
            }
            let current_id = self.keyboard_message.or(self.hovered_message);
            let next_ix = if let Some(cur) = current_id {
                if let Some(pos) = candidates.iter().position(|r| r.id == cur) {
                    if delta < 0 {
                        pos.saturating_sub(1)
                    } else {
                        (pos + 1).min(candidates.len() - 1)
                    }
                } else if let Some(raw_pos) = rows.iter().position(|r| r.id == cur) {
                    if delta < 0 {
                        rows[..raw_pos]
                            .iter()
                            .rev()
                            .find_map(|r| candidates.iter().position(|c| c.id == r.id))
                            .unwrap_or(0)
                    } else {
                        rows[raw_pos + 1..]
                            .iter()
                            .find_map(|r| candidates.iter().position(|c| c.id == r.id))
                            .unwrap_or(candidates.len() - 1)
                    }
                } else if delta < 0 {
                    candidates.len() - 1
                } else {
                    0
                }
            } else if delta < 0 {
                candidates.len() - 1
            } else {
                0
            };
            candidates[next_ix].actions.clone()
        };
        self.keyboard_message = Some(next_target.message_id);
        let action = if own_only { MessageAction::Edit } else { MessageAction::Reply };
        self.message_action(action, &next_target, window, cx);
        self.scroller.update(cx, |_, cx| cx.notify());
    }

    /// The composer text changed: the typing signal.
    pub(super) fn composer_changed(&mut self, cx: &mut Context<Self>) {
        self.pending_composer = None;
        self.composer_seq.set(self.composer_seq.get().wrapping_add(1));
        let Some(channel_id) = self.selected_channel.filter(|_| self.can_send) else { return };
        let text = self.composer.read(cx).value().to_string();
        match self.composer_mode.typing_signal(&text) {
            TypingSignal::Started => self.backend.typing_started(&self.typing, channel_id),
            TypingSignal::Stopped => self.typing.stopped(channel_id),
            TypingSignal::None => {}
        }
        self.schedule_draft_save(channel_id, cx);
    }

    /// Saves the open channel's draft immediately (cancels the pending debounce); used before the
    /// app quits for an update.
    pub(crate) fn flush_draft_now(&mut self, cx: &mut Context<Self>) {
        self._draft_flush = None;
        let Some(channel_id) = self.selected_channel else { return };
        if matches!(self.composer_mode.mode(), ComposerMode::Editing(_)) {
            return;
        }
        let content = self.pending_composer.clone().unwrap_or_else(|| self.composer.read(cx).content());
        self.save_draft(channel_id, &content);
    }

    /// Debounced draft save (400 ms). Editing a message never saves (the
    /// pre-edit draft stays stashed); the flush re-reads the composer.
    #[inline(never)]
    fn schedule_draft_save(&mut self, channel_id: Snowflake, cx: &mut Context<Self>) {
        if matches!(self.composer_mode.mode(), ComposerMode::Editing(_)) {
            return;
        }
        self._draft_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            let _ = this.update(cx, |v, cx| {
                if v.selected_channel != Some(channel_id) || matches!(v.composer_mode.mode(), ComposerMode::Editing(_)) {
                    return;
                }
                let content = v.pending_composer.clone().unwrap_or_else(|| v.composer.read(cx).content());
                v.save_draft(channel_id, &content);
            });
        }));
    }

    /// Esc in the composer: during IME composition it only ends the
    /// composition (`event.isComposing` returns early in the web client);
    /// otherwise it closes the autocomplete popup, else the quick
    /// reactions, else cancels a reply or edit; with none of those it marks
    /// the channel read (`useChannelComposerGlobalShortcuts` dispatches
    /// `ESCAPE_PRESSED` after the composer affordances). False lets the
    /// input handle it.
    pub(super) fn on_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.composing(window, cx) {
            self.composer.update(cx, |s, cx| s.unmark_text(window, cx));
            return true;
        }
        if self.close_floating_popouts(window, cx) {
            return true;
        }
        if self.pending_mass_mention.take().is_some() {
            cx.notify();
            return true;
        }
        if self.keyboard_nav_active {
            self.keyboard_nav_active = false;
            self.keyboard_message = None;
            self.focus_composer(window, cx);
            cx.notify();
            return true;
        }
        if self.autocomplete.take().is_some() {
            cx.notify();
            return true;
        }
        if self.reaction_picker.take().is_some() {
            cx.notify();
            return true;
        }
        if self.cancel_composer_mode(window, cx) {
            return true;
        }
        if self.search.is_some() {
            self.close_search(window, cx);
            return true;
        }
        self.mark_channel_read(cx);
        false
    }

    /// A popout, menu, picker or modal is open.
    pub(super) fn layer_open(&self) -> bool {
        self.overlay.is_open()
            || self.user_area_popout_open
            || self.guild_header_popout_open
            || self.downloads_panel_open
            || self.voice_popout.is_some()
            || self.voice_context_menu.is_some()
            || self.sidebar_context_menu.is_some()
    }

    /// Closes the non-overlay popouts (user area, guild header, downloads, voice) and returns
    /// focus to the composer; false when none was open.
    pub(super) fn close_floating_popouts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.voice_context_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.sidebar_context_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if !(self.user_area_popout_open
            || self.guild_header_popout_open
            || self.downloads_panel_open
            || self.voice_popout.is_some())
        {
            return false;
        }
        self.user_area_popout_open = false;
        self.user_area_submenu = None;
        self.guild_header_popout_open = false;
        self.downloads_panel_open = false;
        self.voice_popout = None;
        self.focus_composer(window, cx);
        cx.notify();
        true
    }

    /// Leaves replying / editing (the edit's draft comes back).
    pub(super) fn cancel_composer_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.composer_mode.escape() {
            EscapeOutcome::Ignored => false,
            EscapeOutcome::CancelledReply => {
                cx.notify();
                true
            }
            EscapeOutcome::CancelledEdit { restore } => {
                self.set_composer(restore, window, cx);
                cx.notify();
                true
            }
        }
    }

    /// Up moves in the autocomplete popup; in an empty composer it edits
    /// the last own message.
    pub(super) fn on_up(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.composing(window, cx) {
            return false;
        }
        if self.autocomplete.is_some() {
            self.autocomplete_move(-1, cx);
            return true;
        }
        let Some(channel_id) = self.selected_channel else { return false };
        let empty = self.composer.read(cx).value().is_empty();
        let backend = &self.backend;
        match self.composer_mode.arrow_up(empty, || last_own_message(&backend.state(), channel_id)) {
            Some(text) => {
                self.set_composer(text, window, cx);
                cx.notify();
                true
            }
            None => false,
        }
    }

    /// A button of a message's hover action bar.
    pub(crate) fn message_action(
        &mut self,
        action: MessageAction,
        target: &ActionTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (channel_id, message_id) = (target.channel_id, target.message_id);
        match action {
            MessageAction::React => {
                self.reaction_picker = (self.reaction_picker != Some(message_id)).then_some(message_id);
                cx.notify();
            }
            MessageAction::Reply => self.start_reply(channel_id, message_id, window, cx),
            MessageAction::Edit => self.start_edit(channel_id, message_id, window, cx),
            MessageAction::Retry => self.retry_failed_message(channel_id, message_id, cx),
            MessageAction::Delete => {
                if target.sent {
                    self.confirm_delete(channel_id, message_id, window, cx);
                } else {
                    self.delete_message(channel_id, message_id, window, cx);
                }
            }
            MessageAction::DeleteNow => self.delete_message(channel_id, message_id, window, cx),
            MessageAction::RemoveAllReactions => {
                let view = cx.weak_entity();
                message_actions::confirm_remove_all_reactions(window, cx, move |_, cx| {
                    let _ = view.update(cx, |v, _| v.backend.remove_all_reactions(channel_id, message_id));
                });
            }
            MessageAction::CopyText | MessageAction::CopyId => {
                message_actions::copy_to_clipboard(action, target, cx);
            }
            MessageAction::DebugMessage => self.open_message_debug_modal(channel_id, message_id, cx),
            MessageAction::SuppressEmbeds => {
                self.backend.toggle_suppress_embeds(channel_id, message_id);
            }
            MessageAction::More => self.open_message_menu(target.clone(), window, cx),
            MessageAction::Forward => self.open_forward_modal(target.clone(), window, cx),
            MessageAction::Publish => {
                if !target.is_crossposted {
                    let view = cx.weak_entity();
                    message_actions::confirm_publish(window, cx, move |_, cx| {
                        let _ = view.update(cx, |v, cx| {
                            v.backend.crosspost_message(channel_id, message_id);
                            v.refresh(cx);
                        });
                    });
                }
            }
            MessageAction::PublishNow => {
                if !target.is_crossposted {
                    self.backend.crosspost_message(channel_id, message_id);
                    self.refresh(cx);
                }
            }
            MessageAction::CreateThread => self.open_create_thread_modal(target.clone(), window, cx),
            MessageAction::Translate => self.translate_message("google_translate", &target.content, window, cx),
            MessageAction::Pin => {
                let pinned = target.pinned;
                let view = cx.weak_entity();
                message_actions::confirm_pin(pinned, target.content.clone(), window, cx, move |_, cx| {
                    let _ = view.update(cx, |v, cx| {
                        v.backend.toggle_pin(channel_id, message_id, !pinned);
                        v.refresh(cx);
                    });
                });
            }
            MessageAction::PinNow => {
                self.backend.toggle_pin(channel_id, message_id, !target.pinned);
                self.refresh(cx);
            }
            MessageAction::Bookmark => {
                self.backend.toggle_bookmark(channel_id, message_id);
                self.refresh(cx);
            }
            MessageAction::MarkUnread => self.mark_message_unread(channel_id, message_id, cx),
            MessageAction::CopyLink => {
                let url = self.backend.message_link(target.guild_id, channel_id, message_id);
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(url));
            }
            MessageAction::Speak => {
                if self.tts.is_speaking() {
                    self.tts.stop();
                } else {
                    let rate = fluxer_client_core::rest::UserSettingsPatch::tts_rate(
                        &self.backend.state().user_settings.raw,
                    );
                    if let Err(err) = self.tts.speak_with_rate(target.content.to_string(), rate) {
                        self.error = Some(err.into());
                    }
                }
                cx.notify();
            }
            MessageAction::Report => {
                self.open_report_modal(channel_id, message_id, window, cx);
            }
        }
    }

    pub(crate) fn mark_message_unread(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        cx: &mut Context<Self>,
    ) {
        self.cancel_ack();
        let Some(ack_id) = self.backend.mark_message_unread(channel_id, message_id) else {
            return;
        };
        self.manual_unread_channel = Some(channel_id);
        if Some(channel_id) == self.selected_channel {
            self.unread_anchor = Some(ack_id);
        }
        self.refresh(cx);
    }

    pub(crate) fn translate_message(
        &mut self,
        provider_id: &str,
        content: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(url) = message_actions::build_translate_url(provider_id, content) {
            self.launch_external_url(&url, cx);
        }
    }

    /// Something only the rows draw changed (an embed spoiler was revealed):
    /// redraw the list.
    pub(crate) fn redraw_messages(&mut self, cx: &mut Context<Self>) {
        // The rows are drawn inside the scroller entity; redraw it too.
        self.scroller.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn start_reply(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = {
            let state = self.backend.state();
            state.messages.message(channel_id, message_id).map(|m| ReplyingTo::of(&state, m))
        };
        let Some(target) = target else { return };
        if let Some(restore) = self.composer_mode.start_reply(target) {
            self.set_composer(restore, window, cx);
        }
        self.focus_composer(window, cx);
        cx.notify();
    }

    pub(crate) fn start_edit(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.backend.state().messages.message(channel_id, message_id).map(EditTarget::of);
        let Some(target) = target else { return };
        let current = self.current_composer_content(cx);
        let text = self.composer_mode.start_edit(target, current);
        self.set_composer(text, window, cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// The "Delete Message" dialog; deletes when confirmed.
    fn confirm_delete(&mut self, channel_id: Snowflake, message_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let preview = self.backend.state().messages.message(channel_id, message_id).map(|m| m.content.clone());
        let view = cx.weak_entity();
        message_actions::confirm_delete(preview.unwrap_or_default().into(), window, cx, move |window, cx| {
            let _ = view.update(cx, |v, cx| v.delete_message(channel_id, message_id, window, cx));
        });
    }

    fn delete_message(&mut self, channel_id: Snowflake, message_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        self.backend.delete_message(channel_id, message_id);
        if let Some(restore) = self.composer_mode.message_deleted(message_id) {
            self.set_composer(restore, window, cx);
        }
        self.refresh(cx);
    }

    pub(crate) fn retry_failed_message(&mut self, channel_id: Snowflake, message_id: Snowflake, cx: &mut Context<Self>) {
        if self.composer_online() && self.backend.retry_failed_message(channel_id, message_id) {
            self.error = None;
            self.refresh(cx);
        }
    }

    /// A reaction pill was clicked: adds or removes the user's reaction.
    pub(crate) fn toggle_reaction(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        emoji: PartialEmoji,
        cx: &mut Context<Self>,
    ) {
        if self.backend.toggle_reaction(channel_id, message_id, emoji) {
            self.refresh(cx);
        }
    }

    /// The pointer moved over message `message_id`'s row, or over no
    /// message (a system row, a divider, outside the list): `None`.
    pub(crate) fn hover_message(&mut self, message_id: Option<Snowflake>, cx: &mut Context<Self>) {
        if message_id != self.hovered_message {
            self.hovered_message = message_id;
            // The rows are drawn inside the scroller entity; redraw it too.
            self.scroller.update(cx, |_, cx| cx.notify());
            cx.notify();
        }
    }

    /// An emoji of the quick reactions: closes them and toggles it.
    pub(crate) fn pick_reaction(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        emoji: PartialEmoji,
        cx: &mut Context<Self>,
    ) {
        self.reaction_picker = None;
        self.toggle_reaction(channel_id, message_id, emoji, cx);
        cx.notify();
    }

    /// Opens `channel_id` (and switches guild/Home when needed), scrolls to
    /// `message_id` and highlights it; if outside the current cached window,
    /// loads a `?around=` slice without firing a redundant latest-page fetch.
    pub(crate) fn jump_to_channel_message(
        &mut self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        message_id: Snowflake,
        cx: &mut Context<Self>,
    ) {
        let (opens, resolved_guild, already_loaded) = {
            let state = self.backend.state();
            let Some(ch) = state.channels.get(&channel_id) else { return };
            let opens = opens_message_pane(ch.kind) && state.can_view_channel(channel_id);
            let resolved_guild = guild_id.or(ch.guild_id);
            let already_loaded = state
                .messages
                .window(channel_id)
                .is_some_and(|w| w.ready && w.messages.iter().any(|m| m.id == message_id));
            (opens, resolved_guild, already_loaded)
        };
        if !opens {
            return;
        }
        let target_place = resolved_guild.map_or(Place::Home, Place::Guild);
        if self.place != target_place {
            self.place = target_place;
            if let Some(gid) = resolved_guild {
                self.last_guild = Some(gid);
                self.backend.subscribe_guild(gid);
            }
        }
        if self.selected_channel != Some(channel_id) {
            if !self.select_channel_inner(channel_id, false, cx) {
                return;
            }
        } else {
            self.refresh(cx);
        }
        if already_loaded {
            self.pending_jump = None;
            self.reveal_jump(channel_id, unread::JumpTarget::Message(message_id), cx);
        } else {
            self.pending_jump = Some((channel_id, unread::JumpTarget::Message(message_id)));
            self.highlighted_message = None;
            self.loading_history = true;
            self.backend.load_around(channel_id, message_id);
        }
        cx.notify();
    }

    /// Opens the message's channel and scrolls to it when it is loaded
    /// (reply lines, the "Replying to" bar).
    pub(crate) fn jump_to_message(&mut self, channel_id: Snowflake, message_id: Snowflake, cx: &mut Context<Self>) {
        self.jump_to_channel_message(None, channel_id, message_id, cx);
    }

    /// Double-click on a message row (`ChannelMessage.tsx:325-344`): own message
    /// starts editing, other message starts replying (when user can send).
    pub(crate) fn handle_message_double_click(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        own: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `Accessibility.messageDoubleClickActions` (default off): the Advanced > Chat switch.
        if self.overlay.is_open() || !self.prefs.advanced_flag("chat-settings-double-click-message-actions", false) {
            return;
        }
        if own {
            self.start_edit(channel_id, message_id, window, cx);
        } else if self.can_send {
            self.start_reply(channel_id, message_id, window, cx);
        }
    }

    /// Handles clicks on resolved inline mentions in message markdown (`MentionRenderer.tsx`).
    pub(crate) fn handle_mention_click(
        &mut self,
        target: &fluxer_client_markdown::MentionTarget,
        guild_id: Option<Snowflake>,
        anchor: gpui_kit::Point<gpui_kit::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            fluxer_client_markdown::MentionTarget::User(id_str) => {
                if let Ok(raw) = id_str.parse::<u64>() {
                    self.open_profile(Snowflake(raw), guild_id, anchor, window, cx);
                }
            }
            fluxer_client_markdown::MentionTarget::Channel(id_str) => {
                if let Ok(raw) = id_str.parse::<u64>() {
                    self.jump_to_channel_mention(Snowflake(raw), cx);
                }
            }
            _ => {}
        }
    }

    /// Opens a channel or thread referenced by a `#channel` mention pill.
    pub(crate) fn jump_to_channel_mention(&mut self, channel_id: Snowflake, cx: &mut Context<Self>) {
        let target = {
            let state = self.backend.state();
            let Some(ch) = state.channels.get(&channel_id) else { return };
            if !opens_message_pane(ch.kind) || !state.can_view_channel(channel_id) {
                return;
            }
            ch.guild_id.map_or(Place::Home, Place::Guild)
        };
        if self.place != target {
            self.place = target;
        }
        self.select_channel(channel_id, cx);
    }

    /// Formats a contiguous range of message rows as plain text for multi-message copy.
    pub(crate) fn format_messages_for_copy(rows: &[MessageRow], start_id: Snowflake, end_id: Snowflake) -> String {
        let (lo, hi) = if start_id <= end_id { (start_id, end_id) } else { (end_id, start_id) };
        let mut lines = Vec::new();
        for row in rows {
            if row.id >= lo && row.id <= hi && !row.blocked && row.system.is_none() {
                let content = row.actions.content.trim();
                if !content.is_empty() {
                    lines.push(format!("{}: {}", row.author, content));
                }
            }
        }
        lines.join("\n")
    }
}
