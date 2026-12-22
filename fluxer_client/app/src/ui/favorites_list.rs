//! Favorites sidebar (`FavoritesGuildHeader.tsx`, `FavoritesChannelListContent.tsx`,
//! `FavoritesWelcomeSection.tsx`). The list comes from the synced `FavoritesState`
//! (preferences group 40); it is grouped by category like the official app, and the
//! guild of a row is only shown by the row icon.
//!
//! TODO(backlog): drag reorder and the server `@favorites` route are not implemented yet.

use std::collections::HashSet;

use fluxer_client_core::rest::{FavoriteChannel, FavoritesList, UserSettingsPatch};
use fluxer_client_core::state::{ClientState, Snowflake};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, Entity, Focusable as _, FontWeight, MouseButton, ObjectFit, Role, StyledImage as _,
    Subscription, Window, div, img, prelude::*, px,
};

use super::avatar::{AvatarSpec, render_avatar, render_group_dm_avatar};
use super::badge;
use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::overlay::{ModalSize, Overlay, modal_sized};
use crate::ui::l10n;
use crate::ui::sidebar_menus::{SidebarMenuKind, open_category_context_menu, open_context_menu};
use crate::view_model::{ChannelIcon, ChannelItem, GuildItem, channel_item};

pub enum FavoriteNameKind {
    ChannelNickname(Snowflake),
    CreateCategory,
    RenameCategory(String),
}

pub struct FavoriteNameModal {
    pub kind: FavoriteNameKind,
    pub input: Entity<InputState>,
    pub _sub: Subscription,
}

impl ClientView {
    pub(crate) fn open_favorite_name_modal(
        &mut self,
        kind: FavoriteNameKind,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = match &kind {
            FavoriteNameKind::ChannelNickname(_) => l10n::tr("Enter a nickname"),
            FavoriteNameKind::CreateCategory | FavoriteNameKind::RenameCategory(_) => l10n::tr("Category name"),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(initial));
        let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.submit_favorite_name_modal(window, cx);
            }
        });
        let focus = input.read(cx).focus_handle(cx);
        self.overlay = Overlay::FavoriteName(FavoriteNameModal { kind, input, _sub: sub });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn submit_favorite_name_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::FavoriteName(modal) = &self.overlay else { return };
        let value = modal.input.read(cx).value().to_string();
        let trimmed = value.trim().to_owned();
        match &modal.kind {
            FavoriteNameKind::ChannelNickname(channel_id) => {
                let id = *channel_id;
                let nick = (!trimmed.is_empty()).then_some(trimmed.as_str());
                self.set_favorite_channel_nickname(id, nick, cx);
                self.close_overlay(window, cx);
            }
            FavoriteNameKind::CreateCategory => {
                if trimmed.is_empty() {
                    return;
                }
                self.create_favorite_category(&trimmed, cx);
                self.close_overlay(window, cx);
            }
            FavoriteNameKind::RenameCategory(category_id) => {
                if trimmed.is_empty() {
                    return;
                }
                let id = category_id.clone();
                self.rename_favorite_category(&id, &trimmed, cx);
                self.close_overlay(window, cx);
            }
        }
    }
}

#[inline(never)]
pub(crate) fn render_name_modal(
    modal: &FavoriteNameModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let (title, ok_label) = match &modal.kind {
        FavoriteNameKind::ChannelNickname(_) => (l10n::tr("Change nickname"), l10n::tr("Save")),
        FavoriteNameKind::CreateCategory => (l10n::tr("Create category"), l10n::tr("Create")),
        FavoriteNameKind::RenameCategory(_) => (l10n::tr("Rename category"), l10n::tr("Save")),
    };
    let body = div()
        .w_full()
        .p(px(20.))
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(
            div()
                .text_size(px(18.))
                .line_height(px(24.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(title),
        )
        .child(Input::new(&modal.input).w_full())
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("favorite-name-cancel")
                        .label(l10n::tr("Cancel"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                )
                .child(
                    Button::new("favorite-name-submit")
                        .primary()
                        .label(ok_label)
                        .on_click(cx.listener(|this, _, window, cx| this.submit_favorite_name_modal(window, cx))),
                ),
        );
    let handle = cx.entity().downgrade();
    let dismiss = move |window: &mut Window, cx: &mut gpui_kit::App| {
        let _ = handle.update(cx, |this, cx| this.close_overlay(window, cx));
    };
    modal_sized(body.id("favorite-name-modal"), ModalSize::Small, theme, dismiss)
}

pub struct AddFavoriteChannelModal {
    pub category_id: Option<String>,
    pub selected_guild_id: Option<Snowflake>,
    pub hide_muted: bool,
    pub guild_menu_open: bool,
    pub search: Entity<InputState>,
    pub _sub: Subscription,
}

impl ClientView {
    pub(crate) fn open_add_favorite_channel_modal(
        &mut self,
        category_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected_guild_id = self.guilds.first().map(|g| g.id);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Search channels")));
        let sub = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let focus = search.read(cx).focus_handle(cx);
        self.overlay = Overlay::AddFavoriteChannel(AddFavoriteChannelModal {
            category_id,
            selected_guild_id,
            hide_muted: false,
            guild_menu_open: false,
            search,
            _sub: sub,
        });
        window.focus(&focus, cx);
        cx.notify();
    }
}

fn add_channel_prefix(kind: fluxer_client_core::state::ChannelKind) -> &'static str {
    use fluxer_client_core::state::ChannelKind as K;
    match kind {
        K::GuildAnnouncement => "📢 ",
        K::GuildVoice => "🔊 ",
        K::GuildLink => "🔗 ",
        _ => "# ",
    }
}

#[inline(never)]
pub(crate) fn render_add_channel_modal(
    view: &ClientView,
    modal: &AddFavoriteChannelModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let query = modal.search.read(cx).value().trim().to_lowercase();
    let selected_guild = modal.selected_guild_id;
    let selected_guild_name = selected_guild
        .and_then(|gid| view.guilds.iter().find(|g| g.id == gid))
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| l10n::tr("Choose a community"));
    let target_category = modal.category_id.clone();

    let rows: Vec<(Option<String>, Snowflake, String, &'static str, bool)> = {
        let state = view.backend.state();
        let now_ms = i64::try_from(crate::accounts::now_ms()).unwrap_or(i64::MAX);
        let fav_list = UserSettingsPatch::favorites_list(&state.user_settings.raw);
        let mut out: Vec<(Option<String>, i32, Snowflake, String, &'static str, bool)> = Vec::new();
        if let Some(guild_id) = selected_guild {
            for ch in state.channels.values() {
                if ch.guild_id != Some(guild_id) {
                    continue;
                }
                if !crate::view_model::opens_message_pane(ch.kind) {
                    continue;
                }
                if !state.can_view_channel(ch.id) {
                    continue;
                }
                if modal.hide_muted && channel_or_category_muted(&state, ch, now_ms) {
                    continue;
                }
                let name = ch.name.clone().unwrap_or_default();
                if !query.is_empty() && !name.to_lowercase().contains(&query) {
                    continue;
                }
                let cat_name = ch
                    .parent_id
                    .and_then(|pid| state.channels.get(&pid))
                    .and_then(|cat| cat.name.clone());
                let key = ch.id.to_string();
                let is_fav = fav_list.channels.iter().any(|f| f.channel_id == key);
                out.push((cat_name, ch.position, ch.id, name, add_channel_prefix(ch.kind), is_fav));
            }
        }
        out.sort_by(|a, b| match (&a.0, &b.0) {
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(x), Some(y)) => x
                .to_lowercase()
                .cmp(&y.to_lowercase())
                .then_with(|| x.cmp(y))
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.0.cmp(&b.2.0)),
            (None, None) => a.1.cmp(&b.1).then_with(|| a.2.0.cmp(&b.2.0)),
        });
        out.into_iter()
            .map(|(cat, _, id, name, prefix, is_fav)| (cat, id, name, prefix, is_fav))
            .collect()
    };

    let mut list_items = div().flex().flex_col().gap(px(2.)).w_full();
    if rows.is_empty() {
        list_items = list_items.child(
            div()
                .py(px(24.))
                .text_center()
                .text_size(px(14.))
                .text_color(theme.muted_foreground)
                .child(l10n::tr("No channels available")),
        );
    } else {
        let mut prev_cat: Option<Option<String>> = None;
        for (cat_name, ch_id, ch_name, prefix, is_fav) in rows {
            if prev_cat.as_ref() != Some(&cat_name) {
                let header = cat_name.clone().unwrap_or_else(|| l10n::tr("Uncategorized"));
                list_items = list_items.child(
                    div()
                        .pt(px(8.))
                        .pb(px(4.))
                        .px(px(4.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(header),
                );
                prev_cat = Some(cat_name);
            }
            let cat_for_add = target_category.clone();
            let btn_id = format!("add-favorite-channel-btn-{}", ch_id.0);
            let btn_sel = btn_id.clone();
            let mut btn = Button::new(gpui_kit::SharedString::from(btn_id))
                .small()
                .label(l10n::tr(if is_fav { "Remove" } else { "Add" }));
            if !is_fav {
                btn = btn.primary();
            }
            btn = btn.on_click(cx.listener(move |this, _, _, cx| {
                if is_fav {
                    this.remove_favorite_channel(ch_id, cx);
                } else {
                    this.add_favorite_channel(ch_id, cat_for_add.as_deref(), cx);
                }
            }));
            list_items = list_items.child(
                div()
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .hover(|s| s.bg(theme.hover_bg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.))
                            .text_color(theme.foreground)
                            .child(format!("{prefix}{ch_name}")),
                    )
                    .child(div().flex_none().debug_selector(move || btn_sel.clone()).child(btn)),
            );
        }
    }

    let guild_dropdown = modal.guild_menu_open.then(|| {
        div()
            .id("add-fav-guild-dropdown")
            .w_full()
            .max_h(px(180.))
            .overflow_y_scroll()
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background_secondary)
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(view.guilds.iter().map(|g| {
                let gid = g.id;
                let active = selected_guild == Some(gid);
                Button::new(("add-fav-guild-opt", gid.0))
                    .ghost()
                    .small()
                    .w_full()
                    .justify_start()
                    .when(active, |b| b.primary())
                    .label(g.name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Overlay::AddFavoriteChannel(m) = &mut this.overlay {
                            m.selected_guild_id = Some(gid);
                            m.guild_menu_open = false;
                        }
                        cx.notify();
                    }))
            }))
    });

    let body = div()
        .id("add-favorite-channel-modal")
        .debug_selector(|| "add-favorite-channel-modal".to_owned())
        .w_full()
        .p(px(20.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(18.))
                        .line_height(px(24.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(l10n::tr("Add favorite channels")),
                )
                .child(
                    Button::new("add-fav-close")
                        .ghost()
                        .small()
                        .label(l10n::tr("Close"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                ),
        )
        .child(Input::new(&modal.search).w_full())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("Select a community")),
                )
                .child(
                    Button::new("add-fav-guild-select")
                        .w_full()
                        .justify_start()
                        .label(selected_guild_name)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Overlay::AddFavoriteChannel(m) = &mut this.overlay {
                                m.guild_menu_open = !m.guild_menu_open;
                            }
                            cx.notify();
                        })),
                )
                .children(guild_dropdown),
        )
        .child(
            div()
                .id("add-fav-hide-muted")
                .debug_selector(|| "add-fav-hide-muted".to_owned())
                .role(Role::Button)
                .aria_label(l10n::tr("Hide muted channels"))
                .px(px(4.))
                .py(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .text_size(px(14.))
                .text_color(theme.foreground)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Overlay::AddFavoriteChannel(m) = &mut this.overlay {
                        m.hide_muted = !m.hide_muted;
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .size(px(16.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme.border)
                        .when(modal.hide_muted, |d| d.bg(theme.brand))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .child(if modal.hide_muted { "✓" } else { "" }),
                )
                .child(l10n::tr("Hide muted channels")),
        )
        .child(
            div()
                .id("add-fav-channel-scroll")
                .w_full()
                .h(px(300.))
                .overflow_y_scroll()
                .child(list_items),
        );

    let handle = cx.entity().downgrade();
    let dismiss = move |window: &mut Window, cx: &mut gpui_kit::App| {
        let _ = handle.update(cx, |this, cx| this.close_overlay(window, cx));
    };
    modal_sized(body, ModalSize::Small, theme, dismiss)
}

/// One favorite channel that still exists.
pub(crate) struct FavoriteRow {
    pub item: ChannelItem,
    pub guild_id: Option<Snowflake>,
    /// `nickname` > channel name.
    pub name: String,
}

pub(crate) struct FavoriteGroup {
    /// `None` = uncategorized (listed first, without a header).
    pub category: Option<(String, String)>,
    pub collapsed: bool,
    pub rows: Vec<FavoriteRow>,
}

#[derive(Default)]
pub(crate) struct FavoritesView {
    pub groups: Vec<FavoriteGroup>,
}

impl FavoritesView {
    pub fn is_empty(&self) -> bool {
        self.groups.iter().all(|g| g.category.is_none() && g.rows.is_empty())
    }
}

/// `isCategoryOrChannelMuted`: the channel itself or its parent category is muted.
fn channel_or_category_muted(state: &ClientState, channel: &fluxer_client_core::state::Channel, now_ms: i64) -> bool {
    let Some(guild) = channel.guild_id else { return false };
    state.is_channel_muted(Some(guild), channel.id, now_ms)
        || channel.parent_id.is_some_and(|p| state.is_channel_muted(Some(guild), p, now_ms))
}

/// Channels that exist and are not hidden by `Hide muted channels`, in `position` order
/// (`Favorites.getFirstAccessibleChannel`).
pub(crate) fn accessible_channels(state: &ClientState, list: &FavoritesList, now_ms: i64) -> Vec<Snowflake> {
    list.channels
        .iter()
        .filter_map(|fav| {
            let id = Snowflake::parse(&fav.channel_id)?;
            let channel = state.channels.get(&id)?;
            let hidden = list.hide_muted_channels && channel_or_category_muted(state, channel, now_ms);
            (!hidden && crate::view_model::opens_message_pane(channel.kind) && state.can_view_channel(id)).then_some(id)
        })
        .collect()
}

pub(crate) fn is_channel_favorite_id(state: &ClientState, channel_id: Snowflake) -> bool {
    UserSettingsPatch::is_channel_favorite(&state.user_settings.raw, &channel_id.to_string())
}

/// Builds the grouped rows. Favorites of deleted channels are skipped (official `if (!channel) continue`).
pub(crate) fn build_view(
    state: &ClientState,
    media: Option<&str>,
    now_ms: i64,
    collapsed_override: Option<&HashSet<String>>,
) -> FavoritesView {
    let list = UserSettingsPatch::favorites_list(&state.user_settings.raw);
    let collapsed = |id: &str| match collapsed_override {
        Some(set) => set.contains(id),
        None => list.collapsed_category_ids.iter().any(|c| c == id),
    };
    let row_of = |fav: &FavoriteChannel| -> Option<FavoriteRow> {
        let id = Snowflake::parse(&fav.channel_id)?;
        let channel = state.channels.get(&id)?;
        if list.hide_muted_channels && channel_or_category_muted(state, channel, now_ms) {
            return None;
        }
        let item = channel_item(state, channel, false, now_ms, media);
        let name = fav.nickname.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| item.name.to_string());
        Some(FavoriteRow { item, guild_id: channel.guild_id, name })
    };
    let mut groups = vec![FavoriteGroup {
        category: None,
        collapsed: false,
        rows: list.channels.iter().filter(|f| f.parent_id.is_none()).filter_map(row_of).collect(),
    }];
    for category in &list.categories {
        groups.push(FavoriteGroup {
            category: Some((category.id.clone(), category.name.clone())),
            collapsed: collapsed(&category.id),
            rows: list
                .channels
                .iter()
                .filter(|f| f.parent_id.as_deref() == Some(category.id.as_str()))
                .filter_map(row_of)
                .collect(),
        });
    }
    FavoritesView { groups }
}

/// Sidebar header: star, "Favorites" and a caret (`FavoritesGuildHeader`, 56px).
#[inline(never)]
fn render_header(theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    div()
        .id("favorites-header")
        .role(Role::Button)
        .aria_label(l10n::tr("Open favorites menu"))
        .h(px(theme.sizes.header_height))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_1()
        .px_4()
        .border_b_1()
        .border_color(theme.user_area_divider)
        .rounded_tl(px(14.))
        .cursor_pointer()
        .hover(|s| s.bg(theme.hover_bg))
        .flx("app.favorites-guild-header.div")
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.close_overlay(window, cx);
                open_context_menu(SidebarMenuKind::Favorites, this, ev, cx);
            }),
        )
        .on_click(cx.listener(|this, ev: &gpui_kit::ClickEvent, window, cx| {
            this.close_overlay(window, cx);
            let down = gpui_kit::MouseDownEvent {
                button: MouseButton::Left,
                position: ev.position(),
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            };
            open_context_menu(SidebarMenuKind::Favorites, this, &down, cx);
        }))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .flx("app.favorites-guild-header.header-icon-container")
                .child(
                    div()
                        .flex_none()
                        .size(px(20.))
                        .flx("app.favorites-guild-header.header-icon")
                        .child(Icon::new(AppIcon::Star).with_size(px(20.)).text_color(theme.foreground)),
                )
                .child(
                    div()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .flx_text("app.favorites-guild-header.span", l10n::tr("Favorites"))
                        .child(l10n::tr("Favorites")),
                ),
        )
        .child(
            div()
                .flex_none()
                .size(px(16.))
                .flx("app.favorites-guild-header.caret-down-icon")
                .child(Icon::new(AppIcon::CaretDown).with_size(px(16.)).text_color(theme.foreground)),
        )
        .into_any_element()
}

fn badge_icon(icon: ChannelIcon) -> AppIcon {
    match icon {
        ChannelIcon::Voice => AppIcon::VoiceChannel,
        ChannelIcon::Announcement => AppIcon::AnnouncementChannel,
        _ => AppIcon::Hash,
    }
}

/// 24px avatar (DM peer, group DM or the guild icon) with the channel-kind badge of non-DM rows.
#[inline(never)]
fn render_avatar_box(row: &FavoriteRow, guild: Option<&GuildItem>, selected: bool, theme: &Theme) -> AnyElement {
    let item = &row.item;
    let picture = if item.is_group_dm {
        render_group_dm_avatar(
            AvatarSpec {
                user_id: item.dm_user_id.unwrap_or(item.id),
                avatar_url: item.dm_avatar_url.clone(),
                display_name: item.name.clone(),
                size: 24.,
                status: None,
                status_border_bg: None,
            },
            theme,
        )
    } else if item.icon == ChannelIcon::Dm {
        render_avatar(
            AvatarSpec {
                user_id: item.dm_user_id.unwrap_or(item.id),
                avatar_url: item.dm_avatar_url.clone(),
                display_name: item.name.clone(),
                size: 24.,
                status: item.dm_status,
                status_border_bg: Some(theme.background_secondary),
            },
            theme,
        )
    } else if let Some(url) = guild.and_then(|g| g.icon_url.clone()) {
        img(url).size(px(24.)).rounded_full().object_fit(ObjectFit::Cover).into_any_element()
    } else {
        let initials = guild.map(|g| g.initials.clone()).unwrap_or_default();
        div()
            .size(px(24.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.guild_list_foreground)
            .text_size(px(10.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.foreground)
            .child(initials)
            .into_any_element()
    };
    let is_dm = item.icon == ChannelIcon::Dm;
    div()
        .relative()
        .flex_none()
        .size(px(24.))
        .flx("app.favorites-channel-list-content.favorite-channel-item.div--3")
        .child(picture)
        .when(!is_dm, |d| {
            d.child(
                div()
                    .absolute()
                    .bottom(px(-2.))
                    .right(px(-2.))
                    .size(px(14.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if selected && theme.background.l >= 0.5 { theme.brand } else { theme.background })
                    .child(Icon::new(badge_icon(item.icon)).with_size(px(12.)).text_color(if selected {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })),
            )
        })
        .into_any_element()
}

#[inline(never)]
fn render_row(
    view: &ClientView,
    row: &FavoriteRow,
    guild: Option<&GuildItem>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let id = row.item.id;
    let selected = view.selected_channel == Some(id);
    let unread = row.item.unread;
    let muted = row.item.muted;
    let fg = theme.foreground;
    let color = if selected || unread.unread { fg } else { theme.muted_foreground };
    div()
        .id(("favorite-row", id.0))
        .role(Role::Button)
        .aria_label(row.name.clone())
        .debug_selector(move || format!("favorite-row-{}", id.0))
        .relative()
        .flex_none()
        .mx(px(8.))
        .px(px(8.))
        .py(px(6.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .rounded(px(6.))
        .overflow_hidden()
        .cursor_pointer()
        .text_color(color)
        .when(selected, |d| d.bg(theme.accent))
        .when(!selected, |d| d.hover(|s| s.bg(theme.hover_bg).text_color(fg)))
        .when(muted, |d| d.opacity(0.5))
        .flx("app.favorites-channel-list-content.favorite-channel-item.generic-channel-item.click")
        .on_click(cx.listener(move |this, _, _, cx| this.select_favorite_channel(id, cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.close_overlay(window, cx);
                open_context_menu(SidebarMenuKind::FavoriteChannel(id), this, ev, cx);
            }),
        )
        .when(unread.unread && !selected && !muted, |d| {
            d.child(
                div()
                    .absolute()
                    .left(px(-8.))
                    .top(px(14.))
                    .w(px(4.))
                    .h(px(8.))
                    .rounded_r(px(4.))
                    .bg(fg)
                    .flx("app.favorites-channel-list-content.favorite-channel-item.div--2"),
            )
        })
        .child(render_avatar_box(row, guild, selected, theme))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .flx("app.favorites-channel-list-content.favorite-channel-item.span--2")
                .child(row.name.clone()),
        )
        .when(unread.mention_count > 0, |d| {
            d.child(div().flex_none().ml_auto().flx("app.favorites-channel-list-content.favorite-channel-item.mention-badge").child(badge(unread.mention_count, theme)))
        })
        .into_any_element()
}

#[inline(never)]
fn render_category(id: String, name: String, collapsed: bool, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let toggle_id = id.clone();
    let menu_id = id.clone();
    div()
        .id(SharedStringId::from(format!("favorite-category-{id}")))
        .role(Role::Button)
        .aria_label(name.clone())
        .flex_none()
        .mx(px(8.))
        .mt(px(4.))
        .px(px(8.))
        .py(px(6.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(theme.muted_foreground)
        .hover(|s| s.text_color(theme.foreground))
        .flx("app.favorites-channel-list-content.favorite-category-item.click")
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorites_category(&toggle_id, cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.close_overlay(window, cx);
                open_category_context_menu(menu_id.clone(), this, ev, cx);
            }),
        )
        .child(
            Icon::new(if collapsed { AppIcon::CaretRight } else { AppIcon::CaretDown })
                .with_size(px(12.))
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(14.))
                .line_height(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .into_any_element()
}

type SharedStringId = gpui_kit::SharedString;

/// The whole favorites sidebar: header + grouped channel list.
#[inline(never)]
pub(crate) fn render_sidebar(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let now_ms = i64::try_from(crate::accounts::now_ms()).unwrap_or(i64::MAX);
    let favorites = build_view(&view.backend.state(), view.backend.media(), now_ms, view.favorites_collapsed.as_ref());
    let mut list = div().flex().flex_col().w_full().pt(px(8.)).pb(px(8.)).gap(px(1.));
    if favorites.is_empty() {
        // Official: only a skeleton with `aria-label="Empty favorites"` in the scroll area.
        list = list.child(div().id("favorites-empty").w_full().h(px(36.)).mx(px(8.)).aria_label(l10n::tr("Empty favorites")));
    }
    for group in &favorites.groups {
        if let Some((id, name)) = &group.category {
            list = list.child(render_category(id.clone(), name.clone(), group.collapsed, theme, cx));
            if group.collapsed {
                continue;
            }
        }
        for row in &group.rows {
            let guild = row.guild_id.and_then(|g| view.guilds.iter().find(|item| item.id == g));
            list = list.child(render_row(view, row, guild, theme, cx));
        }
    }
    // Keep the last row clear of the floating user card.
    list = list.child(div().flex_none().h(px(73.)));
    div()
        .flex()
        .flex_col()
        .w(px(view.effective_sidebar_width()))
        .h_full()
        .flex_none()
        .bg(theme.background_secondary)
        .child(render_header(theme, cx))
        .child(
            div()
                .id("favorites-list")
                .role(Role::Navigation)
                .aria_label(l10n::tr("Favorites"))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.close_overlay(window, cx);
                        open_context_menu(SidebarMenuKind::FavoritesList, this, ev, cx);
                    }),
                )
                .child(list),
        )
        .into_any_element()
}

/// `FavoritesWelcomeSection`: shown when no favorite channel is open.
#[inline(never)]
pub(crate) fn render_welcome(theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .h_full()
        .items_center()
        .justify_center()
        .p(px(32.))
        .bg(theme.background_secondary_lighter)
        .text_color(theme.foreground)
        .flx("expressions.favorites-welcome-section.welcome-section")
        .child(
            div()
                .mb(px(32.))
                .size(px(80.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.guild_list_foreground)
                .child(Icon::new(AppIcon::Star).with_size(px(48.)).text_color(theme.muted_foreground)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(16.))
                .max_w(px(540.))
                .child(
                    div()
                        .text_size(px(24.))
                        .line_height(px(30.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(l10n::tr("Welcome to favorites")),
                )
                .child(
                    div().text_center().text_size(px(18.)).line_height(px(28.)).child(l10n::tr(
                        "Your personal space for quick access to channels, DMs, and groups you love. Press the star on any channel to add it here.",
                    )),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("Not for you? Turn it off anytime.")),
                )
                .child(
                    div()
                        .id("favorites-welcome-disable")
                        .debug_selector(|| "favorites-welcome-disable".to_owned())
                        .role(Role::Button)
                        .aria_label(l10n::tr("Disable favorites"))
                        .mt(px(16.))
                        .px(px(16.))
                        .h(px(36.))
                        .flex()
                        .items_center()
                        .rounded(px(8.))
                        .bg(theme.subtle_fill)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.hover_bg))
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .flx("expressions.favorites-welcome-section.button.disable-favorites")
                        .on_click(cx.listener(|this, _, _, cx| this.settings_show_favorites(false, cx)))
                        .child(l10n::tr("Disable favorites")),
                ),
        )
        .into_any_element()
}
