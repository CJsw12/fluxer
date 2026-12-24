//! Shared media right-click context menu (`MediaContextMenu.tsx`,
//! `MediaMenuData.tsx`). Non-T3 media actions only: favorites (backlog),
//! copy media (PNG/JPEG still images, GIF/video/audio as a file drop), download/save, copy link, open link.

use std::io::Cursor;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use fluxer_client_core::state::Snowflake;
use futures::AsyncReadExt as _;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::http_client::{AsyncBody, HttpClient, Request};
use gpui_kit::{
    Anchor, AnyElement, App, ClipboardItem, Image, ImageFormat, MouseButton, Pixels, Point, Role,
    SharedString, Size, Window, anchored, div, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::primitives;

/// Shared media right-click context menu (`MediaContextMenu.tsx`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaContextMenu {
    pub target: MediaContextMenuTarget,
}

/// Media category matching official `MediaType` in `MediaContextMenu.tsx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaMenuKind {
    Image,
    Gif,
    Gifv,
    Video,
    Audio,
    File,
}

/// Target metadata for opening [`MediaContextMenu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaContextMenuTarget {
    pub kind: MediaMenuKind,
    pub url: SharedString,
    pub proxy_url: Option<SharedString>,
    /// Underlying media source URL (e.g. MP4 URL for a GIFv embed whose `url` is a page link).
    pub media_url: Option<SharedString>,
    pub default_name: Option<SharedString>,
    pub channel_id: Option<Snowflake>,
    pub message_id: Option<Snowflake>,
    pub attachment_id: Option<SharedString>,
    pub embed_index: Option<u32>,
    pub can_delete: bool,
    pub is_favorited: bool,
}

impl MediaContextMenuTarget {
    pub fn new(kind: MediaMenuKind, url: impl Into<SharedString>) -> Self {
        Self {
            kind,
            url: url.into(),
            proxy_url: None,
            media_url: None,
            default_name: None,
            channel_id: None,
            message_id: None,
            attachment_id: None,
            embed_index: None,
            can_delete: false,
            is_favorited: false,
        }
    }

    pub fn with_proxy(mut self, proxy_url: Option<SharedString>) -> Self {
        self.proxy_url = proxy_url;
        self
    }

    pub fn with_media_url(mut self, media_url: Option<SharedString>) -> Self {
        self.media_url = media_url;
        self
    }

    pub fn with_name(mut self, name: Option<SharedString>) -> Self {
        self.default_name = name;
        self
    }

    pub fn with_message_attachment(
        mut self,
        channel_id: Option<Snowflake>,
        message_id: Option<Snowflake>,
        attachment_id: Option<SharedString>,
        can_delete: bool,
    ) -> Self {
        self.channel_id = channel_id;
        self.message_id = message_id;
        self.attachment_id = attachment_id;
        self.can_delete = can_delete;
        self
    }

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

    pub fn with_favorited(mut self, is_favorited: bool) -> Self {
        self.is_favorited = is_favorited;
        self
    }

    /// True when this target refers to a deletable message attachment.
    pub fn can_delete_attachment(&self) -> bool {
        self.can_delete
            && self.channel_id.is_some()
            && self.message_id.is_some()
            && self.attachment_id.as_deref().is_some_and(|id| !id.is_empty())
    }

    /// Best URL for saving/downloading (`proxy_url` if present, else `url`).
    pub fn download_url(&self) -> &str {
        self.proxy_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.url.as_ref())
    }
}

/// Actions exposed by `MediaContextMenu` (`MediaMenuData.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaMenuAction {
    AddToFavorites,
    CopyMedia,
    DownloadMedia,
    CopyLink,
    OpenLink,
    ReverseImageSearch,
    DeleteAttachment,
}

/// Menu groups in official order (`MediaMenuData.tsx` `groups`).
pub fn menu_groups(kind: MediaMenuKind) -> Vec<Vec<MediaMenuAction>> {
    let mut media_group = vec![MediaMenuAction::CopyMedia, MediaMenuAction::DownloadMedia];
    if kind != MediaMenuKind::File {
        media_group.push(MediaMenuAction::CopyLink);
    }
    media_group.push(MediaMenuAction::OpenLink);
    if matches!(kind, MediaMenuKind::Image | MediaMenuKind::Gif | MediaMenuKind::Gifv) {
        media_group.push(MediaMenuAction::ReverseImageSearch);
    }
    vec![vec![MediaMenuAction::AddToFavorites], media_group]
}

/// Menu groups specialized for `target` (adds `DeleteAttachment` for own message attachments).
pub fn menu_groups_for_target(target: &MediaContextMenuTarget) -> Vec<Vec<MediaMenuAction>> {
    let mut groups = menu_groups(target.kind);
    if target.can_delete_attachment() {
        groups.push(vec![MediaMenuAction::DeleteAttachment]);
    }
    groups
}

/// Localized label for `action` specialized by `kind` (`MediaMenuData.tsx`).
pub fn action_label(action: MediaMenuAction, kind: MediaMenuKind) -> String {
    match action {
        MediaMenuAction::AddToFavorites => l10n::tr("Add to favorites"),
        MediaMenuAction::CopyMedia => match kind {
            MediaMenuKind::Image => l10n::tr("Copy image"),
            MediaMenuKind::Gif | MediaMenuKind::Gifv => l10n::tr("Copy GIF"),
            MediaMenuKind::Video => l10n::tr("Copy video"),
            MediaMenuKind::Audio => l10n::tr("Copy audio"),
            MediaMenuKind::File => l10n::tr("Copy media"),
        },
        MediaMenuAction::DownloadMedia => match kind {
            MediaMenuKind::Image => l10n::tr("Download image"),
            MediaMenuKind::Gif | MediaMenuKind::Gifv => l10n::tr("Download GIF"),
            MediaMenuKind::Video => l10n::tr("Download video"),
            MediaMenuKind::Audio => l10n::tr("Download audio"),
            MediaMenuKind::File => l10n::tr("Download file"),
        },
        MediaMenuAction::CopyLink => match kind {
            MediaMenuKind::Image => l10n::tr("Copy image link"),
            MediaMenuKind::Gif | MediaMenuKind::Gifv => l10n::tr("Copy GIF link"),
            MediaMenuKind::Video => l10n::tr("Copy video link"),
            MediaMenuKind::Audio => l10n::tr("Copy audio link"),
            MediaMenuKind::File => l10n::tr("Copy file link"),
        },
        MediaMenuAction::OpenLink => match kind {
            MediaMenuKind::Image => l10n::tr("Open image link"),
            MediaMenuKind::Gif | MediaMenuKind::Gifv => l10n::tr("Open GIF link"),
            MediaMenuKind::Video => l10n::tr("Open video link"),
            MediaMenuKind::Audio => l10n::tr("Open audio link"),
            MediaMenuKind::File => l10n::tr("Open file link"),
        },
        MediaMenuAction::ReverseImageSearch => l10n::tr("Reverse image search"),
        MediaMenuAction::DeleteAttachment => l10n::tr("Delete attachment"),
    }
}

/// Localized label for `action` taking `target.is_favorited` into account.
pub fn action_label_for_target(action: MediaMenuAction, target: &MediaContextMenuTarget) -> String {
    if action == MediaMenuAction::AddToFavorites && target.is_favorited {
        return l10n::tr("Remove from favorites");
    }
    action_label(action, target.kind)
}

pub fn action_icon(action: MediaMenuAction) -> AppIcon {
    match action {
        MediaMenuAction::AddToFavorites => AppIcon::Star,
        MediaMenuAction::CopyMedia => AppIcon::Copy,
        MediaMenuAction::DownloadMedia => AppIcon::Image,
        MediaMenuAction::CopyLink => AppIcon::LinkSimple,
        MediaMenuAction::OpenLink | MediaMenuAction::ReverseImageSearch => AppIcon::ArrowSquareOut,
        MediaMenuAction::DeleteAttachment => AppIcon::Trash,
    }
}

pub fn action_icon_for_target(action: MediaMenuAction, target: &MediaContextMenuTarget) -> AppIcon {
    if action == MediaMenuAction::AddToFavorites && target.is_favorited {
        return AppIcon::StarBold;
    }
    action_icon(action)
}

pub fn action_flx(action: MediaMenuAction) -> &'static str {
    match action {
        MediaMenuAction::AddToFavorites => "ui.action-menu.items.media-menu-data.groups.favorite-icon--2",
        MediaMenuAction::CopyMedia => "ui.action-menu.items.media-menu-data.groups.copy-media-icon",
        MediaMenuAction::DownloadMedia => "ui.action-menu.items.media-menu-data.groups.download-media-icon",
        MediaMenuAction::CopyLink => "ui.action-menu.items.media-menu-data.groups.copy-link-icon",
        MediaMenuAction::OpenLink => "ui.action-menu.items.media-menu-data.groups.open-media-link-icon",
        MediaMenuAction::ReverseImageSearch => "ui.action-menu.items.media-menu-data.groups.reverse-image-search-icon",
        MediaMenuAction::DeleteAttachment => "ui.action-menu.items.media-menu-data.groups.delete-attachment-icon",
    }
}

#[cfg(test)]
pub fn menu_height(kind: MediaMenuKind) -> f32 {
    let groups = menu_groups(kind);
    let item_count: usize = groups.iter().map(Vec::len).sum();
    14. + (item_count as f32) * 32. + 9. * groups.len().saturating_sub(1) as f32
}

pub fn menu_height_for_target(target: &MediaContextMenuTarget) -> f32 {
    let groups = menu_groups_for_target(target);
    let item_count: usize = groups.iter().map(Vec::len).sum();
    14. + (item_count as f32) * 32. + 9. * groups.len().saturating_sub(1) as f32
}

/// Executes a `MediaContextMenu` action.
pub fn execute_action(
    view: &mut ClientView,
    action: MediaMenuAction,
    target: &MediaContextMenuTarget,
    window: &mut Window,
    cx: &mut gpui_kit::Context<ClientView>,
) {
    match action {
        MediaMenuAction::AddToFavorites => view.toggle_media_favorite(target, window, cx),
        MediaMenuAction::CopyMedia => handle_copy_media(target, cx),
        MediaMenuAction::DownloadMedia => handle_download_media(view, target, window, cx),
        MediaMenuAction::CopyLink => handle_copy_link(target, cx),
        MediaMenuAction::OpenLink => handle_open_link(view, target, window, cx),
        MediaMenuAction::ReverseImageSearch => handle_reverse_image_search(view, target, window, cx),
        MediaMenuAction::DeleteAttachment => handle_delete_attachment(view, target, window, cx),
    }
}

fn handle_reverse_image_search(
    view: &mut ClientView,
    target: &MediaContextMenuTarget,
    window: &mut Window,
    cx: &mut gpui_kit::Context<ClientView>,
) {
    let provider = crate::ui::settings::advanced_modals::active_reverse_image_provider_id(&view.prefs);
    if let Some(url) = crate::ui::message_actions::build_reverse_image_search_url(provider, target.download_url()) {
        view.open_external_url(&url, window, cx);
    }
}

fn handle_delete_attachment(
    view: &mut ClientView,
    target: &MediaContextMenuTarget,
    window: &mut Window,
    cx: &mut gpui_kit::Context<ClientView>,
) {
    view.request_delete_media_attachment(target, false, window, cx);
}

/// How `Copy media` is performed per [`MediaMenuKind`] (`copyMediaToClipboard`
/// in `MediaMenuData.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyMediaMode {
    /// Fetch the still image and put PNG data on the clipboard.
    Image,
    /// Download the file and put it on the clipboard as a file drop
    /// (`clipboardWriteFile` for GIF, video and audio).
    File,
    /// Plain files copy their link.
    Link,
}

pub fn copy_media_mode(kind: MediaMenuKind) -> CopyMediaMode {
    match kind {
        MediaMenuKind::Image => CopyMediaMode::Image,
        MediaMenuKind::Gif | MediaMenuKind::Gifv | MediaMenuKind::Video | MediaMenuKind::Audio => CopyMediaMode::File,
        MediaMenuKind::File => CopyMediaMode::Link,
    }
}

/// Download cap; mirrors `ImageHttpClient`'s body limit (`http.rs`), which
/// also enforces https-only and the redirect policy.
const MAX_COPY_BYTES: usize = 32 * 1024 * 1024;
const MAX_COPY_DIMENSION: u32 = 16_384;
const MAX_COPY_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

/// URLs tried in order: proxy first, then the original (deduplicated, non-empty).
pub fn copy_candidate_urls(target: &MediaContextMenuTarget) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for url in [target.download_url(), target.url.as_ref()] {
        if !url.trim().is_empty() && !urls.iter().any(|u| u == url) {
            urls.push(url.to_owned());
        }
    }
    urls
}

/// Validates `bytes` as a PNG or JPEG within decode limits and returns PNG
/// bytes (PNG is passed through unchanged, JPEG is re-encoded). GIF, WebP and
/// every other format are rejected.
pub fn encode_clipboard_png(bytes: &[u8]) -> Result<Vec<u8>> {
    let format = image::guess_format(bytes).context("unrecognized image format")?;
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg) {
        bail!("only PNG and JPEG can be copied, got {format:?}");
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_COPY_DIMENSION);
    limits.max_image_height = Some(MAX_COPY_DIMENSION);
    limits.max_alloc = Some(MAX_COPY_DECODE_ALLOC);
    reader.limits(limits);
    let decoded = reader.decode().context("image decode failed")?;
    if format == image::ImageFormat::Png {
        return Ok(bytes.to_vec());
    }
    let mut out = Vec::new();
    decoded
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .context("PNG encode failed")?;
    Ok(out)
}

async fn fetch_limited(client: &Arc<dyn HttpClient>, url: &str) -> Result<Vec<u8>> {
    fetch_limited_to(client, url, MAX_COPY_BYTES).await
}

async fn fetch_limited_to(client: &Arc<dyn HttpClient>, url: &str, limit: usize) -> Result<Vec<u8>> {
    let request = Request::get(url)
        .body(AsyncBody::empty())
        .context("invalid media URL")?;
    let response = client.send(request).await?;
    if !response.status().is_success() {
        bail!("media request failed with status {}", response.status());
    }
    let mut body = Vec::new();
    response
        .into_body()
        .take(limit as u64 + 1)
        .read_to_end(&mut body)
        .await?;
    if body.len() > limit {
        bail!("media is larger than {limit} bytes");
    }
    Ok(body)
}

/// Tries each URL until one downloads and converts to PNG.
async fn fetch_png(client: Arc<dyn HttpClient>, urls: Vec<String>) -> Result<Vec<u8>> {
    let mut last = anyhow::anyhow!("no media URL");
    for url in urls {
        match fetch_limited(&client, &url)
            .await
            .and_then(|body| encode_clipboard_png(&body))
        {
            Ok(png) => return Ok(png),
            Err(err) => last = err,
        }
    }
    Err(last)
}

/// Writes the converted image to the clipboard; on failure the clipboard is
/// left unchanged.
pub fn apply_copy_result(result: Result<Vec<u8>>, cx: &mut App) -> bool {
    match result {
        Ok(png) => {
            cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png)));
            true
        }
        Err(err) => {
            tracing::warn!("copy image failed: {err:#}");
            false
        }
    }
}

/// File copies are larger than stills (GIF, video, audio).
const MAX_COPY_FILE_BYTES: usize = 100 * 1024 * 1024;

/// Returns true for Unicode BiDi override/isolate and zero-width characters
/// that can spoof file extensions (e.g. RLO `U+202E`).
fn is_spoofing_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// A name that is safe as one path component; falls back to the URL's last
/// segment and then to `media`.
pub fn clipboard_file_name(default_name: Option<&str>, url: &str) -> String {
    let from_url = url.split(['?', '#']).next().and_then(|u| u.rsplit('/').next()).unwrap_or_default();
    let raw = default_name.filter(|n| !n.trim().is_empty()).unwrap_or(from_url);
    let clean: String = raw
        .chars()
        .filter(|c| !is_spoofing_char(*c))
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_matches('.').chars().take(120).collect::<String>();
    if clean.is_empty() {
        return "media".to_owned();
    }
    let stem = clean.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if reserved { format!("_{clean}") } else { clean }
}

/// Downloads the first reachable URL into a per-copy temp directory and
/// returns the file's path.
async fn fetch_to_temp_file(
    client: Arc<dyn HttpClient>,
    urls: Vec<String>,
    name: Option<String>,
) -> Result<std::path::PathBuf> {
    let mut last = anyhow::anyhow!("no media URL");
    for url in urls {
        match fetch_limited_to(&client, &url, MAX_COPY_FILE_BYTES).await {
            Ok(body) => {
                let root = std::env::temp_dir().join("fluxer_clipboard");
                // Only the latest copy is kept; older files are removed first.
                let _ = std::fs::remove_dir_all(&root);
                std::fs::create_dir_all(&root)?;
                let path = root.join(clipboard_file_name(name.as_deref(), &url));
                std::fs::write(&path, body)?;
                return Ok(path);
            }
            Err(err) => last = err,
        }
    }
    Err(last)
}

/// Puts the downloaded file on the clipboard; if that fails the link is
/// copied instead, as the desktop shell does when it has no file clipboard.
pub fn apply_file_copy_result(result: Result<std::path::PathBuf>, fallback_url: &str, cx: &mut App) -> bool {
    match result.and_then(|path| crate::clipboard_file::write_file(&path)) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!("copy media file failed: {err:#}");
            if !fallback_url.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(fallback_url.to_owned()));
            }
            false
        }
    }
}

fn handle_copy_media(target: &MediaContextMenuTarget, cx: &mut App) {
    match copy_media_mode(target.kind) {
        CopyMediaMode::Link => handle_copy_link(target, cx),
        CopyMediaMode::File => {
            let urls = copy_candidate_urls(target);
            if urls.is_empty() {
                return;
            }
            let name = target.default_name.as_ref().map(ToString::to_string);
            let (client, fallback) = (cx.http_client(), target.url.to_string());
            cx.spawn(async move |cx| {
                let executor = cx.background_executor().clone();
                let result = executor.spawn(fetch_to_temp_file(client, urls, name)).await;
                let _ = cx.update(|cx| apply_file_copy_result(result, &fallback, cx));
            })
            .detach();
        }
        CopyMediaMode::Image => {
            let urls = copy_candidate_urls(target);
            if urls.is_empty() {
                return;
            }
            let client = cx.http_client();
            cx.spawn(async move |cx| {
                let executor = cx.background_executor().clone();
                let result = executor.spawn(fetch_png(client, urls)).await;
                let _ = cx.update(|cx| apply_copy_result(result, cx));
            })
            .detach();
        }
    }
}

fn handle_download_media(
    view: &mut ClientView,
    target: &MediaContextMenuTarget,
    _window: &mut Window,
    cx: &mut gpui_kit::Context<ClientView>,
) {
    view.download_media(target, cx);
}

fn handle_copy_link(target: &MediaContextMenuTarget, cx: &mut App) {
    if !target.url.is_empty() {
        cx.write_to_clipboard(ClipboardItem::new_string(target.url.to_string()));
    }
}

fn handle_open_link(
    view: &mut ClientView,
    target: &MediaContextMenuTarget,
    window: &mut Window,
    cx: &mut gpui_kit::Context<ClientView>,
) {
    if !target.url.is_empty() {
        view.open_external_url(target.url.as_ref(), window, cx);
    }
}

/// Renders the `MediaContextMenu` body inside a popout or floating container.
pub fn render_menu_body(
    target: &MediaContextMenuTarget,
    theme: &Theme,
    on_select: impl Fn(&MediaMenuAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_select = std::rc::Rc::new(on_select);
    let separator = || primitives::context_menu_separator(theme).flx("ui.action-menu.context-menu.separator");
    let mut body = div().flex().flex_col().flx("ui.action-menu.context-menu.menu-scroller");
    for (gi, group) in menu_groups_for_target(target).into_iter().enumerate() {
        if gi > 0 {
            body = body.child(separator());
        }
        let mut col = primitives::context_menu_group(theme)
            .flx("ui.action-menu.context-menu.menu-group.group");
        for action in group {
            let label = action_label_for_target(action, target);
            let icon = action_icon_for_target(action, target);
            let flx_icon = action_flx(action);
            let is_danger = action == MediaMenuAction::DeleteAttachment;
            let is_active_favorite = action == MediaMenuAction::AddToFavorites && target.is_favorited;
            let icon_color = if is_danger {
                theme.danger
            } else if is_active_favorite {
                theme.brand
            } else {
                theme.muted_foreground
            };
            let on_select = on_select.clone();
            let id = format!("media-menu-{action:?}");
            let selector = id.clone();
            let row = primitives::context_menu_item_shell(SharedString::from(id), is_danger, false, theme)
                .debug_selector(move || selector.clone())
                .role(Role::Button)
                .on_click(move |_, window, cx| on_select(&action, window, cx))
                .flx_text("ui.action-menu.context-menu.menu-item.item", label.clone())
                .child(
                    primitives::context_menu_item_label(label, None, theme)
                        .flx("ui.action-menu.context-menu.menu-item.item-label")
                )
                .child(
                    primitives::context_menu_item_icon(theme,
                        div().flx(flx_icon).child(Icon::new(icon).with_size(theme.rem(1.125)).text_color(icon_color)))
                        .flx("ui.action-menu.context-menu.menu-item.item-icon")
                );
            col = col.child(row);
        }
        body = body.child(col);
    }
    div().p(px(6.)).child(body).into_any_element()
}

/// Renders `MediaContextMenu` as a standalone floating popup (used inside `MediaViewerModal`).
pub fn render_floating(
    target: &MediaContextMenuTarget,
    anchor: Point<Pixels>,
    viewport: Size<Pixels>,
    theme: &Theme,
    on_select: impl Fn(&MediaMenuAction, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&gpui_kit::MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let width = 208.0_f32;
    let height = menu_height_for_target(target);
    let vw = f32::from(viewport.width);
    let vh = f32::from(viewport.height);
    let left = f32::from(anchor.x).clamp(12., (vw - width - 12.).max(12.));
    let top = f32::from(anchor.y).clamp(12., (vh - height - 12.).max(12.));

    let panel = primitives::context_menu_shell(theme)
        .id("media-context-menu-floating")
        .debug_selector(|| "media-context-menu".to_owned())
        .w(px(width))
        .min_h(px(height))
        .p_0()
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(on_dismiss)
        .flx("ui.action-menu.context-menu.popup")
        .child(render_menu_body(target, theme, on_select));

    div()
        .absolute()
        .top_0()
        .left_0()
        .child(
            anchored()
                .position(gpui_kit::point(px(left), px(top)))
                .anchor(Anchor::TopLeft)
                .child(panel),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_attachment_item_only_for_own_message_attachments() {
        let base = MediaContextMenuTarget::new(MediaMenuKind::Image, "https://cdn/a.png");
        assert_eq!(menu_groups_for_target(&base), menu_groups(MediaMenuKind::Image));
        let own = base.clone().with_message_attachment(Some(Snowflake(1)), Some(Snowflake(2)), Some("3".into()), true);
        let groups = menu_groups_for_target(&own);
        assert_eq!(groups.last().unwrap(), &vec![MediaMenuAction::DeleteAttachment]);
        assert!(menu_height_for_target(&own) > menu_height_for_target(&base));
        let other = base.with_message_attachment(Some(Snowflake(1)), Some(Snowflake(2)), Some("3".into()), false);
        assert!(!other.can_delete_attachment());
        let no_id = MediaContextMenuTarget::new(MediaMenuKind::Image, "u").with_message_attachment(
            Some(Snowflake(1)),
            Some(Snowflake(2)),
            None,
            true,
        );
        assert!(!no_id.can_delete_attachment());
    }

    #[test]
    fn favorite_label_and_icon_follow_saved_state() {
        let t = MediaContextMenuTarget::new(MediaMenuKind::Gif, "u");
        assert_eq!(action_icon_for_target(MediaMenuAction::AddToFavorites, &t), action_icon(MediaMenuAction::AddToFavorites));
        let saved = t.with_favorited(true);
        assert_eq!(action_icon_for_target(MediaMenuAction::AddToFavorites, &saved), AppIcon::StarBold);
        assert_eq!(
            action_label_for_target(MediaMenuAction::AddToFavorites, &saved),
            l10n::tr("Remove from favorites")
        );
    }

    #[test]
    fn menu_groups_exclude_copy_link_for_files_and_include_for_media() {
        let img_groups = menu_groups(MediaMenuKind::Image);
        assert_eq!(img_groups.len(), 2);
        assert_eq!(img_groups[0], vec![MediaMenuAction::AddToFavorites]);
        assert_eq!(
            img_groups[1],
            vec![
                MediaMenuAction::CopyMedia,
                MediaMenuAction::DownloadMedia,
                MediaMenuAction::CopyLink,
                MediaMenuAction::OpenLink,
                MediaMenuAction::ReverseImageSearch,
            ]
        );

        let file_groups = menu_groups(MediaMenuKind::File);
        assert_eq!(file_groups.len(), 2);
        assert_eq!(
            file_groups[1],
            vec![
                MediaMenuAction::CopyMedia,
                MediaMenuAction::DownloadMedia,
                MediaMenuAction::OpenLink,
            ]
        );
    }

    #[test]
    fn action_labels_match_media_kind() {
        assert_eq!(
            action_label(MediaMenuAction::CopyMedia, MediaMenuKind::Image),
            "Copy image"
        );
        assert_eq!(
            action_label(MediaMenuAction::CopyMedia, MediaMenuKind::Gifv),
            "Copy GIF"
        );
        assert_eq!(
            action_label(MediaMenuAction::DownloadMedia, MediaMenuKind::Video),
            "Download video"
        );
        assert_eq!(
            action_label(MediaMenuAction::DownloadMedia, MediaMenuKind::File),
            "Download file"
        );
        assert_eq!(
            action_label(MediaMenuAction::OpenLink, MediaMenuKind::Audio),
            "Open audio link"
        );
    }

    #[test]
    fn target_download_url_prefers_proxy_when_present() {
        let target = MediaContextMenuTarget::new(MediaMenuKind::Image, "https://cdn.example/a.png")
            .with_proxy(Some("https://media.example/a.png".into()));
        assert_eq!(target.download_url(), "https://media.example/a.png");

        let no_proxy = MediaContextMenuTarget::new(MediaMenuKind::File, "https://cdn.example/doc.pdf");
        assert_eq!(no_proxy.download_url(), "https://cdn.example/doc.pdf");
    }
}
