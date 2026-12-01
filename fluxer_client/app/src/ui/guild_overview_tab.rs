//! Server settings Overview page (`Overlay::GuildOverview`).

use fluxer_client_core::state::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{AnyElement, Context, FontWeight, Window, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::theme::Theme;
use crate::ui::overlay::{self, Overlay};
use crate::ui::l10n;

pub struct GuildOverviewModal {
    pub guild_id: Snowflake,
}

impl ClientView {
    pub(crate) fn open_guild_overview(&mut self, guild_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        if !self.backend.state().can_manage_guild(guild_id) {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        self.overlay = Overlay::GuildOverview(GuildOverviewModal { guild_id });
        let _ = window;
        cx.notify();
    }
}

/// Inactive "Overview" tab shown in sibling server-settings sidebars.
pub fn overview_tab(guild_id: Snowflake, theme: &Theme, cx: &mut Context<ClientView>) -> impl IntoElement {
    div()
        .id("guild-settings-tab-overview")
        .debug_selector(|| "guild-settings-tab-overview".to_owned())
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
        .on_click(cx.listener(move |this, _, window, cx| this.open_guild_overview(guild_id, window, cx)))
        .child(Icon::new(AppIcon::Gear).small())
        .child(div().text_sm().truncate().child(l10n::tr("Overview")))
}

pub fn render(view: &ClientView, modal: &GuildOverviewModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let state = view.backend.state();
    let guild_id = modal.guild_id;
    let can_roles = state.can_manage_guild_roles(guild_id);
    let can_members = crate::ui::guild_members_modal::can_search_members(&state, guild_id);
    let can_bans = state.can_ban_members(guild_id);
    drop(state);

    let sidebar = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_1()
                .min_h_0()
                .px_3()
                .py_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .id("guild-settings-tab-overview")
                        .debug_selector(|| "guild-settings-tab-overview".to_owned())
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
                        .child(Icon::new(AppIcon::Gear).small())
                        .child(div().text_sm().truncate().child(l10n::tr("Overview"))),
                )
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
                .child(crate::ui::guild_invites_tab::invites_tab(guild_id, theme, cx))
                .when(can_members, |d| d.child(crate::ui::guild_members_modal::members_tab(theme, cx)))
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
                Button::new("guild-overview-close")
                    .ghost()
                    .small()
                    .w_full()
                    .label(l10n::tr("Close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        );

    let body = div().text_sm().text_color(theme.muted_foreground).child(l10n::tr("Overview"));
    let view = cx.weak_entity();
    overlay::settings_modal(sidebar, l10n::tr("Overview").into(), body, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}
