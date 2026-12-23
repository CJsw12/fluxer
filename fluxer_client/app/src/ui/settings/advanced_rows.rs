//! Row table of the official Advanced tab (`getAdvancedSettingItems` / `AdvancedSettingsCategories.ts`).
//!
//! The official page groups every `audience: 'advanced'` setting by its first matching category tag
//! (account → privacy → appearance → accessibility → chat → media → voice → notifications → desktop →
//! developer) and sorts each group by label (`localeCompare`), so the order below is the rendered order.
//! Rows whose `isVisible` is false in the desktop shell are kept with `visible: false`.
//!
//! Rows stay display-only with a unique no-op handler and a `TODO(backlog)` until their stores exist (F3-2 for the
//! `synced_preferences` / user-settings PATCH rows, F3-3 for the desktop shell rows, F3-4 for the Configure modals, which show defaults only).

use super::*;

pub(super) type Toggle = fn(&mut ClientView, bool, &mut Window, &mut Context<ClientView>);

pub(super) struct GroupItem {
    pub id: &'static str,
    pub label: &'static str,
    pub checked: bool,
    /// Greyed switch that ignores input (`SwitchGroupItem disabled`).
    pub disabled: bool,
    pub on_toggle: Toggle,
}

pub(super) struct SelectOption {
    pub label: String,
    pub selected: bool,
    pub disabled: bool,
}

pub(super) enum AdvControl {
    /// Compact 44×24 switch; the title area toggles it too (`COMPACT_SWITCH_CONTROL_ITEM_IDS`).
    Switch { checked: bool, on_toggle: Toggle },
    /// Full-width `SwitchGroup` below the title (`FULL_WIDTH_CONTROL_ITEM_IDS`).
    SwitchGroup(Vec<GroupItem>),
    /// Compact secondary "Configure" button; opens its own `AdvancedModalKind` modal.
    Configure { flx: &'static str, kind: AdvancedModalKind },
    /// Compact combobox (`Combobox density="compact"`) showing the current value; the popup lists `options`.
    Select {
        flx: &'static str,
        options: Vec<SelectOption>,
        store: Option<super::advanced_modals::ChoiceStore>,
    },
}

pub(super) struct AdvRow {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub experimental: bool,
    pub visible: bool,
    pub control: AdvControl,
}

impl AdvRow {
    fn new(id: &'static str, label: &'static str, description: &'static str, control: AdvControl) -> Self {
        Self {
            id,
            label,
            description,
            experimental: false,
            visible: true,
            control,
        }
    }

    fn switch(
        id: &'static str,
        label: &'static str,
        description: &'static str,
        checked: bool,
        on_toggle: Toggle,
    ) -> Self {
        Self::new(id, label, description, AdvControl::Switch { checked, on_toggle })
    }

    fn configure(
        id: &'static str,
        label: &'static str,
        description: &'static str,
        flx: &'static str,
        kind: AdvancedModalKind,
    ) -> Self {
        Self::new(id, label, description, AdvControl::Configure { flx, kind })
    }

    fn experimental(mut self) -> Self {
        self.experimental = true;
        self
    }

    fn hidden(mut self) -> Self {
        self.visible = false;
        self
    }
}

pub(super) struct AdvSection {
    /// `SettingsTab::Advanced.sections()` id (`advanced-settings-<category>`).
    pub id: &'static str,
    pub title: &'static str,
    pub rows: Vec<AdvRow>,
}

/// The codec `Automatic` resolves to without a hardware encoder or opt-in (`rankAutomaticScreenShareCodecs`).
const AUTOMATIC_CODEC: &str = "H.264";

/// Options of the Screen share codec combobox: `auto`, then `av1`, `h265`, `h264`, `vp9`, `vp8`; AV1 and
/// H.265 stay disabled while their opt-in switches are off.
fn codec_options(prefs: &crate::prefs::PrefsStore) -> (Vec<SelectOption>, super::advanced_modals::ChoiceStore) {
    let av1_opt_in = prefs.data.screen_share_av1_opt_in;
    let hevc_opt_in = prefs.data.screen_share_hevc_opt_in;
    let stored = prefs.advanced_choice("voice-video-screen-share-codec", "auto");
    let current = match stored {
        "av1" if !av1_opt_in => "auto",
        "h265" if !hevc_opt_in => "auto",
        other => other,
    };
    let entries = [
        ("auto", format!("Automatic ({AUTOMATIC_CODEC})"), false),
        (
            "av1",
            if av1_opt_in { "AV1".to_owned() } else { "AV1 (requires opt-in)".to_owned() },
            !av1_opt_in,
        ),
        (
            "h265",
            if hevc_opt_in { "H.265".to_owned() } else { "H.265 (requires opt-in)".to_owned() },
            !hevc_opt_in,
        ),
        ("h264", "H.264".to_owned(), false),
        ("vp9", "VP9".to_owned(), false),
        ("vp8", "VP8".to_owned(), false),
    ];
    let values = entries.iter().map(|(v, _, _)| *v).collect();
    let options = entries
        .into_iter()
        .map(|(value, label, disabled)| SelectOption {
            label: l10n::tr(&label),
            selected: value == current,
            disabled,
        })
        .collect();
    (
        options,
        super::advanced_modals::ChoiceStore { values, default: "auto" },
    )
}

/// The nine official sections in render order. `view` supplies the few values that already exist in `prefs`.
pub(super) fn advanced_sections(view: &ClientView) -> Vec<AdvSection> {
    let prefs = &view.prefs.data;
    let state = view.backend.state();
    let scroll_on_send = fluxer_client_core::rest::UserSettingsPatch::scroll_on_send(&state.user_settings.raw);
    let auto_send_gifs = fluxer_client_core::rest::UserSettingsPatch::auto_send_klipy_gifs(&state.user_settings.raw);
    let show_favorites = fluxer_client_core::rest::UserSettingsPatch::show_favorites(&state.user_settings.raw);
    let sanitize_urls = fluxer_client_core::rest::UserSettingsPatch::sanitize_urls(&state.user_settings.raw);
    let convert_emoticons = fluxer_client_core::rest::UserSettingsPatch::convert_emoticons(&state.user_settings.raw);
    let save_gif_favorites =
        fluxer_client_core::rest::UserSettingsPatch::favorite_gifs_save_as_saved_media(&state.user_settings.raw);
    let developer_mode = state.user_settings.developer_mode();
    let default_hide_muted_channels = state.user_settings.default_hide_muted_channels();
    let hide_keyboard_hints = fluxer_client_core::rest::UserSettingsPatch::hide_keyboard_hints(&state.user_settings.raw);
    let enable_text_selection = fluxer_client_core::rest::UserSettingsPatch::enable_text_selection(&state.user_settings.raw);
    let stay_interactive_unfocused = fluxer_client_core::rest::UserSettingsPatch::stay_interactive_when_unfocused(&state.user_settings.raw);
    let voice_join_double_click =
        fluxer_client_core::rest::UserSettingsPatch::voice_channel_join_requires_double_click(&state.user_settings.raw);
    let voice_join_confirm =
        fluxer_client_core::rest::UserSettingsPatch::confirm_before_joining_voice_channels(&state.user_settings.raw);
    let unread_customization = state.current_user_id()
        .is_some_and(|id| prefs.unread_badge_customization_accounts.contains(&id));
    drop(state);
    let trust_all = crate::trusted_domains::is_trust_all(&view.effective_trusted_domains());
    vec![
        AdvSection {
            id: "advanced-settings-privacy",
            title: "Privacy",
            rows: vec![
                AdvRow::new(
                    "voice-video-screen-share-preview-behavior",
                    "Screen share preview behavior",
                    "Preview, popout, and stream thumbnail behavior",
                    AdvControl::SwitchGroup(vec![
                        GroupItem {
                            id: "advanced-pause-screen-share-preview",
                            label: "Pause my screen share preview in the background",
                            checked: prefs.pause_own_screen_share_preview_on_unfocus,
                            disabled: false,
                            on_toggle: |view, checked, _, cx| {
                                view.prefs.set_pause_own_screen_share_preview_on_unfocus(checked);
                                cx.notify();
                            },
                        },
                        GroupItem {
                            id: "advanced-disable-screen-share-popout",
                            label: "Disable picture-in-picture popout for screen shares",
                            checked: prefs.disable_screen_share_pip_popout,
                            disabled: false,
                            on_toggle: |view, checked, _, cx| {
                                view.prefs.set_disable_screen_share_pip_popout(checked);
                                view.voice_screen_share_pip_enabled = !checked;
                                cx.notify();
                            },
                        },
                        GroupItem {
                            id: "advanced-hide-stream-preview-thumbnail",
                            label: "Hide my stream preview thumbnail",
                            checked: prefs.disable_stream_previews,
                            disabled: false,
                            on_toggle: |view, checked, _, cx| {
                                view.prefs.set_disable_stream_previews(checked);
                                cx.notify();
                            },
                        },
                    ]),
                ),
                // Persisted in `synced_preferences` (`SyncedPreferences.sanitize_urls`, default off).
                AdvRow::switch(
                    "chat-settings-strip-tracking",
                    "Strip tracking parameters from URLs",
                    "Automatically remove tracking parameters from URLs in messages you send",
                    sanitize_urls,
                    |view, checked, _, cx| {
                        patch_synced_flag(view, checked, fluxer_client_core::rest::UserSettingsPatch::with_sanitize_urls, cx)
                    },
                ),
                AdvRow::switch(
                    "chat-settings-trust-domains",
                    "Trust all external links",
                    "Skip the external link warning for all domains",
                    trust_all,
                    |view, checked, window, cx| {
                        view.settings_confirm_trust_all_domains(checked, window, cx);
                    },
                ),
                // TODO(backlog): Stored locally only. This client sends files with the message in one multipart
                // request, so there is no pre-upload step for the setting to switch on yet.
                AdvRow::switch(
                    "chat-settings-preupload-attachments",
                    "Upload attachments before sending",
                    "Start uploading attachments as soon as they are added to the message input",
                    prefs.preupload_attachments,
                    |view, checked, _, cx| {
                        view.prefs.set_preupload_attachments(checked);
                        cx.notify();
                    },
                ),
            ],
        },
        AdvSection {
            id: "advanced-settings-appearance",
            title: "Appearance",
            rows: vec![
                AdvRow::switch(
                    "appearance-enable-favorites",
                    "Enable favorites",
                    "Show favorites throughout the app",
                    show_favorites,
                    |view, checked, _, cx| view.settings_show_favorites(checked, cx),
                ),
                // TODO(backlog): Neko is not implemented; persist `accessibility.keepNekoStill` with it (F3-2).
                AdvRow::switch(
                    "appearance-keep-neko-still",
                    "Keep Neko still",
                    "Stop Neko from chasing your cursor while keeping it draggable and interactive.",
                    false,
                    |_, _, _, _| {},
                ),
                // Persisted (inverted `accessibility.hideKeyboardHints`); tooltip key caps and message
                // context menu keybind badges follow it (`rail_tooltip::set_hide_keyboard_hints`, `channel_popouts.rs`).
                AdvRow::switch(
                    "appearance-hide-keyboard-hints",
                    "Keyboard hints",
                    "Keybind hints in tooltips",
                    !hide_keyboard_hints,
                    |view, checked, _, cx| patch_synced_flag(view, !checked, fluxer_client_core::rest::UserSettingsPatch::with_hide_keyboard_hints, cx),
                ),
                // Hidden in the desktop shell: `!Platform.isElectron && !Platform.isPWA`.
                // TODO(backlog): Persist `hiddenGuildButtons.downloadButton` if the row ever becomes visible.
                AdvRow::switch(
                    "appearance-show-download-button",
                    "Show download button",
                    "Download app button in the sidebar",
                    true,
                    |_, _, _, _| {},
                )
                .hidden(),
                // Hidden in the desktop shell: `Routes.help() == null`.
                // TODO(backlog): Persist `hiddenGuildButtons.helpButton` if the row ever becomes visible.
                AdvRow::switch(
                    "appearance-show-help-center-button",
                    "Show help center button",
                    "Help center button in the sidebar",
                    true,
                    |_, _, _, _| {},
                )
                .hidden(),
                // TODO(backlog): Neko is not implemented; persist `accessibility.showNeko` with it (F3-2).
                AdvRow::switch(
                    "appearance-show-neko",
                    "Show Neko",
                    "Neko cat that chases your cursor",
                    false,
                    |_, _, _, _| {},
                ),
                // Hidden unless premium features are shown (`shouldShowPremiumFeatures()`).
                // TODO(backlog): Persist `HiddenPlutoniumButton.hidden` if the row ever becomes visible.
                AdvRow::switch(
                    "appearance-show-plutonium-button",
                    "Show Plutonium button",
                    "Plutonium button in the direct messages list",
                    true,
                    |_, _, _, _| {},
                )
                .hidden(),
                // TODO(backlog): Persist `WindowsFont.useFluxerSans` and apply the bundled font.
                AdvRow::switch(
                    "advanced-windows-fluxer-sans",
                    "Use Fluxer Sans on Windows",
                    "Show text in Fluxer Sans, the previous default font, instead of the Windows system font",
                    false,
                    |_, _, _, _| {},
                ),
                // TODO(backlog): The GPUI shell draws its own title bar; define the native title bar policy and
                // restart prompt (F3-3, desktop shell).
                AdvRow::switch(
                    "advanced-native-title-bar",
                    "Use native title bar",
                    "Use the operating system's window chrome",
                    false,
                    |_, _, _, _| {},
                ),
                AdvRow::new(
                    "appearance-voice-channel-join-behavior",
                    "Voice channel join behavior",
                    "Confirmation or double-click for community voice joins",
                    AdvControl::SwitchGroup(vec![
                        GroupItem {
                            id: "advanced-voice-join-double-click",
                            label: "Require double-click to join voice channels",
                            checked: voice_join_double_click,
                            disabled: false,
                            on_toggle: |view, checked, _, cx| {
                                if view.backend.state().current_user_id().is_none() {
                                    return;
                                }
                                view.backend.update_synced_preferences(move |raw| {
                                    fluxer_client_core::rest::UserSettingsPatch::with_voice_channel_join_requires_double_click(
                                        raw, checked,
                                    )
                                });
                                cx.notify();
                            },
                        },
                        // Official: shown off and disabled while double-click is required.
                        GroupItem {
                            id: "advanced-voice-join-confirm",
                            label: "Confirm before joining voice channels",
                            checked: voice_join_confirm && !voice_join_double_click,
                            disabled: voice_join_double_click,
                            on_toggle: |view, checked, _, cx| {
                                if view.backend.state().current_user_id().is_none() {
                                    return;
                                }
                                view.backend.update_synced_preferences(move |raw| {
                                    fluxer_client_core::rest::UserSettingsPatch::with_confirm_before_joining_voice_channels(
                                        raw, checked,
                                    )
                                });
                                cx.notify();
                            },
                        },
                    ]),
                ),
            ],
        },
        AdvSection {
            id: "advanced-settings-accessibility",
            title: "Accessibility",
            rows: vec![
                // TODO(backlog): Persisted (`accessibility.enableTextSelection`). The official app keeps message bodies selectable in both states (measured computed `user-select: text` on `.markup`), and the GPUI shell only has selectable message text, so there is nothing else to gate until other UI text becomes selectable.
                AdvRow::switch(
                    "accessibility-text-selection",
                    "Enable text selection",
                    "Allow selecting text in the app",
                    enable_text_selection,
                    |view, checked, _, cx| patch_synced_flag(view, checked, fluxer_client_core::rest::UserSettingsPatch::with_enable_text_selection, cx),
                ),
                // Saved in `advanced_flags` (default off). TODO(backlog): video scrubber preview frames are
                // not rendered yet (F3-2).
                AdvRow::switch(
                    "accessibility-video-seek-thumbnails",
                    "Enable video seek thumbnails",
                    "Thumbnail or live frame while scrubbing video",
                    view.prefs.advanced_flag("accessibility-video-seek-thumbnails", false),
                    |view, checked, _, cx| {
                        view.prefs.set_advanced_flag("accessibility-video-seek-thumbnails", checked, false);
                        cx.notify();
                    },
                ),
                // Saved in `advanced_flags` (default on); gates `smooth_wheel` in scrolling lists live.
                AdvRow::switch(
                    "accessibility-smooth-scrolling",
                    "Smooth scrolling",
                    "Control native smooth wheel and keyboard scrolling in the desktop app",
                    view.prefs.advanced_flag("accessibility-smooth-scrolling", true),
                    |view, checked, _, cx| {
                        view.prefs.set_advanced_flag("accessibility-smooth-scrolling", checked, true);
                        cx.notify();
                    },
                ),
                // Persisted (`accessibility.stayInteractiveWhenUnfocused`); keeps GIF/emoji/sticker animation running in an inactive window (`sync_media_playback`).
                AdvRow::switch(
                    "accessibility-stay-interactive-unfocused",
                    "Stay fully interactive when unfocused",
                    "Keep animations, GIF playback, hover effects, and tooltips running while the window is unfocused.",
                    stay_interactive_unfocused,
                    |view, checked, _, cx| patch_synced_flag(view, checked, fluxer_client_core::rest::UserSettingsPatch::with_stay_interactive_when_unfocused, cx),
                ),
                // Hidden unless the desktop shell runs on Linux (`platform === 'linux'`); this is a Windows build.
                // TODO(backlog): Chromium middle-click autoscroll option for a Linux build (F3-3).
                AdvRow::switch(
                    "accessibility-middle-click-autoscroll",
                    "Use autoscrolling",
                    "Control Chromium middle-click autoscrolling in the desktop app",
                    false,
                    |_, _, _, _| {},
                )
                .hidden(),
            ],
        },
        AdvSection {
            id: "advanced-settings-chat",
            title: "Chat",
            rows: vec![
                // Persisted in `synced_preferences` (`accessibility.auto_send_klipy_gifs`, default on).
                AdvRow::switch(
                    "chat-settings-auto-send-gifs",
                    "Automatically send GIFs when selected",
                    "Automatically send GIFs from the picker without confirmation",
                    auto_send_gifs,
                    |view, checked, _, cx| {
                        patch_synced_flag(
                            view,
                            checked,
                            fluxer_client_core::rest::UserSettingsPatch::with_auto_send_klipy_gifs,
                            cx,
                        )
                    },
                ),
                // Saved in `advanced_flags` (default off, `accessibility.messageDoubleClickActions`)
                // and handled via `ClientView::handle_message_double_click` from `ui/message_row.rs`.
                AdvRow::switch(
                    "chat-settings-double-click-message-actions",
                    "Double-click a message to edit or reply",
                    "Double-click your own message to edit it, or someone else's message to reply to it",
                    view.prefs.advanced_flag("chat-settings-double-click-message-actions", false),
                    |view, checked, _, cx| {
                        view.prefs.set_advanced_flag("chat-settings-double-click-message-actions", checked, false);
                        cx.notify();
                    },
                ),
                // The sticker half of the shortcut is not built (TODO(backlog)); the emoji clone item in the reactions
                // modal filter menu follows this switch.
                AdvRow::switch(
                    "advanced-expression-clone-shortcuts",
                    "Emoji and sticker cloning shortcuts",
                    "Show a one-click shortcut for copying custom emojis and stickers from communities that allow it",
                    prefs.expression_clone_shortcuts,
                    |view, checked, _, cx| {
                        view.prefs.set_expression_clone_shortcuts(checked);
                        cx.notify();
                    },
                )
                .experimental(),
                // Persisted in `advanced_flags`. All 4 switches (default emojis, custom emojis, stickers,
                // saved media) gate `:` expression autocomplete in `ui/autocomplete.rs`.
                AdvRow::configure(
                    "chat-settings-expression-autocomplete",
                    "Expression autocomplete",
                    "Pick what appears when you type a colon in the message input",
                    "user.advanced-settings-tab.expression-autocomplete-control.configure-button",
                    AdvancedModalKind::ExpressionAutocomplete,
                ),
                AdvRow::switch(
                    "advanced-hide-blocked-messages",
                    "Hide messages from blocked users",
                    "Messages from people you've blocked don't show up in channels at all",
                    view.prefs.data.hide_blocked_messages,
                    |view, checked, _, cx| {
                        view.prefs.set_hide_blocked_messages(checked);
                        view.refresh(cx);
                    },
                )
                .experimental(),
                AdvRow::switch(
                    "chat-settings-hide-muted-channels",
                    "Hide muted channels by default",
                    "Hide channels you've muted from community sidebars",
                    default_hide_muted_channels,
                    |view, checked, window, cx| {
                        view.settings_confirm_hide_muted_channels(checked, window, cx);
                    },
                ),
                AdvRow::switch(
                    "chat-settings-keep-attachments-on-empty-edit",
                    "Keep attachments when clearing an edit",
                    "When this is off, clearing the text of a message with attachments asks you to delete the message",
                    prefs.keep_attachments_on_empty_edit,
                    |view, checked, _, cx| {
                        view.prefs.set_keep_attachments_on_empty_edit(checked);
                        cx.notify();
                    },
                ),
                // Persisted in `advanced_flags`. All 6 switches (`gif_indicator`, `attachment_expiry`,
                // `delete`, `download`, `favorite`, `suppress_embeds`) gate attachment/embed overlays.
                AdvRow::configure(
                    "chat-settings-media-buttons",
                    "Media buttons",
                    "Customize which buttons and indicators appear on media attachments and embeds",
                    "user.advanced-settings-tab.media-buttons-control.configure-button",
                    AdvancedModalKind::MediaButtons,
                ),
                // Persisted in `advanced_flags`. `show`, `only_more`, `quick_reactions`, and `shift_expand`
                // gate the hover bar in `message_list.rs` / `message_actions.rs`.
                AdvRow::configure(
                    "chat-settings-message-action-bar",
                    "Message action bar",
                    "Customize the action bar that appears when hovering over messages",
                    "user.advanced-settings-tab.message-action-bar-control.configure-button",
                    AdvancedModalKind::MessageActionBar,
                ),
                // Persisted in `prefs.composer_show_*`; composer buttons follow immediately.
                AdvRow::configure(
                    "chat-settings-input-buttons",
                    "Message input buttons",
                    "Pick which buttons show in the message input",
                    "user.advanced-settings-tab.input-buttons-control.configure-button",
                    AdvancedModalKind::InputButtons,
                ),
                // Built-in switches & default provider stored in `Prefs`; TODO(backlog): custom URL providers.
                AdvRow::configure(
                    "chat-settings-reverse-image-search",
                    "Reverse image search",
                    "Reverse image search providers",
                    "user.advanced-settings-tab.reverse-image-search-control.configure-button",
                    AdvancedModalKind::ReverseSearch,
                ),
                // Persisted in `synced_preferences` (`FavoriteGifSettings.save_as_saved_media`, default off).
                AdvRow::switch(
                    "chat-settings-save-gif-favorites",
                    "Save GIF favorites as saved media",
                    "Choose how starred GIF favorites are stored",
                    save_gif_favorites,
                    |view, checked, _, cx| {
                        view.backend.set_favorite_gifs_save_as_saved_media(checked);
                        cx.notify();
                    },
                ),
                AdvRow::switch(
                    "chat-settings-scroll-to-bottom-on-send",
                    "Scroll to bottom when sending a message",
                    "Choose how chat moves after you send a message",
                    scroll_on_send,
                    |view, checked, _, cx| {
                        patch_synced_flag(
                            view,
                            checked,
                            fluxer_client_core::rest::UserSettingsPatch::with_scroll_on_send,
                            cx,
                        )
                    },
                ),
                // Built-in switches & default provider stored in `Prefs`; TODO(backlog): custom URL providers.
                AdvRow::configure(
                    "chat-settings-search-engines",
                    "Search engines",
                    "Configure search engines used from selected text",
                    "user.advanced-settings-tab.search-engines-control.configure-button",
                    AdvancedModalKind::SearchEngines,
                ),
                AdvRow::switch(
                    "chat-settings-sequential-file-send",
                    "Send file messages in order",
                    "Ensures file messages appear in the order you sent them",
                    prefs.sequential_file_send,
                    |view, checked, _, cx| {
                        view.prefs.set_sequential_file_send(checked);
                        crate::backend::set_sequential_file_send(checked);
                        cx.notify();
                    },
                ),
                AdvRow::switch(
                    "chat-settings-skip-mark-all-as-read-confirmation",
                    "Skip \"Mark all as read\" confirmation",
                    "Mark all unread inbox channels as read immediately, without asking to confirm",
                    prefs.skip_mark_all_as_read_confirmation,
                    |view, checked, _, cx| {
                        view.prefs.set_skip_mark_all_as_read_confirmation(checked);
                        cx.notify();
                    },
                ),
                // Built-in switches & default provider stored in `Prefs` (filters Translate submenu); TODO(backlog): custom URL providers.
                AdvRow::configure(
                    "chat-settings-translators",
                    "Translators",
                    "Configure translator providers used from selected text",
                    "user.advanced-settings-tab.translators-control.configure-button",
                    AdvancedModalKind::Translators,
                ),
                AdvRow::switch(
                    "chat-settings-convert-emoticons",
                    "Turn text smileys into emoji",
                    "Swap common text faces such as :) and <3 for emoji when sending messages",
                    convert_emoticons,
                    |view, checked, _, cx| {
                        patch_synced_flag(
                            view,
                            checked,
                            fluxer_client_core::rest::UserSettingsPatch::with_convert_emoticons,
                            cx,
                        )
                    },
                ),
            ],
        },
        AdvSection {
            id: "advanced-settings-media",
            title: "Media",
            rows: vec![
                // Opt-ins gate the screen share codec selector below; voice worker wiring remains backlog.
                AdvRow::switch(
                    "voice-video-screen-share-av1-opt-in",
                    "Allow AV1 for screen sharing",
                    "May cause compatibility issues for viewers. We're working on improving this.",
                    prefs.screen_share_av1_opt_in,
                    |view, checked, _, cx| {
                        view.prefs.set_screen_share_av1_opt_in(checked);
                        if !checked
                            && view.prefs.advanced_choice("voice-video-screen-share-codec", "auto") == "av1"
                        {
                            view.prefs.set_advanced_choice("voice-video-screen-share-codec", "auto", "auto");
                        }
                        cx.notify();
                    },
                ),
                AdvRow::switch(
                    "voice-video-screen-share-hevc-opt-in",
                    "Allow H.265 (HEVC) for screen sharing",
                    "May cause compatibility issues for viewers. We're working on improving this.",
                    prefs.screen_share_hevc_opt_in,
                    |view, checked, _, cx| {
                        view.prefs.set_screen_share_hevc_opt_in(checked);
                        if !checked
                            && view.prefs.advanced_choice("voice-video-screen-share-codec", "auto") == "h265"
                        {
                            view.prefs.set_advanced_choice("voice-video-screen-share-codec", "auto", "auto");
                        }
                        cx.notify();
                    },
                ),
                // Persisted in `Prefs::advanced_choices["voice-video-screen-share-codec"]` (default `"auto"`).
                // AV1 and H.265 are enabled only when their opt-in switches are on.
                {
                    let (options, store) = codec_options(&view.prefs);
                    AdvRow::new(
                        "voice-video-screen-share-codec",
                        "Screen share codec",
                        "Video codec for screen sharing",
                        AdvControl::Select {
                            flx: "user.advanced-settings-tab.select.preferred-screen-share-codec",
                            options,
                            store: Some(store),
                        },
                    )
                },
                // TODO(backlog): The encoder modal is display-only until the `VoiceSettings.screenShare*` keys exist.
                AdvRow::configure(
                    "voice-video-screen-share-encoder-controls",
                    "Screen share encoder controls",
                    "Encoder path, SVC mode, and content hint",
                    "user.advanced-settings-tab.screen-share-encoder-controls.configure-button",
                    AdvancedModalKind::EncoderControls,
                ),
            ],
        },
        AdvSection {
            id: "advanced-settings-voice",
            title: "Voice",
            rows: vec![
                // TODO(backlog): Stored locally only. The per-user volume slider (core18/core24) is already shown;
                // per-connection sliders need per-device remote volume control, which the voice worker lacks.
                AdvRow::switch(
                    "voice-video-connection-volume-controls",
                    "Connection volume controls",
                    "Show per-device participant volume sliders in voice menus",
                    prefs.show_connection_volume_controls,
                    |view, checked, _, cx| {
                        view.prefs.set_show_connection_volume_controls(checked);
                        cx.notify();
                    },
                ),
                AdvRow::switch(
                    "voice-video-new-device-alerts",
                    "Show new device alerts",
                    "Prompt for new audio devices",
                    view.prefs.data.show_new_device_alerts,
                    |view, checked, _, cx| {
                        view.prefs.set_show_new_device_alerts(checked);
                        if !checked {
                            view.audio_devices.suggestions.clear();
                        }
                        cx.notify();
                    },
                ),
            ],
        },
        AdvSection {
            id: "advanced-settings-notifications",
            title: "Notifications",
            rows: vec![
                AdvRow::switch(
                    "advanced-unread-badge-customization",
                    "Unread badge customization",
                    "Opt into experimental per-community and per-channel unread badge controls",
                    unread_customization,
                    |view, checked, _, cx| {
                        let account = view.backend.state().current_user_id();
                        if let Some(account) = account {
                            view.prefs.set_unread_badge_customization(account, checked);
                            cx.notify();
                        }
                    },
                )
                .experimental(),
            ],
        },
        AdvSection {
            id: "advanced-settings-desktop",
            title: "Desktop",
            rows: vec![
                AdvRow::switch(
                    "advanced-automatic-updates",
                    "Disable automatic updates",
                    "Fluxer won't update while starting. When an update is available, you can install it from the app whenever you like. Takes effect the next time Fluxer starts.",
                    view.prefs.data.disable_automatic_updates,
                    |view, checked, window, cx| {
                        view.confirm_toggle_automatic_updates(checked, window, cx);
                    },
                ),
                // Saved in `advanced_flags` (default off). Native Rust builds do not fetch JS source maps.
                AdvRow::switch(
                    "desktop-source-maps",
                    "Download source maps",
                    "Download source maps so stack traces and the developer tools point at real source",
                    view.prefs.advanced_flag("desktop-source-maps", false),
                    |view, checked, _, cx| {
                        view.prefs.set_advanced_flag("desktop-source-maps", checked, false);
                        cx.notify();
                    },
                ),
                // TODO(backlog): Desktop shell GPU acceleration toggle, confirmation modal and restart (F3-3);
                // `prefs.video_hardware_acceleration` only covers video encoding.
                AdvRow::switch(
                    "advanced-hardware-acceleration",
                    "Hardware acceleration",
                    "Toggle hardware acceleration",
                    true,
                    |_, _, _, _| {},
                ),
            ],
        },
        AdvSection {
            id: "advanced-settings-developer",
            title: "Developer",
            rows: vec![
                AdvRow::switch(
                    "client-developer-mode",
                    "Developer mode",
                    "Enable developer mode",
                    developer_mode,
                    |view, checked, _, cx| {
                        view.backend.update_user_settings(fluxer_client_core::rest::UserSettingsPatch {
                            developer_mode: Some(checked),
                            ..Default::default()
                        });
                        cx.notify();
                    },
                ),
                AdvRow::switch(
                    "voice-native-audio-engine",
                    "Native audio engine",
                    "Use the built-in cpal/APM audio engine instead of PlatformAudio (takes effect on next voice join)",
                    prefs.voice_native_audio,
                    |view, checked, _, cx| {
                        view.prefs.set_voice_native_audio(checked);
                        crate::backend::voice_ipc::write_native_audio_flag(checked);
                        cx.notify();
                    },
                ),
            ],
        },
    ]
}
