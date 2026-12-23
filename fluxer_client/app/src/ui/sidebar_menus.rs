//! Context menus for the guild-rail Fluxer/Favorites buttons and the
//! user-area settings button (`FluxerButtonContextMenu.tsx`,
//! `FavoritesGuildContextMenu.tsx`, `SettingsContextMenu.tsx`).

use crate::ui::alert_center::alert_margin_top;
use gpui_kit::component::{Icon, WindowExt as _, button::ButtonVariant};
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, ElementId, MouseDownEvent, Pixels, Point, Role, SharedString, Size, Window, div, prelude::*, px,
};
use fluxer_client_core::state::{ChannelKind, RelationshipKind, Snowflake, bits};

use super::settings::SettingsTab;
use super::{l10n, overlay};
use crate::client_view::ClientView;
use crate::parity_probe::FlxExt as _;
use crate::icons::AppIcon;
use crate::theme::Theme;
use crate::ui::composer::ComposerMenuAction;
use crate::ui::overlay::Overlay;
use crate::ui::primitives;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SidebarMenuKind {
    FluxerButton,
    Favorites,
    /// Right-click menu of the favorites list background (`FavoritesChannelListContextMenu`).
    FavoritesList,
    /// Right-click menu of a favorites row (`FavoritesChannelContextMenu`).
    FavoriteChannel(Snowflake),
    /// Right-click menu of a favorites category row (`FavoritesCategoryContextMenu`).
    FavoriteCategory,
    /// `Move to` submenu of a favorite channel row.
    FavoriteChannelMoveTo(Snowflake),
    /// Right-click menu of a guild icon in the server rail (`GuildContextMenu.tsx`).
    Guild(Snowflake),
    /// Right-click menu of a discovery community card (`DiscoveryGuildContextMenu.tsx`).
    DiscoveryGuild(Snowflake),
    /// Mute-duration list of the guild menu (replaces it at the same anchor, like `CategoryMute`).
    GuildMute(Snowflake),
    /// `Community settings` submenu of the guild menu: the settings tabs the user may reach.
    GuildSettings(Snowflake),
    AddGuild,
    Settings,
    Header(Snowflake),
    HeaderFavorites,
    /// Right-click menu of the message textarea.
    Composer,
    /// `Spellcheck` submenu of the textarea menu (replaces it at the same anchor, like `CategoryMute`).
    ComposerSpellcheck,
    Dm(Snowflake),
    Friend(Snowflake),
    GroupDmMember(Snowflake, Snowflake),
    /// Right-click menu of the channel list background (`ChannelListContextMenu`).
    ChannelList(Snowflake),
    /// Right-click menu of a category row (`CategoryContextMenu`).
    Category(Snowflake),
    CategoryMute(Snowflake),
    /// Right-click menu of a guild channel row (`ChannelContextMenu`).
    Channel(Snowflake),
    /// Submenu for moving a guild channel to another category or guild root.
    ChannelMoveCategory(Snowflake),
    /// Right-click menus of the user-area microphone and speaker buttons.
    VoiceInput,
    VoiceOutput,
}

#[derive(Clone, Copy)]
pub(crate) enum ReadScope {
    All,
    Dms,
    Communities,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeaderAction {
    Invite,
    AddPeople,
    CopyLink,
    Notifications,
    Edit,
}

pub(crate) fn header_actions(kind: ChannelKind, invite: bool, manage: bool) -> Vec<HeaderAction> {
    use HeaderAction::*;
    let mut actions = Vec::new();
    if kind == ChannelKind::GroupDm {
        actions.push(AddPeople);
    } else if !kind.is_private() && !kind.is_thread() && invite {
        actions.push(Invite);
    }
    actions.extend([CopyLink, Notifications]);
    if !kind.is_private() && !kind.is_thread() && manage {
        actions.push(Edit);
    }
    actions
}

pub(crate) struct SidebarContextMenu {
    pub(crate) kind: SidebarMenuKind,
    pub(crate) anchor: Point<Pixels>,
    pub(crate) category_id: Option<String>,
}

pub(crate) fn open_category_context_menu(
    category_id: String,
    view: &mut ClientView,
    event: &MouseDownEvent,
    cx: &mut Context<ClientView>,
) {
    view.user_area_popout_open = false;
    view.user_area_submenu = None;
    view.guild_header_popout_open = false;
    view.voice_popout = None;
    view.voice_context_menu = None;
    view.sidebar_context_menu = Some(SidebarContextMenu {
        kind: SidebarMenuKind::FavoriteCategory,
        anchor: event.position,
        category_id: Some(category_id),
    });
    cx.notify();
}

pub(crate) fn open_context_menu(
    kind: SidebarMenuKind,
    view: &mut ClientView,
    event: &MouseDownEvent,
    cx: &mut Context<ClientView>,
) {
    view.user_area_popout_open = false;
    view.user_area_submenu = None;
    view.guild_header_popout_open = false;
    view.voice_popout = None;
    view.voice_context_menu = None;
    view.sidebar_context_menu = Some(SidebarContextMenu { kind, anchor: event.position, category_id: None });
    cx.notify();
}

const SETTINGS_MENU_TABS: [SettingsTab; 15] = [
    SettingsTab::Profile,
    SettingsTab::Account,
    SettingsTab::PrivacySafety,
    SettingsTab::Connections,
    SettingsTab::Appearance,
    SettingsTab::Themes,
    SettingsTab::Notifications,
    SettingsTab::MessagesMedia,
    SettingsTab::VoiceVideo,
    SettingsTab::Accessibility,
    SettingsTab::Language,
    SettingsTab::Keybinds,
    SettingsTab::WindowsApp,
    SettingsTab::Advanced,
    SettingsTab::Applications,
];

/// Official `TextareaContextMenu` spelling block for the word at the composer caret: up to six suggestions
/// (replace the word), "Add to dictionary", then a separator. Empty when the word is spelled correctly.
#[inline(never)]
fn composer_spellcheck_rows(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> Vec<AnyElement> {
    let (text, cursor) = {
        let composer = view.composer.read(cx);
        (composer.value().to_string(), composer.cursor())
    };
    let prefs = fluxer_client_core::rest::UserSettingsPatch::spellcheck(&view.backend.state().user_settings.raw);
    let Some(miss) = crate::ui::spellcheck::misspelling_at(&text, cursor, &prefs) else { return Vec::new() };
    let item = |id: ElementId, tag: &'static str, label: String| {
        primitives::context_menu_item_shell(id, false, false, theme)
            .role(Role::Button)
            .aria_label(label.clone())
            .flx(tag)
            .child(div().min_w_0().child(label))
    };
    let mut rows: Vec<AnyElement> = Vec::new();
    for (ix, suggestion) in miss.suggestions.iter().enumerate() {
        let range = miss.range.clone();
        let replacement = suggestion.clone();
        rows.push(
            item(
                ("composer-menu-spell-suggestion", ix).into(),
                "channel.textarea.textarea-context-menu.menu-item.spellcheck-suggestion",
                suggestion.clone(),
            )
            .font_weight(gpui_kit::FontWeight::BOLD)
            .on_click(cx.listener(move |view, _, window, cx| {
                close_context_menu(view, cx);
                view.replace_composer_word(range.clone(), &replacement, window, cx);
            }))
            .into_any_element(),
        );
    }
    let word = miss.word.clone();
    // Official `TextareaContextMenu`: `Remove from dictionary` for a personal word, otherwise `Add to dictionary`.
    let (id, tag, label) = if miss.in_personal {
        (
            "composer-menu-spell-remove",
            "channel.textarea.textarea-context-menu.menu-item.remove-from-dictionary",
            l10n::tr("Remove from dictionary"),
        )
    } else {
        (
            "composer-menu-spell-add",
            "channel.textarea.textarea-context-menu.menu-item.add-to-dictionary",
            l10n::tr("Add to dictionary"),
        )
    };
    let remove = miss.in_personal;
    rows.push(
        item(id.into(), tag, label)
            .on_click(cx.listener(move |view, _, _, cx| {
                close_context_menu(view, cx);
                let word = word.clone();
                view.update_spellcheck(move |prefs| {
                    if remove {
                        prefs.personal_dictionary.retain(|w| *w != word);
                    } else {
                        prefs.personal_dictionary.push(word.clone());
                    }
                });
                cx.notify();
            }))
            .into_any_element(),
    );
    rows.push(div().mx_1().my_1().h(px(1.)).bg(theme.border).into_any_element());
    rows
}

/// Official `SpellcheckSubmenu` (Electron branch): enable checkbox, engine radios, auto-detect checkbox and the
/// settings shortcut. The submenu stays open after a change. The languages submenu needs the bundled dictionary
/// list, which this client does not have (it uses the OS checker).
#[inline(never)]
fn composer_spellcheck_submenu(view: &ClientView, content: gpui_kit::Stateful<gpui_kit::Div>, theme: &Theme, cx: &mut Context<ClientView>) -> gpui_kit::Stateful<gpui_kit::Div> {
    let prefs = fluxer_client_core::rest::UserSettingsPatch::spellcheck(&view.backend.state().user_settings.raw);
    let entry = |id: &'static str, tag: &'static str, label: String, checked: bool| {
        primitives::context_menu_item_shell(id, false, false, theme)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(label.clone())
            .flx(tag)
            .child(div().min_w_0().child(label))
            .child(div().flex_none().size(px(16.)).children(
                checked.then(|| Icon::new(AppIcon::Check).size(px(16.)).text_color(theme.brand)),
            ))
    };
    let separator = || primitives::context_menu_separator(theme);
    let enabled = prefs.enabled;
    let auto_detect = prefs.auto_detect;
    let mut content = content
        .flx("channel.textarea.textarea-context-menu.spellcheck-submenu")
        .child(
            entry(
                "composer-spellcheck-enabled",
                "channel.textarea.textarea-context-menu.spellcheck-submenu.checkbox-item--2",
                l10n::tr("Enabled"),
                enabled,
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.update_spellcheck(move |p| p.enabled = !enabled);
                cx.notify();
            })),
        );
    if enabled {
        content = content.child(separator());
        for (engine, id, label) in [
            ("auto", "composer-spellcheck-engine-auto", "Recommended"),
            ("hunspell", "composer-spellcheck-engine-hunspell", "In-app dictionaries"),
            ("system", "composer-spellcheck-engine-system", "Operating system"),
        ] {
            content = content.child(
                entry(
                    id,
                    "channel.textarea.textarea-context-menu.spellcheck-submenu.menu-item-radio.set-engine",
                    l10n::tr(label),
                    prefs.engine == engine,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.update_spellcheck(move |p| p.engine = engine.to_owned());
                    cx.notify();
                })),
            );
        }
        content = content.child(separator()).child(
            entry(
                "composer-spellcheck-auto-detect",
                "channel.textarea.textarea-context-menu.spellcheck-submenu.checkbox-item--3",
                l10n::tr("Detect while typing"),
                auto_detect,
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.update_spellcheck(move |p| p.auto_detect = !auto_detect);
                cx.notify();
            })),
        );
    }
    content.child(separator()).child(
        entry(
            "composer-spellcheck-settings",
            "channel.textarea.textarea-context-menu.spellcheck-submenu.menu-item.open-spellcheck-settings",
            l10n::tr("Fluxer spellcheck settings\u{2026}"),
            false,
        )
        .on_click(cx.listener(|view, _, window, cx| {
            close_context_menu(view, cx);
            view.open_settings(window, cx);
            view.select_settings_tab(crate::ui::settings::SettingsTab::Language, cx);
        })),
    )
}

impl ClientView {
    /// Writes a change to the server `spellcheck` synced preference (no-op when logged out or the snapshot is unreadable).
    pub(crate) fn update_spellcheck(
        &mut self,
        change: impl Fn(&mut fluxer_client_core::rest::SpellcheckPrefs) + Send + 'static,
    ) {
        if self.backend.state().current_user_id().is_none() {
            return;
        }
        self.backend.update_synced_preferences(move |raw| {
            fluxer_client_core::rest::UserSettingsPatch::with_spellcheck(raw, |prefs| change(prefs))
        });
    }
}

/// Data behind the guild-rail context menu (`GuildMenuData.tsx` conditions); `None` when the guild is unknown.
#[derive(Clone, Copy)]
struct GuildMenuInfo {
    unread: bool,
    can_invite: bool,
    /// Rust has no per-tab settings access helpers, so this approximates `canAccessGuildSettings`.
    can_settings: bool,
    can_manage_channels: bool,
    /// Owner of the right-clicked guild (not the selected one).
    is_owner: bool,
    muted: bool,
    hide_muted: bool,
}

#[inline(never)]
fn guild_menu_info(view: &ClientView, guild_id: Snowflake) -> Option<GuildMenuInfo> {
    let unread = view.guild_has_unread(guild_id);
    let state = view.backend.state();
    let guild = state.guilds.get(&guild_id)?;
    let me = state.current_user_id();
    Some(GuildMenuInfo {
        unread,
        can_invite: super::invite_modal::can_invite_in_guild(&state, guild_id, None),
        can_settings: state.can_manage_guild(guild_id)
            || state.can_manage_guild_roles(guild_id)
            || state.guild_permissions(guild_id)
                & (bits::CREATE_EXPRESSIONS | bits::MANAGE_EXPRESSIONS | bits::VIEW_AUDIT_LOG | bits::MANAGE_WEBHOOKS)
                != 0,
        can_manage_channels: state.can_manage_guild_channels(guild_id),
        is_owner: me.is_some() && guild.owner_id == me,
        muted: state.is_guild_muted(Some(guild_id), chrono::Utc::now().timestamp_millis()),
        hide_muted: state.guild_hides_muted_channels(guild_id),
    })
}

/// Community settings tabs the Rust client implements, in official order and filtered by
/// permission (`GuildSettingsConstants.ts`).
// TODO(backlog): discovery tab has no Rust screen yet,
// so the submenu omits it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GuildSettingsEntry {
    Overview,
    Moderation,
    Roles,
    Emoji,
    Stickers,
    Members,
    Invites,
    VanityUrl,
    AuditLog,
    Webhooks,
    Bans,
}

impl GuildSettingsEntry {
    fn id(self) -> &'static str {
        match self {
            Self::Overview => "guild-settings-menu-overview",
            Self::Moderation => "guild-settings-menu-moderation",
            Self::Roles => "guild-settings-menu-roles",
            Self::Emoji => "guild-settings-menu-emoji",
            Self::Stickers => "guild-settings-menu-stickers",
            Self::Members => "guild-settings-menu-members",
            Self::Invites => "guild-settings-menu-invites",
            Self::VanityUrl => "guild-settings-menu-vanity-url",
            Self::AuditLog => "guild-settings-menu-audit-log",
            Self::Webhooks => "guild-settings-menu-webhooks",
            Self::Bans => "guild-settings-menu-bans",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Moderation => "Moderation",
            Self::Roles => "Roles",
            Self::Emoji => "Emoji",
            Self::Stickers => "Stickers",
            Self::Members => "Members",
            Self::Invites => "Invites",
            Self::VanityUrl => "Vanity URL",
            Self::AuditLog => "Activity log",
            Self::Webhooks => "Webhooks",
            Self::Bans => "Bans",
        }
    }

    /// Entry the plain "Community settings" click opens (`handleCommunitySettings`).
    fn default_for(view: &ClientView, guild_id: Snowflake) -> Self {
        let state = view.backend.state();
        if state.can_manage_guild(guild_id) {
            Self::Overview
        } else if state.can_manage_guild_roles(guild_id) {
            Self::Roles
        } else {
            Self::Emoji
        }
    }
}

fn guild_settings_tabs(view: &ClientView, guild_id: Snowflake) -> Vec<GuildSettingsEntry> {
    let state = view.backend.state();
    let manage = state.can_manage_guild(guild_id);
    let mut tabs = Vec::new();
    if manage {
        tabs.push(GuildSettingsEntry::Overview);
        tabs.push(GuildSettingsEntry::Moderation);
    }
    if state.can_manage_guild_roles(guild_id) {
        tabs.push(GuildSettingsEntry::Roles);
    }
    if super::guild_emoji::can_open(view, guild_id) {
        tabs.push(GuildSettingsEntry::Emoji);
        tabs.push(GuildSettingsEntry::Stickers);
    }
    if manage {
        tabs.push(GuildSettingsEntry::Members);
        tabs.push(GuildSettingsEntry::Invites);
        tabs.push(GuildSettingsEntry::VanityUrl);
    }
    if state.guild_permissions(guild_id) & bits::VIEW_AUDIT_LOG != 0 {
        tabs.push(GuildSettingsEntry::AuditLog);
    }
    if state.guild_permissions(guild_id) & bits::MANAGE_WEBHOOKS != 0 {
        tabs.push(GuildSettingsEntry::Webhooks);
    }
    if state.can_ban_members(guild_id) {
        tabs.push(GuildSettingsEntry::Bans);
    }
    tabs
}

/// Opens a settings tab of `guild_id`; members, roles and bans work on the current place, so the
/// guild is selected first.
fn open_guild_settings_tab(
    view: &mut ClientView,
    guild_id: Snowflake,
    tab: GuildSettingsEntry,
    window: &mut Window,
    cx: &mut Context<ClientView>,
) {
    match tab {
        GuildSettingsEntry::Overview | GuildSettingsEntry::Moderation => view.open_guild_overview(guild_id, window, cx),
        GuildSettingsEntry::Invites | GuildSettingsEntry::VanityUrl => view.open_guild_invites(guild_id, window, cx),
        GuildSettingsEntry::AuditLog => {
            if view.place != crate::view_model::Place::Guild(guild_id) {
                view.select_place(crate::view_model::Place::Guild(guild_id), cx);
            }
            view.open_guild_audit_log(guild_id, window, cx);
        }
        GuildSettingsEntry::Webhooks => {
            if view.place != crate::view_model::Place::Guild(guild_id) {
                view.select_place(crate::view_model::Place::Guild(guild_id), cx);
            }
            view.open_guild_webhooks(guild_id, window, cx);
        }
        GuildSettingsEntry::Emoji | GuildSettingsEntry::Stickers => {
            if view.place != crate::view_model::Place::Guild(guild_id) {
                view.select_place(crate::view_model::Place::Guild(guild_id), cx);
            }
            view.open_guild_expressions(guild_id, tab == GuildSettingsEntry::Stickers, window, cx);
        }
        GuildSettingsEntry::Roles | GuildSettingsEntry::Members | GuildSettingsEntry::Bans => {
            if view.place != crate::view_model::Place::Guild(guild_id) {
                view.select_place(crate::view_model::Place::Guild(guild_id), cx);
            }
            match tab {
                GuildSettingsEntry::Roles => view.open_access(crate::ui::access::Scope::Guild(guild_id), window, cx),
                GuildSettingsEntry::Members => view.open_guild_members(window, cx),
                _ => view.open_guild_bans(window, cx),
            }
        }
    }
}

fn close_context_menu(view: &mut ClientView, cx: &mut Context<ClientView>) {
    view.sidebar_context_menu = None;
    cx.notify();
}

pub(crate) fn render_context_menu(
    view: &ClientView,
    viewport: Size<Pixels>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Option<AnyElement> {
    let menu = view.sidebar_context_menu.as_ref()?;
    let width = px(280.).min((viewport.width - px(18.)).max(px(1.)));
    let anchor = menu.anchor;
    let menu_category_id = menu.category_id.clone();
    let handle = cx.entity().downgrade();
    let dismiss = move |_: &mut Window, cx: &mut App| {
        let _ = handle.update(cx, close_context_menu);
    };
    let row = |id: &'static str, tag: &'static str, label: String| {
        primitives::context_menu_item_shell(id, false, false, theme)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(label.clone())
            .flx(tag)
            .child(div().min_w_0().child(label))
    };

    let content = primitives::context_menu_shell(theme)
        .id("sidebar-context-menu")
        .debug_selector(|| "sidebar-context-menu".to_owned())
        .w(width)
        .max_h((viewport.height - px(18.)).max(px(1.)))
        .overflow_y_scroll()
        .border_0()
        .text_sm()
        .text_color(theme.foreground);

    let content = match menu.kind {
        SidebarMenuKind::AddGuild => content
            .flx("app.sidebar-nav.add-guild-button.menu-group")
            .child(row("add-guild-create", "app.sidebar-nav.add-guild-button.menu-item.create-guild", l10n::tr("Create a community"))
                .on_click(cx.listener(|view, _, window, cx| {
                    close_context_menu(view, cx);
                    view.open_create_guild(window, cx);
                })))
            .child(row("add-guild-join", "app.sidebar-nav.add-guild-button.menu-item.join-guild", l10n::tr("Join a community"))
                .on_click(cx.listener(|view, _, window, cx| {
                    close_context_menu(view, cx);
                    view.open_join_guild(window, cx);
                }))),
        SidebarMenuKind::FluxerButton => {
            let inline_dms_collapsed = fluxer_client_core::rest::UserSettingsPatch::inline_dms_collapsed(
                &view.backend.state().user_settings.raw,
            );
            let inline_dm_label = if inline_dms_collapsed {
                l10n::tr("Show Inline DM List")
            } else {
                l10n::tr("Collapse Inline DM List")
            };
            content
                .flx("ui.action-menu.fluxer-button-context-menu.menu-group")
                .child(row("fluxer-menu-mark-dms-read", "ui.action-menu.fluxer-button-context-menu.menu-item.mark-all-dms-read", l10n::tr("Mark All DMs as Read"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.mark_inbox_scope_read(ReadScope::Dms, cx);
                    })))
                .child(row("fluxer-menu-toggle-inline-dms", "ui.action-menu.fluxer-button-context-menu.menu-item.toggle-inline-dms", inline_dm_label)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.backend.state().current_user_id().is_some() {
                            view.backend.update_synced_preferences(move |raw| {
                                fluxer_client_core::rest::UserSettingsPatch::with_inline_dms_collapsed(
                                    raw,
                                    !inline_dms_collapsed,
                                )
                            });
                        }
                        close_context_menu(view, cx);
                    })))
                .child(row("fluxer-menu-mark-communities-read", "ui.action-menu.fluxer-button-context-menu.menu-item.mark-all-communities-read", l10n::tr("Mark All Communities as Read"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.mark_inbox_scope_read(ReadScope::Communities, cx);
                    })))
                .child(row("fluxer-menu-bulk-notifications", "ui.action-menu.fluxer-button-context-menu.bulk-guild-settings-menu-items", l10n::tr("Notifications"))
                    .on_click(cx.listener(|view, _, window, cx| {
                        close_context_menu(view, cx);
                        open_settings_tab(view, SettingsTab::Notifications, window, cx);
                    })))
        }
        SidebarMenuKind::Favorites => content
            .flx("ui.action-menu.favorites-guild-context-menu.menu-group")
            .child(
                row(
                    "favorites-menu-toggle-mute",
                    "ui.action-menu.favorites-guild-context-menu.menu-item.toggle-mute",
                    l10n::tr(if view.prefs.data.favorites_muted { "Unmute Favorites" } else { "Mute Favorites" }),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    let muted = !view.prefs.data.favorites_muted;
                    view.prefs.set_favorites_muted(muted);
                    view.backend.update_favorites_muted(muted);
                    close_context_menu(view, cx);
                })),
            ),
        SidebarMenuKind::FavoritesList => {
            let hide_muted = fluxer_client_core::rest::UserSettingsPatch::favorites_list(&view.backend.state().user_settings.raw)
                .hide_muted_channels;
            content
                .flx("ui.action-menu.favorites-channel-list-context-menu.menu-group")
                .child(
                    row("favorites-list-menu-hide-muted", "ui.action-menu.favorites-channel-list-context-menu.checkbox-item", l10n::tr("Hide muted channels"))
                        .child(div().flex_none().size(px(16.)).children(
                            hide_muted.then(|| Icon::new(AppIcon::Check).size(px(16.)).text_color(theme.brand)),
                        ))
                        .justify_between()
                        .on_click(cx.listener(|view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.toggle_favorites_hide_muted(cx);
                        })),
                )
                .child(
                    row("favorites-list-menu-add-channel", "ui.action-menu.favorites-channel-list-context-menu.menu-item.add-channel", l10n::tr("Add channel"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_add_favorite_channel_modal(None, window, cx);
                        })),
                )
                .child(
                    row("favorites-list-menu-create-category", "ui.action-menu.favorites-channel-list-context-menu.menu-item.create-category", l10n::tr("Create category"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_favorite_name_modal(
                                crate::ui::favorites_list::FavoriteNameKind::CreateCategory,
                                String::new(),
                                window,
                                cx,
                            );
                        })),
                )
        }
        SidebarMenuKind::FavoriteCategory => {
            let Some(category_id) = menu_category_id else { return None };
            let (name, collapsed) = {
                let state = view.backend.state();
                let list = fluxer_client_core::rest::UserSettingsPatch::favorites_list(&state.user_settings.raw);
                let cat = list.categories.iter().find(|c| c.id == category_id)?;
                let collapsed = match &view.favorites_collapsed {
                    Some(set) => set.contains(&category_id),
                    None => list.collapsed_category_ids.iter().any(|c| c == &category_id),
                };
                (cat.name.clone(), collapsed)
            };
            let add_id = category_id.clone();
            let rename_id = category_id.clone();
            let toggle_id = category_id.clone();
            let remove_id = category_id;
            let rename_initial = name;
            content
                .flx("ui.action-menu.favorites-category-context-menu.menu-group")
                .child(
                    row("favorite-category-menu-add-channel", "ui.action-menu.favorites-category-context-menu.menu-item.add-channel-click", l10n::tr("Add channel"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_add_favorite_channel_modal(Some(add_id.clone()), window, cx);
                        })),
                )
                .child(
                    row("favorite-category-menu-rename", "ui.action-menu.favorites-category-context-menu.menu-item.rename", l10n::tr("Rename category"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_favorite_name_modal(
                                crate::ui::favorites_list::FavoriteNameKind::RenameCategory(rename_id.clone()),
                                rename_initial.clone(),
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    row(
                        "favorite-category-menu-toggle-collapse",
                        "ui.action-menu.favorites-category-context-menu.menu-item.toggle-collapse",
                        l10n::tr(if collapsed { "Expand category" } else { "Collapse category" }),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.toggle_favorites_category(&toggle_id, cx);
                    })),
                )
                .child(
                    primitives::context_menu_item_shell("favorite-category-menu-delete", true, false, theme)
                        .role(Role::Button)
                        .aria_label(l10n::tr("Delete category"))
                        .flx("ui.action-menu.favorites-category-context-menu.menu-item.remove")
                        .child(div().min_w_0().child(l10n::tr("Delete category")))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.remove_favorite_category(&remove_id, cx);
                        })),
                )
        }
        SidebarMenuKind::FavoriteChannelMoveTo(channel_id) => {
            let (parent_id, targets): (Option<String>, Vec<(Option<String>, String)>) = {
                let state = view.backend.state();
                let list = fluxer_client_core::rest::UserSettingsPatch::favorites_list(&state.user_settings.raw);
                let key = channel_id.to_string();
                let fav = list.channels.iter().find(|c| c.channel_id == key)?;
                let mut opts = Vec::new();
                if fav.parent_id.is_some() {
                    opts.push((None, l10n::tr("Uncategorized")));
                }
                for cat in list.categories {
                    if fav.parent_id.as_deref() != Some(cat.id.as_str()) {
                        opts.push((Some(cat.id), cat.name));
                    }
                }
                (fav.parent_id.clone(), opts)
            };
            let _ = parent_id;
            content
                .flx("ui.action-menu.favorites-channel-context-menu.menu-group--4")
                .children(targets.into_iter().enumerate().map(|(ix, (target_id, label))| {
                    primitives::context_menu_item_shell(("favorite-menu-move-target", ix), false, false, theme)
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .flx("ui.action-menu.favorites-channel-context-menu.menu-item.move-to")
                        .child(div().min_w_0().child(label))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.move_favorite_channel(channel_id, target_id.as_deref(), cx);
                        }))
                }))
        }
        SidebarMenuKind::FavoriteChannel(channel_id) => {
            let dev_mode = view.backend.state().user_settings.developer_mode();
            let info = {
                let state = view.backend.state();
                let list = fluxer_client_core::rest::UserSettingsPatch::favorites_list(&state.user_settings.raw);
                let key = channel_id.to_string();
                let fav = list.channels.iter().find(|c| c.channel_id == key);
                state.channels.get(&channel_id).map(|channel| {
                    let now_ms = i64::try_from(crate::accounts::now_ms()).unwrap_or(i64::MAX);
                    let unread = state.channel_unread(channel_id);
                    let muted = channel.guild_id.is_some_and(|g| state.is_channel_muted(Some(g), channel_id, now_ms));
                    let can_mute = channel.guild_id.is_some() && channel.kind != ChannelKind::GuildLink;
                    let can_invite = channel
                        .guild_id
                        .is_some_and(|g| {
                            !channel.kind.is_thread()
                                && channel.kind != ChannelKind::GuildLink
                                && (state.channel_permissions(channel_id) & bits::CREATE_INSTANT_INVITE != 0)
                                && state.guilds.contains_key(&g)
                        });
                    let initial_nick = fav
                        .and_then(|f| f.nickname.clone())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| channel.name.clone().unwrap_or_default());
                    let parent_id = fav.and_then(|f| f.parent_id.as_deref());
                    let can_move = parent_id.is_some()
                        || list.categories.iter().any(|c| Some(c.id.as_str()) != parent_id);
                    (
                        unread.unread || unread.mention_count > 0,
                        channel.guild_id,
                        muted,
                        can_mute,
                        can_invite,
                        initial_nick,
                        can_move,
                    )
                })
            };
            match info {
                None => {
                    // Match upstream: deleted/unavailable channel still offers `Remove from favorites`
                    // inside the anchored popover wrapper.
                    content
                        .flx("ui.action-menu.favorites-channel-context-menu.menu-group")
                        .child(
                            row(
                                "favorite-menu-remove",
                                "ui.action-menu.favorites-channel-context-menu.menu-item.remove-from-favorites",
                                l10n::tr("Remove from favorites"),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| {
                                close_context_menu(view, cx);
                                view.remove_favorite_channel(channel_id, cx);
                            })),
                        )
                }
                Some((unread, guild, muted, can_mute, can_invite, initial_nick, can_move)) => content
                    .flx("ui.action-menu.favorites-channel-context-menu.menu-group")
                    .children(unread.then(|| {
                        row("favorite-menu-mark-read", "ui.action-menu.favorites-channel-context-menu.menu-item.mark-as-read", l10n::tr("Mark as read"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                close_context_menu(view, cx);
                                view.mark_favorite_read(channel_id, cx);
                            }))
                    }))
                    .children((guild.is_some() && can_invite).then(|| {
                        let guild_id = guild.unwrap();
                        row("favorite-menu-invite", "ui.action-menu.favorites-channel-context-menu.invite-people-to-channel-menu-item", l10n::tr("Invite members"))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_invite_members_for(guild_id, Some(channel_id), window, cx);
                            }))
                    }))
                    .child(
                        row("favorite-menu-nickname", "ui.action-menu.favorites-channel-context-menu.menu-item.set-nickname", l10n::tr("Change nickname"))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_favorite_name_modal(
                                    crate::ui::favorites_list::FavoriteNameKind::ChannelNickname(channel_id),
                                    initial_nick.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .children(guild.map(|guild_id| {
                        row("favorite-menu-open-in-community", "ui.action-menu.favorites-channel-context-menu.menu-item.open-in-community", l10n::tr("Open in community"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                close_context_menu(view, cx);
                                view.open_channel(Some(guild_id), channel_id, cx);
                            }))
                    }))
                    .children(can_move.then(|| {
                        row("favorite-menu-move-to", "ui.action-menu.favorites-channel-context-menu.menu-item-submenu", l10n::tr("Move to"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.sidebar_context_menu = Some(SidebarContextMenu {
                                    kind: SidebarMenuKind::FavoriteChannelMoveTo(channel_id),
                                    anchor,
                                    category_id: None,
                                });
                                cx.notify();
                            }))
                    }))
                    .children(guild.filter(|_| can_mute).map(|guild_id| {
                        row(
                            "favorite-menu-toggle-mute",
                            "ui.action-menu.favorites-channel-context-menu.mute-channel-menu-item",
                            l10n::tr(if muted { "Unmute channel" } else { "Mute channel" }),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.backend.set_channel_muted(Some(guild_id), channel_id, !muted);
                            view.refresh(cx);
                        }))
                    }))
                    .child(
                        row("favorite-menu-remove", "ui.action-menu.favorites-channel-context-menu.menu-item.remove-from-favorites", l10n::tr("Remove from favorites"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                close_context_menu(view, cx);
                                view.remove_favorite_channel(channel_id, cx);
                            })),
                    )
                    .children(dev_mode.then(|| {
                        row("favorite-menu-copy-id", "ui.action-menu.favorites-channel-context-menu.copy-channel-id-menu-item", l10n::tr("Copy channel ID"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                close_context_menu(view, cx);
                                cx.write_to_clipboard(ClipboardItem::new_string(channel_id.to_string()));
                            }))
                    })),
            }
        }
        SidebarMenuKind::DiscoveryGuild(guild_id) => {
            let guild_name = view
                .explore
                .guilds
                .iter()
                .find(|g| g.id.parse::<u64>().ok().map(Snowflake) == Some(guild_id))
                .map(|g| g.name.clone())
                .or_else(|| view.backend.state().guilds.get(&guild_id).map(|g| g.name.clone()));
            let me = view.backend.state().current_user_id();
            let is_owner = me.is_some()
                && view
                    .backend
                    .state()
                    .guilds
                    .get(&guild_id)
                    .is_some_and(|g| g.owner_id == me);
            let can_report = !is_owner && guild_name.is_some();
            let sep = || div().mx_1().my_1().h(px(1.)).bg(theme.border);
            content
                .when(can_report, |content| {
                    let report_name = guild_name.clone().unwrap_or_default();
                    content
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flx("ui.action-menu.discovery-guild-context-menu.menu-group.report")
                                .child(
                                    row(
                                        "discovery-menu-report",
                                        "ui.action-menu.discovery-guild-context-menu.menu-item.report",
                                        l10n::tr("Report community"),
                                    )
                                    .text_color(theme.danger)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        close_context_menu(view, cx);
                                        view.open_report_guild_modal(guild_id, report_name.clone(), window, cx);
                                    })),
                                ),
                        )
                        .child(sep())
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flx("ui.action-menu.discovery-guild-context-menu.menu-group")
                        .child(
                            row(
                                "discovery-menu-copy-id",
                                "ui.action-menu.discovery-guild-context-menu.menu-item.copy-id",
                                l10n::tr("Copy community ID"),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(guild_id.to_string()));
                                close_context_menu(view, cx);
                            })),
                        ),
                )
        }
        SidebarMenuKind::Guild(guild_id) => {
            let info = guild_menu_info(view, guild_id)?;
            let sep = || div().mx_1().my_1().h(px(1.)).bg(theme.border);
            let ic = |icon: AppIcon, color: gpui_kit::Hsla| {
                div().flex_none().size(px(20.)).child(Icon::new(icon).size(px(20.)).text_color(color))
            };
            let fg = theme.foreground;
            let danger = theme.danger;
            let has_first_group = info.unread || info.can_invite || info.can_settings || info.can_manage_channels;
            content
                .flx("ui.action-menu.guild-context-menu.menu-group")
                .when(info.unread, |content| content.child(
                    row("guild-menu-mark-read", "ui.action-menu.items.guild-menu-data.groups.mark-as-read", l10n::tr("Mark as read"))
                        .justify_between()
                        .child(ic(AppIcon::Eye, fg))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.mark_guild_read_by_id(guild_id, cx);
                        })),
                ))
                .when(info.can_invite, |content| content.child(
                    row("guild-menu-invite", "ui.action-menu.items.guild-menu-data.groups.invite", l10n::tr("Invite members"))
                        .justify_between()
                        .child(ic(AppIcon::UserPlusFill, fg))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_invite_members(guild_id, window, cx);
                        })),
                ))
                .when(info.can_settings, |content| content.child(
                    row("guild-menu-settings", "ui.action-menu.items.guild-menu-data.groups.settings", l10n::tr("Community settings"))
                        .justify_between()
                        .child(ic(AppIcon::Gear, fg))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            // Several reachable tabs: official submenu; a single tab opens directly.
                            if guild_settings_tabs(view, guild_id).len() > 1 {
                                view.sidebar_context_menu = Some(SidebarContextMenu {
                                    kind: SidebarMenuKind::GuildSettings(guild_id), anchor, category_id: None,
                                });
                                cx.notify();
                            } else {
                                close_context_menu(view, cx);
                                open_guild_settings_tab(view, guild_id, GuildSettingsEntry::default_for(view, guild_id), window, cx);
                            }
                        })),
                ))
                .when(info.can_manage_channels, |content| content
                    .child(
                        row("guild-menu-create-channel", "ui.action-menu.items.guild-menu-data.groups.create-channel", l10n::tr("Create channel"))
                            .justify_between()
                            .child(ic(AppIcon::PlusCircleFill, fg))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_create_channel(None, window, cx);
                            })),
                    )
                    .child(
                        row("guild-menu-create-category", "ui.action-menu.items.guild-menu-data.groups.create-category", l10n::tr("Create category"))
                            .justify_between()
                            .child(ic(AppIcon::FolderPlusFill, fg))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_create_category(window, cx);
                            })),
                    ))
                .when(has_first_group, |content| content.child(sep()))
                .child(
                    row("guild-menu-notifications", "ui.action-menu.items.guild-menu-data.groups.notification-settings", l10n::tr("Notification settings"))
                        .justify_between()
                        .child(ic(AppIcon::Bell, fg))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_guild_notifications(guild_id, window, cx);
                        })),
                )
                .child(
                    row("guild-menu-privacy", "ui.action-menu.items.guild-menu-data.groups.privacy-settings", l10n::tr("Privacy settings"))
                        .justify_between()
                        .child(ic(AppIcon::Shield, fg))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_guild_privacy(guild_id, window, cx);
                        })),
                )
                .child(
                    row("guild-menu-edit-profile", "ui.action-menu.items.guild-menu-data.groups.edit-profile", l10n::tr("Edit community profile"))
                        .justify_between()
                        .child(ic(AppIcon::UserCircle, fg))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_guild_profile(guild_id, window, cx);
                        })),
                )
                .child(sep())
                .child(
                    row("guild-menu-hide-muted", "ui.action-menu.items.guild-menu-data.hide-muted-channels", l10n::tr("Hide muted channels"))
                        .justify_between()
                        .child(
                            // Official checkbox: an outlined box that fills with a check when on.
                            div()
                                .flex_none()
                                .size(px(16.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(if info.hide_muted { theme.brand } else { theme.muted_foreground })
                                .when(info.hide_muted, |d| d.bg(theme.brand))
                                .flex()
                                .items_center()
                                .justify_center()
                                .children(info.hide_muted.then(|| Icon::new(AppIcon::Check).size(px(12.)).text_color(theme.foreground))),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.toggle_hide_muted_channels(guild_id, cx);
                        })),
                )
                .when(!info.is_owner, |content| content
                    .child(sep())
                    .child(
                        row("guild-menu-delete-messages", "ui.action-menu.items.guild-menu-data.groups.delete", l10n::tr("Delete my messages"))
                            .text_color(danger)
                            .justify_between()
                            .child(ic(AppIcon::Trash, danger))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_delete_my_guild_messages(guild_id, window, cx);
                            })),
                    )
                    .child(
                        row("guild-menu-report", "ui.action-menu.items.guild-menu-data.groups.report", l10n::tr("Report community"))
                            .text_color(danger)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                let name = view.backend.state().guilds.get(&guild_id).map(|g| g.name.clone());
                                if let Some(name) = name {
                                    view.open_report_guild_modal(guild_id, name, window, cx);
                                }
                            })),
                    )
                    .child(
                        row("guild-menu-leave", "ui.action-menu.items.guild-menu-data.groups.leave", l10n::tr("Leave community"))
                            .text_color(danger)
                            .justify_between()
                            .child(ic(AppIcon::SignOutFill, danger))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_leave_guild(guild_id, window, cx);
                            })),
                    ))
                .child(sep())
                .child(
                    row("guild-menu-copy-id", "ui.action-menu.items.guild-menu-data.groups.copy-id", l10n::tr("Copy community ID"))
                        .justify_between()
                        .child(ic(AppIcon::Snowflake, fg))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(guild_id.to_string()));
                            close_context_menu(view, cx);
                        })),
                )
                .child(sep())
                .child(
                    row("guild-menu-mute", "ui.action-menu.guild-context-menu.mute-community-menu-item",
                        if info.muted { l10n::tr("Unmute community") } else { l10n::tr("Mute community") })
                        .justify_between()
                        // Official: only the duration submenu has a caret; "Unmute" is a plain row.
                        .children((!info.muted).then(|| ic(AppIcon::CaretRight, fg)))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if info.muted {
                                close_context_menu(view, cx);
                                view.toggle_guild_muted(guild_id, false, cx);
                            } else {
                                view.sidebar_context_menu = Some(SidebarContextMenu {
                                    kind: SidebarMenuKind::GuildMute(guild_id), anchor, category_id: None,
                                });
                                cx.notify();
                            }
                        })),
                )
        }
        SidebarMenuKind::GuildSettings(guild_id) => {
            let tabs = guild_settings_tabs(view, guild_id);
            content.flx("ui.action-menu.items.guild-menu-data.groups.settings-submenu").children(tabs.into_iter().map(
                move |tab| {
                    row(tab.id(), tab.id(), l10n::tr(tab.label())).on_click(cx.listener(move |view, _, window, cx| {
                        close_context_menu(view, cx);
                        open_guild_settings_tab(view, guild_id, tab, window, cx);
                    }))
                },
            ))
        }
        SidebarMenuKind::GuildMute(guild_id) => {
            content.children(super::channel_popouts::MUTE_DURATIONS.into_iter().map(|(_, label, duration, tag)| {
                row(tag, tag, l10n::tr(label)).on_click(cx.listener(move |view, _, _, cx| {
                    close_context_menu(view, cx);
                    view.backend.mute_guild(guild_id, duration);
                    view.refresh(cx);
                }))
            }))
        }
        SidebarMenuKind::HeaderFavorites => content
            .flx("channel.channel-header.handle-favorite-context-menu.menu-group")
            .child(
                row(
                    "header-menu-hide-favorites",
                    "channel.channel-header.handle-favorite-context-menu.menu-item.close",
                    l10n::tr("Hide favorites"),
                )
                .text_color(theme.danger)
                .flex_row_reverse()
                .justify_end()
                .child(Icon::new(AppIcon::EyeSlash).size(px(16.)))
                .on_click(cx.listener(|view, _, window, cx| {
                    close_context_menu(view, cx);
                    let weak = cx.entity().downgrade();
                    window.open_alert_dialog(cx, move |alert, window, _| {
                        let weak = weak.clone();
                        let desc = l10n::tr(
                            "Your favorites will be kept. To show them again, go to Settings, Advanced, Appearance, and turn on Enable favorites.",
                        );
                        alert.confirm()
                            .margin_top(alert_margin_top(window, &desc, 0.0))
                            .title(l10n::tr("Hide favorites"))
                            .description(desc)
                            .ok_text(l10n::tr("Hide favorites"))
                            .ok_variant(ButtonVariant::Danger)
                            .on_ok(move |_, _, cx| {
                                let _ = weak.update(cx, |view, cx| view.settings_show_favorites(false, cx));
                                true
                            })
                    });
                })),
            ),
        SidebarMenuKind::Dm(channel_id) => {
            let (is_group, pinned, friend) = {
                let state = view.backend.state();
                let channel = state.channels.get(&channel_id)?;
                if !matches!(channel.kind, ChannelKind::Dm | ChannelKind::GroupDm) {
                    return None;
                }
                let friend = (channel.kind == ChannelKind::Dm).then(|| {
                    channel.recipients.iter().find(|user| Some(user.id) != state.current_user_id())
                        .filter(|user| state.relationship_kind(user.id) == Some(RelationshipKind::Friend))
                        .map(|user| user.id)
                }).flatten();
                (channel.kind == ChannelKind::GroupDm, state.pinned_dms.contains(&channel_id), friend)
            };
            let label = match (is_group, pinned) {
                (true, true) => "Unpin Group DM",
                (true, false) => "Pin Group DM",
                (false, true) => "Unpin DM",
                (false, false) => "Pin DM",
            };
            content.child(row("dm-menu-pin", "ui.action-menu.items.dm-menu-data.menu-item.pin-dm", l10n::tr(label))
                .on_click(cx.listener(move |view, _, _, cx| {
                    close_context_menu(view, cx);
                    let pinned = view.backend.state().pinned_dms.contains(&channel_id);
                    view.backend.set_dm_pinned(channel_id, !pinned);
                })))
                .children(friend.map(|user_id| {
                    row("dm-menu-friend-nickname", "ui.action-menu.items.relationship-menu-items.change-friend-nickname-menu-item.menu-item.change-nickname", l10n::tr("Change friend nickname"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.edit_friend_nickname(user_id, window, cx);
                        }))
                }))
        }
        SidebarMenuKind::Friend(user_id) => content.child(
            row("friend-menu-nickname", "ui.action-menu.items.relationship-menu-items.change-friend-nickname-menu-item.menu-item.change-nickname", l10n::tr("Change friend nickname"))
                .on_click(cx.listener(move |view, _, window, cx| {
                    close_context_menu(view, cx);
                    view.edit_friend_nickname(user_id, window, cx);
                })),
        ),
        SidebarMenuKind::GroupDmMember(channel_id, user_id) => {
            let group = view.group_dm.as_ref().filter(|g| g.channel_id == channel_id)?;
            let member = group.members.iter().find(|m| m.user_id == user_id)?;
            let (blocked, friend) = {
                let state = view.backend.state();
                (state.is_blocked(user_id), state.relationship_kind(user_id) == Some(RelationshipKind::Friend))
            };
            let nickname_label = if member.is_self { "Change my group nickname" } else { "Change group nickname" };
            let name = member.name.clone();
            let block_name = name.clone();
            content
                .children((member.is_self || group.is_owner).then(|| {
                    row("group-dm-menu-nickname", "ui.action-menu.group-dm-context-menu.group-dm-member-context-menu.menu-item.change-nickname", l10n::tr(nickname_label))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.edit_group_dm_nickname(channel_id, user_id, window, cx);
                        }))
                }))
                .children((group.is_owner && !member.is_self && !member.is_bot).then(|| {
                    row("group-dm-menu-transfer", "ui.action-menu.group-dm-context-menu.group-dm-member-context-menu.menu-item.make-group-owner", l10n::tr("Make group owner"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.confirm_group_dm_transfer(channel_id, user_id, &name, window, cx);
                        }))
                }))
                .children(friend.then(|| {
                    row("group-dm-menu-friend-nickname", "ui.action-menu.items.relationship-menu-items.change-friend-nickname-menu-item.menu-item.change-nickname", l10n::tr("Change friend nickname"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.edit_friend_nickname(user_id, window, cx);
                        }))
                }))
                .children((!member.is_self).then(|| {
                    row("group-dm-menu-block", "ui.action-menu.group-dm-context-menu.group-dm-member-context-menu.block-menu-item",
                        l10n::tr(if blocked { "Unblock" } else { "Block" }))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            if view.backend.state().is_blocked(user_id) {
                                view.backend.remove_relationship(user_id);
                            } else {
                                view.confirm_block_user(user_id, &block_name, window, cx);
                            }
                        }))
                }))
        }
        SidebarMenuKind::Header(channel_id) => {
            let (guild_id, actions) = {
                let state = view.backend.state();
                let channel = state.channels.get(&channel_id)?;
                (
                    channel.guild_id,
                    header_actions(
                        channel.kind,
                        channel.guild_id.is_some_and(|guild_id| {
                            super::invite_modal::can_invite_in_guild(&state, guild_id, Some(channel_id))
                        }),
                        state.can_manage_channel(channel_id),
                    ),
                )
            };
            let mut content = content.flx("channel.channel-header.context-menu");
            for action in actions {
                let (id, label) = match action {
                    HeaderAction::Invite => ("header-menu-invite", "Invite members"),
                    HeaderAction::AddPeople => ("header-menu-add-people", "Add Friends to Group"),
                    HeaderAction::CopyLink => ("header-menu-copy-link", "Copy Channel Link"),
                    HeaderAction::Notifications => ("header-menu-notifications", "Notification settings"),
                    HeaderAction::Edit => ("header-menu-edit", "Edit Channel"),
                };
                content = content.child(
                    row(id, id, l10n::tr(label)).on_click(cx.listener(move |view, event: &gpui_kit::ClickEvent, window, cx| {
                        close_context_menu(view, cx);
                        if view.selected_channel != Some(channel_id) {
                            return;
                        }
                        match action {
                            HeaderAction::Invite => {
                                if let Some(guild_id) = guild_id {
                                    view.open_invite_members(guild_id, window, cx);
                                }
                            }
                            HeaderAction::AddPeople => {
                                view.group_dm_panel_open = true;
                                if !view.group_dm_adding {
                                    view.group_dm_toggle_add(cx);
                                }
                            }
                            HeaderAction::CopyLink => view.copy_channel_link(cx),
                            HeaderAction::Notifications => view.toggle_channel_notification_popout(event.position(), window, cx),
                            HeaderAction::Edit => view.open_edit_channel(channel_id, window, cx),
                        }
                    })),
                );
            }
            content
        }
        SidebarMenuKind::Composer => {
            let selected_raw = view.composer.read(cx).selected_text().to_string();
            let has_selection = !selected_raw.is_empty();
            let selected_text = selected_raw.trim().to_owned();
            // (separator before, action, id, flx, label, needs a selection)
            let items: [(bool, ComposerMenuAction, &'static str, &'static str, &'static str, bool); 6] = [
                (false, ComposerMenuAction::Undo, "composer-menu-undo", "channel.textarea.textarea-context-menu.menu-item.exec-command", "Undo", false),
                (false, ComposerMenuAction::Redo, "composer-menu-redo", "channel.textarea.textarea-context-menu.menu-item.exec-command--2", "Redo", false),
                (true, ComposerMenuAction::Cut, "composer-menu-cut", "channel.textarea.textarea-context-menu.menu-item.exec-command--3", "Cut", true),
                (false, ComposerMenuAction::Copy, "composer-menu-copy", "channel.textarea.textarea-context-menu.menu-item.exec-command--4", "Copy", true),
                (false, ComposerMenuAction::Paste, "composer-menu-paste", "channel.textarea.textarea-context-menu.menu-item.paste", "Paste", false),
                (false, ComposerMenuAction::SelectAll, "composer-menu-select-all", "channel.textarea.textarea-context-menu.menu-item.exec-command--5", "Select all", false),
            ];
            let mut content = content.flx("channel.textarea.textarea-context-menu.menu-group");
            content = content.children(composer_spellcheck_rows(view, theme, cx));
            for (separator, action, id, tag, label, needs_selection) in items {
                if separator {
                    content = content.child(div().mx_1().my_1().h(px(1.)).bg(theme.border));
                }
                let enabled = !needs_selection || has_selection;
                let item = row(id, tag, l10n::tr(label));
                content = content.child(if enabled {
                    item.on_click(cx.listener(move |view, _, window, cx| {
                        close_context_menu(view, cx);
                        view.run_composer_menu_action(action, window, cx);
                    }))
                } else {
                    item.opacity(0.5).cursor_default()
                });
            }
            if !selected_text.is_empty() {
                let (engine_id, engine_name) =
                    crate::ui::settings::advanced_modals::active_search_engine(&view.prefs);
                let (trans_id, trans_name) =
                    crate::ui::settings::advanced_modals::active_translator(&view.prefs);
                let search_q = selected_text.clone();
                let trans_q = selected_text;
                content = content
                    .child(div().mx_1().my_1().h(px(1.)).bg(theme.border))
                    .child(
                        row(
                            "composer-menu-search",
                            "channel.textarea.textarea-context-menu.menu-item.search",
                            format!("{} ({engine_name})", l10n::tr("Search")),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            if let Some(url) =
                                crate::ui::message_actions::build_text_search_url(engine_id, &search_q)
                            {
                                view.open_external_url(&url, window, cx);
                            }
                        })),
                    )
                    .child(
                        row(
                            "composer-menu-translate",
                            "channel.textarea.textarea-context-menu.menu-item.translate",
                            format!("{} ({trans_name})", l10n::tr("Translate")),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.translate_message(trans_id, &trans_q, window, cx);
                        })),
                    );
            }
            content = content
                .child(div().mx_1().my_1().h(px(1.)).bg(theme.border))
                .child(
                    row(
                        "composer-menu-spellcheck",
                        "channel.textarea.textarea-context-menu.menu-item-submenu",
                        l10n::tr("Spellcheck"),
                    )
                    .justify_between()
                    .child(Icon::new(AppIcon::CaretRight).size(px(16.)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.sidebar_context_menu = Some(SidebarContextMenu { kind: SidebarMenuKind::ComposerSpellcheck, anchor, category_id: None });
                        cx.notify();
                    })),
                );
            content
        }
        SidebarMenuKind::ComposerSpellcheck => composer_spellcheck_submenu(view, content, theme, cx),
        SidebarMenuKind::ChannelList(guild_id) => {
            let (hide_muted, can_invite) = {
                let state = view.backend.state();
                (
                    state.guild_hides_muted_channels(guild_id),
                    super::invite_modal::can_invite_in_guild(&state, guild_id, view.selected_channel),
                )
            };
            let can_manage = view.can_manage_guild_channels;
            let separator = || primitives::context_menu_separator(theme);
            let mut content = content.flx("ui.action-menu.channel-list-context-menu.menu-group").child(
                row("channel-list-menu-hide-muted", "ui.action-menu.channel-list-context-menu.checkbox-item", l10n::tr("Hide muted channels"))
                    .child(div().flex_none().size(px(16.)).children(
                        hide_muted.then(|| Icon::new(AppIcon::Check).size(px(16.)).text_color(theme.brand)),
                    ))
                    .justify_between()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.toggle_hide_muted_channels(guild_id, cx);
                    })),
            );
            if can_manage {
                content = content
                    .child(separator())
                    .child(
                        row("channel-list-menu-create-channel", "ui.action-menu.channel-list-context-menu.menu-item.create-channel", l10n::tr("Create channel"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_create_channel(None, window, cx);
                            })),
                    )
                    .child(
                        row("channel-list-menu-create-category", "ui.action-menu.channel-list-context-menu.menu-item.create-category", l10n::tr("Create category"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_create_category(window, cx);
                            })),
                    );
            }
            if can_invite {
                content = content.child(separator()).child(
                    row("channel-list-menu-invite", "ui.action-menu.channel-list-context-menu.menu-item.invite-people", l10n::tr("Invite people"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_invite_members(guild_id, window, cx);
                        })),
                );
            }
            content
        }
        SidebarMenuKind::Category(category_id) => {
            let state = view.backend.state();
            let guild_id = state.channels.get(&category_id)?.guild_id?;
            let collapsed = view.category_collapsed(&state, guild_id, category_id);
            let muted = state.is_channel_muted(Some(guild_id), category_id, chrono::Utc::now().timestamp_millis());
            let can_manage = state.can_manage_channel(category_id);
            let can_manage_guild_channels = state.can_manage_guild_channels(guild_id);
            let can_move_up = can_manage_guild_channels
                && super::channel_list::plan_channel_step_move(&state, guild_id, category_id, -1).is_some();
            let can_move_down = can_manage_guild_channels
                && super::channel_list::plan_channel_step_move(&state, guild_id, category_id, 1).is_some();
            let categories: Vec<_> = state.channels.values()
                .filter(|channel| channel.guild_id == Some(guild_id) && channel.kind.is_category() && state.can_view_channel(channel.id))
                .map(|category| category.id).collect();
            let all_collapsed = categories.iter().all(|&id| view.category_collapsed(&state, guild_id, id));
            drop(state);
            let has_unread = view.category_has_unread(category_id);
            content
                .flx("ui.action-menu.category-context-menu.menu-group")
                .child(
                    row("category-menu-mark-read", "ui.action-menu.category-context-menu.menu-item.mark-as-read", l10n::tr("Mark as read"))
                        .when(!has_unread, |row| row.opacity(0.5))
                        .when(has_unread, |row| row.on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.mark_category_read(category_id, cx);
                        }))),
                )
                .child(
                    row("category-menu-collapse", "ui.action-menu.category-context-menu.menu-item.collapse-category",
                        if collapsed { l10n::tr("Expand category") } else { l10n::tr("Collapse category") })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.set_category_collapsed(&[category_id], !collapsed, cx);
                        })),
                )
                .child(
                    row("category-menu-collapse-all", "ui.action-menu.category-context-menu.menu-item.collapse-all-categories",
                        if all_collapsed { l10n::tr("Expand all categories") } else { l10n::tr("Collapse all categories") })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.set_category_collapsed(&categories, !all_collapsed, cx);
                        })),
                )
                .child(
                    row("category-menu-mute", "ui.action-menu.category-context-menu.mute-category-menu-item",
                        if muted { l10n::tr("Unmute category") } else { l10n::tr("Mute category") })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if muted {
                                close_context_menu(view, cx);
                                view.backend.set_channel_muted(Some(guild_id), category_id, false);
                                view.refresh(cx);
                            } else {
                                view.sidebar_context_menu = Some(SidebarContextMenu {
                                    kind: SidebarMenuKind::CategoryMute(category_id), anchor, category_id: None,
                                });
                                cx.notify();
                            }
                        })),
                )
                .when(can_manage, |content| content
                    .when(can_move_up, |content| content.child(
                        row("category-menu-move-up", "ui.action-menu.category-context-menu.menu-item.move-up", l10n::tr("Move up"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                close_context_menu(view, cx);
                                view.move_guild_channel_step(category_id, -1, cx);
                            })),
                    ))
                    .when(can_move_down, |content| content.child(
                        row("category-menu-move-down", "ui.action-menu.category-context-menu.menu-item.move-down", l10n::tr("Move down"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                close_context_menu(view, cx);
                                view.move_guild_channel_step(category_id, 1, cx);
                            })),
                    ))
                    .child(
                        row("category-menu-edit", "ui.action-menu.category-context-menu.edit-category", l10n::tr("Edit category"))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_edit_channel(category_id, window, cx);
                            })),
                    )
                    .child(
                        row("category-menu-delete", "ui.action-menu.category-context-menu.menu-item.delete-category", l10n::tr("Delete category"))
                            .text_color(theme.danger)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                close_context_menu(view, cx);
                                view.open_category_delete(category_id, window, cx);
                            })),
                    ))
                .child(
                    row("category-menu-copy-id", "ui.action-menu.category-context-menu.menu-item.copy-category-id", l10n::tr("Copy category ID"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(category_id.to_string()));
                            close_context_menu(view, cx);
                        })),
                )
        }
        SidebarMenuKind::CategoryMute(category_id) => {
            let guild_id = view.backend.state().channels.get(&category_id)?.guild_id?;
            content.children(super::channel_popouts::MUTE_DURATIONS.into_iter().map(|(_, label, duration, tag)| {
                row(tag, tag, l10n::tr(label)).on_click(cx.listener(move |view, _, _, cx| {
                    close_context_menu(view, cx);
                    view.backend.mute_category(guild_id, category_id, duration);
                    view.set_category_collapsed(&[category_id], true, cx);
                }))
            }))
        }
        SidebarMenuKind::Channel(channel_id) => {
            let (
                guild_id,
                can_manage_guild_channels,
                can_manage_channel,
                can_move_up,
                can_move_down,
                has_category_targets,
            ) = {
                let state = view.backend.state();
                let ch = state.channels.get(&channel_id)?;
                if ch.kind.is_private() || ch.kind.is_thread() || ch.kind.is_category() {
                    return None;
                }
                let guild_id = ch.guild_id?;
                let can_manage_guild_channels = state.can_manage_guild_channels(guild_id);
                let can_manage_channel = state.can_manage_channel(channel_id);
                let can_move_up = can_manage_guild_channels
                    && super::channel_list::plan_channel_step_move(&state, guild_id, channel_id, -1).is_some();
                let can_move_down = can_manage_guild_channels
                    && super::channel_list::plan_channel_step_move(&state, guild_id, channel_id, 1).is_some();
                let has_other_category = state
                    .channels
                    .values()
                    .any(|c| c.guild_id == Some(guild_id) && c.kind.is_category() && Some(c.id) != ch.parent_id);
                let has_category_targets = can_manage_guild_channels && (has_other_category || ch.parent_id.is_some());
                (
                    guild_id,
                    can_manage_guild_channels,
                    can_manage_channel,
                    can_move_up,
                    can_move_down,
                    has_category_targets,
                )
            };
            let _ = guild_id;
            content
                .flx("ui.action-menu.items.channel-menu-data.menu-group")
                .when(can_manage_guild_channels, |content| {
                    content.child(
                        row(
                            "channel-menu-duplicate",
                            "ui.action-menu.items.channel-menu-data.menu-item.duplicate-channel",
                            l10n::tr("Duplicate Channel"),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_duplicate_channel(channel_id, window, cx);
                        })),
                    )
                })
                .when(can_manage_channel, |content| {
                    content.child(
                        row(
                            "channel-menu-edit",
                            "ui.action-menu.items.channel-menu-data.menu-item.edit-channel",
                            l10n::tr("Edit Channel"),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            view.open_edit_channel(channel_id, window, cx);
                        })),
                    )
                })
                .when(can_move_up, |content| {
                    content.child(
                        row(
                            "channel-menu-move-up",
                            "ui.action-menu.items.channel-menu-data.menu-item.move-up",
                            l10n::tr("Move up"),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.move_guild_channel_step(channel_id, -1, cx);
                        })),
                    )
                })
                .when(can_move_down, |content| {
                    content.child(
                        row(
                            "channel-menu-move-down",
                            "ui.action-menu.items.channel-menu-data.menu-item.move-down",
                            l10n::tr("Move down"),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            view.move_guild_channel_step(channel_id, 1, cx);
                        })),
                    )
                })
                .when(has_category_targets, |content| {
                    content.child(
                        row(
                            "channel-menu-move-category",
                            "ui.action-menu.items.channel-menu-data.menu-item.move-category",
                            l10n::tr("Move to category"),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.sidebar_context_menu = Some(SidebarContextMenu {
                                kind: SidebarMenuKind::ChannelMoveCategory(channel_id),
                                anchor,
                                category_id: None,
                            });
                            cx.notify();
                        })),
                    )
                })
                .child(
                    row(
                        "channel-menu-copy-id",
                        "ui.action-menu.items.channel-menu-data.menu-item.copy-channel-id",
                        l10n::tr("Copy Channel ID"),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(channel_id.to_string()));
                        close_context_menu(view, cx);
                    })),
                )
        }
        SidebarMenuKind::ChannelMoveCategory(channel_id) => {
            let (current_parent, categories) = {
                let state = view.backend.state();
                let ch = state.channels.get(&channel_id)?;
                let guild_id = ch.guild_id?;
                if !state.can_manage_guild_channels(guild_id) {
                    return None;
                }
                let mut cats: Vec<(Snowflake, i32, String)> = state
                    .channels
                    .values()
                    .filter(|c| c.guild_id == Some(guild_id) && c.kind.is_category())
                    .map(|c| (c.id, c.position, c.name.clone().unwrap_or_else(|| c.id.to_string())))
                    .collect();
                cats.sort_by_key(|(id, pos, _)| (*pos, *id));
                (ch.parent_id, cats)
            };
            let mut content = content.flx("ui.action-menu.items.channel-menu-data.move-category-menu");
            if current_parent.is_some() {
                content = content.child(
                    row(
                        "channel-move-cat-none",
                        "ui.action-menu.items.channel-menu-data.move-category-none",
                        l10n::tr("No category"),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.move_guild_channel_to_category(channel_id, None, cx);
                    })),
                );
            }
            for (cat_id, _, name) in categories {
                let is_current = current_parent == Some(cat_id);
                let item = menu_row(format!("channel-move-cat-{}", cat_id.0), name, theme)
                    .flx("ui.action-menu.items.channel-menu-data.move-category-item");
                content = content.child(if is_current {
                    item.opacity(0.5).cursor_default()
                } else {
                    item.on_click(cx.listener(move |view, _, _, cx| {
                        close_context_menu(view, cx);
                        view.move_guild_channel_to_category(channel_id, Some(cat_id), cx);
                    }))
                });
            }
            content
        }
        SidebarMenuKind::VoiceInput | SidebarMenuKind::VoiceOutput => {
            let input = menu.kind == SidebarMenuKind::VoiceInput;
            let (devices, selected, volume) = if input {
                (
                    view.audio_devices.input_devices.clone(),
                    view.prefs.data.voice_input_device.clone(),
                    view.prefs.data.voice_input_volume,
                )
            } else {
                (
                    view.audio_devices.output_devices.clone(),
                    view.prefs.data.voice_output_device.clone(),
                    view.prefs.data.voice_output_volume,
                )
            };
            let mut content = content.flx(if input {
                "voice.voice-settings-menus.voice-input-settings-menu.voice-device-settings-menu"
            } else {
                "voice.voice-settings-menus.voice-output-settings-menu.voice-device-settings-menu"
            });
            let heading = |label: String| div().px_2().pt_1().pb_1().text_xs().text_color(theme.muted_foreground).child(label);
            let separator = || primitives::context_menu_separator(theme);
            content = content.child(heading(l10n::tr(if input { "Input device" } else { "Output device" })));
            // A saved device that is no longer plugged in still shows as the selection.
            let mut options: Vec<(Option<String>, String)> = vec![(None, l10n::tr("Default"))];
            options.extend(devices.iter().map(|name| (Some(name.clone()), name.clone())));
            if let Some(name) = selected.as_ref().filter(|name| !devices.contains(name)) {
                options.push((Some(name.clone()), name.clone()));
            }
            for (ix, (device, label)) in options.into_iter().enumerate() {
                let is_selected = device == selected;
                let id = format!("voice-menu-{}-device-{ix}", if input { "input" } else { "output" });
                content = content.child(
                    menu_row(id, label, theme)
                        .when(is_selected, |d| d.text_color(theme.brand))
                        .child(div().flex_none().size(px(16.)).children(
                            is_selected.then(|| Icon::new(AppIcon::Check).size(px(16.)).text_color(theme.brand)),
                        ))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            close_context_menu(view, cx);
                            if input {
                                view.settings_set_voice_input_device(device.clone(), cx);
                            } else {
                                view.settings_set_voice_output_device(device.clone(), cx);
                            }
                        })),
                );
            }
            content = content
                .child(separator())
                .child(heading(format!("{} {volume}%", l10n::tr(if input { "Input volume" } else { "Output volume" }))))
                .child(div().flex().flex_row().gap_1().px_2().pb_1().children([0u16, 50, 100, 150, 200].map(|pct| {
                    div()
                        .id(SharedString::from(format!("voice-menu-volume-{pct}")))
                        .debug_selector(move || format!("voice-menu-volume-{pct}"))
                        .role(Role::Button)
                        .flex_1()
                        .h(px(26.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_xs()
                        .when(volume == pct, |d| d.bg(theme.control_hover_bg).text_color(theme.brand))
                        .hover(|style| style.bg(theme.control_hover_bg))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if input {
                                view.settings_set_voice_input_volume(pct, cx);
                            } else {
                                view.settings_set_voice_output_volume(pct, cx);
                            }
                        }))
                        .child(format!("{pct}%"))
                })))
                .child(separator())
                .child(
                    row("voice-menu-settings", "voice.voice-settings-menus.voice-settings-menu-item", l10n::tr("Voice settings"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            close_context_menu(view, cx);
                            open_settings_tab(view, SettingsTab::VoiceVideo, window, cx);
                        })),
                );
            content
        }
        SidebarMenuKind::Settings => {
            let mut content = content.flx("ui.action-menu.settings-context-menu.menu-group");
            for tab in SETTINGS_MENU_TABS {
                content = content.child(
                    row(tab.debug_selector(), "ui.action-menu.settings-context-menu.menu-item", tab.label())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            close_context_menu(view, cx);
                            open_settings_tab(view, tab, window, cx);
                        })),
                );
            }
            content
        }
    };
    Some(overlay::popover(content, anchor, theme, dismiss))
}

/// A menu row with a dynamic id: the label on the left and room for a trailing icon.
fn menu_row(id: String, label: String, theme: &Theme) -> gpui_kit::Stateful<gpui_kit::Div> {
    let selector = id.clone();
    primitives::context_menu_item_shell(SharedString::from(id), false, false, theme)
        .debug_selector(move || selector.clone())
        .role(Role::Button)
        .aria_label(label.clone())
        .child(div().min_w_0().truncate().child(label))
}

fn open_settings_tab(view: &mut ClientView, tab: SettingsTab, window: &mut Window, cx: &mut Context<ClientView>) {
    if !matches!(view.overlay, Overlay::Settings(_)) {
        view.open_settings(window, cx);
    }
    view.select_settings_tab(tab, cx);
}
