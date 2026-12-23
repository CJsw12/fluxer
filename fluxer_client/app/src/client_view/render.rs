//! Render helpers: overlay, main pane, composer and jump-to-present.

use super::*;

impl ClientView {
    /// Success toast: official `Toast.module.css` pill (1.5s minimum timeout, top centre).
    pub(crate) fn show_toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_toast_ext(text, false, None, 1500, cx);
    }

    /// Toast with a warning icon (a failed download); stays a little longer.
    pub(crate) fn show_error_toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_toast_ext(text, true, None, 5000, cx);
    }

    /// Success toast with a "Show in folder" action for the saved file.
    pub(crate) fn show_saved_toast(
        &mut self,
        text: impl Into<SharedString>,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_ext(text, false, Some(path), 6000, cx);
    }

    /// Toast that opens the backup codes held in `pending_backup_codes` (a security write finished
    /// after its dialog had been replaced).
    pub(crate) fn show_backup_codes_toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_toast_ext(text, false, None, 10_000, cx);
        self.toast_codes = true;
    }

    fn show_toast_ext(
        &mut self,
        text: impl Into<SharedString>,
        error: bool,
        reveal: Option<std::path::PathBuf>,
        millis: u64,
        cx: &mut Context<Self>,
    ) {
        self.toast = Some(text.into());
        self.toast_error = error;
        self.toast_reveal = reveal;
        self.toast_codes = false;
        self.toast_epoch = self.toast_epoch.wrapping_add(1);
        self.session_toast_scope = None;
        self._toast_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(millis)).await;
            let _ = this.update(cx, |view, cx| {
                view.toast = None;
                view.toast_reveal = None;
                view.toast_codes = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn render_incoming_call(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let call = self.active_incoming_call.as_ref()?;
        Some(ui::incoming_call::render(call, theme, cx))
    }

    pub(super) fn render_toast(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = self.toast.clone()?;
        let error = self.toast_error;
        let reveal = self.toast_reveal.clone();
        let show_codes = self.toast_codes && self.has_pending_backup_codes();
        Some(
            div()
                .absolute()
                .top(px(24.))
                .left(px(0.))
                .right(px(0.))
                .flex()
                .flex_row()
                .justify_center()
                .child(
                    div()
                        .id("toast")
                        .debug_selector(|| "toast".to_owned())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.))
                        .px(px(20.))
                        .py(px(12.))
                        .rounded(px(9999.))
                        .border_1()
                        .border_color(theme.background_modifier_accent)
                        .bg(theme.background)
                        .child(
                            gpui_kit::component::Icon::new(if error {
                                crate::icons::AppIcon::WarningCircle
                            } else {
                                crate::icons::AppIcon::Check
                            })
                            .with_size(px(20.))
                            .text_color(if error { theme.danger } else { theme.status_online }),
                        )
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .line_height(px(22.))
                                .text_color(theme.foreground)
                                .child(text),
                        )
                        .when_some(reveal, |d, path| {
                            d.child(
                                div()
                                    .id("toast-show-in-folder")
                                    .debug_selector(|| "toast-show-in-folder".to_owned())
                                    .cursor_pointer()
                                    .text_size(px(14.))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_link)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        crate::platform::reveal_in_folder(&path);
                                        view.toast = None;
                                        view.toast_reveal = None;
                                        cx.notify();
                                    }))
                                    .child(l10n::tr("Show in folder")),
                            )
                        })
                        .when(show_codes, |d| {
                            d.child(
                                div()
                                    .id("toast-view-backup-codes")
                                    .debug_selector(|| "toast-view-backup-codes".to_owned())
                                    .cursor_pointer()
                                    .text_size(px(14.))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_link)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.toast = None;
                                        view.toast_codes = false;
                                        view.settings_show_pending_backup_codes(window, cx);
                                    }))
                                    .child(l10n::tr("View backup codes")),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    fn render_jump_to_present(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let label = if self.loading_history { l10n::tr("Loading…") } else { l10n::tr("Jump to present") };
        div()
            .id("jump-to-present-bar")
            .debug_selector(|| "jump-to-present".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_4()
            .py_1()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background_secondary)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(l10n::tr("Viewing older messages")),
            )
            .child(
                div().debug_selector(|| "jump-to-present-btn".to_owned()).child(
                    Button::new("jump-to-present-btn")
                        .primary()
                        .small()
                        .label(label)
                        .on_click(cx.listener(|v, _, _, cx| v.jump_to_present(cx))),
                ),
            )
    }

    #[inline(never)]
    pub(super) fn render_overlay(&self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.render_overlay_of(&self.overlay, theme, window, cx)
    }

    /// The modal kept underneath a profile popout (`overlay_parent`).
    pub(super) fn render_parent_overlay(&self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let parent = self.overlay_parent.as_ref()?;
        self.render_overlay_of(parent, theme, window, cx)
    }

    fn render_overlay_of(&self, overlay: &Overlay, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        match overlay {
            Overlay::QuickSwitcher(sw) => Some(ui::quick_switcher::render(sw, theme, cx)),
            Overlay::EmojiPicker(picker) => {
                Some(ui::emoji_picker::render(self, picker, self.backend.media(), window.viewport_size(), theme, cx))
            }
            Overlay::ChannelPopout(pop) => {
                Some(ui::channel_popouts::render(self, pop, window.viewport_size(), theme, cx))
            }
            Overlay::Profile(pop) => Some(ui::profile_popout::render(pop, window.viewport_size().width, theme, cx)),
            Overlay::Settings(modal) => Some(ui::settings::render(self, modal, theme, cx)),
            Overlay::AccountSwitcher(modal) => Some(ui::account_switcher::render(self, modal, theme, cx)),
            Overlay::AddGuild(modal) => Some(ui::guild_modal::render_add(modal, theme, cx)),
            Overlay::CreateGuild(modal) => Some(ui::guild_modal::render_create(modal, theme, cx)),
            Overlay::JoinGuild(modal) => Some(ui::guild_modal::render_join(modal, theme, cx)),
            Overlay::LeaveGuild(modal) => Some(ui::guild_modal::render_leave(modal, theme, cx)),
            Overlay::CreateGroupDm(modal) => {
                let query = modal.filter_input.read(cx).value().to_string();
                Some(ui::group_dm::render_create_modal(modal, theme, cx, &query))
            }
            Overlay::LeaveGroupDm(modal) => Some(ui::group_dm::render_leave_modal(modal, theme, cx)),
            Overlay::MediaViewer(modal) => Some(ui::media_viewer::render(self, modal, theme, window, cx)),
            Overlay::SaveMedia(modal) => Some(ui::media_viewer::render_save_media(modal, theme, cx)),
            Overlay::LinkWarning(modal) => Some(ui::link_warning::render(modal, theme, cx)),
            Overlay::ErrorModal(modal) => Some(ui::error_modal::render(modal, theme, cx)),
            Overlay::CreateChannel(modal) => {
                Some(ui::channel_modal::render_create(modal, &self.backend.state(), theme, cx))
            }
            Overlay::EditChannel(modal) => Some(ui::channel_modal::render_edit(modal, theme, cx)),
            Overlay::MemberModeration(modal) => Some(ui::moderation_modal::render_action(modal, theme, cx)),
            Overlay::GuildBans(modal) => Some(ui::moderation_modal::render_bans(modal, theme, cx)),
            Overlay::GuildMembers(modal) => Some(ui::guild_members_modal::render(self, modal, theme, cx)),
            Overlay::GuildInvites(modal) => Some(ui::guild_invites_tab::render(self, modal, theme, cx)),
            Overlay::GuildAuditLog(modal) => Some(ui::guild_audit_log::render(self, modal, theme, cx)),
            Overlay::GuildWebhooks(modal) => Some(ui::guild_webhooks::render(self, modal, theme, cx)),
            Overlay::GuildExpressions(modal) => Some(ui::guild_emoji::render(self, modal, theme, cx)),
            Overlay::GuildOverview(modal) => Some(ui::guild_overview_tab::render(
                self,
                modal,
                theme,
                window.viewport_size().width,
                cx,
            )),
            Overlay::Access(modal) => Some(ui::access::render(self, modal, theme, cx)),
            Overlay::ForwardMessage(modal) => Some(ui::forward_modal::render(self, modal, theme, cx)),
            Overlay::CreateThread(modal) => Some(ui::create_thread_modal::render(modal, theme, cx)),
            Overlay::CustomStatus(modal) => Some(ui::custom_status_modal::render(self, modal, theme, cx)),
            Overlay::MessageHistory(modal) => Some(ui::message_history_modal::render(modal, theme, cx)),
            Overlay::EditAttachment(modal) => Some(ui::attachments::tray::render_edit(modal, theme, cx)),
            Overlay::InviteMembers(modal) => Some(ui::invite_modal::render(self, modal, theme, cx)),
            Overlay::GuildNotifications(modal) => {
                Some(ui::guild_settings_modals::render_notifications(self, modal, theme, cx))
            }
            Overlay::GuildPrivacy(modal) => Some(ui::guild_settings_modals::render_privacy(self, modal, theme, cx)),
            Overlay::GuildProfile(modal) => Some(ui::guild_settings_modals::render_profile(modal, theme, cx)),
            Overlay::DeleteMyGuildMessages(modal) => {
                Some(ui::guild_settings_modals::render_delete_messages(modal, theme, cx))
            }
            Overlay::PurgePersonalNotes(modal) => {
                Some(ui::guild_settings_modals::render_purge_personal_notes(modal, theme, cx))
            }
            Overlay::DiscoveryPreview(modal) => Some(ui::explore::render_preview_modal(self, modal, theme, cx)),
            Overlay::ScreenSharePicker(modal) => Some(ui::screen_share_modal::render(self, modal, theme, window, cx)),
            Overlay::AudioProcessing(modal) => Some(ui::voice_modals::render_audio_processing(self, modal, theme, cx)),
            Overlay::CameraPreview(modal) => Some(ui::voice_modals::render_camera_preview(self, modal, theme, cx)),
            Overlay::ImageCrop(modal) => Some(ui::image_crop::render(modal, theme, cx)),
            Overlay::ReactionsModal(modal) => Some(ui::reactions_modal::render(self, modal, theme, cx)),
            Overlay::ReportMessage(modal) => Some(ui::report_modal::render(self, modal, theme, cx)),
            Overlay::FavoriteName(modal) => Some(ui::favorites_list::render_name_modal(modal, theme, cx)),
            Overlay::AddFavoriteChannel(modal) => {
                Some(ui::favorites_list::render_add_channel_modal(self, modal, theme, cx))
            }
            Overlay::None => None,
        }
    }

    /// Join screen of a selected, not joined voice channel (kept out of line: debug stack depth).
    #[inline(never)]
    fn render_voice_join_pane(
        &mut self,
        voice_channel: Snowflake,
        composer: AnyElement,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(ui::voice_join::render(self, voice_channel, window, theme, cx))
            // Keep the composer mounted in a 0px hidden slot so shortcut contexts stay live.
            .child(div().h(px(0.)).overflow_hidden().child(composer))
            .into_any_element()
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_main_pane(
        &mut self,
        handle: gpui_kit::WeakEntity<Self>,
        composer: AnyElement,
        right_panel: &mut Option<AnyElement>,
        show_voice_stage: bool,
        show_explore: bool,
        show_friends: bool,
        split_height: f32,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if show_voice_stage {
            let split_chat = !self.voice_stage_expanded && !self.voice_call_fullscreen && self.selected_channel.is_some();
            if split_chat {
                let search_panel = if self.search.is_some() {
                    right_panel.take()
                } else {
                    let _ = right_panel.take();
                    None
                };
                div()
                    .debug_selector(|| "voice-stage-split-chat".to_owned())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    // OutlineFrame.module.css: the pane sits inside the 1px frame border.
                    .pt(px(1.))
                    .pb(px(1.))
                    .relative()
                    .group("attachment-drop-target")
                    .on_drop(cx.listener(|v, paths: &ExternalPaths, window, cx| v.drop_paths(paths.paths(), window, cx)))
                    .child(ui::header::render(self, theme, cx))
                    .child(ui::voice_stage::render(self, theme, split_height, f32::from(window.viewport_size().height), cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .when(
                                        !self.guild_unavailable
                                            && self.selected_channel.is_some()
                                            && self.unread_anchor.is_some(),
                                        |d| d.child(self.render_unread_bar(theme, cx)),
                                    )
                                    .child(ui::message_list::render(self, handle, theme))
                                    .when(self.has_more_after && self.selected_channel.is_some(), |d| {
                                        d.child(self.render_jump_to_present(theme, cx))
                                    })
                                    .child(composer),
                            )
                            .children(search_panel),
                    )
                    .child(self.attachment_drop_overlay(theme))
                    .into_any_element()
            } else {
                let _ = right_panel.take();
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(ui::voice_stage::render(self, theme, split_height, f32::from(window.viewport_size().height), cx))
                    // Keep composer mounted in a 0px hidden slot so shortcut contexts stay live.
                    .child(div().h(px(0.)).overflow_hidden().child(composer))
                    .into_any_element()
            }
        } else if let Some(voice_channel) = self.voice_join_preview.filter(|_| !show_explore) {
            let _ = right_panel.take();
            self.render_voice_join_pane(voice_channel, composer, window, theme, cx)
        } else if show_explore {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(ui::explore::render_page(self, theme, cx))
                // Keep the composer mounted in a 0px hidden slot so shortcut contexts stay live.
                .child(div().h(px(0.)).overflow_hidden().child(composer))
                .into_any_element()
        } else if show_friends {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(ui::friends::render(self, theme, cx))
                // Keep the composer mounted in a 0px hidden slot so the
                // `ClientView > Composer > Input` shortcut context stays live.
                .child(div().h(px(0.)).overflow_hidden().child(composer))
                .into_any_element()
        } else if self.favorites_selected && self.selected_channel.is_none() {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(ui::favorites_list::render_welcome(theme, cx))
                // Keep the composer mounted in a 0px hidden slot so the shortcut context stays live.
                .child(div().h(px(0.)).overflow_hidden().child(composer))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(theme.background_secondary_lighter)
                .flx("channel.channel-view.channel-view-scaffold.channel-grid")
                .relative()
                .group("attachment-drop-target")
                // Files dropped anywhere on the message pane go to the tray.
                .on_drop(cx.listener(|v, paths: &ExternalPaths, window, cx| v.drop_paths(paths.paths(), window, cx)))
                .child(
                    div()
                        .w_full()
                        .flx("channel.channel-view.channel-view-scaffold.div")
                        .child(
                            div()
                                .w_full()
                                .when(self.place == Place::Home, |d| {
                                    d.flx("channel.channel-view.dm-channel-view.voice-active-header-wrapper")
                                })
                                .child(ui::header::render(self, theme, cx))
                                .when(self.place == Place::Home, |d| {
                                    d.children(ui::incoming_call::render_dm_call_surface(self, theme, cx))
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flx("channel.channel-view.channel-view-scaffold.content-grid")
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .bg(theme.background_secondary_lighter)
                                .flx("channel.channel-view.channel-view-scaffold.chat-area-slot")
                                .flx("channel.channel-chat-layout.container")
                                .when(!self.guild_unavailable && self.selected_channel.is_some() && self.unread_anchor.is_some(), |d| {
                                    d.child(self.render_unread_bar(theme, cx))
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_h_0()
                                        .min_w_0()
                                        .flx("channel.channel-chat-layout.messages-area")
                                        .child(ui::message_list::render(self, handle, theme)),
                                )
                                .when(self.has_more_after && self.selected_channel.is_some(), |d| {
                                    d.child(self.render_jump_to_present(theme, cx))
                                })
                                .child(composer),
                        )
                        .children(right_panel.take()),
                )
                .child(self.attachment_drop_overlay(theme))
                .into_any_element()
        }
    }

    fn attachment_drop_overlay(&self, theme: &Theme) -> AnyElement {
        let channel = self.selected_channel.and_then(|id| {
            self.backend.state().channels.get(&id).and_then(|channel| channel.name.clone())
        }).unwrap_or_default();
        let can_upload = self.can_send && self.selected_channel
            .is_some_and(|id| self.backend.state().can_attach_files(id));
        let title = if can_upload && !channel.is_empty() {
            l10n::tr_args("Upload to {displayName}", &[("displayName", &channel)])
        } else if can_upload {
            l10n::tr("Upload")
        } else {
            l10n::tr("You do not have permission to attach files in this channel.")
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background.opacity(0.75))
            .opacity(0.)
            .group_drag_over::<ExternalPaths>("attachment-drop-target", |s| s.opacity(1.))
            .child(div()
                .p_6()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.brand)
                .bg(theme.background_secondary)
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(title))
            .into_any_element()
    }

    /// The composer with its mode bar (reply / edit), the typing row and
    /// the Esc / Up hooks.
    pub(super) fn render_composer(&mut self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (jump, mention, cancel) = (cx.weak_entity(), cx.weak_entity(), cx.weak_entity());
        let top_bar = ui::composer::mode_bar(
            self.composer_mode.mode(),
            theme,
            move |channel_id, message_id, _, cx| {
                let _ = jump.update(cx, |v, cx| v.jump_to_message(channel_id, message_id, cx));
            },
            move |_, cx| {
                let _ = mention.update(cx, |v, cx| {
                    v.composer_mode.toggle_mention();
                    cx.notify();
                });
            },
            move |window, cx| {
                let _ = cancel.update(cx, |v, cx| v.cancel_composer_mode(window, cx));
            },
        );
        let typing_row = ui::typing::typing_indicator(self.typing_text.clone(), theme);
        let keys = ComposerKeys {
            on_escape: Self::on_escape,
            on_up: Self::on_up,
            on_down: Self::on_down,
            on_accept: Self::on_accept,
            on_enter: Self::on_enter,
        };
        let popup = ui::autocomplete::render(self, theme, cx);
        // Official `focusRingEnabled={!inputSuppressed && showTextareaFocusRing}` (server-synced accessibility flag).
        let focus_ring = self.can_send
            && fluxer_client_core::rest::UserSettingsPatch::show_textarea_focus_ring(&self.backend.state().user_settings.raw)
            && self.composer.read(cx).focus_handle(cx).is_focused(window);
        ui::composer::render_with(self, theme, popup, top_bar, typing_row, keys, focus_ring, cx).into_any_element()
    }
}
