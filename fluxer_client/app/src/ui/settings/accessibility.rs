use super::*;

fn accessibility_switch_row(
    id: &'static str,
    label: String,
    description: Option<String>,
    checked: bool,
    disabled: bool,
    theme: &Theme,
    on_change: impl Fn(&mut ClientView, &bool, &mut Window, &mut Context<ClientView>) + 'static,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let control = div()
        .flex_none()
        .flx("ui.form.switch.switch-root")
        .child(official_switch(id, label.clone(), checked, disabled, theme, on_change, cx))
        .into_any_element();
    crate::ui::primitives::form_switch_row(id, label, description.map(Into::into), disabled, control, theme)
}
use gpui_kit::base::{Slider, SliderIndicator, SliderThumb, SliderTrack, slider::SliderState};
use gpui_kit::{App, FocusHandle, IntoElement, RenderOnce};

use crate::css_generated::{accessibility_tab as accessibility_css, form_combobox as form_combobox_css, radio_group as radio_group_css, slider as slider_css};

const TTS_RATE_ID: &str = "settings-accessibility-tts-rate";
const TTS_RATE_LABELS: [&str; 5] = ["x0.1", "x0.5", "x1.0", "x1.5", "x2.0"];
const TTS_RATE_VALUES: [f64; 5] = [0.1, 0.5, 1.0, 1.5, 2.0];
/// Official default `ttsRate` (`x1.0`).
const TTS_RATE_DEFAULT_INDEX: usize = 2;

pub(crate) fn nearest_tts_rate_index(rate: f64) -> usize {
    if !rate.is_finite() {
        return TTS_RATE_DEFAULT_INDEX;
    }
    let mut best_ix = TTS_RATE_DEFAULT_INDEX;
    let mut best_dist = f64::INFINITY;
    for (ix, candidate) in TTS_RATE_VALUES.iter().enumerate() {
        let dist = (candidate - rate).abs();
        if dist < best_dist {
            best_dist = dist;
            best_ix = ix;
        }
    }
    best_ix
}

pub(super) fn render_accessibility_tab(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let pref = view.prefs.data.reduced_motion;
    let tts_rate_open = matches!(&view.overlay, Overlay::Settings(modal) if modal.open_select == Some(TTS_RATE_ID));
    let tts_rate_ix = nearest_tts_rate_index(
        fluxer_client_core::rest::UserSettingsPatch::tts_rate(&view.backend.state().user_settings.raw),
    );
    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(20.))
                .child(settings_section(
                    l10n::tr("Visual"),
                    true,
                    visual_content(view, theme, cx),
                    theme,
                ))
                .child(settings_section(
                    l10n::tr("Screen reader"),
                    false,
                    screen_reader_content(view, theme, cx),
                    theme,
                ))
                .child(settings_section(
                    l10n::tr("Text-to-speech"),
                    false,
                    tts_content(tts_rate_open, tts_rate_ix, view.tts.is_speaking(), theme, cx),
                    theme,
                ))
                .child(settings_section(
                    l10n::tr("Keyboard"),
                    false,
                    keyboard_content(view, theme, cx),
                    theme,
                ))
                .child(settings_section(
                    l10n::tr("Animation"),
                    false,
                    animation_content(view, theme, cx),
                    theme,
                ))
                .child(settings_section(
                    l10n::tr("Motion"),
                    false,
                    motion_content(
                        pref,
                        fluxer_client_core::rest::UserSettingsPatch::stay_interactive_when_unfocused(
                            &view.backend.state().user_settings.raw,
                        ),
                        theme,
                        cx,
                    ),
                    theme,
                )),
        )
        .into_any_element()
}

fn content_column() -> gpui_kit::Div {
    div().w_full().flex().flex_col().gap(px(20.))
}

/// Official `RadioGroup` column: three 52.6px options with a 6px gap.
fn radio_group_column(options: [AnyElement; 3]) -> AnyElement {
    div()
        .w_full()
        .h(px(169.78))
        .flex()
        .flex_col()
        .gap(px(radio_group_css::GROUP_GAP))
        .flx("ui.radio-group.radio-group.group")
        .children(options)
        .into_any_element()
}

/// Official `VisualTab`: saturation slider, two switches and the DM message preview radio group.
fn visual_content(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    // Read `in_flight` (Acquire) BEFORE locking `state` so observing `false` happens-after
    // the backend's state commit and `fetch_sub(1, AcqRel)` in `SyncedPrefsInFlightGuard::drop`.
    let in_flight = view.backend.synced_preferences_in_flight();
    let (dm_preview_mode, always_underline_links, dim_strikethrough_text, saturation_factor, saturation_percent) = {
        let state = view.backend.state();
        let factor = fluxer_client_core::rest::UserSettingsPatch::saturation_factor(&state.user_settings.raw);
        let sat = (factor * 100.0).round().clamp(0.0, 100.0) as u16;
        (
            fluxer_client_core::rest::UserSettingsPatch::dm_message_preview_mode(&state.user_settings.raw),
            fluxer_client_core::rest::UserSettingsPatch::always_underline_links(&state.user_settings.raw),
            fluxer_client_core::rest::UserSettingsPatch::dim_strikethrough_text(&state.user_settings.raw),
            factor,
            sat,
        )
    };
    let set_dm_preview_mode = |mode: fluxer_client_core::rest::DmMessagePreviewMode| {
        move |view: &mut ClientView, _: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut Context<ClientView>| {
            if view.backend.state().current_user_id().is_none() {
                return;
            }
            view.backend.update_synced_preferences(move |raw| {
                fluxer_client_core::rest::UserSettingsPatch::with_dm_message_preview_mode(raw, mode)
            });
            cx.notify();
        }
    };
    let slider_section = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flx("user.accessibility-tab.visual-tab.visual-tab-content.slider-section")
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flx("user.accessibility-tab.visual-tab.visual-tab-content.slider-header")
                .child(
                    div()
                        .w_full()
                        .min_h(px(24.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .flx("user.accessibility-tab.visual-tab.visual-tab-content.slider-title-row")
                        .child(
                            div()
                                .text_size(px(16.))
                                .line_height(px(20.8))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .flx("user.accessibility-tab.visual-tab.visual-tab-content.slider-label")
                                .child(l10n::tr("Saturation")),
                        )
                        .when((saturation_factor - 1.0).abs() > f64::EPSILON, |d| {
                            d.child(
                                div()
                                    .debug_selector(|| "settings-accessibility-saturation-reset".to_owned())
                                    .child(
                                        Button::new("settings-accessibility-saturation-reset")
                                            .ghost()
                                            .xsmall()
                                            .label(l10n::tr("Reset"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if this.backend.state().current_user_id().is_none() {
                                                    return;
                                                }
                                                this.backend.update_synced_preferences(|raw| {
                                                    fluxer_client_core::rest::UserSettingsPatch::with_saturation_factor(
                                                        raw, 1.0,
                                                    )
                                                });
                                                cx.notify();
                                            })),
                                    ),
                            )
                        }),
                ),
        )
        .child(SaturationSlider {
            theme: theme.clone(),
            value_percent: saturation_percent,
            in_flight,
            view: cx.entity().downgrade(),
        });

    let dm_previews = settings_subsection(
        l10n::tr("DM message previews"),
        radio_group_column([
            settings_radio_option(
                "settings-a11y-dm-preview-all",
                None,
                l10n::tr("All messages"),
                l10n::tr("Show message previews for all DM conversations"),
                dm_preview_mode == fluxer_client_core::rest::DmMessagePreviewMode::All,
                theme,
                set_dm_preview_mode(fluxer_client_core::rest::DmMessagePreviewMode::All),
                cx,
            ),
            settings_radio_option(
                "settings-a11y-dm-preview-unread",
                None,
                l10n::tr("Unread DMs only"),
                l10n::tr("Only show message previews for DMs with unread messages"),
                dm_preview_mode == fluxer_client_core::rest::DmMessagePreviewMode::UnreadOnly,
                theme,
                set_dm_preview_mode(fluxer_client_core::rest::DmMessagePreviewMode::UnreadOnly),
                cx,
            ),
            settings_radio_option(
                "settings-a11y-dm-preview-none",
                None,
                l10n::tr("None"),
                l10n::tr("Don't show message previews in the DM list"),
                dm_preview_mode == fluxer_client_core::rest::DmMessagePreviewMode::None,
                theme,
                set_dm_preview_mode(fluxer_client_core::rest::DmMessagePreviewMode::None),
                cx,
            ),
        ]),
        theme,
    );

    content_column()
        .child(slider_section)
        .child(accessibility_switch_row(
            "settings-a11y-always-underline-links",
            l10n::tr("Always underline links"),
            None,
            always_underline_links,
            false,
            theme,
            |view, checked, _, cx| {
                patch_synced_flag(
                    view,
                    *checked,
                    fluxer_client_core::rest::UserSettingsPatch::with_always_underline_links,
                    cx,
                );
            },
            cx,
        ))
        .child(accessibility_switch_row(
            "settings-a11y-dim-strikethrough",
            l10n::tr("Dim strikethrough text"),
            None,
            dim_strikethrough_text,
            false,
            theme,
            |view, checked, _, cx| {
                patch_synced_flag(
                    view,
                    *checked,
                    fluxer_client_core::rest::UserSettingsPatch::with_dim_strikethrough_text,
                    cx,
                );
            },
            cx,
        ))
        .child(dm_previews)
        .into_any_element()
}

/// Official `AccessibilityScreenReaderTabContent`: one switch with a two-line description.
fn screen_reader_content(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let announce_new_messages = fluxer_client_core::rest::UserSettingsPatch::screen_reader_announce_new_messages(
        &view.backend.state().user_settings.raw,
    );
    content_column()
        .child(accessibility_switch_row(
            "settings-a11y-announce-new-messages",
            l10n::tr("Announce new messages"),
            Some(l10n::tr(
                "Let screen readers announce new messages as they arrive in the open channel. Notification sounds are unaffected.",
            )),
            announce_new_messages,
            false,
            theme,
            |view, checked, _, cx| {
                patch_synced_flag(
                    view,
                    *checked,
                    fluxer_client_core::rest::UserSettingsPatch::with_screen_reader_announce_new_messages,
                    cx,
                );
            },
            cx,
        ))
        .into_any_element()
}

const TTS_SAMPLE_TEXT: &str = "Doc, I'm from the future. I came here in a time machine that you invented. Now, I need your help to get back to the year 1985.";

/// Official `AccessibilityTtsTabContent`: speech speed combobox row plus the sample playback row.
fn tts_content(
    rate_open: bool,
    selected_ix: usize,
    tts_speaking: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    accessibility_css::apply_tts_section(div(), theme)
        .w_full()
        .flx("user.accessibility-tab.accessibility-tts-tab-content.tts-section")
        .child(tts_rate_row(rate_open, selected_ix, theme, cx))
        .child(
            accessibility_css::apply_tts_preview_row(div(), theme)
                .w_full()
                .flex_row()
                .flx("user.accessibility-tab.accessibility-tts-tab-content.tts-preview-row")
                .child(
                    accessibility_css::apply_tts_preview_button(div(), theme)
                        .h(px(34.))
                        .flex_none()
                        .flx("user.accessibility-tab.accessibility-tts-tab-content.tts-preview-button.preview-toggle")
                        .debug_selector(|| "settings-accessibility-tts-sample".to_owned())
                        .child(
                            Button::new("settings-accessibility-tts-sample")
                                .primary()
                                .small()
                                .min_w(theme.rem(7.5))
                                .h(px(34.))
                                .rounded(px(8.))
                                .label(l10n::tr(if tts_speaking { "Silence sample" } else { "Play sample" }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.tts.is_speaking() {
                                        this.tts.stop();
                                    } else {
                                        let rate = fluxer_client_core::rest::UserSettingsPatch::tts_rate(
                                            &this.backend.state().user_settings.raw,
                                        );
                                        if let Err(err) = this.tts.speak_with_rate(l10n::tr(TTS_SAMPLE_TEXT), rate) {
                                            this.show_error_toast(err, cx);
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.2))
                        .text_color(theme.text_tertiary)
                        .flx("user.accessibility-tab.accessibility-tts-tab-content.tts-preview-description")
                        .child(l10n::tr("Hear the sample line spoken at your chosen speed.")),
                ),
        )
        .into_any_element()
}

/// Official `CompactComboboxRow` for the speech playback speed: label and description on the left, a
/// 128px compact combobox on the right.
fn tts_rate_row(open: bool, selected_ix: usize, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let flx_base = row_flx!("user.accessibility-tab.accessibility-tts-tab-content.select.tts-rate");
    let hover_bg = theme.hover_bg;
    let trigger = div()
        .id(TTS_RATE_ID)
        .debug_selector(|| TTS_RATE_ID.to_owned())
        .w_full()
        .cursor_pointer()
        .on_click(cx.listener(|this, _, _, cx| {
            if let Overlay::Settings(m) = &mut this.overlay {
                m.open_select = if m.open_select == Some(TTS_RATE_ID) { None } else { Some(TTS_RATE_ID) };
            }
            cx.notify();
        }))
        .child(
            div().w_full().flx("ui.form.combobox.control-wrap").child(
                div()
                    .w_full()
                    .min_h(px(form_combobox_css::INPUT_GROUP_COMPACT_MIN_HEIGHT))
                    .pl(px(form_combobox_css::INPUT_GROUP_COMPACT_PADDING_INLINE_START))
                    .rounded(px(form_combobox_css::INPUT_GROUP_BORDER_RADIUS))
                    .border(px(form_combobox_css::INPUT_GROUP_BORDER_WIDTH))
                    .border_color(settings_border(theme))
                    .bg(theme.background_textarea)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flx("ui.form.combobox.input-group")
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .py(px(form_combobox_css::INPUT_COMPACT_PADDING_TOP))
                            .text_size(px(form_combobox_css::INPUT_COMPACT_FONT_SIZE))
                            .line_height(px(form_combobox_css::INPUT_COMPACT_LINE_HEIGHT))
                            .text_color(theme.foreground)
                            .flx("ui.form.combobox.input")
                            .child(TTS_RATE_LABELS[selected_ix]),
                    )
                    .child(
                        div()
                            .w(px(34.))
                            .h(px(28.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .flx("ui.form.combobox.action-buttons")
                            .child(
                                div()
                                    .size(px(28.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flx("ui.form.combobox.trigger-button")
                                    .child(
                                        div()
                                            .size(px(16.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flx("ui.form.combobox.trigger-icon")
                                            .child(
                                                Icon::new(AppIcon::CaretDown)
                                                    .size(px(16.))
                                                    .text_color(theme.muted_foreground),
                                            ),
                                    ),
                            ),
                    ),
            ),
        );
    let menu = open.then(|| {
        div()
            .w(px(128.))
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(settings_border(theme))
            .bg(theme.background_secondary)
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(TTS_RATE_LABELS.iter().enumerate().map(|(ix, label)| {
                let rate = TTS_RATE_VALUES[ix];
                div()
                    .id((TTS_RATE_ID, ix))
                    .debug_selector(move || format!("{TTS_RATE_ID}-{ix}"))
                    .px_3()
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(theme.foreground)
                    .when(ix == selected_ix, |d| d.bg(theme.accent))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.backend.update_synced_preferences(move |raw| {
                            fluxer_client_core::rest::UserSettingsPatch::with_tts_rate(raw, rate)
                        });
                        if this.tts.is_speaking() {
                            this.tts.stop();
                        }
                        if let Overlay::Settings(m) = &mut this.overlay {
                            m.open_select = None;
                        }
                        cx.notify();
                    }))
                    .child(*label)
            }))
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .py(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.))
                .flx(flx_base.row)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(4.))
                        .flx(flx_base.text)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .flx(flx_base.title_row)
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .whitespace_nowrap()
                                        .flx(flx_base.label)
                                        .child(l10n::tr("Speech playback speed")),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .text_color(theme.muted_foreground)
                                .flx(flx_base.description)
                                .child(l10n::tr("Choose a speed for spoken text.")),
                        ),
                )
                .child(
                    div()
                        .w(px(128.))
                        .flex_none()
                        .flx(flx_base.select_wrap)
                        .child(div().w_full().flx(flx_base.base).child(trigger)),
                ),
        )
        .when_some(menu, |d, menu| {
            d.child(div().w_full().flex().flex_row().justify_end().child(menu))
        })
        .into_any_element()
}

/// Keyboard controls, including the synced voice-channel join preference.
fn keyboard_content(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let (focus_ring, escape_exits, context_shortcuts, voice_join_double_click, confirm_before_calls, skip_p2p_join) = {
        let state = view.backend.state();
        let raw = &state.user_settings.raw;
        (
            fluxer_client_core::rest::UserSettingsPatch::show_textarea_focus_ring(raw),
            fluxer_client_core::rest::UserSettingsPatch::escape_exits_keyboard_mode(raw),
            fluxer_client_core::rest::UserSettingsPatch::show_context_menu_shortcuts(raw),
            fluxer_client_core::rest::UserSettingsPatch::voice_channel_join_requires_double_click(raw),
            fluxer_client_core::rest::UserSettingsPatch::confirm_before_starting_calls(raw),
            fluxer_client_core::rest::UserSettingsPatch::skip_p2p_join_confirm(raw),
        )
    };
    content_column()
        .child(accessibility_switch_row(
            "settings-a11y-show-focus-ring",
            l10n::tr("Show focus ring on chat text area"),
            None,
            focus_ring,
            false,
            theme,
            |view, checked, _, cx| {
                // The composer focus ring follows this value (`render_composer`).
                patch_synced_flag(view, *checked, fluxer_client_core::rest::UserSettingsPatch::with_show_textarea_focus_ring, cx);
            },
            cx,
        ))
        .child(accessibility_switch_row(
            "settings-a11y-escape-exits-keyboard-mode",
            l10n::tr("Escape key exits keyboard mode"),
            None,
            escape_exits,
            false,
            theme,
            |view, checked, _, cx| {
                // Esc in the message list also leaves keyboard mode when set (`shortcuts.rs`). TODO(backlog): Tab entry into keyboard mode is not ported.
                patch_synced_flag(view, *checked, fluxer_client_core::rest::UserSettingsPatch::with_escape_exits_keyboard_mode, cx);
            },
            cx,
        ))
        .child(accessibility_switch_row(
            "settings-a11y-show-context-menu-shortcuts",
            l10n::tr("Show context menu keybinds"),
            None,
            context_shortcuts,
            false,
            theme,
            |view, checked, _, cx| {
                // TODO(backlog): context menus do not draw keybinds yet; the value is only stored.
                patch_synced_flag(view, *checked, fluxer_client_core::rest::UserSettingsPatch::with_show_context_menu_shortcuts, cx);
            },
            cx,
        ))
        .child(accessibility_switch_row(
            "settings-a11y-voice-join-double-click",
            l10n::tr("Require double-click to join voice channels"),
            None,
            voice_join_double_click,
            false,
            theme,
            |view, checked, _, cx| {
                patch_synced_flag(
                    view,
                    *checked,
                    fluxer_client_core::rest::UserSettingsPatch::with_voice_channel_join_requires_double_click,
                    cx,
                );
            },
            cx,
        ))
        .child(accessibility_switch_row(
            "settings-a11y-confirm-before-calls",
            l10n::tr("Confirm before starting calls"),
            None,
            confirm_before_calls,
            false,
            theme,
            |view, checked, _, cx| {
                patch_synced_flag(
                    view,
                    *checked,
                    fluxer_client_core::rest::UserSettingsPatch::with_confirm_before_starting_calls,
                    cx,
                );
            },
            cx,
        ))
        .child(accessibility_switch_row(
            "settings-a11y-p2p-join-without-asking",
            l10n::tr("Join P2P calls without asking"),
            Some(l10n::tr("Other participants in a P2P call can see your IP address.")),
            skip_p2p_join,
            false,
            theme,
            |view, checked, _, cx| {
                patch_synced_flag(
                    view,
                    *checked,
                    fluxer_client_core::rest::UserSettingsPatch::with_skip_p2p_join_confirm,
                    cx,
                );
            },
            cx,
        ))
        .into_any_element()
}

/// Official `AnimationTabContent`: reduced-motion note, three switches and the sticker radio group.
fn animation_content(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let reduced = crate::platform::resolve_reduced_motion(view.prefs.data.reduced_motion);
    let (emoji, gif, animate_gif_picker, sticker_selected) = {
        let state = view.backend.state();
        let settings = &state.user_settings;
        (
            settings.animate_emoji().unwrap_or(!reduced),
            settings.gif_auto_play().unwrap_or(!reduced),
            fluxer_client_core::rest::UserSettingsPatch::animate_gif_picker(&settings.raw),
            settings.animate_stickers().unwrap_or(u8::from(reduced)),
        )
    };
    let emoji_description = (reduced && !emoji)
        .then(|| l10n::tr("Paused by reduced motion. Turn on to keep animated emojis playing."));
    let gif_description =
        (reduced && !gif).then(|| l10n::tr("Paused by reduced motion. Turn on to keep GIFs playing."));
    let sticker_description = (reduced && sticker_selected == 1).then(|| {
        l10n::tr("With reduced motion on, stickers only animate on interaction. Choose \"Always animate\" to override.")
    });

    let note = reduced.then(|| {
        div()
            .w_full()
            .mb(px(16.))
            .py(px(12.))
            .px(px(14.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.background_modifier_accent)
            .bg(theme.background_secondary_alt)
            .text_size(px(13.))
            .line_height(px(18.2))
            .text_color(theme.text_secondary)
            .flx("user.accessibility-tab.animation-tab.animation-tab-content.reduced-motion-note")
            .child(l10n::tr(
                "Reduced motion is on, so content animations are paused by default. You can still turn any of these back on to keep them playing.",
            ))
    });

    let sticker_section = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flx("user.accessibility-tab.animation-tab.animation-tab-content.radio-section")
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flx("user.accessibility-tab.animation-tab.animation-tab-content.radio-header")
                .child(
                    div()
                        .text_size(px(16.))
                        .line_height(px(20.8))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .flx("user.accessibility-tab.animation-tab.animation-tab-content.radio-label")
                        .child(l10n::tr("Sticker animations")),
                )
                .when_some(sticker_description, |d, description| {
                    d.child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.2))
                            .text_color(theme.text_tertiary)
                            .flx("user.accessibility-tab.animation-tab.animation-tab-content.radio-description")
                            .child(description),
                    )
                }),
        )
        .child(radio_group_column([
            settings_radio_option(
                "settings-a11y-sticker-always",
                None,
                l10n::tr("Always animate"),
                l10n::tr("Stickers will always animate"),
                sticker_selected == 0,
                theme,
                |this, _, _, _| {
                    this.backend.update_user_settings(UserSettingsPatch { animate_stickers: Some(0), ..Default::default() });
                },
                cx,
            ),
            settings_radio_option(
                "settings-a11y-sticker-interaction",
                None,
                l10n::tr("Animate on interaction"),
                l10n::tr("Stickers will animate when you hover or interact with them"),
                sticker_selected == 1,
                theme,
                |this, _, _, _| {
                    this.backend.update_user_settings(UserSettingsPatch { animate_stickers: Some(1), ..Default::default() });
                },
                cx,
            ),
            settings_radio_option(
                "settings-a11y-sticker-never",
                None,
                l10n::tr("Never animate"),
                l10n::tr("Stickers will never animate"),
                sticker_selected == 2,
                theme,
                |this, _, _, _| {
                    this.backend.update_user_settings(UserSettingsPatch { animate_stickers: Some(2), ..Default::default() });
                },
                cx,
            ),
        ]));

    content_column()
        .when_some(note, |d, note| d.child(note))
        .child(accessibility_switch_row(
            "settings-a11y-play-animated-emojis",
            l10n::tr("Play animated emojis"),
            emoji_description,
            emoji,
            false,
            theme,
            |this, checked, _, _| {
                this.backend.update_user_settings(UserSettingsPatch { animate_emoji: Some(*checked), ..Default::default() });
            },
            cx,
        ))
        .child(accessibility_switch_row(
            "settings-a11y-auto-play-gifs",
            l10n::tr_args("Automatically play GIFs when {productName} is focused", &[("productName", "Fluxer")]),
            gif_description,
            gif,
            false,
            theme,
            |this, checked, _, _| {
                this.backend.update_user_settings(UserSettingsPatch { gif_auto_play: Some(*checked), ..Default::default() });
            },
            cx,
        ))
        .child(accessibility_switch_row(
            "settings-a11y-play-gifs-in-picker",
            l10n::tr("Play GIFs in the GIF picker"),
            Some(l10n::tr(
                "When off, GIFs in the picker show a still frame until you hover over them.",
            )),
            animate_gif_picker,
            false,
            theme,
            |view, checked, _, cx| {
                patch_synced_flag(
                    view,
                    *checked,
                    fluxer_client_core::rest::UserSettingsPatch::with_animate_gif_picker,
                    cx,
                );
            },
            cx,
        ))
        .child(sticker_section)
        .into_any_element()
}

/// Official `MotionTabContent`. The sync switch is the `System` choice of the stored reduced-motion
/// preference and the Reduce motion switch is its `On`/`Off` override; `reduced-motion-system`,
/// `reduced-motion-on` and `reduced-motion-off` tag the sync switch, the Reduce motion switch and its
/// row, so every stored choice stays reachable under its test selector.
fn motion_content(
    pref: ReducedMotionPref,
    stay_interactive_unfocused: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let sync_with_system = pref == ReducedMotionPref::System;
    let reduced = crate::platform::resolve_reduced_motion(pref);
    let base_description = if sync_with_system {
        l10n::tr("Disable animations and transitions. Currently controlled by your system setting.")
    } else {
        l10n::tr("Disable animations and transitions throughout the app.")
    };
    let reduce_description = if reduced {
        format!(
            "{base_description} {}",
            l10n::tr("Animated emojis, GIFs and stickers stay under your control in the Animation tab.")
        )
    } else {
        base_description
    };

    content_column()
        .child(accessibility_switch_row(
            "reduced-motion-system",
            l10n::tr("Sync reduced motion setting with system"),
            Some(l10n::tr(
                "Use this device's system reduced motion preference, or customize it below.",
            )),
            sync_with_system,
            false,
            theme,
            |this, checked: &bool, window, cx| {
                // Official unsync keeps `reducedMotionOverride ?? false`, i.e. motion stays on.
                let pref = if *checked { ReducedMotionPref::System } else { ReducedMotionPref::Off };
                this.apply_settings_effect(SettingsEffect::ReducedMotionChanged(pref), window, cx);
            },
            cx,
        ))
        .child(
            div()
                .w_full()
                .debug_selector(|| "reduced-motion-off".to_owned())
                .child(accessibility_switch_row(
                    "reduced-motion-on",
                    l10n::tr("Reduce motion"),
                    Some(reduce_description),
                    reduced,
                    sync_with_system,
                    theme,
                    |this, checked: &bool, window, cx| {
                        let pref = if *checked { ReducedMotionPref::On } else { ReducedMotionPref::Off };
                        this.apply_settings_effect(SettingsEffect::ReducedMotionChanged(pref), window, cx);
                    },
                    cx,
                )),
        )
        .child(accessibility_switch_row(
            "settings-a11y-stay-interactive-unfocused",
            l10n::tr("Stay fully interactive when unfocused"),
            Some(l10n::tr(
                "Keep animations, GIF playback, hover effects, and tooltips running while the window is unfocused.",
            )),
            stay_interactive_unfocused,
            false,
            theme,
            |this, checked: &bool, _, cx| {
                super::common::patch_synced_flag(
                    this,
                    *checked,
                    fluxer_client_core::rest::UserSettingsPatch::with_stay_interactive_when_unfocused,
                    cx,
                );
            },
            cx,
        ))
        .into_any_element()
}

/// Official `Slider` for the Saturation setting (`ui.slider.*`): 0-100% marks above a 6px track with a
/// 16px thumb. Persists `AccessibilitySettings.saturation_factor` on release.
#[derive(IntoElement)]
struct SaturationSlider {
    theme: Theme,
    value_percent: u16,
    in_flight: bool,
    view: gpui_kit::WeakEntity<ClientView>,
}

impl RenderOnce for SaturationSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::base::slider::SliderEvent;
        const ID: &str = "settings-accessibility-saturation-slider";
        const MARKS: [u16; 11] = [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100];
        let theme = self.theme;
        let value_percent = self.value_percent.min(100);
        let view = self.view;
        let fraction = |percent: f32| gpui_kit::relative(percent / 100.);
        let dragging = window.use_keyed_state((ID, 3u32), cx, |_, _| std::cell::Cell::new(false));
        let dragging_sub = dragging.clone();
        let state = window.use_keyed_state((ID, 0u32), cx, |window, cx| {
            cx.subscribe_in(&cx.entity(), window, move |_, _, event: &SliderEvent, _, cx| {
                let value = match event {
                    SliderEvent::Change(_) => {
                        dragging_sub.update(cx, |d, _| d.set(true));
                        return;
                    }
                    SliderEvent::Release(value) => {
                        dragging_sub.update(cx, |d, _| d.set(false));
                        value
                    }
                };
                let pct = value.end().round().clamp(0.0, 100.0);
                let factor = f64::from(pct) / 100.0;
                let _ = view.update(cx, |view, cx| {
                    if view.backend.state().current_user_id().is_none() {
                        return;
                    }
                    view.backend.update_synced_preferences(move |raw| {
                        fluxer_client_core::rest::UserSettingsPatch::with_saturation_factor(raw, factor)
                    });
                    cx.notify();
                });
            })
            .detach();
            SliderState::new().min(0.).max(100.).step(1.).default_value(f32::from(value_percent))
        });
        if !dragging.read(cx).get()
            && !self.in_flight
            && (state.read(cx).value().end() - f32::from(value_percent)).abs() > f32::EPSILON
        {
            state.update(cx, |s, cx| s.set_value(f32::from(value_percent), window, cx));
        }
        let focus = window.use_keyed_state((ID, 2u32), cx, |_, cx| cx.focus_handle().tab_stop(true));
        let focus: FocusHandle = focus.read(cx).clone();
        let percent = state.read(cx).percentage().end * 100.;
        let track_color = theme.background_modifier_accent.blend(theme.muted_foreground.opacity(0.45));
        let fill = gpui_kit::linear_gradient(
            90.,
            gpui_kit::linear_color_stop(theme.brand, 0.),
            gpui_kit::linear_color_stop(theme.brand.blend(theme.foreground.opacity(0.65)), 1.),
        );
        let marks = MARKS.iter().copied().map(|mark| {
            let is_first = mark == MARKS[0];
            let is_last = mark == MARKS[MARKS.len() - 1];
            let color = if is_last { theme.status_online } else { theme.foreground };
            div()
                .absolute()
                .when(is_last, |d| d.right(px(0.)))
                .when(!is_last, |d| d.left(fraction(f32::from(mark))))
                .when(!is_first && !is_last, |d| d.ml(px(-slider_css::MARK_MIN_WIDTH / 2.)))
                .min_w(px(slider_css::MARK_MIN_WIDTH))
                .flex()
                .flex_col()
                .gap(px(slider_css::MARK_GAP))
                .when(is_first, |d| d.items_start())
                .when(is_last, |d| d.items_end())
                .when(!is_first && !is_last, |d| d.items_center())
                .flx("ui.slider.mark")
                .child(
                    div()
                        .text_size(px(slider_css::MARK_VALUE_FONT_SIZE))
                        .line_height(px(slider_css::MARK_VALUE_LINE_HEIGHT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .flx("ui.slider.mark-value")
                        .child(format!("{mark}%")),
                )
                .child(
                    div()
                        .w(px(slider_css::MARK_DASH_WIDTH))
                        .h(px(slider_css::MARK_DASH_HEIGHT))
                        .rounded(px(slider_css::MARK_DASH_BORDER_RADIUS))
                        .bg(if is_last { color } else { track_color })
                        .flx("ui.slider.mark-dash"),
                )
        });
        let grabber_border = if focus.is_focused(window) { theme.brand } else { theme.background_tertiary };

        div()
            .w_full()
            .h(px(50.))
            .debug_selector(|| ID.to_owned())
            .flx("ui.slider.control")
            .child(
                div().w_full().h_full().flx("ui.slider.slider-frame").child(
                    div()
                        .w_full()
                        .h_full()
                        .flx("ui.slider.base-slider.root")
                        .child(
                            div()
                                .relative()
                                .h(px(slider_css::MARKS_HEIGHT))
                                .mx(px(slider_css::SLIDER_CONTROL_PADDING_INLINE))
                                .flx("ui.slider.marks")
                                .children(marks),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(slider_css::SLIDER_CONTROL_HEIGHT))
                                .px(px(slider_css::SLIDER_CONTROL_PADDING_INLINE))
                                .flx("ui.slider.base-slider.control.pointer-down")
                                .child(
                                    Slider::new(&state)
                                        .track_focus(&focus)
                                        .accessibility_label(l10n::tr("Saturation"))
                                        .relative()
                                        .h(px(slider_css::SLIDER_CONTROL_HEIGHT))
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .child(
                                            div()
                                                .absolute()
                                                .w_full()
                                                .h(px(slider_css::TRACK_HEIGHT))
                                                .rounded(px(slider_css::TRACK_BORDER_RADIUS))
                                                .bg(track_color)
                                                .flx("ui.slider.base-slider.track"),
                                        )
                                        .child(
                                            div()
                                                .absolute()
                                                .w(fraction(percent))
                                                .h(px(slider_css::TRACK_HEIGHT))
                                                .rounded(px(slider_css::TRACK_BORDER_RADIUS))
                                                .bg(fill),
                                        )
                                        .child(
                                            SliderTrack::new(&state)
                                                .absolute()
                                                .left(px(0.))
                                                .right(px(0.))
                                                .h_full()
                                                .flex()
                                                .items_center()
                                                .child(
                                                    SliderIndicator::new(&state)
                                                        .relative()
                                                        .w_full()
                                                        .h(px(slider_css::TRACK_HEIGHT))
                                                        .flx("ui.slider.base-slider.indicator")
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .top(px(-5.))
                                                                .left(fraction(percent))
                                                                .ml(px(-8.))
                                                                .w(px(slider_css::GRABBER_WIDTH))
                                                                .h(px(slider_css::GRABBER_HEIGHT))
                                                                .flx("ui.slider.base-slider.thumb")
                                                                .child(
                                                                    SliderThumb::new(&state)
                                                                        .size_full()
                                                                        .rounded(px(slider_css::GRABBER_BORDER_RADIUS))
                                                                        .bg(theme.foreground)
                                                                        .border(px(slider_css::GRABBER_BORDER_WIDTH))
                                                                        .border_color(grabber_border),
                                                                ),
                                                        ),
                                                ),
                                        ),
                                ),
                        ),
                ),
            )
    }
}

pub(super) fn render_accessibility_preview(view: &ClientView, theme: &Theme) -> AnyElement {
    use crate::ui::avatar::render_avatar_tagged;
    use fluxer_client_core::state::{Snowflake, Status};

    let background = settings_card_bg(theme);
    let sample_avatar = |id, status, tags: &'static [&'static str]| {
        render_avatar_tagged(
            AvatarSpec {
                user_id: Snowflake(id),
                avatar_url: None,
                display_name: SharedString::new_static(""),
                size: 32.,
                status: Some(status),
                status_border_bg: Some(background),
            },
            theme,
            tags,
        )
    };
    let (author_id, author_url, author_name) = view.user.as_ref().map_or_else(
        || (Snowflake(0), None, SharedString::new_static("Fluxer User")),
        |user| (user.id, user.avatar_url.clone(), user.name.clone()),
    );
    let author_avatar = render_avatar(
        AvatarSpec {
            user_id: author_id,
            avatar_url: author_url,
            display_name: author_name.clone(),
            size: 40.,
            status: None,
            status_border_bg: None,
        },
        theme,
    );
    let time = if crate::parity_probe::enabled() {
        format!("{} 3:15 PM", l10n::tr("Today at"))
    } else {
        format!(
            "{} {}",
            l10n::tr("Today at"),
            crate::format::format_short_time(&chrono::Local::now())
        )
    };

    div()
        .w_full()
        .flex_none()
        .bg(background)
        .flx("user.accessibility-tab.accessibility-tab-preview.preview-wrapper")
        .child(
            div()
                .p_4()
                .rounded(px(8.))
                .border_1()
                .border_color(settings_border(theme))
                .flex()
                .flex_col()
                .flx("user.accessibility-tab.accessibility-tab-preview.preview-container")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .flx("user.accessibility-tab.accessibility-tab-preview.preview-actions-row")
                        .child(
                            div()
                                .min_w(px(112.))
                                .h(px(34.))
                                .flex_none()
                                .flx("user.accessibility-tab.accessibility-tab-preview.button")
                                .child(
                                    Button::new("settings-accessibility-preview-button")
                                        .primary()
                                        .small()
                                        .min_w(px(112.))
                                        .h(px(34.))
                                        .rounded(px(8.))
                                        .label(l10n::tr("Preview button")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .flx("user.accessibility-tab.accessibility-tab-preview.preview-avatars-row")
                                .child(sample_avatar(
                                    0,
                                    Status::Online,
                                    &["user.accessibility-tab.accessibility-tab-preview.mock-avatar"],
                                ))
                                .child(sample_avatar(
                                    6,
                                    Status::Dnd,
                                    &["user.accessibility-tab.accessibility-tab-preview.mock-avatar--2"],
                                ))
                                .child(sample_avatar(
                                    12,
                                    Status::Idle,
                                    &["user.accessibility-tab.accessibility-tab-preview.mock-avatar--3"],
                                )),
                        ),
                )
                .child(
                    div()
                        .mt_4()
                        .min_h(px(52.))
                        .pl_4()
                        .pt(px(2.))
                        .flex()
                        .items_start()
                        .gap_3()
                        .flx("user.accessibility-tab.accessibility-tab-preview.preview-message-container")
                        .child(div().flex_none().mt_1().child(author_avatar))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(16.))
                                .text_color(theme.text_chat)
                                .child(
                                    div()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(4.))
                                        .line_height(px(22.))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.danger)
                                                .child(author_name),
                                        )
                                        .child(div().text_xs().text_color(theme.muted_foreground).child(time)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_x(px(4.))
                                        .line_height(px(24.))
                                        .child(l10n::tr("This shows how links appear:"))
                                        .child(div().text_color(theme.text_link).child("https://fluxer.com/")),
                                ),
                        ),
                ),
        )
.into_any_element()
}
