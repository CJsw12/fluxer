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
use crate::backend::voice::{CameraDeviceInfo, ScreenShareOptions, ScreenSourceInfo};
use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;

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
            "h264" | "vp8" | "vp9" | "av1" => codec.to_ascii_lowercase(),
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
/// `(width, height, pad, gap)`.
fn layout_metrics(vw: f32, vh: f32) -> (f32, f32, f32, f32) {
    let viewport_gap = (vw * 0.04).clamp(32., 64.);
    let width = 1180f32.min(vw - viewport_gap);
    let height = 760f32.min(vh - viewport_gap);
    let pad = (vw * 0.016).clamp(10., 20.);
    let gap = (vw * 0.014).clamp(8., 18.);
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

fn menu_row(id: &'static str, hover: Hsla) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .px(px(8.))
        .py(px(5.))
        .border_1()
        .border_color(Hsla::transparent_black())
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .text_size(px(13.))
        .line_height(px(18.))
        .font_weight(FontWeight::MEDIUM)
}

fn radio_indicator(selected: bool, theme: &Theme) -> AnyElement {
    let mut circle = div()
        .size(px(16.))
        .rounded_full()
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .flx("ui.action-menu.menu-item-radio.div");
    circle = if selected {
        circle.bg(theme.brand).border_color(theme.brand).child(
            div()
                .size(px(6.))
                .rounded_full()
                .bg(Hsla::white())
                .flx("ui.action-menu.menu-item-radio.div--2"),
        )
    } else {
        circle.bg(theme.background_tertiary).border_color(theme.background_modifier_accent)
    };
    div()
        .size(px(18.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .flx("ui.action-menu.menu-item-radio.checkbox-indicator")
        .child(circle)
        .into_any_element()
}

fn checkbox_indicator(checked: bool, theme: &Theme) -> AnyElement {
    let mut boxed = div()
        .size(px(16.))
        .rounded(px(4.))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .flx("ui.action-menu.context-menu.checkbox-item.checkbox");
    boxed = if checked {
        boxed
            .bg(theme.brand)
            .border_color(theme.brand)
            .child(Icon::new(AppIcon::Check).with_size(px(12.)).text_color(Hsla::white()))
    } else {
        boxed.bg(theme.background_tertiary).border_color(theme.background_modifier_accent)
    };
    div()
        .size(px(18.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .flx("ui.action-menu.context-menu.checkbox-item.checkbox-indicator")
        .child(boxed)
        .into_any_element()
}

fn menu_separator(theme: &Theme) -> Div {
    div()
        .mx(px(2.))
        .my(px(4.))
        .h(px(1.))
        .flex_none()
        .bg(theme.background_modifier_accent)
        .flx("ui.action-menu.context-menu.separator")
}

fn menu_popup(theme: &Theme) -> Div {
    div()
        .absolute()
        .p(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.background_modifier_accent)
        .bg(theme.background_tertiary)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// The gear menu (`stream-settings-menu-content`) plus its open submenu.
fn render_settings_menu(modal: &ScreenSharePickerModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let hover = theme.hover_bg;
    let custom = modal.mode == StreamMode::Custom;

    let mode_rows = [
        (StreamMode::Gaming, "screen-share-mode-gaming", "Gaming", "Smooth 60 FPS at up to 1440p"),
        (StreamMode::ScreenShare, "screen-share-mode-screenshare", "Screen share", "Sharp text at up to 1080p, 30 FPS"),
        (StreamMode::Custom, "screen-share-mode-custom", "Custom", "Dial in your own numbers"),
    ]
    .into_iter()
    .map(|(mode, id, title, desc)| {
        let selected = modal.mode == mode;
        menu_row(id, hover)
            .flx_text("ui.action-menu.context-menu.selectable-menu-item.radio-item", l10n::tr(title))
            .on_click(cx.listener(move |this, _, _, cx| this.set_screen_share_picker_mode(mode, cx)))
            .child(
                div().flex_1().min_w_0().flex().flex_row().flx("ui.action-menu.menu-item-radio.item-label").child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .flx("ui.action-menu.menu-item-radio.div")
                    .flx("ui.action-menu.menu-item-radio.span--2")
                    .flx("voice.stream-settings-menu-content.mode-item")
                    .child(div().flex().flex_col().flx("voice.stream-settings-menu-content.mode-label-column").child(
                        div()
                            .h(px(18.))
                            .text_size(px(14.))
                            .text_color(theme.foreground)
                            .flx("voice.stream-settings-menu-content.mode-title")
                            .child(l10n::tr(title)),
                    )
                    .child(
                        div()
                            .mt(px(2.))
                            .h(px(14.))
                            .text_size(px(11.))
                            .line_height(px(14.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme.text_tertiary)
                            .flx("voice.stream-settings-menu-content.mode-description")
                            .child(l10n::tr(desc)),
                    ))),
            )
            .child(radio_indicator(selected, theme))
    });

    let mode_group = div()
        .flex()
        .flex_col()
        .pt(px(2.))
        .child(
            div()
                .px(px(8.))
                .pt(px(4.))
                .pb(px(2.))
                .h(px(22.))
                .text_size(px(12.))
                .line_height(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_tertiary)
                .flx("voice.stream-settings-menu-content.menu-group-label.streaming-mode")
                .child(l10n::tr("Streaming mode")),
        )
        .children(mode_rows);

    let sub_trigger = |id: &'static str, label: &'static str, menu: ShareMenu, open: bool| {
        menu_row(id, hover)
            .when(open, move |d| d.bg(hover))
            .h(px(32.))
            .flx("ui.action-menu.context-menu.sub-menu.trigger")
            .on_click(cx.listener(move |this, _, _, cx| {
                let next = if open { ShareMenu::Settings } else { menu };
                this.set_screen_share_picker_menu(Some(next), cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(18.))
                    .text_color(theme.foreground)
                    .flx("ui.action-menu.context-menu.sub-menu.item-label-container")
                    .flx("ui.action-menu.context-menu.sub-menu.item-label-text")
                    .child(l10n::tr(label)),
            )
            .child(
                div()
                    .size(px(14.))
                    .flex_none()
                    .flx("ui.action-menu.context-menu.sub-menu.submenu-caret")
                    .child(Icon::new(AppIcon::CaretRight).with_size(px(14.)).text_color(theme.text_tertiary)),
            )
    };

    let check_row = |id: &'static str, label: &'static str, checked: bool, on: Box<dyn Fn(&mut ClientView, &mut Context<ClientView>)>| {
        menu_row(id, hover)
            .h(px(32.))
            .flx("ui.action-menu.context-menu.checkbox-item.item")
            .on_click(cx.listener(move |this, _, _, cx| on(this, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(18.))
                    .text_color(theme.foreground)
                    .flx("ui.action-menu.context-menu.checkbox-item.item-label")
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

    let mut popup = menu_popup(theme)
        .id("screen-share-settings-menu")
        .debug_selector(|| "screen-share-settings-menu".to_owned())
        .flx("ui.action-menu.context-menu.popup")
        .w(px(217.6))
        .right(px(20.4))
        .bottom(px(70.5))
        .flex()
        .flex_col()
        .child(mode_group);

    if custom {
        popup = popup
            .child(menu_separator(theme))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(sub_trigger(
                        "screen-share-menu-resolution",
                        "Resolution",
                        ShareMenu::Resolution,
                        modal.menu == Some(ShareMenu::Resolution),
                    ))
                    .child(sub_trigger(
                        "screen-share-menu-framerate",
                        "Frame rate",
                        ShareMenu::FrameRate,
                        modal.menu == Some(ShareMenu::FrameRate),
                    )),
            );
    }
    popup = popup.child(menu_separator(theme)).child(option_group);

    if custom && matches!(modal.menu, Some(ShareMenu::Resolution | ShareMenu::FrameRate)) {
        let resolution_menu = modal.menu == Some(ShareMenu::Resolution);
        let (top, entries): (f32, Vec<(String, String, bool)>) = if resolution_menu {
            (
                177.,
                ["480p", "720p", "1080p", "1440p", "source"]
                    .into_iter()
                    .map(|v| (v.to_owned(), resolution_label(v), modal.resolution == v))
                    .collect(),
            )
        } else {
            (
                209.,
                [15u32, 30, 60, 120]
                    .into_iter()
                    .map(|v| (v.to_string(), format!("{v} FPS"), modal.fps == v))
                    .collect(),
            )
        };
        let rows = entries.into_iter().map(|(value, label, selected)| {
            let id = SharedString::from(format!("screen-share-sub-{value}"));
            let debug_id = id.clone();
            div()
                .id(id)
                .debug_selector(move || debug_id.to_string())
                .role(Role::Button)
                .h(px(32.))
                .px(px(8.))
                .py(px(5.))
                .border_1()
                .border_color(Hsla::transparent_black())
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .text_size(px(13.))
                .line_height(px(18.))
                .font_weight(FontWeight::MEDIUM)
                .flx_text("ui.action-menu.context-menu.selectable-menu-item.radio-item", label.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if resolution_menu {
                        this.set_screen_share_picker_resolution(value.clone(), cx);
                    } else if let Ok(fps) = value.parse::<u32>() {
                        this.set_screen_share_picker_fps(fps, cx);
                    }
                }))
                .child(
                    div().flex_1().min_w_0().flex().flex_row().flx("ui.action-menu.menu-item-radio.item-label").child(
                        div()
                            .flex_none()
                            .h(px(18.))
                            .text_color(theme.foreground)
                            .flx("ui.action-menu.menu-item-radio.div")
                            .flx("ui.action-menu.menu-item-radio.span--2")
                            .flx("voice.stream-settings-menu-content.row")
                            .flx("voice.stream-settings-menu-content.row-label")
                            .child(label),
                    ),
                )
                .child(radio_indicator(selected, theme))
        });
        popup = popup.child(
            menu_popup(theme)
                .flx("ui.action-menu.context-menu.sub-menu.popup")
                .w(px(208.))
                .top(px(top))
                .right(px(219.6))
                .flex()
                .flex_col()
                .children(rows),
        );
    }
    popup.into_any_element()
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
    let (panel_w, panel_h, pad, gap) = layout_metrics(vw, vh);
    let card_w = (panel_w - 2. - 2. * pad - gap) / 2.;
    let preview_h = (card_w * 9. / 16.).round();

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
            .h(px(44.))
            .rounded(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .cursor_pointer()
            .text_size(px(15.))
            .line_height(px(20.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if selected { theme.foreground } else { theme.text_secondary })
            .when(selected, |d| d.bg(theme.background_secondary))
            .when(!selected, |d| d.hover(|s| s.bg(theme.hover_bg)))
            .flx("ui.tabs.tab.button")
            .on_click(cx.listener(move |this, _, _, cx| this.set_screen_share_picker_tab(tab, cx)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .flx(label_flx)
                    .child(
                        div()
                            .size(px(18.))
                            .flex_none()
                            .flx(icon_flx)
                            .child(Icon::new(icon).with_size(px(18.))),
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
                .flex()
                .flex_row()
                .p(px(4.))
                .gap(px(0.))
                .rounded(px(14.))
                .bg(theme.background_tertiary)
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
                .min_h_full()
                .p(px(32.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .text_center()
                .flx("voice.screen-share-picker-modal.state--3")
                .child(
                    div()
                        .size(px(42.))
                        .flex_none()
                        .flx("voice.screen-share-picker-modal.state-icon--2")
                        .child(Icon::new(AppIcon::VideoCameraFill).with_size(px(42.)).text_color(theme.text_secondary)),
                )
                .child(
                    div()
                        .max_w(px(512.))
                        .text_size(px(20.))
                        .line_height(px(24.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .flx("voice.screen-share-picker-modal.state-heading--2")
                        .child(l10n::tr("No capture devices found")),
                )
                .child(
                    div()
                        .max_w(px(512.))
                        .text_size(px(14.))
                        .line_height(px(20.3))
                        .text_color(theme.text_secondary)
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
                .text_size(px(13.))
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
                let preview = div()
                    .relative()
                    .w_full()
                    .h(px(preview_h))
                    .border(px(2.))
                    .border_color(idle_border)
                    .group_hover(group.clone(), move |s| s.border_color(hover_border))
                    .bg(Hsla::black())
                    .rounded(px(12.))
                    .p(px(if is_devices_tab { 0. } else { 4. }))
                    .overflow_hidden()
                    .flx("voice.screen-share-picker-modal.preview")
                    .child(
                        div()
                            .size_full()
                            .rounded(px(7.))
                            .bg(Hsla::black())
                            .overflow_hidden()
                            .flx("voice.screen-share-picker-modal.preview-image")
                            .children(thumbnail.map(|image| {
                                img(ImageSource::Render(image)).object_fit(ObjectFit::Contain).size_full()
                            })),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(10.))
                            .bg(Hsla::black().opacity(0.52))
                            .opacity(0.)
                            .group_hover(group.clone(), |s| s.opacity(1.))
                            .flx("voice.screen-share-picker-modal.picker-card-button.picker-card-preview.preview-overlay")
                            .child(
                                div()
                                    .px(px(24.))
                                    .py(px(12.))
                                    .rounded(px(10.))
                                    .bg(Hsla::white())
                                    .text_color(Hsla { h: 0., s: 0., l: 0.067, a: 1. })
                                    .text_size(px(15.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .shadow_md()
                                    .flx("voice.screen-share-picker-modal.picker-card-button.picker-card-preview.preview-action")
                                    .child(l10n::tr(if is_devices_tab { "Select device" } else { "Share screen" })),
                            ),
                    );
                let body = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .px(px(4.))
                    .pt(px(10.))
                    .flx("voice.screen-share-picker-modal.card-body")
                    .child(
                        div()
                            .size(px(20.))
                            .flex_none()
                            .flx("voice.screen-share-picker-modal.picker-card-button.picker-card-body.card-source-icon")
                            .child(
                                div()
                                    .size(px(20.))
                                    .flx("voice.screen-share-picker-modal.card-source-icon-image")
                                    .child(source_icon_element(app_icon, is_devices_tab, is_screen, &theme)),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(15.))
                            .line_height(px(19.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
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
        .flex()
        .flex_row()
        .items_center()
        .h(px(18.))
        .text_size(px(13.))
        .line_height(px(18.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text_secondary)
        .flx("voice.screen-share-picker-modal.stream-summary-details");
    for (i, detail) in details.into_iter().enumerate() {
        details_row = details_row.child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .flx("voice.screen-share-picker-modal.stream-summary-detail")
                .when(i > 0, |d| d.child(div().w(px(22.)).flex_none().flex().justify_center().child("•")))
                .child(detail),
        );
    }

    let gear_active = modal.menu.is_some();
    let footer = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .px(px(pad))
        .pt(px(14.))
        .pb(px(pad))
        .flx("voice.screen-share-picker-modal.footer")
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .flx("voice.screen-share-picker-modal.footer-start")
                .flx("voice.screen-share-picker-modal.stream-summary")
                .child(
                    div()
                        .h(px(20.))
                        .text_size(px(15.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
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
            div()
                .id("screen-share-stream-device-btn")
                .debug_selector(|| "screen-share-stream-device-btn".to_owned())
                .role(Role::Button)
                .aria_label(l10n::tr("Stream"))
                .h(px(36.))
                .min_w(px(128.))
                .px(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(theme.brand)
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(Hsla::white())
                .flx("voice.screen-share-picker-modal.button.stream-device")
                .when(!can_stream, |d| d.opacity(0.5))
                .when(can_stream, |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| this.start_camera_from_picker(window, cx)))
                })
                .child(l10n::tr("Stream"))
        }))
        .child(
            div()
                .id("screen-share-settings-btn")
                .debug_selector(|| "screen-share-settings-btn".to_owned())
                .role(Role::Button)
                .aria_label(l10n::tr("Stream settings"))
                .size(px(36.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.background_modifier_accent)
                .bg(theme.background_tertiary)
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .when(gear_active, |d| d.opacity(0.85))
                .flx("voice.screen-share-picker-modal.button.settings-click")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_screen_share_picker_menu(cx)))
                .child(
                    div()
                        .size(px(16.))
                        .flx("voice.screen-share-picker-modal.gear-icon")
                        .child(Icon::new(AppIcon::Gear).with_size(px(16.)).text_color(theme.foreground)),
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
        .rounded(px(16.))
        .border_1()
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
            .child(render_settings_menu(modal, theme, cx));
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
        .with_size(px(20.))
        .text_color(theme.text_secondary)
        .into_any_element(),
    }
}
