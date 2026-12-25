//! Reactions list modal (`MessageReactionsModal.tsx`, `MessageReactionsContent.tsx`,
//! `useMessageReactionsState.ts`): a 6rem filter column with one `emoji + count` button per reaction
//! and the reactors of the selected emoji (avatar, name, tag, remove X) in a scrolling list. Reactors
//! load 100 per page and continue `after` the last user id once the list is scrolled past 80%.
//!
//! Right-clicking a filter opens `ExpressionContextMenuItems` + `Remove reaction` (Manage Messages): Favorite /
//! Unfavorite (synced `emoji_picker.favorite_emoji_ids`; hidden when the emoji's guild is unknown), Copy Emoji ID,
//! `Clone emoji to...` (device switch `Emoji and sticker cloning shortcuts`, source guild with
//! `CLONE_EMOJI_ENABLED`, targets with Manage Expressions), Copy emoji URL and Open emoji in browser. A unicode
//! emoji without Manage Messages still gets Favorite.
//!
//! TODO(backlog): the clone metadata lookup for emoji of guilds the user is not in.

use std::collections::HashMap;
use std::time::Duration;

use fluxer_client_core::rest::ReactionUsersPage;
use fluxer_client_core::state::{PartialEmoji, Reaction, Snowflake, User, bits};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::component::input::Escape;
use gpui_kit::{
    Anchor, AnyElement, ClipboardItem, Context, FocusHandle, FontWeight, MouseButton, ObjectFit, Pixels, Point, Role,
    ScrollHandle, SharedString, StyledImage as _, Window, anchored, div, img, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::avatar::{AvatarSpec, render_avatar};
use crate::ui::overlay::Overlay;
use crate::ui::{l10n, overlay, reactions};
use crate::view_model::avatar_url;

pub const CONTEXT: &str = "ReactionsModal";

/// `MessageReactionsModal.module.css`: 36.25rem × 27.5rem root.
const MODAL_WIDTH: f32 = 580.;
const MODAL_HEIGHT: f32 = 440.;
/// Reactors per request (`limit: 100`).
const PAGE_LIMIT: u8 = 100;
/// `.sidebar` column (6rem).
const SIDEBAR_WIDTH: f32 = 96.;

/// Reactors of one emoji, loaded page by page.
#[derive(Default)]
pub struct ReactorList {
    pub users: Vec<User>,
    pub has_more: bool,
    pub next_after: Option<String>,
    pub loading: bool,
    pub loaded: bool,
}

pub struct ReactionsModal {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub selected: PartialEmoji,
    pub lists: HashMap<String, ReactorList>,
    pub focus: FocusHandle,
    pub scroll: ScrollHandle,
    /// Open filter context menu: window-space anchor and the emoji it was opened on.
    pub menu: Option<(Point<Pixels>, PartialEmoji)>,
    /// The `Clone emoji to...` guild list replaces the menu.
    pub clone_menu: bool,
}

/// Items of a filter's context menu (`ExpressionContextMenuItems` + `handleContextMenu`), in menu order.
/// No items means no menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMenuItem {
    /// `Favorite emoji` / `Unfavorite emoji`; carries whether the emoji is favorited now.
    ToggleFavorite(bool),
    CopyEmojiId,
    CloneEmoji,
    CopyEmojiUrl,
    OpenEmojiInBrowser,
    ReverseImageSearch,
    RemoveReaction,
}

impl FilterMenuItem {
    /// Menu group (`MenuGroup`): a separator is drawn between groups.
    fn group(self) -> u8 {
        match self {
            Self::ToggleFavorite(_) | Self::CopyEmojiId => 0,
            Self::CloneEmoji => 1,
            Self::CopyEmojiUrl | Self::OpenEmojiInBrowser | Self::ReverseImageSearch => 2,
            Self::RemoveReaction => 3,
        }
    }
}

/// What decides the filter menu items besides the emoji itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FilterMenuContext {
    pub can_manage: bool,
    /// `Some(favorited)` when the emoji can be favorited.
    pub favorite: Option<bool>,
    /// The clone item is shown (switch on, source clonable, at least one target guild).
    pub clone: bool,
    /// True when a shareable URL can be resolved (custom emoji or unicode emoji with `static_cdn`).
    pub has_url: bool,
}

pub fn filter_menu_items(emoji: &PartialEmoji, ctx: FilterMenuContext) -> Vec<FilterMenuItem> {
    let mut items = Vec::new();
    if let Some(favorited) = ctx.favorite {
        items.push(FilterMenuItem::ToggleFavorite(favorited));
    }
    if emoji.id.is_some() {
        items.push(FilterMenuItem::CopyEmojiId);
        if ctx.clone {
            items.push(FilterMenuItem::CloneEmoji);
        }
    }
    if emoji.id.is_some() || ctx.has_url {
        items.push(FilterMenuItem::CopyEmojiUrl);
        items.push(FilterMenuItem::OpenEmojiInBrowser);
        items.push(FilterMenuItem::ReverseImageSearch);
    }
    if ctx.can_manage {
        items.push(FilterMenuItem::RemoveReaction);
    }
    items
}

/// A guild the emoji can be cloned into (`CloneExpressionMenuItem` `eligible`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneTarget {
    pub guild_id: Snowflake,
    pub name: String,
    pub slots_full: bool,
}

/// Official `Guild.maxEmojis` fallback (`MAX_GUILD_EMOJIS`), used because the server limit config is not loaded.
const MAX_GUILD_EMOJIS: usize = 500;

/// Clone targets of `emoji`: needs the source guild to allow cloning and the device switch; targets are the other
/// guilds with Manage Expressions, sorted by name. Unknown source guilds (metadata lookup) give none.
pub fn clone_targets(state: &fluxer_client_core::state::ClientState, emoji: &PartialEmoji, enabled: bool) -> Vec<CloneTarget> {
    let Some(id) = emoji.id.filter(|_| enabled) else { return Vec::new() };
    let Some(source) = state.emojis.iter().find(|(_, list)| list.iter().any(|e| e.id == id)).map(|(guild, _)| *guild) else {
        return Vec::new();
    };
    if !state.guilds.get(&source).is_some_and(|guild| guild.clone_emoji_allowed) {
        return Vec::new();
    }
    let mut targets: Vec<CloneTarget> = state
        .guilds
        .values()
        .filter(|guild| guild.id != source)
        .filter(|guild| state.guild_permissions(guild.id) & bits::MANAGE_EXPRESSIONS != 0)
        .map(|guild| CloneTarget {
            guild_id: guild.id,
            name: guild.name.clone(),
            slots_full: !guild.unlimited_emoji
                && state.emojis.get(&guild.id).is_some_and(|list| list.len() >= MAX_GUILD_EMOJIS),
        })
        .collect();
    targets.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    targets
}

/// Map key of an emoji: the custom emoji id, else the unicode emoji.
pub fn emoji_key(emoji: &PartialEmoji) -> String {
    emoji.id.map_or_else(|| emoji.name.clone(), |id| id.to_string())
}

impl ReactionsModal {
    pub fn list(&self) -> Option<&ReactorList> {
        self.lists.get(&emoji_key(&self.selected))
    }
}

impl ClientView {
    /// Opens the modal on `emoji` (`ModalCommands.push(<MessageReactionsModal openToReaction/>)`).
    #[inline(never)]
    pub(crate) fn open_reactions_modal(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        emoji: PartialEmoji,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let focus = cx.focus_handle();
        self.overlay = Overlay::ReactionsModal(ReactionsModal {
            channel_id,
            message_id,
            selected: emoji.clone(),
            lists: HashMap::new(),
            focus: focus.clone(),
            scroll: ScrollHandle::new(),
            menu: None,
            clone_menu: false,
        });
        window.focus(&focus, cx);
        self.load_reactors(emoji, cx);
        cx.notify();
    }

    /// Requests the next page of `emoji`'s reactors unless one is loading or the list is complete.
    #[inline(never)]
    pub(crate) fn load_reactors(&mut self, emoji: PartialEmoji, cx: &mut Context<Self>) {
        let Overlay::ReactionsModal(modal) = &mut self.overlay else { return };
        let (channel_id, message_id) = (modal.channel_id, modal.message_id);
        let key = emoji_key(&emoji);
        let list = modal.lists.entry(key.clone()).or_default();
        if list.loading || (list.loaded && !list.has_more) {
            return;
        }
        list.loading = true;
        let after = list.next_after.clone();
        let rx = self.backend.fetch_reaction_page(channel_id, message_id, emoji, PAGE_LIMIT, after.clone());
        cx.spawn(async move |this, cx| {
            let result = match rx.await {
                Ok(result) => result,
                Err(err) => Err(err.to_string()),
            };
            let _ = this.update(cx, |view, cx| view.finish_reactors(channel_id, message_id, key, after, result, cx));
        })
        .detach();
    }

    #[inline(never)]
    fn finish_reactors(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        key: String,
        after: Option<String>,
        result: Result<ReactionUsersPage, String>,
        cx: &mut Context<Self>,
    ) {
        let Overlay::ReactionsModal(modal) = &mut self.overlay else { return };
        if modal.channel_id != channel_id || modal.message_id != message_id {
            return;
        }
        let Some(list) = modal.lists.get_mut(&key) else { return };
        list.loading = false;
        list.loaded = true;
        match result {
            Ok(page) => {
                if after.is_none() {
                    list.users.clear();
                }
                for user in page.items {
                    if !list.users.iter().any(|u| u.id == user.id) {
                        list.users.push(user);
                    }
                }
                list.has_more = page.has_more;
                list.next_after = page.next_after;
            }
            // Like the official hook, a failed page is swallowed (the list keeps what it has).
            Err(_) => list.has_more = false,
        }
        cx.notify();
    }

    /// Filter click: show `emoji`'s reactors, loading them the first time.
    #[inline(never)]
    pub(crate) fn select_reactions_emoji(&mut self, emoji: PartialEmoji, cx: &mut Context<Self>) {
        let Overlay::ReactionsModal(modal) = &mut self.overlay else { return };
        modal.selected = emoji.clone();
        modal.scroll.scroll_to_item(0);
        self.load_reactors(emoji, cx);
        cx.notify();
    }

    /// After a wheel scroll in the list: past 80% of the content loads the next page
    /// (`MessageReactionsContent.tsx` `handleScroll`).
    #[inline(never)]
    fn reactors_scrolled(&mut self, cx: &mut Context<Self>) {
        let Overlay::ReactionsModal(modal) = &self.overlay else { return };
        let top = -f32::from(modal.scroll.offset().y);
        let viewport = f32::from(modal.scroll.bounds().size.height);
        let total = f32::from(modal.scroll.max_offset().y) + viewport;
        if total > 0. && (top + viewport) / total > 0.8 {
            let emoji = modal.selected.clone();
            self.load_reactors(emoji, cx);
        }
    }

    /// Decides the filter menu items of `emoji` from the live state and settings.
    fn filter_menu_context(&self, channel_id: Snowflake, emoji: &PartialEmoji) -> FilterMenuContext {
        let state = self.backend.state();
        let favorite = crate::ui::emoji_picker::sections::favorite_key_for_emoji(&state, emoji).map(|key| {
            fluxer_client_core::rest::UserSettingsPatch::is_emoji_favorite(&state.user_settings.raw, &key)
        });
        FilterMenuContext {
            can_manage: state.channel_permissions(channel_id) & bits::MANAGE_MESSAGES != 0,
            favorite,
            clone: !clone_targets(&state, emoji, self.prefs.data.expression_clone_shortcuts).is_empty(),
            has_url: resolve_emoji_url(self.backend.media(), self.backend.static_cdn.as_deref(), emoji).is_some(),
        }
    }

    /// Right-click on a filter: opens its context menu unless it would be empty.
    #[inline(never)]
    fn open_filter_menu(&mut self, anchor: Point<Pixels>, emoji: PartialEmoji, cx: &mut Context<Self>) {
        let Overlay::ReactionsModal(modal) = &self.overlay else { return };
        let ctx = self.filter_menu_context(modal.channel_id, &emoji);
        if filter_menu_items(&emoji, ctx).is_empty() {
            return;
        }
        if let Overlay::ReactionsModal(modal) = &mut self.overlay {
            modal.menu = Some((anchor, emoji));
            modal.clone_menu = false;
        }
        cx.notify();
    }

    #[inline(never)]
    fn run_filter_menu_item(&mut self, item: FilterMenuItem, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::ReactionsModal(modal) = &mut self.overlay else { return };
        if item == FilterMenuItem::CloneEmoji {
            modal.clone_menu = true;
            cx.notify();
            return;
        }
        let Some((_, emoji)) = modal.menu.take() else { return };
        modal.clone_menu = false;
        let (channel_id, message_id) = (modal.channel_id, modal.message_id);
        match item {
            FilterMenuItem::ToggleFavorite(_) => {
                let key = {
                    let state = self.backend.state();
                    crate::ui::emoji_picker::sections::favorite_key_for_emoji(&state, &emoji)
                };
                if let Some(key) = key {
                    self.backend.update_synced_preferences(move |raw| {
                        fluxer_client_core::rest::UserSettingsPatch::toggle_emoji_favorite(raw, &key)
                    });
                }
            }
            FilterMenuItem::CopyEmojiId => {
                if let Some(id) = emoji.id {
                    cx.write_to_clipboard(ClipboardItem::new_string(id.to_string()));
                }
            }
            FilterMenuItem::CopyEmojiUrl => {
                if let Some(url) = resolve_emoji_url(self.backend.media(), self.backend.static_cdn.as_deref(), &emoji) {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    self.show_toast(l10n::tr("Link copied to clipboard"), cx);
                }
            }
            FilterMenuItem::OpenEmojiInBrowser => {
                if let Some(url) = resolve_emoji_url(self.backend.media(), self.backend.static_cdn.as_deref(), &emoji) {
                    self.open_external_url(&url, window, cx);
                }
            }
            FilterMenuItem::ReverseImageSearch => {
                if let Some(image_url) = resolve_emoji_url(self.backend.media(), self.backend.static_cdn.as_deref(), &emoji) {
                    let provider = crate::ui::settings::advanced_modals::active_reverse_image_provider_id(&self.prefs);
                    if let Some(url) = crate::ui::message_actions::build_reverse_image_search_url(provider, &image_url) {
                        self.open_external_url(&url, window, cx);
                    }
                }
            }
            FilterMenuItem::CloneEmoji => {}
            FilterMenuItem::RemoveReaction => self.backend.remove_reaction_emoji(channel_id, message_id, emoji),
        }
        cx.notify();
    }

    /// `Clone emoji to...` target picked: `POST /guilds/{target}/emojis/clone`.
    #[inline(never)]
    fn clone_filter_emoji(&mut self, target: Snowflake, target_name: String, cx: &mut Context<Self>) {
        let Overlay::ReactionsModal(modal) = &mut self.overlay else { return };
        let Some((_, emoji)) = modal.menu.take() else { return };
        modal.clone_menu = false;
        if let Some(id) = emoji.id {
            self.backend.clone_guild_emoji(target, id, emoji.name.clone(), target_name);
        }
        cx.notify();
    }

    /// Reactor row X: your own reaction, or another user's with Manage Messages.
    #[inline(never)]
    fn remove_reactor(&mut self, user_id: Snowflake, cx: &mut Context<Self>) {
        let Overlay::ReactionsModal(modal) = &mut self.overlay else { return };
        let (channel_id, message_id, emoji) = (modal.channel_id, modal.message_id, modal.selected.clone());
        if let Some(list) = modal.lists.get_mut(&emoji_key(&emoji)) {
            list.users.retain(|u| u.id != user_id);
        }
        if self.backend.state().current_user_id() == Some(user_id) {
            self.backend.toggle_reaction(channel_id, message_id, emoji);
        } else {
            self.backend.remove_user_reaction(channel_id, message_id, emoji, user_id);
        }
        cx.notify();
    }
}

/// Converts a unicode emoji string to hyphen-separated hex codepoints (`EmojiCodepointUtils.ts`).
pub fn unicode_emoji_codepoints(emoji: &str) -> String {
    const EYE_IN_SPEECH_BUBBLE: &str = "\u{1F441}\u{200D}\u{1F5E8}";
    let without_fe0f: String = emoji.chars().filter(|&c| c != '\u{FE0F}').collect();
    let keeps_fe0f = emoji.contains('\u{200D}') && without_fe0f != EYE_IN_SPEECH_BUBBLE;
    let processed = if keeps_fe0f { emoji } else { without_fe0f.as_str() };
    processed.chars().map(|c| format!("{:x}", c as u32)).collect::<Vec<_>>().join("-")
}

/// Default CDN base used when an instance omits `static_cdn` (official Twemoji SVGs).
pub const DEFAULT_STATIC_CDN: &str = "https://fluxerstatic.com";

/// Official Twemoji SVG URL on the instance `static_cdn` (`EmojiUtils.ts`).
pub fn unicode_emoji_url(static_cdn: &str, unicode: &str) -> Option<String> {
    let cp = unicode_emoji_codepoints(unicode);
    if cp.is_empty() {
        return None;
    }
    Some(format!("{}/emoji/{cp}.svg?v=2", static_cdn.trim_end_matches('/')))
}

/// Renders a Unicode emoji via Twemoji SVG (`{static_cdn}/emoji/{cp}.svg?v=2`)
/// with a plain-text fallback when offline or if the SVG fails to load.
pub fn render_unicode_emoji(
    id: impl Into<gpui_kit::ElementId>,
    unicode: &str,
    static_cdn: Option<&str>,
    size: f32,
) -> AnyElement {
    let fallback_text: SharedString = unicode.to_owned().into();
    let cdn = static_cdn.filter(|s| !s.trim().is_empty()).unwrap_or(DEFAULT_STATIC_CDN);
    if let Some(url) = unicode_emoji_url(cdn, unicode) {
        let fb_font = (size * 0.85).max(12.0);
        img(SharedString::from(url))
            .id(id)
            .size(px(size))
            .object_fit(ObjectFit::Contain)
            .with_fallback(move || {
                div()
                    .size(px(size))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(fb_font))
                    .child(fallback_text.clone())
                    .into_any_element()
            })
            .into_any_element()
    } else {
        div()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px((size * 0.85).max(12.0)))
            .child(fallback_text)
            .into_any_element()
    }
}

fn resolve_emoji_url(media: Option<&str>, static_cdn: Option<&str>, emoji: &PartialEmoji) -> Option<String> {
    if emoji.id.is_some() {
        media.and_then(|m| emoji_full_url(m, emoji))
    } else {
        static_cdn.and_then(|cdn| unicode_emoji_url(cdn, &emoji.name))
    }
}

/// Full-size URL of a custom emoji (`AvatarUtils.getEmojiURL`).
fn emoji_full_url(media: &str, emoji: &PartialEmoji) -> Option<String> {
    let id = emoji.id?;
    let suffix = if emoji.animated { "?animated=true" } else { "" };
    Some(format!("{}/emojis/{id}.webp{suffix}", media.trim_end_matches('/')))
}

/// The filter context menu (`ContextMenu` popup) at the pointer. With `clone_targets` it lists the guilds of
/// `Clone emoji to...` instead of the items.
#[inline(never)]
fn render_filter_menu(
    anchor: Point<Pixels>,
    items: &[FilterMenuItem],
    clone_targets: Option<&[CloneTarget]>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let hover_bg = theme.hover_bg;
    let row = |id: String, label: String, hint: Option<String>, icon: Option<AppIcon>, color, disabled: bool| {
        let selector = id.clone();
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector.clone())
            .role(Role::Button)
            .min_h(px(32.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .when(!disabled, |d| d.cursor_pointer().hover(move |s| s.bg(hover_bg)))
            .when(disabled, |d| d.opacity(0.5))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .text_size(px(13.))
            .line_height(px(18.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color)
            .child(div().flex_1().min_w_0().child(label))
            .children(hint.map(|hint| div().flex_none().text_size(px(12.)).text_color(theme.muted_foreground).child(hint)))
            .children(icon.map(|icon| div().size(px(18.)).flex_none().child(Icon::new(icon).with_size(px(18.)).text_color(color))))
    };
    let mut col = div().flex().flex_col().p(px(6.));
    if let Some(targets) = clone_targets {
        for target in targets {
            let (guild_id, name, slots_full) = (target.guild_id, target.name.clone(), target.slots_full);
            let item = row(
                format!("reactions-menu-clone-{guild_id}"),
                target.name.clone(),
                slots_full.then(|| l10n::tr("Emoji slots full")),
                None,
                theme.foreground,
                slots_full,
            );
            col = col.child(if slots_full {
                item.into_any_element()
            } else {
                item.on_click(cx.listener(move |this, _, _, cx| this.clone_filter_emoji(guild_id, name.clone(), cx)))
                    .into_any_element()
            });
        }
    } else {
        let mut previous_group = None;
        for item in items.iter().copied() {
            if previous_group.is_some_and(|group| group != item.group()) {
                col = col.child(div().mx(px(4.)).my(px(4.)).h(px(1.)).bg(theme.border));
            }
            previous_group = Some(item.group());
            let (label, icon, danger) = match item {
                FilterMenuItem::ToggleFavorite(true) => (l10n::tr("Unfavorite emoji"), AppIcon::Star, false),
                FilterMenuItem::ToggleFavorite(false) => (l10n::tr("Favorite emoji"), AppIcon::Star, false),
                FilterMenuItem::CopyEmojiId => (l10n::tr("Copy Emoji ID"), AppIcon::Copy, false),
                FilterMenuItem::CloneEmoji => (l10n::tr("Clone emoji to..."), AppIcon::Copy, false),
                FilterMenuItem::CopyEmojiUrl => (l10n::tr("Copy emoji URL"), AppIcon::Copy, false),
                FilterMenuItem::OpenEmojiInBrowser | FilterMenuItem::ReverseImageSearch => (
                    l10n::tr(if item == FilterMenuItem::ReverseImageSearch {
                        "Reverse image search"
                    } else {
                        "Open emoji in browser"
                    }),
                    AppIcon::ArrowSquareOut,
                    false,
                ),
                FilterMenuItem::RemoveReaction => (l10n::tr("Remove reaction"), AppIcon::Trash, true),
            };
            let color = if danger { theme.danger } else { theme.foreground };
            col = col.child(
                row(format!("reactions-menu-{item:?}"), label, None, Some(icon), color, false)
                    .on_click(cx.listener(move |this, _, window, cx| this.run_filter_menu_item(item, window, cx))),
            );
        }
    }
    let panel = div()
        .id("reactions-filter-menu")
        .debug_selector(|| "reactions-filter-menu".to_owned())
        .w(px(208.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            if let Overlay::ReactionsModal(modal) = &mut this.overlay {
                modal.menu = None;
                modal.clone_menu = false;
            }
            cx.notify();
        }))
        .child(col);
    div()
        .absolute()
        .top_0()
        .left_0()
        .child(anchored().position(anchor).anchor(Anchor::TopLeft).child(panel))
        .into_any_element()
}

#[inline(never)]
fn filter_button(
    reaction: &Reaction,
    selected: bool,
    media: Option<&str>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let emoji = reaction.emoji.clone();
    let menu_emoji = emoji.clone();
    let key = emoji_key(&emoji);
    let glyph = match media.and_then(|m| reactions::emoji_url(m, &emoji)) {
        Some(url) => img(SharedString::from(url)).size(px(24.)).object_fit(ObjectFit::Contain).into_any_element(),
        None => div()
            .size(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(20.))
            .line_height(px(24.))
            .child(emoji.name.clone())
            .into_any_element(),
    };
    let tip_label = if emoji.id.is_some() {
        format!(":{}:", emoji.name)
    } else {
        emoji.name.clone()
    };
    let (hover_bg, brand) = (theme.hover_bg, theme.brand);
    div()
        .id(SharedString::from(format!("reactions-filter-{key}")))
        .debug_selector({
            let key = key.clone();
            move || format!("reactions-filter-{key}")
        })
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip_label.clone()).build(window, cx))
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.))
        .py(px(6.))
        .rounded(px(9.6))
        .cursor_pointer()
        .text_color(theme.foreground)
        .when(selected, |d| d.border_2().border_color(brand).bg(hover_bg))
        .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
        .child(glyph)
        .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(reaction.count.to_string()))
        .on_click(cx.listener(move |this, _, _, cx| this.select_reactions_emoji(emoji.clone(), cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_filter_menu(ev.position, menu_emoji.clone(), cx);
            }),
        )
        .flx("modal.reactions-modal.filter-button.click")
        .into_any_element()
}

#[inline(never)]
fn reactor_row(
    user: &User,
    first: bool,
    can_remove: bool,
    media: Option<&str>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let id = user.id;
    let name = user.display_name().to_owned();
    let tag = match user.discriminator.as_deref().filter(|d| !d.is_empty() && *d != "0") {
        Some(disc) => format!("{}#{disc}", user.username),
        None => user.username.clone(),
    };
    let avatar = render_avatar(
        AvatarSpec {
            user_id: id,
            avatar_url: media.and_then(|m| avatar_url(m, user)).map(SharedString::from),
            display_name: name.clone().into(),
            size: 24.,
            status: None,
            status_border_bg: None,
        },
        theme,
    );
    let remove = can_remove.then(|| {
        div()
            .id(SharedString::from(format!("reactions-remove-{}", id.0)))
            .debug_selector(move || format!("reactions-remove-{}", id.0))
            .ml(px(8.))
            .flex_none()
            .cursor_pointer()
            .text_color(theme.text_tertiary)
            .hover(|s| s.text_color(theme.foreground))
            .child(Icon::new(AppIcon::X).with_size(px(16.)))
            .on_click(cx.listener(move |this, _, _, cx| this.remove_reactor(id, cx)))
            .flx("modal.reactions-modal.reactor-row.remove-button.click")
    });
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.4))
        .min_h(px(44.))
        .px(px(13.6))
        .py(px(8.8))
        .when(!first, |d| d.border_t_1().border_color(theme.border))
        .child(div().flex_none().child(avatar))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(6.4))
                .child(
                    div()
                        .truncate()
                        .text_size(px(15.2))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(name),
                )
                .child(div().truncate().text_size(px(12.)).text_color(theme.muted_foreground).child(tag)),
        )
        .children(remove)
        .flx("modal.reactions-modal.reactor-row")
        .into_any_element()
}

/// `modals/MessageReactionsModal.tsx`: "Reactions" header, filter column, reactors list.
#[inline(never)]
pub fn render(view: &ClientView, modal: &ReactionsModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let (reaction_list, me, can_manage): (Vec<Reaction>, Option<Snowflake>, bool) = {
        let state = view.backend.state();
        let list = state
            .messages
            .message(modal.channel_id, modal.message_id)
            .map(|m| m.reactions.iter().filter(|r| r.count > 0).cloned().collect())
            .unwrap_or_default();
        (list, state.current_user_id(), state.channel_permissions(modal.channel_id) & bits::MANAGE_MESSAGES != 0)
    };
    let media = view.backend.media();
    let selected_key = emoji_key(&modal.selected);

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(16.))
        .flex_none()
        .child(
            div()
                .debug_selector(|| "reactions-modal-title".to_owned())
                .text_size(px(18.))
                .line_height(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(l10n::tr("Reactions")),
        )
        .child(
            div()
                .id("reactions-modal-close")
                .debug_selector(|| "reactions-modal-close".to_owned())
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(theme.text_tertiary)
                .hover(|s| s.text_color(theme.foreground))
                .child(Icon::new(AppIcon::X).with_size(px(20.)))
                .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
        );

    let mut filters = div()
        .id("reactions-filters")
        .flex()
        .flex_col()
        .gap(px(4.))
        .p(px(5.6))
        .size_full()
        .overflow_y_scroll();
    for reaction in &reaction_list {
        filters = filters.child(filter_button(reaction, emoji_key(&reaction.emoji) == selected_key, media, theme, cx));
    }
    let sidebar =
        div().w(px(SIDEBAR_WIDTH)).h_full().flex_none().bg(theme.background_secondary).child(filters);

    let selected_list = modal.list();
    let mut list = div()
        .id("reactions-reactors")
        .track_scroll(&modal.scroll)
        .on_scroll(cx.listener(|_, _, _, cx| {
            // The wheel handler runs before the offset moves: check once the scroll has been applied.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(60)).await;
                let _ = this.update(cx, |view, cx| view.reactors_scrolled(cx));
            })
            .detach();
        }))
        .size_full()
        .overflow_y_scroll();
    match selected_list {
        Some(l) if !l.users.is_empty() => {
            for (ix, user) in l.users.iter().enumerate() {
                let can_remove = can_manage || me == Some(user.id);
                list = list.child(reactor_row(user, ix == 0, can_remove, media, theme, cx));
            }
        }
        // Official loading state is a screen-reader-only label; an empty reaction renders nothing.
        _ => {}
    }
    let list_panel = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .p(px(4.))
        .child(
            div()
                .size_full()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .py(px(3.2))
                .child(list),
        );

    let content = div()
        .id("reactions-modal")
        .key_context(CONTEXT)
        .track_focus(&modal.focus)
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(header)
        .child(div().flex_1().min_h_0().flex().flex_row().child(sidebar).child(list_panel))
        .children(modal.menu.as_ref().map(|(anchor, emoji)| {
            let ctx = view.filter_menu_context(modal.channel_id, emoji);
            let targets = modal
                .clone_menu
                .then(|| clone_targets(&view.backend.state(), emoji, view.prefs.data.expression_clone_shortcuts));
            render_filter_menu(*anchor, &filter_menu_items(emoji, ctx), targets.as_deref(), theme, cx)
        }))
        .flx("modal.reactions-modal");

    let view = cx.weak_entity();
    overlay::modal_centered_box(content, MODAL_WIDTH, MODAL_HEIGHT, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom() -> PartialEmoji {
        PartialEmoji { id: Some(Snowflake(7)), name: "blob".to_owned(), animated: false }
    }

    fn unicode() -> PartialEmoji {
        PartialEmoji { id: None, name: "😀".to_owned(), animated: false }
    }

    #[test]
    fn menu_items_follow_the_official_expression_menu_order() {
        let ctx = FilterMenuContext { can_manage: true, favorite: Some(false), clone: true, has_url: true };
        assert_eq!(
            filter_menu_items(&custom(), ctx),
            [
                FilterMenuItem::ToggleFavorite(false),
                FilterMenuItem::CopyEmojiId,
                FilterMenuItem::CloneEmoji,
                FilterMenuItem::CopyEmojiUrl,
                FilterMenuItem::OpenEmojiInBrowser,
                FilterMenuItem::ReverseImageSearch,
                FilterMenuItem::RemoveReaction,
            ]
        );
        let no_guild = FilterMenuContext { can_manage: false, favorite: None, clone: false, has_url: true };
        assert_eq!(
            filter_menu_items(&custom(), no_guild),
            [
                FilterMenuItem::CopyEmojiId,
                FilterMenuItem::CopyEmojiUrl,
                FilterMenuItem::OpenEmojiInBrowser,
                FilterMenuItem::ReverseImageSearch,
            ]
        );
    }

    #[test]
    fn unicode_emoji_gets_favorite_without_manage_messages_and_nothing_without_both() {
        let favorite = FilterMenuContext { can_manage: false, favorite: Some(true), clone: true, has_url: false };
        assert_eq!(filter_menu_items(&unicode(), favorite), [FilterMenuItem::ToggleFavorite(true)]);
        assert!(filter_menu_items(&unicode(), FilterMenuContext::default()).is_empty());
    }

    #[test]
    fn unicode_emoji_codepoints_and_url_match_official() {
        assert_eq!(unicode_emoji_codepoints("❤️"), "2764");
        assert_eq!(unicode_emoji_codepoints("\u{1F441}\u{FE0F}\u{200D}\u{1F5E8}\u{FE0F}"), "1f441-200d-1f5e8");
        assert_eq!(unicode_emoji_codepoints("👩\u{200D}\u{2764}\u{FE0F}\u{200D}👩"), "1f469-200d-2764-fe0f-200d-1f469");
        assert_eq!(
            unicode_emoji_url("https://static.example/", "❤️").as_deref(),
            Some("https://static.example/emoji/2764.svg?v=2")
        );
        assert_eq!(unicode_emoji_url("https://static.example", ""), None);
        let ctx = FilterMenuContext { can_manage: false, favorite: Some(false), clone: false, has_url: true };
        assert_eq!(
            filter_menu_items(&unicode(), ctx),
            [
                FilterMenuItem::ToggleFavorite(false),
                FilterMenuItem::CopyEmojiUrl,
                FilterMenuItem::OpenEmojiInBrowser,
                FilterMenuItem::ReverseImageSearch,
            ]
        );
    }

    #[test]
    fn emoji_url_marks_animated_emoji() {
        let mut emoji = custom();
        assert_eq!(emoji_full_url("https://m.example/", &emoji).as_deref(), Some("https://m.example/emojis/7.webp"));
        emoji.animated = true;
        assert_eq!(emoji_full_url("https://m.example", &emoji).as_deref(), Some("https://m.example/emojis/7.webp?animated=true"));
        assert_eq!(emoji_full_url("https://m.example", &unicode()), None);
    }
}
