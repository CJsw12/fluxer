//! Full-window image/GIF lightbox (`MediaViewerModal`): gallery navigation
//! (Left/Right arrows & buttons), click-to-zoom (1x..5x, 1.25x steps, 2.5x tap),
//! wheel & drag panning, 90-degree CCW/CW rotation with dimension swap, copy link,
//! and open externally through the trusted-domain check.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fluxer_client_core::rest::SaveMessageMemeRequest;
use fluxer_client_core::state::{Snowflake, animated_proxy_url, static_proxy_url};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::Escape;
use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Corners, FocusHandle, FontWeight, ImageCache, ImageSource, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, RenderImage, ScrollDelta,
    ScrollEvent, SharedString, StyledImage as _, Window, canvas, div, img, prelude::*, px,
};

use super::embed::{self, MediaKind, MediaView};
use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::media_context_menu::{self, MediaContextMenu, MediaContextMenuTarget, MediaMenuKind};
use crate::ui::overlay::Overlay;
use crate::view_model::{FileAttachmentRow, ImagePreview};

pub const CONTEXT: &str = "MediaViewerModal";
const MAX_STAGE_WIDTH: f32 = 960.;
const MAX_STAGE_HEIGHT: f32 = 640.;
const MAX_STILL_DEVICE_WIDTH: f32 = 1920.;
const MAX_STILL_DEVICE_HEIGHT: f32 = 1280.;
const MAX_ANIMATED_DEVICE_WIDTH: f32 = 960.;
const MAX_ANIMATED_DEVICE_HEIGHT: f32 = 720.;

/// Official pan/zoom constants (`PanZoomMath.ts:3-8`).
pub const MIN_ZOOM: f32 = 1.0;
pub const DEFAULT_ZOOM: f32 = 2.5;
pub const MAX_ZOOM: f32 = 5.0;
pub const ZOOM_STEP: f32 = 1.25;
pub const ZOOM_EPSILON: f32 = 0.015;
pub const TAP_MOVE_THRESHOLD: f32 = 20.0;
const WHEEL_LINE_PX: f32 = 40.0;

/// Session-tracked favorite meme record returned by `POST /channels/{c}/messages/{m}/memes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFavoriteMeme {
    /// Meme id used for `DELETE /users/@me/memes/{id}`.
    pub id: String,
    /// Source message attachment id the meme was saved from.
    pub attachment_id: Option<String>,
    pub url: String,
}

/// Default meme name for a media URL: last path segment without its extension (max 100 chars).
pub fn default_meme_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let file = path.rsplit('/').next().unwrap_or_default();
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let name: String = if stem.trim().is_empty() { "media".to_owned() } else { stem.trim().chars().take(100).collect() };
    name
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaViewerItem {
    /// Original URL copied to clipboard or opened externally.
    pub url: SharedString,
    /// High-resolution proxy variant rendered inside the viewer.
    pub preview_url: SharedString,
    /// Fallback still URL if animated variant fails to decode.
    pub fallback_url: Option<SharedString>,
    pub width: f32,
    pub height: f32,
    pub animated: bool,
    pub label: Option<SharedString>,
    pub channel_id: Option<Snowflake>,
    pub message_id: Option<Snowflake>,
    pub attachment_id: Option<SharedString>,
    pub can_delete: bool,
    file: Option<FileAttachmentRow>,
}

impl MediaViewerItem {
    pub fn can_favorite(&self) -> bool {
        self.file.is_none()
            && self.channel_id.is_some()
            && self.message_id.is_some()
            && self.attachment_id.as_deref().is_some_and(|id| !id.is_empty())
    }

    pub fn can_delete_attachment(&self) -> bool {
        self.can_delete
            && self.channel_id.is_some()
            && self.message_id.is_some()
            && self.attachment_id.as_deref().is_some_and(|id| !id.is_empty())
    }

    fn menu_kind(&self) -> MediaMenuKind {
        match &self.file {
            Some(file) => super::message_row::file_menu_kind(file.content_type.as_deref()),
            None if self.animated => MediaMenuKind::Gif,
            None => MediaMenuKind::Image,
        }
    }

    fn context_target(&self, is_favorited: bool) -> MediaContextMenuTarget {
        MediaContextMenuTarget::new(self.menu_kind(), self.url.clone())
            .with_proxy(self.file.is_none().then(|| self.preview_url.clone()))
            .with_name(self.label.clone())
            .with_message_attachment(
                self.channel_id,
                self.message_id,
                self.attachment_id.clone(),
                self.can_delete,
            )
            .with_favorited(is_favorited)
    }
}

#[derive(Clone, Copy, Debug)]
struct ViewerDrag {
    start_x: f32,
    start_y: f32,
    origin_pan_x: f32,
    origin_pan_y: f32,
    moved: bool,
}

pub struct MediaViewerModal {
    pub items: Vec<MediaViewerItem>,
    pub index: usize,
    pub scale: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    /// Accumulated rotation in 90-degree increments (CCW = -90, CW = +90).
    pub rotation_deg: i32,
    drag: Option<ViewerDrag>,
    rotated_cache: RefCell<Option<(usize, u8, Arc<RenderImage>)>>,
    pub focus: FocusHandle,
    playback: Cell<ViewerPlayback>,
    pub context_menu: Option<(MediaContextMenu, Point<Pixels>)>,
}

impl MediaViewerModal {
    pub fn is_zoomed(&self) -> bool {
        is_zoomed_scale(self.scale)
    }

    pub fn can_zoom_in(&self) -> bool {
        can_step_scale(self.scale, ZOOM_STEP)
    }

    pub fn can_zoom_out(&self) -> bool {
        can_step_scale(self.scale, 1.0 / ZOOM_STEP)
    }

    pub fn rotation_quarters(&self) -> u8 {
        rotated_quarters(self.rotation_deg)
    }

    pub fn is_default_view(&self) -> bool {
        !self.is_zoomed()
            && self.pan_x.abs() < 0.5
            && self.pan_y.abs() < 0.5
            && self.rotation_quarters() == 0
    }

    fn current_stage_base_size(&self) -> (f32, f32) {
        self.items
            .get(self.index)
            .map(|item| rotated_stage_base_size(item.width, item.height, self.rotation_deg))
            .unwrap_or((MAX_STAGE_WIDTH, MAX_STAGE_HEIGHT))
    }

    fn clamp_pan(&mut self) {
        let (base_w, base_h) = self.current_stage_base_size();
        let (x, y) = clamp_pan_for_scale(self.pan_x, self.pan_y, base_w, base_h, base_w, base_h, self.scale);
        self.pan_x = x;
        self.pan_y = y;
    }

    fn reset_transform(&mut self) {
        self.scale = MIN_ZOOM;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.rotation_deg = nearest_default_rotation_degrees(self.rotation_deg);
        self.drag = None;
    }
}

pub fn clamp_zoom(scale: f32) -> f32 {
    if !scale.is_finite() {
        return MIN_ZOOM;
    }
    scale.clamp(MIN_ZOOM, MAX_ZOOM)
}

pub fn is_zoomed_scale(scale: f32) -> bool {
    scale > MIN_ZOOM + ZOOM_EPSILON
}

pub fn can_step_scale(scale: f32, factor: f32) -> bool {
    (clamp_zoom(scale * factor) - scale).abs() > ZOOM_EPSILON
}

pub fn rotated_quarters(rotation_deg: i32) -> u8 {
    (rotation_deg.rem_euclid(360) / 90) as u8
}

pub fn is_rotation_swapped(rotation_deg: i32) -> bool {
    rotated_quarters(rotation_deg) % 2 == 1
}

pub fn nearest_default_rotation_degrees(rotation_deg: i32) -> i32 {
    ((rotation_deg as f32 / 360.0).round() as i32) * 360
}

/// Base displayed `(width, height)` inside the viewer stage after 90/270 degree swap.
pub fn rotated_stage_base_size(width: f32, height: f32, rotation_deg: i32) -> (f32, f32) {
    let (rw, rh) = if is_rotation_swapped(rotation_deg) {
        (height, width)
    } else {
        (width, height)
    };
    if !rw.is_finite() || !rh.is_finite() || rw <= 0.0 || rh <= 0.0 {
        return (320.0, 240.0);
    }
    let fit = (MAX_STAGE_WIDTH / rw).min(MAX_STAGE_HEIGHT / rh).min(1.0);
    ((rw * fit).max(1.0), (rh * fit).max(1.0))
}

pub fn clamp_pan_for_scale(
    pan_x: f32,
    pan_y: f32,
    content_w: f32,
    content_h: f32,
    viewport_w: f32,
    viewport_h: f32,
    scale: f32,
) -> (f32, f32) {
    if !is_zoomed_scale(scale) {
        return (0.0, 0.0);
    }
    let max_x = ((content_w * scale - viewport_w) * 0.5).max(0.0);
    let max_y = ((content_h * scale - viewport_h) * 0.5).max(0.0);
    (pan_x.clamp(-max_x, max_x), pan_y.clamp(-max_y, max_y))
}

fn rotate_pixel_buffer(src: &[u8], w: u32, h: u32, quarters: u8) -> Option<(u32, u32, Vec<u8>)> {
    let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if src.len() < expected || w == 0 || h == 0 {
        return None;
    }
    let (nw, nh) = if quarters % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; expected];
    let w_usize = w as usize;
    let h_usize = h as usize;
    let nw_usize = nw as usize;
    for y in 0..h_usize {
        for x in 0..w_usize {
            let (dx, dy) = match quarters % 4 {
                1 => (h_usize - 1 - y, x),
                2 => (w_usize - 1 - x, h_usize - 1 - y),
                3 => (y, w_usize - 1 - x),
                _ => (x, y),
            };
            let s_idx = (y * w_usize + x) * 4;
            let d_idx = (dy * nw_usize + dx) * 4;
            out[d_idx..d_idx + 4].copy_from_slice(&src[s_idx..s_idx + 4]);
        }
    }
    Some((nw, nh, out))
}

fn rotate_render_image(source: &RenderImage, quarters: u8) -> Option<Arc<RenderImage>> {
    let q = quarters % 4;
    if q == 0 {
        return None;
    }
    let count = source.frame_count();
    if count == 0 {
        return None;
    }
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let size = source.size(i);
        let w = u32::try_from(size.width.0).ok()?;
        let h = u32::try_from(size.height.0).ok()?;
        let bytes = source.as_bytes(i)?;
        let (nw, nh, rotated) = rotate_pixel_buffer(bytes, w, h, q)?;
        let buf = image::RgbaImage::from_raw(nw, nh, rotated)?;
        frames.push(image::Frame::from_parts(buf, 0, 0, source.delay(i)));
    }
    Some(Arc::new(RenderImage::new(frames)))
}

#[derive(Clone, Copy, Default)]
struct ViewerPlayback {
    frame: usize,
    deadline: Option<Instant>,
}

impl ViewerPlayback {
    fn tick(&mut self, now: Instant, count: usize, active: bool, delay: impl Fn(usize) -> Duration) -> usize {
        self.frame = self.frame.min(count - 1);
        if !active {
            self.deadline = None;
        } else if self.deadline.is_none_or(|deadline| now >= deadline) {
            if self.deadline.is_some() {
                self.frame = (self.frame + 1) % count;
            }
            self.deadline = Some(now + delay(self.frame).max(Duration::from_millis(16)));
        }
        self.frame
    }
}

fn fit_viewer_sizes(width: f32, height: f32, scale: f32, animated: bool) -> (f32, f32, u32, u32) {
    let w = if width.is_finite() && width > 0. { width } else { 800. };
    let h = if height.is_finite() && height > 0. { height } else { 600. };
    let safe_scale = if scale.is_finite() && scale > 0. { scale } else { 1. };
    let css_scale = (MAX_STAGE_WIDTH / w).min(MAX_STAGE_HEIGHT / h).min(2.0);
    let css_w = (w * css_scale).clamp(1., MAX_STAGE_WIDTH);
    let css_h = (h * css_scale).clamp(1., MAX_STAGE_HEIGHT);
    let (max_dev_w, max_dev_h) = if animated {
        (MAX_ANIMATED_DEVICE_WIDTH, MAX_ANIMATED_DEVICE_HEIGHT)
    } else {
        (MAX_STILL_DEVICE_WIDTH, MAX_STILL_DEVICE_HEIGHT)
    };
    let dev_scale = (max_dev_w / css_w).min(max_dev_h / css_h).min(safe_scale);
    let dev_w = (css_w * dev_scale).round().clamp(1., max_dev_w) as u32;
    let dev_h = (css_h * dev_scale).round().clamp(1., max_dev_h) as u32;
    (css_w, css_h, dev_w, dev_h)
}

pub fn from_attachment(image: &ImagePreview, scale: f32) -> MediaViewerItem {
    from_attachment_with_message(image, scale, None, None, false)
}

pub fn from_attachment_in_message(
    image: &ImagePreview,
    scale: f32,
    channel_id: Snowflake,
    message_id: Snowflake,
    can_delete: bool,
) -> MediaViewerItem {
    from_attachment_with_message(image, scale, Some(channel_id), Some(message_id), can_delete)
}

fn from_attachment_with_message(
    image: &ImagePreview,
    scale: f32,
    channel_id: Option<Snowflake>,
    message_id: Option<Snowflake>,
    can_delete: bool,
) -> MediaViewerItem {
    let (css_w, css_h, dev_w, dev_h) = fit_viewer_sizes(image.width, image.height, scale, image.animated);
    let preview_url: SharedString = match &image.proxy_url {
        Some(proxy) if image.animated => animated_proxy_url(proxy, dev_w, dev_h).into(),
        Some(proxy) => static_proxy_url(proxy, dev_w, dev_h).into(),
        None => image.url.clone(),
    };
    let fallback_url = image
        .proxy_url
        .as_deref()
        .map(|proxy| SharedString::from(static_proxy_url(proxy, dev_w, dev_h)))
        .or_else(|| Some(image.url.clone()));
    MediaViewerItem {
        url: image.url.clone(),
        preview_url,
        fallback_url,
        width: css_w,
        height: css_h,
        animated: image.animated,
        label: None,
        channel_id,
        message_id,
        attachment_id: image.id.clone(),
        can_delete,
        file: None,
    }
}

pub fn from_embed_media(media: &MediaView, scale: f32) -> Option<MediaViewerItem> {
    if !matches!(media.kind, MediaKind::Image | MediaKind::Animated | MediaKind::Gifv) {
        return None;
    }
    let url = media
        .open_url
        .clone()
        .or_else(|| media.source.clone())
        .or_else(|| media.poster.clone())?;
    let animated = matches!(media.kind, MediaKind::Animated | MediaKind::Gifv);
    let (css_w, css_h, dev_w, dev_h) = fit_viewer_sizes(media.width, media.height, scale, animated);
    let preview_url: SharedString = match (media.kind, media.source.as_deref()) {
        (MediaKind::Gifv, Some(src)) if crate::ui::embed::is_video_proxy_url(src) => media
            .poster
            .as_deref()
            .map(|poster| SharedString::from(animated_proxy_url(poster, dev_w, dev_h)))
            .unwrap_or_else(|| url.clone()),
        (_, Some(src)) if animated => animated_proxy_url(src, dev_w, dev_h).into(),
        (_, Some(src)) => static_proxy_url(src, dev_w, dev_h).into(),
        (_, None) => media.poster.clone().unwrap_or_else(|| url.clone()),
    };
    let fallback_url = media.poster.clone().or_else(|| media.open_url.clone());
    Some(MediaViewerItem {
        url,
        preview_url,
        fallback_url,
        width: css_w,
        height: css_h,
        animated,
        label: media.label.clone(),
        channel_id: None,
        message_id: None,
        attachment_id: None,
        can_delete: false,
        file: None,
    })
}

pub(super) fn from_file(file: &FileAttachmentRow) -> MediaViewerItem {
    MediaViewerItem {
        url: file.url.clone().into(),
        preview_url: "".into(),
        fallback_url: None,
        width: 0.,
        height: 0.,
        animated: false,
        label: Some(file.filename.clone().into()),
        channel_id: None,
        message_id: None,
        attachment_id: Some(file.id.clone().into()),
        can_delete: false,
        file: Some(file.clone()),
    }
}

impl ClientView {
    pub(crate) fn open_media_viewer(
        &mut self,
        items: Vec<MediaViewerItem>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let clamped = index.min(items.len() - 1);
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let focus = cx.focus_handle();
        self.overlay = Overlay::MediaViewer(MediaViewerModal {
            items,
            index: clamped,
            scale: MIN_ZOOM,
            pan_x: 0.0,
            pan_y: 0.0,
            rotation_deg: 0,
            drag: None,
            rotated_cache: RefCell::new(None),
            focus: focus.clone(),
            playback: Cell::default(),
            context_menu: None,
        });
        window.focus(&focus, cx);
        self.sync_viewer_playback(cx);
        cx.notify();
    }

    /// Starts playback for a video/audio item shown in the viewer (official `autoPlay`).
    fn sync_viewer_playback(&mut self, cx: &mut Context<Self>) {
        let file = match &self.overlay {
            Overlay::MediaViewer(modal) => modal.items.get(modal.index).and_then(|item| item.file.clone()),
            _ => None,
        };
        self.sync_viewer_media(file.as_ref(), cx);
    }

    pub(crate) fn media_viewer_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Overlay::MediaViewer(modal) = &mut self.overlay else { return };
        if modal.items.is_empty() {
            return;
        }
        let next = (modal.index as isize + delta).clamp(0, (modal.items.len() - 1) as isize) as usize;
        if next != modal.index {
            modal.index = next;
            modal.scale = MIN_ZOOM;
            modal.pan_x = 0.0;
            modal.pan_y = 0.0;
            modal.rotation_deg = 0;
            modal.drag = None;
            modal.rotated_cache.borrow_mut().take();
            modal.playback.set(ViewerPlayback::default());
            modal.context_menu = None;
            self.sync_viewer_playback(cx);
            cx.notify();
        }
    }

    pub(crate) fn media_viewer_set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        if let Overlay::MediaViewer(modal) = &mut self.overlay {
            let next = clamp_zoom(scale);
            if (modal.scale - next).abs() > 0.0001 {
                modal.scale = next;
                if !modal.is_zoomed() {
                    modal.pan_x = 0.0;
                    modal.pan_y = 0.0;
                } else {
                    modal.clamp_pan();
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn media_viewer_step_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        if let Overlay::MediaViewer(modal) = &mut self.overlay {
            let next = clamp_zoom(modal.scale * factor);
            if (modal.scale - next).abs() > ZOOM_EPSILON * 0.1 {
                modal.scale = next;
                if !modal.is_zoomed() {
                    modal.pan_x = 0.0;
                    modal.pan_y = 0.0;
                } else {
                    modal.clamp_pan();
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn media_viewer_toggle_zoom(&mut self, cx: &mut Context<Self>) {
        if let Overlay::MediaViewer(modal) = &mut self.overlay {
            if modal.is_zoomed() {
                modal.scale = MIN_ZOOM;
                modal.pan_x = 0.0;
                modal.pan_y = 0.0;
            } else {
                modal.scale = DEFAULT_ZOOM;
                modal.clamp_pan();
            }
            cx.notify();
        }
    }

    pub(crate) fn media_viewer_rotate(&mut self, delta_deg: i32, cx: &mut Context<Self>) {
        if let Overlay::MediaViewer(modal) = &mut self.overlay {
            modal.rotation_deg = modal.rotation_deg.wrapping_add(delta_deg);
            modal.clamp_pan();
            cx.notify();
        }
    }

    pub(crate) fn media_viewer_reset(&mut self, cx: &mut Context<Self>) {
        if let Overlay::MediaViewer(modal) = &mut self.overlay {
            if !modal.is_default_view() {
                modal.reset_transform();
                cx.notify();
            }
        }
    }

    pub(crate) fn media_viewer_pan_by(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        if let Overlay::MediaViewer(modal) = &mut self.overlay {
            if !modal.is_zoomed() {
                return;
            }
            let prev = (modal.pan_x, modal.pan_y);
            modal.pan_x += dx;
            modal.pan_y += dy;
            modal.clamp_pan();
            if (modal.pan_x - prev.0).abs() > 0.01 || (modal.pan_y - prev.1).abs() > 0.01 {
                cx.notify();
            }
        }
    }

    pub(crate) fn open_media_viewer_context_menu(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        let Overlay::MediaViewer(modal) = &self.overlay else { return };
        let Some(item) = modal.items.get(modal.index) else { return };
        let target = item.context_target(self.is_media_favorited(item.attachment_id.as_deref(), item.url.as_ref()));
        let Overlay::MediaViewer(modal) = &mut self.overlay else { return };
        modal.context_menu = Some((MediaContextMenu { target }, anchor));
        cx.notify();
    }

    /// Whether the session already saved this attachment/url as a favorite meme.
    pub(crate) fn is_media_favorited(&self, attachment_id: Option<&str>, url: &str) -> bool {
        self.favorite_memes
            .iter()
            .any(|m| attachment_id.is_some_and(|a| m.attachment_id.as_deref() == Some(a)) || m.url == url)
    }

    /// Official `MediaControls` favorite button / `Add to favorites`: saves an unsaved message
    /// attachment (`POST .../memes`) or removes an already saved one (`DELETE /users/@me/memes/{id}`).
    pub(crate) fn toggle_media_favorite(&mut self, target: &MediaContextMenuTarget, cx: &mut Context<Self>) {
        let attachment_id = target.attachment_id.as_deref();
        if let Some(saved) = self
            .favorite_memes
            .iter()
            .find(|m| attachment_id.is_some_and(|a| m.attachment_id.as_deref() == Some(a)) || m.url == target.url.as_ref())
        {
            self.backend.delete_favorite_meme(saved.id.clone());
            return;
        }
        // TODO(backlog): embed media (`embed_index`) and name/alt/tags form (`AddFavoriteMemeModal`).
        let (Some(channel_id), Some(message_id), Some(attachment_id)) =
            (target.channel_id, target.message_id, attachment_id.filter(|id| !id.is_empty()))
        else {
            return;
        };
        let name = target
            .default_name
            .as_ref()
            .map(|n| default_meme_name(n))
            .filter(|n| n != "media")
            .unwrap_or_else(|| default_meme_name(target.download_url()));
        let req = SaveMessageMemeRequest { attachment_id: Some(attachment_id.to_owned()), name, ..Default::default() };
        self.backend.save_favorite_meme(channel_id, message_id, req, target.url.to_string());
        cx.notify();
    }

    pub(crate) fn finish_favorite_meme_saved(
        &mut self,
        meme_id: String,
        attachment_id: Option<String>,
        url: String,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match error {
            Some(err) => self.show_error_toast(err, cx),
            None => {
                self.favorite_memes.retain(|m| m.id != meme_id);
                self.favorite_memes.push(SavedFavoriteMeme { id: meme_id, attachment_id, url });
                self.show_toast(l10n::tr("Added to saved media"), cx);
            }
        }
    }

    pub(crate) fn finish_favorite_meme_deleted(&mut self, meme_id: String, error: Option<String>, cx: &mut Context<Self>) {
        match error {
            Some(err) => self.show_error_toast(err, cx),
            None => {
                self.favorite_memes.retain(|m| m.id != meme_id);
                self.show_toast(l10n::tr("Removed from saved media"), cx);
            }
        }
    }

    /// Official `MediaControls` delete / `Delete attachment`: confirms (`Delete Attachment`) unless
    /// `skip_confirm` (Shift+click), then `DELETE .../attachments/{id}`.
    pub(crate) fn request_delete_media_attachment(
        &mut self,
        target: &MediaContextMenuTarget,
        skip_confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !target.can_delete_attachment() {
            return;
        }
        let (Some(channel_id), Some(message_id), Some(attachment_id)) =
            (target.channel_id, target.message_id, target.attachment_id.as_ref().map(ToString::to_string))
        else {
            return;
        };
        if skip_confirm {
            self.backend.delete_message_attachment(channel_id, message_id, attachment_id);
            return;
        }
        let view = cx.weak_entity();
        let description = l10n::tr("Are you sure you want to delete this attachment? This action cannot be undone.");
        window.open_alert_dialog(cx, move |alert, window, _| {
            let margin_top = crate::ui::alert_center::alert_margin_top(window, &description, 0.0);
            let view = view.clone();
            let attachment_id = attachment_id.clone();
            alert
                .confirm()
                .margin_top(margin_top)
                .title(l10n::tr("Delete Attachment"))
                .description(description.clone())
                .ok_text(l10n::tr("Delete Attachment"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let attachment_id = attachment_id.clone();
                    let _ = view.update(cx, |v, _| {
                        v.backend.delete_message_attachment(channel_id, message_id, attachment_id);
                    });
                    true
                })
        });
    }

    pub(crate) fn finish_attachment_deleted(
        &mut self,
        _channel_id: Snowflake,
        _message_id: Snowflake,
        _attachment_id: String,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match error {
            Some(err) => self.show_error_toast(err, cx),
            None => {
                // Official viewer closes after a successful delete.
                if matches!(self.overlay, Overlay::MediaViewer(_)) {
                    self.prepare_overlay_replace(cx);
                    self.overlay = Overlay::None;
                    self.focus_composer_later(cx);
                }
                self.refresh(cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn close_media_viewer_context_menu(&mut self, cx: &mut Context<Self>) {
        if let Overlay::MediaViewer(modal) = &mut self.overlay
            && modal.context_menu.is_some()
        {
            modal.context_menu = None;
            cx.notify();
        }
    }
}

pub fn render(
    client: &ClientView,
    modal: &MediaViewerModal,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let Some(item) = modal.items.get(modal.index).cloned() else {
        return div().into_any_element();
    };
    let count = modal.items.len();
    let has_prev = modal.index > 0;
    let has_next = modal.index + 1 < count;
    let zoomed = modal.is_zoomed();
    let can_zoom_in = modal.can_zoom_in();
    let can_zoom_out = modal.can_zoom_out();
    let is_default_view = modal.is_default_view();
    let dragging = modal.drag.is_some() && zoomed;
    let quarters = modal.rotation_quarters();
    let is_file = item.file.is_some();
    let copy_url = item.url.clone();
    let open_url = item.url.clone();
    let is_favorited = client.is_media_favorited(item.attachment_id.as_deref(), item.url.as_ref());
    let can_favorite = item.can_favorite();
    let favorite_color = theme.brand;
    let can_delete = item.can_delete_attachment();
    let action_target = item.context_target(is_favorited);

    let cache = embed::image_cache(cx);
    let fallback_url = item.fallback_url.clone().unwrap_or_else(|| item.url.clone());
    let placeholder_bg = theme.image_placeholder;
    let muted_fg = theme.muted_foreground;

    // Load the decoded RenderImage when we need manual GIF playback OR 90/180/270 rotation.
    let need_decoded = !is_file && (quarters != 0 || (item.animated && cx.reduce_motion()));
    let loaded_image = if need_decoded
        && let ImageSource::Resource(resource) = ImageSource::from(item.preview_url.clone())
    {
        cache
            .update(cx, |cache, cx| cache.load(&resource, window, cx))
            .and_then(Result::ok)
    } else {
        None
    };

    let rotated_image = if quarters != 0 {
        if let Some(source) = &loaded_image {
            let mut cached = modal.rotated_cache.borrow_mut();
            let hit = cached
                .as_ref()
                .filter(|(idx, q, _)| *idx == modal.index && *q == quarters)
                .map(|(_, _, img)| img.clone());
            if let Some(img) = hit {
                Some(img)
            } else if let Some(rot) = rotate_render_image(source, quarters) {
                *cached = Some((modal.index, quarters, rot.clone()));
                Some(rot)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let (base_w, base_h) = rotated_stage_base_size(item.width, item.height, modal.rotation_deg);
    let scaled_w = base_w * modal.scale;
    let scaled_h = base_h * modal.scale;
    let (pan_x, pan_y) = clamp_pan_for_scale(modal.pan_x, modal.pan_y, base_w, base_h, base_w, base_h, modal.scale);
    let img_left = (base_w - scaled_w) * 0.5 + pan_x;
    let img_top = (base_h - scaled_h) * 0.5 + pan_y;
    let (width, height) = (px(scaled_w), px(scaled_h));

    let paint_image_el = |image: Arc<RenderImage>| -> AnyElement {
        let frame = if image.frame_count() > 1 {
            let mut playback = modal.playback.get();
            let active = window.is_window_active();
            let f = playback.tick(Instant::now(), image.frame_count(), active, |frame| image.delay(frame).into());
            modal.playback.set(playback);
            if active {
                window.request_animation_frame();
            }
            f
        } else {
            0
        };
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let image_bounds = ObjectFit::Contain.get_bounds(bounds, image.size(frame));
                if let Err(error) = window.paint_image(bounds, image_bounds, Corners::default(), image, frame, false) {
                    tracing::debug!(%error, "could not paint viewer frame");
                }
            },
        )
        .w(width)
        .h(height)
        .into_any_element()
    };

    let image_el = if let Some(file) = &item.file
        && super::message_row::file_menu_kind(file.content_type.as_deref()) == MediaMenuKind::Video
        && crate::media_playback::is_playable_video(file.content_type.as_deref(), &file.filename)
    {
        // Video playback in the viewer (core58, scenario 132): same decoder/state as the inline card.
        let viewport = window.viewport_size();
        let size = super::media_player::viewer_video_size(
            file.width,
            file.height,
            f32::from(viewport.width) * 0.8,
            f32::from(viewport.height) * 0.7,
        );
        let state = client.video_view(&crate::client_view::video_playback::video_key(&file.id), file.duration.unwrap_or(0) as f32);
        let size = if file.width.is_none() && state.width > 0 && state.height > 0 {
            super::media_player::viewer_video_size(Some(state.width), Some(state.height), f32::from(viewport.width) * 0.8, f32::from(viewport.height) * 0.7)
        } else {
            size
        };
        super::media_player::video_card(file, &cx.weak_entity(), theme, &state, size, false)
    } else if let Some(file) = &item.file
        && super::message_row::file_menu_kind(file.content_type.as_deref()) == MediaMenuKind::Audio
    {
        let id = format!("audio-attachment-{}", file.id);
        let snap = client.voice_message_snapshot(&id, file.duration.unwrap_or(0) as f32);
        let width = (f32::from(window.viewport_size().width) * 0.6).clamp(320.0, 672.0);
        super::media_player::audio_card(file, &cx.weak_entity(), theme, snap, width)
    } else if let Some(file) = &item.file {
        let kind = super::message_row::file_menu_kind(file.content_type.as_deref());
        let target = MediaContextMenuTarget::new(kind, item.url.clone()).with_name(item.label.clone());
        let view = cx.weak_entity();
        div().flex().flex_col().gap_2().p_4().min_w(px(240.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(file.filename.clone()))
            .child(div().text_sm().text_color(muted_fg).child(file.size_label.clone()))
            .children(file.content_type.clone())
            .when(kind == MediaMenuKind::Audio, |d| {
                let id = format!("audio-attachment-{}", file.id);
                let snapshot = client.voice_message_snapshot(&id, 0.0);
                d.child(super::message_row::audio_attachment_control(file, &view, theme, Some(snapshot)))
            })
            .child(Button::new("media-viewer-download").ghost().small()
                .label(media_context_menu::action_label(media_context_menu::MediaMenuAction::DownloadMedia, kind))
                .on_click(cx.listener(move |view, _, _, cx| view.download_media(&target, cx))))
            .into_any_element()
    } else if let Some(rot) = rotated_image {
        paint_image_el(rot)
    } else if quarters == 0 && item.animated && cx.reduce_motion() && let Some(image) = loaded_image.filter(|i| i.frame_count() > 1) {
        paint_image_el(image)
    } else {
        img(item.preview_url.clone())
            .image_cache(&cache)
            .id(SharedString::from(format!("media-viewer-img-{}", modal.index)))
            .object_fit(ObjectFit::Contain)
            .w(width)
            .h(height)
            .with_loading(move || div().w(px(320.)).h(px(240.)).bg(placeholder_bg).into_any_element())
            .with_fallback(move || {
                div()
                    .p_4()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(fallback_url.clone())
                    .into_any_element()
            })
            .into_any_element()
    };

    let mut toolbar = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    if count > 1 {
        toolbar = toolbar
            .child(
                div().debug_selector(|| "media-viewer-prev".to_owned()).child(
                    Button::new("media-viewer-prev")
                        .ghost()
                        .small()
                        .disabled(!has_prev)
                        .label(l10n::tr("Previous"))
                        .on_click(cx.listener(|this, _, _, cx| this.media_viewer_step(-1, cx))),
                ),
            )
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} / {count}", modal.index + 1)),
            )
            .child(
                div().debug_selector(|| "media-viewer-next".to_owned()).child(
                    Button::new("media-viewer-next")
                        .ghost()
                        .small()
                        .disabled(!has_next)
                        .label(l10n::tr("Next"))
                        .on_click(cx.listener(|this, _, _, cx| this.media_viewer_step(1, cx))),
                ),
            );
    }

    if let Some(label) = item.label.filter(|l| !l.trim().is_empty()) {
        toolbar = toolbar.child(div().text_xs().text_color(muted_fg).truncate().max_w(px(240.)).child(label));
    }

    let zoom_pct = (modal.scale * 100.0).round() as u32;
    let rot_deg = (quarters as u16) * 90;

    toolbar = toolbar
        .when(!is_file, |toolbar| {
            toolbar
                .child(
                    div()
                        .debug_selector(|| "media-viewer-rotate-ccw".to_owned())
                        .flx("messaging.media-controls.rotate-ccw")
                        .child(
                            Button::new("media-viewer-rotate-ccw")
                                .ghost()
                                .small()
                                .icon(Icon::new(AppIcon::ArrowCounterClockwiseBold).with_size(px(14.)))
                                .tooltip(l10n::tr("Rotate counterclockwise"))
                                .on_click(cx.listener(|this, _, _, cx| this.media_viewer_rotate(-90, cx))),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "media-viewer-rotate-cw".to_owned())
                        .flx("messaging.media-controls.rotate-cw")
                        .child(
                            Button::new("media-viewer-rotate-cw")
                                .ghost()
                                .small()
                                .icon(Icon::new(AppIcon::ArrowClockwise).with_size(px(14.)))
                                .tooltip(l10n::tr("Rotate clockwise"))
                                .on_click(cx.listener(|this, _, _, cx| this.media_viewer_rotate(90, cx))),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "media-viewer-reset".to_owned())
                        .flx("messaging.media-controls.reset")
                        .child(
                            Button::new("media-viewer-reset")
                                .ghost()
                                .small()
                                .disabled(is_default_view)
                                .label(l10n::tr("Reset"))
                                .on_click(cx.listener(|this, _, _, cx| this.media_viewer_reset(cx))),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "media-viewer-zoom-in".to_owned())
                        .flx("messaging.media-controls.zoom-in")
                        .child(
                            Button::new("media-viewer-zoom-in")
                                .ghost()
                                .small()
                                .disabled(!can_zoom_in)
                                .label("+")
                                .tooltip(l10n::tr("Zoom in"))
                                .on_click(cx.listener(|this, _, _, cx| this.media_viewer_step_zoom(ZOOM_STEP, cx))),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "media-viewer-zoom-out".to_owned())
                        .flx("messaging.media-controls.zoom-out")
                        .child(
                            Button::new("media-viewer-zoom-out")
                                .ghost()
                                .small()
                                .disabled(!can_zoom_out)
                                .label("−")
                                .tooltip(l10n::tr("Zoom out"))
                                .on_click(cx.listener(|this, _, _, cx| this.media_viewer_step_zoom(1.0 / ZOOM_STEP, cx))),
                        ),
                )
                .child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(muted_fg)
                        .flx_text(
                            "messaging.media-controls.zoom-status",
                            if rot_deg > 0 {
                                format!("{zoom_pct}% · {rot_deg}°")
                            } else {
                                format!("{zoom_pct}%")
                            },
                        )
                        .child(if rot_deg > 0 {
                            format!("{zoom_pct}% · {rot_deg}°")
                        } else {
                            format!("{zoom_pct}%")
                        }),
                )
        })
        .child(
            div().debug_selector(|| "media-viewer-copy".to_owned()).child(
                Button::new("media-viewer-copy")
                    .ghost()
                    .small()
                    .label(l10n::tr("Copy link"))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_url.to_string()));
                    }),
            ),
        )
        .when(can_favorite, |toolbar| {
            let target = action_target.clone();
            toolbar.child(
                div()
                    .debug_selector(|| "media-viewer-favorite".to_owned())
                    .flx("messaging.media-controls.favorite")
                    .child(
                        Button::new("media-viewer-favorite")
                            .ghost()
                            .small()
                            .icon(
                                Icon::new(if is_favorited { AppIcon::StarBold } else { AppIcon::Star })
                                    .with_size(px(14.))
                                    .when(is_favorited, |icon| icon.text_color(favorite_color)),
                            )
                            .tooltip(if is_favorited {
                                l10n::tr("Remove from favorites")
                            } else {
                                l10n::tr("Add to favorites")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_media_favorite(&target, cx))),
                    ),
            )
        })
        .when(can_delete, |toolbar| {
            let target = action_target.clone();
            toolbar.child(
                div()
                    .debug_selector(|| "media-viewer-delete".to_owned())
                    .flx("messaging.media-controls.delete")
                    .child(
                        Button::new("media-viewer-delete")
                            .ghost()
                            .small()
                            .icon(Icon::new(AppIcon::Trash).with_size(px(14.)))
                            .tooltip(l10n::tr("Delete attachment"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let skip_confirm = window.modifiers().shift;
                                this.request_delete_media_attachment(&target, skip_confirm, window, cx);
                            })),
                    ),
            )
        })
        .child(
            div().debug_selector(|| "media-viewer-open".to_owned()).child(
                Button::new("media-viewer-open")
                    .primary()
                    .small()
                    .label(l10n::tr("Open in browser"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_external_url(&open_url, window, cx);
                    })),
            ),
        )
        .child(
            div().debug_selector(|| "media-viewer-close".to_owned()).child(
                Button::new("media-viewer-close")
                    .ghost()
                    .small()
                    .label(l10n::tr("Close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        );

    let stage = if is_file {
        div()
            .id("media-viewer-stage")
            .debug_selector(|| "media-viewer-stage".to_owned())
            .max_w_full()
            .max_h(px(680.))
            .overflow_scroll()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .p_2()
            .flx("messaging.media-modal.stage")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_media_viewer_context_menu(ev.position, cx);
                }),
            )
            .child(image_el)
    } else {
        let stage_inner = div()
            .relative()
            .w(px(base_w))
            .h(px(base_h))
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .left(px(img_left))
                    .top(px(img_top))
                    .w(width)
                    .h(height)
                    .child(image_el),
            );
        div()
            .id("media-viewer-stage")
            .debug_selector(|| "media-viewer-stage".to_owned())
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .p_2()
            .flx("messaging.media-modal.stage")
            .when(dragging, |s| s.cursor_grabbing())
            .when(!dragging && zoomed, |s| s.cursor_grab())
            .when(!zoomed, |s| s.cursor_pointer())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if let Overlay::MediaViewer(m) = &mut this.overlay {
                        m.drag = Some(ViewerDrag {
                            start_x: ev.position.x.into(),
                            start_y: ev.position.y.into(),
                            origin_pan_x: m.pan_x,
                            origin_pan_y: m.pan_y,
                            moved: false,
                        });
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Overlay::MediaViewer(m) = &mut this.overlay {
                    let Some(mut drag) = m.drag else { return };
                    let x: f32 = ev.position.x.into();
                    let y: f32 = ev.position.y.into();
                    let dx = x - drag.start_x;
                    let dy = y - drag.start_y;
                    if !drag.moved && dx.hypot(dy) >= TAP_MOVE_THRESHOLD {
                        drag.moved = true;
                    }
                    m.drag = Some(drag);
                    if m.is_zoomed() && drag.moved {
                        m.pan_x = drag.origin_pan_x + dx;
                        m.pan_y = drag.origin_pan_y + dy;
                        m.clamp_pan();
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    let was_tap = if let Overlay::MediaViewer(m) = &mut this.overlay {
                        m.drag.take().is_some_and(|d| !d.moved)
                    } else {
                        false
                    };
                    if was_tap {
                        this.media_viewer_toggle_zoom(cx);
                    }
                }),
            )
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                // Official `usePanZoomSurface.ts:454-482`: wheel pans when zoomed, never zooms.
                if ev.modifiers.control {
                    return;
                }
                let is_zoomed = matches!(&this.overlay, Overlay::MediaViewer(m) if m.is_zoomed());
                if !is_zoomed {
                    return;
                }
                let (dx, dy) = match ev.delta {
                    ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                    ScrollDelta::Lines(l) => (l.x * WHEEL_LINE_PX, l.y * WHEEL_LINE_PX),
                };
                if dx.abs() > 0.01 || dy.abs() > 0.01 {
                    cx.stop_propagation();
                    this.media_viewer_pan_by(dx, dy, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_media_viewer_context_menu(ev.position, cx);
                }),
            )
            .child(stage_inner)
    };

    let context_menu_el = modal.context_menu.as_ref().map(|(menu, anchor)| {
        let target_cb = menu.target.clone();
        media_context_menu::render_floating(
            &menu.target,
            *anchor,
            window.viewport_size(),
            theme,
            cx.listener(move |this, action, window, cx| {
                this.close_media_viewer_context_menu(cx);
                media_context_menu::execute_action(this, *action, &target_cb, window, cx);
            }),
            cx.listener(|this, _, _, cx| {
                this.close_media_viewer_context_menu(cx);
            }),
        )
    });

    div()
        .id("media-viewer-backdrop")
        .key_context(CONTEXT)
        .track_focus(&modal.focus)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .p_4()
        .bg(gpui_kit::hsla(0., 0., 0., 0.78))
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                if matches!(&this.overlay, Overlay::MediaViewer(m) if m.context_menu.is_some()) {
                    this.close_media_viewer_context_menu(cx);
                } else {
                    this.close_overlay(window, cx);
                }
            }),
        )
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            if matches!(&this.overlay, Overlay::MediaViewer(m) if m.context_menu.is_some()) {
                this.close_media_viewer_context_menu(cx);
            } else {
                this.close_overlay(window, cx);
            }
        }))
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
            let m = ev.keystroke.modifiers;
            if m.control || m.alt || m.platform {
                return;
            }
            match ev.keystroke.key.as_str() {
                "left" => {
                    cx.stop_propagation();
                    this.media_viewer_step(-1, cx);
                }
                "right" => {
                    cx.stop_propagation();
                    this.media_viewer_step(1, cx);
                }
                "+" | "=" => {
                    cx.stop_propagation();
                    this.media_viewer_step_zoom(ZOOM_STEP, cx);
                }
                "-" => {
                    cx.stop_propagation();
                    this.media_viewer_step_zoom(1.0 / ZOOM_STEP, cx);
                }
                "0" => {
                    cx.stop_propagation();
                    this.media_viewer_reset(cx);
                }
                _ => {}
            }
        }))
        .child(stage)
        .child(toolbar)
        .children(context_menu_el)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_meme_name_uses_file_stem() {
        assert_eq!(default_meme_name("https://cdn/a/b/cat.photo.png?size=2"), "cat.photo");
        assert_eq!(default_meme_name("https://cdn/a/"), "media");
        assert_eq!(default_meme_name(&format!("https://cdn/{}.gif", "x".repeat(150))).chars().count(), 100);
    }

    #[test]
    fn viewer_item_favorite_and_delete_need_message_ids() {
        let image = ImagePreview {
            id: Some("77".into()),
            url: "https://cdn/a.png".into(),
            proxy_url: None,
            animated: false,
            width: 100.,
            height: 100.,
        };
        let plain = from_attachment(&image, 1.0);
        assert!(!plain.can_favorite() && !plain.can_delete_attachment());
        let own = from_attachment_in_message(&image, 1.0, Snowflake(1), Snowflake(2), true);
        assert!(own.can_favorite() && own.can_delete_attachment());
        let theirs = from_attachment_in_message(&image, 1.0, Snowflake(1), Snowflake(2), false);
        assert!(theirs.can_favorite() && !theirs.can_delete_attachment());
        let target = own.context_target(true);
        assert!(target.is_favorited && target.can_delete_attachment());
        assert_eq!(target.attachment_id.as_deref(), Some("77"));
    }

    #[test]
    fn media_viewer_plays_selected_frames_and_pauses_without_focus() {
        let start = Instant::now();
        let delay = |index| Duration::from_millis(if index == 0 { 100 } else { 200 });
        let mut playback = ViewerPlayback::default();
        let mut at = |ms, active| playback.tick(start + Duration::from_millis(ms), 2, active, delay);

        assert_eq!(at(0, true), 0);
        assert_eq!(at(99, true), 0);
        assert_eq!(at(100, true), 1);
        assert_eq!(at(110, false), 1);
        assert_eq!(at(500, true), 1);
        assert_eq!(at(699, true), 1);
        assert_eq!(at(700, true), 0);
    }

    #[test]
    fn from_embed_media_mp4_gifv_uses_poster_for_preview_url() {
        let media = MediaView {
            kind: MediaKind::Gifv,
            source: Some("https://media.example/external/media.tenor.com/x.mp4".into()),
            poster: Some("https://media.example/external/media.tenor.com/x.png".into()),
            open_url: Some("https://tenor.com/view/x".into()),
            width: 400.,
            height: 225.,
            label: None,
            explicit: false,
        };
        let item = from_embed_media(&media, 1.).expect("gifv viewer item");
        assert!(item.animated);
        assert_eq!(item.url.as_ref(), "https://tenor.com/view/x");
        assert_eq!(
            item.preview_url.as_ref(),
            "https://media.example/external/media.tenor.com/x.png?width=800&height=450&animated=true"
        );
        assert_eq!(
            item.fallback_url.as_deref(),
            Some("https://media.example/external/media.tenor.com/x.png")
        );
    }

    #[test]
    fn zoom_math_matches_official_bounds_and_steps() {
        assert_eq!(clamp_zoom(0.5), MIN_ZOOM);
        assert_eq!(clamp_zoom(9.0), MAX_ZOOM);
        assert!(!is_zoomed_scale(1.0));
        assert!(!is_zoomed_scale(1.01));
        assert!(is_zoomed_scale(1.02));
        assert!(is_zoomed_scale(DEFAULT_ZOOM));
        assert!(can_step_scale(1.0, ZOOM_STEP));
        assert!(!can_step_scale(1.0, 1.0 / ZOOM_STEP));
        assert!(!can_step_scale(MAX_ZOOM, ZOOM_STEP));
        assert!(can_step_scale(MAX_ZOOM, 1.0 / ZOOM_STEP));
        assert!((clamp_zoom(1.0 * ZOOM_STEP) - 1.25).abs() < 1e-4);
    }

    #[test]
    fn rotation_swaps_90_and_270_and_resets_to_nearest_360() {
        assert!(!is_rotation_swapped(0));
        assert!(is_rotation_swapped(90));
        assert!(!is_rotation_swapped(180));
        assert!(is_rotation_swapped(270));
        assert!(is_rotation_swapped(-90));
        assert_eq!(rotated_quarters(-90), 3);
        assert_eq!(rotated_quarters(450), 1);
        assert_eq!(nearest_default_rotation_degrees(90), 0);
        assert_eq!(nearest_default_rotation_degrees(270), 360);
        assert_eq!(nearest_default_rotation_degrees(-90), 0);

        // 800x400 rotated 90 deg becomes 400x800, fitted into MAX_STAGE_HEIGHT (640) => 320x640
        let (w, h) = rotated_stage_base_size(800.0, 400.0, 90);
        assert!((w - 320.0).abs() < 0.1);
        assert!((h - 640.0).abs() < 0.1);
    }

    #[test]
    fn pan_clamp_keeps_content_within_viewport_bounds() {
        assert_eq!(clamp_pan_for_scale(100.0, -50.0, 400.0, 300.0, 400.0, 300.0, 1.0), (0.0, 0.0));
        // At 2.5x on 400x300 viewport: content is 1000x750, max pan = (300, 225)
        let (px, py) = clamp_pan_for_scale(500.0, -500.0, 400.0, 300.0, 400.0, 300.0, DEFAULT_ZOOM);
        assert!((px - 300.0).abs() < 0.01);
        assert!((py - (-225.0)).abs() < 0.01);
    }

    #[test]
    fn rotate_pixel_buffer_90_cw_swaps_dimensions_and_pixels() {
        // 2x1 image: pixel (0,0)=R, pixel (1,0)=G
        let src = vec![255, 0, 0, 255, 0, 255, 0, 255];
        let (nw, nh, out) = rotate_pixel_buffer(&src, 2, 1, 1).expect("rotate90");
        assert_eq!((nw, nh), (1, 2));
        // (0,0) -> (0,0) = R; (1,0) -> (0,1) = G
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        assert_eq!(&out[4..8], &[0, 255, 0, 255]);
    }
}
