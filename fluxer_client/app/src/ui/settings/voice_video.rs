use super::*;
use gpui_kit::base::{
    Slider, SliderIndicator, SliderThumb, SliderTrack,
    slider::{SliderEvent, SliderState},
};
use gpui_kit::component::{
    IndexPath,
    searchable_list::SearchableVec,
    select::{Select, SelectEvent, SelectState},
};
use gpui_kit::{App, FocusHandle, ImageSource, IntoElement, ObjectFit, RenderOnce, WeakEntity, img};

use crate::css_generated::slider as slider_css;
use fluxer_client_core::rest::EntranceSoundScope;
use fluxer_client_core::state::Snowflake;

#[inline(never)]
fn render_camera_device_and_preview(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let cam_devices = view.voice.camera_devices.clone();
    let selected_cam_device = view.prefs.data.camera_device.clone();
    let cam_preview_running = view.voice.self_video || view.backend.is_camera_preview_running();
    let cam_preview_error = view.backend.camera_preview_error();
    let cam_preview_image = if view.voice.self_video {
        view.local_camera_preview.as_ref().map(|(_, img)| img.clone())
    } else {
        view.standalone_camera_preview.clone()
    };

    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(l10n::tr("Camera")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Select the camera used for video calls.")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new("settings-camera-refresh")
                                .ghost()
                                .small()
                                .label(l10n::tr("Refresh"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.backend.request_camera_devices();
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-camera-preview-btn".to_owned())
                                .child(
                                    Button::new("settings-camera-preview-btn")
                                        .small()
                                        .label(if cam_preview_running {
                                            l10n::tr("Stop preview")
                                        } else {
                                            l10n::tr("Preview camera")
                                        })
                                        .when(cam_preview_running, |b| b.danger())
                                        .when(!cam_preview_running, |b| b.primary())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if !this.voice.self_video {
                                                this.toggle_standalone_camera_preview(cx);
                                            }
                                        })),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .child({
                    let selected = selected_cam_device.is_none();
                    let mut btn = Button::new("settings-camera-dev-default")
                        .small()
                        .label(l10n::tr("Default"));
                    btn = if selected { btn.primary() } else { btn.ghost() };
                    btn.on_click(cx.listener(|this, _, window, cx| {
                        this.apply_settings_effect(
                            SettingsEffect::CameraDeviceChanged(None),
                            window,
                            cx,
                        );
                    }))
                })
                .children(cam_devices.into_iter().enumerate().map(|(idx, dev)| {
                    let selected = selected_cam_device.as_deref() == Some(dev.id.as_str());
                    let dev_id = dev.id.clone();
                    let mut btn = Button::new(SharedString::from(format!("settings-camera-dev-{idx}")))
                        .small()
                        .label(dev.name);
                    btn = if selected { btn.primary() } else { btn.ghost() };
                    btn.on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_settings_effect(
                            SettingsEffect::CameraDeviceChanged(Some(dev_id.clone())),
                            window,
                            cx,
                        );
                    }))
                })),
        )
        .child(
            div()
                .w(px(320.))
                .h(px(180.))
                .rounded(px(8.))
                .overflow_hidden()
                .border_1()
                .border_color(settings_border(theme))
                .flx("voice.camera-preview-modal.camera-preview-modal-content.video-preview")
                .bg(theme.background)
                .flex()
                .items_center()
                .justify_center()
                .when_some(cam_preview_image, |d, frame| {
                    d.child(
                        img(ImageSource::Render(frame))
                            .object_fit(ObjectFit::Cover)
                            .size_full(),
                    )
                })
                .when(!cam_preview_running && cam_preview_error.is_none(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Camera preview")),
                    )
                })
                .when(
                    cam_preview_running
                        && view.local_camera_preview.is_none()
                        && view.standalone_camera_preview.is_none(),
                    |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Starting camera preview...")),
                        )
                    },
                )
                .when_some(cam_preview_error, |d, err| {
                    d.child(div().px_3().text_xs().text_color(theme.danger).child(err))
                }),
        )
        .into_any_element()
}

fn voice_section(title: String, is_first: bool, content: AnyElement, theme: &Theme) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.))
        .pb(px(24.))
        .when(!is_first, |d| d.pt(px(24.)).border_t_1().border_color(settings_border(theme)))
        .flx("app.settings-section.section")
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flx("app.settings-section.section-header")
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .flx("app.settings-section.section-header-text")
                        .child(section_heading(title, theme)),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(20.))
                .flx("app.settings-section.section-content")
                .child(content),
        )
        .into_any_element()
}

fn voice_subsection(
    title: String,
    right_action: Option<AnyElement>,
    content: AnyElement,
    theme: &Theme,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flx("app.settings-tab-layout.settings-tab-section.subsection")
        .child(
            div()
                .w_full()
                .h(px(22.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .flx("app.settings-tab-layout.settings-tab-section.div")
                .child(
                    div()
                        .w_full()
                        .h(px(22.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .flx("app.settings-tab-layout.settings-tab-section.title-row")
                        .child(
                            div()
                                .text_size(px(15.))
                                .line_height(px(19.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .flx("app.settings-tab-layout.settings-tab-section.h4")
                                .child(title),
                        )
                        .when_some(right_action, |d, action| d.child(action)),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.))
                .flx("app.settings-tab-layout.settings-tab-section.div--2")
                .child(content),
        )
        .into_any_element()
}

pub(super) struct VoiceDeviceFlx {
    row: &'static str,
    text: &'static str,
    title_row: &'static str,
    label: &'static str,
    select_wrap: &'static str,
    select: &'static str,
}

const INPUT_DEVICE_FLX: VoiceDeviceFlx = VoiceDeviceFlx {
    row: "user.voice-tab.select.input-device-change.row",
    text: "user.voice-tab.select.input-device-change.text",
    title_row: "user.voice-tab.select.input-device-change.title-row",
    label: "user.voice-tab.select.input-device-change.label",
    select_wrap: "user.voice-tab.select.input-device-change.select-wrap",
    select: "user.voice-tab.select.input-device-change",
};

const OUTPUT_DEVICE_FLX: VoiceDeviceFlx = VoiceDeviceFlx {
    row: "user.voice-tab.select.update.row",
    text: "user.voice-tab.select.update.text",
    title_row: "user.voice-tab.select.update.title-row",
    label: "user.voice-tab.select.update.label",
    select_wrap: "user.voice-tab.select.update.select-wrap",
    select: "user.voice-tab.select.update",
};

#[derive(IntoElement)]
struct VoiceDeviceSelect {
    id: &'static str,
    label: String,
    default_label: String,
    devices: Vec<String>,
    selected: Option<String>,
    theme: Theme,
    view: WeakEntity<ClientView>,
    effect: fn(Option<String>) -> SettingsEffect,
}

impl RenderOnce for VoiceDeviceSelect {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selected = match self.selected.as_ref() {
            None => Some(IndexPath::new(0)),
            Some(name) => self
                .devices
                .iter()
                .position(|device| device == name)
                .map(|index| IndexPath::new(index + 1)),
        };
        let mut options = vec![self.default_label];
        options.extend(self.devices);
        let key = format!("{}-{options:?}", self.id);
        let view = self.view;
        let effect = self.effect;
        let state: Entity<SelectState<SearchableVec<String>>> = window.use_keyed_state(key, cx, move |window, cx| {
            let values = options.clone();
            cx.subscribe_in(
                &cx.entity(),
                window,
                move |state: &mut SelectState<SearchableVec<String>>, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if let SelectEvent::Confirm(_) = event {
                        if let Some(index) = state.selected_index(cx) {
                            let device = (index.row > 0).then(|| values[index.row].clone());
                            let _ = view.update(cx, |view, cx| view.apply_settings_effect(effect(device), window, cx));
                        }
                    }
                },
            )
            .detach();
            SelectState::new(SearchableVec::new(options), selected, window, cx).searchable(false)
        });

        Select::new(&state)
            .id(self.id)
            .accessibility_label(self.label)
            .placeholder(self.selected.unwrap_or_default())
            .w_full()
            .h(px(34.))
            .px(px(12.))
            .text_size(px(14.))
            .rounded(px(8.))
            .bg(self.theme.form_surface_background)
            .border_color(settings_border(&self.theme))
    }
}

/// `System default (<endpoint>)` when the OS default endpoint name is known.
pub(crate) fn system_default_label(default_device: Option<&str>) -> String {
    let base = l10n::tr("System default");
    match default_device.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{base} ({name})"),
        None => base,
    }
}

pub(super) fn voice_device_row(
    label: &str,
    device: Option<&str>,
    available_devices: &[String],
    default_device: Option<&str>,
    id_prefix: &'static str,
    flx: &VoiceDeviceFlx,
    theme: &Theme,
    make_select: fn(Option<String>) -> SettingsEffect,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let label_text = l10n::tr(label);
    div()
        .w_full()
        .h(px(44.))
        .py(px(4.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.))
        .flx(flx.row)
        .child(
            div()
                .w(px(180.))
                .flex_none()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(4.))
                .flx(flx.text)
                .child(
                    div()
                        .h(px(20.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .flx(flx.title_row)
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .flx(flx.label)
                                .child(label_text.clone()),
                        ),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(34.))
                .flex()
                .flex_col()
                .flx(flx.select_wrap)
                .child(div().w_full().h(px(34.)).debug_selector(move || id_prefix.to_owned()).flx(flx.select).child(VoiceDeviceSelect {
                    id: id_prefix,
                    label: label_text,
                    default_label: system_default_label(default_device),
                    devices: available_devices.to_vec(),
                    selected: device.map(str::to_owned),
                    theme: theme.clone(),
                    view: cx.entity().downgrade(),
                    effect: make_select,
                })),
        )
        .into_any_element()
}

#[derive(IntoElement)]
pub(crate) struct SettingsSlider {
    pub id: &'static str,
    pub label: String,
    pub value: u16,
    pub range: std::ops::RangeInclusive<u16>,
    pub marks: std::borrow::Cow<'static, [u16]>,
    /// Suffix printed after every mark number (`"%"` for volume sliders, empty for kbps/limits).
    pub mark_suffix: &'static str,
    /// Mark highlighted in the "online" colour (volume sliders use 100).
    pub highlight_mark: Option<u16>,
    /// Also emit `effect` continuously while dragging (not only on release).
    pub live: bool,
    pub step: u16,
    pub theme: Theme,
    pub view: WeakEntity<ClientView>,
    pub effect: fn(u16) -> SettingsEffect,
}

impl RenderOnce for SettingsSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let min = *self.range.start();
        let max = *self.range.end();
        let first = self.marks[0];
        let last = self.marks[self.marks.len() - 1];
        let live = self.live;
        let fraction = |value: u16| gpui_kit::relative(f32::from(value - first) / f32::from(last - first));
        let effect = self.effect;
        let view = self.view;
        let state = window.use_keyed_state((self.id, 0u32), cx, |window, cx| {
            cx.subscribe_in(&cx.entity(), window, move |_, _, event: &SliderEvent, window, cx| {
                let value = match event {
                    SliderEvent::Release(value) => value,
                    SliderEvent::Change(value) if live => value,
                    SliderEvent::Change(_) => return,
                };
                let _ = view.update(cx, |view, cx| {
                    view.apply_settings_effect(effect(value.end() as u16), window, cx)
                });
            })
            .detach();
            SliderState::new()
                .min(min.into())
                .max(max.into())
                .step(self.step.into())
                .default_value(f32::from(self.value))
        });
        let previous = window.use_keyed_state((self.id, 1u32), cx, |_, _| std::cell::Cell::new(self.value));
        if previous.read(cx).replace(self.value) != self.value && state.read(cx).value().end() != f32::from(self.value)
        {
            state.update(cx, |state, cx| state.set_value(f32::from(self.value), window, cx));
        }
        let focus = window.use_keyed_state((self.id, 2u32), cx, |_, cx| cx.focus_handle().tab_stop(true));
        let focus: FocusHandle = focus.read(cx).clone();
        let thumb = gpui_kit::relative(state.read(cx).percentage().end);
        let value = state.read(cx).value().end() as u16;
        let track_color = self.theme.background_modifier_accent.blend(self.theme.muted_foreground.opacity(0.45));
        let fill = gpui_kit::linear_gradient(
            90.,
            gpui_kit::linear_color_stop(self.theme.brand, 0.),
            gpui_kit::linear_color_stop(self.theme.brand.blend(self.theme.foreground.opacity(0.65)), 1.),
        );
        let highlight = self.highlight_mark;
        let suffix = self.mark_suffix;
        let marks = self.marks.iter().copied().map(|mark| {
            let color = if Some(mark) == highlight {
                self.theme.status_online
            } else {
                self.theme.foreground
            };
            div()
                .absolute()
                .left(fraction(mark))
                .when(mark != first, |d| d.ml(px(if mark == last { -28. } else { -14. })))
                .w(px(28.))
                .flex()
                .flex_col()
                .gap(px(slider_css::MARK_GAP))
                .when(mark == first, |d| d.items_start())
                .when(mark == last, |d| d.items_end())
                .when(mark != first && mark != last, |d| d.items_center())
                .child(
                    div()
                        .text_size(px(slider_css::MARK_VALUE_FONT_SIZE))
                        .line_height(px(slider_css::MARK_VALUE_LINE_HEIGHT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(format!("{mark}{suffix}")),
                )
                .child(
                    div()
                        .w(px(slider_css::MARK_DASH_WIDTH))
                        .h(px(slider_css::MARK_DASH_HEIGHT))
                        .rounded(px(slider_css::MARK_DASH_BORDER_RADIUS))
                        .bg(if Some(mark) == highlight { color } else { track_color }),
                )
        });

        div()
            .w_full()
            .h(px(50.))
            .px(px(slider_css::SLIDER_CONTROL_PADDING_INLINE))
            .debug_selector(move || self.id.to_owned())
            .flx("ui.slider.control")
            .child(div().relative().h(px(slider_css::MARKS_HEIGHT)).w_full().children(marks))
            .child(
                Slider::new(&state)
                    .track_focus(&focus)
                    .accessibility_label(self.label)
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
                            .bg(track_color),
                    )
                    .child(
                        div()
                            .absolute()
                            .w(fraction(value))
                            .h(px(slider_css::TRACK_HEIGHT))
                            .rounded(px(slider_css::TRACK_BORDER_RADIUS))
                            .bg(fill),
                    )
                    .child(
                        SliderTrack::new(&state)
                            .absolute()
                            .left(fraction(min))
                            .right(fraction(last - max + first))
                            .h_full()
                            .flex()
                            .items_center()
                            .child(
                                SliderIndicator::new(&state)
                                    .relative()
                                    .w_full()
                                    .h(px(slider_css::TRACK_HEIGHT))
                                    .child(
                                        SliderThumb::new(&state)
                                            .absolute()
                                            .top(px(-5.))
                                            .left(thumb)
                                            .ml(px(-8.))
                                            .w(px(slider_css::GRABBER_WIDTH))
                                            .h(px(slider_css::GRABBER_HEIGHT))
                                            .rounded(px(slider_css::GRABBER_BORDER_RADIUS))
                                            .bg(self.theme.foreground)
                                            .border(px(slider_css::GRABBER_BORDER_WIDTH))
                                            .border_color(if focus.is_focused(window) {
                                                self.theme.brand
                                            } else {
                                                self.theme.background_tertiary
                                            }),
                                    ),
                            ),
                    ),
            )
    }
}

pub(super) fn voice_volume_row(
    label: &str,
    volume: u16,
    slider_id: &'static str,
    reset_id: &'static str,
    div_flx: &'static str,
    row_flx: &'static str,
    label_flx: &'static str,
    theme: &Theme,
    make_effect: fn(u16) -> SettingsEffect,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let clamped = volume.clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME);
    div()
        .w_full()
        .min_h(px(86.))
        .flex()
        .flex_col()
        .flx(div_flx)
        .child(
            div()
                .w_full()
                .h(px(24.))
                .mb(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .flx(row_flx)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(16.))
                        .line_height(px(20.8))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .flx(label_flx)
                        .child(l10n::tr(label)),
                )
                .when(clamped != DEFAULT_VOICE_VOLUME, |d| {
                    d.child(
                        div().debug_selector(move || reset_id.to_owned()).child(
                            Button::new(reset_id)
                                .ghost()
                                .small()
                                .label(l10n::tr("Reset"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_settings_effect(make_effect(DEFAULT_VOICE_VOLUME), window, cx);
                                })),
                        ),
                    )
                }),
        )
        .child(SettingsSlider {
            id: slider_id,
            label: l10n::tr(label),
            value: clamped,
            range: MIN_VOICE_VOLUME..=MAX_VOICE_VOLUME,
            marks: (&[0u16, 50, 100, 150, 200][..]).into(),
            mark_suffix: "%",
            highlight_mark: Some(100),
            live: false,
            step: 10,
            theme: theme.clone(),
            view: cx.entity().downgrade(),
            effect: make_effect,
        })
        .into_any_element()
}

pub(super) fn render_voice_tab(
    view: &ClientView,
    active_section: Option<&'static str>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let active_in_dev = view
        .prefs
        .data
        .voice_input_device
        .clone()
        .unwrap_or_else(|| l10n::tr("System default"));
    let ptt_enabled = view.prefs.data.voice_push_to_talk;
    let ptt_delay = view.prefs.data.voice_ptt_release_delay_ms;
    let vad_auto = view.prefs.data.voice_vad_auto_threshold;
    let vad_threshold = view.prefs.data.voice_vad_threshold;
    let voice_profile = view.prefs.data.voice_processing_mode.as_str();
    let ns_backend = view.prefs.data.voice_noise_suppression_backend.as_str();
    let echo_cancel = view.prefs.data.voice_echo_cancellation;
    let auto_gain = view.prefs.data.voice_auto_gain_control;
    let mic_testing = view.mic_test_active;
    let cam_res = view.prefs.data.camera_resolution.as_str();
    let mirror_cam = view.prefs.data.mirror_camera;
    let stream_mode = view.prefs.data.streaming_mode.as_str();
    let vid_res = view.prefs.data.video_resolution.as_str();
    let vid_fps = view.prefs.data.video_fps;
    let vid_codec = view.prefs.data.video_codec.as_str();
    let vid_bitrate = view.prefs.data.video_bitrate_kbps;
    let hw_accel = view.prefs.data.video_hardware_acceleration;

    let ptt_delays: &[(u16, &str)] = &[
        (20, "20ms"),
        (100, "100ms"),
        (250, "250ms"),
        (500, "500ms"),
        (1000, "1.0s"),
        (2000, "2.0s"),
    ];
    let profiles: &[(&str, &str)] = &[
        ("voice", "Focused Voice"),
        ("studio", "Direct Input"),
        ("custom", "Custom"),
    ];
    let ns_backends: &[(&str, &str)] = &[
        ("off", "Off"),
        ("standard", "Standard (WebRTC)"),
        ("deepfilternet", "DeepFilterNet"),
    ];
    let camera_resolutions: &[(&str, &str)] = &[("480p", "480p"), ("720p", "720p"), ("1080p", "1080p")];
    let stream_presets: &[(&str, &str)] = &[
        ("screenshare", "Screen Share (1080p · 30 FPS)"),
        ("gaming", "Gaming (1080p · 60 FPS)"),
        ("custom", "Custom"),
    ];
    let video_resolutions: &[(&str, &str)] = &[
        ("480p", "480p"),
        ("720p", "720p"),
        ("1080p", "1080p"),
        ("1440p", "1440p"),
        ("source", "Source"),
    ];
    let video_fps_options: &[(u8, &str)] = &[(15, "15 FPS"), (30, "30 FPS"), (60, "60 FPS")];
    let video_codecs: &[(&str, &str)] = &[
        ("auto", "Auto"),
        ("h265", "H.265 / HEVC"),
        ("h264", "H.264"),
        ("vp9", "VP9"),
        ("vp8", "VP8"),
        ("av1", "AV1"),
    ];
    let bitrate_options: &[(u16, &str)] = &[
        (0, "Automatic"),
        (2000, "2 Mbps"),
        (4000, "4 Mbps"),
        (6000, "6 Mbps"),
        (8000, "8 Mbps"),
        (10000, "10 Mbps"),
        (15000, "15 Mbps"),
    ];

    // Real input level from `mic_meter.rs` while the test runs (not the saved input volume).
    let meter_fill = if mic_testing { view.mic_meter_level().clamp(0.02, 1.0) } else { 0.04 };
    let mic_error = if mic_testing { view.mic_meter_error() } else { None };

    let refresh_devices_btn = div().debug_selector(|| "voice-refresh-devices".to_owned()).child(
        Button::new("voice-refresh-devices")
            .ghost()
            .small()
            .label(l10n::tr("Refresh devices"))
            .accessibility_label(l10n::tr("Refresh devices"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.refresh_audio_devices(cx);
            })),
    );

    let devices_subsection = voice_subsection(
        l10n::tr("Input and output"),
        Some(refresh_devices_btn.into_any_element()),
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(voice_device_row(
                "Input device",
                view.prefs.data.voice_input_device.as_deref(),
                &view.audio_devices.input_devices,
                view.audio_devices.default_input.as_deref(),
                "voice-input-device",
                &INPUT_DEVICE_FLX,
                theme,
                SettingsEffect::VoiceInputDeviceChanged,
                cx,
            ))
            .child(voice_device_row(
                "Output device",
                view.prefs.data.voice_output_device.as_deref(),
                &view.audio_devices.output_devices,
                view.audio_devices.default_output.as_deref(),
                "voice-output-device",
                &OUTPUT_DEVICE_FLX,
                theme,
                SettingsEffect::VoiceOutputDeviceChanged,
                cx,
            ))
            .into_any_element(),
        theme,
    );

    let volume_subsection = voice_subsection(
        l10n::tr("Volume"),
        None,
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(voice_volume_row(
                "Input volume",
                view.prefs.data.voice_input_volume,
                "voice-input-volume",
                "voice-input-vol-reset",
                "user.voice-tab.div--3",
                "user.voice-tab.slider-label-row",
                "user.voice-tab.slider-label",
                theme,
                SettingsEffect::VoiceInputVolumeChanged,
                cx,
            ))
            .child(voice_volume_row(
                "Output volume",
                view.prefs.data.voice_output_volume,
                "voice-output-volume",
                "voice-output-vol-reset",
                "user.voice-tab.div--4",
                "user.voice-tab.slider-label-row--2",
                "user.voice-tab.slider-label--2",
                theme,
                SettingsEffect::VoiceOutputVolumeChanged,
                cx,
            ))
            .into_any_element(),
        theme,
    );

    let is_custom = voice_profile == "custom";
    let is_compact_voice = voice_profile == "voice" && !ptt_enabled;

    let ptt_row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(l10n::tr("Push-to-talk")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr(
                            "Choose automatic voice activity detection or manual push-to-talk.",
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_1()
                .child(
                    div().debug_selector(|| "settings-input-mode-vad".to_owned()).child({
                        let vad = !ptt_enabled;
                        let mut btn = Button::new("settings-input-mode-vad")
                            .small()
                            .label(l10n::tr("Voice Activity"))
                            .flx("app.voice-video-tab.input-mode.voice-activity");
                        btn = if vad { btn.primary() } else { btn.ghost() };
                        btn.on_click(cx.listener(|this, _, window, cx| {
                            this.apply_settings_effect(
                                SettingsEffect::VoicePushToTalkChanged(false),
                                window,
                                cx,
                            );
                        }))
                    }),
                )
                .child(
                    div().debug_selector(|| "settings-input-mode-ptt".to_owned()).child({
                        let mut btn = Button::new("settings-input-mode-ptt")
                            .small()
                            .label(l10n::tr("Push to Talk"))
                            .flx("app.voice-video-tab.input-mode.push-to-talk");
                        btn = if ptt_enabled { btn.primary() } else { btn.ghost() };
                        btn.on_click(cx.listener(|this, _, window, cx| {
                            this.apply_settings_effect(
                                SettingsEffect::VoicePushToTalkChanged(true),
                                window,
                                cx,
                            );
                        }))
                    }),
                ),
        );

    let agc_row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(l10n::tr("Automatic gain control")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr(
                            "Evens out your mic volume so you are not too quiet.",
                        )),
                ),
        )
        .child(
            div().debug_selector(|| "settings-auto-gain-control".to_owned()).child(
                Switch::new("settings-auto-gain-control")
                    .checked(auto_gain)
                    .on_change(cx.listener(|this, checked: &bool, window, cx| {
                        this.apply_settings_effect(
                            SettingsEffect::VoiceAutoGainControlChanged(*checked),
                            window,
                            cx,
                        );
                    })),
            ),
        );

    let input_mode_controls = div()
        .debug_selector(|| "settings-voice-input-mode".to_owned())
        .w_full()
        .when(is_compact_voice, |d| d.h(px(125.)))
        .when(!is_compact_voice, |d| d.min_h(px(125.)))
        .mt(px(12.))
        .pt(px(12.))
        .border_t_1()
        .border_color(settings_border(theme))
        .flx("user.voice-tab.profile-sub-section")
        .flex()
        .flex_col()
        .gap(px(if is_compact_voice { 16. } else { 10. }))
        .child(ptt_row)
        .when(ptt_enabled || is_custom, |d| {
            d.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(l10n::tr("Push-to-talk release delay")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr(
                                        "Keep transmitting briefly after releasing the push-to-talk key.",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_1()
                            .children(ptt_delays.iter().map(|&(ms, label)| {
                                let selected = ptt_delay == ms;
                                let sel_id = format!("settings-ptt-delay-{ms}");
                                let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                    .small()
                                    .label(label);
                                btn = if selected { btn.primary() } else { btn.ghost() };
                                div().debug_selector(move || sel_id.clone()).child(btn.on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.apply_settings_effect(
                                            SettingsEffect::VoicePttReleaseDelayChanged(ms),
                                            window,
                                            cx,
                                        );
                                    }),
                                ))
                            })),
                    ),
            )
        })
        .when(is_custom, |d| {
            d.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(l10n::tr("Auto-set activity threshold")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr(
                                        "Automatically calibrate microphone voice activation sensitivity.",
                                    )),
                            ),
                    )
                    .child(
                        div().debug_selector(|| "settings-vad-auto-threshold".to_owned())
                            .flx("user.voice-tab.render-custom-profile.switch.update").child(
                            Switch::new("settings-vad-auto-threshold")
                                .checked(vad_auto)
                                .on_change(cx.listener(|this, checked: &bool, window, cx| {
                                    this.apply_settings_effect(
                                        SettingsEffect::VoiceVadAutoThresholdChanged(*checked),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
            .when(!vad_auto, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .flx("user.voice-tab.render-custom-profile.sensitivity-slider-wrapper")
                        .child(
                            div().flex().flex_col().gap_1()
                                .child(div().text_sm().child(l10n::tr("Voice input level")))
                                .child(crate::ui::mic_level::mic_level_meter(view.mic_meter_level(), theme)),
                        )
                        .child(
                            div().flex().items_center().justify_between()
                                .child(div().text_sm().child(l10n::tr("Activity threshold")))
                                .when(vad_threshold != 50, |d| {
                                    d.child(
                                        Button::new("settings-vad-threshold-reset")
                                            .ghost()
                                            .small()
                                            .label(l10n::tr("Reset"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.apply_settings_effect(
                                                    SettingsEffect::VoiceVadThresholdChanged(50), window, cx,
                                                );
                                            })),
                                    )
                                }),
                        )
                        .child(SettingsSlider {
                            id: "settings-vad-threshold",
                            label: l10n::tr("Activity threshold"),
                            value: u16::from(vad_threshold),
                            range: 0..=100,
                            marks: (&[0, 50, 100][..]).into(),
                            mark_suffix: "%",
                            highlight_mark: Some(100),
                            live: false,
                            step: 1,
                            theme: theme.clone(),
                            view: cx.entity().downgrade(),
                            effect: |value| SettingsEffect::VoiceVadThresholdChanged(value as u8),
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(l10n::tr("Noise suppression")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr(
                                        "Remove background keyboard, fan, and room noise from your microphone.",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .children(ns_backends.iter().map(|&(val, label)| {
                                let selected = ns_backend == val;
                                let sel_id = format!("settings-ns-backend-{val}");
                                let val_owned = val.to_owned();
                                let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                    .small()
                                    .label(l10n::tr(label));
                                btn = if selected { btn.primary() } else { btn.ghost() };
                                div().debug_selector(move || sel_id.clone()).child(btn.on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.apply_settings_effect(
                                            SettingsEffect::VoiceNoiseSuppressionBackendChanged(val_owned.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                ))
                            }))
                            .child(
                                div().debug_selector(|| "settings-noise-suppression".to_owned()).child(
                                    Switch::new("settings-noise-suppression")
                                        .checked(view.prefs.data.voice_noise_suppression)
                                        .on_change(cx.listener(|this, checked: &bool, window, cx| {
                                            this.apply_settings_effect(
                                                SettingsEffect::VoiceNoiseSuppressionChanged(*checked),
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(l10n::tr("Echo cancellation")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr(
                                        "Prevent speaker output from feeding back into your microphone.",
                                    )),
                            ),
                    )
                    .child(
                        div().debug_selector(|| "settings-echo-cancellation".to_owned()).child(
                            Switch::new("settings-echo-cancellation")
                                .checked(echo_cancel)
                                .on_change(cx.listener(|this, checked: &bool, window, cx| {
                                    this.apply_settings_effect(
                                        SettingsEffect::VoiceEchoCancellationChanged(*checked),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
        })
        .child(agc_row)
        .into_any_element();

    let audio_processing_subsection = voice_subsection(
        l10n::tr("Voice processing"),
        None,
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .flx("user.voice-tab.audio-processing")
            .child(
                div()
                    .debug_selector(|| "settings-voice-processing".to_owned())
                    .w_full()
                    .min_h(px(340.8))
                    .p(px(16.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(settings_border(theme))
                    .flx("user.voice-tab.audio-processing-card")
                    .bg(theme.background_secondary)
                    .flex()
                    .flex_col()
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .children(profiles.iter().map(|&(val, label)| {
                                    let selected = voice_profile == val;
                                    let sel_id = format!("settings-voice-profile-{val}");
                                    let val_owned = val.to_owned();
                                    let desc = match val {
                                        "voice" => "Recommended. Cleans up your mic for clear speech.",
                                        "studio" => "Sends your audio untouched. Best if you're using external audio software.",
                                        _ => "Adjust noise suppression, echo cancellation, and gain yourself.",
                                    };
                                    let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                        .small()
                                        .label(l10n::tr(label));
                                    btn = if selected { btn.primary() } else { btn.ghost() };
                                    div()
                                        .w_full()
                                        .h(px(51.))
                                        .px(px(10.))
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(if selected { theme.accent } else { settings_border(theme) })
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(l10n::tr(label)),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(l10n::tr(desc)),
                                                ),
                                        )
                                        .child(
                                            div().debug_selector(move || sel_id.clone())
                                                .flx_text("ui.radio-group.radio-group.radio-option-item.radio-group-option", val)
                                                .child(btn.on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.apply_settings_effect(
                                                        SettingsEffect::VoiceProcessingModeChanged(val_owned.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            )),
                                        )
                                })),
                        )
                        .when(voice_profile != "studio", |d| d.child(input_mode_controls)),
                )
                .into_any_element(),
        theme,
    );

    let mic_test_subsection = voice_subsection(
        l10n::tr("Mic test"),
        None,
        div()
            .debug_selector(|| "settings-voice-mic-test".to_owned())
            .w_full()
            .h(px(66.))
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(settings_border(theme))
            .bg(theme.background_secondary)
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Input monitor")),
                                        )
                                        .child(
                                            div().text_xs().text_color(theme.muted_foreground).child(match &mic_error {
                                                Some(error) => format!("{}: {error}", l10n::tr("Active input")),
                                                None => format!(
                                                    "{}: {active_in_dev} ({}%)",
                                                    l10n::tr("Active input"),
                                                    view.prefs.data.voice_input_volume
                                                ),
                                            }),
                                        ),
                                )
                                .child(
                                    div().debug_selector(|| "settings-mic-test-btn".to_owned()).child({
                                        let mut btn = Button::new("settings-mic-test-btn").small().label(if mic_testing {
                                            l10n::tr("Stop Mic Test")
                                        } else {
                                            l10n::tr("Test Microphone")
                                        });
                                        btn = if mic_testing { btn.danger() } else { btn.primary() };
                                        btn.on_click(cx.listener(|this, _, window, cx| {
                                            this.apply_settings_effect(SettingsEffect::ToggleMicTest, window, cx);
                                        }))
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-mic-test-meter".to_owned())
                                .w_full()
                                .h(px(8.))
                                .rounded_full()
                                .bg(theme.background)
                                .border_1()
                                .border_color(theme.border)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .bg(if mic_testing {
                                            theme.status_online
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .w(gpui_kit::relative(meter_fill)),
                                ),
                        )
                .into_any_element(),
        theme,
    );

    let entrance_sound_subsection = voice_subsection(
        l10n::tr("Entrance sound"),
        None,
        entrance_sound_content(view, theme, cx),
        theme,
    );

    let voice_channels_subsection = voice_subsection(
        l10n::tr("Voice channels"),
        None,
        div()
            .w_full()
            .h(px(72.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(l10n::tr("Show connection IDs")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr(
                                "Show the ID of each voice connection next to people in calls and in voice channels. With it off, each device shows its type.",
                            )),
                    ),
            )
            .child(
                Switch::new("settings-show-connection-ids")
                    .checked(view.voice_show_connection_id)
                    .on_change(cx.listener(|view, checked: &bool, _, cx| {
                        view.voice_show_connection_id = *checked;
                        view.prefs.set_show_voice_connection_id(*checked);
                        cx.notify();
                    })),
            )
            .into_any_element(),
        theme,
    );

    let video_content = div()
        .debug_selector(|| "settings-video-quality".to_owned())
        .w_full()
        .min_h(px(447.5))
        .p(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(settings_border(theme))
        .bg(theme.background_secondary)
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(render_camera_device_and_preview(view, theme, cx))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Camera quality")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr("Target capture resolution for your video camera.")),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(camera_resolutions.iter().map(|&(val, label)| {
                                            let selected = cam_res == val;
                                            let sel_id = format!("settings-camera-res-{val}");
                                            let val_owned = val.to_owned();
                                            let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                                .small()
                                                .label(label);
                                            btn = if selected { btn.primary() } else { btn.ghost() };
                                            div().debug_selector(move || sel_id.clone()).child(btn.on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.apply_settings_effect(
                                                        SettingsEffect::CameraResolutionChanged(val_owned.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ))
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Mirror camera")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr("Flip your local camera preview horizontally.")),
                                        ),
                                )
                                .child(
                                    div().debug_selector(|| "settings-mirror-camera".to_owned()).child(
                                        Switch::new("settings-mirror-camera")
                                            .checked(mirror_cam)
                                            .on_change(cx.listener(|this, checked: &bool, window, cx| {
                                                this.apply_settings_effect(
                                                    SettingsEffect::MirrorCameraChanged(*checked),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Screen share preset")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr(
                                                    "Optimize screen share for readable text or high-motion gaming.",
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(stream_presets.iter().map(|&(val, label)| {
                                            let selected = stream_mode == val;
                                            let sel_id = format!("settings-stream-mode-{val}");
                                            let val_owned = val.to_owned();
                                            let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                                .small()
                                                .label(l10n::tr(label));
                                            btn = if selected { btn.primary() } else { btn.ghost() };
                                            div().debug_selector(move || sel_id.clone()).child(btn.on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.apply_settings_effect(
                                                        SettingsEffect::StreamingModeChanged(val_owned.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ))
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Screen share quality (resolution)")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr("Choose 480p, 720p, 1080p, 1440p, or native Source resolution.")),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(video_resolutions.iter().map(|&(val, label)| {
                                            let selected = vid_res == val;
                                            let sel_id = format!("settings-video-res-{val}");
                                            let val_owned = val.to_owned();
                                            let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                                .small()
                                                .label(l10n::tr(label));
                                            btn = if selected { btn.primary() } else { btn.ghost() };
                                            div().debug_selector(move || sel_id.clone()).child(btn.on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.apply_settings_effect(
                                                        SettingsEffect::VideoResolutionChanged(val_owned.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ))
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Frame rate")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr("Target frame rate for screen sharing.")),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(video_fps_options.iter().map(|&(fps, label)| {
                                            let selected = vid_fps == fps;
                                            let sel_id = format!("settings-video-fps-{fps}");
                                            let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                                .small()
                                                .label(label);
                                            btn = if selected { btn.primary() } else { btn.ghost() };
                                            div().debug_selector(move || sel_id.clone()).child(btn.on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.apply_settings_effect(
                                                        SettingsEffect::VideoFpsChanged(fps),
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ))
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Video codec")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr(
                                                    "Preferred hardware or software encoder codec for screen sharing and video.",
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(video_codecs.iter().map(|&(val, label)| {
                                            let selected = vid_codec == val;
                                            let sel_id = format!("settings-video-codec-{val}");
                                            let val_owned = val.to_owned();
                                            let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                                .small()
                                                .label(label);
                                            btn = if selected { btn.primary() } else { btn.ghost() };
                                            div().debug_selector(move || sel_id.clone()).child(btn.on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.apply_settings_effect(
                                                        SettingsEffect::VideoCodecChanged(val_owned.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ))
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Screen share bitrate")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr(
                                                    "Higher bitrates keep fast motion sharper and use more upload bandwidth.",
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(bitrate_options.iter().map(|&(kbps, label)| {
                                            let selected = vid_bitrate == kbps;
                                            let sel_id = format!("settings-video-bitrate-{kbps}");
                                            let mut btn = Button::new(SharedString::from(sel_id.clone()))
                                                .small()
                                                .label(l10n::tr(label));
                                            btn = if selected { btn.primary() } else { btn.ghost() };
                                            div().debug_selector(move || sel_id.clone()).child(btn.on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.apply_settings_effect(
                                                        SettingsEffect::VideoBitrateChanged(kbps),
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ))
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(l10n::tr("Hardware acceleration")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr(
                                                    "Use GPU hardware encoders and decoders (NVENC / AMF / QuickSync / MediaFoundation) when available.",
                                                )),
                                        ),
                                )
                                .child(
                                    div().debug_selector(|| "settings-video-hw-accel".to_owned()).child(
                                        Switch::new("settings-video-hw-accel")
                                            .checked(hw_accel)
                                            .on_change(cx.listener(|this, checked: &bool, window, cx| {
                                                this.apply_settings_effect(
                                                    SettingsEffect::VideoHardwareAccelerationChanged(*checked),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                                ),
                        )
                .into_any_element();

    let audio_content = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(devices_subsection)
        .child(volume_subsection)
        .child(audio_processing_subsection)
        .child(mic_test_subsection)
        .child(entrance_sound_subsection)
        .child(voice_channels_subsection)
        .into_any_element();

    let mut sections: Vec<(&'static str, String, AnyElement)> = vec![
        ("audio", l10n::tr("Voice"), audio_content),
        ("video", l10n::tr("Video"), video_content),
    ];
    if let Some(active_id) = active_section
        && let Some(pos) = sections.iter().position(|(id, _, _)| *id == active_id)
        && pos > 0
    {
        let item = sections.remove(pos);
        sections.insert(0, item);
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(20.))
        .children(
            sections
                .into_iter()
                .enumerate()
                .map(|(ix, (_, title, content))| voice_section(title, ix == 0, content, theme)),
        )
        .into_any_element()
}

/// `EntranceSoundSection.tsx` content: the `Applies to` scope section, the "Sound for this scope"
/// combobox and the library (upload, trimmer, one row per sound).
#[inline(never)]
fn entrance_sound_content(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let active_scope = view.entrance_sound_scope_tab;
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.))
        .flx("user.entrance-sound-section.content")
        .child(entrance_scope_section(view, active_scope, theme, cx))
        .child(entrance_sound_combobox(view, active_scope, theme, cx))
        .child(crate::ui::entrance_sound::render_library_card(view, active_scope, theme, cx))
        .into_any_element()
}

/// Label, description and hint of one scope (`getScopeLabel`, `getScopeDescription`, `getScopeHint`).
pub(crate) fn entrance_scope_texts(scope: EntranceSoundScope, guild_name: Option<&str>) -> (String, String, String) {
    match scope {
        EntranceSoundScope::Global => (
            l10n::tr("All communities and DMs"),
            l10n::tr("Used by default unless a community or DM sound overrides it."),
            l10n::tr("Your fallback entrance sound for all communities and direct messages. More specific settings override it."),
        ),
        EntranceSoundScope::Communities => (
            l10n::tr("All communities"),
            l10n::tr("Used in communities that do not have their own sound."),
            l10n::tr("Used in communities that do not have their own sound set."),
        ),
        EntranceSoundScope::DirectMessages => (
            l10n::tr("Direct messages"),
            l10n::tr("Used for all direct-message calls."),
            l10n::tr("Used in direct-message calls. If you do not set one, your global sound is used instead."),
        ),
        EntranceSoundScope::Community(_) => (
            guild_name.map_or_else(|| l10n::tr("Unknown community"), str::to_owned),
            l10n::tr("Used only in this community."),
            l10n::tr_args(
                "Used in this community. If you do not set one, {productName} falls back to your community default, then your global default.",
                &[("productName", "Fluxer")],
            ),
        ),
    }
}

/// Official `.scopeSection` card: `Applies to` label + hint, the tile grid (global, communities,
/// DMs and the current community) and the `Community overrides` list of the other communities.
#[inline(never)]
fn entrance_scope_section(
    view: &ClientView,
    active: EntranceSoundScope,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let guild_name = |id: Snowflake| view.guilds.iter().find(|g| g.id == id).map(|g| g.name.to_string());
    let hint = match active {
        EntranceSoundScope::Community(id) => entrance_scope_texts(active, guild_name(id).as_deref()).2,
        other => entrance_scope_texts(other, None).2,
    };
    let current_guild = view.current_guild_id().filter(|id| view.guilds.iter().any(|g| g.id == *id));
    let mut tiles: Vec<(EntranceSoundScope, Option<usize>)> = vec![
        (EntranceSoundScope::Global, None),
        (EntranceSoundScope::Communities, None),
        (EntranceSoundScope::DirectMessages, None),
    ];
    if let Some(id) = current_guild {
        tiles.push((EntranceSoundScope::Community(id), view.guilds.iter().position(|g| g.id == id)));
    }
    let mut others: Vec<usize> = (0..view.guilds.len()).filter(|&ix| Some(view.guilds[ix].id) != current_guild).collect();
    others.sort_by_key(|&ix| view.guilds[ix].name.to_lowercase());
    let grid = div()
        .w_full()
        .p(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(settings_border(theme))
        .bg(theme.entrance_sound_panel)
        .flex()
        .flex_col()
        .gap(px(2.))
        .flx("user.entrance-sound-section.scope-tile-grid")
        .children(tiles.into_iter().enumerate().map(|(ix, (scope, guild_ix))| {
            let (label, description, _) = entrance_scope_texts(scope, guild_ix.map(|g| view.guilds[g].name.as_ref()));
            entrance_scope_tile(
                ("settings-entrance-scope-tile", ix),
                scope,
                guild_ix.map(|g| GuildArt::of(&view.guilds[g])),
                label,
                Some(description),
                scope == active,
                theme,
                cx,
            )
        }));
    let communities = (!others.is_empty()).then(|| {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .flx("user.entrance-sound-section.community-scope-panel")
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .flx("user.entrance-sound-section.community-scope-header")
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .flx("user.entrance-sound-section.community-scope-title")
                            .child(l10n::tr("Community overrides")),
                    ),
            )
            .child(
                div()
                    .id("settings-entrance-community-list")
                    .w_full()
                    .max_h(px(184.))
                    .overflow_y_scroll()
                    .p(px(4.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(settings_border(theme))
                    .bg(theme.entrance_sound_panel)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .flx("user.entrance-sound-section.community-scope-list")
                    .children(others.into_iter().map(|ix| {
                        let guild = &view.guilds[ix];
                        let scope = EntranceSoundScope::Community(guild.id);
                        entrance_community_tile(
                            ("settings-entrance-community-tile", ix),
                            scope,
                            GuildArt::of(guild),
                            guild.name.to_string(),
                            scope == active,
                            theme,
                            cx,
                        )
                    })),
            )
    });
    div()
        .w_full()
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(settings_border(theme))
        .bg(theme.form_surface_background)
        .flex()
        .flex_col()
        .gap(px(8.))
        .flx("user.entrance-sound-section.scope-section")
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(12.))
                .flx("user.entrance-sound-section.scope-section-header")
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .flx("user.entrance-sound-section.scope-section-text")
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .flx("user.entrance-sound-section.scope-section-label")
                                .child(l10n::tr("Applies to")),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(theme.muted_foreground)
                                .flx("user.entrance-sound-section.scope-hint")
                                .child(hint),
                        ),
                ),
        )
        .child(grid)
        .children(communities)
        .into_any_element()
}

/// Initials and icon of a community shown in an entrance sound scope tile.
struct GuildArt {
    initials: String,
    icon_url: Option<SharedString>,
}

impl GuildArt {
    fn of(guild: &crate::view_model::GuildItem) -> Self {
        Self { initials: guild.initials.to_string(), icon_url: guild.icon_url.clone() }
    }
}

/// The 28px (24px compact) icon, community image or initials avatar of a scope tile.
fn entrance_scope_artwork(
    scope: EntranceSoundScope,
    guild: Option<GuildArt>,
    selected: bool,
    compact: bool,
    theme: &Theme,
) -> AnyElement {
    if let Some(GuildArt { initials, icon_url }) = guild {
        let size = if compact { 24. } else { 28. };
        let base = div()
            .size(px(size))
            .flex_none()
            .rounded(px(999.))
            .border_1()
            .border_color(settings_border(theme))
            .bg(theme.scope_avatar_placeholder_bg)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(if compact { 10. } else { 11. }))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.on_fill)
            .flx("user.entrance-sound-section.scope-artwork.scope-avatar-placeholder");
        // Official `scopeAvatar`: the community icon as a cover-fit circle; initials only without an icon.
        return match icon_url {
            Some(url) => base
                .child(gpui_kit::img(url).size_full().object_fit(gpui_kit::ObjectFit::Cover))
                .into_any_element(),
            None => base.child(initials).into_any_element(),
        };
    }
    let icon = match (scope, selected) {
        (EntranceSoundScope::Communities, false) => AppIcon::UsersThree,
        (EntranceSoundScope::Communities, true) => AppIcon::UsersThreeFill,
        (EntranceSoundScope::DirectMessages, false) => AppIcon::ChatCircleText,
        (EntranceSoundScope::DirectMessages, true) => AppIcon::ChatCircleTextFill,
        (_, false) => AppIcon::GlobeHemisphereWest,
        (_, true) => AppIcon::GlobeHemisphereWestFill,
    };
    div()
        .size(px(28.))
        .flex_none()
        .rounded(px(6.))
        .border_1()
        .border_color(settings_border(theme))
        .bg(if selected { settings_sub_selected_bg(theme) } else { theme.form_surface_background })
        .flex()
        .items_center()
        .justify_center()
        .flx("user.entrance-sound-section.scope-artwork.scope-icon-wrap")
        .child(
            div()
                .size(px(18.))
                .flx("user.entrance-sound-section.scope-artwork.icon")
                .child(
                    Icon::new(icon)
                        .size(px(18.))
                        .text_color(if selected { theme.foreground } else { theme.muted_foreground }),
                ),
        )
        .into_any_element()
}

/// The 16px check circle at the right of a selected tile.
fn entrance_scope_check(size: f32, theme: &Theme) -> AnyElement {
    div()
        .absolute()
        .top(gpui_kit::relative(0.5))
        .mt(px(-size / 2.))
        .right(px(8.))
        .size(px(size))
        .rounded(px(999.))
        .bg(theme.foreground)
        .flex()
        .items_center()
        .justify_center()
        .flx("user.entrance-sound-section.scope-tile.check")
        .child(Icon::new(AppIcon::Check).size(px(size - 4.)).text_color(theme.background))
        .into_any_element()
}

/// Official `ScopeTileButton`: artwork, label and description; the selected tile has the selected
/// background and a check.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn entrance_scope_tile(
    id: (&'static str, usize),
    scope: EntranceSoundScope,
    initials: Option<GuildArt>,
    label: String,
    description: Option<String>,
    selected: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let hover_bg = theme.hover_bg;
    div()
        .id(id)
        .relative()
        .w_full()
        .min_h(px(40.))
        .pl(px(8.))
        .pr(px(32.))
        .py(px(7.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .when(selected, |d| d.bg(settings_sub_selected_bg(theme)))
        .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .flx("user.entrance-sound-section.scope-tile")
        .on_click(cx.listener(move |view, _, _, cx| {
            view.entrance_sound_scope_tab = scope;
            cx.notify();
        }))
        .child(entrance_scope_artwork(scope, initials, selected, false, theme))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .flx("user.entrance-sound-section.scope-tile.text")
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .flx("user.entrance-sound-section.scope-tile.label")
                        .child(label),
                )
                .children(description.map(|text| {
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(theme.muted_foreground)
                        .flx("user.entrance-sound-section.scope-tile.description")
                        .child(text)
                })),
        )
        .when(selected, |d| d.child(entrance_scope_check(16., theme)))
        .into_any_element()
}

/// Official compact `ScopeTileButton` of the community list: 24px avatar and the community name.
#[inline(never)]
fn entrance_community_tile(
    id: (&'static str, usize),
    scope: EntranceSoundScope,
    initials: GuildArt,
    label: String,
    selected: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let hover_bg = theme.hover_bg;
    div()
        .id(id)
        .relative()
        .w_full()
        .min_h(px(36.))
        .pl(px(8.))
        .pr(px(30.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .when(selected, |d| d.bg(settings_sub_selected_bg(theme)))
        .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .flx("user.entrance-sound-section.community-scope-tile")
        .on_click(cx.listener(move |view, _, _, cx| {
            view.entrance_sound_scope_tab = scope;
            cx.notify();
        }))
        .child(entrance_scope_artwork(scope, Some(initials), selected, true, theme))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .flx("user.entrance-sound-section.community-scope-tile.text")
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .flx("user.entrance-sound-section.community-scope-tile.label")
                        .child(label),
                ),
        )
        .when(selected, |d| d.child(entrance_scope_check(14., theme)))
        .into_any_element()
}

/// Official `CompactComboboxRow` "Sound for this scope": `None` plus the library sounds with their length.
#[inline(never)]
fn entrance_sound_combobox(
    view: &ClientView,
    scope: EntranceSoundScope,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let library = &view.entrance_sound_library;
    let direct = library.direct(scope).map(|s| s.id.clone());
    let selected_label = library
        .direct(scope)
        .map_or_else(|| l10n::tr("None"), |s| s.name.clone());
    let mut options = vec![PickOption {
        label: l10n::tr("None"),
        selected: direct.is_none(),
        selector: Some("settings-entrance-combo-none".to_owned()),
        on_pick: std::rc::Rc::new(move |view: &mut ClientView, _, cx| view.select_entrance_sound(scope, None, cx)),
    }];
    for (ix, sound) in library.sounds.iter().enumerate() {
        let id = sound.id.clone();
        options.push(PickOption {
            label: format!("{}  {}", sound.name, crate::ui::entrance_sound::format_duration(sound.duration_ms)),
            selected: direct.as_deref() == Some(sound.id.as_str()),
            selector: Some(format!("settings-entrance-combo-{ix}")),
            on_pick: std::rc::Rc::new(move |view: &mut ClientView, _, cx| {
                view.select_entrance_sound(scope, Some(id.clone()), cx);
            }),
        });
    }
    let open = matches!(&view.overlay, Overlay::Settings(m) if m.open_select == Some(ENTRANCE_COMBO_ID));
    div()
        .w_full()
        .flx("user.entrance-sound-section.control-panel")
        .child(settings_combobox_row(
            ENTRANCE_COMBO_ID,
            row_flx!("user.entrance-sound-section.select--library"),
            l10n::tr("Sound for this scope"),
            selected_label,
            options,
            open,
            (224., 352.),
            theme,
            cx,
        ))
        .into_any_element()
}

const ENTRANCE_COMBO_ID: &str = "settings-entrance-sound-combo";
