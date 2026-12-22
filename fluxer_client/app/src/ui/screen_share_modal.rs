//! Screen-share source picker modal (`Overlay::ScreenSharePicker`), a 1:1 of the
//! official `ScreenSharePickerModal`: Applications / Entire screen / Devices tabs,
//! a two-column thumbnail grid (clicking a card starts the share), and a footer
//! with the streaming-mode summary plus the gear settings menu.

use std::sync::Arc;

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, Div, FontWeight, Hsla, ImageSource, MouseButton, ObjectFit, Role, SharedString, Stateful,
    StyledImage as _, Window, div, img, prelude::*, px,
};

use super::l10n;
use super::primitives::{self, FluxerButtonSize, FluxerButtonVariant};
use crate::backend::voice::{CameraDeviceInfo, ScreenShareOptions, ScreenSourceInfo};
use crate::client_view::ClientView;
use crate::css_generated::{
    button as button_css, context_menu as context_menu_css, screen_share_picker_modal as picker_css,
    stream_settings_menu_content as stream_menu_css,
};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::{CssStyleExt as _, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenShareTab {
    Applications,
    Screens,
    Devices,
}

/// Official streaming mode (`stream-settings-menu-content`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamMode {
    Gaming,
    ScreenShare,
    Custom,
}

impl StreamMode {
    pub fn pref_key(self) -> &'static str {
        match self {
            Self::Gaming => "gaming",
            Self::ScreenShare => "screenshare",
            Self::Custom => "custom",
        }
    }

    fn from_pref(key: &str) -> Self {
        match key {
            "gaming" => Self::Gaming,
            "custom" => Self::Custom,
            _ => Self::ScreenShare,
        }
    }
}

/// Open state of the footer gear menu and its Resolution / Frame rate submenus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareMenu {
    Settings,
    Resolution,
    FrameRate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSharePickerModal {
    pub tab: ScreenShareTab,
    pub selected_source_id: Option<u64>,
    pub selected_source_kind: String,
    /// Camera / capture device picked on the Devices tab (official `selectedDeviceId`).
    pub selected_device_id: Option<String>,
    pub mode: StreamMode,
    pub resolution: String,
    pub fps: u32,
    pub codec: String,
    pub include_audio: bool,
    pub include_preview: bool,
    pub menu: Option<ShareMenu>,
}

impl ScreenSharePickerModal {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn from_prefs(resolution: &str, fps: u8, codec: &str) -> Self {
        Self::from_prefs_mode("custom", resolution, fps, codec)
    }

    pub fn from_prefs_mode(mode: &str, resolution: &str, fps: u8, codec: &str) -> Self {
        let norm_res = match resolution {
            "480p" | "720p" | "1080p" | "1440p" | "source" => resolution.to_owned(),
            _ => "1080p".to_owned(),
        };
        let norm_fps = match fps {
            15 | 30 | 60 | 120 => u32::from(fps),
            _ => 30,
        };
        let norm_codec = match codec.to_ascii_lowercase().as_str() {
            "h265" | "h264" | "vp8" | "vp9" | "av1" => codec.to_ascii_lowercase(),
            _ => "auto".to_owned(),
        };
        let mut modal = Self {
            tab: ScreenShareTab::Applications,
            selected_source_id: None,
            selected_source_kind: "window".to_owned(),
            selected_device_id: None,
            mode: StreamMode::from_pref(mode),
            resolution: norm_res,
            fps: norm_fps,
            codec: norm_codec,
            include_audio: true,
            include_preview: true,
            menu: None,
        };
        modal.apply_mode_preset();
        modal
    }

    /// Gaming and Screen share fix resolution + frame rate; Custom keeps the chosen numbers.
    pub fn apply_mode_preset(&mut self) {
        match self.mode {
            StreamMode::Gaming => {
                self.resolution = "1440p".to_owned();
                self.fps = 60;
            }
            StreamMode::ScreenShare => {
                self.resolution = "1080p".to_owned();
                self.fps = 30;
            }
            StreamMode::Custom => {}
        }
    }

    pub fn resolution_dimensions(&self) -> (Option<u32>, Option<u32>) {
        match self.resolution.as_str() {
            "480p" => (Some(854), Some(480)),
            "720p" => (Some(1280), Some(720)),
            "1080p" => (Some(1920), Some(1080)),
            "1440p" => (Some(2560), Some(1440)),
            _ => (None, None),
        }
    }

    pub fn to_options(&self, bitrate_kbps: u16) -> ScreenShareOptions {
        let (width, height) = self.resolution_dimensions();
        let codec = if self.codec == "auto" {
            None
        } else {
            Some(self.codec.clone())
        };
        let max_bitrate = (bitrate_kbps > 0).then(|| u64::from(bitrate_kbps) * 1000);
        ScreenShareOptions {
            with_audio: self.include_audio,
            with_preview: self.include_preview,
            source_id: self.selected_source_id,
            source_kind: Some(self.selected_source_kind.clone()),
            width,
            height,
            fps: Some(self.fps),
            codec,
            max_bitrate,
            video_encoder: None,
            scalability_mode: None,
            content_hint: None,
        }
    }
}

/// Result of matching the modal's selected source ID against the current source list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    /// A concrete source is selected (explicitly, or the first one when nothing was picked yet).
    Ok(u64),
    /// The previously selected source ID is no longer in the list.
    Missing,
    /// There are no sources to pick from.
    Empty,
}

/// Pure selection check; `sources` must already be filtered to the active tab.
pub fn resolve_selection(sources: &[ScreenSourceInfo], selected_id: Option<u64>) -> Selection {
    match (sources.first(), selected_id) {
        (None, _) => Selection::Empty,
        (Some(first), None) => Selection::Ok(first.id),
        (Some(_), Some(id)) if sources.iter().any(|s| s.id == id) => Selection::Ok(id),
        (Some(_), Some(_)) => Selection::Missing,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn go_live_enabled(selection: Selection) -> bool {
    matches!(selection, Selection::Ok(_))
}

/// Sources belonging to the picker tab, in list order.
pub fn sources_for_tab(all: &[ScreenSourceInfo], tab: ScreenShareTab) -> Vec<ScreenSourceInfo> {
    let want_kind = match tab {
        ScreenShareTab::Screens => "screen",
        ScreenShareTab::Applications => "window",
        // Devices come from the worker's camera enumeration; see `device_sources`.
        ScreenShareTab::Devices => return Vec::new(),
    };
    all.iter()
        .filter(|s| s.kind.eq_ignore_ascii_case(want_kind))
        .cloned()
        .collect()
}

/// Devices tab cards: one per enumerated camera / capture device, `id` is the list index.
pub fn device_sources(devices: &[CameraDeviceInfo]) -> Vec<ScreenSourceInfo> {
    devices
        .iter()
        .enumerate()
        .map(|(idx, device)| ScreenSourceInfo {
            id: idx as u64,
            kind: "device".to_owned(),
            title: device.name.clone(),
            display_id: 0,
        })
        .collect()
}

/// Official cards call screens `Screen N`; the capturer names them `Display N`.
fn source_title(src: &ScreenSourceInfo) -> String {
    if src.kind.eq_ignore_ascii_case("screen")
        && let Some(n) = src.title.strip_prefix("Display ")
        && n.chars().all(|c| c.is_ascii_digit())
    {
        return format!("{} {n}", l10n::tr("Screen"));
    }
    src.title.clone()
}

/// `ScreenSharePickerModal.module.css` root metrics for a window `vw`×`vh`:
/// `(width, height, pad, gap)`, including the 900px and 520px media queries.
fn layout_metrics(theme: &Theme, vw: f32, vh: f32) -> (f32, f32, f32, f32) {
    let rem = |v: f32| f32::from(theme.rem(v));
    let (viewport_gap, pad, gap) = if vw <= 520. {
        (rem(1.0), rem(0.75), rem(0.5))
    } else {
        let viewport_gap = (vw * 0.04).clamp(rem(2.0), rem(4.0));
        let pad = (vw * 0.016).clamp(rem(0.625), rem(1.25));
        let gap = (vw * 0.014).clamp(rem(0.5), rem(1.125));
        (viewport_gap, pad, gap)
    };
    let width = rem(73.75).min(vw - viewport_gap);
    let max_height = if vw <= 900. { 45.0 } else { 47.5 };
    let min_height = if vw <= 900. { 28.75 } else { 32.5 };
    let height = rem(max_height)
        .min(vh - viewport_gap)
        .max(rem(min_height).min(vh - rem(1.0)));
    (width, height, pad, gap)
}

/// White at `alpha` (`--picker-source-card-border*` CSS hex alphas, black-on-white action text).
fn white_alpha(alpha: f32) -> Hsla {
    Hsla::white().opacity(alpha)
}

fn resolution_label(res: &str) -> String {
    if res == "source" { l10n::tr("Source") } else { res.to_owned() }
}

/// Footer summary lines (`stream-summary-title` / `stream-summary-details`).
pub fn summary_parts(modal: &ScreenSharePickerModal) -> (String, Vec<String>) {
    let scope = match modal.tab {
        ScreenShareTab::Applications => l10n::tr("Shared window"),
        ScreenShareTab::Screens => l10n::tr("Entire system"),
        ScreenShareTab::Devices => l10n::tr("Device audio only"),
    };
    let fps = format!("{} FPS", modal.fps);
    match modal.mode {
        StreamMode::Gaming => (
            l10n::tr("Gaming"),
            vec![l10n::tr("Smoother video"), resolution_label(&modal.resolution), fps, scope],
        ),
        StreamMode::ScreenShare => (
            l10n::tr("Screen share"),
            vec![l10n::tr("Clearer text"), resolution_label(&modal.resolution), fps, scope],
        ),
        StreamMode::Custom => (l10n::tr("Custom"), vec![resolution_label(&modal.resolution), fps, scope]),
    }
}

fn styled_menu_item(id: impl Into<gpui_kit::ElementId>, theme: &Theme) -> Stateful<Div> {
    primitives::context_menu_item_shell(id, false, false, theme)
        .role(Role::Button)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(theme.rem(0.5))
}

fn menu_row(id: &'static str, theme: &Theme) -> Stateful<Div> {
    styled_menu_item(id, theme).debug_selector(move || id.to_owned())
}

fn radio_indicator(selected: bool, theme: &Theme) -> AnyElement {
    let mut circle = div()
        .size(theme.rem(1.0))
        .rounded_full()
        .border(theme.rem(0.0625))
        .flex()
        .items_center()
        .justify_center()
        .flx("ui.action-menu.menu-item-radio.div");
    circle = if selected {
        circle.bg(theme.brand).border_color(theme.brand).child(
            div()
                .size(theme.scaled_px(6.))
                .rounded_full()
                .bg(Hsla::white())
                .flx("ui.action-menu.menu-item-radio.div--2"),
        )
    } else {
        circle.bg(theme.background_tertiary).border_color(theme.background_modifier_accent)
    };
    div()
        .size(theme.rem(1.125))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .flx("ui.action-menu.menu-item-radio.checkbox-indicator")
        .child(circle)
        .into_any_element()
}

fn checkbox_indicator(checked: bool, theme: &Theme) -> AnyElement {
    let boxed = div()
        .css(context_menu_css::apply_checkbox, theme)
        .css_when(checked, context_menu_css::apply_checkbox_checked, theme)
        .when(checked, |d| {
            d.child(
                Icon::new(AppIcon::Check)
                    .with_size(theme.scaled_px(context_menu_css::CHECKBOX_HEIGHT * 0.75))
                    .text_color(Hsla::white()),
            )
        })
        .flx("ui.action-menu.context-menu.checkbox-item.checkbox");
    div()
        .css(context_menu_css::apply_checkbox_indicator, theme)
        .flx("ui.action-menu.context-menu.checkbox-item.checkbox-indicator")
        .child(boxed)
        .into_any_element()
}

fn menu_separator(theme: &Theme) -> Div {
    primitives::context_menu_separator(theme).flx("ui.action-menu.context-menu.separator")
}

fn menu_popup(theme: &Theme) -> Div {
    div()
        .absolute()
        .p(theme.scaled_px(context_menu_css::CONTEXT_MENU_PADDING))
        .rounded(theme.scaled_px(context_menu_css::CONTEXT_MENU_BORDER_RADIUS))
        .border(theme.scaled_px(context_menu_css::CONTEXT_MENU_BORDER_WIDTH))
        .border_color(theme.background_modifier_accent)
        .bg(theme.form_surface_background)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn sub_trigger_row(
    id: &'static str,
    label: &'static str,
    menu: ShareMenu,
    open: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Stateful<Div> {
    let hover = theme.hover_bg;
    menu_row(id, theme)
        .when(open, move |d| d.bg(hover))
        .flx("ui.action-menu.context-menu.sub-menu.trigger")
        .on_click(cx.listener(move |this, _, _, cx| {
            let next = if open { ShareMenu::Settings } else { menu };
            this.set_screen_share_picker_menu(Some(next), cx);
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(theme.rem(1.125))
                .text_color(theme.foreground)
                .flx("ui.action-menu.context-menu.sub-menu.item-label-container")
                .flx("ui.action-menu.context-menu.sub-menu.item-label-text")
                .child(l10n::tr(label)),
        )
        .child(
            div()
                .size(theme.scaled_px(context_menu_css::SUBMENU_CARET_WIDTH))
                .flex_none()
                .flx("ui.action-menu.context-menu.sub-menu.submenu-caret")
                .child(
                    Icon::new(AppIcon::CaretRight)
                        .with_size(theme.scaled_px(context_menu_css::SUBMENU_CARET_HEIGHT))
                        .text_color(theme.text_tertiary),
                ),
        )
}

/// The gear menu (`stream-settings-menu-content`) plus its open submenu.
fn render_settings_menu(
    modal: &ScreenSharePickerModal,
    theme: &Theme,
    pad: f32,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let custom = modal.mode == StreamMode::Custom;
    let popup_width = theme.rem(13.6);

    let mode_rows = [
        (StreamMode::Gaming, "screen-share-mode-gaming", "Gaming", "Smooth 60 FPS at up to 1440p"),
        (StreamMode::ScreenShare, "screen-share-mode-screenshare", "Screen share", "Sharp text at up to 1080p, 30 FPS"),
        (StreamMode::Custom, "screen-share-mode-custom", "Custom", "Dial in your own numbers"),
    ]
    .into_iter()
    .map(|(mode, id, title, desc)| {
        let selected = modal.mode == mode;
        menu_row(id, theme)
            .flx_text("ui.action-menu.context-menu.selectable-menu-item.radio-item", l10n::tr(title))
            .on_click(cx.listener(move |this, _, _, cx| this.set_screen_share_picker_mode(mode, cx)))
            .child(
                div().css(stream_menu_css::apply_mode_item, theme)
                    .flx("ui.action-menu.menu-item-radio.item-label")
                    .child(
                        div().css(stream_menu_css::apply_mode_label_column, theme)
                            .flx("ui.action-menu.menu-item-radio.div")
                            .flx("ui.action-menu.menu-item-radio.span--2")
                            .flx("voice.stream-settings-menu-content.mode-item")
                            .child(
                                div().css(stream_menu_css::apply_mode_title, theme)
                                    .flx("voice.stream-settings-menu-content.mode-label-column")
                                    .child(
                                        div().css(stream_menu_css::apply_mode_title, theme)
                                            .flx("voice.stream-settings-menu-content.mode-title")
                                            .child(l10n::tr(title)),
                                    ),
                            )
                            .child(
                                div().css(stream_menu_css::apply_mode_description, theme)
                                    .flx("voice.stream-settings-menu-content.mode-description")
                                    .child(l10n::tr(desc)),
                            ),
                    ),
            )
            .child(radio_indicator(selected, theme))
    });

    let mode_group = div()
        .flex()
        .flex_col()
        .child(
            primitives::context_menu_group_label(l10n::tr("Streaming mode"), theme)
                .flx("voice.stream-settings-menu-content.menu-group-label.streaming-mode"),
        )
        .children(mode_rows);

    let check_row = |id: &'static str, label: &'static str, checked: bool, on: Box<dyn Fn(&mut ClientView, &mut Context<ClientView>)>| {
        menu_row(id, theme)
            .flx("ui.action-menu.context-menu.checkbox-item.item")
            .on_click(cx.listener(move |this, _, _, cx| on(this, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(theme.rem(1.125))
                    .text_color(theme.foreground)
                    .flx("ui.action-menu.context-menu.checkbox-item.label")
                    .child(l10n::tr(label)),
            )
            .child(checkbox_indicator(checked, theme))
    };

    let audio = modal.include_audio;
    let hide_preview = !modal.include_preview;
    let option_group = div()
        .flex()
        .flex_col()
        .child(check_row(
            "screen-share-capture-audio",
            "Capture app audio",
            audio,
            Box::new(move |this, cx| this.set_screen_share_picker_audio(!audio, cx)),
        ))
        .child(check_row(
            "screen-share-hide-preview",
            "Hide preview thumbnail",
            hide_preview,
            Box::new(move |this, cx| this.set_screen_share_picker_preview(hide_preview, cx)),
        ));

    let trigger_bottom = f32::from(theme.scaled_px(button_css::BUTTON_HEIGHT)) + f32::from(theme.scaled_px(8.0));
    let mut popup = menu_popup(theme)
        .id("screen-share-settings-menu")
        .debug_selector(|| "screen-share-settings-menu".to_owned())
        .flx("ui.action-menu.context-menu.popup")
        .w(popup_width)
        .right(px(pad))
        .bottom(px(pad + trigger_bottom))
        .flex()
        .flex_col()
        .child(mode_group);

    let submenu_right = popup_width + theme.scaled_px(2.0)
        - theme.scaled_px(context_menu_css::CONTEXT_MENU_PADDING);
    if custom {
        popup = popup.child(menu_separator(theme));
        let res_open = modal.menu == Some(ShareMenu::Resolution);
        let fps_open = modal.menu == Some(ShareMenu::FrameRate);
        let res_row = sub_trigger_row(
            "screen-share-menu-resolution",
            "Resolution",
            ShareMenu::Resolution,
            res_open,
            theme,
            cx,
        );
        popup = popup.child(div().relative().child(res_row).when(res_open, |d| {
            d.child(
                menu_popup(theme)
                    .flx("ui.action-menu.context-menu.sub-menu.popup")
                    .w(theme.rem(13.0))
                    .top_0()
                    .right(submenu_right)
                    .flex()
                    .flex_col()
                    .children(submenu_rows(modal, true, theme, cx)),
            )
        }));
        let fps_row = sub_trigger_row(
            "screen-share-menu-framerate",
            "Frame rate",
            ShareMenu::FrameRate,
            fps_open,
            theme,
            cx,
        );
        popup = popup.child(div().relative().child(fps_row).when(fps_open, |d| {
            d.child(
                menu_popup(theme)
                    .flx("ui.action-menu.context-menu.sub-menu.popup")
                    .w(theme.rem(13.0))
                    .top_0()
                    .right(submenu_right)
                    .flex()
                    .flex_col()
                    .children(submenu_rows(modal, false, theme, cx)),
            )
        }));
        popup = popup.child(menu_separator(theme));
    }
    popup = popup.child(option_group);
    popup.into_any_element()
}

fn submenu_rows(
    modal: &ScreenSharePickerModal,
    resolution_menu: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Vec<AnyElement> {
    let entries: Vec<(String, String, bool)> = if resolution_menu {
        ["480p", "720p", "1080p", "1440p", "source"]
            .into_iter()
            .map(|v| (v.to_owned(), resolution_label(v), modal.resolution == v))
            .collect()
    } else {
        [15u32, 30, 60, 120]
            .into_iter()
            .map(|v| (v.to_string(), format!("{v} FPS"), modal.fps == v))
            .collect()
    };
    entries
        .into_iter()
        .map(|(value, label, selected)| {
            let id = SharedString::from(format!("screen-share-sub-{value}"));
            let debug_id = id.clone();
            styled_menu_item(id, theme)
                .debug_selector(move || debug_id.to_string())
                .flx_text("ui.action-menu.context-menu.selectable-menu-item.radio-item", label.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if resolution_menu {
                        this.set_screen_share_picker_resolution(value.clone(), cx);
                    } else if let Ok(fps) = value.parse::<u32>() {
                        this.set_screen_share_picker_fps(fps, cx);
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .flx("ui.action-menu.menu-item-radio.item-label")
                        .child(
                            div()
                                .flex_none()
                                .h(theme.rem(1.125))
                                .text_color(theme.foreground)
                                .flx("ui.action-menu.menu-item-radio.div")
                                .flx("ui.action-menu.menu-item-radio.span--2")
                                .flx("voice.stream-settings-menu-content.row")
                                .flx("voice.stream-settings-menu-content.row-label")
                                .child(label),
                        ),
                )
                .child(radio_indicator(selected, theme))
                .into_any_element()
        })
        .collect()
}

pub fn render(
    view: &ClientView,
    modal: &ScreenSharePickerModal,
    theme: &Theme,
    window: &Window,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let viewport = window.viewport_size();
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
    let (panel_w, panel_h, pad, gap) = layout_metrics(theme, vw, vh);
    let card_w = (panel_w - 2. - 2. * pad - gap) / 2.;
    let preview_h = (card_w * 9. / 16.).round();
    let tab_height = picker_css::TABS_BUTTON_PADDING_TOP
        + picker_css::TABS_BUTTON_LINE_HEIGHT
        + picker_css::TABS_BUTTON_PADDING_BOTTOM;

    let is_devices_tab = modal.tab == ScreenShareTab::Devices;
    let sources = if is_devices_tab {
        device_sources(&view.voice.camera_devices)
    } else {
        sources_for_tab(&view.voice.screen_sources, modal.tab)
    };

    let tabs = [
        (ScreenShareTab::Applications, "screen-share-tab-applications", "Applications", AppIcon::AppWindowFill),
        (ScreenShareTab::Screens, "screen-share-tab-screens", "Entire screen", AppIcon::DesktopFill),
        (ScreenShareTab::Devices, "screen-share-tab-devices", "Devices", AppIcon::VideoCameraFill),
    ]
    .into_iter()
    .enumerate()
    .map(|(tab_idx, (tab, id, label, icon))| {
        let (label_flx, icon_flx) = match tab_idx {
            0 => (
                "voice.screen-share-picker-modal.tabs.tab-label",
                "voice.screen-share-picker-modal.tabs.tab-icon",
            ),
            1 => (
                "voice.screen-share-picker-modal.tabs.tab-label--2",
                "voice.screen-share-picker-modal.tabs.tab-icon--2",
            ),
            _ => (
                "voice.screen-share-picker-modal.tabs.tab-label--3",
                "voice.screen-share-picker-modal.tabs.tab-icon--3",
            ),
        };
        let selected = modal.tab == tab;
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Tab)
            .flex_1()
            .min_w_0()
            .h(theme.scaled_px(tab_height))
            .rounded(theme.scaled_px(picker_css::TABS_BUTTON_BORDER_RADIUS))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(theme.rem(picker_css::TABS_BUTTON_FONT_SIZE / 16.0))
            .line_height(theme.rem(picker_css::TABS_BUTTON_LINE_HEIGHT / 16.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if selected { theme.foreground } else { theme.text_secondary })
            .when(selected, |d| d.bg(theme.background_secondary))
            .when(!selected, |d| d.hover(|s| s.bg(theme.hover_bg)))
            .flx("ui.tabs.tab.button")
            .on_click(cx.listener(move |this, _, _, cx| this.set_screen_share_picker_tab(tab, cx)))
            .child(
                div()
                    .css(picker_css::apply_tab_label, theme)
                    .flx(label_flx)
                    .child(
                        div()
                            .css(picker_css::apply_tab_icon, theme)
                            .flx(icon_flx)
                            .child(Icon::new(icon).with_size(theme.rem(1.125))),
                    )
                    .child(l10n::tr(label)),
            )
    });

    let top_bar = div()
        .flex_none()
        .px(px(pad))
        .pt(px(pad))
        .flx("voice.screen-share-picker-modal.preloader.top-bar")
        .child(
            div()
                .css(picker_css::apply_tabs, theme)
                .flex_row()
                .flx("ui.tabs.container")
                .children(tabs),
        );

    let mut grid = div()
        .flex()
        .flex_col()
        .p(px(pad))
        .gap(px(gap))
        .flx("voice.screen-share-picker-modal.grid");

    if sources.is_empty() && is_devices_tab {
        // `PickerEmptyState`: icon + heading + description, centered in the grid.
        grid = grid.child(
            div()
                .css(picker_css::apply_state, theme)
                .flx("voice.screen-share-picker-modal.state--3")
                .child(
                    div()
                        .css(picker_css::apply_state_icon, theme)
                        .flex_none()
                        .flx("voice.screen-share-picker-modal.state-icon--2")
                        .child(Icon::new(AppIcon::VideoCameraFill).with_size(theme.rem(2.625)).text_color(theme.text_secondary)),
                )
                .child(
                    div()
                        .css(picker_css::apply_state_heading, theme)
                        .flx("voice.screen-share-picker-modal.state-heading--2")
                        .child(l10n::tr("No capture devices found")),
                )
                .child(
                    div()
                        .css(picker_css::apply_state_title, theme)
                        .flx("voice.screen-share-picker-modal.state-title--3")
                        .child(l10n::tr("Connect a camera or virtual capture device, then try again.")),
                ),
        );
    } else if sources.is_empty() {
        let text = match modal.tab {
            ScreenShareTab::Applications => "No capturable application windows found",
            ScreenShareTab::Screens => "No capturable screens found",
            ScreenShareTab::Devices => "No capture devices found",
        };
        grid = grid.child(
            div()
                .py_4()
                .flex()
                .justify_center()
                .text_size(theme.rem(0.8125))
                .text_color(theme.text_tertiary)
                .flx("voice.screen-share-picker-modal.empty")
                .child(l10n::tr(text)),
        );
    } else {
        for (row_index, row_sources) in sources.chunks(2).enumerate() {
            let mut row = div().flex().flex_row().gap(px(gap));
            for (column, src) in row_sources.iter().enumerate() {
                let idx = row_index * 2 + column;
                let src_id = src.id;
                let src_kind = src.kind.clone();
                let title = source_title(src);
                let is_screen = src.kind.eq_ignore_ascii_case("screen");
                let device_id = is_devices_tab
                    .then(|| view.voice.camera_devices.get(src_id as usize).map(|d| d.id.clone()))
                    .flatten();
                let device_selected = device_id.is_some() && device_id == modal.selected_device_id;
                let group = SharedString::from(format!("screen-share-card-{idx}"));
                let thumbnail = view
                    .voice
                    .screen_source_thumbnails
                    .get(&(src_kind.clone(), src_id))
                    .cloned();
                let app_icon = (!is_screen && !is_devices_tab)
                    .then(|| view.voice.screen_source_thumbnails.get(&(format!("{src_kind}-icon"), src_id)).cloned())
                    .flatten();
                let idle_border = if device_selected { theme.brand_button_border } else { white_alpha(0.14) };
                let hover_border = if device_selected { theme.brand_button_border } else { white_alpha(0.26) };
                let preview_inner = if let Some(image) = thumbnail {
                    div()
                        .css(picker_css::apply_preview_image, theme)
                        .overflow_hidden()
                        .flx("voice.screen-share-picker-modal.preview-image")
                        .child(img(ImageSource::Render(image)).object_fit(ObjectFit::Contain).size_full())
                        .into_any_element()
                } else {
                    let placeholder_icon = if is_devices_tab {
                        AppIcon::VideoCameraFill
                    } else if is_screen {
                        AppIcon::DesktopFill
                    } else {
                        AppIcon::AppWindowFill
                    };
                    div()
                        .css(picker_css::apply_preview_placeholder, theme)
                        .rounded(theme.rem(0.4375))
                        .flx("voice.screen-share-picker-modal.preview-image")
                        .child(
                            div()
                                .css(picker_css::apply_preview_icon, theme)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(placeholder_icon)
                                        .with_size(theme.rem(2.625))
                                        .text_color(white_alpha(0.72)),
                                ),
                        )
                        .into_any_element()
                };
                let preview = div()
                    .css(picker_css::apply_preview, theme)
                    .css_when(is_devices_tab, picker_css::apply_preview_device, theme)
                    .w_full()
                    .h(px(preview_h))
                    .border_color(idle_border)
                    .group_hover(group.clone(), move |s| s.border_color(hover_border))
                    .flx("voice.screen-share-picker-modal.preview")
                    .child(preview_inner)
                    .child(
                        div()
                            .css(picker_css::apply_preview_overlay, theme)
                            .group_hover(group.clone(), |s| s.opacity(1.))
                            .flx("voice.screen-share-picker-modal.picker-card-button.picker-card-preview.preview-overlay")
                            .child(
                                div()
                                    .css(picker_css::apply_preview_action, theme)
                                    .shadow_md()
                                    .flx("voice.screen-share-picker-modal.picker-card-button.picker-card-preview.preview-action")
                                    .child(l10n::tr(if is_devices_tab { "Select device" } else { "Share screen" })),
                            ),
                    );
                let body = div()
                    .css(picker_css::apply_card_body, theme)
                    .flex_row()
                    .flx("voice.screen-share-picker-modal.card-body")
                    .child(
                        div()
                            .css(picker_css::apply_card_source_icon, theme)
                            .flx("voice.screen-share-picker-modal.picker-card-button.picker-card-body.card-source-icon")
                            .child(
                                div()
                                    .css(picker_css::apply_card_source_icon_image, theme)
                                    .flx("voice.screen-share-picker-modal.card-source-icon-image")
                                    .child(source_icon_element(app_icon, is_devices_tab, is_screen, &theme)),
                            ),
                    )
                    .child(
                        div()
                            .css(picker_css::apply_card_title, theme)
                            .flx("voice.screen-share-picker-modal.card-title")
                            .child(title.clone()),
                    );
                row = row.child(
                    div()
                        .id(("screen-share-source-item", idx))
                        .role(Role::Button)
                        .aria_label(title.clone())
                        .debug_selector(move || format!("screen-share-source-{idx}"))
                        .group(group)
                        .w(px(card_w))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .cursor_pointer()
                        .flx_text("voice.screen-share-picker-modal.card.button", title)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(device_id) = device_id.clone() {
                                this.select_screen_share_device(device_id, cx);
                            } else {
                                this.start_screen_share_from_picker(src_id, src_kind.clone(), window, cx);
                            }
                        }))
                        .child(preview)
                        .child(body),
                );
            }
            grid = grid.child(row);
        }
    }

    let content = div()
        .id("screen-share-source-list")
        .debug_selector(|| "screen-share-source-list".to_owned())
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flx("voice.screen-share-picker-modal.content")
        .child(grid);

    let (summary_title, details) = summary_parts(modal);
    let mut details_row = div()
        .css(picker_css::apply_stream_summary_details, theme)
        .flex_row()
        .h(theme.rem(1.125))
        .flx("voice.screen-share-picker-modal.stream-summary-details");
    for (i, detail) in details.into_iter().enumerate() {
        details_row = details_row.child(
            div()
                .css(picker_css::apply_stream_summary_detail, theme)
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .flx("voice.screen-share-picker-modal.stream-summary-detail")
                .when(i > 0, |d| d.child(div().w(theme.scaled_px(22.)).flex_none().flex().justify_center().child("•")))
                .child(detail),
        );
    }

    let gear_active = modal.menu.is_some();
    let footer = div()
        .css(picker_css::apply_footer, theme)
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(theme.rem(0.5))
        .px(px(pad))
        .pt(theme.rem(0.875))
        .pb(px(pad))
        .flx("voice.screen-share-picker-modal.footer")
        .child(
            div()
                .css(picker_css::apply_stream_summary, theme)
                .flx("voice.screen-share-picker-modal.footer-start")
                .flx("voice.screen-share-picker-modal.stream-summary")
                .child(
                    div()
                        .css(picker_css::apply_stream_summary_title, theme)
                        .h(theme.rem(1.25))
                        .flx("voice.screen-share-picker-modal.stream-summary-title")
                        .child(summary_title),
                )
                .child(details_row),
        )
        .children(is_devices_tab.then(|| {
            let can_stream = modal
                .selected_device_id
                .as_ref()
                .is_some_and(|id| view.voice.camera_devices.iter().any(|d| &d.id == id));
            primitives::button_shell(
                "screen-share-stream-device-btn",
                l10n::tr("Stream"),
                FluxerButtonVariant::Primary,
                FluxerButtonSize::Default,
                !can_stream,
                theme,
            )
            .debug_selector(|| "screen-share-stream-device-btn".to_owned())
            .role(Role::Button)
            .aria_label(l10n::tr("Stream"))
            .min_w(theme.rem(8.0))
            .flx("voice.screen-share-picker-modal.button.stream-device")
            .when(can_stream, |d| {
                d.on_click(cx.listener(|this, _, window, cx| this.start_camera_from_picker(window, cx)))
            })
        }))
        .child(
            div()
                .css(button_css::apply_button, theme)
                .css(button_css::apply_button_secondary, theme)
                .id("screen-share-settings-btn")
                .debug_selector(|| "screen-share-settings-btn".to_owned())
                .role(Role::Button)
                .aria_label(l10n::tr("Stream settings"))
                .w(theme.scaled_px(button_css::BUTTON_SQUARE_WIDTH))
                .min_w(theme.scaled_px(button_css::BUTTON_SQUARE_WIDTH))
                .h(theme.scaled_px(button_css::BUTTON_HEIGHT))
                .p(px(0.))
                .flex_none()
                .hover(|s| s.opacity(0.85))
                .when(gear_active, |d| d.opacity(0.85))
                .flx("voice.screen-share-picker-modal.button.settings-click")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_screen_share_picker_menu(cx)))
                .child(
                    div()
                        .size(theme.scaled_px(18.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flx("voice.screen-share-picker-modal.gear-icon")
                        .child(Icon::new(AppIcon::Gear).with_size(theme.scaled_px(18.)).text_color(theme.foreground)),
                ),
        );

    let mut panel = div()
        .id("screen-share-picker-modal")
        .role(Role::Dialog)
        .aria_label(l10n::tr("Screen share"))
        .debug_selector(|| "screen-share-picker-modal".to_owned())
        .relative()
        .w(px(panel_w))
        .h(px(panel_h))
        .flex_none()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(theme.rem(picker_css::ROOT_CLASS_BORDER_RADIUS / 16.0))
        .border(theme.rem(0.0625))
        .border_color(theme.background_header_secondary)
        .bg(theme.background_secondary)
        .shadow_lg()
        .flx("voice.screen-share-picker-modal.preloader.root")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(top_bar)
        .child(content)
        .child(footer);

    if modal.menu.is_some() {
        panel = panel
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_screen_share_picker_menu(None, cx);
                        }),
                    ),
            )
            .child(render_settings_menu(modal, theme, pad, cx));
    }

    let view_handle = cx.entity().downgrade();
    div()
        .id("modal-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .bg(theme.modal_backdrop)
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            let _ = view_handle.update(cx, |this, cx| this.close_overlay(window, cx));
        })
        .child(panel)
        .into_any_element()
}

#[cfg(test)]
mod device_tab_tests {
    use super::*;

    #[test]
    fn restored_quality_reaches_screen_share_options() {
        let modal = ScreenSharePickerModal::from_prefs_mode("custom", "1440p", 120, "h265");
        let options = modal.to_options(4000);
        assert_eq!((options.width, options.height, options.fps), (Some(2560), Some(1440), Some(120)));
        assert_eq!(options.codec.as_deref(), Some("h265"));
        assert!(options.with_audio);
        assert_eq!(ScreenSharePickerModal::from_prefs_mode("custom", "1440p", 120, "H265").codec, "h265");
        assert_eq!(ScreenSharePickerModal::from_prefs_mode("custom", "1440p", 120, "bogus").codec, "auto");
    }

    #[test]
    fn device_sources_index_cameras_in_list_order() {
        let devices = vec![
            CameraDeviceInfo { id: "cam-a".to_owned(), name: "Camera A".to_owned() },
            CameraDeviceInfo { id: "cam-b".to_owned(), name: "Capture Card".to_owned() },
        ];
        let sources = device_sources(&devices);
        assert_eq!(sources.len(), 2);
        assert_eq!((sources[1].id, sources[1].kind.as_str(), sources[1].title.as_str()), (1, "device", "Capture Card"));
        assert!(device_sources(&[]).is_empty());
        // The Devices tab never leaks screen/window sources.
        assert!(sources_for_tab(&sources, ScreenShareTab::Devices).is_empty());
    }
}

/// 20px card icon: the application icon of a window source (`object-fit: contain`), otherwise the placeholder
/// glyph of the tab.
#[inline(never)]
fn source_icon_element(
    app_icon: Option<Arc<gpui_kit::RenderImage>>,
    is_devices_tab: bool,
    is_screen: bool,
    theme: &Theme,
) -> AnyElement {
    match app_icon {
        Some(image) => img(ImageSource::Render(image)).object_fit(ObjectFit::Contain).size_full().into_any_element(),
        None => Icon::new(if is_devices_tab {
            AppIcon::VideoCameraFill
        } else if is_screen {
            AppIcon::DesktopFill
        } else {
            AppIcon::AppWindowFill
        })
        .with_size(theme.rem(1.25))
        .text_color(theme.text_secondary)
        .into_any_element(),
    }
}
