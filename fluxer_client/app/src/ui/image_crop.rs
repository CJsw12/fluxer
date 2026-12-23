//! Shared image crop modal (`ImageCropModal.tsx` + `AssetCropModal.tsx`) used by
//! community icon upload and user profile avatar upload.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use gpui_kit::base::slider::{SliderEvent, SliderState};
use gpui_kit::base::{Slider, SliderIndicator, SliderThumb, SliderTrack};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Escape;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, Focusable as _, FontWeight, Image, ImageFormat, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ScrollDelta, ScrollEvent, WeakEntity, Window, div, img,
    prelude::*, px,
};
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView as _, ImageFormat as ImgFmt};

use crate::client_view::ClientView;
use crate::css_generated::modal as modal_css;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::overlay::Overlay;
use crate::ui::{l10n, overlay};

pub const CONTEXT: &str = "ImageCropModal";

/// Official avatar / community icon max file size (`AssetFormatPolicy.ts`, 10 MiB).
pub const MAX_ASSET_BYTES: usize = 10 * 1024 * 1024;
pub const MIN_ZOOM: f32 = 1.0;
pub const MAX_ZOOM: f32 = 3.0;
pub const CROP_VIEWPORT_PX: f32 = 280.0;
/// Viewport width for wide (16:9) assets such as the community banner and splash images.
pub const CROP_WIDE_VIEWPORT_W: f32 = 400.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CropShape {
    Round,
    Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropTarget {
    CreateGuildIcon,
    UserAvatar,
    RoleIcon,
    GuildBanner,
    GuildSplash,
    GuildEmbedSplash,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropConfig {
    pub shape: CropShape,
    pub aspect_ratio: f32,
    pub max_width: u32,
    pub max_height: u32,
    pub min_width: u32,
    pub min_height: u32,
    pub max_bytes: usize,
}

impl CropConfig {
    pub const fn guild_icon() -> Self {
        Self {
            shape: CropShape::Round,
            aspect_ratio: 1.0,
            max_width: 1024,
            max_height: 1024,
            min_width: 256,
            min_height: 256,
            max_bytes: MAX_ASSET_BYTES,
        }
    }

    pub const fn avatar() -> Self {
        Self {
            shape: CropShape::Round,
            aspect_ratio: 1.0,
            max_width: 1024,
            max_height: 1024,
            min_width: 256,
            min_height: 256,
            max_bytes: MAX_ASSET_BYTES,
        }
    }

    /// Official `guild_banner`/`guild_splash` policy (`AssetCropModal.tsx`: 16:9, 960x540..2048x1152, 10 MiB).
    pub const fn wide_banner() -> Self {
        Self {
            shape: CropShape::Rect,
            aspect_ratio: 16.0 / 9.0,
            max_width: 2048,
            max_height: 1152,
            min_width: 960,
            min_height: 540,
            max_bytes: MAX_ASSET_BYTES,
        }
    }

    /// Crop viewport size in logical px `(width, height)` for this asset's aspect ratio.
    pub fn viewport_size(&self) -> (f32, f32) {
        if self.aspect_ratio > 1.01 {
            (CROP_WIDE_VIEWPORT_W, CROP_WIDE_VIEWPORT_W / self.aspect_ratio)
        } else {
            (CROP_VIEWPORT_PX, CROP_VIEWPORT_PX)
        }
    }

    /// Official `role_icon` policy (`AssetFormatPolicy.ts`: 32..=1024 px, 256 KiB).
    /// Caps output at 256×256 so cropped PNGs stay well under the 256 KiB ceiling.
    pub const fn role_icon() -> Self {
        Self {
            shape: CropShape::Rect,
            aspect_ratio: 1.0,
            max_width: 256,
            max_height: 256,
            min_width: 32,
            min_height: 32,
            max_bytes: 256 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropParams {
    pub zoom: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    /// Clockwise 90-degree increments (`0..4`).
    pub rotation_quarters: u8,
}

impl Default for CropParams {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            rotation_quarters: 0,
        }
    }
}

impl CropParams {
    pub fn has_edits(&self) -> bool {
        (self.zoom - 1.0).abs() > 0.001
            || self.offset_x.abs() > 0.5
            || self.offset_y.abs() > 0.5
            || (self.rotation_quarters % 4) != 0
    }
}

/// Decoded source image ready for the crop modal.
pub struct DecodedCropImage {
    pub image: Arc<DynamicImage>,
    pub preview: Arc<Image>,
}

/// Cropped & PNG-encoded result ready for REST upload and local preview.
pub struct CroppedAsset {
    pub data_url: String,
    #[allow(dead_code)]
    pub png_bytes: Vec<u8>,
    pub preview: Arc<Image>,
    #[allow(dead_code)]
    pub width: u32,
    #[allow(dead_code)]
    pub height: u32,
}

pub struct ImageCropModal {
    pub target: CropTarget,
    pub config: CropConfig,
    pub data_flx: &'static str,
    pub source: Arc<DynamicImage>,
    pub preview_image: Arc<Image>,
    pub params: CropParams,
    pub dragging: Option<(f32, f32, f32, f32)>,
    pub error: Option<String>,
    pub focus: FocusHandle,
}

impl ImageCropModal {
    pub fn rotated_dimensions(&self) -> (u32, u32) {
        rotated_dimensions(self.source.width(), self.source.height(), self.params.rotation_quarters)
    }

    pub fn clamp_offsets(&mut self) {
        let (rot_w, rot_h) = self.rotated_dimensions();
        let (max_x, max_y) = max_pan_offsets(rot_w, rot_h, self.config.viewport_size(), self.params.zoom);
        self.params.offset_x = self.params.offset_x.clamp(-max_x, max_x);
        self.params.offset_y = self.params.offset_y.clamp(-max_y, max_y);
    }

    pub fn refresh_preview(&mut self) {
        let rotated = apply_rotation(&self.source, self.params.rotation_quarters);
        if let Ok(png) = encode_png(&rotated) {
            self.preview_image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
        }
    }
}

pub fn rotated_dimensions(width: u32, height: u32, rotation_quarters: u8) -> (u32, u32) {
    if rotation_quarters % 2 == 1 {
        (height, width)
    } else {
        (width, height)
    }
}

pub fn display_size_in_viewport(src_w: u32, src_h: u32, viewport: (f32, f32), zoom: f32) -> (f32, f32, f32) {
    let w = src_w.max(1) as f32;
    let h = src_h.max(1) as f32;
    let base_scale = (viewport.0 / w).max(viewport.1 / h);
    let scale = base_scale * zoom.clamp(MIN_ZOOM, MAX_ZOOM);
    (w * scale, h * scale, scale)
}

pub fn max_pan_offsets(src_w: u32, src_h: u32, viewport: (f32, f32), zoom: f32) -> (f32, f32) {
    let (disp_w, disp_h, _) = display_size_in_viewport(src_w, src_h, viewport, zoom);
    (((disp_w - viewport.0) / 2.0).max(0.0), ((disp_h - viewport.1) / 2.0).max(0.0))
}

/// Computes the source crop rectangle `(x, y, w, h)` in rotated-image pixel coordinates.
pub fn compute_crop_rect(src_w: u32, src_h: u32, viewport: (f32, f32), params: &CropParams) -> (u32, u32, u32, u32) {
    let (rot_w, rot_h) = rotated_dimensions(src_w.max(1), src_h.max(1), params.rotation_quarters);
    let (disp_w, disp_h, scale) = display_size_in_viewport(rot_w, rot_h, viewport, params.zoom);
    let (max_x, max_y) = max_pan_offsets(rot_w, rot_h, viewport, params.zoom);
    let ox = params.offset_x.clamp(-max_x, max_x);
    let oy = params.offset_y.clamp(-max_y, max_y);

    let crop_w = (viewport.0 / scale).round().clamp(1.0, rot_w as f32) as u32;
    let crop_h = (viewport.1 / scale).round().clamp(1.0, rot_h as f32) as u32;
    let raw_x = ((disp_w - viewport.0) / 2.0 - ox) / scale;
    let raw_y = ((disp_h - viewport.1) / 2.0 - oy) / scale;
    let x = raw_x.round().clamp(0.0, rot_w.saturating_sub(crop_w) as f32) as u32;
    let y = raw_y.round().clamp(0.0, rot_h.saturating_sub(crop_h) as f32) as u32;
    (x, y, crop_w, crop_h)
}

fn apply_rotation(img: &DynamicImage, rotation_quarters: u8) -> DynamicImage {
    match rotation_quarters % 4 {
        1 => img.rotate90(),
        2 => img.rotate180(),
        3 => img.rotate270(),
        _ => img.clone(),
    }
}

fn encode_png(img: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImgFmt::Png)
        .map_err(|_| l10n::tr("Failed to process cropped image."))?;
    Ok(buf)
}

pub fn png_to_data_url(png_bytes: &[u8]) -> String {
    format!("data:image/png;base64,{}", BASE64_STANDARD.encode(png_bytes))
}

fn looks_like_svg(bytes: &[u8], filename: Option<&str>) -> bool {
    if let Some(name) = filename {
        if name.to_ascii_lowercase().ends_with(".svg") {
            return true;
        }
    }
    let head = std::str::from_utf8(&bytes[..bytes.len().min(512)]).unwrap_or("");
    let trimmed = head.trim_start().to_ascii_lowercase();
    trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
}

fn looks_like_gif(bytes: &[u8], filename: Option<&str>) -> bool {
    if let Some(name) = filename {
        if name.to_ascii_lowercase().ends_with(".gif") {
            return true;
        }
    }
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

fn format_max_bytes(max_bytes: usize) -> String {
    if max_bytes < 1024 * 1024 {
        let kb = (max_bytes as f64 / 1024.0).round() as u64;
        format!("{kb} KB")
    } else {
        let mb = (max_bytes as f64 / (1024.0 * 1024.0)).round() as u64;
        format!("{mb} MB")
    }
}

/// Validates file size and format (rejecting >max_bytes, SVG, GIF/animated) and decodes static image bytes.
pub fn validate_and_decode_image(
    bytes: &[u8],
    filename: Option<&str>,
    max_bytes: usize,
) -> Result<DecodedCropImage, String> {
    if bytes.is_empty() {
        return Err(l10n::tr("Invalid image. Try another file."));
    }
    if bytes.len() > max_bytes {
        let limit = format_max_bytes(max_bytes);
        return Err(format!("Image file is too large. Please choose a file smaller than {limit}."));
    }
    if looks_like_svg(bytes, filename) {
        return Err(l10n::tr("SVG images are not supported."));
    }
    if looks_like_gif(bytes, filename) {
        return Err(l10n::tr("Animated images are not supported."));
    }
    let decoded = image::load_from_memory(bytes).map_err(|_| l10n::tr("Invalid image. Try another file."))?;
    if decoded.width() == 0 || decoded.height() == 0 {
        return Err(l10n::tr("Invalid image. Try another file."));
    }
    let png = encode_png(&decoded)?;
    Ok(DecodedCropImage {
        image: Arc::new(decoded),
        preview: Arc::new(Image::from_bytes(ImageFormat::Png, png)),
    })
}

pub fn load_image_from_path(path: &Path, max_bytes: usize) -> Result<DecodedCropImage, String> {
    let meta = std::fs::metadata(path).map_err(|_| l10n::tr("Invalid image. Try another file."))?;
    if meta.len() as usize > max_bytes {
        let max_mb = (max_bytes as f64 / (1024.0 * 1024.0)).round() as u64;
        return Err(format!("Image file is too large. Please choose a file smaller than {max_mb} MB."));
    }
    let bytes = std::fs::read(path).map_err(|_| l10n::tr("Invalid image. Try another file."))?;
    let name = path.file_name().and_then(|s| s.to_str());
    validate_and_decode_image(&bytes, name, max_bytes)
}

/// Crops, resizes (bounded by `config.max_width x config.max_height`), encodes as PNG, and builds a data URL.
pub fn crop_to_png_data_url(
    source: &DynamicImage,
    viewport: (f32, f32),
    params: &CropParams,
    config: &CropConfig,
) -> Result<CroppedAsset, String> {
    let rotated = apply_rotation(source, params.rotation_quarters);
    let (x, y, w, h) = compute_crop_rect(source.width(), source.height(), viewport, params);
    let cropped = rotated.crop_imm(x, y, w, h);
    let output = if cropped.width() > config.max_width || cropped.height() > config.max_height {
        cropped.resize(config.max_width, config.max_height, FilterType::Lanczos3)
    } else {
        cropped
    };
    let (width, height) = output.dimensions();
    let png_bytes = encode_png(&output)?;
    if png_bytes.len() > config.max_bytes {
        let limit = format_max_bytes(config.max_bytes);
        return Err(format!(
            "Cropped image is too large. Choose a smaller area or a smaller file (max {limit})."
        ));
    }
    let data_url = png_to_data_url(&png_bytes);
    let preview = Arc::new(Image::from_bytes(ImageFormat::Png, png_bytes.clone()));
    Ok(CroppedAsset { data_url, png_bytes, preview, width, height })
}

/// Re-encodes the uncropped original image (bounded by `config.max_width x config.max_height`) as a PNG data URL.
pub fn skip_crop_to_png_data_url(source: &DynamicImage, config: &CropConfig) -> Result<CroppedAsset, String> {
    let output = if source.width() > config.max_width || source.height() > config.max_height {
        source.resize(config.max_width, config.max_height, FilterType::Lanczos3)
    } else {
        source.clone()
    };
    let (width, height) = output.dimensions();
    let png_bytes = encode_png(&output)?;
    if png_bytes.len() > config.max_bytes {
        let limit = format_max_bytes(config.max_bytes);
        return Err(format!(
            "Cropped image is too large. Choose a smaller area or a smaller file (max {limit})."
        ));
    }
    let data_url = png_to_data_url(&png_bytes);
    let preview = Arc::new(Image::from_bytes(ImageFormat::Png, png_bytes.clone()));
    Ok(CroppedAsset { data_url, png_bytes, preview, width, height })
}

impl ClientView {
    pub(crate) fn open_image_crop_from_path(
        &mut self,
        path: &Path,
        target: CropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let config = match target {
            CropTarget::CreateGuildIcon => CropConfig::guild_icon(),
            CropTarget::UserAvatar => CropConfig::avatar(),
            CropTarget::RoleIcon => CropConfig::role_icon(),
            CropTarget::GuildBanner | CropTarget::GuildSplash | CropTarget::GuildEmbedSplash => CropConfig::wide_banner(),
        };
        let data_flx = match target {
            CropTarget::CreateGuildIcon => "guild.add-guild-modal.handle-icon-upload.asset-crop-modal",
            CropTarget::UserAvatar => "user.my-profile-tab.avatar-uploader.asset-crop-modal",
            CropTarget::RoleIcon => "guild.guild-tabs.guild-roles-tab.role-icon-field.handle-file.asset-crop-modal",
            CropTarget::GuildBanner => "guild.guild-tabs.guild-overview-tab.fields.guild-banner-upload-field.asset-crop-modal",
            CropTarget::GuildSplash => {
                "guild.guild-tabs.guild-overview-tab.fields.guild-invite-splash-upload-field.asset-crop-modal"
            }
            CropTarget::GuildEmbedSplash => {
                "guild.guild-tabs.guild-overview-tab.fields.guild-embed-splash-upload-field.asset-crop-modal"
            }
        };
        let source_limit = config.max_bytes.max(MAX_ASSET_BYTES);
        let decoded = load_image_from_path(path, source_limit)?;
        let focus = cx.focus_handle();
        let crop_modal = ImageCropModal {
            target,
            config,
            data_flx,
            source: decoded.image,
            preview_image: decoded.preview,
            params: CropParams::default(),
            dragging: None,
            error: None,
            focus: focus.clone(),
        };
        let prev = std::mem::replace(&mut self.overlay, Overlay::ImageCrop(crop_modal));
        if !matches!(prev, Overlay::None | Overlay::ImageCrop(_)) {
            self.overlay_parent = Some(prev);
        }
        window.focus(&focus, cx);
        cx.notify();
        Ok(())
    }

    pub(crate) fn set_crop_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if let Overlay::ImageCrop(modal) = &mut self.overlay {
            modal.params.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
            modal.clamp_offsets();
            modal.error = None;
            cx.notify();
        }
    }

    pub(crate) fn rotate_crop_clockwise(&mut self, cx: &mut Context<Self>) {
        if let Overlay::ImageCrop(modal) = &mut self.overlay {
            modal.params.rotation_quarters = (modal.params.rotation_quarters + 1) % 4;
            modal.clamp_offsets();
            modal.refresh_preview();
            modal.error = None;
            cx.notify();
        }
    }

    pub(crate) fn reset_crop(&mut self, cx: &mut Context<Self>) {
        if let Overlay::ImageCrop(modal) = &mut self.overlay {
            let rotated = modal.params.rotation_quarters % 4 != 0;
            modal.params = CropParams::default();
            if rotated {
                modal.refresh_preview();
            }
            modal.error = None;
            cx.notify();
        }
    }

    pub(crate) fn finish_image_crop(&mut self, skip: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (target, result) = {
            let Overlay::ImageCrop(modal) = &self.overlay else { return };
            let res = if skip {
                skip_crop_to_png_data_url(&modal.source, &modal.config)
            } else {
                crop_to_png_data_url(&modal.source, modal.config.viewport_size(), &modal.params, &modal.config)
            };
            (modal.target, res)
        };
        match result {
            Ok(asset) => {
                let parent = self.overlay_parent.take().unwrap_or(Overlay::None);
                self.overlay = parent;
                match target {
                    CropTarget::CreateGuildIcon => {
                        if let Overlay::CreateGuild(m) = &mut self.overlay {
                            m.icon_data_url = Some(asset.data_url);
                            m.icon_preview = Some(asset.preview);
                            m.error = None;
                        } else if let Overlay::GuildOverview(m) = &mut self.overlay {
                            m.pending_icon = Some(Some(asset.data_url));
                            m.icon_preview = Some(asset.preview);
                            m.error = None;
                        }
                    }
                    CropTarget::UserAvatar => {
                        self.apply_cropped_user_avatar(asset.data_url, cx);
                    }
                    CropTarget::RoleIcon => {
                        if let Overlay::Access(modal) = &mut self.overlay {
                            modal.apply_cropped_role_icon(asset.data_url, asset.preview);
                        }
                    }
                    CropTarget::GuildBanner | CropTarget::GuildSplash | CropTarget::GuildEmbedSplash => {
                        if let Overlay::GuildOverview(m) = &mut self.overlay {
                            match target {
                                CropTarget::GuildBanner => {
                                    m.pending_banner = Some(Some(asset.data_url));
                                    m.banner_preview = Some(asset.preview);
                                }
                                CropTarget::GuildSplash => {
                                    m.pending_splash = Some(Some(asset.data_url));
                                    m.splash_preview = Some(asset.preview);
                                }
                                _ => {
                                    m.pending_embed_splash = Some(Some(asset.data_url));
                                    m.embed_splash_preview = Some(asset.preview);
                                }
                            }
                            m.saved_notice = false;
                            m.error = None;
                        }
                    }
                }
                if let Overlay::CreateGuild(m) = &self.overlay {
                    let focus = m.name_input.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                cx.notify();
            }
            Err(err) => {
                if let Overlay::ImageCrop(modal) = &mut self.overlay {
                    modal.error = Some(err);
                    cx.notify();
                }
            }
        }
    }
    pub(crate) fn apply_cropped_user_avatar(&mut self, data_url: String, cx: &mut Context<Self>) {
        if let Overlay::Settings(modal) = &mut self.overlay {
            modal.avatar_saving = true;
            modal.avatar_error = None;
        }
        self.backend.update_avatar(Some(data_url));
        cx.notify();
    }
}

pub fn render(modal: &ImageCropModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let (title, description, save_label) = match modal.target {
        CropTarget::CreateGuildIcon => (
            l10n::tr("Crop community icon"),
            format!(
                "Drag to reposition your community icon and use the scroll wheel or pinch to zoom. The recommended minimum size is {}×{} pixels.",
                modal.config.min_width, modal.config.min_height
            ),
            l10n::tr("Save icon"),
        ),
        CropTarget::UserAvatar => (
            l10n::tr("Crop avatar"),
            format!(
                "Drag to reposition your avatar and use the scroll wheel or pinch to zoom. The recommended minimum size is {}×{} pixels.",
                modal.config.min_width, modal.config.min_height
            ),
            l10n::tr("Save avatar"),
        ),
        CropTarget::RoleIcon => (
            l10n::tr("Crop role icon"),
            format!(
                "Drag to reposition your role icon and use the scroll wheel or pinch to zoom. The recommended minimum size is {}×{} pixels.",
                modal.config.min_width, modal.config.min_height
            ),
            l10n::tr("Save icon"),
        ),
        CropTarget::GuildBanner | CropTarget::GuildSplash | CropTarget::GuildEmbedSplash => {
            let (title, noun) = match modal.target {
                CropTarget::GuildBanner => (l10n::tr("Crop community banner"), "community banner"),
                CropTarget::GuildSplash => (l10n::tr("Crop invite background"), "invite background"),
                _ => (l10n::tr("Crop chat embed background"), "chat embed background"),
            };
            (
                title,
                format!(
                    "Drag to reposition your {noun} and use the scroll wheel or pinch to zoom. The recommended minimum size is {}×{} pixels.",
                    modal.config.min_width, modal.config.min_height
                ),
                l10n::tr("Save image"),
            )
        }
    };

    let (rot_w, rot_h) = modal.rotated_dimensions();
    let viewport = modal.config.viewport_size();
    let (disp_w, disp_h, _) = display_size_in_viewport(rot_w, rot_h, viewport, modal.params.zoom);
    let left = (viewport.0 - disp_w) / 2.0 + modal.params.offset_x;
    let top = (viewport.1 - disp_h) / 2.0 + modal.params.offset_y;

    let mask_overlay = match modal.config.shape {
        CropShape::Round => div()
            .absolute()
            .inset_0()
            .rounded_full()
            .border_2()
            .border_color(theme.on_fill.opacity(0.85))
            .flx("messaging.image-crop-modal.round-overlay")
            .into_any_element(),
        CropShape::Rect => div()
            .absolute()
            .inset_0()
            .border_2()
            .border_color(theme.on_fill.opacity(0.85))
            .flx("messaging.image-crop-modal.overlay-rect")
            .into_any_element(),
    };

    let cropper = div()
        .id("image-crop-viewport")
        .relative()
        .w(px(viewport.0))
        .h(px(viewport.1))
        .overflow_hidden()
        .rounded(px(8.))
        .bg(theme.background_tertiary)
        .cursor_grab()
        .flx("messaging.image-crop-modal.cropper-container")
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                if let Overlay::ImageCrop(m) = &mut this.overlay {
                    let pos: (f32, f32) = (ev.position.x.into(), ev.position.y.into());
                    m.dragging = Some((pos.0, pos.1, m.params.offset_x, m.params.offset_y));
                    cx.stop_propagation();
                }
            }),
        )
        .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
            if let Overlay::ImageCrop(m) = &mut this.overlay {
                if let Some((sx, sy, ox, oy)) = m.dragging {
                    let x: f32 = ev.position.x.into();
                    let y: f32 = ev.position.y.into();
                    m.params.offset_x = ox + (x - sx);
                    m.params.offset_y = oy + (y - sy);
                    m.clamp_offsets();
                    cx.notify();
                }
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _: &MouseUpEvent, _, _| {
                if let Overlay::ImageCrop(m) = &mut this.overlay {
                    m.dragging = None;
                }
            }),
        )
        .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
            let dy = match ev.delta {
                ScrollDelta::Lines(l) => l.y * 0.12,
                ScrollDelta::Pixels(p) => {
                    let py: f32 = p.y.into();
                    py * 0.004
                }
            };
            if dy.abs() > 0.0001 {
                if let Overlay::ImageCrop(m) = &mut this.overlay {
                    m.params.zoom = (m.params.zoom + dy).clamp(MIN_ZOOM, MAX_ZOOM);
                    m.clamp_offsets();
                    cx.notify();
                }
            }
        }))
        .child(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(disp_w))
                .h(px(disp_h))
                .child(
                    img(modal.preview_image.clone())
                        .w(px(disp_w))
                        .h(px(disp_h))
                        .object_fit(ObjectFit::Fill),
                ),
        )
        .child(mask_overlay);

    let has_edits = modal.params.has_edits();
    let zoom_pct = (modal.params.zoom * 100.0).round() as u16;

    let content = div()
        .id("image-crop-modal")
        .key_context(CONTEXT)
        .track_focus(&modal.focus)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .flx(modal.data_flx)
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(div().text_lg().font_weight(FontWeight::BOLD).child(title))
        .child(div().text_xs().text_color(theme.muted_foreground).child(description))
        .child(div().w_full().flex().justify_center().py_1().child(cropper))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flx("messaging.image-crop-modal.controls-container")
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Zoom"))
                                .child(format!("{zoom_pct}%")),
                        )
                        .child(CropZoomSlider {
                            value: zoom_pct,
                            theme: theme.clone(),
                            view: cx.weak_entity(),
                        }),
                )
                .child(
                    div().flx("messaging.image-crop-modal.rotate-button").child(
                        Button::new("image-crop-rotate")
                            .ghost()
                            .small()
                            .icon(Icon::new(AppIcon::ArrowClockwise))
                            .on_click(cx.listener(|this, _, _, cx| this.rotate_crop_clockwise(cx))),
                    ),
                ),
        )
        .when_some(modal.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .items_center()
                .gap(px(modal_css::LAYOUT_FOOTER_GAP))
                .flx("messaging.image-crop-modal.modal-footer")
                .child(
                    div().flx("messaging.image-crop-modal.button.reset").child(
                        Button::new("image-crop-reset")
                            .ghost()
                            .small()
                            .disabled(!has_edits)
                            .label(l10n::tr("Reset"))
                            .on_click(cx.listener(|this, _, _, cx| this.reset_crop(cx))),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div().flx("messaging.image-crop-modal.button.cancel").child(
                                Button::new("image-crop-cancel")
                                    .ghost()
                                    .small()
                                    .label(l10n::tr("Cancel"))
                                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                            ),
                        )
                        .child(
                            div().flx("messaging.image-crop-modal.button.skip").child(
                                Button::new("image-crop-skip")
                                    .ghost()
                                    .small()
                                    .label(l10n::tr("Skip cropping"))
                                    .on_click(cx.listener(|this, _, window, cx| this.finish_image_crop(true, window, cx))),
                            ),
                        )
                        .child(
                            div().flx("messaging.image-crop-modal.button.save").child(
                                Button::new("image-crop-save")
                                    .primary()
                                    .small()
                                    .label(save_label)
                                    .on_click(cx.listener(|this, _, window, cx| this.finish_image_crop(false, window, cx))),
                            ),
                        ),
                ),
        );

    let view = cx.weak_entity();
    overlay::modal_sized(content, overlay::ModalSize::Medium, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

#[derive(IntoElement)]
struct CropZoomSlider {
    value: u16,
    theme: Theme,
    view: WeakEntity<ClientView>,
}

impl RenderOnce for CropZoomSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let view = self.view;
        let state = window.use_keyed_state(("image-crop-zoom-slider", 0u32), cx, |window, cx| {
            cx.subscribe_in(&cx.entity(), window, move |_, _, event: &SliderEvent, _, cx| {
                let value = match event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                let _ = view.update(cx, |view, cx| view.set_crop_zoom(value / 100.0, cx));
            })
            .detach();
            SliderState::new().min(100.0).max(300.0).step(1.0).default_value(f32::from(self.value))
        });
        let prev = window.use_keyed_state(("image-crop-zoom-slider", 1u32), cx, |_, _| std::cell::Cell::new(self.value));
        if prev.read(cx).replace(self.value) != self.value && (state.read(cx).value().end() - f32::from(self.value)).abs() > 0.5 {
            state.update(cx, |s, cx| s.set_value(f32::from(self.value), window, cx));
        }
        let thumb = gpui_kit::relative(state.read(cx).percentage().end);
        let track_bg = self.theme.background_modifier_accent;
        let fill_bg = self.theme.brand;

        Slider::new(&state)
            .w_full()
            .h(px(20.))
            .flex()
            .items_center()
            .flx("messaging.image-crop-modal.slider")
            .child(
                SliderTrack::new(&state)
                    .relative()
                    .w_full()
                    .h(px(6.))
                    .rounded_full()
                    .bg(track_bg)
                    .child(SliderIndicator::new(&state).rounded_full().bg(fill_bg))
                    .child(
                        SliderThumb::new(&state)
                            .left(thumb)
                            .size(px(14.))
                            .rounded_full()
                            .bg(self.theme.on_fill)
                            .border_2()
                            .border_color(self.theme.brand),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn solid_png(w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba(color)));
        encode_png(&img).expect("encode png")
    }

    #[test]
    fn wide_banner_crop_uses_16_9_viewport() {
        let config = CropConfig::wide_banner();
        let (vw, vh) = config.viewport_size();
        assert!((vw / vh - 16.0 / 9.0).abs() < 0.01);
        // 1920x1080 source at 1.0x covers the whole image.
        assert_eq!(compute_crop_rect(1920, 1080, (vw, vh), &CropParams::default()), (0, 0, 1920, 1080));
        // A square source is cropped to a 16:9 band centered vertically.
        let (x, y, w, h) = compute_crop_rect(1000, 1000, (vw, vh), &CropParams::default());
        assert_eq!((x, w), (0, 1000));
        assert!((i64::from(w) * 9 - i64::from(h) * 16).abs() <= 16);
        assert_eq!(y + h / 2, 500);
    }

    #[test]
    fn crop_rect_centered_and_zoomed() {
        // 800x400 landscape image in 280x280 viewport at 1.0x zoom -> center 400x400 square at x=200, y=0.
        let r = compute_crop_rect(800, 400, (280.0, 280.0), &CropParams::default());
        assert_eq!(r, (200, 0, 400, 400));

        // 2.0x zoom -> 200x200 centered at (300, 100).
        let zoomed = CropParams { zoom: 2.0, ..Default::default() };
        assert_eq!(compute_crop_rect(800, 400, (280.0, 280.0), &zoomed), (300, 100, 200, 200));

        // Panning to extreme right/bottom clamps within image bounds.
        let panned = CropParams { zoom: 2.0, offset_x: -9999.0, offset_y: -9999.0, rotation_quarters: 0 };
        let (x, y, w, h) = compute_crop_rect(800, 400, (280.0, 280.0), &panned);
        assert_eq!((w, h), (200, 200));
        assert_eq!(x + w, 800);
        assert_eq!(y + h, 400);
    }

    #[test]
    fn crop_to_png_data_url_respects_max_size_and_format() {
        let large = DynamicImage::ImageRgba8(RgbaImage::from_pixel(1600, 1600, Rgba([20, 120, 240, 255])));
        let res = crop_to_png_data_url(&large, (280.0, 280.0), &CropParams::default(), &CropConfig::guild_icon())
            .expect("crop large image");
        assert_eq!((res.width, res.height), (1024, 1024));
        assert!(res.data_url.starts_with("data:image/png;base64,"));
        let decoded = image::load_from_memory(&res.png_bytes).expect("valid png");
        assert_eq!(decoded.dimensions(), (1024, 1024));
    }

    #[test]
    fn validate_rejects_oversize_svg_gif_and_corrupt() {
        let ok_png = solid_png(64, 64, [255, 0, 0, 255]);
        assert!(validate_and_decode_image(&ok_png, Some("ok.png"), MAX_ASSET_BYTES).is_ok());

        // Oversize
        assert!(validate_and_decode_image(&ok_png, Some("ok.png"), 10).is_err());

        // SVG
        assert!(validate_and_decode_image(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>", Some("a.svg"), MAX_ASSET_BYTES).is_err());

        // GIF
        assert!(validate_and_decode_image(b"GIF89a\x01\x00\x01\x00", Some("a.gif"), MAX_ASSET_BYTES).is_err());

        // Corrupt bytes
        assert!(validate_and_decode_image(b"not an image", Some("bad.png"), MAX_ASSET_BYTES).is_err());
    }
}
