//! Notifications (toasts, sounds, window focus) and the attachment tray
//! (picker, drop, paste, send with files).

use crate::ui::alert_center::alert_margin_top;
use std::path::PathBuf;

use fluxer_client_core::state::Snowflake;
use gpui_kit::{ClipboardEntry, ClipboardItem, Context, PathPromptOptions, Window};

use super::ClientView;
use crate::backend::{Backend, ErrorModalKind, UploadFailure};
use crate::notify::{Notification, Notifier, Outcome, RelationshipNotification};
use crate::ui::attachments::{self, NewFile, PendingAttachment};
use crate::ui::composer::ComposerMode;
use crate::ui::l10n;

impl ClientView {
    /// The OS toaster and sound player; silent in tests.
    pub(super) fn system_notifier(backend: &Backend) -> Notifier {
        #[cfg(not(test))]
        {
            use crate::notify::os::{OsToaster, RodioPlayer};
            Notifier::new(Box::new(OsToaster::new(backend.event_sender())), Box::new(RodioPlayer::default()))
        }
        #[cfg(test)]
        {
            let _ = backend;
            Notifier::new(Box::new(crate::notify::Silent), Box::new(crate::notify::Silent))
        }
    }

    pub(super) fn window_activation_changed(&mut self, active: bool, cx: &mut Context<Self>) {
        let active = self.probe.focus_override.unwrap_or(active);
        if active != self.window_active {
            self.window_active = active;
            self.sync_media_playback(cx);
            self.backend.notify_focus().set_focused(active);
            if !active {
                self.last_deactivated_at = Some(std::time::Instant::now());
                // Keybinds may have changed while the window had focus; refresh the global hook's copy.
                self.sync_ptt_gate();
            } else {
                self.on_foreground_return();
            }
            cx.notify();
        }
    }

    /// A message raised a notification on the gateway side.
    pub(super) fn notify(&mut self, notification: &Notification, cx: &mut Context<Self>) {
        let outcome = self.notifier.handle(notification);
        self.probe.record_notification(notification, outcome, self.window_active);
        // `flashFrame` while unfocused, like the desktop client.
        if outcome == Outcome::Toast && !self.window_active {
            let handle = self.window_handle;
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.request_attention());
            });
        }
    }

    /// A relationship event (`RELATIONSHIP_ADD`) raised a friend request or acceptance toast.
    pub(super) fn notify_relationship(&mut self, notification: &RelationshipNotification, cx: &mut Context<Self>) {
        let outcome = self.notifier.handle_relationship(notification);
        if outcome == Outcome::Toast && !self.window_active {
            let handle = self.window_handle;
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.request_attention());
            });
        }
    }

    /// A friend request / friend accepted toast was clicked: bring the window forward and open Friends.
    pub(super) fn relationship_notification_clicked(&mut self, open_pending: bool, cx: &mut Context<Self>) {
        let handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
        self.select_place(crate::view_model::Place::Home, cx);
        if open_pending {
            self.set_friends_tab(crate::ui::friends::FriendsTab::Pending, cx);
        }
    }

    /// A toast was clicked: bring the window forward, open its channel and jump to the message.
    pub(super) fn notification_clicked(
        &mut self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        message_id: Snowflake,
        cx: &mut Context<Self>,
    ) {
        let handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
        if self.backend.state().channels.contains_key(&channel_id) {
            self.jump_to_channel_message(guild_id, channel_id, message_id, cx);
        }
    }

    /// Toasts and sounds on/off for this session and saved prefs. The official channel header
    /// only carries the per-channel mute bell, so the app reaches this via tray/settings
    /// (`settings_set_notifications`); this flip helper remains for tests.
    #[cfg(test)]
    pub(crate) fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        self.notifier.enabled = !self.notifier.enabled;
        self.prefs.set_notifications(self.notifier.enabled);
        cx.notify();
    }

    pub(crate) fn selected_channel_muted(&self) -> bool {
        self.channels
            .iter()
            .find(|c| Some(c.id) == self.selected_channel)
            .is_some_and(|c| c.muted)
    }

    /// Toggles per-channel mute for the selected channel or DM and persists
    /// the override via `PATCH /users/@me/guilds/{g|@me}/settings`.
    pub(crate) fn toggle_channel_mute(&mut self, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected_channel else { return };
        let now_ms = i64::try_from(crate::accounts::now_ms()).unwrap_or(i64::MAX);
        let (guild_id, next_muted) = {
            let state = self.backend.state();
            let guild_id = state.channels.get(&channel_id).and_then(|c| c.guild_id);
            (guild_id, !state.is_channel_muted(guild_id, channel_id, now_ms))
        };
        self.backend.set_channel_muted(guild_id, channel_id, next_muted);
        self.refresh(cx);
    }

    /// Sets per-channel `message_notifications` (`0` = All messages, `1` = Only mentions,
    /// `2` = Nothing, `3` = Community default) via `PATCH /users/@me/guilds/{g|@me}/settings`.
    pub(crate) fn set_channel_notification_level(
        &mut self,
        channel_id: Snowflake,
        level: u8,
        cx: &mut Context<Self>,
    ) {
        let guild_id = self.backend.state().channels.get(&channel_id).and_then(|c| c.guild_id);
        self.backend.set_channel_notification_level(guild_id, channel_id, level);
        self.refresh(cx);
    }

    /// Queues files for the open channel; an error replaces the error line.
    /// Without ATTACH_FILES nothing is queued (`UploadManager.tsx`'s
    /// permission modal), so a send cannot fail with 403 after the tray
    /// was emptied.
    pub(crate) fn add_files(&mut self, files: Vec<NewFile>, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected_channel.filter(|_| self.can_send) else { return };
        if files.is_empty() {
            return;
        }
        if !self.backend.state().can_attach_files(channel_id) {
            self.error =
                Some(l10n::tr("You do not have permission to attach files in this channel.").into());
            cx.notify();
            return;
        }
        self.attachments.max_file_size = self.backend.max_attachment_file_size(channel_id);
        match self.attachments.add(channel_id, files) {
            Ok(()) => self.error = None,
            Err(err) => self.report_attach_error(&err, cx),
        }
        cx.notify();
    }

    /// Count and size rejections open the official modals (`TooManyAttachmentsModal`,
    /// `FileSizeTooLargeModal`); a read failure stays an error line.
    pub(crate) fn report_attach_error(&mut self, err: &attachments::AttachError, cx: &mut Context<Self>) {
        use attachments::AttachError;
        let kind = match err {
            AttachError::TooMany { max } => ErrorModalKind::TooManyAttachments { max: *max },
            AttachError::TooLarge { limit, count, .. } => {
                ErrorModalKind::FileSizeTooLarge { limit: *limit, files: Some(*count) }
            }
            AttachError::Unreadable { .. } => {
                self.error = Some(err.to_string().into());
                return;
            }
        };
        self.error = None;
        self.open_error_modal(kind, cx);
    }

    /// Dropped or picked paths.
    pub(crate) fn add_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        match attachments::files_from_paths(paths) {
            Ok(files) => self.add_files(files, cx),
            Err(err) => {
                self.report_attach_error(&err, cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::WindowExt as _;
        let Some(channel_id) = self.selected_channel else { return };
        if !self.can_send || !self.backend.state().can_attach_files(channel_id) {
            window.open_alert_dialog(cx, |alert, window, _| {
                let desc = l10n::tr("You do not have permission to attach files in this channel.");
                alert.margin_top(alert_margin_top(window, &desc, 0.0))
                    .title(l10n::tr("Upload"))
                    .description(desc)
            });
            return;
        }
        let direct = window.modifiers().shift
            && self.backend.state().channel_slowmode_seconds(channel_id) == 0
            && self.attachments.files(channel_id).is_empty()
            && self.composer.read(cx).value().is_empty();
        self.add_paths(paths, cx);
        if let Some(error) = self.error.take() {
            window.open_alert_dialog(cx, move |alert, window, _| {
                alert.margin_top(alert_margin_top(window, &error, 0.0)).title(l10n::tr("Upload")).description(error.clone())
            });
        } else if direct && !self.attachments.files(channel_id).is_empty() {
            self.submit(window, cx);
        }
    }

    /// The X on a pending message's upload card (`MessageUploadProgress`): cancels that whole message.
    pub(crate) fn cancel_message_upload(&mut self, nonce: Snowflake, cx: &mut Context<Self>) {
        self.backend.cancel_upload(nonce);
        cx.notify();
    }

    /// The composer's + button: the system file picker.
    pub(crate) fn pick_files(&mut self, cx: &mut Context<Self>) {
        if self.selected_channel.is_none() || !self.can_send {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(l10n::tr("Upload").into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    tracing::warn!(%err, "file picker failed");
                    return;
                }
            };
            let _ = this.update(cx, |view, cx| view.add_paths(&paths, cx));
        })
        .detach();
    }

    /// Paste into the composer (`useChannelComposerPaste`): files and
    /// images go to the tray; text over the message length becomes
    /// `message.txt`. True when the paste was taken (the input skips it).
    pub(crate) fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let Some(channel_id) = self.selected_channel.filter(|_| self.can_send) else { return false };
        self.attachments.max_file_size = self.backend.max_attachment_file_size(channel_id);
        let mut files = Vec::new();
        let mut paths = Vec::new();
        self.attachments.begin_paste();
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(p) => paths.extend(p.paths().iter().cloned()),
                ClipboardEntry::Image(image) => match self.attachments.pasted_image(image) {
                    Ok(file) => files.extend(file),
                    Err(err) => {
                        self.report_attach_error(&err, cx);
                        cx.notify();
                        return true;
                    }
                },
                ClipboardEntry::String(_) => {}
            }
        }
        if !paths.is_empty() {
            match attachments::files_from_paths(&paths) {
                Ok(from_paths) => files.extend(from_paths),
                Err(err) => {
                    self.report_attach_error(&err, cx);
                    cx.notify();
                    return true;
                }
            }
        }
        if !files.is_empty() {
            self.add_files(files, cx);
            return true;
        }
        match item.text() {
            Some(text) if attachments::is_long_text(&text) => {
                self.add_files(vec![attachments::text_file(&text)], cx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn remove_attachment(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(channel_id) = self.selected_channel
            && self.attachments.remove(channel_id, id)
        {
            cx.notify();
        }
    }

    pub(crate) fn toggle_attachment_spoiler(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(channel_id) = self.selected_channel
            && self.attachments.toggle_spoiler(channel_id, id)
        {
            cx.notify();
        }
    }

    /// Enter with queued files: text (may be empty) plus the files, as a
    /// reply when replying.
    pub(super) fn submit_with_files(
        &mut self,
        channel_id: Snowflake,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = text.trim().to_owned();
        if attachments::is_long_text(&content) {
            self.error = Some(l10n::tr("Message is too long").into());
            cx.notify();
            return;
        }
        let reply = match self.composer_mode.mode() {
            ComposerMode::Replying(target) => Some((target.message_id, target.mention)),
            _ => None,
        };
        let max = self.attachments.max_count;
        if self.attachments.files(channel_id).len() > max {
            self.report_attach_error(&attachments::AttachError::TooMany { max }, cx);
            cx.notify();
            return;
        }
        let (signed_in, can_attach) = {
            let state = self.backend.state();
            (state.current_user_id().is_some(), state.can_attach_files(channel_id))
        };
        if !signed_in {
            self.not_ready(cx);
            return;
        }
        if !can_attach {
            self.error = Some(l10n::tr("You do not have permission to attach files in this channel.").into());
            cx.notify();
            return;
        }
        let pending = self.attachments.take(channel_id);
        let files = pending.iter().map(PendingAttachment::upload_file).collect();
        let max_size = self.backend.max_attachment_file_size(channel_id);
        match self.backend.send_with_files(channel_id, content, files, reply, max_size) {
            Some(nonce) => {
                // Kept until the upload ends: a failed one puts them back.
                self.sent_files.insert(nonce, (channel_id, pending));
                if reply.is_some() {
                    self.composer_mode.channel_changed();
                }
                self.after_send(window, cx);
            }
            None => {
                self.attachments.restore(channel_id, pending);
                self.not_ready(cx);
            }
        }
    }

    /// Returns failed files to the original channel even after a window reset.
    pub(super) fn upload_ended(&mut self, nonce: Snowflake, error: Option<UploadFailure>, cx: &mut Context<Self>) {
        self.uploads.remove(&nonce);
        let Some((channel_id, files)) = self.sent_files.remove(&nonce) else { return };
        let Some(error) = error else { return };
        // `MessageUploadProgress` cancel: the message and its files are discarded without any notice.
        if error.cancelled {
            return;
        }
        let (confirmed, channel_retained) = {
            let state = self.backend.state();
            (
                state.current_user_id().is_some_and(|user| {
                    state.messages.has_confirmed_nonce(channel_id, user, nonce)
                }),
                state.channels.contains_key(&channel_id) || state.is_unavailable_channel(channel_id),
            )
        };
        if confirmed {
            return;
        }
        if channel_retained {
            self.attachments.restore_failed(channel_id, files);
        }
        let title = if error.uncertain {
            l10n::tr("The message may have been sent. Check the channel before retrying.")
        } else {
            l10n::tr("Failed to send message.")
        };
        self.error = Some(format!("{title} {}", error.message).into());
        // `MessageQueue`: a 413 is `FileSizeTooLargeModal`; any other failure (including a dropped connection)
        // is `MessageSendFailedModal(hasAttachments)`.
        let kind = match error.too_large_limit {
            Some(limit) => ErrorModalKind::FileSizeTooLarge { limit, files: None },
            None => ErrorModalKind::SendFailed { attachments: true },
        };
        self.open_error_modal(kind, cx);
    }
}
