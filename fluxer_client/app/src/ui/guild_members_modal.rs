//! Server settings Members page (`Overlay::GuildMembers`): server-side member search
//! (`POST /guilds/{g}/members-search`) with a name/nickname query and a role filter,
//! mirroring `guild_members_page/MembersTableView.tsx` and `SearchApi.ts`.

use std::time::Duration;

use fluxer_client_core::rest::{GuildMemberSearchHit, GuildMemberSearchRequest, GuildMemberSearchResponse};
use fluxer_client_core::state::{ClientState, Snowflake, bits};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, Focusable as _, FontWeight, SharedString, Subscription,
    Task, Window, div, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::theme::Theme;
use crate::ui::overlay::Overlay;
use crate::ui::{l10n, overlay};

pub const MEMBERS_CONTEXT: &str = "GuildMembersModal";
/// Rows per page (official `MembersTableView` page size).
pub const MEMBERS_PAGE_SIZE: u32 = 25;
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);

/// Same OR gate as `GuildMemberSearchController.ts`.
pub fn can_search_members(state: &ClientState, guild_id: Snowflake) -> bool {
    let perms = state.guild_permissions(guild_id);
    [
        bits::ADMINISTRATOR,
        bits::MANAGE_GUILD,
        bits::MANAGE_ROLES,
        bits::MANAGE_NICKNAMES,
        bits::BAN_MEMBERS,
        bits::MODERATE_MEMBERS,
        bits::KICK_MEMBERS,
    ]
    .into_iter()
    .any(|bit| perms & bit != 0)
}

pub struct GuildMembersModal {
    pub seq: u64,
    pub guild_id: Snowflake,
    pub search_input: Entity<InputState>,
    /// Members must hold every listed role (server semantics), at most 10.
    pub role_filter: Vec<Snowflake>,
    pub page: u32,
    pub members: Vec<GuildMemberSearchHit>,
    pub total: u64,
    pub indexing: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub focus: FocusHandle,
    debounce: Option<Task<()>>,
    _subscription: Subscription,
}

impl GuildMembersModal {
    pub fn focus_search(&self, window: &mut Window, cx: &mut gpui_kit::App) {
        let focus = self.search_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Request for the current query, role filter and page.
    pub fn request(&self, cx: &gpui_kit::App) -> GuildMemberSearchRequest {
        let query = self.search_input.read(cx).value().trim().to_owned();
        GuildMemberSearchRequest {
            query: (!query.is_empty()).then_some(query),
            limit: MEMBERS_PAGE_SIZE,
            offset: self.page * MEMBERS_PAGE_SIZE,
            role_ids: self.role_filter.iter().map(ToString::to_string).collect(),
            sort_by: Some("joinedAt"),
            sort_order: Some("desc"),
        }
    }
}

impl ClientView {
    pub(crate) fn open_guild_members(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let crate::view_model::Place::Guild(guild_id) = self.place else { return };
        if !can_search_members(&self.backend.state(), guild_id) {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let seq = self.next_moderation_seq();
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Search by username or ID")));
        let subscription = cx.subscribe_in(&search_input, window, |this: &mut Self, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.schedule_member_search(cx);
            }
        });
        let focus_input = search_input.read(cx).focus_handle(cx);
        self.overlay = Overlay::GuildMembers(GuildMembersModal {
            seq,
            guild_id,
            search_input,
            role_filter: Vec::new(),
            page: 0,
            members: Vec::new(),
            total: 0,
            indexing: false,
            loading: false,
            error: None,
            focus: cx.focus_handle(),
            debounce: None,
            _subscription: subscription,
        });
        window.focus(&focus_input, cx);
        self.run_member_search(cx);
        cx.notify();
    }

    /// Restart the 300 ms debounce; typing resets to the first page.
    fn schedule_member_search(&mut self, cx: &mut Context<Self>) {
        let Overlay::GuildMembers(modal) = &mut self.overlay else { return };
        modal.page = 0;
        modal.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |view, cx| view.run_member_search(cx));
        }));
    }

    /// Send the search for the modal's current query/filter/page.
    pub(crate) fn run_member_search(&mut self, cx: &mut Context<Self>) {
        let guild_id = {
            let Overlay::GuildMembers(modal) = &self.overlay else { return };
            modal.guild_id
        };
        if !can_search_members(&self.backend.state(), guild_id) {
            if let Overlay::GuildMembers(modal) = &mut self.overlay {
                modal.loading = false;
                modal.error = Some("Missing permission to view members.".to_owned());
                cx.notify();
            }
            return;
        }
        let seq = self.next_moderation_seq();
        let request = {
            let Overlay::GuildMembers(modal) = &mut self.overlay else { return };
            modal.seq = seq;
            modal.loading = true;
            modal.error = None;
            modal.request(cx)
        };
        self.backend.search_guild_members(seq, guild_id, request);
        cx.notify();
    }

    pub(crate) fn toggle_member_role_filter(&mut self, role: Snowflake, cx: &mut Context<Self>) {
        let Overlay::GuildMembers(modal) = &mut self.overlay else { return };
        if let Some(i) = modal.role_filter.iter().position(|r| *r == role) {
            modal.role_filter.remove(i);
        } else if modal.role_filter.len() < fluxer_client_core::rest::MAX_MEMBER_SEARCH_ROLES {
            modal.role_filter.push(role);
        } else {
            return;
        }
        modal.page = 0;
        self.run_member_search(cx);
    }

    pub(crate) fn member_search_page(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Overlay::GuildMembers(modal) = &mut self.overlay else { return };
        let last = (modal.total.saturating_sub(1) / u64::from(MEMBERS_PAGE_SIZE)) as u32;
        let next = if forward { modal.page.saturating_add(1).min(last) } else { modal.page.saturating_sub(1) };
        if next == modal.page || modal.loading {
            return;
        }
        modal.page = next;
        self.run_member_search(cx);
    }

    /// Applies a search response if it belongs to the latest request.
    pub(crate) fn finish_member_search(
        &mut self,
        seq: u64,
        guild_id: Snowflake,
        result: Result<GuildMemberSearchResponse, String>,
        cx: &mut Context<Self>,
    ) {
        let Overlay::GuildMembers(modal) = &mut self.overlay else { return };
        if modal.seq != seq || modal.guild_id != guild_id {
            return;
        }
        modal.loading = false;
        match result {
            Ok(resp) => {
                modal.members = resp.members;
                modal.total = resp.total_result_count;
                modal.indexing = resp.indexing;
                modal.error = None;
            }
            Err(err) => modal.error = Some(err),
        }
        cx.notify();
    }
}

fn section_label(label: String, theme: &Theme) -> gpui_kit::Div {
    div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(label)
}

/// Inactive "Members" tab shown in the sibling server-settings sidebars (Roles, Bans).
pub fn members_tab(theme: &Theme, cx: &mut Context<ClientView>) -> impl IntoElement {
    div()
        .id("guild-settings-tab-members")
        .debug_selector(|| "guild-settings-tab-members".to_owned())
        .px_2()
        .py(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(theme.muted_foreground)
        .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .on_click(cx.listener(|this, _, window, cx| this.open_guild_members(window, cx)))
        .child(Icon::new(AppIcon::UsersThree).small())
        .child(div().text_sm().truncate().child(l10n::tr("Members")))
}

fn member_row(
    hit: &GuildMemberSearchHit,
    roles: &[(Snowflake, String)],
    guild_id: Snowflake,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let uid: u64 = hit.user_id.parse().unwrap_or_default();
    let view = cx.weak_entity();
    let menu_view = cx.weak_entity();
    let role_names: Vec<&str> = hit
        .role_ids
        .iter()
        .filter_map(|id| id.parse::<u64>().ok())
        .filter_map(|id| roles.iter().find(|(rid, _)| rid.0 == id).map(|(_, name)| name.as_str()))
        .collect();
    let mut subtitle = hit.username.clone();
    if let Some(d) = hit.discriminator.as_deref().filter(|d| !d.is_empty() && *d != "0000") {
        subtitle = format!("{subtitle}#{d}");
    }
    if !role_names.is_empty() {
        subtitle = format!("{subtitle} · {}", role_names.join(", "));
    }
    div()
        .id(("member-row", uid))
        .debug_selector(move || format!("guild-member-row-{uid}"))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .cursor_pointer()
        .hover(|s| s.bg(theme.muted))
        .on_mouse_down(gpui_kit::MouseButton::Right, move |ev, _, cx| {
            cx.stop_propagation();
            let _ = menu_view.update(cx, |v, cx| v.open_member_context_menu_over_modal(Snowflake(uid), ev.position, cx));
        })
        .on_click(move |ev, window, cx| {
            let pos = ev.position();
            let _ = view.update(cx, |v, cx| v.open_profile_over_modal(Snowflake(uid), Some(guild_id), pos, window, cx));
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(hit.display_name().to_owned()))
                .child(div().truncate().text_xs().text_color(theme.muted_foreground).child(subtitle)),
        )
        .when(hit.is_bot, |d| {
            d.child(div().text_xs().text_color(theme.muted_foreground).child(l10n::tr("BOT")))
        })
        .into_any_element()
}

pub fn render(view: &ClientView, modal: &GuildMembersModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let state = view.backend.state();
    let guild_id = modal.guild_id;
    let mut roles: Vec<(i32, Snowflake, String)> = state
        .guilds
        .get(&guild_id)
        .map(|g| {
            g.roles.values().filter(|r| r.id != guild_id).map(|r| (r.position, r.id, r.name.clone())).collect()
        })
        .unwrap_or_default();
    roles.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let roles: Vec<(Snowflake, String)> = roles.into_iter().map(|(_, id, name)| (id, name)).collect();
    let can_manage_guild = state.can_manage_guild(guild_id);
    let can_roles = state.can_manage_guild_roles(guild_id);
    let can_bans = state.can_ban_members(guild_id);
    drop(state);

    let mut role_row = div().flex().flex_row().flex_wrap().gap_1();
    for (rid, name) in &roles {
        let rid = *rid;
        role_row = role_row.child(
            div().debug_selector(move || format!("guild-members-role-{}", rid.0)).child(
                Button::new(("guild-members-role", rid.0))
                    .ghost()
                    .small()
                    .selected(modal.role_filter.contains(&rid))
                    .label(name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_member_role_filter(rid, cx))),
            ),
        );
    }

    let mut list = div().id("guild-members-list").flex().flex_col().max_h(px(420.)).overflow_y_scroll().gap_2();
    if modal.loading && modal.members.is_empty() {
        list = list.child(div().py_3().text_xs().text_color(theme.muted_foreground).child(l10n::tr("Loading…")));
    } else if modal.members.is_empty() {
        list = list.child(div().py_3().text_xs().text_color(theme.muted_foreground).child(l10n::tr("No results")));
    } else {
        for hit in &modal.members {
            list = list.child(member_row(hit, &roles, guild_id, theme, cx));
        }
    }

    let start = u64::from(modal.page) * u64::from(MEMBERS_PAGE_SIZE);
    let shown_end = start + modal.members.len() as u64;
    let range = if modal.members.is_empty() {
        format!("0 / {}", modal.total)
    } else {
        format!("{}–{} / {}", start + 1, shown_end, modal.total)
    };
    let has_prev = modal.page > 0;
    let has_next = shown_end < modal.total;

    let sidebar = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_1()
                .min_h_0()
                .px_2()
                .py_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().px_2().child(section_label(l10n::tr("Community Settings"), theme)))
                .when(can_manage_guild, |d| {
                    d.child(crate::ui::guild_overview_tab::overview_tab(guild_id, theme, cx))
                })
                .when(can_roles, |d| {
                    d.child(
                        div()
                            .id("guild-settings-tab-roles")
                            .debug_selector(|| "guild-settings-tab-roles".to_owned())
                            .px_2()
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_access(crate::ui::access::Scope::Guild(guild_id), window, cx);
                            }))
                            .child(Icon::new(AppIcon::SlidersHorizontal).small())
                            .child(div().text_sm().truncate().child(l10n::tr("Roles"))),
                    )
                })
                .when(can_manage_guild, |d| {
                    d.child(crate::ui::guild_invites_tab::invites_tab(guild_id, theme, cx))
                })
                .child(
                    div()
                        .id("guild-settings-tab-members")
                        .debug_selector(|| "guild-settings-tab-members".to_owned())
                        .px_2()
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(theme.accent)
                        .text_color(theme.foreground)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(AppIcon::UsersThree).small())
                        .child(div().text_sm().truncate().child(l10n::tr("Members"))),
                )
                .when(can_bans, |d| {
                    d.child(
                        div()
                            .id("guild-settings-tab-bans")
                            .debug_selector(|| "guild-settings-tab-bans".to_owned())
                            .px_2()
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .on_click(cx.listener(|this, _, window, cx| this.open_guild_bans(window, cx)))
                            .child(Icon::new(AppIcon::Prohibit).small())
                            .child(div().text_sm().truncate().child(l10n::tr("Bans"))),
                    )
                }),
        )
        .child(
            div().flex_none().px_3().py_3().border_t_1().border_color(theme.border).child(
                div().debug_selector(|| "guild-members-close".to_owned()).child(
                    Button::new("guild-members-close")
                        .ghost()
                        .small()
                        .w_full()
                        .label(l10n::tr("Close"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                ),
            ),
        );

    let body = div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .p_4()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background_secondary)
                .flex()
                .flex_col()
                .gap_3()
                .child(div().debug_selector(|| "guild-members-search".to_owned()).child(Input::new(&modal.search_input).small()))
                .when(!roles.is_empty(), |d| {
                    d.child(section_label(l10n::tr("Roles"), theme)).child(role_row)
                })
                .child(list)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(div().text_xs().text_color(theme.muted_foreground).child(range))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_1()
                                .child(
                                    div().debug_selector(|| "guild-members-prev".to_owned()).child(
                                        Button::new("guild-members-prev")
                                            .ghost()
                                            .small()
                                            .disabled(!has_prev || modal.loading)
                                            .label(l10n::tr("Previous"))
                                            .on_click(cx.listener(|this, _, _, cx| this.member_search_page(false, cx))),
                                    ),
                                )
                                .child(
                                    div().debug_selector(|| "guild-members-next".to_owned()).child(
                                        Button::new("guild-members-next")
                                            .ghost()
                                            .small()
                                            .disabled(!has_next || modal.loading)
                                            .label(l10n::tr("Next"))
                                            .on_click(cx.listener(|this, _, _, cx| this.member_search_page(true, cx))),
                                    ),
                                ),
                        ),
                ),
        )
        .when(modal.indexing, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(l10n::tr("The member list is still being indexed; results may be incomplete.")),
            )
        })
        .when_some(modal.error.clone(), |d, err| d.child(div().text_xs().text_color(theme.danger).child(err)));

    let view = cx.weak_entity();
    div()
        .id("guild-members-modal")
        .debug_selector(|| "guild-members-modal".to_owned())
        .key_context(MEMBERS_CONTEXT)
        .track_focus(&modal.focus)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            // While a profile popout sits on top of this modal, Escape only closes the profile.
            if this.is_stacked_over_modal() {
                this.dismiss_profile(window, cx);
            } else {
                this.close_overlay(window, cx);
            }
        }))
        .child(overlay::settings_modal(
            sidebar,
            SharedString::from(l10n::tr("Members")),
            body,
            theme,
            move |window, cx| {
                let _ = view.update(cx, |v, cx| {
                    if v.is_stacked_over_modal() {
                        v.dismiss_profile(window, cx);
                    } else {
                        v.close_overlay(window, cx);
                    }
                });
            },
        ))
        .into_any_element()
}
