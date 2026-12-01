//! Sticker and GIF tabs of the expression picker (`StickersPicker.tsx`, `GifPickerView.tsx`):
//! cached sticker search, the REST-backed GIF list and their grids.

use std::time::Duration;

use fluxer_client_core::rest::Gif;
use fluxer_client_core::state::{GuildSticker, Snowflake, Sticker};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, FontWeight, ObjectFit, SharedString, Window, div, img, prelude::*, px,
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

    /// Picks a GIF: sends its share link (auto-send is on by default) and registers the share.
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
        if let Some(channel_id) = self.selected_channel
            && self.can_send
        {
            self.backend.send_message(channel_id, gif.url.clone());
            self.backend.register_gif_share(gif.id, query);
        }
        if keep_open {
            cx.notify();
        } else {
            self.close_overlay(window, cx);
        }
    }

    pub(crate) fn expression_sticker_hover(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Overlay::EmojiPicker(picker) = &mut self.overlay
            && picker.hovered_sticker.as_deref() != Some(name.as_str())
        {
            picker.hovered_sticker = Some(name);
            picker.sync_placeholder(window, cx);
        }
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

/// GIF tab body: header, then the masonry grid or loading / error / empty states.
pub fn render_gifs(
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
                    let url = if gif.proxy_src.is_empty() { gif.src.clone() } else { gif.proxy_src.clone() };
                    let (pick, view) = (gif.clone(), weak.clone());
                    div()
                        .id(("gif-tile", ix))
                        .debug_selector(move || format!("gif-tile-{ix}"))
                        .w(px(tile_w))
                        .h(px(tile_h))
                        .flex_none()
                        .rounded(px(4.))
                        .overflow_hidden()
                        .bg(theme.background_secondary)
                        .cursor_pointer()
                        .on_click(move |ev, window, cx| {
                            let keep_open = ev.modifiers().shift;
                            let _ = view.update(cx, |v, cx| v.emoji_picker_pick_gif(pick.clone(), keep_open, window, cx));
                        })
                        .child(img(url).id(("gif-img", ix)).size_full().object_fit(ObjectFit::Cover))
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
    panel.child(header).child(body).into_any_element()
}

/// Placeholder of the search input for `tab` (`StickerPickerSearchBar`, `GifPickerHeader`).
pub fn search_placeholder(tab: ExpressionTab, provider: &str, hovered_sticker: Option<&str>) -> String {
    match tab {
        ExpressionTab::Gifs => format!("{} {provider}", l10n::tr("Search")),
        ExpressionTab::Media => l10n::tr("Search media"),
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
}
