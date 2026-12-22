//! Sticker and GIF tabs of the expression picker (`StickersPicker.tsx`, `GifPickerView.tsx`):
//! cached sticker search, the REST-backed GIF list and their grids.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use fluxer_client_core::rest::{FavoriteGifEntry, Gif, UserSettingsPatch};
use fluxer_client_core::state::{FavoriteMeme, GuildSticker, Snowflake, Sticker};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, MouseButton, ObjectFit, Role, SharedString, Window, div, img, prelude::*, px,
};

use super::{EmojiPicker, ExpressionTab};
use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::overlay::Overlay;

/// Delay before a typed GIF search is sent (`GifPicker` debounces the query).
const GIF_SEARCH_DEBOUNCE: Duration = Duration::from_millis(350);
/// `StickerPickerConstants.ts`: track width, gap and edge padding.
const STICKER_TRACK: f32 = 120.;
const STICKER_GAP: f32 = 8.;
const GRID_PADDING: f32 = 8.;
/// `GifPickerGrid.tsx`: column gap.
const GIF_GAP: f32 = 8.;

/// One sticker in the picker with the guild it belongs to (section header).
#[derive(Debug, Clone, PartialEq)]
pub struct StickerEntry {
    pub guild_id: Snowflake,
    pub guild_name: String,
    pub sticker: GuildSticker,
}

/// Load state of the GIF tab.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum GifLoad {
    #[default]
    Idle,
    Loading,
    Loaded(Vec<Gif>),
    Failed,
}

#[derive(Debug, Clone, Default)]
pub struct GifPanel {
    /// Id of the newest request; older `GifsLoaded` events are ignored.
    pub seq: u64,
    /// Query the current list belongs to (empty = trending).
    pub query: String,
    pub load: GifLoad,
}

#[derive(Debug, Clone, Default)]
pub struct MemePanel {
    /// Id of the newest fallback `GET /users/@me/memes` request.
    pub seq: u64,
    pub loading: bool,
    pub fetched_fallback: bool,
    /// Total saved media count before filtering (to distinguish empty vs no-results).
    pub total_count: usize,
    /// Filtered saved media matching active pill + search query.
    pub items: Vec<FavoriteMeme>,
    /// Pending delete confirmation `(meme_id, meme_name)`.
    pub confirm_delete: Option<(String, String)>,
}

/// Official `MemesPicker` GIF classification (`is_gifv`, `gif_slug`, or `image/gif`).
pub fn is_gif_meme(meme: &FavoriteMeme) -> bool {
    meme.is_gifv
        || meme.gif_slug.as_deref().is_some_and(|s| !s.is_empty())
        || meme.content_type.eq_ignore_ascii_case("image/gif")
}

/// Filters `memes` by category pill (`All`/`Images`/`Videos`/`Audio`/`GIFs`) and case-insensitive
/// substring search across `name`, `alt_text`, `filename`, and `tags` (`useFilteredMemes.ts`).
pub fn filter_memes(memes: &[FavoriteMeme], filter: &str, query: &str) -> Vec<FavoriteMeme> {
    let q = query.trim().to_lowercase();
    memes
        .iter()
        .filter(|m| match filter {
            "Images" => m.content_type.starts_with("image/") && !is_gif_meme(m),
            "Videos" => m.content_type.starts_with("video/") && !is_gif_meme(m),
            "Audio" => m.content_type.starts_with("audio/"),
            "GIFs" => is_gif_meme(m),
            _ => true,
        })
        .filter(|m| {
            if q.is_empty() {
                return true;
            }
            m.name.to_lowercase().contains(&q)
                || m.filename.to_lowercase().contains(&q)
                || m.alt_text.as_deref().is_some_and(|a| a.to_lowercase().contains(&q))
                || m.tags.iter().any(|t| t.to_lowercase().contains(&q))
        })
        .cloned()
        .collect()
}

/// Stickers of every loaded guild matching `query`, current guild first (`Sticker.searchWithChannel`).
pub fn collect_stickers(
    state: &fluxer_client_core::state::ClientState,
    preferred: Option<Snowflake>,
    query: &str,
) -> Vec<StickerEntry> {
    state
        .search_stickers(query, preferred)
        .into_iter()
        .map(|(guild_id, sticker)| StickerEntry {
            guild_id,
            guild_name: state.guilds.get(&guild_id).map(|g| g.name.clone()).unwrap_or_default(),
            sticker: sticker.clone(),
        })
        .collect()
}

/// Number of sticker columns for a panel `width` (`STICKERS_PER_ROW = 4` at the default 592px).
pub fn sticker_columns(width: f32) -> usize {
    (((width - GRID_PADDING * 2. + STICKER_GAP) / (STICKER_TRACK + STICKER_GAP)).floor() as usize).max(1)
}

/// Assigns each `(width, height)` to the shorter of `columns` columns (masonry), scaled to `tile_w`.
pub fn masonry_columns(sizes: &[(u32, u32)], columns: usize, tile_w: f32) -> Vec<Vec<usize>> {
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); columns.max(1)];
    let mut heights = vec![0.0_f32; cols.len()];
    for (ix, &(w, h)) in sizes.iter().enumerate() {
        let tile_h = if w == 0 || h == 0 { tile_w * 0.75 } else { tile_w * h as f32 / w as f32 };
        let target = heights
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(b.1))
            .map_or(0, |(i, _)| i);
        cols[target].push(ix);
        heights[target] += tile_h + GIF_GAP;
    }
    cols
}

fn find_saved_gif_meme<'a>(
    memes: &'a [FavoriteMeme],
    provider: &str,
    slug: Option<&str>,
    fallback_id: &str,
) -> Option<&'a FavoriteMeme> {
    if provider.trim().is_empty() {
        return None;
    }
    let find = |target: &str| {
        memes
            .iter()
            .find(|meme| meme.gif_provider.as_deref() == Some(provider) && meme.gif_slug.as_deref() == Some(target))
    };
    if let Some(slug) = slug
        && let Some(meme) = find(slug)
    {
        return Some(meme);
    }
    if !fallback_id.is_empty() && slug != Some(fallback_id) {
        return find(fallback_id);
    }
    None
}

fn favorite_gif_preview_url(entry: &FavoriteGifEntry) -> String {
    if !entry.proxy_url.trim().is_empty() {
        return entry.proxy_url.clone();
    }
    for format in entry.media.values() {
        if !format.proxy_src.trim().is_empty() {
            return format.proxy_src.clone();
        }
        if !format.src.trim().is_empty() {
            return format.src.clone();
        }
    }
    entry.url.clone()
}

fn favorite_gif_entry_to_gif(entry: &FavoriteGifEntry, provider: &str) -> Gif {
    let mut best_src = String::new();
    let mut best_proxy = entry.proxy_url.clone();
    let mut width = entry.width;
    let mut height = entry.height;
    for format in entry.media.values() {
        if !format.src.trim().is_empty() && best_src.is_empty() {
            best_src = format.src.clone();
        }
        if best_proxy.trim().is_empty() && !format.proxy_src.trim().is_empty() {
            best_proxy = format.proxy_src.clone();
        }
        if width == 0 && format.width != 0 {
            width = format.width;
        }
        if height == 0 && format.height != 0 {
            height = format.height;
        }
    }
    Gif {
        id: entry.url.clone(),
        slug: String::new(),
        provider: provider.to_owned(),
        title: "GIF".to_owned(),
        url: entry.url.clone(),
        src: best_src,
        proxy_src: best_proxy,
        width,
        height,
    }
}

impl ClientView {
    /// Recomputes the sticker list for the query in the picker input.
    pub(crate) fn refresh_picker_stickers(&mut self, cx: &mut Context<Self>) {
        let query = {
            let Overlay::EmojiPicker(picker) = &self.overlay else { return };
            picker.input.read(cx).value().to_string()
        };
        let stickers = collect_stickers(&self.backend.state(), self.current_guild_id(), &query);
        if let Overlay::EmojiPicker(picker) = &mut self.overlay {
            picker.sticker_searching = !query.trim().is_empty();
            picker.stickers = stickers;
            cx.notify();
        }
    }

    /// Starts the GIF list request for the picker: trending without a query, search otherwise.
    /// With `debounce` the request waits for the user to stop typing.
    pub(crate) fn begin_gif_load(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let (seq, query) = {
            let Overlay::EmojiPicker(picker) = &mut self.overlay else { return };
            picker.gifs.seq += 1;
            (picker.gifs.seq, picker.input.read(cx).value().trim().to_owned())
        };
        if debounce && !query.is_empty() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(GIF_SEARCH_DEBOUNCE).await;
                let _ = this.update(cx, |v, cx| v.run_gif_load(seq, cx));
            })
            .detach();
        } else {
            self.run_gif_load(seq, cx);
        }
    }

    fn run_gif_load(&mut self, seq: u64, cx: &mut Context<Self>) {
        let query = {
            let Overlay::EmojiPicker(picker) = &mut self.overlay else { return };
            if picker.gifs.seq != seq {
                return;
            }
            let query = picker.input.read(cx).value().trim().to_owned();
            picker.gifs.query = query.clone();
            picker.gifs.load = GifLoad::Loading;
            picker.hovered_gif_url = None;
            query
        };
        self.backend.load_gifs(seq, (!query.is_empty()).then_some(query));
        cx.notify();
    }

    pub(crate) fn gifs_loaded(&mut self, seq: u64, result: Result<Vec<Gif>, String>, cx: &mut Context<Self>) {
        let Overlay::EmojiPicker(picker) = &mut self.overlay else { return };
        if picker.gifs.seq != seq {
            return;
        }
        picker.gifs.load = match result {
            Ok(gifs) => GifLoad::Loaded(gifs),
            Err(err) => {
                tracing::warn!(%err, "GIF request failed");
                GifLoad::Failed
            }
        };
        cx.notify();
    }

    /// Picks a sticker: sends it at once (`STICKER_SELECT`); Shift keeps the picker open.
    pub(crate) fn emoji_picker_pick_sticker(
        &mut self,
        entry: StickerEntry,
        keep_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(channel_id) = self.selected_channel
            && self.can_send
        {
            let sticker = Sticker { id: entry.sticker.id, name: entry.sticker.name, animated: entry.sticker.animated };
            self.backend.send_sticker(channel_id, sticker);
        }
        if keep_open {
            cx.notify();
        } else {
            self.close_overlay(window, cx);
        }
    }
}

fn percent_decode_component(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// JS `encodeURIComponent` equivalent (RFC 3986 unreserved + `! ~ * ' ( )`).
fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if keep {
            out.push(*byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn looks_like_http_url(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
}

fn parse_klipy_path(raw: &str) -> Option<(&'static str, String)> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "klipy.com" && host != "www.klipy.com" {
        return None;
    }
    let mut segs = parsed.path_segments()?;
    let kind = segs.next()?.to_ascii_lowercase();
    let segment = match kind.as_str() {
        "gif" | "gifs" => "gifs",
        "clip" | "clips" => "clips",
        _ => return None,
    };
    let decoded = percent_decode_component(segs.next()?)?;
    let slug = decoded.trim();
    (!slug.is_empty()).then(|| (segment, slug.to_owned()))
}

fn extract_klipy_slug(raw: &str) -> Option<String> {
    parse_klipy_path(raw).map(|(_, slug)| slug)
}

fn normalise_tenor_slug(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_leading = trimmed.strip_prefix('/').unwrap_or(trimmed);
    if without_leading
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("view/"))
    {
        return Some(without_leading.trim_end_matches('/').to_owned());
    }
    if !without_leading.contains('/') {
        let slug = without_leading.trim_end_matches('/');
        if slug.is_empty() {
            return None;
        }
        return Some(format!("view/{slug}"));
    }
    None
}

fn is_tenor_locale(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    match bytes.len() {
        2 => bytes.iter().all(u8::is_ascii_alphabetic),
        5 => {
            bytes[2] == b'-'
                && bytes[0].is_ascii_alphabetic()
                && bytes[1].is_ascii_alphabetic()
                && bytes[3].is_ascii_alphabetic()
                && bytes[4].is_ascii_alphabetic()
        }
        _ => false,
    }
}

fn extract_tenor_slug(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Ok(parsed) = url::Url::parse(trimmed) {
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "tenor.com" && host != "www.tenor.com" {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.collect();
        let raw_slug = match segs.as_slice() {
            [v, slug, ..] if v.eq_ignore_ascii_case("view") && !slug.is_empty() => *slug,
            [locale, v, slug, ..]
                if is_tenor_locale(locale) && v.eq_ignore_ascii_case("view") && !slug.is_empty() =>
            {
                *slug
            }
            _ => return None,
        };
        let decoded = percent_decode_component(raw_slug)?;
        let slug = decoded.trim();
        return (!slug.is_empty()).then(|| format!("view/{slug}"));
    }
    normalise_tenor_slug(trimmed)
}

fn extract_provider_slug(provider: &str, raw: &str) -> Option<String> {
    match provider.to_ascii_lowercase().as_str() {
        "klipy" => extract_klipy_slug(raw),
        "tenor" => extract_tenor_slug(raw),
        _ => None,
    }
}

fn normalize_slug_for_provider(provider: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if looks_like_http_url(trimmed) {
        return extract_provider_slug(provider, trimmed);
    }
    Some(trimmed.to_owned())
}

fn resolve_gif_share_id(provider: &str, gif: &Gif) -> Option<String> {
    if let Some(slug) = normalize_slug_for_provider(provider, &gif.slug) {
        return Some(slug);
    }
    if !gif.url.is_empty()
        && let Some(extracted) = extract_provider_slug(provider, &gif.url)
    {
        return Some(extracted);
    }
    let id = gif.id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

fn build_provider_share_url(provider: &str, slug: &str, preferred_klipy_segment: Option<&str>) -> Option<String> {
    let trimmed = slug.trim();
    match provider.to_ascii_lowercase().as_str() {
        "klipy" => {
            if trimmed.is_empty() {
                let segment = preferred_klipy_segment.unwrap_or("gifs");
                Some(format!("https://klipy.com/{segment}"))
            } else if let Some((segment, extracted)) = parse_klipy_path(trimmed) {
                Some(format!("https://klipy.com/{segment}/{}", encode_uri_component(&extracted)))
            } else {
                let segment = preferred_klipy_segment.unwrap_or("gifs");
                Some(format!("https://klipy.com/{segment}/{}", encode_uri_component(trimmed)))
            }
        }
        "tenor" => {
            if trimmed.is_empty() {
                Some("https://tenor.com/".to_owned())
            } else if let Some(extracted) = extract_tenor_slug(trimmed) {
                Some(format!("https://tenor.com/{extracted}"))
            } else if let Some(norm) = normalise_tenor_slug(trimmed) {
                Some(format!("https://tenor.com/{norm}"))
            } else {
                Some(trimmed.to_owned())
            }
        }
        _ => None,
    }
}

/// Resolves the canonical share URL for `provider` (`GifSlugUtils.ts` / `KlipyUtils.ts` /
/// `TenorUtils.ts`). For Klipy, preserves an explicit `clips` path segment from `url` so
/// `fluxer_common::klipy::parse_share_path` and `fluxer_unfurl` resolve clips via the
/// `clips` resource instead of misrouting them to `gifs`.
fn resolve_gif_share_url(provider: &str, url: &str, slug: &str) -> String {
    let url_klipy_segment = parse_klipy_path(url).map(|(segment, _)| segment);
    if let Some(norm) = normalize_slug_for_provider(provider, slug)
        && let Some(built) = build_provider_share_url(provider, &norm, url_klipy_segment)
    {
        return built;
    }
    if let Some(extracted) = extract_provider_slug(provider, url)
        && let Some(built) = build_provider_share_url(provider, &extracted, url_klipy_segment)
    {
        return built;
    }
    url.to_owned()
}

impl ClientView {
    /// Picks a GIF: registers the share, normalizes the share URL (`GifSlugUtils.ts`), then either
    /// sends immediately or appends to the composer draft following
    /// `accessibility.auto_send_klipy_gifs && !keep_open`
    /// (official `GifPickerGridItem.tsx` + `useTextareaExpressionHandlers.ts`).
    pub(crate) fn emoji_picker_pick_gif(
        &mut self,
        gif: Gif,
        keep_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = match &self.overlay {
            Overlay::EmojiPicker(picker) => picker.gifs.query.clone(),
            _ => return,
        };
        let provider = if gif.provider.trim().is_empty() {
            self.backend.gif_provider_name().to_owned()
        } else {
            gif.provider.clone()
        };
        let Some(share_id) = resolve_gif_share_id(&provider, &gif) else {
            return;
        };
        let share_url = resolve_gif_share_url(&provider, &gif.url, &share_id);
        let auto_send = !keep_open
            && fluxer_client_core::rest::UserSettingsPatch::auto_send_klipy_gifs(
                &self.backend.state().user_settings.raw,
            );
        if let Some(channel_id) = self.selected_channel
            && self.can_send
        {
            self.backend.register_gif_share(share_id, query);
            if auto_send {
                self.backend.send_message(channel_id, share_url);
            } else {
                // Official `useTextareaExpressionHandlers.ts:appendText`:
                // `prefix = prevValue.length === 0 ? '' : ' '`, followed by a trailing space.
                let prev = self.composer.read(cx).value().to_string();
                let end = prev.len();
                let text = if prev.is_empty() {
                    share_url
                } else {
                    format!(" {share_url}")
                };
                crate::ui::composer_text::replace_range(
                    &self.composer,
                    end..end,
                    &crate::ui::composer_text::Insert::Text(text),
                    window,
                    cx,
                );
                self.update_autocomplete(cx);
            }
        }
        if keep_open {
            cx.notify();
        } else {
            self.close_overlay(window, cx);
        }
    }

    /// Toggles a GIF favorite honoring `favoriteGifs.saveAsSavedMedia`
    /// (`GifPickerGridItem.tsx` `performFavoriteToggle`): URL-only `favoriteGifs` entries when off,
    /// saved media memes (`POST /users/@me/memes`) when on.
    pub(crate) fn emoji_picker_toggle_gif_favorite(&mut self, gif: Gif, cx: &mut Context<Self>) {
        if self.gif_favorite_pending.contains_key(&gif.url) {
            return;
        }
        let provider = if gif.provider.trim().is_empty() {
            self.backend.gif_provider_name().to_owned()
        } else {
            gif.provider.clone()
        };
        let slug = resolve_gif_share_id(&provider, &gif);
        let (save_as_saved_media, has_url_only, saved_meme_id) = {
            let state = self.backend.state();
            let raw = &state.user_settings.raw;
            (
                UserSettingsPatch::favorite_gifs_save_as_saved_media(raw),
                UserSettingsPatch::has_favorite_gif(raw, &gif.url),
                find_saved_gif_meme(&state.favorite_memes, &provider, slug.as_deref(), &gif.id)
                    .map(|meme| meme.id.clone()),
            )
        };
        if has_url_only || !save_as_saved_media {
            self.gif_favorite_pending.insert(gif.url.clone(), None);
            if has_url_only {
                self.backend.remove_favorite_gif(gif.url.clone());
            } else {
                let proxy_url = if gif.proxy_src.trim().is_empty() {
                    gif.src.clone()
                } else {
                    gif.proxy_src.clone()
                };
                self.backend.add_favorite_gif(FavoriteGifEntry {
                    url: gif.url.clone(),
                    proxy_url,
                    width: gif.width,
                    height: gif.height,
                    media: BTreeMap::new(),
                    content_type: String::new(),
                    placeholder: None,
                });
            }
            cx.notify();
            return;
        }
        if let Some(meme_id) = saved_meme_id {
            self.gif_favorite_pending.insert(gif.url.clone(), Some(meme_id.clone()));
            self.backend.delete_favorite_meme(meme_id);
        } else {
            self.gif_favorite_pending.insert(gif.url.clone(), None);
            let media_url = if gif.proxy_src.trim().is_empty() {
                gif.src.clone()
            } else {
                gif.proxy_src.clone()
            };
            let mut name = crate::ui::media_viewer::default_meme_name(if media_url.is_empty() {
                &gif.url
            } else {
                &media_url
            });
            if name == "media" && !gif.title.trim().is_empty() {
                name = gif.title.trim().chars().take(100).collect();
            }
            let req = fluxer_client_core::rest::CreateFavoriteMemeRequest {
                url: media_url,
                name,
                gif_slug: slug.clone(),
                gif_provider: slug.as_ref().map(|_| provider.clone()),
                ..Default::default()
            };
            self.backend.save_favorite_meme_from_url(req, gif.url.clone());
        }
        cx.notify();
    }

    pub(crate) fn expression_sticker_hover(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Overlay::EmojiPicker(picker) = &mut self.overlay
            && picker.hovered_sticker.as_deref() != Some(name.as_str())
        {
            picker.hovered_sticker = Some(name);
            picker.sync_placeholder(window, cx);
        }
    }

    pub(crate) fn emoji_picker_gif_hover(&mut self, url: String, hovered: bool, cx: &mut Context<Self>) {
        if let Overlay::EmojiPicker(picker) = &mut self.overlay {
            let changed = if hovered {
                if picker.hovered_gif_url.as_deref() != Some(url.as_str()) {
                    picker.hovered_gif_url = Some(url);
                    true
                } else {
                    false
                }
            } else if picker.hovered_gif_url.as_deref() == Some(url.as_str()) {
                picker.hovered_gif_url = None;
                true
            } else {
                false
            };
            if changed {
                cx.notify();
            }
        }
    }

    /// Populates the saved media tab from `ClientState.favorite_memes` (loaded from READY),
    /// falling back to `GET /users/@me/memes` once if READY had no entries.
    pub(crate) fn begin_memes_load(&mut self, cx: &mut Context<Self>) {
        self.refresh_picker_memes(cx);
        let fallback_seq = {
            let Overlay::EmojiPicker(picker) = &mut self.overlay else { return };
            if picker.memes.total_count == 0 && !picker.memes.fetched_fallback && !picker.memes.loading {
                picker.memes.seq += 1;
                picker.memes.loading = true;
                picker.memes.fetched_fallback = true;
                Some(picker.memes.seq)
            } else {
                None
            }
        };
        if let Some(seq) = fallback_seq {
            self.backend.load_favorite_memes(seq);
            cx.notify();
        }
    }

    /// Recomputes the filtered saved media list for the active category pill and search query.
    pub(crate) fn refresh_picker_memes(&mut self, cx: &mut Context<Self>) {
        let (filter, query) = {
            let Overlay::EmojiPicker(picker) = &self.overlay else { return };
            (picker.media_filter, picker.input.read(cx).value().to_string())
        };
        let state = self.backend.state();
        let total = state.favorite_memes.len();
        let items = filter_memes(&state.favorite_memes, filter, &query);
        drop(state);
        if let Overlay::EmojiPicker(picker) = &mut self.overlay {
            picker.memes.total_count = total;
            picker.memes.items = items;
            cx.notify();
        }
    }

    pub(crate) fn favorite_memes_loaded(
        &mut self,
        seq: u64,
        result: Result<Vec<FavoriteMeme>, String>,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = result {
            tracing::warn!(%err, "favorite memes fallback request failed");
        }
        if let Overlay::EmojiPicker(picker) = &mut self.overlay
            && picker.memes.seq == seq
        {
            picker.memes.loading = false;
        }
        self.refresh_picker_memes(cx);
    }

    /// Picks a saved media item: Shift inserts its URL into the composer and keeps the picker open;
    /// normal click sends the URL directly (`FAVORITE_MEME_SELECT`).
    pub(crate) fn emoji_picker_pick_meme(
        &mut self,
        meme: FavoriteMeme,
        keep_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if meme.url.is_empty() {
            return;
        }
        if keep_open {
            crate::ui::composer_text::insert_at_cursor(
                &self.composer,
                &crate::ui::composer_text::Insert::Text(meme.url),
                window,
                cx,
            );
            cx.notify();
            return;
        }
        // TODO(backlog): re-upload non-GIF saved media via attachment descriptor when supported.
        if let Some(channel_id) = self.selected_channel
            && self.can_send
        {
            self.backend.send_message(channel_id, meme.url);
        }
        self.close_overlay(window, cx);
    }

    pub(crate) fn request_delete_favorite_meme(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        if let Overlay::EmojiPicker(picker) = &mut self.overlay {
            picker.memes.confirm_delete = Some((id, name));
            cx.notify();
        }
    }

    pub(crate) fn cancel_delete_favorite_meme(&mut self, cx: &mut Context<Self>) {
        if let Overlay::EmojiPicker(picker) = &mut self.overlay {
            picker.memes.confirm_delete = None;
            cx.notify();
        }
    }

    pub(crate) fn confirm_delete_favorite_meme(&mut self, cx: &mut Context<Self>) {
        let id = {
            let Overlay::EmojiPicker(picker) = &mut self.overlay else { return };
            let Some((id, _)) = picker.memes.confirm_delete.take() else { return };
            picker.memes.items.retain(|m| m.id != id);
            id
        };
        self.backend.delete_favorite_meme(id);
        cx.notify();
    }
}

fn empty_state(
    icon: AppIcon,
    title: String,
    body: String,
    flx: Option<&'static str>,
    theme: &Theme,
) -> AnyElement {
    let title_el = div()
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.foreground)
        .when_some(flx, |d, flx| d.flx_text(flx, title.clone()))
        .child(title);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .px_6()
        .child(Icon::new(icon).with_size(px(36.)).text_color(theme.muted_foreground))
        .child(title_el)
        .child(div().text_sm().text_color(theme.muted_foreground).child(body))
        .into_any_element()
}

/// Sticker tab body: guild-grouped grid (flat while searching) or the official empty states.
pub fn render_stickers(
    picker: &EmojiPicker,
    media: Option<&str>,
    panel_w: f32,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let panel = div().id("sticker-picker-panel").debug_selector(|| "sticker-picker-panel".to_owned()).flex_1().min_h_0().flex().flex_col();
    if picker.stickers.is_empty() {
        let (title, body) = if picker.sticker_searching {
            (l10n::tr("No stickers match that search"), String::new())
        } else {
            (l10n::tr("No stickers yet"), l10n::tr("Stickers added to your communities show up here."))
        };
        return panel
            .child(empty_state(AppIcon::Sticker, title, body, Some("expressions.sticker-picker.empty"), theme))
            .into_any_element();
    }
    let columns = sticker_columns(panel_w);
    let tile = STICKER_TRACK;
    let grid_width = columns as f32 * (STICKER_TRACK + STICKER_GAP) - STICKER_GAP;
    let mut groups: Vec<(Option<String>, Vec<&StickerEntry>)> = Vec::new();
    for entry in &picker.stickers {
        let header = (!picker.sticker_searching).then(|| entry.guild_name.clone());
        match groups.last_mut() {
            Some((last, items)) if *last == header => items.push(entry),
            _ => groups.push((header, vec![entry])),
        }
    }
    let weak = cx.weak_entity();
    let sections = groups.into_iter().enumerate().map(|(gi, (header, items))| {
        let cells = items.into_iter().map(|entry| {
            let sticker = &entry.sticker;
            let id = sticker.id;
            let url = media.map(|base| {
                format!("{}/stickers/{id}.webp?size=320{}", base.trim_end_matches('/'), if sticker.animated { "&animated=true" } else { "" })
            });
            let (pick_entry, hover_name) = (entry.clone(), sticker.name.clone());
            let (view_pick, view_hover) = (weak.clone(), weak.clone());
            let fallback_color = theme.muted_foreground;
            let fallback_name = sticker.name.clone();
            let content: AnyElement = match url {
                Some(url) => img(url)
                    .id(SharedString::from(format!("picker-sticker-img-{id}")))
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .with_fallback(move || {
                        div().text_xs().text_color(fallback_color).child(fallback_name.clone()).into_any_element()
                    })
                    .into_any_element(),
                None => div().text_xs().text_color(fallback_color).child(fallback_name).into_any_element(),
            };
            div()
                .id(SharedString::from(format!("sticker-cell-{id}")))
                .debug_selector(move || format!("sticker-cell-{id}"))
                .size(px(tile))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .overflow_hidden()
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover_bg))
                .flx("channel.sticker-picker.virtual-row.sticker-button.sticker-button.sticker-click")
                .on_mouse_move(move |_, window, cx| {
                    let _ = view_hover.update(cx, |v, cx| v.expression_sticker_hover(hover_name.clone(), window, cx));
                })
                .on_click(move |ev, window, cx| {
                    let keep_open = ev.modifiers().shift;
                    let _ = view_pick.update(cx, |v, cx| v.emoji_picker_pick_sticker(pick_entry.clone(), keep_open, window, cx));
                })
                .child(content)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(STICKER_GAP))
            .children(header.map(|name| {
                div()
                    .id(("sticker-section", gi))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(name)
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(STICKER_GAP))
                    .max_w(px(grid_width))
                    .flx("channel.sticker-picker.virtual-row.virtual-row-renderer-base.sticker-grid")
                    .children(cells),
            )
    });
    panel
        .child(
            div()
                .id("sticker-grid")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(GRID_PADDING))
                .flex()
                .flex_col()
                .gap(px(16.))
                .children(sections),
        )
        .into_any_element()
}

/// `buildStaticGifPreviewURL` from `MediaProxyUtils.ts`: returns a static WebP preview URL
/// for a proxied GIF so unhovered picker tiles stay still when `animateGifPicker` is off.
pub(crate) fn static_gif_preview_url(proxy_url: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(proxy_url) else {
        return proxy_url.to_owned();
    };
    let kept: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| k != "format" && k != "animated")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut pairs = parsed.query_pairs_mut();
        pairs.clear();
        for (k, v) in kept {
            pairs.append_pair(&k, &v);
        }
        pairs.append_pair("format", "webp");
        pairs.append_pair("animated", "false");
    }
    parsed.into()
}

/// GIF tab body: header, favorites preview, then the masonry grid or loading / error / empty states.
pub fn render_gifs(
    view: &ClientView,
    picker: &EmojiPicker,
    panel_w: f32,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let panel = div().id("gif-picker-panel").debug_selector(|| "gif-picker-panel".to_owned()).flex_1().min_h_0().flex().flex_col();
    let heading = if picker.gifs.query.is_empty() { l10n::tr("Trending GIFs") } else { picker.gifs.query.clone() };
    let header = div()
        .flex_none()
        .px(px(12.))
        .pb_2()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.foreground)
        .child(heading);
    let provider_name = view.backend.gif_provider_name().to_owned();
    let (save_as_saved_media, animate_gif_picker, favorite_gif_settings, favorite_memes) = {
        let state = view.backend.state();
        let raw = &state.user_settings.raw;
        (
            UserSettingsPatch::favorite_gifs_save_as_saved_media(raw),
            UserSettingsPatch::animate_gif_picker(raw),
            UserSettingsPatch::favorite_gifs(raw),
            state.favorite_memes.clone(),
        )
    };
    let hovered_gif_url = picker.hovered_gif_url.as_deref();
    let favorite_urls: BTreeSet<String> = favorite_gif_settings
        .entries
        .iter()
        .map(|entry| entry.url.clone())
        .collect();
    let favorites_preview: Option<AnyElement> = if picker.gifs.query.is_empty() {
        let weak = cx.weak_entity();
        if !favorite_gif_settings.entries.is_empty() {
            let entries = favorite_gif_settings.entries.clone();
            let provider = provider_name.clone();
            let tiles = entries.into_iter().enumerate().map(|(ix, entry)| {
                let raw_url = favorite_gif_preview_url(&entry);
                let hover_key = format!("fav:{ix}");
                let url = if !animate_gif_picker && hovered_gif_url != Some(hover_key.as_str()) {
                    static_gif_preview_url(&raw_url)
                } else {
                    raw_url
                };
                let gif = favorite_gif_entry_to_gif(&entry, &provider);
                let (pick, view) = (gif, weak.clone());
                div()
                    .id(("gif-favorite-preview", ix))
                    .debug_selector(move || format!("gif-favorite-preview-{ix}"))
                    .w(px(72.))
                    .h(px(54.))
                    .flex_none()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .bg(theme.background_secondary)
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.emoji_picker_gif_hover(hover_key.clone(), *hovered, cx);
                    }))
                    .on_click(move |ev, window, cx| {
                        let keep_open = ev.modifiers().shift;
                        let _ = view.update(cx, |v, cx| {
                            v.emoji_picker_pick_gif(pick.clone(), keep_open, window, cx)
                        });
                    })
                    .child(img(url).id(("gif-favorite-img", ix)).size_full().object_fit(ObjectFit::Cover))
            });
            Some(
                div()
                    .id("gif-favorites-preview")
                    .flex_none()
                    .px(px(GRID_PADDING))
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Favorites")),
                    )
                    .child(div().flex().flex_row().gap_1().overflow_hidden().children(tiles))
                    .into_any_element(),
            )
        } else if save_as_saved_media {
            let gif_memes: Vec<FavoriteMeme> = favorite_memes
                .iter()
                .filter(|meme| is_gif_meme(meme))
                .cloned()
                .collect();
            if gif_memes.is_empty() {
                None
            } else {
                let tiles = gif_memes.into_iter().enumerate().map(|(ix, meme)| {
                    let raw_url = meme.url.clone();
                    let hover_key = format!("meme:{ix}");
                    let url = if !animate_gif_picker && hovered_gif_url != Some(hover_key.as_str()) {
                        static_gif_preview_url(&raw_url)
                    } else {
                        raw_url
                    };
                    let (pick, view) = (meme.clone(), weak.clone());
                    div()
                        .id(("gif-favorite-preview", ix))
                        .debug_selector(move || format!("gif-favorite-preview-{ix}"))
                        .w(px(72.))
                        .h(px(54.))
                        .flex_none()
                        .rounded(px(4.))
                        .overflow_hidden()
                        .bg(theme.background_secondary)
                        .cursor_pointer()
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.emoji_picker_gif_hover(hover_key.clone(), *hovered, cx);
                        }))
                        .on_click(move |ev, window, cx| {
                            let keep_open = ev.modifiers().shift;
                            let _ = view.update(cx, |v, cx| {
                                v.emoji_picker_pick_meme(pick.clone(), keep_open, window, cx)
                            });
                        })
                        .child(img(url).id(("gif-meme-img", ix)).size_full().object_fit(ObjectFit::Cover))
                });
                Some(
                    div()
                        .id("gif-favorites-preview")
                        .flex_none()
                        .px(px(GRID_PADDING))
                        .pb_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Favorites")),
                        )
                        .child(div().flex().flex_row().gap_1().overflow_hidden().children(tiles))
                        .into_any_element(),
                )
            }
        } else {
            None
        }
    } else {
        None
    };
    let body: AnyElement = match &picker.gifs.load {
        GifLoad::Idle | GifLoad::Loading => div()
            .id("gif-loading")
            .debug_selector(|| "gif-loading".to_owned())
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(l10n::tr("Loading…"))
            .into_any_element(),
        GifLoad::Failed => empty_state(
            AppIcon::SmileySadFill,
            l10n::tr("GIFs could not load"),
            l10n::tr("Check your connection and try again."),
            None,
            theme,
        ),
        GifLoad::Loaded(gifs) if gifs.is_empty() => empty_state(
            AppIcon::SmileySadFill,
            l10n::tr("No search results"),
            l10n::tr("Try another search term"),
            None,
            theme,
        ),
        GifLoad::Loaded(gifs) => {
            let columns = 2;
            let tile_w = ((panel_w - GRID_PADDING * 2. - GIF_GAP * (columns as f32 - 1.)) / columns as f32).floor();
            let sizes: Vec<(u32, u32)> = gifs.iter().map(|g| (g.width, g.height)).collect();
            let layout = masonry_columns(&sizes, columns, tile_w);
            let weak = cx.weak_entity();
            let cols = layout.into_iter().enumerate().map(|(ci, indices)| {
                let tiles = indices.into_iter().map(|ix| {
                    let gif = &gifs[ix];
                    let tile_h = if gif.width == 0 || gif.height == 0 {
                        (tile_w * 0.75).floor()
                    } else {
                        (tile_w * gif.height as f32 / gif.width as f32).floor()
                    };
                    let raw_url = if gif.proxy_src.is_empty() { gif.src.clone() } else { gif.proxy_src.clone() };
                    let hover_key = format!("grid:{ix}");
                    let should_animate = animate_gif_picker || hovered_gif_url == Some(hover_key.as_str());
                    let tile_img = if should_animate {
                        img(raw_url).id(("gif-img", ix)).size_full().object_fit(ObjectFit::Cover).into_any_element()
                    } else if !gif.proxy_src.is_empty() {
                        img(static_gif_preview_url(&gif.proxy_src)).size_full().object_fit(ObjectFit::Cover).into_any_element()
                    } else {
                        // Direct provider URLs may ignore media-proxy query params; omitting `.id`
                        // keeps GPUI pinned at frame 0.
                        img(raw_url).size_full().object_fit(ObjectFit::Cover).into_any_element()
                    };
                    let (pick, view) = (gif.clone(), weak.clone());
                    let provider = if gif.provider.trim().is_empty() {
                        provider_name.clone()
                    } else {
                        gif.provider.clone()
                    };
                    let slug = resolve_gif_share_id(&provider, gif);
                    let favorited = favorite_urls.contains(&gif.url)
                        || (save_as_saved_media
                            && find_saved_gif_meme(&favorite_memes, &provider, slug.as_deref(), &gif.id).is_some());
                    let fav_gif = gif.clone();
                    div()
                        .id(("gif-tile", ix))
                        .debug_selector(move || format!("gif-tile-{ix}"))
                        .relative()
                        .w(px(tile_w))
                        .h(px(tile_h))
                        .flex_none()
                        .rounded(px(4.))
                        .overflow_hidden()
                        .bg(theme.background_secondary)
                        .cursor_pointer()
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.emoji_picker_gif_hover(hover_key.clone(), *hovered, cx);
                        }))
                        .on_click(move |ev, window, cx| {
                            let keep_open = ev.modifiers().shift;
                            let _ = view.update(cx, |v, cx| v.emoji_picker_pick_gif(pick.clone(), keep_open, window, cx));
                        })
                        .child(tile_img)
                        .child(
                            div()
                                .id(("gif-favorite", ix))
                                .debug_selector(move || format!("gif-favorite-btn-{ix}"))
                                .absolute()
                                .top(px(4.))
                                .right(px(4.))
                                .size(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(theme.background_secondary_alt)
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.emoji_picker_toggle_gif_favorite(fav_gif.clone(), cx);
                                }))
                                .child(
                                    Icon::new(if favorited { AppIcon::StarBold } else { AppIcon::Star })
                                        .with_size(px(16.))
                                        .text_color(if favorited { theme.brand } else { theme.foreground }),
                                ),
                        )
                });
                div().id(("gif-col", ci)).flex().flex_col().gap(px(GIF_GAP)).children(tiles)
            });
            div()
                .id("gif-grid")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(GRID_PADDING))
                .pb(px(GRID_PADDING))
                .flex()
                .flex_row()
                .items_start()
                .gap(px(GIF_GAP))
                .children(cols)
                .into_any_element()
        }
    };
    panel
        .child(header)
        .children(favorites_preview)
        .child(body)
        .into_any_element()
}

/// Media (saved memes) tab body: filter pills, optional delete confirmation, grid or empty states.
#[inline(never)]
pub fn render_memes(
    picker: &EmojiPicker,
    panel_w: f32,
    tab_active_bg: Hsla,
    tab_hover_bg: Hsla,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let pills: &[(&str, Option<AppIcon>)] = &[
        ("All", None),
        ("Images", Some(AppIcon::Image)),
        ("Videos", Some(AppIcon::VideoCameraFill)),
        ("Audio", Some(AppIcon::SpeakerHigh)),
        ("GIFs", Some(AppIcon::SparkleFill)),
    ];
    let pill_bar = div()
        .flex_none()
        .px_2()
        .pb_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .border_b_1()
        .border_color(theme.border)
        .children(pills.iter().copied().map(|(pill, icon)| {
            let active = picker.media_filter == pill;
            let icon_color = if active { theme.foreground } else { theme.muted_foreground };
            div()
                .id(SharedString::from(format!("media-filter-{pill}")))
                .debug_selector(move || format!("media-filter-{pill}"))
                .role(Role::Button)
                .aria_selected(active)
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .cursor_pointer()
                .text_xs()
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(icon_color)
                .when(active, |d| d.bg(tab_active_bg))
                .when(!active, |d| d.bg(theme.background).hover(move |s| s.bg(tab_hover_bg)))
                .when_some(icon, |d, ic| {
                    d.child(Icon::new(ic).with_size(px(13.)).text_color(icon_color))
                })
                .child(l10n::tr(pill))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.expression_picker_set_media_filter(pill, cx);
                }))
        }));

    let confirm_bar = picker.memes.confirm_delete.as_ref().map(|(_, name)| {
        let prompt = format!("Delete \"{name}\"? Can't be undone.");
        div()
            .id("media-delete-confirm")
            .debug_selector(|| "media-delete-confirm".to_owned())
            .flex_none()
            .mx_2()
            .mt_2()
            .p_2p5()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.danger)
            .bg(theme.background_secondary)
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(l10n::tr("Delete saved media")),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(prompt))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("media-delete-cancel")
                            .ghost()
                            .xsmall()
                            .label(l10n::tr("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_delete_favorite_meme(cx))),
                    )
                    .child(
                        Button::new("media-delete-confirm-btn")
                            .danger()
                            .xsmall()
                            .label(l10n::tr("Delete"))
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_delete_favorite_meme(cx))),
                    ),
            )
    });

    let body: AnyElement = if picker.memes.loading && picker.memes.items.is_empty() {
        div()
            .id("media-loading")
            .debug_selector(|| "media-loading".to_owned())
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(l10n::tr("Loading…"))
            .into_any_element()
    } else if picker.memes.total_count == 0 {
        empty_state(
            AppIcon::SmileySadFill,
            l10n::tr("No saved media"),
            l10n::tr("Save some media from messages to get started!"),
            Some("expressions.media-picker.empty"),
            theme,
        )
    } else if picker.memes.items.is_empty() {
        empty_state(
            AppIcon::SmileySadFill,
            l10n::tr("No results"),
            l10n::tr("Try a different search term or filter"),
            Some("expressions.media-picker.no-results"),
            theme,
        )
    } else {
        let columns = ((panel_w - GRID_PADDING * 2.) / 140.).floor().clamp(2.0, 4.0) as usize;
        let tile_w = ((panel_w - GRID_PADDING * 2. - GIF_GAP * (columns as f32 - 1.)) / columns as f32).floor();
        let tile_h = (tile_w * 0.78).round().max(84.);
        let weak = cx.weak_entity();
        let mut rows_els = Vec::new();
        for (ri, chunk) in picker.memes.items.chunks(columns).enumerate() {
            let mut row = div().id(("meme-row", ri)).flex().flex_row().gap(px(GIF_GAP));
            for (ci, meme) in chunk.iter().enumerate() {
                let ix = ri * columns + ci;
                let pick = meme.clone();
                let view_pick = weak.clone();
                let del_id = meme.id.clone();
                let del_name = if meme.name.is_empty() {
                    meme.filename.clone()
                } else {
                    meme.name.clone()
                };
                let label = del_name.clone();
                let is_audio = meme.content_type.starts_with("audio/");
                let is_video = meme.content_type.starts_with("video/") && !is_gif_meme(meme);
                let preview: AnyElement = if !meme.url.is_empty() && !is_audio && !is_video {
                    img(meme.url.clone())
                        .id(("meme-img", ix))
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(if is_audio { AppIcon::SpeakerHigh } else { AppIcon::VideoCameraFill })
                                .with_size(px(28.))
                                .text_color(theme.muted_foreground),
                        )
                        .into_any_element()
                };
                row = row.child(
                    div()
                        .id(("meme-tile", ix))
                        .debug_selector(move || format!("meme-tile-{ix}"))
                        .relative()
                        .w(px(tile_w))
                        .h(px(tile_h))
                        .flex_none()
                        .rounded(px(6.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background_secondary)
                        .cursor_pointer()
                        .on_click(move |ev, window, cx| {
                            let keep_open = ev.modifiers().shift;
                            let _ = view_pick.update(cx, |v, cx| {
                                v.emoji_picker_pick_meme(pick.clone(), keep_open, window, cx)
                            });
                        })
                        .child(preview)
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .px_1p5()
                                .py_0p5()
                                .bg(theme.background.opacity(0.8))
                                .text_size(px(11.))
                                .text_color(theme.foreground)
                                .truncate()
                                .child(label),
                        )
                        .child(
                            div()
                                .id(("meme-delete", ix))
                                .debug_selector(move || format!("meme-delete-{ix}"))
                                .role(Role::Button)
                                .aria_label(l10n::tr("Delete saved media"))
                                .absolute()
                                .top_1()
                                .right_1()
                                .size(px(22.))
                                .rounded(px(4.))
                                .bg(theme.background.opacity(0.8))
                                .hover(|s| s.bg(theme.danger))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.request_delete_favorite_meme(del_id.clone(), del_name.clone(), cx);
                                }))
                                .child(Icon::new(AppIcon::Trash).with_size(px(12.)).text_color(theme.foreground)),
                        ),
                );
            }
            rows_els.push(row);
        }
        div()
            .id("media-grid")
            .debug_selector(|| "media-grid".to_owned())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(GRID_PADDING))
            .flex()
            .flex_col()
            .gap(px(GIF_GAP))
            .children(rows_els)
            .into_any_element()
    };

    div()
        .id("media-picker-panel")
        .debug_selector(|| "media-picker-panel".to_owned())
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(pill_bar)
        .children(confirm_bar)
        .child(body)
        .into_any_element()
}

/// Placeholder of the search input for `tab` (`StickerPickerSearchBar`, `GifPickerHeader`).
pub fn search_placeholder(tab: ExpressionTab, provider: &str, hovered_sticker: Option<&str>) -> String {
    match tab {
        ExpressionTab::Gifs => format!("{} {provider}", l10n::tr("Search")),
        ExpressionTab::Media => l10n::tr("Search saved media"),
        ExpressionTab::Stickers => {
            hovered_sticker.map(str::to_owned).unwrap_or_else(|| l10n::tr("Find the perfect sticker"))
        }
        ExpressionTab::Emojis => l10n::tr("Search emoji"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticker_columns_match_official_four_per_row_at_default_width() {
        assert_eq!(sticker_columns(592.), 4);
        assert_eq!(sticker_columns(360.), 2);
        assert_eq!(sticker_columns(100.), 1);
    }

    #[test]
    fn masonry_places_tiles_in_the_shortest_column() {
        // tall, wide, wide: the two wide tiles stack in the second column until it is taller.
        let cols = masonry_columns(&[(100, 300), (100, 100), (100, 100), (100, 100)], 2, 100.);
        assert_eq!(cols[0], vec![0]);
        assert_eq!(cols[1], vec![1, 2, 3]);
    }

    #[test]
    fn filter_memes_by_category_and_query() {
        let img = FavoriteMeme {
            id: "1".into(),
            name: "Cat Smile".into(),
            filename: "cat.png".into(),
            content_type: "image/png".into(),
            tags: vec!["cute".into()],
            ..Default::default()
        };
        let gif = FavoriteMeme {
            id: "2".into(),
            name: "Dance".into(),
            filename: "dance.gif".into(),
            content_type: "image/gif".into(),
            is_gifv: true,
            ..Default::default()
        };
        let audio = FavoriteMeme {
            id: "3".into(),
            name: "Horn".into(),
            filename: "airhorn.mp3".into(),
            content_type: "audio/mpeg".into(),
            alt_text: Some("loud sound".into()),
            ..Default::default()
        };
        let all = vec![img, gif, audio];
        assert_eq!(filter_memes(&all, "All", "").len(), 3);
        assert_eq!(filter_memes(&all, "Images", "").len(), 1);
        assert_eq!(filter_memes(&all, "GIFs", "").len(), 1);
        assert_eq!(filter_memes(&all, "Audio", "").len(), 1);
        assert_eq!(filter_memes(&all, "Videos", "").len(), 0);
        assert_eq!(filter_memes(&all, "All", "CUTE").len(), 1);
        assert_eq!(filter_memes(&all, "All", "loud").len(), 1);
        assert_eq!(filter_memes(&all, "All", "zzz").len(), 0);
    }
}
