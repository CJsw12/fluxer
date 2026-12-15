//! Voice modals and popouts that are not bound to a single panel:
//! `AudioProcessingModal.tsx` (small centered modal opened by the waveform button in
//! `VoiceConnectionStatusInner`) and the shared `VoiceDetailsPopout.tsx` renderer used by
//! the status popover in the sidebar and the stats popover in the call header.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Escape;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, FocusHandle, FontWeight, ImageSource, MouseButton, ObjectFit, Role, SharedString,
    StyledImage as _, Window, deferred, div, img, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::css_generated::{
    camera_preview_modal as cam_css, compact_combobox_row as combobox_row_css, modal as modal_css,
    voice_connection_status as voice_css,
};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::settings_model::SettingsEffect;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::overlay::{self, Overlay};
use crate::ui::primitives;
use crate::ui::radio_group::{RadioOption, radio_group, radio_option};

pub(crate) const AUDIO_PROCESSING_CONTEXT: &str = "AudioProcessingModal";

/// State of the small centered `Audio processing` modal (`AudioProcessingModal.tsx`).
pub(crate) struct AudioProcessingModal {
    pub(crate) focus: FocusHandle,
    /// Noise-suppression backend combobox popup is open (custom mode only).
    pub(crate) ns_open: bool,
}

impl ClientView {
    pub(crate) fn open_audio_processing_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_overlay_replace(cx);
        self.voice_context_menu = None;
        self.voice_popout = None;
        self.user_area_popout_open = false;
        self.guild_header_popout_open = false;
        let focus = cx.focus_handle();
        self.overlay = Overlay::AudioProcessing(AudioProcessingModal {
            focus: focus.clone(),
            ns_open: false,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn toggle_audio_processing_ns(&mut self, cx: &mut Context<Self>) {
        if let Overlay::AudioProcessing(modal) = &mut self.overlay {
            modal.ns_open = !modal.ns_open;
        }
        cx.notify();
    }

    pub(crate) fn pick_audio_processing_ns(&mut self, backend: String, cx: &mut Context<Self>) {
        if let Overlay::AudioProcessing(modal) = &mut self.overlay {
            modal.ns_open = false;
        }
        self.prefs.set_voice_noise_suppression_backend(&backend);
        cx.notify();
    }
}

/// State of the centered `Camera preview` modal (`CameraPreviewModal.tsx`).
pub(crate) struct CameraPreviewModal {
    pub(crate) focus: FocusHandle,
    /// Camera device combobox popup is open.
    pub(crate) device_open: bool,
    /// Error starting the standalone preview worker (subsequent worker errors arrive via backend).
    pub(crate) error: Option<String>,
}

impl ClientView {
    pub(crate) fn open_camera_preview_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_overlay_replace(cx);
        self.voice_context_menu = None;
        self.voice_popout = None;
        self.user_area_popout_open = false;
        self.guild_header_popout_open = false;
        self.backend.request_camera_devices();
        if let Some(previous) = self.standalone_camera_preview.take() {
            cx.drop_image(previous, Some(window));
        }
        let mut error = None;
        if !self.voice.self_video
            && !self.backend.is_camera_preview_running()
            && let Err(err) = self.backend.start_camera_preview(self.prefs.data.camera_device.clone())
        {
            self.error = Some(err.clone().into());
            error = Some(err);
        }
        let focus = cx.focus_handle();
        self.overlay = Overlay::CameraPreview(CameraPreviewModal {
            focus: focus.clone(),
            device_open: false,
            error,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn toggle_camera_preview_devices(&mut self, cx: &mut Context<Self>) {
        if let Overlay::CameraPreview(modal) = &mut self.overlay {
            modal.device_open = !modal.device_open;
        }
        cx.notify();
    }

    pub(crate) fn pick_camera_preview_device(&mut self, device: Option<String>, cx: &mut Context<Self>) {
        if let Overlay::CameraPreview(modal) = &mut self.overlay {
            modal.device_open = false;
        }
        self.select_camera_device(device, cx);
    }

    /// Footer `Turn on camera`: closes the preview modal (stopping its preview worker) and starts
    /// publishing the camera into the call.
    pub(crate) fn enable_camera_from_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.self_video {
            self.close_overlay(window, cx);
            return;
        }
        self.close_overlay(window, cx);
        let opts = self.camera_options_from_prefs();
        match self.backend.start_camera(opts) {
            Ok(()) => self.error = None,
            Err(err) => self.error = Some(l10n::tr(err).into()),
        }
        self.set_voice(self.backend.voice_snapshot());
        cx.notify();
    }
}

/// `formatDuration` used by the Session section: `mm:ss`, or `h:mm:ss` past an hour.
pub(crate) fn format_voice_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

fn modal_header(
    title: SharedString,
    close_selector: &'static str,
    theme: &Theme,
    on_close: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let close_color = theme.muted_foreground;
    div()
        .flex_none()
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap(px(14.))
        .flx("app.modal.header.layout")
        .child(
            div()
                .h(px(32.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .flx("app.modal.header.header-inner")
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(modal_css::HEADER_TEXT_GAP))
                        .flx("app.modal.header.header-text")
                        .child(
                            div()
                                .text_size(px(modal_css::HEADER_TEXT_H3_FONT_SIZE))
                                .line_height(px(modal_css::HEADER_TEXT_H3_LINE_HEIGHT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .flx("app.modal.header.h3")
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .id(close_selector)
                        .debug_selector(move || close_selector.to_owned())
                        .role(Role::Button)
                        .aria_label(l10n::tr("Close"))
                        .size(px(32.))
                        .flex_none()
                        .p(px(4.))
                        .rounded(px(4.))
                        .opacity(0.5)
                        .hover(|s| s.opacity(1.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(close_color)
                        .on_click(move |_, window, cx| on_close(window, cx))
                        .flx("app.modal.header.button.close")
                        .child(
                            div()
                                .size(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flx("app.modal.header.x-icon")
                                .child(Icon::new(AppIcon::X).size(px(24.)).text_color(close_color)),
                        ),
                ),
        )
        .into_any_element()
}

fn compact_switch_row(
    id: &'static str,
    label: &'static str,
    description: &'static str,
    checked: bool,
    theme: &Theme,
    on_change: impl Fn(&mut ClientView, &bool, &mut Window, &mut Context<ClientView>) + 'static,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    div()
        .debug_selector(move || format!("audio-processing-{id}"))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(theme.rem(1.0))
        .flx("ui.form-switch.switch")
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(theme.rem(0.125))
                .child(
                    div()
                        .text_size(theme.rem(0.875))
                        .line_height(theme.rem(1.25))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(l10n::tr(label)),
                )
                .child(
                    div()
                        .text_size(theme.rem(0.8125))
                        .line_height(theme.rem(1.25))
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr(description)),
                ),
        )
        .child(
            div().flex_none().child(
                Switch::new(SharedString::from(format!("audio-processing-{id}-switch")))
                    .checked(checked)
                    .on_change(cx.listener(move |this, checked: &bool, window, cx| {
                        on_change(this, checked, window, cx);
                    })),
            ),
        )
        .into_any_element()
}

pub(crate) fn render_audio_processing(
    view: &ClientView,
    modal: &AudioProcessingModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let mode = view.prefs.data.voice_processing_mode.as_str();
    let ns_backend = view.prefs.data.voice_noise_suppression_backend.as_str();
    let close_view = cx.weak_entity();
    let header = modal_header(
        l10n::tr("Audio processing").into(),
        "audio-processing-modal-close",
        theme,
        move |window, cx| {
            let _ = close_view.update(cx, |this, cx| this.close_overlay(window, cx));
        },
    );

    let mode_options: [(&str, &'static str, &'static str); 3] = [
        ("voice", "Focused voice", "Cleans up your mic for clear speech."),
        ("studio", "Direct input", "Sends raw mic audio with no processing."),
        ("custom", "Custom", "Tune the processing yourself."),
    ];
    let radio_options = mode_options.into_iter().map(|(value, title, description)| {
        let selected = mode == value;
        let value_owned = value.to_owned();
        radio_option(
            RadioOption {
                id: match value {
                    "voice" => "audio-processing-mode-voice",
                    "studio" => "audio-processing-mode-studio",
                    _ => "audio-processing-mode-custom",
                },
                title,
                description: Some(description),
                selected,
                disabled: false,
            },
            theme,
            move |this, _, window, cx| {
                this.apply_settings_effect(
                    SettingsEffect::VoiceProcessingModeChanged(value_owned.clone()),
                    window,
                    cx,
                );
            },
            cx,
        )
    });

    let mut content = voice_css::apply_ns_modal_content(div(), theme)
        .flx("voice.voice-connection-status.audio-processing-modal.ns-modal-content")
        .child(
            div()
                .flx("voice.voice-connection-status.audio-processing-modal.radio-group.update")
                .child(radio_group(radio_options, theme)),
        );

    if mode == "custom" {
        let backends: [(&str, &str); 3] = [
            ("off", "Off"),
            ("standard", "Standard (WebRTC)"),
            ("deepfilternet", "DeepFilterNet"),
        ];
        let selected_label = backends
            .iter()
            .find(|(value, _)| *value == ns_backend)
            .map(|(_, label)| *label)
            .unwrap_or("Standard (WebRTC)");

        let trigger = div()
            .id("audio-processing-ns-select")
            .role(Role::Button)
            .aria_label(l10n::tr("Noise suppression"))
            .debug_selector(|| "audio-processing-ns-select".to_owned())
            .cursor_pointer()
            .flx("ui.form.combobox.control-wrap")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_audio_processing_ns(cx)))
            .child(
                primitives::form_combobox_group(theme)
                    .justify_between()
                    .flx("ui.form.combobox.input-group")
                    .child(
                        primitives::form_combobox_input(theme)
                            .truncate()
                            .flx("ui.form.combobox.input")
                            .child(selected_label),
                    )
                    .child(
                        primitives::form_combobox_actions(theme)
                            .flx("ui.form.combobox.action-buttons")
                            .child(
                                primitives::form_combobox_trigger(theme)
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
            );

        let ns_popup = modal.ns_open.then(|| {
            let hover_bg = theme.hover_bg;
            let options = backends.into_iter().enumerate().map(|(ix, (value, label))| {
                let selected = value == ns_backend;
                let value_owned = value.to_owned();
                let value_debug = value.to_owned();
                primitives::form_combobox_item(theme, selected)
                    .id(("audio-processing-ns-option", ix))
                    .debug_selector(move || format!("audio-processing-ns-option-{value_debug}"))
                    .role(Role::Button)
                    .hover(move |s| s.bg(if selected { theme.brand } else { hover_bg }))
                    .when(selected, |d| {
                        d.child(Icon::new(AppIcon::Check).size(px(16.)).text_color(theme.on_fill))
                    })
                    .child(l10n::tr(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_audio_processing_ns(value_owned.clone(), cx);
                    }))
            });
            deferred(
                div()
                    .absolute()
                    .top_full()
                    .mt(px(2.))
                    .left_0()
                    .w_full()
                    .flx("ui.form.combobox.positioner")
                    .child(
                        primitives::form_combobox_popup(theme)
                            .occlude()
                            .p(px(4.))
                            .children(options),
                    ),
            )
            .with_priority(20)
        });

        let combobox_row = combobox_row_css::apply_row(div(), theme)
            .flex_row()
            .justify_between()
            .flx("voice.voice-connection-status.audio-processing-modal.compact-select-row.set-noise-suppression-method")
            .child(
                combobox_row_css::apply_text(div(), theme)
                    .flex_1()
                    .min_w_0()
                    .child(
                        combobox_row_css::apply_title_row(div(), theme)
                            .child(combobox_row_css::apply_label(div(), theme).child(l10n::tr("Noise suppression"))),
                    ),
            )
            .child(
                combobox_row_css::apply_combobox_wrap(div(), theme)
                    .w(theme.rem(12.0))
                    .flex_none()
                    .relative()
                    .flx("voice.voice-connection-status.audio-processing-modal.select.set-noise-suppression-method")
                    .child(trigger)
                    .children(ns_popup),
            );

        content = content.child(
            voice_css::apply_ns_options(div(), theme)
                .flx("voice.voice-connection-status.audio-processing-modal.ns-options")
                .child(combobox_row)
                .child(compact_switch_row(
                    "echo-cancellation",
                    "Echo cancellation",
                    "Stops your speakers from looping back into your mic.",
                    view.prefs.data.voice_echo_cancellation,
                    theme,
                    |this, checked, window, cx| {
                        this.apply_settings_effect(
                            SettingsEffect::VoiceEchoCancellationChanged(*checked),
                            window,
                            cx,
                        );
                    },
                    cx,
                ))
                .child(compact_switch_row(
                    "auto-gain-control",
                    "Automatic gain control",
                    "Evens out your mic volume so you are not too quiet.",
                    view.prefs.data.voice_auto_gain_control,
                    theme,
                    |this, checked, window, cx| {
                        this.apply_settings_effect(
                            SettingsEffect::VoiceAutoGainControlChanged(*checked),
                            window,
                            cx,
                        );
                    },
                    cx,
                )),
        );
    }

    let body = div()
        .id("audio-processing-modal-content")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(modal_css::CONTENT_PADDING_LEFT))
        .pb(px(modal_css::CONTENT_PADDING_BOTTOM))
        .flx("app.modal.content.content")
        .child(
            div()
                .w_full()
                .flx("app.modal.content-layout")
                .child(content),
        );

    let panel = div()
        .id("audio-processing-modal")
        .key_context(AUDIO_PROCESSING_CONTEXT)
        .track_focus(&modal.focus)
        .debug_selector(|| "audio-processing-modal".to_owned())
        .flex()
        .flex_col()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flx("voice.voice-connection-status.audio-processing-modal.modal-root")
        .child(header)
        .child(body);

    let view_handle = cx.weak_entity();
    overlay::modal_centered(panel, overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view_handle.update(cx, |this, cx| this.close_overlay(window, cx));
    })
}

fn details_stat_row(label: &'static str, value: impl IntoElement, theme: &Theme) -> AnyElement {
    voice_css::apply_popout_stat_row(div(), theme)
        .flx("voice.voice-connection-status.popout-stat-row")
        .child(
            voice_css::apply_popout_stat_label(div(), theme)
                .flx("voice.voice-connection-status.popout-stat-label")
                .child(l10n::tr(label)),
        )
        .child(
            voice_css::apply_popout_stat_value(div(), theme)
                .flx("voice.voice-connection-status.popout-stat-value")
                .child(value),
        )
        .into_any_element()
}

fn details_section(
    title: &'static str,
    children: Vec<AnyElement>,
    theme: &Theme,
) -> AnyElement {
    voice_css::apply_popout_stats_section(div(), theme)
        .flx("voice.voice-connection-status.popout-stats-section")
        .child(
            voice_css::apply_popout_stats_section_title(div(), theme)
                .flx("voice.voice-connection-status.popout-stats-section-title")
                .child(l10n::tr(title)),
        )
        .child(
            voice_css::apply_popout_stats_section_rows(div(), theme)
                .flx("voice.voice-connection-status.popout-stats-section-rows")
                .children(children),
        )
        .into_any_element()
}

/// `VoiceDetailsPopout.tsx`: shared popover opened from the sidebar status button and from
/// the call header stats button. Width `20rem`, scrolls its body when the viewport is short.
pub(crate) fn render_voice_details_popout(
    view: &ClientView,
    viewport_height: f32,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let connection_id = view
        .voice
        .connection_id
        .clone()
        .filter(|id| !id.is_empty());
    let participants = view
        .voice
        .channel_id
        .map(|cid| view.voice.members_in_channel(cid).len())
        .unwrap_or(0);
    let duration_secs = view
        .voice_joined_at
        .map(|at| at.elapsed().as_secs())
        .unwrap_or(0);

    let mut session_rows = Vec::new();
    if let Some(connection_id) = connection_id {
        let tip = connection_id.clone();
        session_rows.push(details_stat_row(
            "Device:",
            div()
                .id("voice-details-device")
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(SharedString::from(tip.clone())).build(window, cx)
                })
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(theme.rem(0.25))
                .min_w_0()
                .flx("voice.voice-connection-status.popout-device-badge")
                .child(
                    Icon::new(AppIcon::DesktopFill)
                        .with_size(theme.rem(0.875))
                        .text_color(theme.text_secondary),
                )
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(theme.rem(0.75))
                        .child(connection_id),
                ),
            theme,
        ));
    }
    session_rows.push(details_stat_row(
        "Current ping:",
        div().child(l10n::tr("Measuring…")),
        theme,
    ));
    session_rows.push(details_stat_row(
        "Duration:",
        div().child(format_voice_duration(duration_secs)),
        theme,
    ));
    session_rows.push(details_stat_row(
        "Participants:",
        div().child(participants.to_string()),
        theme,
    ));

    let mut stats = voice_css::apply_popout_stats(div(), theme)
        .flx("voice.voice-connection-status.popout-stats")
        .child(details_section("Session", session_rows, theme));

    let advanced_open = view.voice_details_advanced_open;
    let caret_icon = if advanced_open { AppIcon::CaretDown } else { AppIcon::CaretRight };
    let advanced = div()
        .flx("voice.voice-connection-status.detailed-stats-accordion")
        .child(
            voice_css::apply_detailed_stats_button(div(), theme)
                .id("voice-details-advanced-toggle")
                .role(Role::Button)
                .aria_label(l10n::tr("Advanced"))
                .debug_selector(|| "voice-details-advanced-toggle".to_owned())
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .hover(|s| s.text_color(theme.text_secondary))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.voice_details_advanced_open = !this.voice_details_advanced_open;
                    cx.notify();
                }))
                .flx("voice.voice-connection-status.detailed-stats-button")
                .child(
                    voice_css::apply_detailed_stats_button_text(div(), theme)
                        .flx("voice.voice-connection-status.detailed-stats-button-text")
                        .child(l10n::tr("Advanced")),
                )
                .child(
                    voice_css::apply_detailed_stats_caret(div(), theme)
                        .flx("voice.voice-connection-status.detailed-stats-caret")
                        .child(Icon::new(caret_icon).with_size(theme.rem(1.0))),
                ),
        );
    if advanced_open {
        let dash = || div().child("—");
        let bandwidth = details_section(
            "Bandwidth",
            vec![
                details_stat_row("Send:", dash(), theme),
                details_stat_row("Receive:", dash(), theme),
                details_stat_row("Audio send:", dash(), theme),
                details_stat_row("Audio receive:", dash(), theme),
                details_stat_row("Video send:", dash(), theme),
                details_stat_row("Video receive:", dash(), theme),
            ],
            theme,
        );
        let network = details_section(
            "Network",
            vec![
                details_stat_row("Audio packet loss:", dash(), theme),
                details_stat_row("Video packet loss:", dash(), theme),
                details_stat_row("Jitter:", dash(), theme),
            ],
            theme,
        );
        stats = stats.child(
            advanced.child(
                voice_css::apply_detailed_stats_content(div(), theme)
                    .flx("voice.voice-connection-status.detailed-stats-content")
                    .child(
                        voice_css::apply_detailed_stats_inner(div(), theme)
                            .flx("voice.voice-connection-status.detailed-stats-inner")
                            .child(bandwidth)
                            .child(network),
                    ),
            ),
        );
    } else {
        stats = stats.child(advanced);
    }

    let header = voice_css::apply_popout_header(div(), theme)
        .flx("voice.voice-connection-status.popout-header")
        .child(
            voice_css::apply_popout_title(div(), theme)
                .flx("voice.voice-connection-status.popout-title")
                .child(l10n::tr("Voice connection")),
        )
        .child(
            voice_css::apply_popout_close_button(div(), theme)
                .id("voice-details-close")
                .role(Role::Button)
                .aria_label(l10n::tr("Close"))
                .debug_selector(|| "voice-details-close".to_owned())
                .hover(|s| s.bg(theme.hover_bg).text_color(theme.foreground))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.voice_popout = None;
                    cx.stop_propagation();
                    let _ = window;
                    cx.notify();
                }))
                .flx("voice.voice-connection-status.popout-close-button")
                .child(Icon::new(AppIcon::X).with_size(theme.rem(1.0))),
        );

    // `available_height` is the space above the popover's bottom edge (or below its top edge).
    let max_panel = px((viewport_height - f32::from(theme.rem(1.0))).max(f32::from(theme.rem(8.0))));
    let max_scroller = px((viewport_height - f32::from(theme.rem(5.875))).max(f32::from(theme.rem(6.0))));

    voice_css::apply_popout_container(div(), theme)
        .id("voice-details-popout")
        .debug_selector(|| "voice-details-popout".to_owned())
        .occlude()
        .max_h(max_panel)
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(cx.listener(ClientView::dismiss_voice_popup_outside))
        .flx("voice.voice-connection-status.voice-details-popout")
        .child(header)
        .child(
            div()
                .id("voice-details-body")
                .min_h_0()
                .max_h(max_scroller)
                .overflow_y_scroll()
                .flx("voice.voice-connection-status.popout-body-scroller")
                .child(
                    voice_css::apply_popout_body_content(div(), theme)
                        .flx("voice.voice-connection-status.popout-body-content")
                        .child(stats),
                ),
        )
        .into_any_element()
}

/// `CameraPreviewModal.tsx`: medium modal with device picker, 16:9 local preview, mirror switch
/// in the footer, Cancel and `Turn on camera`.
pub(crate) fn render_camera_preview(
    view: &ClientView,
    modal: &CameraPreviewModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let close_view = cx.weak_entity();
    let header = modal_header(
        l10n::tr("Camera preview").into(),
        "camera-preview-close",
        theme,
        move |window, cx| {
            let _ = close_view.update(cx, |this, cx| this.close_overlay(window, cx));
        },
    );
    let selected_device = view.prefs.data.camera_device.clone();
    let devices = view.voice.camera_devices.clone();
    let selected_label = selected_device
        .as_ref()
        .and_then(|id| devices.iter().find(|d| &d.id == id))
        .map(|d| d.name.clone())
        .unwrap_or_else(|| l10n::tr("Default camera"));

    let device_trigger = div()
        .id("camera-preview-device-select")
        .role(Role::Button)
        .aria_label(l10n::tr("Camera"))
        .debug_selector(|| "camera-preview-device-select".to_owned())
        .cursor_pointer()
        .flx("ui.form.combobox.control-wrap")
        .on_click(cx.listener(|this, _, _, cx| this.toggle_camera_preview_devices(cx)))
        .child(
            primitives::form_combobox_group(theme)
                .justify_between()
                .flx("ui.form.combobox.input-group")
                .child(
                    primitives::form_combobox_input(theme)
                        .truncate()
                        .flx("ui.form.combobox.input")
                        .child(selected_label),
                )
                .child(
                    primitives::form_combobox_actions(theme)
                        .flx("ui.form.combobox.action-buttons")
                        .child(
                            primitives::form_combobox_trigger(theme)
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
        );

    let device_popup = modal.device_open.then(|| {
        let hover_bg = theme.hover_bg;
        let mut options: Vec<(Option<String>, String, bool)> = vec![(
            None,
            l10n::tr("Default camera"),
            selected_device.is_none(),
        )];
        for dev in &devices {
            options.push((
                Some(dev.id.clone()),
                dev.name.clone(),
                selected_device.as_deref() == Some(dev.id.as_str()),
            ));
        }
        let rows = options.into_iter().enumerate().map(|(ix, (device, label, selected))| {
            let device_for_click = device.clone();
            primitives::form_combobox_item(theme, selected)
                .id(("camera-preview-device-option", ix))
                .debug_selector(move || format!("camera-preview-device-option-{ix}"))
                .role(Role::Button)
                .hover(move |s| s.bg(if selected { theme.brand } else { hover_bg }))
                .when(selected, |d| {
                    d.child(Icon::new(AppIcon::Check).size(px(16.)).text_color(theme.on_fill))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_camera_preview_device(device_for_click.clone(), cx);
                }))
        });
        deferred(
            div()
                .absolute()
                .top_full()
                .mt(px(2.))
                .left_0()
                .w_full()
                .flx("ui.form.combobox.positioner")
                .child(
                    primitives::form_combobox_popup(theme)
                        .occlude()
                        .p(px(4.))
                        .children(rows),
                ),
        )
        .with_priority(20)
    });

    let camera_selector = div()
        .relative()
        .w_full()
        .flx("voice.camera-preview-modal.camera-preview-modal-content.select.device-change")
        .child(device_trigger)
        .children(device_popup);

    let preview_running = view.voice.self_video || view.backend.is_camera_preview_running();
    let preview_error = view.backend.camera_preview_error().or_else(|| modal.error.clone());
    let frame = if view.voice.self_video {
        view.local_camera_preview.as_ref().map(|(_, img)| img.clone())
    } else {
        view.standalone_camera_preview.clone()
    };
    let video_container = cam_css::apply_video_container(div(), theme)
        .w_full()
        .h(theme.rem(20.0))
        .flx("voice.camera-preview-modal.camera-preview-modal-content.video-container")
        .flex()
        .items_center()
        .justify_center()
        .when_some(frame, |d, frame| {
            d.child(
                div()
                    .size_full()
                    .flx("voice.camera-preview-modal.camera-preview-modal-content.video")
                    .child(img(ImageSource::Render(frame)).object_fit(ObjectFit::Contain).size_full()),
            )
        })
        .when(preview_error.is_none() && frame_is_none(view), |d| {
            let status = if preview_running {
                l10n::tr("Initializing camera...")
            } else {
                l10n::tr("Camera preview")
            };
            d.child(
                cam_css::apply_overlay(div(), theme)
                    .flx("voice.camera-preview-modal.camera-preview-modal-content.overlay")
                    .child(
                        cam_css::apply_overlay_text(div(), theme)
                            .flx("voice.camera-preview-modal.camera-preview-modal-content.overlay-text")
                            .child(
                                cam_css::apply_overlay_text_medium(div(), theme)
                                    .flx("voice.camera-preview-modal.camera-preview-modal-content.overlay-text-medium")
                                    .child(status),
                            ),
                    ),
            )
        })
        .when_some(preview_error, |d, err| {
            d.child(
                cam_css::apply_error_overlay(div(), theme)
                    .flx("voice.camera-preview-modal.camera-preview-modal-content.error-overlay")
                    .child(
                        cam_css::apply_error_text(div().px(theme.rem(0.75)), theme)
                            .flx("voice.camera-preview-modal.camera-preview-modal-content.error-text")
                            .child(
                                cam_css::apply_error_title(div(), theme)
                                    .flx("voice.camera-preview-modal.camera-preview-modal-content.error-title")
                                    .child(l10n::tr("Camera error")),
                            )
                            .child(
                                cam_css::apply_error_detail(div(), theme)
                                    .flx("voice.camera-preview-modal.camera-preview-modal-content.error-detail")
                                    .child(err),
                            ),
                    ),
            )
        });

    let content = cam_css::apply_content(div(), theme)
        .w_full()
        .flex_1()
        .flex()
        .flex_col()
        .flx("voice.camera-preview-modal.camera-preview-modal-content.content")
        .child(camera_selector)
        .child(video_container);

    let body = div()
        .id("camera-preview-modal-content")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(modal_css::CONTENT_PADDING_LEFT))
        .pb(px(modal_css::CONTENT_PADDING_BOTTOM))
        .flx("app.modal.content.content")
        .child(content);

    let mirror = view.prefs.data.mirror_camera;
    let footer = div()
        .flex_none()
        .px(px(modal_css::CONTENT_PADDING_LEFT))
        .pb(px(modal_css::CONTENT_PADDING_BOTTOM))
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(modal_css::FORM_FOOTER_GAP))
        .flx("voice.camera-preview-modal.camera-preview-modal-content.modal-footer")
        .child(
            div()
                .flex_1()
                .flex()
                .flex_row()
                .items_center()
                .gap(theme.rem(0.5))
                .min_w_0()
                .flx("voice.camera-preview-modal.camera-preview-modal-content.footer-start")
                .child(
                    div()
                        .debug_selector(|| "camera-preview-mirror".to_owned())
                        .flex_none()
                        .child(
                            Switch::new("camera-preview-mirror-switch")
                                .checked(mirror)
                                .on_change(cx.listener(|this, checked: &bool, window, cx| {
                                    this.apply_settings_effect(
                                        SettingsEffect::MirrorCameraChanged(*checked),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
                .child(div().text_size(theme.rem(0.875)).child(l10n::tr("Mirror camera"))),
        )
        .child(
            div().debug_selector(|| "camera-preview-cancel".to_owned()).child(
                Button::new("camera-preview-cancel")
                    .ghost()
                    .label(l10n::tr("Cancel"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        )
        .when(!view.voice.self_video, |d| {
            d.child(
                div().debug_selector(|| "camera-preview-enable".to_owned()).child(
                    Button::new("camera-preview-enable")
                        .primary()
                        .label(l10n::tr("Turn on camera"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.enable_camera_from_preview(window, cx);
                        })),
                ),
            )
        });

    let panel = div()
        .id("camera-preview-modal")
        .debug_selector(|| "camera-preview-modal".to_owned())
        .key_context("CameraPreviewModal")
        .track_focus(&modal.focus)
        .flex()
        .flex_col()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flx("voice.camera-preview-modal.camera-preview-modal-content.modal-root")
        .child(header)
        .child(body)
        .child(footer);

    let view_handle = cx.weak_entity();
    overlay::modal_sized(panel, overlay::ModalSize::Medium, theme, move |window, cx| {
        let _ = view_handle.update(cx, |this, cx| this.close_overlay(window, cx));
    })
}

fn frame_is_none(view: &ClientView) -> bool {
    if view.voice.self_video {
        view.local_camera_preview.is_none()
    } else {
        view.standalone_camera_preview.is_none()
    }
}

/// Sidebar `VoiceDetailsPopout` (`VoiceConnectionStatusInner.tsx` `Popout` above the status button).
/// Rendered in the client root layer so it can extend above the floating user area.
pub(crate) fn render_side_popover(
    view: &ClientView,
    viewport: gpui_kit::Size<gpui_kit::Pixels>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Option<AnyElement> {
    if view.voice_popout != Some(crate::client_view::VoicePopoutKind::Details) {
        return None;
    }
    let measured = crate::ui::user_panel::measured_user_area_height().unwrap_or(58.0 + 160.0);
    let left = px(6.0) + theme.rem(0.5);
    let bottom = px(7.0) + gpui_kit::px(measured) + theme.rem(0.5);
    let viewport_h = f32::from(viewport.height);
    let available = (viewport_h - f32::from(bottom) - 8.0).max(f32::from(theme.rem(8.0)));
    Some(
        deferred(
            div()
                .absolute()
                .left(left)
                .bottom(bottom)
                .flx("voice.voice-connection-status.voice-connection-status-inner.voice-details-popout")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(render_voice_details_popout(view, available, theme, cx)),
        )
        .with_priority(2)
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::format_voice_duration;

    #[test]
    fn duration_formats_minutes_and_hours() {
        assert_eq!(format_voice_duration(0), "00:00");
        assert_eq!(format_voice_duration(65), "01:05");
        assert_eq!(format_voice_duration(3600), "1:00:00");
        assert_eq!(format_voice_duration(3725), "1:02:05");
    }
}
