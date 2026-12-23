//! Community settings Activity Log page (`Overlay::GuildAuditLog`, `GuildAuditLogTab.tsx`).

use std::collections::BTreeMap;

use fluxer_client_core::rest::{GuildAuditLogEntry, GuildAuditLogPage, audit_log_action_label};
use fluxer_client_core::state::{Snowflake, bits};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{AnyElement, Context, Entity, FontWeight, SharedString, Subscription, Window, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::overlay::{self, Overlay};

const PAGE_LIMIT: usize = 50;

pub struct GuildAuditLogModal {
    pub seq: u64,
    pub guild_id: Snowflake,
    pub entries: Vec<GuildAuditLogEntry>,
    pub users: BTreeMap<String, String>,
    pub loading: bool,
    pub has_more: bool,
    pub error: Option<String>,
    pub action_filter: Option<u16>,
    pub search_input: Entity<InputState>,
    _subscription: Subscription,
}

pub fn can_view_audit_log(view: &ClientView, guild_id: Snowflake) -> bool {
    view.backend.state().guild_permissions(guild_id) & bits::VIEW_AUDIT_LOG != 0
}

impl ClientView {
    pub(crate) fn open_guild_audit_log(&mut self, guild_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        if !can_view_audit_log(self, guild_id) {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Filter activity log")));
        let subscription = cx.subscribe_in(&search_input, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let seq = self.next_invite_seq();
        self.overlay = Overlay::GuildAuditLog(GuildAuditLogModal {
            seq,
            guild_id,
            entries: Vec::new(),
            users: BTreeMap::new(),
            loading: true,
            has_more: false,
            error: None,
            action_filter: None,
            search_input,
            _subscription: subscription,
        });
        self.backend.list_guild_audit_logs(seq, guild_id, None, None, false);
        cx.notify();
    }

    pub(crate) fn refresh_guild_audit_log(&mut self, cx: &mut Context<Self>) {
        let next_seq = self.next_invite_seq();
        let (guild_id, action_filter) = {
            let Overlay::GuildAuditLog(modal) = &mut self.overlay else { return };
            modal.seq = next_seq;
            modal.loading = true;
            modal.error = None;
            (modal.guild_id, modal.action_filter)
        };
        self.backend
            .list_guild_audit_logs(next_seq, guild_id, None, action_filter, false);
        cx.notify();
    }

    pub(crate) fn load_more_guild_audit_log(&mut self, cx: &mut Context<Self>) {
        let next_seq = self.next_invite_seq();
        let (guild_id, before, action_filter) = {
            let Overlay::GuildAuditLog(modal) = &mut self.overlay else { return };
            if modal.loading || !modal.has_more {
                return;
            }
            let Some(last_id) = modal.entries.last().map(|e| e.id.clone()) else { return };
            modal.seq = next_seq;
            modal.loading = true;
            modal.error = None;
            (modal.guild_id, last_id, modal.action_filter)
        };
        self.backend
            .list_guild_audit_logs(next_seq, guild_id, Some(before), action_filter, true);
        cx.notify();
    }

    pub(crate) fn guild_audit_logs_loaded(
        &mut self,
        seq: u64,
        guild_id: Snowflake,
        append: bool,
        result: Result<GuildAuditLogPage, String>,
        cx: &mut Context<Self>,
    ) {
        let Overlay::GuildAuditLog(modal) = &mut self.overlay else { return };
        if modal.guild_id != guild_id || modal.seq != seq {
            return;
        }
        modal.loading = false;
        match result {
            Ok(page) => {
                modal.has_more = page.entries.len() >= PAGE_LIMIT;
                for (id, name) in page.users {
                    modal.users.insert(id, name);
                }
                if append {
                    modal.entries.extend(page.entries);
                } else {
                    modal.entries = page.entries;
                }
                modal.error = None;
            }
            Err(err) => modal.error = Some(err),
        }
        cx.notify();
    }
}

fn format_change_value(value: Option<&serde_json::Value>) -> String {
    match value {
        None | Some(serde_json::Value::Null) => "none".to_owned(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn change_summary(entry: &GuildAuditLogEntry) -> Option<String> {
    if entry.changes.is_empty() {
        return None;
    }
    let parts: Vec<String> = entry
        .changes
        .iter()
        .take(4)
        .map(|c| format!("{}: {} -> {}", c.key, format_change_value(c.old_value.as_ref()), format_change_value(c.new_value.as_ref())))
        .collect();
    Some(parts.join(" · "))
}

pub fn render(view: &ClientView, modal: &GuildAuditLogModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let guild_id = modal.guild_id;
    let can_manage = view.backend.state().can_manage_guild(guild_id);
    let can_webhooks = view.backend.state().guild_permissions(guild_id) & bits::MANAGE_WEBHOOKS != 0;
    let query = modal.search_input.read(cx).value().trim().to_lowercase();
    let shown: Vec<&GuildAuditLogEntry> = modal
        .entries
        .iter()
        .filter(|entry| {
            if query.is_empty() {
                return true;
            }
            let actor = entry
                .user_id
                .as_deref()
                .and_then(|id| modal.users.get(id))
                .map(String::as_str)
                .unwrap_or("");
            let action = audit_log_action_label(entry.action_type);
            let reason = entry.reason.as_deref().unwrap_or("");
            let target = entry.target_id.as_deref().unwrap_or("");
            actor.to_lowercase().contains(&query)
                || action.to_lowercase().contains(&query)
                || reason.to_lowercase().contains(&query)
                || target.to_lowercase().contains(&query)
        })
        .collect();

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
                .when(can_manage, |d| {
                    d.child(
                        div()
                            .id("guild-audit-nav-overview")
                            .px_2()
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                            .text_sm()
                            .on_click(cx.listener(move |this, _, window, cx| this.open_guild_overview(guild_id, window, cx)))
                            .child(l10n::tr("Overview")),
                    )
                    .child(
                        div()
                            .id("guild-audit-nav-invites")
                            .px_2()
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                            .text_sm()
                            .on_click(cx.listener(move |this, _, window, cx| this.open_guild_invites(guild_id, window, cx)))
                            .child(l10n::tr("Invites")),
                    )
                })
                .child(
                    div()
                        .id("guild-settings-tab-audit-log")
                        .px_2()
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(theme.muted)
                        .text_color(theme.foreground)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(l10n::tr("Activity log")),
                )
                .when(can_webhooks, |d| {
                    d.child(
                        div()
                            .id("guild-audit-nav-webhooks")
                            .px_2()
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                            .text_sm()
                            .on_click(cx.listener(move |this, _, window, cx| this.open_guild_webhooks(guild_id, window, cx)))
                            .child(l10n::tr("Webhooks")),
                    )
                }),
        )
        .child(
            div().flex_none().px_3().py_3().border_t_1().border_color(theme.border).child(
                Button::new("guild-audit-log-close")
                    .ghost()
                    .small()
                    .w_full()
                    .label(l10n::tr("Close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        );

    let toolbar = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "guild-audit-log-search".to_owned())
                .child(Input::new(&modal.search_input).small()),
        )
        .child(
            Button::new("guild-audit-log-refresh")
                .ghost()
                .small()
                .disabled(modal.loading)
                .label(l10n::tr("Refresh"))
                .on_click(cx.listener(|this, _, _, cx| this.refresh_guild_audit_log(cx))),
        );

    let mut list = div()
        .id("guild-audit-log-list")
        .debug_selector(|| "guild-audit-log-list".to_owned())
        .flex()
        .flex_col()
        .gap_2();

    if modal.loading && modal.entries.is_empty() {
        list = list.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(l10n::tr("Loading…")));
    } else if shown.is_empty() {
        list = list.child(
            div()
                .p_4()
                .debug_selector(|| "guild-audit-log-empty".to_owned())
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(l10n::tr("No activity log entries found.")),
        );
    } else {
        for (idx, entry) in shown.iter().enumerate() {
            let actor: SharedString = entry
                .user_id
                .as_deref()
                .and_then(|id| modal.users.get(id))
                .cloned()
                .or_else(|| entry.user_id.clone())
                .unwrap_or_else(|| l10n::tr("System"))
                .into();
            let action = audit_log_action_label(entry.action_type);
            let target = entry.target_id.clone();
            let reason = entry.reason.clone().filter(|s| !s.is_empty());
            let changes = change_summary(entry);
            list = list.child(
                div()
                    .id(("guild-audit-log-row", idx))
                    .debug_selector(move || format!("guild-audit-log-row-{idx}"))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background_secondary)
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(actor))
                                    .child(div().text_xs().text_color(theme.muted_foreground).child(action)),
                            )
                            .when_some(target, |d, id| {
                                d.child(div().text_xs().text_color(theme.muted_foreground).child(format!("#{id}")))
                            }),
                    )
                    .when_some(reason, |d, r| {
                        d.child(div().text_xs().text_color(theme.foreground).child(r))
                    })
                    .when_some(changes, |d, summary| {
                        d.child(div().text_xs().text_color(theme.muted_foreground).child(summary))
                    }),
            );
        }
    }

    let body = div()
        .id("guild-audit-log-modal")
        .debug_selector(|| "guild-audit-log-modal".to_owned())
        .flex()
        .flex_col()
        .gap_3()
        .child(toolbar)
        .when_some(modal.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(list)
        .when(modal.has_more && !modal.loading, |d| {
            d.child(
                Button::new("guild-audit-log-load-more")
                    .ghost()
                    .small()
                    .label(l10n::tr("Load more"))
                    .on_click(cx.listener(|this, _, _, cx| this.load_more_guild_audit_log(cx))),
            )
        });

    let view = cx.weak_entity();
    overlay::settings_modal(sidebar, l10n::tr("Activity log").into(), body, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Backend;
    use crate::tests::{offline_rest, open_client, runtime};
    use fluxer_client_core::Dispatch;
    use serde_json::json;

    #[gpui_kit::test]
    fn audit_log_modal_opens_with_permission_and_loads_entries(cx: &mut gpui_kit::TestAppContext) {
        let guild_id = Snowflake(10);
        let user_id = Snowflake(1);
        let rt = runtime();
        let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "audit-test",
                "user": { "id": user_id.to_string(), "username": "viewer" },
                "guilds": [{
                    "id": guild_id.to_string(),
                    "name": "Audit Guild",
                    "owner_id": user_id.to_string(),
                    "roles": [{
                        "id": guild_id.to_string(),
                        "name": "@everyone",
                        "permissions": (bits::VIEW_AUDIT_LOG).to_string()
                    }],
                }],
            }),
        });
        let (view, vcx) = open_client(cx, backend, events);

        view.update_in(vcx, |v, window, cx| {
            v.open_guild_audit_log(guild_id, window, cx);
            let seq = match &v.overlay {
                Overlay::GuildAuditLog(m) => m.seq,
                _ => panic!("expected audit log modal"),
            };
            let mut users = BTreeMap::new();
            users.insert("1".to_owned(), "Mod".to_owned());
            v.guild_audit_logs_loaded(
                seq,
                guild_id,
                false,
                Ok(GuildAuditLogPage {
                    entries: vec![GuildAuditLogEntry {
                        id: "500".to_owned(),
                        action_type: 22,
                        user_id: Some("1".to_owned()),
                        target_id: Some("2".to_owned()),
                        reason: Some("spam".to_owned()),
                        changes: Vec::new(),
                    }],
                    users,
                }),
                cx,
            );
            let Overlay::GuildAuditLog(m) = &v.overlay else { panic!("expected audit log modal") };
            assert!(!m.loading);
            assert_eq!(m.entries.len(), 1);
            assert_eq!(m.users.get("1").map(String::as_str), Some("Mod"));
        });
    }
}
