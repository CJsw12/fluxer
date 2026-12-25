//! Full-window image/GIF lightbox (`MediaViewerModal`): gallery navigation
//! (Left/Right arrows & buttons), click-to-zoom (1x..5x, 1.25x steps, 2.5x tap),
//! wheel & drag panning, 90-degree CCW/CW rotation with dimension swap, copy link,
//! and open externally through the trusted-domain check.

use fluxer_client_theme::css_generated::media_modal as media_css;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

use std::collections::BTreeMap;

use fluxer_client_core::rest::{FavoriteGifEntry, SaveMessageMemeRequest, UserSettingsPatch};
use fluxer_client_core::state::{Snowflake, animated_proxy_url, static_proxy_url};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Corners, Entity, FocusHandle, Focusable, FontWeight, ImageCache, ImageSource,
    KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, RenderImage, ScrollDelta,
    ScrollEvent, SharedString, StyledImage as _, Subscription, Window, canvas, div, img, prelude::*, px,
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

pub struct SaveMediaModal {
    channel_id: Snowflake,
    message_id: Snowflake,
    attachment_id: Option<String>,
    embed_index: Option<u32>,
    url: String,
    name: Entity<InputState>,
    alt_text: Entity<InputState>,
    tags: Entity<InputState>,
    _inputs: [Subscription; 3],
}

fn save_media_request(
    attachment_id: Option<&str>,
    embed_index: Option<u32>,
    name: &str,
    alt_text: &str,
    tags: &str,
) -> Option<SaveMessageMemeRequest> {
    let attachment_id = attachment_id.filter(|id| !id.is_empty()).map(str::to_owned);
    if attachment_id.is_none() && embed_index.is_none() {
        return None;
    }
    let name = name.trim();
    let alt_text = alt_text.trim();
    let tags: Vec<_> = tags.split(',').map(str::trim).filter(|tag| !tag.is_empty()).collect();
    if name.is_empty() || name.encode_utf16().count() > 100 || alt_text.encode_utf16().count() > 500
        || tags.len() > 10 || tags.iter().any(|tag| tag.encode_utf16().count() > 30)
    {
        return None;
    }
    Some(SaveMessageMemeRequest {
        attachment_id,
        embed_index,
        name: name.to_owned(),
        alt_text: (!alt_text.is_empty()).then(|| alt_text.to_owned()),
        tags: (!tags.is_empty()).then(|| tags.into_iter().map(str::to_owned).collect()),
    })
}

#[inline(never)]
pub(crate) fn render_save_media(modal: &SaveMediaModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let name = modal.name.read(cx).value();
    let valid = save_media_request(
        modal.attachment_id.as_deref(),
        modal.embed_index,
        name.as_ref(),
        modal.alt_text.read(cx).value().as_ref(),
        modal.tags.read(cx).value().as_ref(),
    ).is_some();
    let view = cx.entity().downgrade();
    let content = div()
        .id("save-media-modal")
        .flx("expressions.add-favorite-meme-modal.add-favorite-meme-modal-content.modal-root")
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(div().text_lg().font_weight(FontWeight::BOLD).child(l10n::tr("Add to saved media")))
        .children([
            ("save-media-name", l10n::tr("Name"), &modal.name),
            ("save-media-alt", l10n::tr("Alt text"), &modal.alt_text),
            ("save-media-tags", l10n::tr("Tags"), &modal.tags),
        ].map(|(id, label, input)| {
            div().id(id).flx(id).flex().flex_col().gap_1().text_sm().child(label).child(Input::new(input))
        }))
        .when(!valid && !name.trim().is_empty(), |content| {
            content.child(div().text_sm().text_color(theme.danger).child(l10n::tr(
                "Use up to 100 characters for the name, 500 for alt text, and 10 tags of up to 30 characters each.",
            )))
        })
        .child(
            div().flex().justify_end().gap_2()
                .child(Button::new("save-media-cancel").label(l10n::tr("Cancel"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))))
                .child(Button::new("save-media-submit").primary().label(l10n::tr("Save")).disabled(!valid)
                    .on_click(cx.listener(|this, _, window, cx| this.save_media_favorite(window, cx)))),
        );
    crate::ui::overlay::modal_centered(content, crate::ui::overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view.update(cx, |this, cx| this.close_overlay(window, cx));
    })
}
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
    /// Underlying media source URL for embeds (e.g. MP4 URL for GIFv when `url` is a page link).
    pub media_url: Option<SharedString>,
    /// Fallback still URL if animated variant fails to decode.
    pub fallback_url: Option<SharedString>,
    pub width: f32,
    pub height: f32,
    /// Original pixel size shown in the info bar (`width`/`height` are the fitted stage size).
    pub natural_w: f32,
    pub natural_h: f32,
    pub animated: bool,
    pub label: Option<SharedString>,
    pub channel_id: Option<Snowflake>,
    pub message_id: Option<Snowflake>,
    pub attachment_id: Option<SharedString>,
    pub embed_index: Option<u32>,
    pub can_delete: bool,
    file: Option<FileAttachmentRow>,
}

impl MediaViewerItem {
    pub fn with_message_embed(
        mut self,
        channel_id: Option<Snowflake>,
        message_id: Option<Snowflake>,
        embed_index: Option<u32>,
    ) -> Self {
        self.channel_id = channel_id;
        self.message_id = message_id;
        self.embed_index = embed_index;
        self
    }

    pub fn can_favorite(&self) -> bool {
        self.file.is_none()
            && self.channel_id.is_some()
            && self.message_id.is_some()
            && (self.attachment_id.as_deref().is_some_and(|id| !id.is_empty()) || self.embed_index.is_some())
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

    pub(crate) fn context_target(&self, is_favorited: bool) -> MediaContextMenuTarget {
        MediaContextMenuTarget::new(self.menu_kind(), self.url.clone())
            .with_proxy(self.file.is_none().then(|| self.preview_url.clone()))
            .with_media_url(self.media_url.clone())
            .with_name(self.label.clone())
            .with_message_attachment(
                self.channel_id,
                self.message_id,
                self.attachment_id.clone(),
                self.can_delete,
            )
            .with_message_embed(self.channel_id, self.message_id, self.embed_index)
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

pub(crate) fn stage_dimensions_for_scale(
    base_w: f32,
    base_h: f32,
    viewport_w: f32,
    viewport_h: f32,
    scale: f32,
) -> (f32, f32) {
    let max_w = (viewport_w - 48.0).max(base_w);
    let max_h = (viewport_h - 120.0).max(base_h);
    ((base_w * scale).min(max_w), (base_h * scale).min(max_h))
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
    let fit_scale = (MAX_STAGE_WIDTH / w).min(MAX_STAGE_HEIGHT / h);
    // Fetch size keeps the 2x headroom (zoom sharpness); the stage itself never upscales past the natural
    // size (official `.image { max-width/max-height: fit; object-fit: contain }`).
    let css_scale = fit_scale.min(2.0);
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
    let show_scale = fit_scale.min(1.0);
    let show_w = (w * show_scale).clamp(1., MAX_STAGE_WIDTH);
    let show_h = (h * show_scale).clamp(1., MAX_STAGE_HEIGHT);
    (show_w, show_h, dev_w, dev_h)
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
        media_url: None,
        fallback_url,
        width: css_w,
        height: css_h,
        natural_w: image.width,
        natural_h: image.height,
        animated: image.animated,
        label: None,
        channel_id,
        message_id,
        attachment_id: image.id.clone(),
        embed_index: None,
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
        media_url: media.save_url.clone().or_else(|| media.source.clone()),
        fallback_url,
        width: css_w,
        height: css_h,
        natural_w: media.width,
        natural_h: media.height,
        animated,
        label: media.label.clone(),
        channel_id: None,
        message_id: None,
        attachment_id: None,
        embed_index: None,
        can_delete: false,
        file: None,
    })
}

pub(super) fn from_file(file: &FileAttachmentRow) -> MediaViewerItem {
    MediaViewerItem {
        url: file.url.clone().into(),
        preview_url: "".into(),
        media_url: None,
        fallback_url: None,
        width: 0.,
        height: 0.,
        natural_w: 0.,
        natural_h: 0.,
        animated: false,
        label: Some(file.filename.clone().into()),
        channel_id: None,
        message_id: None,
        attachment_id: Some(file.id.clone().into()),
        embed_index: None,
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

    #[cfg(test)]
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
        let target = item.context_target(self.is_media_item_favorited(item));
        let Overlay::MediaViewer(modal) = &mut self.overlay else { return };
        modal.context_menu = Some((MediaContextMenu { target }, anchor));
        cx.notify();
    }

    fn find_saved_favorite_meme_id(
        &self,
        attachment_id: Option<&str>,
        url: &str,
        media_url: Option<&str>,
    ) -> Option<String> {
        let matches_url = |candidate: &str| {
            candidate == url || media_url.is_some_and(|m| !m.is_empty() && candidate == m)
        };
        if let Some(m) = self.favorite_memes.iter().find(|m| {
            attachment_id.is_some_and(|a| m.attachment_id.as_deref() == Some(a)) || matches_url(&m.url)
        }) {
            return Some(m.id.clone());
        }
        self.backend
            .state()
            .favorite_memes
            .iter()
            .find(|m| {
                attachment_id.is_some_and(|a| m.attachment_id.as_deref() == Some(a)) || matches_url(&m.url)
            })
            .map(|m| m.id.clone())
    }

    fn is_media_favorited_for(
        &self,
        kind: MediaMenuKind,
        attachment_id: Option<&str>,
        url: &str,
        media_url: Option<&str>,
    ) -> bool {
        let saved = self.find_saved_favorite_meme_id(attachment_id, url, media_url).is_some();
        if matches!(kind, MediaMenuKind::Gif | MediaMenuKind::Gifv) {
            let state = self.backend.state();
            let raw = &state.user_settings.raw;
            let has_url_only = UserSettingsPatch::has_favorite_gif(raw, url);
            let save_as_saved_media = UserSettingsPatch::favorite_gifs_save_as_saved_media(raw);
            return has_url_only || (save_as_saved_media && saved);
        }
        saved
    }

    /// Whether the media item is favorited, honoring `favoriteGifs.saveAsSavedMedia` for GIFs
    /// (`useMediaFavorite.tsx`: URL-only GIF favorites unless saved media is enabled).
    pub(crate) fn is_media_item_favorited(&self, item: &MediaViewerItem) -> bool {
        self.is_media_favorited_for(
            item.menu_kind(),
            item.attachment_id.as_deref(),
            item.url.as_ref(),
            item.media_url.as_deref(),
        )
    }

    pub(crate) fn is_media_target_favorited(&self, target: &MediaContextMenuTarget) -> bool {
        self.is_media_favorited_for(
            target.kind,
            target.attachment_id.as_deref(),
            target.url.as_ref(),
            target.media_url.as_deref(),
        )
    }

    /// Whether the session already saved this attachment/url as a favorite meme.
    #[cfg(test)]
    pub(crate) fn is_media_favorited(&self, attachment_id: Option<&str>, url: &str) -> bool {
        self.find_saved_favorite_meme_id(attachment_id, url, None).is_some()
    }

    /// Official `MediaControls` favorite button / `Add to favorites`: saves an unsaved message
    /// attachment (`POST .../memes`) or removes an already saved one (`DELETE /users/@me/memes/{id}`).
    /// GIF favorites follow the URL-only `favoriteGifs` list when `saveAsSavedMedia` is off.
    pub(crate) fn toggle_media_favorite(
        &mut self,
        target: &MediaContextMenuTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(target.kind, MediaMenuKind::Gif | MediaMenuKind::Gifv) {
            let (save_as_saved_media, has_url_only) = {
                let state = self.backend.state();
                let raw = &state.user_settings.raw;
                (
                    UserSettingsPatch::favorite_gifs_save_as_saved_media(raw),
                    UserSettingsPatch::has_favorite_gif(raw, target.url.as_ref()),
                )
            };
            if has_url_only || !save_as_saved_media {
                let url = target.url.to_string();
                if self.gif_favorite_pending.contains_key(&url) {
                    return;
                }
                self.gif_favorite_pending.insert(url.clone(), None);
                if has_url_only {
                    self.backend.remove_favorite_gif(url);
                } else {
                    let proxy_url = target
                        .proxy_url
                        .as_deref()
                        .filter(|p| !p.trim().is_empty())
                        .unwrap_or(target.url.as_ref())
                        .to_owned();
                    self.backend.add_favorite_gif(FavoriteGifEntry {
                        url,
                        proxy_url,
                        width: 0,
                        height: 0,
                        media: BTreeMap::new(),
                        content_type: String::new(),
                        placeholder: None,
                    });
                }
                cx.notify();
                return;
            }
        }
        let attachment_id = target.attachment_id.as_deref();
        if let Some(saved_id) =
            self.find_saved_favorite_meme_id(attachment_id, target.url.as_ref(), target.media_url.as_deref())
        {
            if self.gif_favorite_pending.contains_key(target.url.as_ref())
                || self
                    .gif_favorite_pending
                    .values()
                    .any(|pending| pending.as_deref() == Some(saved_id.as_str()))
            {
                return;
            }
            self.gif_favorite_pending.insert(target.url.to_string(), Some(saved_id.clone()));
            self.backend.delete_favorite_meme(saved_id);
            cx.notify();
            return;
        }
        let non_empty_attachment = attachment_id.filter(|id| !id.is_empty());
        if non_empty_attachment.is_none() && matches!(target.kind, MediaMenuKind::Gif | MediaMenuKind::Gifv) {
            let url = target.url.to_string();
            if self.gif_favorite_pending.contains_key(&url) {
                return;
            }
            self.gif_favorite_pending.insert(url.clone(), None);
            // For GIF/GIFv embeds, prefer the underlying media source URL (e.g. MP4)
            // over page URLs (e.g. `tenor.com/view/...`) and static PNG posters.
            let media_url = target
                .media_url
                .as_deref()
                .filter(|u| !u.trim().is_empty())
                .or_else(|| (!url.trim().is_empty()).then_some(url.as_str()))
                .unwrap_or_else(|| target.download_url())
                .to_owned();
            let mut name = default_meme_name(&media_url);
            if name == "media" {
                name = target
                    .default_name
                    .as_deref()
                    .filter(|n| !n.trim().is_empty())
                    .map(|n| n.trim().chars().take(100).collect())
                    .unwrap_or(name);
            }
            let req = fluxer_client_core::rest::CreateFavoriteMemeRequest {
                url: media_url,
                name,
                ..Default::default()
            };
            self.backend.save_favorite_meme_from_url(req, url);
            cx.notify();
            return;
        }
        let (Some(channel_id), Some(message_id)) = (target.channel_id, target.message_id) else {
            return;
        };
        if non_empty_attachment.is_none() && target.embed_index.is_none() {
            return;
        }
        let attachment_id = non_empty_attachment.map(str::to_owned);
        let embed_index = target.embed_index;
        let name = target
            .default_name
            .as_ref()
            .map(|n| default_meme_name(n))
            .filter(|n| n != "media")
            .unwrap_or_else(|| default_meme_name(target.download_url()));
        let name = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(name, window, cx);
            input
        });
        let alt_text = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            if let Some(alt) = &target.default_name {
                input.set_value(alt.clone(), window, cx);
            }
            input
        });
        let tags = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Separate tags with commas")));
        let inputs = [&name, &alt_text, &tags].map(|input| {
            cx.subscribe_in(input, window, |this: &mut Self, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift: false, .. } => this.save_media_favorite(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
        });
        self.prepare_overlay_replace(cx);
        self.overlay_parent = if matches!(self.overlay, Overlay::MediaViewer(_)) {
            Some(std::mem::take(&mut self.overlay))
        } else {
            None
        };
        window.focus(&name.read(cx).focus_handle(cx), cx);
        self.overlay = Overlay::SaveMedia(SaveMediaModal {
            channel_id,
            message_id,
            attachment_id,
            embed_index,
            url: target.url.to_string(),
            name,
            alt_text,
            tags,
            _inputs: inputs,
        });
        cx.notify();
    }

    fn save_media_favorite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::SaveMedia(modal) = &self.overlay else { return };
        if self.gif_favorite_pending.contains_key(&modal.url) {
            return;
        }
        let Some(req) = save_media_request(
            modal.attachment_id.as_deref(),
            modal.embed_index,
            modal.name.read(cx).value().as_ref(),
            modal.alt_text.read(cx).value().as_ref(),
            modal.tags.read(cx).value().as_ref(),
        ) else { return };
        self.gif_favorite_pending.insert(modal.url.clone(), None);
        self.backend.save_favorite_meme(modal.channel_id, modal.message_id, req, modal.url.clone());
        self.close_overlay(window, cx);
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
        let description = l10n::tr("Are you sure you want to delete this attachment? This action cannot be undone and will remove the attachment from this message.");
        window.open_alert_dialog(cx, move |alert, window, _| {
            let margin_top = crate::ui::alert_center::alert_margin_top_min(window, &description, 0.0, 200.0);
            let view = view.clone();
            let attachment_id = attachment_id.clone();
            alert
                .confirm()
                .margin_top(margin_top)
                .width(px(440.))
                .min_h(px(200.))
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

/// File name of an attachment URL (last path segment, query stripped), used by the viewer info bar.
fn url_file_name(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let name = path.rsplit('/').next()?;
    (!name.trim().is_empty()).then(|| name.to_owned())
}

/// Official `MediaModal.module.css` `.controlButton`: 2.375rem square, transparent, white 20px icon,
/// hover `rgb(255 255 255 / .14)`, radius .75rem.
#[inline(never)]
fn viewer_icon_button(
    theme: &Theme,
    id: &'static str,
    flx: Option<&'static str>,
    icon: AppIcon,
    tooltip: impl Into<SharedString>,
    disabled: bool,
    icon_color: Option<gpui_kit::Hsla>,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let tooltip: SharedString = tooltip.into();
    let hover_bg = theme.media_overlay_hover;
    let color = icon_color.unwrap_or_else(gpui_kit::white);
    let base = media_css::apply_control_button_default(media_css::apply_control_button(div(), theme), theme);
    let mut el = base
        .id(id)
        .debug_selector(|| id.to_owned())
        .child(Icon::new(icon).with_size(theme.rem(1.25)).text_color(color));
    if let Some(flx) = flx {
        el = el.flx(flx);
    }
    if disabled {
        return media_css::apply_control_button_disabled(el, theme).into_any_element();
    }
    el.cursor_pointer()
        .hover(|s| s.bg(hover_bg))
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx))
        .on_click(on_click)
        .into_any_element()
}

/// Official `.bottomInfoBar`: `[file name, dimensions, file size, zoom %]`, bottom right, gap 1.125rem, .8125rem white text.
#[inline(never)]
fn viewer_info_bar(
    theme: &Theme,
    name: Option<String>,
    dims: Option<(f32, f32)>,
    size: Option<String>,
    zoom: Option<String>,
) -> AnyElement {
    let mut bar = media_css::apply_bottom_info_bar(div(), theme)
        .right(theme.rem(0.625))
        .bottom(theme.rem(0.75))
        .h(theme.rem(1.25))
        .flex()
        .flex_row()
        .items_center()
        .flx("messaging.media-modal.bottom-info-bar");
    if let Some(name) = name {
        bar = bar.child(
            media_css::apply_bottom_info_item(div(), theme)
                .max_w(theme.rem(22.5))
                .truncate()
                .flx("messaging.media-modal.bottom-info-item")
                .child(name),
        );
    }
    if let Some((w, h)) = dims {
        bar = bar.child(
            media_css::apply_bottom_info_item(div(), theme)
                .flx("messaging.media-modal.bottom-info-item")
                .child(format!("{}×{}", w.round() as u32, h.round() as u32)),
        );
    }
    if let Some(size) = size {
        bar = bar.child(
            media_css::apply_bottom_info_item(div(), theme)
                .flx("messaging.media-modal.bottom-info-item")
                .child(size),
        );
    }
    if let Some(zoom) = zoom {
        bar = bar.child(
            media_css::apply_bottom_info_item(div(), theme)
                .flx("messaging.media-modal.bottom-info-item")
                .child(zoom),
        );
    }
    bar.into_any_element()
}

/// Attachment size for the info bar: file rows carry it, images are looked up in the message cache.
#[inline(never)]
fn viewer_item_size_bytes(item: &MediaViewerItem, client: &ClientView) -> Option<u64> {
    if let Some(file) = &item.file {
        return Some(file.size_bytes);
    }
    let (channel_id, message_id, attachment_id) = (item.channel_id?, item.message_id?, item.attachment_id.as_deref()?);
    let state = client.backend.state();
    let message = state.messages.message(channel_id, message_id)?;
    message.attachments.iter().find(|a| a.id.to_string() == attachment_id).map(|a| a.size)
}

/// Official `formatFileSize` (`FileUtils.ts`): 1024-based, `Intl` narrow units (`12.4kB`, `2MB`), at most one
/// fraction digit, promoted to the next unit when the rounded value reaches 1024.
pub(crate) fn format_file_size_narrow(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut unit = if bytes == 0 { 0 } else { (((bytes as f64).ln() / 1024f64.ln()).floor() as usize).min(4) };
    let mut value = bytes as f64 / 1024f64.powi(unit as i32);
    if (value * 10.0).round() / 10.0 >= 1024.0 && unit < 4 {
        unit += 1;
        value /= 1024.0;
    }
    let rounded = (value * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 { format!("{}{}", rounded as u64, UNITS[unit]) } else { format!("{rounded:.1}{}", UNITS[unit]) }
}

/// Official `.floatingNavButton`: 3rem square, radius 1.125rem, dark surface, vertically centred at the side.
#[inline(never)]
fn viewer_nav_button(
    theme: &Theme,
    id: &'static str,
    left: bool,
    disabled: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let mut btn = media_css::apply_floating_nav_button(div(), theme)
        .id(id)
        .debug_selector(|| id.to_owned())
        .bg(theme.media_overlay_surface)
        .border_color(theme.media_overlay_border)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .text_size(theme.rem(1.75))
        .text_color(gpui_kit::white())
        .flx(if left { "messaging.media-modal.floating-nav-button" } else { "messaging.media-modal.floating-nav-button--2" })
        .child(if left { "‹" } else { "›" });
    if disabled {
        btn = media_css::apply_control_button_disabled(btn, theme);
    } else {
        btn = btn.cursor_pointer().on_click(on_click);
    }
    let wrapper = if left {
        media_css::apply_floating_nav_button_left(div(), theme)
            .mt(theme.rem(-1.5))
            .flx("messaging.media-modal.floating-nav-button-left")
    } else {
        media_css::apply_floating_nav_button_right(div(), theme)
            .mt(theme.rem(-1.5))
            .flx("messaging.media-modal.floating-nav-button-right")
    };
    wrapper.child(btn).into_any_element()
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
    let is_favorited = client.is_media_item_favorited(&item);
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
    let viewport = window.viewport_size();
    let (stage_w, stage_h) = stage_dimensions_for_scale(
        base_w,
        base_h,
        f32::from(viewport.width),
        f32::from(viewport.height),
        modal.scale,
    );
    let scaled_w = base_w * modal.scale;
    let scaled_h = base_h * modal.scale;
    let (pan_x, pan_y) = clamp_pan_for_scale(modal.pan_x, modal.pan_y, stage_w, stage_h, base_w, base_h, modal.scale);
    let img_left = (stage_w - scaled_w) * 0.5 + pan_x;
    let img_top = (stage_h - scaled_h) * 0.5 + pan_y;
    let (width, height) = (px(scaled_w), px(scaled_h));

    let paint_image_el = |image: Arc<RenderImage>| -> AnyElement {
        let frame = if image.frame_count() > 1 {
            let mut playback = modal.playback.get();
            let active = window.is_window_active()
                || fluxer_client_core::rest::UserSettingsPatch::stay_interactive_when_unfocused(
                    &client.backend.state().user_settings.raw,
                );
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
        super::media_player::video_card(file, &cx.weak_entity(), theme, &state, size, false, cx)
    } else if let Some(file) = &item.file
        && super::message_row::file_menu_kind(file.content_type.as_deref()) == MediaMenuKind::Audio
    {
        let id = format!("audio-attachment-{}", file.id);
        let snap = client.voice_message_snapshot(&id, file.duration.unwrap_or(0) as f32);
        let width = (f32::from(window.viewport_size().width) * 0.6).clamp(320.0, 672.0);
        super::media_player::audio_card(file, &cx.weak_entity(), theme, snap, width)
    } else if let Some(file) = &item.file {
        let kind = super::message_row::file_menu_kind(file.content_type.as_deref());
        let target = MediaContextMenuTarget::new(kind, item.url.clone())
            .with_media_url(item.media_url.clone())
            .with_name(item.label.clone());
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

    let zoom_pct = (modal.scale * 100.0).round() as u32;
    let rot_deg = (quarters as u16) * 90;
    let tooltip_copy_media = l10n::tr("Copy media");
    let tooltip_download = l10n::tr("Download");

    // Official `MediaControls.tsx` `.overlayActionBar`: close / open / link / copy / favorite /
    // download / delete, a 0.375rem gap, then rotate / reset / zoom controls (icon-only, 38px).
    let mut toolbar = media_css::apply_overlay_action_bar(div(), theme)
        .left(theme.rem(0.625))
        .bottom(theme.rem(0.75))
        .flex()
        .flex_row()
        .items_center()
        .flx("messaging.media-modal.media-overlay-actions.action-bar")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(viewer_icon_button(
            theme,
            "media-viewer-close",
            None,
            AppIcon::X,
            l10n::tr("Close"),
            false,
            None,
            cx.listener(|this, _, window, cx| this.close_overlay(window, cx)),
        ))
        .child(media_css::apply_overlay_action_gap(div(), theme))
        .child(viewer_icon_button(
            theme,
            "media-viewer-open",
            None,
            AppIcon::ArrowSquareOut,
            l10n::tr("Open in browser"),
            false,
            None,
            cx.listener(move |this, _, window, cx| {
                this.open_external_url(&open_url, window, cx);
            }),
        ))
        .child(viewer_icon_button(
            theme,
            "media-viewer-copy",
            None,
            AppIcon::LinkBold,
            l10n::tr("Copy link"),
            false,
            None,
            move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_url.to_string()));
            },
        ));
    if !is_file {
        let target = action_target.clone();
        toolbar = toolbar.child(viewer_icon_button(
            theme,
            "media-viewer-copy-media",
            None,
            AppIcon::Copy,
            tooltip_copy_media,
            false,
            None,
            cx.listener(move |this, _, window, cx| {
                media_context_menu::execute_action(this, media_context_menu::MediaMenuAction::CopyMedia, &target, window, cx);
            }),
        ));
    }
    if can_favorite {
        let target = action_target.clone();
        toolbar = toolbar.child(viewer_icon_button(
            theme,
            "media-viewer-favorite",
            Some("messaging.media-controls.favorite"),
            if is_favorited { AppIcon::StarBold } else { AppIcon::Star },
            if is_favorited { l10n::tr("Remove from favorites") } else { l10n::tr("Add to favorites") },
            false,
            is_favorited.then_some(favorite_color),
            cx.listener(move |this, _, window, cx| this.toggle_media_favorite(&target, window, cx)),
        ));
    }
    {
        let target = action_target.clone();
        toolbar = toolbar.child(viewer_icon_button(
            theme,
            "media-viewer-download",
            None,
            AppIcon::DownloadSimple,
            tooltip_download,
            false,
            None,
            cx.listener(move |this, _, window, cx| {
                media_context_menu::execute_action(this, media_context_menu::MediaMenuAction::DownloadMedia, &target, window, cx);
            }),
        ));
    }
    if can_delete {
        let target = action_target.clone();
        toolbar = toolbar.child(viewer_icon_button(
            theme,
            "media-viewer-delete",
            Some("messaging.media-controls.delete"),
            AppIcon::Trash,
            l10n::tr("Delete attachment"),
            false,
            None,
            cx.listener(move |this, _, window, cx| {
                let skip_confirm = window.modifiers().shift;
                this.request_delete_media_attachment(&target, skip_confirm, window, cx);
            }),
        ));
    }
    if !is_file {
        toolbar = toolbar
            .child(media_css::apply_overlay_action_gap(div(), theme))
            .child(viewer_icon_button(
                theme,
                "media-viewer-rotate-ccw",
                Some("messaging.media-controls.rotate-ccw"),
                AppIcon::ArrowCounterClockwiseBold,
                l10n::tr("Rotate counterclockwise"),
                false,
                None,
                cx.listener(|this, _, _, cx| this.media_viewer_rotate(-90, cx)),
            ))
            .child(viewer_icon_button(
                theme,
                "media-viewer-rotate-cw",
                Some("messaging.media-controls.rotate-cw"),
                AppIcon::ArrowClockwise,
                l10n::tr("Rotate clockwise"),
                false,
                None,
                cx.listener(|this, _, _, cx| this.media_viewer_rotate(90, cx)),
            ))
            .child(viewer_icon_button(
                theme,
                "media-viewer-reset",
                Some("messaging.media-controls.reset"),
                AppIcon::ArrowsInSimpleBold,
                l10n::tr("Reset"),
                is_default_view,
                None,
                cx.listener(|this, _, _, cx| this.media_viewer_reset(cx)),
            ))
            .child(viewer_icon_button(
                theme,
                "media-viewer-zoom-in",
                Some("messaging.media-controls.zoom-in"),
                AppIcon::MagnifyingGlassPlusBold,
                l10n::tr("Zoom in"),
                !can_zoom_in,
                None,
                cx.listener(|this, _, _, cx| this.media_viewer_step_zoom(ZOOM_STEP, cx)),
            ))
            .child(viewer_icon_button(
                theme,
                "media-viewer-zoom-out",
                Some("messaging.media-controls.zoom-out"),
                AppIcon::MagnifyingGlassMinusBold,
                l10n::tr("Zoom out"),
                !can_zoom_out,
                None,
                cx.listener(|this, _, _, cx| this.media_viewer_step_zoom(1.0 / ZOOM_STEP, cx)),
            ));
    }

    // Official `.bottomInfoBar`: [file name, dimensions, zoom %] at the bottom right, never interactive.
    let info_name = item
        .label
        .clone()
        .map(|l| l.to_string())
        .or_else(|| url_file_name(item.url.as_ref()));
    let zoom_text = if rot_deg > 0 { format!("{zoom_pct}% · {rot_deg}°") } else { format!("{zoom_pct}%") };
    let size_text = viewer_item_size_bytes(&item, client).map(format_file_size_narrow);
    let info_bar = viewer_info_bar(
        theme,
        info_name,
        (!is_file && item.natural_w > 0.).then_some((item.natural_w, item.natural_h)),
        size_text,
        (!is_file).then_some(zoom_text),
    );

    // Official floating prev/next buttons and (multi-attachment) thumbnail strip.
    let mut extras: Vec<AnyElement> = Vec::new();
    if count > 1 {
        extras.push(viewer_nav_button(theme, "media-viewer-prev", true, !has_prev, cx.listener(|this, _, _, cx| this.media_viewer_step(-1, cx))));
        extras.push(viewer_nav_button(theme, "media-viewer-next", false, !has_next, cx.listener(|this, _, _, cx| this.media_viewer_step(1, cx))));
        let current = modal.index;
        let thumbs: Vec<AnyElement> = modal
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.file.is_none())
            .map(|(i, it)| {
                let source = it.preview_url.clone();
                div()
                    .id(SharedString::from(format!("media-viewer-thumb-{i}")))
                    .size(px(44.))
                    .rounded(px(8.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .opacity(if i == current { 1.0 } else { 0.55 })
                    .on_click(cx.listener(move |this, _, _, cx| this.media_viewer_step(i as isize - current as isize, cx)))
                    .child(img(source).image_cache(&cache).size_full().object_fit(ObjectFit::Cover))
                    .into_any_element()
            })
            .collect();
        extras.push(
            div()
                .absolute()
                .top(px(16.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.))
                        .px(px(6.4))
                        .py(px(5.6))
                        .rounded(px(12.))
                        .bg(theme.media_overlay_surface)
                        .border_1()
                        .border_color(theme.media_overlay_border)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(thumbs),
                )
                .into_any_element(),
        );
    }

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
            .w(px(stage_w))
            .h(px(stage_h))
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

    media_css::apply_modal_overlay(div(), theme)
        .id("media-viewer-backdrop")
        .key_context(CONTEXT)
        .track_focus(&modal.focus)
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .flx("messaging.media-modal.modal-overlay")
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
        .child(media_css::apply_modal_backdrop(div(), theme).flx("messaging.media-modal.modal-backdrop.close"))
        .child(
            media_css::apply_modal_content(div(), theme)
                .size_full()
                .flx("messaging.media-modal.modal-content")
                .child(
                    media_css::apply_modal_content_inner(div(), theme)
                        .size_full()
                        .flx("messaging.media-modal.modal-content-inner")
                        .child(
                            media_css::apply_media_area(div(), theme)
                                .flx("messaging.media-modal.media-area")
                                .child(media_css::apply_media_container(div(), theme).child(stage)),
                        ),
                ),
        )
        .child(toolbar)
        .child(info_bar)
        .children(extras)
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
    fn save_media_fields_are_trimmed_and_validated() {
        let request = save_media_request(Some("42"), None, " Cat ", " A cat ", " pets, , gifs ").unwrap();
        assert_eq!(request.name, "Cat");
        assert_eq!(request.alt_text.as_deref(), Some("A cat"));
        assert_eq!(request.tags.unwrap(), ["pets", "gifs"]);
        assert!(save_media_request(Some("42"), None, " ", "", "").is_none());
        assert!(save_media_request(Some("42"), None, "Cat", "", &"a,".repeat(11)).is_none());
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
            save_url: Some("https://media.example/external/media.tenor.com/x.mp4".into()),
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
    fn save_media_request_accepts_embed_index_and_requires_target() {
        let req = save_media_request(None, Some(0), "sample", "alt", "a, b")
            .expect("embed_index without attachment_id should succeed");
        assert_eq!(req.attachment_id, None);
        assert_eq!(req.embed_index, Some(0));
        assert_eq!(req.name, "sample");
        assert_eq!(req.alt_text.as_deref(), Some("alt"));
        assert_eq!(req.tags.as_deref(), Some(&["a".to_owned(), "b".to_owned()][..]));

        assert!(save_media_request(None, None, "sample", "", "").is_none());
        assert!(save_media_request(Some(""), None, "sample", "", "").is_none());

        let media = MediaView {
            kind: MediaKind::Image,
            source: Some("https://media.example/photo.png".into()),
            save_url: None,
            poster: None,
            open_url: Some("https://example.com/photo.png".into()),
            width: 320.,
            height: 240.,
            label: None,
            explicit: false,
        };
        let item = from_embed_media(&media, 1.)
            .expect("image viewer item")
            .with_message_embed(Some(Snowflake(10)), Some(Snowflake(20)), Some(1));
        assert!(item.can_favorite());
        let target = item.context_target(false);
        assert_eq!(target.channel_id, Some(Snowflake(10)));
        assert_eq!(target.message_id, Some(Snowflake(20)));
        assert_eq!(target.embed_index, Some(1));
    }

    #[test]
    fn file_size_matches_official_intl_narrow_format() {
        assert_eq!(format_file_size_narrow(0), "0B");
        assert_eq!(format_file_size_narrow(512), "512B");
        assert_eq!(format_file_size_narrow(12_698), "12.4kB");
        assert_eq!(format_file_size_narrow(2_097_152), "2MB");
        assert_eq!(format_file_size_narrow(1_048_575), "1MB");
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

    #[test]
    fn stage_dimensions_expand_with_zoom_up_to_viewport_margin() {
        assert_eq!(stage_dimensions_for_scale(400.0, 300.0, 1200.0, 800.0, 1.0), (400.0, 300.0));
        assert_eq!(stage_dimensions_for_scale(400.0, 300.0, 1200.0, 800.0, 2.0), (800.0, 600.0));
        assert_eq!(stage_dimensions_for_scale(400.0, 300.0, 1000.0, 700.0, 3.0), (952.0, 580.0));
    }
}
