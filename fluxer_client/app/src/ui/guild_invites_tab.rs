//! Server settings Invites page (`Overlay::GuildInvites`, `GuildInvitesTab.tsx`).

use crate::ui::alert_center::alert_margin_top;
use std::collections::HashSet;

use fluxer_client_core::rest::GuildInviteMetadata;
use fluxer_client_core::state::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _};
use gpui_kit::{AnyElement, ClipboardItem, Context, FontWeight, Window, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::theme::Theme;
use crate::ui::overlay::{self, Overlay};
use crate::ui::l10n;

pub struct GuildInvitesModal {
    pub seq: u64,
    pub guild_id: Snowflake,
    pub invites: Vec<GuildInviteMetadata>,
    pub loading: bool,
    pub error: Option<String>,
    pub show_created: bool,
    pub copied_code: Option<String>,
    pub pausing: bool,
    pub pause_seq: Option<u64>,
    pub revoking: HashSet<String>,
}

impl ClientView {
    pub(crate) fn open_guild_invites(&mut self, guild_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        if !self.backend.state().can_manage_guild(guild_id) {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let seq = self.next_invite_seq();
        self.overlay = Overlay::GuildInvites(GuildInvitesModal {
            seq,
            guild_id,
            invites: Vec::new(),
            loading: true,
            error: None,
            show_created: false,
            copied_code: None,
            pausing: false,
            pause_seq: None,
            revoking: HashSet::new(),
        });
        self.backend.list_guild_invites(seq, guild_id);
        let _ = window;
        cx.notify();
    }

    pub(crate) fn refresh_guild_invites(&mut self, cx: &mut Context<Self>) {
        let next_seq = self.next_invite_seq();
        let guild_id = {
            let Overlay::GuildInvites(modal) = &mut self.overlay else { return };
            modal.seq = next_seq;
            modal.loading = true;
            modal.error = None;
            modal.guild_id
        };
        self.backend.list_guild_invites(next_seq, guild_id);
        cx.notify();
    }

    pub(crate) fn toggle_invite_date_mode(&mut self, cx: &mut Context<Self>) {
        let Overlay::GuildInvites(modal) = &mut self.overlay else { return };
        modal.show_created = !modal.show_created;
        cx.notify();
    }

    pub(crate) fn copy_guild_invite_code(&mut self, code: String, cx: &mut Context<Self>) {
        if self.prefs.data.streamer_mode.should_hide_invite_links() {
            return;
        }
        let url = self.backend.invite_url(&code);
        if let Overlay::GuildInvites(modal) = &mut self.overlay {
            modal.copied_code = Some(code);
        }
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        cx.notify();
    }

    pub(crate) fn confirm_toggle_invites_paused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (guild_id, currently_paused) = {
            let Overlay::GuildInvites(modal) = &self.overlay else { return };
            if modal.pausing {
                return;
            }
            let paused = self.backend.state().guilds.get(&modal.guild_id).is_some_and(|g| g.invites_disabled);
            (modal.guild_id, paused)
        };
        let target_disabled = !currently_paused;
        let title = if target_disabled {
            l10n::tr("Pause invites")
        } else {
            l10n::tr("Enable invites")
        };
        let desc = if target_disabled {
            l10n::tr("Members won't be able to join this community using invite links until you enable invites again.")
        } else {
            l10n::tr("People with valid invite links will be able to join this community again.")
        };
        let ok_label = title.clone();
        let handle = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, window, _| {
            let handle = handle.clone();
            alert
                .confirm()
                .margin_top(alert_margin_top(window, &desc, 0.0))
                .title(title.clone())
                .description(desc.clone())
                .ok_text(ok_label.clone())
                .on_ok(move |_, _, cx| {
                    let _ = handle.update(cx, |view, cx| {
                        view.submit_toggle_invites_paused(guild_id, target_disabled, cx);
                    });
                    true
                })
        });
    }

    pub(crate) fn submit_toggle_invites_paused(&mut self, guild_id: Snowflake, disabled: bool, cx: &mut Context<Self>) {
        let next_seq = self.next_invite_seq();
        if let Overlay::GuildInvites(modal) = &mut self.overlay {
            if modal.guild_id != guild_id {
                return;
            }
            modal.pausing = true;
            modal.pause_seq = Some(next_seq);
            modal.error = None;
        }
        self.backend.set_guild_invites_disabled(next_seq, guild_id, disabled);
        cx.notify();
    }

    /// T3 confirmation dialog before revoking an invite (`DELETE /invites/{code}`).
    pub(crate) fn confirm_revoke_invite(&mut self, code: String, window: &mut Window, cx: &mut Context<Self>) {
        let guild_id = {
            let Overlay::GuildInvites(modal) = &self.overlay else { return };
            if modal.revoking.contains(&code) {
                return;
            }
            modal.guild_id
        };
        let handle = cx.weak_entity();
        let code_for_ok = code.clone();
        let title = l10n::tr("Revoke invite");
        let desc = format!("{} ({code})", l10n::tr("Delete this invite? Can't be undone."));
        let ok_label = l10n::tr("Revoke");
        window.open_alert_dialog(cx, move |alert, window, _| {
            let handle = handle.clone();
            let code_for_ok = code_for_ok.clone();
            alert
                .confirm()
                .margin_top(alert_margin_top(window, &desc, 0.0))
                .title(title.clone())
                .description(desc.clone())
                .ok_text(ok_label.clone())
                .on_ok(move |_, _, cx| {
                    let _ = handle.update(cx, |view, cx| {
                        view.submit_revoke_invite(guild_id, code_for_ok.clone(), cx);
                    });
                    true
                })
        });
    }

    pub(crate) fn submit_revoke_invite(&mut self, guild_id: Snowflake, code: String, cx: &mut Context<Self>) {
        let next_seq = self.next_invite_seq();
        if let Overlay::GuildInvites(modal) = &mut self.overlay {
            if modal.guild_id != guild_id {
                return;
            }
            modal.revoking.insert(code.clone());
            modal.error = None;
        }
        self.backend.delete_invite(next_seq, guild_id, code);
        cx.notify();
    }
}

/// Inactive "Invites" tab shown in sibling server-settings sidebars.
pub fn invites_tab(guild_id: Snowflake, theme: &Theme, cx: &mut Context<ClientView>) -> impl IntoElement {
    div()
        .id("guild-settings-tab-invites")
        .debug_selector(|| "guild-settings-tab-invites".to_owned())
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
        .on_click(cx.listener(move |this, _, window, cx| this.open_guild_invites(guild_id, window, cx)))
        .child(Icon::new(AppIcon::LinkSimple).small())
        .child(div().text_sm().truncate().child(l10n::tr("Invites")))
}

fn format_invite_timestamp(ts: Option<&str>, empty_label: &str) -> String {
    let Some(raw) = ts.filter(|s| !s.is_empty()) else {
        return empty_label.to_owned();
    };
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        dt.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()
    } else {
        raw.to_owned()
    }
}

pub fn render(view: &ClientView, modal: &GuildInvitesModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let state = view.backend.state();
    let guild_id = modal.guild_id;
    let invites_paused = state.guilds.get(&guild_id).is_some_and(|g| g.invites_disabled);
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
                .child(crate::ui::guild_overview_tab::overview_tab(guild_id, theme, cx))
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
                .child(
                    div()
                        .id("guild-settings-tab-invites")
                        .debug_selector(|| "guild-settings-tab-invites".to_owned())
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
                        .child(Icon::new(AppIcon::LinkSimple).small())
                        .child(div().text_sm().truncate().child(l10n::tr("Invites"))),
                )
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
                Button::new("guild-invites-close")
                    .ghost()
                    .small()
                    .w_full()
                    .label(l10n::tr("Close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        );

    let pause_btn = if invites_paused {
        Button::new("guild-invites-pause-btn")
            .primary()
            .small()
            .disabled(modal.pausing)
            .label(l10n::tr("Enable invites"))
            .on_click(cx.listener(|this, _, window, cx| this.confirm_toggle_invites_paused(window, cx)))
    } else {
        Button::new("guild-invites-pause-btn")
            .danger()
            .small()
            .disabled(modal.pausing)
            .label(l10n::tr("Pause invites"))
            .on_click(cx.listener(|this, _, window, cx| this.confirm_toggle_invites_paused(window, cx)))
    };

    let date_header = if modal.show_created {
        l10n::tr("Created")
    } else {
        l10n::tr("Expires")
    };

    let toolbar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("View all invites for this community.")),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div().debug_selector(|| "guild-invites-date-toggle".to_owned()).child(
                        Button::new("guild-invites-date-toggle")
                            .ghost()
                            .small()
                            .label(if modal.show_created {
                                l10n::tr("Showing: Created")
                            } else {
                                l10n::tr("Showing: Expires")
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_invite_date_mode(cx))),
                    ),
                )
                .child(
                    div().debug_selector(|| "guild-invites-refresh-btn".to_owned()).child(
                        Button::new("guild-invites-refresh-btn")
                            .ghost()
                            .small()
                            .disabled(modal.loading)
                            .label(l10n::tr("Refresh"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_guild_invites(cx))),
                    ),
                )
                .child(div().debug_selector(|| "guild-invites-pause-btn".to_owned()).child(pause_btn)),
        );

    let header_row = div()
        .px_3()
        .py_1p5()
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted_foreground)
        .child(div().w(px(150.)).truncate().child(l10n::tr("Inviter")))
        .child(div().w(px(120.)).truncate().child(l10n::tr("Channel")))
        .child(div().flex_1().min_w(px(110.)).truncate().child(l10n::tr("Code")))
        .child(div().w(px(72.)).truncate().child(l10n::tr("Uses")))
        .child(div().w(px(130.)).truncate().child(date_header))
        .child(div().w(px(88.)).child(""));

    let hide_invites = view.prefs.data.streamer_mode.should_hide_invite_links();
    let mut rows = div().id("guild-invites-list").flex().flex_col().max_h(px(460.)).overflow_y_scroll();

    if modal.loading && modal.invites.is_empty() {
        rows = rows.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(l10n::tr("Loading…")));
    } else if let Some(err) = &modal.error
        && modal.invites.is_empty()
    {
        rows = rows.child(
            div()
                .p_4()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(l10n::tr("Failed to load invites")))
                .child(div().text_xs().text_color(theme.danger).child(err.clone()))
                .child(
                    Button::new("guild-invites-retry")
                        .primary()
                        .small()
                        .label(l10n::tr("Try again"))
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_guild_invites(cx))),
                ),
        );
    } else if modal.invites.is_empty() {
        rows = rows.child(
            div()
                .p_4()
                .debug_selector(|| "guild-invites-empty".to_owned())
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(l10n::tr("No invite links")),
        );
    } else {
        for (idx, inv) in modal.invites.iter().enumerate() {
            let code = inv.code.clone();
            let code_copy = code.clone();
            let code_revoke = code.clone();
            let inviter_name = inv
                .inviter
                .as_ref()
                .map(|u| u.display_name().to_owned())
                .unwrap_or_else(|| l10n::tr("Unknown"));
            let ch_label = inv
                .channel_name
                .as_deref()
                .map(|n| format!("#{n}"))
                .unwrap_or_else(|| "—".to_owned());
            let uses_label = if inv.max_uses == 0 {
                inv.uses.to_string()
            } else {
                format!("{} / {}", inv.uses, inv.max_uses)
            };
            let date_label = if modal.show_created {
                format_invite_timestamp(inv.created_at.as_deref(), "—")
            } else {
                format_invite_timestamp(inv.expires_at.as_deref(), &l10n::tr("Never"))
            };
            let copied = modal.copied_code.as_deref() == Some(code.as_str());
            let revoking = modal.revoking.contains(&code);
            let revoke_sel = format!("guild-invite-revoke-{idx}");
            let copy_sel = format!("guild-invite-copy-{idx}");

            rows = rows.child(
                div()
                    .id(("guild-invite-row", idx))
                    .debug_selector(move || format!("guild-invite-row-{idx}"))
                    .h(px(36.))
                    .px_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .hover(|s| s.bg(theme.hover_bg))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(div().w(px(150.)).truncate().child(inviter_name))
                    .child(div().w(px(120.)).truncate().text_color(theme.muted_foreground).child(ch_label))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(110.))
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(if hide_invites { "••••••••".to_owned() } else { code }),
                    )
                    .child(div().w(px(72.)).truncate().text_color(theme.muted_foreground).child(uses_label))
                    .child(div().w(px(130.)).truncate().text_xs().text_color(theme.muted_foreground).child(date_label))
                    .child(
                        div()
                            .w(px(88.))
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_1()
                            .child(
                                div().debug_selector(move || copy_sel.clone()).child(
                                    Button::new(("guild-invite-copy", idx))
                                        .ghost()
                                        .small()
                                        .disabled(hide_invites)
                                        .icon(AppIcon::Copy)
                                        .accessibility_label(if copied { l10n::tr("Copied") } else { l10n::tr("Copy") })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_guild_invite_code(code_copy.clone(), cx);
                                        })),
                                ),
                            )
                            .child(
                                div().debug_selector(move || revoke_sel.clone()).child(
                                    Button::new(("guild-invite-revoke", idx))
                                        .ghost()
                                        .small()
                                        .disabled(revoking)
                                        .icon(AppIcon::Trash)
                                        .accessibility_label(l10n::tr("Revoke invite"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.confirm_revoke_invite(code_revoke.clone(), window, cx);
                                        })),
                                ),
                            ),
                    ),
            );
        }
    }

    let body = div()
        .id("guild-invites-modal")
        .debug_selector(|| "guild-invites-modal".to_owned())
        .flex()
        .flex_col()
        .gap_3()
        .child(toolbar)
        .when(invites_paused, |d| {
            d.child(
                div()
                    .debug_selector(|| "guild-invites-paused-notice".to_owned())
                    .px_3()
                    .py_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.alert_warning)
                    .bg(theme.background_secondary)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(AppIcon::WarningFill).small().text_color(theme.alert_warning))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(l10n::tr("Invites are currently paused for this community.")),
                    ),
            )
        })
        .when_some(modal.error.clone().filter(|_| !modal.invites.is_empty()), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(
            div()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background_secondary)
                .flex()
                .flex_col()
                .child(header_row)
                .child(rows),
        );

    let view = cx.weak_entity();
    overlay::settings_modal(sidebar, l10n::tr("Invites").into(), body, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}
