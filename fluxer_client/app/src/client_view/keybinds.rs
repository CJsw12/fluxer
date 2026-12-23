//! Keybind recording, shortcut dispatch and keyboard resize handlers.

use super::*;

impl ClientView {
    pub(crate) fn focus_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub(crate) fn is_recording_keybind(&self) -> bool {
        matches!(
            &self.overlay,
            Overlay::Settings(modal) if modal.keybinds_recording_id.is_some()
        )
    }

    pub(crate) fn should_run_builtin_shortcut(&self, action: &str) -> bool {
        !self.is_recording_keybind() && shortcuts::is_builtin_action_active(&self.prefs.data, action)
    }

    pub(crate) fn is_composer_empty_or_unfocused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        let composer_focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        !composer_focused || self.composer.read(cx).value().is_empty()
    }

    pub(crate) fn dispatch_keybind_action(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            "nav_channel_prev" => self.cycle_channel(-1, cx),
            "nav_channel_next" => self.cycle_channel(1, cx),
            "nav_unread_prev" => self.cycle_filtered(crate::nav::ChannelFilter::Unread, -1, cx),
            "nav_unread_next" => self.cycle_filtered(crate::nav::ChannelFilter::Unread, 1, cx),
            "nav_mention_prev" => self.cycle_filtered(crate::nav::ChannelFilter::Mentioned, -1, cx),
            "nav_mention_next" => self.cycle_filtered(crate::nav::ChannelFilter::Mentioned, 1, cx),
            "nav_guild_prev" => self.cycle_guild(-1, cx),
            "nav_guild_next" => self.cycle_guild(1, cx),
            "nav_guild_tab_prev" => self.cycle_guild(-1, cx),
            "nav_guild_tab_next" => self.cycle_guild(1, cx),
            "nav_guild_slot_1" => self.select_guild_slot(0, cx),
            "nav_guild_slot_2" => self.select_guild_slot(1, cx),
            "nav_guild_slot_3" => self.select_guild_slot(2, cx),
            "nav_guild_slot_4" => self.select_guild_slot(3, cx),
            "nav_guild_slot_5" => self.select_guild_slot(4, cx),
            "nav_guild_slot_6" => self.select_guild_slot(5, cx),
            "nav_guild_slot_7" => self.select_guild_slot(6, cx),
            "nav_guild_slot_8" => self.select_guild_slot(7, cx),
            "nav_guild_slot_9" => self.select_guild_slot(8, cx),
            "nav_current_call" => self.jump_to_current_call(cx),
            "nav_history_back" => self.history_back(cx),
            "nav_history_forward" => self.history_forward(cx),
            "nav_toggle_last_guild_dms" => self.toggle_last_guild(cx),
            "nav_add_guild" => self.open_join_guild(window, cx),
            "misc_search" => self.open_search(window, cx),
            "nav_quick_switcher" => self.toggle_quick_switcher(window, cx),
            "chat_focus_textarea" => self.focus_composer(window, cx),
            "chat_upload" => self.pick_files(cx),
            "chat_toggle_emoji" => self.toggle_emoji_picker(window, cx),
            "chat_toggle_gif" => self.toggle_gif_picker(window, cx),
            "chat_toggle_sticker" => self.toggle_sticker_picker(window, cx),
            "chat_toggle_pins" => self.toggle_pins_shortcut(window, cx),
            "chat_toggle_inbox" => self.toggle_inbox_shortcut(window, cx),
            "chat_toggle_member_list" => self.toggle_member_list(cx),
            "chat_scroll_up" => self.scroll_chat_page(-1, cx),
            "chat_scroll_down" => self.scroll_chat_page(1, cx),
            "chat_jump_oldest_unread" => self.jump_to_unread(cx),
            "chat_mark_channel_read" => self.mark_channel_read(cx),
            "chat_mark_guild_read" => self.mark_guild_read(cx),
            "chat_mark_inbox_read" => self.mark_top_inbox_read(cx),
            "chat_mark_all_inbox_read" => self.mark_all_inbox_read(window, cx),
            "chat_new_dm" => self.open_create_group_dm(window, cx),
            "chat_copy_channel_link" => self.copy_channel_link(cx),
            "system_toggle_settings" => self.open_settings(window, cx),
            "system_zoom_in" => self.step_ui_zoom(10, cx),
            "system_zoom_out" => self.step_ui_zoom(-10, cx),
            "system_zoom_reset" => self.settings_set_zoom(100, cx),
            "voice_toggle_mute" => self.toggle_voice_mute(cx),
            "voice_toggle_deafen" => self.toggle_voice_deaf(cx),
            "voice_toggle_soundboard" => self.toggle_soundboard(cx),
            "voice_start_dm_call" => self.request_start_dm_voice_call(false, window, cx),
            "voice_answer_call" => self.answer_incoming_call(cx),
            "voice_decline_call" => self.decline_incoming_call(cx),
            "voice_toggle_compact_call_view" => self.toggle_compact_call_view(cx),
            "voice_toggle_camera" => self.toggle_voice_camera(cx),
            "voice_switch_channel" => self.switch_voice_channel(cx),
            "voice_disconnect" => self.leave_voice_channel(cx),
            "voice_push_to_talk" => self.trigger_voice_push_to_talk(cx),
            "voice_push_to_talk_priority" => self.trigger_voice_push_to_talk_priority(cx),
            "voice_push_to_mute" => self.trigger_voice_push_to_mute(cx),
            "voice_priority_vad" => self.trigger_voice_priority_vad(cx),
            "voice_toggle_vad" => self.toggle_voice_vad(cx),
            "chat_toggle_saved_media" => self.toggle_saved_media_shortcut(window, cx),
            "chat_send_voice_message" => self.start_voice_message(cx),
            "system_toggle_shortcuts_overlay" => self.toggle_shortcuts_overlay(window, cx),
            "system_toggle_downloads" => self.toggle_downloads_panel(cx),
            "system_open_theme_studio_popout" => self.open_theme_studio_popout(cx),
            "system_toggle_custom_css" => self.toggle_custom_css(cx),
            "misc_help" => self.open_help(window, cx),
            "misc_open_context_menu" => self.open_cursor_context_menu(window, cx),
            "dnd_start" => self.start_dnd(cx),
            "dnd_move_up" => self.move_dnd(-1, cx),
            "dnd_move_down" => self.move_dnd(1, cx),
            "dnd_drop" => self.drop_dnd(cx),
            "dnd_cancel" => self.cancel_dnd(cx),
            "message_reply" => self.trigger_cursor_message_action(MessageAction::Reply, window, cx),
            "message_reply_prev" => self.step_cursor_message_action(false, -1, window, cx),
            "message_reply_next" => self.step_cursor_message_action(false, 1, window, cx),
            "message_edit" => self.trigger_cursor_message_action(MessageAction::Edit, window, cx),
            "message_edit_prev" => self.step_cursor_message_action(true, -1, window, cx),
            "message_edit_next" => self.step_cursor_message_action(true, 1, window, cx),
            "message_react" => self.trigger_cursor_message_action(MessageAction::React, window, cx),
            "message_forward" => self.trigger_cursor_message_action(MessageAction::Forward, window, cx),
            "message_pin" => self.trigger_cursor_message_action(MessageAction::Pin, window, cx),
            "message_bookmark" => self.trigger_extended_cursor_message_action(MessageAction::Bookmark, window, cx),
            "message_toggle_embeds" => {
                self.trigger_extended_cursor_message_action(MessageAction::SuppressEmbeds, window, cx)
            }
            "message_copy_link" => self.trigger_extended_cursor_message_action(MessageAction::CopyLink, window, cx),
            "message_copy_id" => self.trigger_extended_cursor_message_action(MessageAction::CopyId, window, cx),
            "message_mark_unread" => self.trigger_cursor_message_action(MessageAction::MarkUnread, window, cx),
            "message_copy_text" => self.trigger_cursor_message_action(MessageAction::CopyText, window, cx),
            "message_speak" => self.trigger_cursor_message_action(MessageAction::Speak, window, cx),
            "message_focus_textarea" => self.focus_textarea_from_message_cursor(window, cx),
            _ => return false,
        }
        true
    }

    pub(crate) fn trigger_extended_cursor_message_action(
        &mut self,
        action: MessageAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.resolve_keyboard_message_target() else {
            return;
        };
        let allowed = match action {
            MessageAction::Bookmark | MessageAction::CopyLink | MessageAction::CopyId => target.sent,
            MessageAction::SuppressEmbeds => target.sent && target.can_suppress_embeds,
            _ => false,
        };
        if !allowed {
            return;
        }
        self.keyboard_message = Some(target.message_id);
        self.message_action(action, &target, window, cx);
        self.scroller.update(cx, |_, cx| cx.notify());
    }

    pub(crate) fn open_cursor_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.resolve_keyboard_message_target() else {
            return;
        };
        self.keyboard_message = Some(target.message_id);
        self.open_message_menu(target, window, cx);
    }

    pub(crate) fn toggle_compact_call_view(&mut self, cx: &mut Context<Self>) {
        if self.voice.channel_id.is_some() {
            self.voice_stage_open = !self.voice_stage_open;
            cx.notify();
        }
    }

    pub(crate) fn toggle_voice_vad(&mut self, cx: &mut Context<Self>) {
        let next = !self.prefs.data.voice_push_to_talk;
        self.prefs.set_voice_push_to_talk(next);
        self.sync_voice_audio_settings();
        self.sync_ptt_gate();
        cx.notify();
    }

    pub(crate) fn toggle_shortcuts_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            &self.overlay,
            Overlay::Settings(modal) if modal.active_tab == ui::settings::SettingsTab::Keybinds
        ) {
            self.close_overlay(window, cx);
        } else {
            self.open_settings(window, cx);
            self.select_settings_tab(ui::settings::SettingsTab::Keybinds, cx);
        }
    }

    pub(crate) fn toggle_saved_media_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_expression_tab(
            ui::emoji_picker::ExpressionTab::Media,
            Self::default_composer_anchor(window),
            window,
            cx,
        );
    }

    pub(crate) fn is_dnd_active(&self) -> bool {
        false
    }

    pub(crate) fn has_incoming_call(&self) -> bool {
        self.active_incoming_call.is_some()
    }

    pub(crate) fn start_dnd(&mut self, _cx: &mut Context<Self>) {
        // TODO(backlog): keyboard drag-and-drop mode is not implemented yet.
    }

    pub(crate) fn move_dnd(&mut self, _delta: i32, _cx: &mut Context<Self>) {
        // TODO(backlog): keyboard drag-and-drop move is not implemented yet.
    }

    pub(crate) fn drop_dnd(&mut self, _cx: &mut Context<Self>) {
        // TODO(backlog): keyboard drag-and-drop drop is not implemented yet.
    }

    pub(crate) fn cancel_dnd(&mut self, _cx: &mut Context<Self>) {
        // TODO(backlog): keyboard drag-and-drop cancel is not implemented yet.
    }

    pub(crate) fn answer_incoming_call(&mut self, cx: &mut Context<Self>) {
        if let Some(call) = &self.active_incoming_call {
            let channel_id = call.channel_id;
            self.accept_incoming_call(channel_id, cx);
        }
    }

    pub(crate) fn decline_incoming_call(&mut self, cx: &mut Context<Self>) {
        if let Some(call) = &self.active_incoming_call {
            let channel_id = call.channel_id;
            self.reject_incoming_call(channel_id, cx);
        }
    }

    pub(crate) fn toggle_soundboard(&mut self, _cx: &mut Context<Self>) {
        // TODO(backlog): soundboard popout is not implemented yet.
    }

    /// `voice_switch_channel` (official `defaultHandlers.ts`): connects to the voice channel that is
    /// currently open, leaving the previous call; anything other than a guild voice channel is ignored.
    pub(crate) fn switch_voice_channel(&mut self, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected_channel else { return };
        let is_guild_voice = self
            .backend
            .state()
            .channels
            .get(&channel_id)
            .is_some_and(|ch| ch.kind == fluxer_client_core::state::ChannelKind::GuildVoice);
        if is_guild_voice {
            self.join_voice_channel(channel_id, cx);
        }
    }

    /// Push-to-talk key down (also fires on key repeat): opens the mic gate while the key is held.
    /// The window-focus path; outside the window `global_ptt` reports the same key through
    /// `handle_global_ptt`.
    pub(crate) fn trigger_voice_push_to_talk(&mut self, _cx: &mut Context<Self>) {
        self.open_ptt_gate();
    }

    pub(crate) fn trigger_voice_push_to_talk_priority(&mut self, _cx: &mut Context<Self>) {
        // Priority speaker is a server permission; the key still acts as a normal push-to-talk hold.
        self.open_ptt_gate();
    }

    /// Mirrors the PTT preference and key state into the voice backend's mic gate.
    pub(crate) fn sync_ptt_gate(&mut self) {
        let bindings_changed = crate::global_ptt::configure(
            crate::global_ptt::bindings_from_prefs(&self.prefs.data),
            !self.prefs.data.voice_push_to_talk,
        );
        if !self.prefs.data.voice_push_to_talk || bindings_changed {
            self.ptt_held = false;
            self._ptt_release_task = None;
        }
        if self.prefs.data.voice_push_to_talk || bindings_changed {
            self.ptm_held = false;
            self.ptm_local_key = None;
        }
        if self.prefs.data.voice_push_to_talk {
            self.release_priority_vad();
        }
        self.update_voice_key_gate();
    }

    fn update_voice_key_gate(&self) {
        let gate = if self.prefs.data.voice_push_to_talk {
            Some(self.ptt_held)
        } else {
            self.ptm_held.then_some(false)
        };
        self.backend.set_voice_ptt_gate(gate);
        // Official: held push-to-mute is reported as `self_mute` and shown on the mic icon.
        self.backend.set_voice_push_to_mute(!self.prefs.data.voice_push_to_talk && self.ptm_held);
    }

    /// Starts draining key events from the system-wide hook (once).
    #[cfg(not(test))]
    pub(crate) fn start_global_ptt_listener(&mut self, cx: &mut Context<Self>) {
        use futures::StreamExt as _;
        if self._global_ptt_task.is_some() {
            return;
        }
        let mut events = crate::global_ptt::take_events();
        self._global_ptt_task = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |view, cx| view.handle_global_ptt(event, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Key transition reported by the system-wide hook while another window has focus.
    pub(crate) fn handle_global_ptt(&mut self, event: crate::global_ptt::PttEvent, cx: &mut Context<Self>) {
        match event {
            crate::global_ptt::PttEvent::Down => self.open_ptt_gate(),
            crate::global_ptt::PttEvent::Up => self.schedule_ptt_release(cx),
            crate::global_ptt::PttEvent::MuteDown => self.trigger_voice_push_to_mute(cx),
            crate::global_ptt::PttEvent::MuteUp => self.release_push_to_mute(),
        }
    }

    fn open_ptt_gate(&mut self) {
        if !self.prefs.data.voice_push_to_talk {
            return;
        }
        self.ptt_release_generation = self.ptt_release_generation.wrapping_add(1);
        self._ptt_release_task = None;
        if !self.ptt_held {
            self.ptt_held = true;
            self.update_voice_key_gate();
        }
    }

    /// Key release: closes the gate after the configured release delay unless the key is pressed again.
    pub(crate) fn handle_ptt_key_up(&mut self, keystroke: &gpui_kit::Keystroke, cx: &mut Context<Self>) {
        if !self.ptt_held && !self.ptm_held && !self.priority_vad_held {
            return;
        }
        let Some(key) = shortcuts::canonical_key_token(&keystroke.key) else {
            return;
        };
        if self.priority_vad_held && self.priority_vad_local_key.as_ref() == Some(&key) {
            self.release_priority_vad();
        }
        if !self.ptt_held && !self.ptm_held {
            return;
        }
        if self.ptm_held {
            if self.ptm_local_key.as_ref() == Some(&key) {
                self.release_push_to_mute();
            }
            return;
        }
        let is_hold_key = ["voice_push_to_talk", "voice_push_to_talk_priority"].iter().any(|action| {
            self.prefs.data.custom_keybinds.iter().any(|entry| {
                entry.enabled
                    && entry.action.as_deref() == Some(*action)
                    && shortcuts::combo_main_key(&entry.combo).is_some_and(|main| main == key)
            })
        });
        if !is_hold_key {
            return;
        }
        self.schedule_ptt_release(cx);
    }

    fn schedule_ptt_release(&mut self, cx: &mut Context<Self>) {
        if !self.ptt_held || !self.prefs.data.voice_push_to_talk {
            return;
        }
        let generation = self.ptt_release_generation;
        let delay = std::time::Duration::from_millis(u64::from(self.prefs.data.voice_ptt_release_delay_ms));
        self._ptt_release_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |view, cx| {
                if view.ptt_release_generation == generation && view.ptt_held {
                    view.ptt_held = false;
                    view.update_voice_key_gate();
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn trigger_voice_push_to_mute(&mut self, _cx: &mut Context<Self>) {
        if !self.prefs.data.voice_push_to_talk && !self.ptm_held {
            self.ptm_held = true;
            self.update_voice_key_gate();
        }
    }

    pub(crate) fn release_push_to_mute(&mut self) {
        if self.ptm_held {
            self.ptm_held = false;
            self.ptm_local_key = None;
            self.update_voice_key_gate();
        }
    }

    /// `voice_priority_vad` hold (official `HoldSources.priorityVadSources`): marks priority speaking
    /// while the key is down, only when voice activity (not push-to-talk) is in effect. The official
    /// client keeps this as local hold state (`prioritySpeakerHeld`) with no transport of its own, and
    /// priority itself is the server `PRIORITY_SPEAKER` permission, so nothing else is sent.
    pub(crate) fn trigger_voice_priority_vad(&mut self, _cx: &mut Context<Self>) {
        if !self.prefs.data.voice_push_to_talk {
            self.priority_vad_held = true;
        }
    }

    pub(crate) fn release_priority_vad(&mut self) {
        self.priority_vad_held = false;
        self.priority_vad_local_key = None;
    }

    pub(crate) fn start_voice_message(&mut self, cx: &mut Context<Self>) {
        self.open_voice_message_modal(cx);
    }

    pub(crate) fn open_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_external_url("https://help.fluxer.app", window, cx);
    }

    pub(crate) fn open_theme_studio_popout(&mut self, _cx: &mut Context<Self>) {
        // TODO(backlog): theme studio / quick CSS popout is not implemented yet.
    }

    pub(crate) fn toggle_custom_css(&mut self, _cx: &mut Context<Self>) {
        // TODO(backlog): custom CSS runtime toggle is not implemented yet.
    }

    pub(crate) fn toggle_downloads_panel(&mut self, cx: &mut Context<Self>) {
        self.downloads_panel_open = !self.downloads_panel_open;
        if self.downloads_panel_open {
            self.downloads.refresh_file_exists();
            self.user_area_popout_open = false;
            self.user_area_submenu = None;
            self.guild_header_popout_open = false;
            self.voice_popout = None;
        }
        cx.notify();
    }

    pub(crate) fn intercept_keystroke(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.voice_call_fullscreen
            && !self.overlay.is_open()
            && keystroke.key == "escape"
            && !keystroke.modifiers.control
            && !keystroke.modifiers.alt
            && !keystroke.modifiers.shift
            && !keystroke.modifiers.platform
        {
            self.set_voice_call_fullscreen(false, window, cx);
            return true;
        }
        if let Overlay::Settings(modal) = &self.overlay {
            if let Some(recording_id) = modal.keybinds_recording_id.clone() {
                if keystroke.key == "escape"
                    && !keystroke.modifiers.control
                    && !keystroke.modifiers.alt
                    && !keystroke.modifiers.shift
                    && !keystroke.modifiers.platform
                {
                    self.settings_cancel_record_keybind(cx);
                    return true;
                }
                if let Some(combo) = shortcuts::keystroke_to_combo(keystroke) {
                    self.settings_set_custom_keybind_combo(&recording_id, combo, cx);
                    self.settings_cancel_record_keybind(cx);
                }
                return true;
            }
        }

        if self.overlay.is_open() {
            return false;
        }
        // Markdown formatting shortcuts while composer has a text selection (Ctrl+B/I/U, Ctrl+Shift+S).
        // Requiring a non-empty selection avoids conflicting with Ctrl+U (member list) and Ctrl+I (inbox).
        if self.composer.read(cx).focus_handle(cx).is_focused(window)
            && !self.composer.read(cx).selected_range().is_empty()
            && (keystroke.modifiers.control || keystroke.modifiers.platform)
            && !keystroke.modifiers.alt
        {
            let marker = match (keystroke.key.as_str(), keystroke.modifiers.shift) {
                ("b" | "B", false) => Some("**"),
                ("i" | "I", false) => Some("*"),
                ("u" | "U", false) => Some("__"),
                ("s" | "S", true) => Some("~~"),
                _ => None,
            };
            if let Some(marker) = marker {
                crate::ui::composer_text::wrap_selection(&self.composer, marker, window, cx);
                cx.notify();
                return true;
            }
        }
        // Copy focused message(s) in keyboard nav mode when composer is unfocused (scenario 104).
        if self.keyboard_nav_active
            && !self.composer.read(cx).focus_handle(cx).is_focused(window)
            && (keystroke.modifiers.control || keystroke.modifiers.platform)
            && !keystroke.modifiers.alt
            && !keystroke.modifiers.shift
            && matches!(keystroke.key.as_str(), "c" | "C")
            && let Some(msg_id) = self.keyboard_message
        {
            let text = {
                let rows = self.rows.borrow();
                Self::format_messages_for_copy(&rows, msg_id, msg_id)
            };
            if !text.is_empty() {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                return true;
            }
        }
        // Keyboard mode message focus navigation (Up/Down without modifiers when not typing).
        if !keystroke.modifiers.control
            && !keystroke.modifiers.alt
            && !keystroke.modifiers.shift
            && !keystroke.modifiers.platform
            && matches!(keystroke.key.as_str(), "up" | "down")
            && self.keyboard_nav_active
            && self.selected_channel.is_some()
        {
            let delta = if keystroke.key == "up" { -1 } else { 1 };
            self.step_keyboard_message_focus(delta, window, cx);
            return true;
        }
        let Some(combo) = shortcuts::keystroke_to_combo(keystroke) else {
            return false;
        };
        let Some(action) = shortcuts::matching_custom_action(&self.prefs.data, &combo).map(str::to_owned) else {
            // Official desktop shell shortcut for NativeDownloads (`Ctrl+Shift+J`);
            // handled here when no custom keybind claims it, keeping `shortcuts.rs` rows intact.
            if combo == "ctrl-shift-j"
                && !self.overlay.is_open()
                && self.should_run_builtin_shortcut("system_toggle_downloads")
            {
                self.toggle_downloads_panel(cx);
                return true;
            }
            return false;
        };
        if action == "voice_push_to_mute" && !self.prefs.data.voice_push_to_talk && !self.ptm_held {
            self.ptm_local_key = shortcuts::canonical_key_token(&keystroke.key);
        }
        if action == "voice_priority_vad" && !self.priority_vad_held {
            self.priority_vad_local_key = shortcuts::canonical_key_token(&keystroke.key);
        }
        self.dispatch_keybind_action(&action, window, cx)
    }

    pub(crate) fn handle_sidebar_resize_key(
        &mut self,
        ev: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = if ev.keystroke.modifiers.shift { 48.0 } else { 12.0 };
        let next = match ev.keystroke.key.as_str() {
            "left" => Some((self.effective_sidebar_width() - step).clamp(SIDEBAR_WIDTH_MIN as f32, SIDEBAR_WIDTH_MAX as f32)),
            "right" => Some((self.effective_sidebar_width() + step).clamp(SIDEBAR_WIDTH_MIN as f32, SIDEBAR_WIDTH_MAX as f32)),
            "home" => Some(SIDEBAR_WIDTH_MIN as f32),
            "end" => Some(SIDEBAR_WIDTH_MAX as f32),
            "enter" | "backspace" | "delete" => Some(SIDEBAR_WIDTH_DEFAULT as f32),
            _ => None,
        };
        if let Some(next) = next {
            self.sidebar_width = next;
            self.prefs.set_sidebar_width(next.round() as u16);
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(crate) fn handle_voice_resize_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let max_h = self.max_voice_call_height(window);
        let min_h = VOICE_CALL_HEIGHT_MIN as f32;
        let step = if ev.keystroke.modifiers.shift { 48.0 } else { 16.0 };
        let cur = self.effective_voice_call_height(window);
        let next = match ev.keystroke.key.as_str() {
            "up" => Some((cur - step).clamp(min_h, max_h)),
            "down" => Some((cur + step).clamp(min_h, max_h)),
            "home" => Some(min_h),
            "end" => Some(max_h),
            "enter" | "backspace" | "delete" => Some(VOICE_CALL_HEIGHT_DEFAULT as f32),
            _ => None,
        };
        if let Some(next) = next {
            self.voice_call_height = next;
            self.prefs.set_voice_call_height(next.round() as u16);
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(crate) fn handle_emoji_resize_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (max_w, max_h) = self.max_emoji_picker_bounds(window);
        let min_h = EMOJI_PICKER_HEIGHT_MIN as f32;
        let step_w = if ev.keystroke.modifiers.shift { 96.0 } else { 48.0 };
        let step_h = if ev.keystroke.modifiers.shift { 48.0 } else { 16.0 };
        let next = match ev.keystroke.key.as_str() {
            "left" => Some((snap_emoji_picker_width(self.emoji_picker_width + step_w, max_w), self.emoji_picker_height.round() as u16)),
            "right" => Some((snap_emoji_picker_width(self.emoji_picker_width - step_w, max_w), self.emoji_picker_height.round() as u16)),
            "up" => Some((snap_emoji_picker_width(self.emoji_picker_width, max_w), (self.emoji_picker_height + step_h).clamp(min_h, max_h).round() as u16)),
            "down" => Some((snap_emoji_picker_width(self.emoji_picker_width, max_w), (self.emoji_picker_height - step_h).clamp(min_h, max_h).round() as u16)),
            "home" => Some((EMOJI_PICKER_WIDTH_MIN, EMOJI_PICKER_HEIGHT_MIN)),
            "enter" | "backspace" | "delete" => Some((EMOJI_PICKER_WIDTH_DEFAULT, EMOJI_PICKER_HEIGHT_DEFAULT)),
            _ => None,
        };
        if let Some((w, h)) = next {
            self.apply_emoji_picker_size(w, h, true, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }
}
