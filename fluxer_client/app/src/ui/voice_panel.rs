//! Bottom-left voice connection status and local media controls
//! (`VoiceConnectionStatusInner.tsx` + `LocalParticipantControls.tsx`),
//! rendered inside the top section (`.voiceConnectionWrapper`) of the unified
//! bottom-left `UserArea` card whenever a voice session is active or failed.

use fluxer_client_core::rest::GuildMemberPatch;
use fluxer_client_core::state::{ChannelKind, Snowflake};
use gpui_kit::base::{
    Slider, SliderIndicator, SliderThumb, SliderTrack,
    slider::{SliderEvent, SliderState},
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, Hsla, IntoElement, MouseButton, MouseDownEvent, Pixels,
    Point, RenderOnce, Role, SharedString, Size, Stateful, WeakEntity, Window, div, prelude::*, px,
};

use super::avatar::{AvatarSpec, render_avatar};
use super::{l10n, overlay, primitives};
use crate::backend::voice::VoiceConnectionState;
use crate::client_view::{ClientView, VoicePopoutKind};
use crate::css_generated::{modal as modal_css, slider as slider_css, voice_connection_status as voice_css};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::settings_model::SettingsEffect;
use crate::theme::Theme;
use super::settings::voice_video::SettingsSlider;

#[derive(Clone, Copy)]
pub(crate) enum VoiceMenuKind {
    Connection,
    InputSettings,
    OutputSettings,
    Camera,
    ScreenShare,
    ScreenShareQuality,
    MoreOptions,
    LocalScreenTile,
    ParticipantTile(Snowflake),
    ParticipantAvatar(Snowflake),
    DisableScreenSharePopouts,
    EnableScreenSharePopouts,
    ConfirmDisableScreenSharePopouts,
}

pub(crate) struct VoiceContextMenu {
    pub(crate) kind: VoiceMenuKind,
    anchor: Point<Pixels>,
}

impl ClientView {
    pub(crate) fn show_voice_context_menu(
        &mut self,
        kind: VoiceMenuKind,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.user_area_popout_open = false;
        self.user_area_submenu = None;
        self.guild_header_popout_open = false;
        self.voice_popout = None;
        if matches!(kind, VoiceMenuKind::Camera) {
            self.backend.request_camera_devices();
        } else if matches!(kind, VoiceMenuKind::InputSettings | VoiceMenuKind::OutputSettings) {
            self.refresh_audio_devices(cx);
        }
        self.voice_context_menu = Some(VoiceContextMenu { kind, anchor });
        cx.notify();
    }

    /// Applies screen-share quality picks from the live/context menu. An active share restarts
    /// its capture/encoding with the new numbers while keeping the current source and audio.
    pub(crate) fn apply_stream_quality_settings(
        &mut self,
        resolution: Option<String>,
        fps: Option<u8>,
        cx: &mut Context<Self>,
    ) {
        let (res, fps) = (resolution.unwrap_or_else(|| self.prefs.data.video_resolution.clone()), fps.unwrap_or(self.prefs.data.video_fps));
        self.prefs.set_video_resolution(&res);
        self.prefs.set_video_fps(fps);
        self.prefs.set_streaming_mode("custom");
        if self.voice.self_stream {
            let (width, height) = match res.as_str() {
                "480p" => (Some(854), Some(480)),
                "720p" => (Some(1280), Some(720)),
                "1080p" => (Some(1920), Some(1080)),
                "1440p" => (Some(2560), Some(1440)),
                _ => (None, None),
            };
            let max_bitrate =
                (self.prefs.data.video_bitrate_kbps > 0).then(|| u64::from(self.prefs.data.video_bitrate_kbps) * 1000);
            if let Err(err) = self
                .backend
                .update_active_screen_share_quality(width, height, Some(u32::from(fps)), max_bitrate)
            {
                self.error = Some(l10n::tr(err).into());
            }
            self.set_voice(self.backend.voice_snapshot());
        }
        cx.notify();
    }

    pub(crate) fn apply_stream_quality_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        self.prefs.set_streaming_mode(mode);
        let (res, fps) = match mode {
            "gaming" => ("1440p".to_owned(), 60),
            "screenshare" => ("1080p".to_owned(), 30),
            _ => (self.prefs.data.video_resolution.clone(), self.prefs.data.video_fps),
        };
        if mode != "custom" {
            self.prefs.set_video_resolution(&res);
            self.prefs.set_video_fps(fps);
            if self.voice.self_stream {
                let content_hint = match mode {
                    "gaming" => "Motion",
                    "screenshare" => "Text",
                    _ => self.prefs.advanced_choice("advanced-content-hint", "Text"),
                };
                self.backend.set_screen_share_encoder(
                    crate::backend::voice::ScreenShareEncoderPrefs::from_choices(
                        self.prefs.advanced_choice("advanced-encoder-path", "Automatic"),
                        self.prefs.advanced_choice("advanced-svc-mode", "Automatic"),
                        content_hint,
                    ),
                );
                let (width, height) = match res.as_str() {
                    "1440p" => (Some(2560), Some(1440)),
                    "1080p" => (Some(1920), Some(1080)),
                    "720p" => (Some(1280), Some(720)),
                    _ => (None, None),
                };
                let max_bitrate = (self.prefs.data.video_bitrate_kbps > 0)
                    .then(|| u64::from(self.prefs.data.video_bitrate_kbps) * 1000);
                let _ = self.backend.update_active_screen_share_quality(
                    width,
                    height,
                    Some(u32::from(fps)),
                    max_bitrate,
                );
                self.set_voice(self.backend.voice_snapshot());
            }
        }
        cx.notify();
    }
}

pub(crate) fn open_context_menu(
    kind: VoiceMenuKind,
    cx: &Context<ClientView>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static + use<> {
    let handle = cx.entity().downgrade();
    move |event: &MouseDownEvent, _: &mut Window, cx: &mut App| {
        cx.stop_propagation();
        let _ = handle.update(cx, |view, cx| {
            view.show_voice_context_menu(kind, event.position, cx);
        });
    }
}

fn close_context_menu(view: &mut ClientView, cx: &mut Context<ClientView>) {
    view.voice_context_menu = None;
    cx.notify();
}

#[derive(IntoElement)]
struct EntranceSoundVolumeSlider {
    user_id: Snowflake,
    label: String,
    value: u16,
    theme: Theme,
    view: WeakEntity<ClientView>,
}

impl RenderOnce for EntranceSoundVolumeSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const MARKS: &[u16] = &[0, 100, 200];
        let min: u16 = 0;
        let max: u16 = crate::prefs::MAX_ENTRANCE_SOUND_VOLUME;
        let fraction = |v: u16| gpui_kit::relative(f32::from(v) / f32::from(max));
        let user_id = self.user_id;
        let view = self.view;
        let state = window.use_keyed_state(("voice-entrance-volume", user_id.0), cx, |window, cx| {
            cx.subscribe_in(&cx.entity(), window, move |_, _, event: &SliderEvent, _, cx| {
                let SliderEvent::Release(value) = event else { return };
                let next = (value.end() as u16).min(max);
                let _ = view.update(cx, |view, cx| {
                    view.prefs.set_entrance_sound_volume(user_id, next);
                    cx.notify();
                });
            })
            .detach();
            SliderState::new()
                .min(min.into())
                .max(max.into())
                .step(5.0)
                .default_value(f32::from(self.value.min(max)))
        });
        let previous = window.use_keyed_state(("voice-entrance-volume-prev", user_id.0), cx, |_, _| {
            std::cell::Cell::new(self.value.min(max))
        });
        let clamped = self.value.min(max);
        if previous.read(cx).replace(clamped) != clamped && state.read(cx).value().end() != f32::from(clamped) {
            state.update(cx, |state, cx| state.set_value(f32::from(clamped), window, cx));
        }
        let focus = window.use_keyed_state(("voice-entrance-volume-focus", user_id.0), cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        });
        let focus: FocusHandle = focus.read(cx).clone();
        let thumb = gpui_kit::relative(state.read(cx).percentage().end);
        let value = (state.read(cx).value().end() as u16).min(max);
        let track_color = self.theme.background_modifier_accent.blend(self.theme.muted_foreground.opacity(0.45));
        let fill = gpui_kit::linear_gradient(
            90.,
            gpui_kit::linear_color_stop(self.theme.brand, 0.),
            gpui_kit::linear_color_stop(self.theme.brand.blend(self.theme.foreground.opacity(0.65)), 1.),
        );
        let theme = self.theme;
        let marks = MARKS.iter().copied().map(|mark| {
            let color = if mark == max { theme.status_online } else { theme.foreground };
            div()
                .absolute()
                .left(fraction(mark))
                .when(mark != min, |d| d.ml(theme.scaled_px(if mark == max { -28. } else { -14. })))
                .w(theme.scaled_px(28.))
                .flex()
                .flex_col()
                .gap(theme.scaled_px(slider_css::MARK_GAP))
                .when(mark == min, |d| d.items_start())
                .when(mark == max, |d| d.items_end())
                .when(mark != min && mark != max, |d| d.items_center())
                .child(
                    div()
                        .text_size(theme.scaled_px(slider_css::MARK_VALUE_FONT_SIZE))
                        .line_height(theme.scaled_px(slider_css::MARK_VALUE_LINE_HEIGHT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(format!("{mark}%")),
                )
                .child(
                    div()
                        .w(theme.scaled_px(slider_css::MARK_DASH_WIDTH))
                        .h(theme.scaled_px(slider_css::MARK_DASH_HEIGHT))
                        .rounded(theme.scaled_px(slider_css::MARK_DASH_BORDER_RADIUS))
                        .bg(if mark == max { color } else { track_color }),
                )
        });

        div()
            .w_full()
            .h(theme.scaled_px(50.))
            .px(theme.scaled_px(slider_css::SLIDER_CONTROL_PADDING_INLINE))
            .debug_selector(|| "voice-participant-entrance-volume".to_owned())
            .flx("ui.slider.control")
            .child(div().relative().h(theme.scaled_px(slider_css::MARKS_HEIGHT)).w_full().children(marks))
            .child(
                Slider::new(&state)
                    .track_focus(&focus)
                    .accessibility_label(self.label)
                    .relative()
                    .h(theme.scaled_px(slider_css::SLIDER_CONTROL_HEIGHT))
                    .w_full()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .absolute()
                            .w_full()
                            .h(theme.scaled_px(slider_css::TRACK_HEIGHT))
                            .rounded(theme.scaled_px(slider_css::TRACK_BORDER_RADIUS))
                            .bg(track_color),
                    )
                    .child(
                        div()
                            .absolute()
                            .w(fraction(value))
                            .h(theme.scaled_px(slider_css::TRACK_HEIGHT))
                            .rounded(theme.scaled_px(slider_css::TRACK_BORDER_RADIUS))
                            .bg(fill),
                    )
                    .child(
                        SliderTrack::new(&state)
                            .absolute()
                            .left(fraction(min))
                            .right(fraction(0))
                            .h_full()
                            .flex()
                            .items_center()
                            .child(
                                SliderIndicator::new(&state)
                                    .relative()
                                    .w_full()
                                    .h(theme.scaled_px(slider_css::TRACK_HEIGHT))
                                    .child(
                                        SliderThumb::new(&state)
                                            .absolute()
                                            .top(theme.scaled_px(-5.))
                                            .left(thumb)
                                            .ml(theme.scaled_px(-8.))
                                            .w(theme.scaled_px(slider_css::GRABBER_WIDTH))
                                            .h(theme.scaled_px(slider_css::GRABBER_HEIGHT))
                                            .rounded(theme.scaled_px(slider_css::GRABBER_BORDER_RADIUS))
                                            .bg(theme.foreground)
                                            .border(theme.scaled_px(slider_css::GRABBER_BORDER_WIDTH))
                                            .border_color(if focus.is_focused(window) {
                                                theme.brand
                                            } else {
                                                theme.background_tertiary
                                            }),
                                    ),
                            ),
                    ),
            )
    }
}

fn voice_menu_row(
    id: &'static str,
    tag: &'static str,
    label: &'static str,
    checked: Option<bool>,
    theme: &Theme,
) -> Stateful<Div> {
    primitives::context_menu_item_shell(id, false, false, theme)
        .role(Role::Button)
        .aria_label(l10n::tr(label))
        .flx(tag)
        .child(div().min_w_0().child(l10n::tr(label)))
        .when_some(checked, |d, checked| {
            d.child(div().flex().justify_end().children(
                checked.then(|| Icon::new(AppIcon::Check).with_size(theme.rem(1.0)).text_color(theme.brand)),
            ))
        })
}

fn voice_menu_row_owned(
    id: impl Into<gpui_kit::ElementId>,
    tag: &'static str,
    label: String,
    checked: Option<bool>,
    theme: &Theme,
) -> Stateful<Div> {
    primitives::context_menu_item_shell(id, false, false, theme)
        .role(Role::Button)
        .aria_label(label.clone())
        .flx(tag)
        .child(div().min_w_0().truncate().child(label))
        .when_some(checked, |d, checked| {
            d.child(div().flex().justify_end().children(
                checked.then(|| Icon::new(AppIcon::Check).with_size(theme.rem(1.0)).text_color(theme.brand)),
            ))
        })
}

fn voice_menu_group_label(label: &'static str, theme: &Theme) -> AnyElement {
    primitives::context_menu_group_label(l10n::tr(label), theme).into_any_element()
}

fn voice_volume_presets(
    prefix: &'static str,
    volume: u16,
    is_input: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .gap_1()
        .px_2()
        .pb_1()
        .children([0u16, 50, 100, 150, 200].into_iter().map(|pct| {
            let sel_id = format!("{prefix}-{pct}");
            let debug_id = sel_id.clone();
            div()
                .id(SharedString::from(sel_id))
                .debug_selector(move || debug_id.clone())
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{pct}%")))
                .flex_1()
                .h(theme.scaled_px(26.))
                .rounded(theme.scaled_px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_xs()
                .when(volume == pct, |d| d.bg(theme.control_hover_bg).text_color(theme.brand))
                .hover(|style| style.bg(theme.control_hover_bg))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if is_input {
                        view.settings_set_voice_input_volume(pct, cx);
                    } else {
                        view.settings_set_voice_output_volume(pct, cx);
                    }
                }))
                .child(format!("{pct}%"))
        }))
        .into_any_element()
}

#[inline(never)]
fn popout_menu_row(
    id: &'static str,
    tag: &'static str,
    label: &'static str,
    user_id: Snowflake,
    source: crate::ui::call_popout::TilePopoutSource,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    primitives::context_menu_item_shell(id, false, false, theme)
        .role(Role::Button)
        .aria_label(l10n::tr(label))
        .flx(tag)
        .child(div().min_w_0().child(l10n::tr(label)))
        .on_click(cx.listener(move |view, _, _, cx| {
            close_context_menu(view, cx);
            view.open_tile_popout(user_id, source, cx);
        }))
        .into_any_element()
}

#[inline(never)]
pub(crate) fn render_context_menu(
    view: &ClientView,
    viewport: Size<Pixels>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Option<AnyElement> {
    let menu = view.voice_context_menu.as_ref()?;
    let margin = theme.scaled_px(18.);
    let width = theme.scaled_px(280.).min((viewport.width - margin).max(px(1.)));
    let anchor = menu.anchor;
    let handle = cx.entity().downgrade();
    let dismiss = move |_: &mut Window, cx: &mut App| {
        let _ = handle.update(cx, close_context_menu);
    };
    let row = |id: &'static str, tag: &'static str, label: &'static str, checked: Option<bool>| {
        voice_menu_row(id, tag, label, checked, theme)
    };

    let content = primitives::context_menu_shell(theme)
        .id("voice-context-menu")
        .debug_selector(|| "voice-context-menu".to_owned())
        .w(width)
        .max_h((viewport.height - margin).max(px(1.)))
        .overflow_y_scroll()
        .border_0()
        .text_sm()
        .text_color(theme.foreground);

    let content = match menu.kind {
        VoiceMenuKind::InputSettings | VoiceMenuKind::OutputSettings => {
            let input = matches!(menu.kind, VoiceMenuKind::InputSettings);
            let (devices, selected, volume) = if input {
                (
                    view.audio_devices.input_devices.clone(),
                    view.prefs.data.voice_input_device.clone(),
                    view.prefs.data.voice_input_volume,
                )
            } else {
                (
                    view.audio_devices.output_devices.clone(),
                    view.prefs.data.voice_output_device.clone(),
                    view.prefs.data.voice_output_volume,
                )
            };
            let mut m = content.flx(if input {
                "voice.voice-settings-menus.voice-input-settings-menu.voice-device-settings-menu"
            } else {
                "voice.voice-settings-menus.voice-output-settings-menu.voice-device-settings-menu"
            });
            m = m.child(voice_menu_group_label(if input { "Input device" } else { "Output device" }, theme));
            let selected_norm = selected.as_deref().filter(|s| *s != "default").map(ToOwned::to_owned);
            let mut options: Vec<(Option<String>, String)> = vec![(None, l10n::tr("Default"))];
            options.extend(devices.iter().map(|name| (Some(name.clone()), name.clone())));
            if let Some(name) = selected_norm.as_ref().filter(|name| !devices.contains(name)) {
                options.push((Some(name.clone()), name.clone()));
            }
            for (ix, (device, label)) in options.into_iter().enumerate() {
                let is_selected = device == selected_norm;
                let id = SharedString::from(format!("voice-menu-{}-device-{ix}", if input { "input" } else { "output" }));
                m = m.child(
                    voice_menu_row_owned(
                        id,
                        "voice.voice-settings-menus.audio-device-submenu.option",
                        label,
                        Some(is_selected),
                        theme,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        if input {
                            view.settings_set_voice_input_device(device.clone(), cx);
                        } else {
                            view.settings_set_voice_output_device(device.clone(), cx);
                        }
                    })),
                );
            }
            if input {
                m = m
                    .child(primitives::context_menu_separator(theme))
                    .child(voice_menu_group_label("Input profile", theme));
                let current_mode = view.prefs.data.voice_processing_mode.clone();
                for (value, label) in [
                    ("voice", "Focused voice"),
                    ("studio", "Direct input"),
                    ("custom", "Custom"),
                ] {
                    let selected_mode = current_mode == value;
                    let value_owned = value.to_owned();
                    m = m.child(
                        row(
                            match value {
                                "voice" => "voice-input-profile-voice",
                                "studio" => "voice-input-profile-studio",
                                _ => "voice-input-profile-custom",
                            },
                            "voice.voice-settings-menus.input-profile-submenu.option",
                            label,
                            Some(selected_mode),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.apply_settings_effect(
                                SettingsEffect::VoiceProcessingModeChanged(value_owned.clone()),
                                window,
                                cx,
                            );
                        })),
                    );
                }
            }
            if input {
                let ptt = view.prefs.data.voice_push_to_talk;
                m = m
                    .child(primitives::context_menu_separator(theme))
                    .child(
                        row(
                            "voice-input-push-to-talk",
                            "voice.voice-settings-menus.voice-audio-settings-menu.push-to-talk",
                            "Push-to-talk",
                            Some(ptt),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.apply_settings_effect(
                                SettingsEffect::VoicePushToTalkChanged(!ptt),
                                window,
                                cx,
                            );
                        })),
                    );
            }
            m = m
                .child(primitives::context_menu_separator(theme))
                .child(voice_menu_group_label(
                    if input { "Input volume" } else { "Output volume" },
                    theme,
                ))
                .child(div().px_2().pb_1().text_xs().text_color(theme.muted_foreground).child(format!("{volume}%")))
                .child(voice_volume_presets(
                    if input { "voice-menu-input" } else { "voice-menu-output" },
                    volume,
                    input,
                    theme,
                    cx,
                ))
                .child(primitives::context_menu_separator(theme))
                .child(
                    row(
                        "voice-menu-settings",
                        "voice.voice-settings-menus.voice-settings-menu-item",
                        "Voice settings",
                        None,
                    )
                    .on_click(cx.listener(|view, _, window, cx| {
                        close_context_menu(view, cx);
                        view.open_voice_settings(window, cx);
                    })),
                );
            m
        }
        VoiceMenuKind::Connection => content
            .flx("voice.voice-connection-status.handle-voice-connection-status-context-menu.menu-group")
            .child(row("voice-show-call-avatars", "voice.voice-connection-status.handle-voice-connection-status-context-menu.checkbox-item", "Show call avatars", Some(view.voice_show_call_avatars))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.voice_show_call_avatars = !view.voice_show_call_avatars;
                    close_context_menu(view, cx);
                })))
            .child(row("voice-show-connection-id", "voice.voice-connection-status.handle-voice-connection-status-context-menu.checkbox-item--2", "Show connection ID", Some(view.voice_show_connection_id))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.voice_show_connection_id = !view.voice_show_connection_id;
                    view.prefs.set_show_voice_connection_id(view.voice_show_connection_id);
                    close_context_menu(view, cx);
                }))),
        VoiceMenuKind::Camera => {
            let selected_cam = view.prefs.data.camera_device.clone();
            let devices = view.voice.camera_devices.clone();
            let mut m = content
                .flx("voice.voice-connection-status.open-camera-settings-menu.voice-camera-settings-menu")
                .child(
                    row(
                        "voice-camera-device-default",
                        "voice.voice-settings-menus.voice-camera-settings-menu.voice-camera-device-submenu",
                        "Default camera",
                        Some(selected_cam.is_none()),
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.select_camera_device(None, cx);
                    })),
                );
            for (idx, dev) in devices.into_iter().enumerate() {
                let is_sel = selected_cam.as_deref() == Some(dev.id.as_str());
                let dev_id = dev.id.clone();
                let dev_name = dev.name.clone();
                m = m.child(
                    primitives::context_menu_item_shell(("voice-camera-device-item", idx), false, false, theme)
                        .text_color(theme.foreground)
                        .child(div().min_w_0().truncate().child(dev_name))
                        .when(is_sel, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .child(Icon::new(AppIcon::Check).with_size(theme.rem(1.0)).text_color(theme.accent)),
                            )
                        })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.select_camera_device(Some(dev_id.clone()), cx);
                        })),
                );
            }
            m.child(row("voice-mirror-camera", "voice.voice-settings-menus.voice-camera-settings-menu.checkbox-item.mirror-camera", "Mirror camera", Some(view.prefs.data.mirror_camera))
                .on_click(cx.listener(|view, _, window, cx| {
                    close_context_menu(view, cx);
                    view.apply_settings_effect(SettingsEffect::MirrorCameraChanged(!view.prefs.data.mirror_camera), window, cx);
                })))
            .child(row("voice-preview-camera", "voice.voice-settings-menus.voice-camera-settings-menu.menu-item.close", "Preview camera", None)
                .on_click(cx.listener(|view, _, window, cx| {
                    close_context_menu(view, cx);
                    view.open_camera_preview_modal(window, cx);
                })))
            .child(row("voice-camera-video-settings", "voice.voice-settings-menus.voice-camera-settings-menu.menu-item.close--2", "Video settings", None)
                .on_click(cx.listener(|view, _, window, cx| {
                    close_context_menu(view, cx);
                    view.open_voice_video_settings(window, cx);
                })))
        }
        VoiceMenuKind::ScreenShare => {
            let mut m = content;
            if view.voice.self_stream {
                m = m
                    .flx("voice.voice-control-bar.render-screen-share-menu.active-screen-share-menu")
                    .child(
                        row("voice-share-stop", "voice.active-screen-share-menu.stop", "Stop streaming", None)
                            .text_color(theme.danger)
                            .on_click(cx.listener(|view, _, _, cx| {
                                close_context_menu(view, cx);
                                view.backend.stop_screen_share();
                                view.error = None;
                                view.set_voice(view.backend.voice_snapshot());
                                cx.notify();
                            })),
                    )
                    .child(
                        row("voice-share-change", "voice.active-screen-share-menu.change", "Change stream", None)
                            .on_click(cx.listener(|view, _, _, cx| {
                                close_context_menu(view, cx);
                                view.open_screen_share_picker(cx);
                            })),
                    )
                    .child(primitives::context_menu_separator(theme));
            }
            m.child(
                row("voice-share-quality", "voice.stream-settings-menu-content.menu-item-submenu", "Stream quality", None)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.show_voice_context_menu(VoiceMenuKind::ScreenShareQuality, anchor, cx);
                    })),
            )
            .child(primitives::context_menu_separator(theme))
            .child(
                row(
                    "voice-share-settings",
                    "voice.voice-control-bar.render-screen-share-menu.menu-item.open-video-settings",
                    "Screen share settings",
                    None,
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    close_context_menu(view, cx);
                    view.open_voice_video_settings(window, cx);
                })),
            )
        }
        VoiceMenuKind::ScreenShareQuality => {
            let prefs = &view.prefs.data;
            let mut m = content
                .flx("voice.voice-settings-menus.voice-more-options-menu.menu-group")
                .child(voice_menu_group_label("Streaming mode", theme));
            for (mode, label) in [
                ("gaming", "Gaming"),
                ("screenshare", "Screen share"),
                ("custom", "Custom"),
            ] {
                let selected = prefs.streaming_mode == mode;
                let mode_owned = mode.to_owned();
                m = m.child(
                    voice_menu_row_owned(
                        SharedString::from(format!("voice-quality-mode-{mode}")),
                        "voice.stream-settings-menu-content.menu-item-radio.mode-select",
                        l10n::tr(label),
                        Some(selected),
                        theme,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.apply_stream_quality_mode(&mode_owned, cx);
                    })),
                );
            }
            m = m
                .child(primitives::context_menu_separator(theme))
                .child(voice_menu_group_label("Resolution", theme));
            for (res, label) in [("720p", "720p"), ("1080p", "1080p"), ("1440p", "1440p"), ("source", "Source")] {
                let selected = prefs.video_resolution == res;
                let res_owned = res.to_owned();
                m = m.child(
                    voice_menu_row_owned(
                        SharedString::from(format!("voice-quality-res-{res}")),
                        "voice.stream-settings-menu-content.menu-item-radio.resolution-select",
                        l10n::tr(label),
                        Some(selected),
                        theme,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.apply_stream_quality_settings(Some(res_owned.clone()), None, cx);
                    })),
                );
            }
            m = m
                .child(primitives::context_menu_separator(theme))
                .child(voice_menu_group_label("Frame rate", theme));
            for fps in [15u8, 30, 60] {
                let selected = prefs.video_fps == fps;
                m = m.child(
                    voice_menu_row_owned(
                        SharedString::from(format!("voice-quality-fps-{fps}")),
                        "voice.stream-settings-menu-content.menu-item-radio.frame-rate-select",
                        format!("{fps} FPS"),
                        Some(selected),
                        theme,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.apply_stream_quality_settings(None, Some(fps), cx);
                    })),
                );
            }
            if view.voice.self_stream {
                m = m
                    .child(primitives::context_menu_separator(theme))
                    .child(
                        row(
                            "voice-share-system-audio",
                            "voice.stream-settings-menu-content.checkbox-item",
                            "Share system audio",
                            Some(view.voice.screen_share_audio),
                        )
                        .on_click(cx.listener(|view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.toggle_screen_share_audio(cx);
                        })),
                    );
            }
            m
        }
        VoiceMenuKind::MoreOptions => content
            .flx("voice.voice-settings-menus.voice-more-options-menu.menu-group")
            .child(
                row(
                    "voice-more-grid",
                    "voice.voice-settings-menus.voice-more-options-menu.checkbox-item",
                    "Grid view",
                    Some(view.voice_stream_grid),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.voice_stream_grid = !view.voice_stream_grid;
                    cx.notify();
                })),
            )
            .child(
                row(
                    "voice-more-own-camera",
                    "voice.voice-settings-menus.voice-more-options-menu.checkbox-item--2",
                    "Show my own camera",
                    Some(!view.voice_hide_my_camera),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.voice_hide_my_camera = !view.voice_hide_my_camera;
                    cx.notify();
                })),
            )
            .child(
                row(
                    "voice-more-own-screen",
                    "voice.voice-settings-menus.voice-more-options-menu.checkbox-item.show-my-screen-share",
                    "Show my screen share",
                    Some(view.voice_show_my_screen_share),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.voice_show_my_screen_share = !view.voice_show_my_screen_share;
                    cx.notify();
                })),
            )
            .child(
                row(
                    "voice-more-non-video",
                    "voice.voice-settings-menus.voice-more-options-menu.checkbox-item--3",
                    "Show non-video participants",
                    Some(view.voice_show_non_video_participants),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.voice_show_non_video_participants = !view.voice_show_non_video_participants;
                    cx.notify();
                })),
            )
            .child(primitives::context_menu_separator(theme))
            .child(
                row(
                    "voice-more-settings",
                    "voice.voice-settings-menus.voice-more-options-menu.menu-item.close",
                    "Voice & video settings",
                    None,
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    close_context_menu(view, cx);
                    view.open_voice_settings(window, cx);
                })),
            ),
        VoiceMenuKind::LocalScreenTile => {
            let self_uid = view.user.as_ref().map(|u| u.id);
            let focused = view.voice_focus_local_screen;
            content
                .flx("voice.voice-participant-tile.handle-context-menu.voice-stream-context-menu")
                .child(row(
                    "voice-local-stream-focus",
                    "voice.stream-context-menu.focus",
                    if focused { "Unfocus" } else { "Focus this screen" },
                    None,
                ).on_click(cx.listener(|view, _, _, cx| {
                    close_context_menu(view, cx);
                    view.toggle_local_screen_focus(cx);
                })))
                .child(row(
                    "voice-local-stream-show",
                    "voice.stream-context-menu.show-my-screen-share",
                    "Show my screen share",
                    Some(view.voice_show_my_screen_share),
                ).on_click(cx.listener(|view, _, _, cx| {
                    view.voice_show_my_screen_share = !view.voice_show_my_screen_share;
                    close_context_menu(view, cx);
                })))
                .child(row(
                    "voice-local-stream-pause-inactive",
                    "voice.stream-context-menu.pause-preview-inactive",
                    "Pause preview when inactive",
                    Some(view.prefs.data.pause_own_screen_share_preview_on_unfocus),
                ).on_click(cx.listener(|view, _, _, cx| {
                    let next = !view.prefs.data.pause_own_screen_share_preview_on_unfocus;
                    view.prefs.set_pause_own_screen_share_preview_on_unfocus(next);
                    close_context_menu(view, cx);
                })))
                .child(row("voice-local-stream-change", "voice.active-screen-share-menu.change", "Change stream", None)
                    .on_click(cx.listener(|view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.open_screen_share_picker(cx);
                    })))
                .child(row("voice-local-stream-stop", "voice.active-screen-share-menu.stop", "Stop streaming", None)
                    .text_color(theme.danger)
                    .on_click(cx.listener(|view, _, _, cx| {
                        close_context_menu(view, cx);
                        if view.voice.self_stream {
                            view.handle_screen_share_button(cx);
                        }
                    })))
                .when_some(self_uid, |c, uid| {
                    c.child(row("voice-local-stream-stats", "voice.stream-context-menu.copy-stats", "Copy stats JSON", None)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.copy_stream_stats_json(uid, cx);
                        })))
                })
        }
        VoiceMenuKind::ParticipantTile(user_id) | VoiceMenuKind::ParticipantAvatar(user_id) => {
            let is_tile = matches!(menu.kind, VoiceMenuKind::ParticipantTile(_));
            return Some(overlay::popover(
                render_participant_context_menu(view, is_tile, user_id, anchor, content, theme, cx),
                anchor,
                theme,
                dismiss,
            ));
        }
        VoiceMenuKind::DisableScreenSharePopouts => content
            .flx("voice.pi-p-overlay.context-menu.menu-group")
            .child(row("voice-pip-disable", "voice.pi-p-overlay.context-menu.disable-screen-share-pip.menu-item", "Disable screen share picture-in-picture popouts", None)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.voice_context_menu = Some(VoiceContextMenu {
                        kind: VoiceMenuKind::ConfirmDisableScreenSharePopouts,
                        anchor,
                    });
                    cx.notify();
                }))),
        VoiceMenuKind::EnableScreenSharePopouts => content
            .child(row("voice-pip-enable", "voice.pi-p-overlay.context-menu.enable-screen-share-pip.menu-item", "Enable screen share picture-in-picture popouts", None)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.voice_screen_share_pip_enabled = true;
                    view.prefs.set_disable_screen_share_pip_popout(false);
                    close_context_menu(view, cx);
                }))),
        VoiceMenuKind::ConfirmDisableScreenSharePopouts => {
            let confirmation = div()
                .p(theme.scaled_px(modal_css::LAYOUT_PADDING))
                .flex()
                .flex_col()
                .gap_3()
                .flx("voice.disable-screen-share-pi-p-confirm-modal.modal-root")
                .child(div().font_weight(FontWeight::SEMIBOLD).child(l10n::tr("Disable screen share picture-in-picture popouts?")))
                .child(div().text_sm().child(l10n::tr("The stream will move to the call view. You can turn popouts back on from the stream’s context menu.")))
                .child(div().flex().justify_end().gap(theme.scaled_px(modal_css::LAYOUT_FOOTER_GAP))
                    .child(Button::new("voice-pip-cancel").label(l10n::tr("Cancel"))
                        .on_click(cx.listener(|view, _, _, cx| close_context_menu(view, cx))))
                    .child(Button::new("voice-pip-confirm").primary().label(l10n::tr("Disable popouts"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.voice_screen_share_pip_enabled = false;
                            view.prefs.set_disable_screen_share_pip_popout(true);
                            close_context_menu(view, cx);
                            view.open_voice_stage(cx);
                        }))));
            return Some(overlay::modal_sized(confirmation, overlay::ModalSize::Small, theme, dismiss));
        }
    };
    Some(overlay::popover(content, anchor, theme, dismiss))
}

#[inline(never)]
fn render_participant_context_menu(
    view: &ClientView,
    is_tile: bool,
    user_id: Snowflake,
    anchor: Point<Pixels>,
    content: Stateful<Div>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let row = |id: &'static str, tag: &'static str, label: &'static str, checked: Option<bool>| {
        voice_menu_row(id, tag, label, checked, theme)
    };
    let is_self = view.user.as_ref().is_some_and(|user| user.id == user_id);
    let guild_id = view.voice.guild_id;
    let member = view
        .voice
        .channel_members
        .values()
        .find(|m| m.user_id == user_id);
    let member_present = member.is_some();
    let member_mute = member.is_some_and(|m| m.mute);
    let member_deaf = member.is_some_and(|m| m.deaf);
    let member_connection_id = member.and_then(|m| m.connection_id.clone());
    let member_channel_id = member.map(|m| m.channel_id).or(view.voice.channel_id);
    let (can_server_mute, can_server_deafen, can_move, move_targets, dm_ring_state) = {
        let state = view.backend.state();
        if let Some(gid) = guild_id
            && member_present
        {
            let can_mute = state.can_mute_member(gid, user_id);
            let can_deaf = state.can_deafen_member(gid, user_id);
            let can_mv = state.can_move_member(gid, user_id);
            let targets = if is_self || can_mv {
                let mut list: Vec<(i32, Snowflake, String)> = state
                    .channels
                    .values()
                    .filter(|ch| {
                        ch.guild_id == Some(gid)
                            && ch.kind == ChannelKind::GuildVoice
                            && Some(ch.id) != member_channel_id
                    })
                    .map(|ch| {
                        (
                            ch.position,
                            ch.id,
                            ch.name.clone().unwrap_or_else(|| ch.id.to_string()),
                        )
                    })
                    .collect();
                list.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                list
            } else {
                Vec::new()
            };
            (can_mute, can_deaf, can_mv, targets, None)
        } else if guild_id.is_none() && !is_self && !member_present {
            let ring_state = member_channel_id
                .or(view.selected_channel)
                .and_then(|ch_id| {
                    let ch = state.channels.get(&ch_id)?;
                    if !matches!(ch.kind, ChannelKind::Dm | ChannelKind::GroupDm) {
                        return None;
                    }
                    let is_ringing = state
                        .calls
                        .get(&ch_id)
                        .is_some_and(|call| call.ringing.contains(&user_id));
                    Some((ch_id, is_ringing))
                });
            (false, false, false, Vec::new(), ring_state)
        } else {
            (false, false, false, Vec::new(), None)
        }
    };
    let entrance_muted = view.prefs.is_entrance_sound_muted(user_id);
    let entrance_volume = view.prefs.entrance_sound_volume(user_id);
    let conn_id_for_move = member_connection_id.clone();
    let conn_id_for_disconnect = member_connection_id;
    let member_streaming = if is_self {
        view.voice.self_stream
    } else {
        member.is_some_and(|m| m.self_stream)
    };
    let stream_track = view.voice.published_tracks.iter().find(|t| {
        matches!(
            t.source,
            crate::backend::voice::VoiceTrackSource::ScreenShare
                | crate::backend::voice::VoiceTrackSource::Camera
        ) && crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id)
    }).cloned();
    let has_camera_track = view.voice.published_tracks.iter().any(|t| {
        t.source == crate::backend::voice::VoiceTrackSource::Camera
            && crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id)
    });
    let has_screen_share_track = view.voice.published_tracks.iter().any(|t| {
        t.source == crate::backend::voice::VoiceTrackSource::ScreenShare
            && crate::backend::voice::parse_participant_user_id(&t.participant_identity) == Some(user_id)
    });
    let can_popout = view.voice.channel_id.is_some()
        && view.voice.state != crate::backend::voice::VoiceConnectionState::Disconnected
        && member_channel_id.is_some();
    let camera_live = (is_self && view.voice.self_video) || has_camera_track;
    let tile_popout_source = if camera_live {
        crate::ui::call_popout::TilePopoutSource::Camera
    } else {
        crate::ui::call_popout::TilePopoutSource::User
    };
    let tile_popout_label = if camera_live { "Pop out video" } else { "Pop out user" };
    let is_watching = stream_track
        .as_ref()
        .is_some_and(|t| {
            view.voice.watched_video_track.as_ref() == Some(t)
                || view.voice.watched_video_tracks.iter().any(|w| w.track_sid == t.track_sid)
        });
    let can_add_stream = !is_self
        && !is_watching
        && view.voice.watched_video_track.is_some()
        && stream_track.is_some();
    let is_focused = if is_self {
        view.voice_focus_local_screen
    } else {
        is_watching && !view.voice_stream_grid && !view.voice_focus_local_screen
    };
    let track_for_watch = stream_track.clone();
    let track_for_add = stream_track.clone();
    let track_for_focus = stream_track.clone();
    content
        .flx(if is_tile {
            "voice.voice-participant-tile.handle-context-menu.voice-participant-context-menu"
        } else {
            "voice.voice-participant-avatar-list.handle-context-menu.voice-participant-context-menu"
        })
        .child(row("voice-participant-profile", "voice.participant-context-menu.view-profile", "View Profile", None)
            .on_click(cx.listener(move |view, _, window, cx| {
                close_context_menu(view, cx);
                view.open_profile(user_id, guild_id, anchor, window, cx);
            })))
        .when(!is_self && (member_streaming || stream_track.is_some()), |content| {
            content
                .child(row(
                    "voice-stream-watch-toggle",
                    "voice.stream-context-menu.watch-toggle",
                    if is_watching { "Stop watching" } else { "Watch stream" },
                    None,
                ).on_click(cx.listener(move |view, _, _, cx| {
                    close_context_menu(view, cx);
                    if is_watching {
                        if let Some(track) = track_for_watch.clone() {
                            if view.voice.watched_video_track.as_ref() == Some(&track) {
                                view.toggle_watch_video_track(track, cx);
                            } else {
                                view.remove_watched_video_track(&track, cx);
                            }
                        }
                    } else if let Some(ch_id) = member_channel_id {
                        view.watch_and_focus_member_stream(ch_id, user_id, cx);
                    } else if let Some(track) = track_for_watch.clone() {
                        view.focus_stream_tile(track, cx);
                    }
                })))
                .when(can_add_stream, |c| {
                    c.child(row(
                        "voice-stream-add-watch",
                        "voice.stream-context-menu.add-stream",
                        "Keep watching and add stream",
                        None,
                    ).on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        if let Some(track) = track_for_add.clone() {
                            view.add_watch_video_track(track, cx);
                        }
                    })))
                })
                .child(row(
                    "voice-stream-focus-toggle",
                    "voice.stream-context-menu.focus",
                    if is_focused { "Unfocus" } else { "Focus this person" },
                    None,
                ).on_click(cx.listener(move |view, _, _, cx| {
                    close_context_menu(view, cx);
                    if let Some(track) = track_for_focus.clone() {
                        view.focus_stream_tile(track, cx);
                    } else if let Some(ch_id) = member_channel_id {
                        view.watch_and_focus_member_stream(ch_id, user_id, cx);
                    }
                })))
                .when(can_popout && (member_streaming || has_screen_share_track), |c| {
                    c.child(popout_menu_row(
                        "voice-stream-pop-out",
                        "voice.stream-context-menu.pop-out-stream",
                        "Pop out stream",
                        user_id,
                        crate::ui::call_popout::TilePopoutSource::ScreenShare,
                        theme,
                        cx,
                    ))
                })
        })
        .when(is_self, |content| {
            content
                .child(row("voice-participant-mic", "voice.participant-context-menu.mute-microphone", "Mute microphone", Some(view.voice.effective_muted()))
                    .on_click(cx.listener(|view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.toggle_voice_mute(cx);
                    })))
                .child(row("voice-participant-deafen", "voice.participant-context-menu.deafen", "Deafen", Some(view.voice.effective_deafened()))
                    .on_click(cx.listener(|view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.toggle_voice_deaf(cx);
                    })))
                .when(view.voice.self_stream, |c| {
                    c.child(row(
                        "voice-self-stream-focus",
                        "voice.stream-context-menu.focus",
                        if is_focused { "Unfocus" } else { "Focus this screen" },
                        None,
                    ).on_click(cx.listener(|view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.toggle_local_screen_focus(cx);
                    })))
                    .child(row(
                        "voice-self-stream-show",
                        "voice.stream-context-menu.show-my-screen-share",
                        "Show my screen share",
                        Some(view.voice_show_my_screen_share),
                    ).on_click(cx.listener(|view, _, _, cx| {
                        view.voice_show_my_screen_share = !view.voice_show_my_screen_share;
                        close_context_menu(view, cx);
                    })))
                    .child(row(
                        "voice-self-stream-pause",
                        "voice.stream-context-menu.pause-preview-inactive",
                        "Pause preview when inactive",
                        Some(view.prefs.data.pause_own_screen_share_preview_on_unfocus),
                    ).on_click(cx.listener(|view, _, _, cx| {
                        let next = !view.prefs.data.pause_own_screen_share_preview_on_unfocus;
                        view.prefs.set_pause_own_screen_share_preview_on_unfocus(next);
                        close_context_menu(view, cx);
                    })))
                    .child(row("voice-self-stream-change", "voice.active-screen-share-menu.change", "Change stream", None)
                        .on_click(cx.listener(|view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.open_screen_share_picker(cx);
                        })))
                    .child(row("voice-self-stream-stop", "voice.active-screen-share-menu.stop", "Stop streaming", None)
                        .text_color(theme.danger)
                        .on_click(cx.listener(|view, _, _, cx| {
                            close_context_menu(view, cx);
                            if view.voice.self_stream {
                                view.handle_screen_share_button(cx);
                            }
                        })))
                })
                .when(can_popout, |c| {
                    c.child(popout_menu_row(
                        "voice-self-pop-out",
                        "voice.participant-context-menu.pop-out",
                        tile_popout_label,
                        user_id,
                        tile_popout_source,
                        theme,
                        cx,
                    ))
                })
                .when(view.voice.self_video, |c| {
                    c.child(row(
                        "voice-self-hide-camera",
                        "voice.stream-context-menu.hide-camera",
                        if view.voice_hide_my_camera { "Show camera" } else { "Hide camera" },
                        Some(view.voice_hide_my_camera),
                    ).on_click(cx.listener(|view, _, _, cx| {
                        view.voice_hide_my_camera = !view.voice_hide_my_camera;
                        close_context_menu(view, cx);
                    })))
                })
        })
        .when(!is_self, |content| {
            content
                .child(
                    div()
                        .w_full()
                        .px_2()
                        .flx("voice.participant-context-menu.user-volume")
                        .child(div().pt_1().text_sm().child(l10n::tr(if member_streaming {
                            "Stream volume"
                        } else {
                            "User volume"
                        })))
                        .child(SettingsSlider {
                            id: "voice-participant-volume",
                            label: l10n::tr(if member_streaming { "Stream volume" } else { "User volume" }),
                            value: view.voice.user_volumes.get(&user_id).copied().unwrap_or(100),
                            range: 0..=200,
                            marks: (&[0, 100, 200][..]).into(),
                            mark_suffix: "%",
                            highlight_mark: Some(100),
                            live: false,
                            step: 10,
                            theme: theme.clone(),
                            view: cx.entity().downgrade(),
                            effect: SettingsEffect::VoiceUserVolumeChanged,
                        }),
                )
                .child(row("voice-participant-playback", "voice.participant-context-menu.mute-playback", "Mute playback", Some(view.voice.playback_muted_users.contains(&user_id)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.toggle_user_playback_mute(user_id, cx);
                    })))
                .child(row("voice-participant-mute-entrance", "voice.participant-context-menu.mute-entrance-sound", "Mute entrance sound", Some(entrance_muted))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.prefs.set_entrance_sound_muted(user_id, !entrance_muted);
                        close_context_menu(view, cx);
                    })))
                .child(
                    div()
                        .w_full()
                        .px_2()
                        .flx("voice.participant-context-menu.entrance-sound-volume")
                        .child(div().pt_1().text_sm().child(l10n::tr("Entrance sound volume")))
                        .child(EntranceSoundVolumeSlider {
                            user_id,
                            label: l10n::tr("Entrance sound volume"),
                            value: entrance_volume,
                            theme: theme.clone(),
                            view: cx.entity().downgrade(),
                        }),
                )
                .when(can_popout, |c| {
                    c.child(popout_menu_row(
                        "voice-participant-pop-out",
                        "voice.participant-context-menu.pop-out",
                        tile_popout_label,
                        user_id,
                        tile_popout_source,
                        theme,
                        cx,
                    ))
                })
                .when(has_camera_track || stream_track.is_some(), |c| {
                    c.child(row(
                        "voice-participant-disable-video",
                        "voice.stream-context-menu.disable-video-locally",
                        "Disable video locally",
                        Some(view.voice_locally_disabled_videos.contains(&user_id)),
                    ).on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.toggle_local_video_disable(user_id, cx);
                    })))
                })
                .when(member_streaming || stream_track.is_some(), |c| {
                    c.child(row("voice-stream-copy-stats", "voice.stream-context-menu.copy-stats", "Copy stats JSON", None)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let stats = serde_json::json!({
                                "user_id": user_id.0.to_string(),
                                "streaming": member_streaming,
                                "watching": is_watching,
                                "focused": is_focused,
                                "fps": view.watched_video_fps,
                                "track_sid": stream_track.as_ref().map(|t| t.track_sid.as_str()),
                            });
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(stats.to_string()));
                            close_context_menu(view, cx);
                        })))
                })
        })
        .when_some(dm_ring_state, |content, (dm_ch_id, is_ringing)| {
            let ring_label = if is_ringing { "Stop ringing" } else { "Ring" };
            content.child(
                row(
                    "voice-participant-dm-ring",
                    "voice.participant-context-menu.ring",
                    ring_label,
                    None,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    close_context_menu(view, cx);
                    if is_ringing {
                        view.stop_ringing_dm_user(dm_ch_id, user_id, cx);
                    } else {
                        view.ring_dm_user(dm_ch_id, user_id, cx);
                    }
                })),
            )
        })
        .when_some(guild_id, |content, gid| {
            content
                .when(can_server_mute, |c| {
                    c.child(
                        row(
                            "voice-participant-server-mute",
                            "voice.participant-context-menu.server-mute",
                            "Server mute",
                            Some(member_mute),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            let seq = view.next_moderation_seq();
                            let patch = GuildMemberPatch {
                                mute: Some(!member_mute),
                                ..Default::default()
                            };
                            view.backend.update_guild_member_moderation(seq, gid, user_id, false, patch, None);
                        })),
                    )
                })
                .when(can_server_deafen, |c| {
                    c.child(
                        row(
                            "voice-participant-server-deafen",
                            "voice.participant-context-menu.server-deafen",
                            "Server deafen",
                            Some(member_deaf),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            let seq = view.next_moderation_seq();
                            let patch = GuildMemberPatch {
                                deaf: Some(!member_deaf),
                                ..Default::default()
                            };
                            view.backend.update_guild_member_moderation(seq, gid, user_id, false, patch, None);
                        })),
                    )
                })
                .when(!move_targets.is_empty(), |c| {
                    let mut move_section = div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .pt_1()
                        .flx("voice.participant-context-menu.move-to")
                        .child(primitives::context_menu_group_label(l10n::tr("Move to"), theme));
                    for (idx, (_, target_ch_id, target_name)) in move_targets.iter().enumerate() {
                        let target_ch_id = *target_ch_id;
                        let conn_id = conn_id_for_move.clone();
                        move_section = move_section.child(
                            primitives::context_menu_item_shell(("voice-participant-move-target", idx), false, false, theme)
                                .role(Role::Button)
                                .aria_label(target_name.clone())
                                .child(div().min_w_0().truncate().child(target_name.clone()))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    close_context_menu(view, cx);
                                    if is_self {
                                        view.join_voice_channel(target_ch_id, cx);
                                    } else {
                                        let seq = view.next_moderation_seq();
                                        let patch = GuildMemberPatch {
                                            channel_id: Some(Some(target_ch_id)),
                                            connection_id: conn_id.clone(),
                                            ..Default::default()
                                        };
                                        view.backend.update_guild_member_moderation(
                                            seq, gid, user_id, false, patch, None,
                                        );
                                    }
                                })),
                        );
                    }
                    c.child(move_section)
                })
                .when(!is_self && can_move, |c| {
                    let conn_id = conn_id_for_disconnect.clone();
                    c.child(
                        row(
                            "voice-participant-disconnect",
                            "voice.participant-context-menu.disconnect",
                            "Disconnect",
                            None,
                        )
                        .text_color(theme.danger)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            let seq = view.next_moderation_seq();
                            let patch = GuildMemberPatch {
                                channel_id: Some(None),
                                connection_id: conn_id.clone(),
                                ..Default::default()
                            };
                            view.backend.update_guild_member_moderation(seq, gid, user_id, false, patch, None);
                        })),
                    )
                })
        })
        .child(row(
            "voice-show-non-video",
            "voice.stream-context-menu.show-non-video",
            "Show non-video participants",
            Some(view.voice_show_non_video_participants),
        ).on_click(cx.listener(|view, _, _, cx| {
            view.voice_show_non_video_participants = !view.voice_show_non_video_participants;
            close_context_menu(view, cx);
        })))
        .into_any_element()
}

/// Renders the 3-bar signal strength indicator (`SignalStrengthIcon.tsx`).
fn render_signal_strength_icon(color: Hsla, theme: &Theme) -> Stateful<Div> {
    div()
        .id("voice-signal-icon")
        .debug_selector(|| "voice-signal-icon".to_owned())
        .size(theme.scaled_px(voice_css::SIGNAL_ICON_WIDTH))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .flx("voice.voice-connection-status.voice-connection-status-inner.signal-icon")
        .child(
            div()
                .size(theme.scaled_px(voice_css::ICON_SMALL_WIDTH))
                .flex()
                .flex_row()
                .items_end()
                .justify_center()
                .gap(theme.scaled_px(1.5))
                .pb(theme.scaled_px(1.5))
                .flx("voice.signal-strength-icon.svg")
                .child(div().w(theme.scaled_px(2.5)).h(theme.scaled_px(5.)).rounded(theme.scaled_px(1.)).bg(color))
                .child(div().w(theme.scaled_px(2.5)).h(theme.scaled_px(9.)).rounded(theme.scaled_px(1.)).bg(color))
                .child(div().w(theme.scaled_px(2.5)).h(theme.scaled_px(13.)).rounded(theme.scaled_px(1.)).bg(color)),
        )
}

pub fn render(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> Option<impl IntoElement> {
    let (status_text, status_color, failure_detail): (SharedString, Hsla, Option<SharedString>) =
        match &view.voice.state {
            VoiceConnectionState::Disconnected => return None,
            VoiceConnectionState::Connecting => {
                (l10n::tr("Connecting...").into(), theme.status_connecting, None)
            }
            VoiceConnectionState::Connected => (l10n::tr("In voice chat").into(), theme.status_online, None),
            VoiceConnectionState::Reconnecting => {
                (l10n::tr("Connecting...").into(), theme.status_connecting, None)
            }
            VoiceConnectionState::Failed(reason) => (
                l10n::tr("Connection failed").into(),
                theme.danger,
                Some(reason.to_string().into()),
            ),
        };

    let channel_id = view.voice.channel_id;
    let channel_label: SharedString = channel_id
        .map(|id| view.voice_channel_name(id))
        .unwrap_or_default();
    let guild_label: Option<SharedString> = channel_id
        .and_then(|id| view.voice_guild_name(view.voice.guild_id, id));
    let is_connected = view.voice.state == VoiceConnectionState::Connected;
    let is_failed = matches!(view.voice.state, VoiceConnectionState::Failed(_));
    // `LocalParticipantControls.tsx` / `LocalParticipantControlsStateMachine.ts`.
    let local_media = crate::ui::voice_stage::voice_local_participant_control_state(view, is_connected);
    let camera_control_disabled = local_media.camera_disabled;
    let camera_label = local_media.camera_label.clone();
    let screen_share_control_disabled = local_media.screen_share_disabled;
    let share_label = local_media.screen_share_label.clone();
    let processing_label = l10n::tr(match (
        view.prefs.data.voice_processing_mode.as_str(),
        view.prefs.data.voice_noise_suppression_backend.as_str(),
    ) {
        ("studio", _) => "Audio processing (direct input, raw)",
        ("voice", _) => "Audio processing (focused voice)",
        ("custom", "deepfilternet" | "deep_filter" | "gtcrn" | "rnnoise") => {
            "Audio processing (custom, enhanced)"
        }
        ("custom", "off" | "none") => "Audio processing (custom, no suppression)",
        _ => "Audio processing (custom)",
    });
    let processing_active = match (
        view.prefs.data.voice_processing_mode.as_str(),
        view.prefs.data.voice_noise_suppression_backend.as_str(),
    ) {
        ("voice", _) => true,
        ("custom", backend) => !matches!(backend, "off" | "none"),
        _ => false,
    };
    let participants = channel_id
        .map(|cid| view.voice.members_in_channel(cid))
        .unwrap_or_default();

    Some(
        div()
            .id("voice-panel")
            .role(Role::Region)
            .aria_label(l10n::tr("Voice connection"))
            .debug_selector(|| "voice-panel".to_owned())
            .border_b_1()
            .border_color(theme.border)
            .flx("app.user-area.user-area-inner.voice-connection-wrapper")
            .child(
                voice_css::apply_voice_connection_container(div(), theme)
                    .flx("voice.voice-connection-status.voice-connection-status-inner.voice-connection-container")
                    // Row 1: `.statusRow` — Signal icon + status button on left, audio processing + disconnect icon buttons on right.
                    .child(
                        voice_css::apply_status_row(div(), theme)
                            .justify_between()
                            .flx("voice.voice-connection-status.voice-connection-status-inner.status-row")
                            .child(render_signal_strength_icon(status_color, theme).when(is_connected, |d| {
                                d.tooltip(move |window, cx| {
                                    Tooltip::new(SharedString::from(l10n::tr("Measuring latency..."))).build(window, cx)
                                })
                            }))
                            .child(
                                voice_css::apply_status_button(div(), theme)
                                    .id("voice-panel-status-btn")
                                    .role(Role::Button)
                                    .aria_label(l10n::tr("Voice connection"))
                                    .debug_selector(|| "voice-panel-status-btn".to_owned())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_voice_popout(VoicePopoutKind::Details, cx);
                                    }))
                                    .truncate()
                                    .text_color(status_color)
                                    .when(!is_failed, |d| {
                                        d.on_mouse_down(MouseButton::Right, open_context_menu(VoiceMenuKind::Connection, cx))
                                            .flx("voice.voice-connection-status.voice-connection-status-inner.status-button.voice-connection-status-context-menu")
                                    })
                                    .flx("voice.voice-connection-status.voice-connection-status-inner.focus-ring-wrapper")
                                    .child(status_text),
                            )
                            .child(
                                voice_css::apply_controls(div(), theme)
                                    .flx("voice.voice-connection-status.voice-connection-status-inner.controls")
                                    .when(!is_failed, |d| {
                                        let button = voice_css::apply_control_button(div(), theme);
                                        let button = if processing_active {
                                            voice_css::apply_control_button_selected(button, theme)
                                        } else {
                                            button
                                        };
                                        d.child(
                                            button
                                                .id("voice-noise-suppression-btn")
                                                .role(Role::Button)
                                                .aria_label(processing_label.clone())
                                                .aria_selected(processing_active)
                                                .tooltip(move |window, cx| Tooltip::new(processing_label.clone()).build(window, cx))
                                                .debug_selector(|| "voice-noise-suppression-btn".to_owned())
                                                .when(!processing_active, |b| b.hover(|s| s.bg(theme.control_hover_bg)))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.open_audio_processing_modal(window, cx);
                                                }))
                                                .flx("voice.voice-connection-status.audio-processing-button.control-button.click")
                                                .flx("voice.voice-connection-status.audio-processing-button.tooltip")
                                                .child(
                                                    Icon::new(AppIcon::Waveform)
                                                        .with_size(theme.scaled_px(voice_css::ICON_WIDTH))
                                                        .text_color(if processing_active {
                                                            theme.foreground
                                                        } else {
                                                            theme.muted_foreground
                                                        }),
                                                ),
                                        )
                                    })
                                    .when(is_failed, |d| {
                                        d.child(
                                            div()
                                                .id("voice-retry-tooltip")
                                                .flx("voice.voice-connection-status.failed-voice-connection-status.tooltip-retry")
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(SharedString::from(l10n::tr("Try again"))).build(window, cx)
                                                })
                                                .child(
                                                    voice_css::apply_control_button(div(), theme)
                                                        .id("voice-retry-btn")
                                                        .role(Role::Button)
                                                        .aria_label(l10n::tr("Try again"))
                                                        .debug_selector(|| "voice-retry-btn".to_owned())
                                                        .hover(|s| s.bg(theme.control_hover_bg))
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            if let Some(cid) = channel_id {
                                                                this.join_voice_channel(cid, cx);
                                                            }
                                                        }))
                                                        .flx("voice.voice-connection-status.failed-voice-connection-status.retry-button")
                                                        .child(
                                                            Icon::new(AppIcon::ArrowClockwise)
                                                                .with_size(theme.scaled_px(voice_css::ICON_WIDTH))
                                                                .text_color(theme.muted_foreground),
                                                        ),
                                                ),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(if is_failed { "voice-dismiss-tooltip" } else { "voice-disconnect-tooltip" })
                                            .when(is_failed, |d| d.flx("voice.voice-connection-status.failed-voice-connection-status.tooltip-dismiss"))
                                            .when(!is_failed, |d| d.flx("voice.voice-connection-status.voice-connection-status-inner.tooltip--2"))
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(SharedString::from(if is_failed {
                                                    l10n::tr("Dismiss")
                                                } else {
                                                    l10n::tr("Disconnect")
                                                }))
                                                .build(window, cx)
                                            })
                                            .child(
                                                voice_css::apply_control_button(div(), theme)
                                                    .id("voice-disconnect-btn")
                                                    .role(Role::Button)
                                                    .aria_label(if is_failed {
                                                        l10n::tr("Dismiss")
                                                    } else {
                                                        l10n::tr("Disconnect")
                                                    })
                                                    .debug_selector(|| "voice-disconnect-btn".to_owned())
                                                    .hover(|s| s.bg(theme.control_hover_bg))
                                                    .on_click(cx.listener(|this, _, _, cx| this.leave_voice_channel(cx)))
                                                    .flx("voice.voice-connection-status.voice-connection-status-inner.control-button")
                                                    .child(
                                                        Icon::new(if is_failed {
                                                            AppIcon::X
                                                        } else {
                                                            AppIcon::PhoneX
                                                        })
                                                        .with_size(theme.scaled_px(voice_css::ICON_WIDTH))
                                                        .text_color(theme.muted_foreground),
                                                    ),
                                            ),
                                    ),
                            ),
                    )
                    // Row 2: `.connectionInfo` — `{channelName} / {guildName}` + connection id + speaking avatar stack.
                    .child(
                        voice_css::apply_connection_info(div(), theme)
                            .flx("voice.voice-connection-status.voice-connection-status-inner.connection-info")
                            .when(!channel_label.is_empty(), |d| {
                                d.child(
                                    voice_css::apply_channel_source_row(div(), theme)
                                        .h(theme.rem(1.0))
                                        .flx("voice.voice-connection-status.voice-connection-status-inner.channel-source-row")
                                        .child(
                                            voice_css::apply_channel_source_link(div(), theme)
                                                .id("voice-channel-source-link")
                                                .debug_selector(|| "voice-channel-source-link".to_owned())
                                                .on_click(cx.listener(|this, _, _, cx| this.open_voice_stage(cx)))
                                                .when(!is_failed, |d| {
                                                    d.on_mouse_down(MouseButton::Right, open_context_menu(VoiceMenuKind::Connection, cx))
                                                })
                                                .hover(|s| s.text_color(theme.foreground))
                                                .flx("voice.voice-connection-status.voice-connection-status-inner.channel-source-link.voice-connection-status-context-menu")
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .flx_text(
                                                            "voice.voice-connection-status.voice-connection-status-inner.channel-source-channel",
                                                            channel_label.to_string(),
                                                        )
                                                        .child(channel_label.clone()),
                                                )
                                                .when_some(guild_label.as_ref().filter(|g| !g.is_empty()), |r, g| {
                                                    r.child(
                                                        voice_css::apply_channel_source_separator(div(), theme)
                                                            .flx_text(
                                                                "voice.voice-connection-status.voice-connection-status-inner.channel-source-separator",
                                                                "/",
                                                            )
                                                            .child("/"),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .flx_text(
                                                                "voice.voice-connection-status.voice-connection-status-inner.channel-source-guild",
                                                                g.to_string(),
                                                            )
                                                            .child(g.clone()),
                                                    )
                                                }),
                                        ),
                                )
                            })
                            .when(is_connected && view.voice_show_connection_id, |d| {
                                let conn_text = view
                                    .voice
                                    .connection_id
                                    .as_deref()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("RTC Connected")
                                    .to_owned();
                                d.child(
                                    voice_css::apply_connection_id_row(div(), theme)
                                        .h(theme.rem(1.0))
                                        .flx("voice.voice-connection-status.voice-connection-status-inner.connection-id-row")
                                        .child(
                                            voice_css::apply_connection_id_icon(div(), theme)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .flx("voice.voice-connection-status.voice-connection-status-inner.connection-id-icon")
                                                .child(
                                                    Icon::new(AppIcon::Shield)
                                                        .with_size(theme.scaled_px(voice_css::DEVICE_ICON_WIDTH))
                                                        .text_color(theme.text_tertiary),
                                                ),
                                        )
                                        .child(
                                            voice_css::apply_connection_id_value(div(), theme)
                                                .flx("voice.voice-connection-status.voice-connection-status-inner.connection-id-value")
                                                .child(
                                                    div()
                                                        .id("voice-connection-id-tooltip")
                                                        .max_w_full()
                                                        .flx("voice.voice-connection-status.voice-connection-status-inner.tooltip--3")
                                                        .tooltip({
                                                            let tip = conn_text.clone();
                                                            move |window, cx| Tooltip::new(SharedString::from(tip.clone())).build(window, cx)
                                                        })
                                                        .child(
                                                            voice_css::apply_connection_id_value_text(div(), theme)
                                                                .truncate()
                                                                .flx_text(
                                                                    "voice.voice-connection-status.voice-connection-status-inner.connection-id-value-text",
                                                                    conn_text.clone(),
                                                                )
                                                                .child(conn_text),
                                                        ),
                                                ),
                                        ),
                                )
                            })
                            .when_some(failure_detail, |d, reason| {
                                d.child(
                                    // Wraps (no truncate): the missing-worker message lists the paths that were tried.
                                    div()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(theme.danger)
                                        .child(reason),
                                )
                            })
                            .when(view.voice.speak_denied, |d| {
                                d.child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.danger)
                                        .child(l10n::tr("Mic muted by permissions")),
                                )
                            })
                            .when(is_connected && view.voice_show_call_avatars && !participants.is_empty(), |d| {
                                let mut stack = div()
                                    .id("voice-channel-avatar-stack")
                                    .debug_selector(|| "voice-channel-avatar-stack".to_owned())
                                    .self_start()
                                    .h(theme.scaled_px(42.))
                                    .pt(theme.scaled_px(2.))
                                    .pb(theme.scaled_px(6.))
                                    .pr(theme.scaled_px(2.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.scaled_px(6.))
                                    .flx("voice.voice-connection-status.voice-connection-status-inner.channel-avatar-stack");
                                for member in participants.iter().take(4) {
                                    let name = view.voice_member_name(member.guild_id, member.user_id);
                                    let avatar_url = view.voice_member_avatar_url(member.guild_id, member.user_id);
                                    let speaking = view.voice.is_speaking(member.user_id)
                                        && !member.self_mute
                                        && !member.mute
                                        && !member.self_deaf
                                        && !member.deaf;
                                    let uid = member.user_id;
                                    stack = stack.child(
                                        div()
                                            .id(("voice-channel-avatar", uid.0))
                                            .on_mouse_down(MouseButton::Right, open_context_menu(VoiceMenuKind::ParticipantAvatar(uid), cx))
                                            .rounded_full()
                                            .border_2()
                                            .border_color(if speaking {
                                                theme.status_online
                                            } else {
                                                gpui_kit::transparent_black()
                                            })
                                            .flx("voice.voice-participant-avatar-list.render-avatar.stack-avatar")
                                            .child(render_avatar(
                                                AvatarSpec {
                                                    user_id: member.user_id,
                                                    avatar_url,
                                                    display_name: name,
                                                    size: 32.,
                                                    status: None,
                                                    status_border_bg: None,
                                                },
                                                theme,
                                            )),
                                    );
                                }
                                d.child(stack)
                            }),
                    )
                    // Row 3: `.mediaSection` (`LocalParticipantControls.tsx`) — 2-column grid of Camera + Screen Share icon buttons.
                    .when(!is_failed, |d| {
                        d.child(
                            voice_css::apply_media_section(div(), theme)
                                .w_full()
                                .flx("voice.voice-connection-status.voice-connection-status-inner.media-section")
                                .child(
                                    voice_css::apply_media_button(div(), theme)
                                        .id("voice-camera-btn")
                                        .role(Role::Button)
                                        .aria_label(camera_label.clone())
                                        .aria_toggled(if view.voice.self_video {
                                            gpui_kit::Toggled::True
                                        } else {
                                            gpui_kit::Toggled::False
                                        })
                                        .tooltip(move |window, cx| Tooltip::new(camera_label.clone()).build(window, cx))
                                        .debug_selector(|| "voice-camera-btn".to_owned())
                                        .when(view.voice.self_video, |b| {
                                            voice_css::apply_media_button_camera_active(b, theme)
                                        })
                                        .when(camera_control_disabled, |b| {
                                            voice_css::apply_media_button_disabled(b, theme)
                                        })
                                        .when(!camera_control_disabled, |b| {
                                            b.hover(|s| {
                                                if view.voice.self_video {
                                                    s.bg(theme.status_online.opacity(0.20))
                                                } else {
                                                    s.bg(theme.control_hover_bg)
                                                }
                                            })
                                            .on_mouse_down(MouseButton::Right, open_context_menu(VoiceMenuKind::Camera, cx))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if this.voice.self_video {
                                                    this.toggle_voice_camera(cx);
                                                } else {
                                                    this.open_camera_preview_modal(window, cx);
                                                }
                                            }))
                                        })
                                        .flx("voice.voice-connection-status.local-participant-controls.media-button.undefined")
                                        .flx("voice.voice-connection-status.local-participant-controls.tooltip")
                                        .child(
                                            Icon::new(if view.voice.self_video {
                                                AppIcon::VideoCameraFill
                                            } else {
                                                AppIcon::CameraSlash
                                            })
                                            .with_size(theme.scaled_px(voice_css::MEDIA_ICON_WIDTH))
                                            .text_color(if view.voice.self_video {
                                                theme.status_online
                                            } else {
                                                theme.muted_foreground
                                            }),
                                        ),
                                )
                                .child(
                                    voice_css::apply_media_button(div(), theme)
                                        .id("voice-share-btn")
                                        .role(Role::Button)
                                        .aria_label(share_label.clone())
                                        .aria_toggled(if view.voice.self_stream {
                                            gpui_kit::Toggled::True
                                        } else {
                                            gpui_kit::Toggled::False
                                        })
                                        .tooltip(move |window, cx| Tooltip::new(share_label.clone()).build(window, cx))
                                        .debug_selector(|| "voice-share-btn".to_owned())
                                        .when(view.voice.self_stream, |b| {
                                            voice_css::apply_media_button_screen_share_active(b, theme)
                                        })
                                        .when(screen_share_control_disabled, |b| {
                                            voice_css::apply_media_button_disabled(b, theme)
                                        })
                                        .when(!screen_share_control_disabled, |b| {
                                            b.hover(|s| {
                                                if view.voice.self_stream {
                                                    s.bg(theme.status_online.opacity(0.20))
                                                } else {
                                                    s.bg(theme.control_hover_bg)
                                                }
                                            })
                                            .on_click(cx.listener(|this, ev: &gpui_kit::ClickEvent, _, cx| {
                                                if this.voice.self_stream {
                                                    this.show_voice_context_menu(
                                                        VoiceMenuKind::ScreenShare,
                                                        ev.position(),
                                                        cx,
                                                    );
                                                } else {
                                                    this.open_screen_share_picker(cx);
                                                }
                                            }))
                                            .when(view.voice.self_stream, |b| {
                                                b.on_mouse_down(
                                                    MouseButton::Right,
                                                    open_context_menu(VoiceMenuKind::ScreenShare, cx),
                                                )
                                            })
                                        })
                                        .flx("voice.voice-connection-status.local-participant-controls.media-button.undefined")
                                        .flx("voice.voice-connection-status.local-participant-controls.tooltip--2")
                                        .child(
                                            Icon::new(AppIcon::MonitorPlay)
                                                .with_size(theme.scaled_px(voice_css::MEDIA_ICON_WIDTH))
                                                .text_color(if view.voice.self_stream {
                                                    theme.status_online
                                                } else {
                                                    theme.muted_foreground
                                                }),
                                        ),
                                ),
                        )
                    }),
            )
    )
}
