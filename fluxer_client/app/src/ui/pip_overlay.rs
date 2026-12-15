//! Floating stream PiP (`voice/components/pip_overlay/PiPOverlayInner.tsx`, `PiPHeader.tsx`,
//! `PiPFooter.tsx`, `voice/state/ScreenSharePiPController.ts`): while a stream is watched and the
//! call view is not on screen, the stream floats above the app. It can be dragged (snapping to the
//! nearest corner on release), resized from the corner opposite the snapped one, and sends the user
//! back to the call on double click or the header's "Back to call" button.
//!
//! The frame image is drawn only here while the call stage is hidden and only in `ui::voice_stage`
//! while it is shown, never in both.

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, ImageSource, MouseButton, MouseDownEvent, ObjectFit,
    Role, SharedString, StyledImage as _, Window, div, img, linear_color_stop, linear_gradient, prelude::*, px,
};

use super::video_viewer;
use super::voice_panel::{VoiceMenuKind, open_context_menu};
use super::l10n;
use crate::backend::voice::VoiceTrackSource;
use crate::client_view::{ActiveResize, ClientView};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;

pub(crate) const PIP_ASPECT: f32 = 16. / 9.;
pub(crate) const PIP_EDGE_PADDING: f32 = 20.;
pub(crate) const PIP_MIN_WIDTH: f32 = 240.;
const PIP_MAX_VIEWPORT_FRACTION: f32 = 0.7;
/// The window viewport includes the 32px desktop title bar above the client view the PiP is placed in.
const TITLE_BAR_HEIGHT: f32 = 32.;

/// Corner ids stored in `Prefs::voice_pip_corner`.
pub(crate) const CORNER_TOP_LEFT: u8 = 0;
pub(crate) const CORNER_TOP_RIGHT: u8 = 1;
pub(crate) const CORNER_BOTTOM_LEFT: u8 = 2;
pub(crate) const CORNER_BOTTOM_RIGHT: u8 = 3;

/// Transient PiP state: hover for the header and footer, live geometry while dragging or resizing.
#[derive(Default)]
pub struct PipState {
    pub(crate) hovered: bool,
    /// Window size seen by the last render, for drag release outside a render pass.
    pub(crate) viewport: (f32, f32),
    pub(crate) live_pos: Option<(f32, f32)>,
    pub(crate) live_width: Option<f32>,
}

pub(crate) fn pip_height(width: f32) -> f32 {
    (width / PIP_ASPECT).round()
}

pub(crate) fn clamp_width(width: f32, viewport_w: f32, viewport_h: f32) -> f32 {
    let max = (viewport_w.min(viewport_h * PIP_ASPECT) * PIP_MAX_VIEWPORT_FRACTION).max(PIP_MIN_WIDTH);
    width.clamp(PIP_MIN_WIDTH, max).round()
}

/// Top-left position of the PiP snapped to `corner`.
pub(crate) fn corner_position(corner: u8, viewport_w: f32, viewport_h: f32, width: f32) -> (f32, f32) {
    let height = pip_height(width);
    let left = PIP_EDGE_PADDING;
    let right = (viewport_w - width - PIP_EDGE_PADDING).max(left);
    let top = PIP_EDGE_PADDING;
    let bottom = (viewport_h - height - PIP_EDGE_PADDING).max(top);
    match corner {
        CORNER_TOP_LEFT => (left, top),
        CORNER_TOP_RIGHT => (right, top),
        CORNER_BOTTOM_LEFT => (left, bottom),
        _ => (right, bottom),
    }
}

/// Keeps a dragged PiP inside the window padding.
pub(crate) fn clamp_position(pos: (f32, f32), viewport_w: f32, viewport_h: f32, width: f32) -> (f32, f32) {
    let (min_x, min_y) = corner_position(CORNER_TOP_LEFT, viewport_w, viewport_h, width);
    let (max_x, max_y) = corner_position(CORNER_BOTTOM_RIGHT, viewport_w, viewport_h, width);
    (pos.0.clamp(min_x, max_x), pos.1.clamp(min_y, max_y))
}

/// The corner nearest to the PiP's centre on release (`pickCornerOnRelease` without fling velocity).
pub(crate) fn nearest_corner(pos: (f32, f32), viewport_w: f32, viewport_h: f32, width: f32) -> u8 {
    let cx = pos.0 + width / 2.;
    let cy = pos.1 + pip_height(width) / 2.;
    match (cx < viewport_w / 2., cy < viewport_h / 2.) {
        (true, true) => CORNER_TOP_LEFT,
        (false, true) => CORNER_TOP_RIGHT,
        (true, false) => CORNER_BOTTOM_LEFT,
        (false, false) => CORNER_BOTTOM_RIGHT,
    }
}

/// `"720p 30 FPS"` quality pill (`StreamInfoPill.tsx`).
pub(crate) fn quality_label(dims: Option<(u32, u32)>, fps: u32) -> Option<String> {
    let (_, h) = dims?;
    Some(if fps > 0 { format!("{h}p {fps} FPS") } else { format!("{h}p") })
}

impl ClientView {
    /// Whether the floating PiP is mounted: a stream is watched, the call stage is off screen and
    /// PiP is not disabled for screen shares.
    pub(crate) fn pip_visible(&self, show_voice_stage: bool) -> bool {
        !show_voice_stage
            && self.call_popout.is_none()
            && self.voice.watched_video_track.as_ref().is_some_and(|track| {
                self.voice_screen_share_pip_enabled || track.source != VoiceTrackSource::ScreenShare
            })
    }

    fn pip_viewport(window: &Window) -> (f32, f32) {
        let size = window.viewport_size();
        (f32::from(size.width), (f32::from(size.height) - TITLE_BAR_HEIGHT).max(0.))
    }

    fn pip_width(&self, window: &Window) -> f32 {
        let (vw, vh) = Self::pip_viewport(window);
        clamp_width(self.pip.live_width.unwrap_or(self.prefs.data.voice_pip_width as f32), vw, vh)
    }

    fn pip_position(&self, window: &Window) -> (f32, f32) {
        let (vw, vh) = Self::pip_viewport(window);
        let width = self.pip_width(window);
        self.pip
            .live_pos
            .unwrap_or_else(|| corner_position(self.prefs.data.voice_pip_corner, vw, vh, width))
    }

    pub(crate) fn begin_pip_drag(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.button != MouseButton::Left {
            return;
        }
        cx.stop_propagation();
        if ev.click_count >= 2 {
            self.active_resize = None;
            self.pip.live_pos = None;
            self.return_to_call(cx);
            return;
        }
        let (x, y) = self.pip_position(window);
        self.active_resize = Some(ActiveResize::PipDrag {
            start_x: f32::from(ev.position.x),
            start_y: f32::from(ev.position.y),
            origin_x: x,
            origin_y: y,
        });
        cx.notify();
    }

    pub(crate) fn begin_pip_resize(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.button != MouseButton::Left {
            return;
        }
        cx.stop_propagation();
        if ev.click_count >= 2 {
            // `PiPOverlayInner.tsx` resets the width on a double click of the handle.
            self.active_resize = None;
            self.pip.live_width = None;
            self.prefs.set_voice_pip_width(320);
            cx.notify();
            return;
        }
        // The grip sits on the side opposite the snapped corner: dragging away from it grows the PiP.
        let grip_on_right = matches!(self.prefs.data.voice_pip_corner, CORNER_TOP_LEFT | CORNER_BOTTOM_LEFT);
        self.active_resize = Some(ActiveResize::PipResize {
            start_x: f32::from(ev.position.x),
            start_w: self.pip_width(window),
            grows_right: grip_on_right,
        });
        cx.notify();
    }

    pub(crate) fn pip_drag_move(
        &mut self,
        active: ActiveResize,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (vw, vh) = Self::pip_viewport(window);
        match active {
            ActiveResize::PipDrag { start_x, start_y, origin_x, origin_y } => {
                let width = self.pip_width(window);
                let next = clamp_position(
                    (
                        origin_x + (f32::from(position.x) - start_x),
                        origin_y + (f32::from(position.y) - start_y),
                    ),
                    vw,
                    vh,
                    width,
                );
                if self.pip.live_pos != Some(next) {
                    self.pip.live_pos = Some(next);
                    cx.notify();
                }
            }
            ActiveResize::PipResize { start_x, start_w, grows_right } => {
                let dx = f32::from(position.x) - start_x;
                let next = clamp_width(start_w + if grows_right { dx } else { -dx }, vw, vh);
                if self.pip.live_width != Some(next) {
                    self.pip.live_width = Some(next);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    pub(crate) fn pip_finish(&mut self, active: ActiveResize) {
        let (vw, vh) = self.pip.viewport;
        match active {
            ActiveResize::PipDrag { .. } => {
                if let Some(pos) = self.pip.live_pos.take() {
                    let width = clamp_width(
                        self.pip.live_width.unwrap_or(self.prefs.data.voice_pip_width as f32),
                        vw,
                        vh,
                    );
                    let corner = nearest_corner(pos, vw, vh, width);
                    self.prefs.set_voice_pip_corner(corner);
                }
            }
            ActiveResize::PipResize { .. } => {
                if let Some(width) = self.pip.live_width.take() {
                    self.prefs.set_voice_pip_width(width as u32);
                }
            }
            _ => {}
        }
    }

    /// Double click or the header button: leave the PiP for the call view (`PiPOverlayInner.tsx`).
    pub(crate) fn return_to_call(&mut self, cx: &mut Context<Self>) {
        self.pip.hovered = false;
        self.open_voice_stage(cx);
        cx.notify();
    }

    fn set_pip_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.pip.hovered != hovered {
            self.pip.hovered = hovered;
            cx.notify();
        }
    }

    pub(crate) fn render_pip_overlay(
        &mut self,
        show_voice_stage: bool,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.pip_visible(show_voice_stage) {
            return None;
        }
        let track = self.voice.watched_video_track.clone()?;
        self.pip.viewport = Self::pip_viewport(window);
        let width = self.pip_width(window);
        let height = pip_height(width);
        let (x, y) = self.pip_position(window);
        let dragging = matches!(
            self.active_resize,
            Some(ActiveResize::PipDrag { .. } | ActiveResize::PipResize { .. })
        );
        let show_chrome = self.pip.hovered || dragging;
        let corner = self.prefs.data.voice_pip_corner;
        let grip_on_right = matches!(corner, CORNER_TOP_LEFT | CORNER_BOTTOM_LEFT);
        let grip_on_bottom = matches!(corner, CORNER_TOP_LEFT | CORNER_TOP_RIGHT);

        let label = video_viewer::participant_display_name(self, &track);
        let channel_name: SharedString =
            self.voice.channel_id.map_or_else(|| l10n::tr("Voice").into(), |id| self.voice_channel_name(id));
        let channel_tooltip = channel_name.clone();
        let pause_own_preview = !self.window_active
            && self.prefs.data.pause_own_screen_share_preview_on_unfocus
            && track.source == VoiceTrackSource::ScreenShare
            && self.user.as_ref().is_some_and(|u| {
                crate::backend::voice::parse_participant_user_id(&track.participant_identity) == Some(u.id)
            });
        let frame = if pause_own_preview { None } else { self.watched_video_frame.clone() };
        let dims = frame.as_ref().map(|(w, h, _)| (*w, *h));
        let quality = quality_label(dims, self.watched_video_fps);
        let menu = (track.source == VoiceTrackSource::ScreenShare).then_some(VoiceMenuKind::DisableScreenSharePopouts);
        let stop_track = track.clone();
        let viewers = screen_share_viewers(self, &track);

        let overlay_strong = gpui_kit::black().opacity(0.78);
        let overlay_transparent = gpui_kit::black().opacity(0.0);
        let hover_overlay = Hsla::white().opacity(0.12);
        let pill_bg = gpui_kit::black().opacity(0.55);
        let on_fill = theme.on_fill;

        let header = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(theme.rem(3.0))
            .py(theme.rem(0.5))
            .px(theme.rem(1.25))
            .bg(linear_gradient(
                180.,
                linear_color_stop(overlay_strong, 0.),
                linear_color_stop(overlay_transparent, 1.),
            ))
            .flex()
            .flex_row()
            .items_start()
            .flx("voice.pi-p-overlay.pi-p-overlay-inner.header-gradient")
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.rem(0.5))
                    .flx("voice.pi-p-overlay.pi-p-overlay-inner.header-content")
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .flx("voice.pi-p-overlay.pi-p-overlay-inner.header-left")
                            .child(
                                div()
                                    .id("pip-return-to-call")
                                    .role(Role::Button)
                                    .aria_label(l10n::tr("Back to call"))
                                    .debug_selector(|| "pip-return-to-call".to_owned())
                                    .min_w_0()
                                    .max_w_full()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.rem(0.375))
                                    .border_b(theme.rem(0.0625))
                                    .border_color(gpui_kit::transparent_black())
                                    .hover(move |s| s.border_color(on_fill))
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.return_to_call(cx)))
                                    .tooltip(move |window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(channel_tooltip.clone()).build(window, cx)
                                    })
                                    .flx("voice.pi-p-overlay.pi-p-overlay-inner.return-to-call-button")
                                    .child(
                                        Icon::new(AppIcon::ArrowLeftBold)
                                            .with_size(theme.rem(0.875))
                                            .text_color(on_fill),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(theme.rem(0.8125))
                                            .line_height(gpui_kit::relative(1.2))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(on_fill)
                                            .flx("voice.pi-p-overlay.pi-p-overlay-inner.return-to-call-label")
                                            .child(channel_name),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("pip-close")
                            .role(Role::Button)
                            .aria_label(l10n::tr("Stop watching stream"))
                            .debug_selector(|| "pip-close".to_owned())
                            .flex_none()
                            .size(theme.rem(1.75))
                            .rounded(theme.rem(0.375))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_overlay))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.pip.hovered = false;
                                this.toggle_watch_video_track(stop_track.clone(), cx);
                            }))
                            .flx("voice.pi-p-overlay.pi-p-overlay-inner.close-button")
                            .child(Icon::new(AppIcon::X).with_size(theme.rem(1.0)).text_color(on_fill)),
                    ),
            );

        let footer = div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(theme.rem(3.0))
            .py(theme.rem(0.5))
            .px(theme.rem(1.25))
            .bg(linear_gradient(
                0.,
                linear_color_stop(overlay_strong, 0.),
                linear_color_stop(overlay_transparent, 1.),
            ))
            .flex()
            .flex_row()
            .items_end()
            .flx("voice.pi-p-overlay.pi-p-overlay-inner.footer-gradient")
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.rem(0.5))
                    .flx("voice.pi-p-overlay.pi-p-overlay-inner.footer-content")
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .flx("voice.pi-p-overlay.pi-p-overlay-inner.footer-left")
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme.rem(0.75))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(on_fill)
                                    .flx("voice.pi-p-overlay.pi-p-overlay-inner.streamer-name")
                                    .child(label),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.rem(0.375))
                            .flx("voice.pi-p-overlay.pi-p-overlay-inner.footer-right")
                            .children(quality.map(|text| {
                                div()
                                    .flex_none()
                                    .px(theme.rem(0.375))
                                    .py(theme.rem(0.125))
                                    .rounded(theme.rem(0.25))
                                    .bg(pill_bg)
                                    .text_size(theme.rem(0.625))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(on_fill)
                                    .flx("voice.pi-p-overlay.pi-p-overlay-inner.stream-info-pill")
                                    .child(text)
                            }))
                            .children(viewer_badge(theme, viewers)),
                    ),
            );

        let grip = div()
            .id("pip-resize-handle")
            .role(Role::Button)
            .aria_label(l10n::tr("Resize"))
            .debug_selector(|| "pip-resize-handle".to_owned())
            .absolute()
            .when(grip_on_right, |d| d.right_0())
            .when(!grip_on_right, |d| d.left_0())
            .when(grip_on_bottom, |d| d.bottom_0())
            .when(!grip_on_bottom, |d| d.top_0())
            .size(theme.scaled_px(24.))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_pip_resize))
            .flx("voice.pi-p-overlay.pi-p-overlay-inner.resize-handle");

        Some(
            div()
                .id("pip-overlay")
                .debug_selector(|| "pip-overlay".to_owned())
                .role(Role::Region)
                .aria_label(l10n::tr("Watched video stream"))
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(width))
                .h(px(height))
                .rounded(theme.rem(0.75))
                .overflow_hidden()
                .bg(theme.background_secondary_alt)
                .shadow_lg()
                .cursor_pointer()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.set_pip_hovered(*hovered, cx)))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_pip_drag))
                .when_some(menu, |d, kind| d.on_mouse_down(MouseButton::Right, open_context_menu(kind, cx)))
                .flx("voice.pi-p-overlay.pi-p-overlay-inner.container")
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .map(|d| match frame {
                            Some((_, _, image)) => d.child(
                                img(ImageSource::Render(image)).object_fit(ObjectFit::Contain).size_full(),
                            ),
                            None => d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .flx("pip-overlay-waiting")
                                    .child(l10n::tr("Waiting for video frames...")),
                            ),
                        }),
                )
                .when(show_chrome, |d| d.child(header).child(footer))
                .child(grip)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_sit_inside_the_padding_below_the_title_bar() {
        assert_eq!(corner_position(CORNER_TOP_LEFT, 1280., 800., 320.), (20., 20.));
        assert_eq!(corner_position(CORNER_BOTTOM_RIGHT, 1280., 800., 320.), (940., 600.));
        assert_eq!(corner_position(CORNER_TOP_RIGHT, 1280., 800., 320.), (940., 20.));
        assert_eq!(corner_position(CORNER_BOTTOM_LEFT, 1280., 800., 320.), (20., 600.));
    }

    #[test]
    fn release_snaps_to_the_nearest_corner() {
        assert_eq!(nearest_corner((30., 60.), 1280., 800., 320.), CORNER_TOP_LEFT);
        assert_eq!(nearest_corner((900., 80.), 1280., 800., 320.), CORNER_TOP_RIGHT);
        assert_eq!(nearest_corner((100., 500.), 1280., 800., 320.), CORNER_BOTTOM_LEFT);
        assert_eq!(nearest_corner((800., 500.), 1280., 800., 320.), CORNER_BOTTOM_RIGHT);
    }

    #[test]
    fn width_is_bounded_by_min_and_viewport_fraction() {
        assert_eq!(clamp_width(100., 1280., 800.), PIP_MIN_WIDTH);
        assert_eq!(clamp_width(5000., 1280., 800.), (1280. * 0.7_f32).round());
        assert_eq!(clamp_width(400., 1280., 800.), 400.);
    }

    #[test]
    fn drag_position_stays_inside_the_window() {
        assert_eq!(clamp_position((-50., -50.), 1280., 800., 320.), (20., 20.));
        assert_eq!(clamp_position((5000., 5000.), 1280., 800., 320.), (940., 600.));
    }

    #[test]
    fn quality_pill_text() {
        assert_eq!(quality_label(Some((1920, 1080)), 60).as_deref(), Some("1080p 60 FPS"));
        assert_eq!(quality_label(Some((1280, 720)), 0).as_deref(), Some("720p"));
        assert_eq!(quality_label(None, 30), None);
    }
}

/// Users watching this screen share (`useStreamSpectators`); 0 for cameras
/// and when nobody watches, which hides the badge.
#[inline(never)]
fn screen_share_viewers(view: &ClientView, track: &crate::backend::voice::TrackSubscriptionKey) -> usize {
    if track.source != VoiceTrackSource::ScreenShare {
        return 0;
    }
    crate::backend::voice::parse_participant_user_id(&track.participant_identity)
        .map_or(0, |streamer| view.voice.stream_spectators(streamer).len())
}

/// Footer-right viewer count (`PiPFooter.tsx` `viewerBadge`): eye icon plus
/// the number, only for a watched screen share. TODO(backlog): the official
/// icon is the fill weight; only the outline `Eye` asset exists.
#[inline(never)]
fn viewer_badge(theme: &Theme, viewers: usize) -> Option<AnyElement> {
    if viewers == 0 {
        return None;
    }
    let muted = theme.on_fill.opacity(0.72);
    Some(
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(theme.rem(0.1875))
            .text_size(theme.rem(0.75))
            .font_weight(FontWeight::MEDIUM)
            .text_color(muted)
            .flx("voice.pi-p-overlay.pi-p-overlay-inner.spectator-badge")
            .child(Icon::new(AppIcon::Eye).with_size(theme.rem(0.875)).text_color(muted))
            .child(viewers.to_string())
            .into_any_element(),
    )
}
