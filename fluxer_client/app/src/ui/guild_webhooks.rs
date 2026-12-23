//! Community settings Webhooks page (`Overlay::GuildWebhooks`).

use fluxer_client_core::rest::GuildWebhook;
use fluxer_client_core::state::{ChannelKind, Snowflake, bits};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{AnyElement, ClipboardItem, Context, Entity, FontWeight, SharedString, Window, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::overlay::{self, Overlay};

pub struct GuildWebhooksModal {
    pub seq: u64,
    pub guild_id: Snowflake,
    pub webhooks: Vec<GuildWebhook>,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub selected_channel: Option<Snowflake>,
    pub name_input: Entity<InputState>,
    pub rename_input: Entity<InputState>,
    pub renaming: Option<String>,
    pub copied_id: Option<String>,
}

pub fn can_manage_webhooks(view: &ClientView, guild_id: Snowflake) -> bool {
    view.backend.state().guild_permissions(guild_id) & bits::MANAGE_WEBHOOKS != 0
}

fn guild_text_channels(view: &ClientView, guild_id: Snowflake) -> Vec<(Snowflake, String)> {
    let state = view.backend.state();
    let mut channels: Vec<(Snowflake, String)> = state
        .channels
        .values()
        .filter(|c| c.guild_id == Some(guild_id) && matches!(c.kind, ChannelKind::GuildText | ChannelKind::GuildLink))
        .map(|c| (c.id, c.name.clone().unwrap_or_else(|| c.id.to_string())))
        .collect();
    channels.sort_by(|a, b| a.1.cmp(&b.1));
    channels
}

impl ClientView {
    pub(crate) fn open_guild_webhooks(&mut self, guild_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        if !can_manage_webhooks(self, guild_id) {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let selected_channel = guild_text_channels(self, guild_id).first().map(|(id, _)| *id);
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Webhook name")));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let seq = self.next_invite_seq();
        self.overlay = Overlay::GuildWebhooks(GuildWebhooksModal {
            seq,
            guild_id,
            webhooks: Vec::new(),
            loading: true,
            busy: false,
            error: None,
            selected_channel,
            name_input,
            rename_input,
            renaming: None,
            copied_id: None,
        });
        self.backend.list_guild_webhooks(seq, guild_id);
        cx.notify();
    }

    pub(crate) fn refresh_guild_webhooks(&mut self, cx: &mut Context<Self>) {
        let seq = self.next_invite_seq();
        let guild_id = {
            let Overlay::GuildWebhooks(modal) = &mut self.overlay else { return };
            modal.seq = seq;
            modal.loading = true;
            modal.error = None;
            modal.guild_id
        };
        self.backend.list_guild_webhooks(seq, guild_id);
        cx.notify();
    }

    pub(crate) fn cycle_webhook_channel(&mut self, cx: &mut Context<Self>) {
        let Overlay::GuildWebhooks(modal) = &self.overlay else { return };
        let guild_id = modal.guild_id;
        let current = modal.selected_channel;
        let channels = guild_text_channels(self, guild_id);
        if channels.is_empty() {
            return;
        }
        let next_idx = channels
            .iter()
            .position(|(id, _)| Some(*id) == current)
            .map_or(0, |i| (i + 1) % channels.len());
        if let Overlay::GuildWebhooks(modal) = &mut self.overlay {
            modal.selected_channel = Some(channels[next_idx].0);
            cx.notify();
        }
    }

    pub(crate) fn create_guild_webhook(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (guild_id, channel_id, name) = {
            let Overlay::GuildWebhooks(modal) = &mut self.overlay else { return };
            if modal.busy {
                return;
            }
            let name = modal.name_input.read(cx).value().trim().to_owned();
            let len = name.chars().count();
            if !(1..=80).contains(&len) {
                modal.error = Some(l10n::tr("Webhook name must be between 1 and 80 characters."));
                cx.notify();
                return;
            }
            let Some(channel_id) = modal.selected_channel else {
                modal.error = Some(l10n::tr("Select a channel first."));
                cx.notify();
                return;
            };
            modal.busy = true;
            modal.error = None;
            modal.name_input.update(cx, |input, cx| input.set_value(String::new(), window, cx));
            (modal.guild_id, channel_id, name)
        };
        let seq = self.next_invite_seq();
        if let Overlay::GuildWebhooks(modal) = &mut self.overlay {
            modal.seq = seq;
        }
        self.backend.create_channel_webhook(seq, guild_id, channel_id, name);
        cx.notify();
    }

    pub(crate) fn copy_webhook_url(&mut self, id: String, token: String, cx: &mut Context<Self>) {
        if self.prefs.data.streamer_mode.should_hide_invite_links() {
            return;
        }
        let url = self.backend.webhook_url(&id, &token);
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        if let Overlay::GuildWebhooks(modal) = &mut self.overlay {
            modal.copied_id = Some(id);
        }
        self.show_toast(l10n::tr("Webhook URL copied"), cx);
        cx.notify();
    }

    pub(crate) fn begin_rename_webhook(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::GuildWebhooks(modal) = &mut self.overlay else { return };
        let Some(hook) = modal.webhooks.iter().find(|w| w.id == id) else { return };
        let current_name = hook.name.clone();
        modal.renaming = Some(id);
        modal.rename_input.update(cx, |input, cx| input.set_value(current_name, window, cx));
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn cancel_rename_webhook(&mut self, cx: &mut Context<Self>) {
        let Overlay::GuildWebhooks(modal) = &mut self.overlay else { return };
        modal.renaming = None;
        cx.notify();
    }

    pub(crate) fn commit_rename_webhook(&mut self, cx: &mut Context<Self>) {
        let (guild_id, id, name) = {
            let Overlay::GuildWebhooks(modal) = &mut self.overlay else { return };
            if modal.busy {
                return;
            }
            let Some(id) = modal.renaming.clone() else { return };
            let name = modal.rename_input.read(cx).value().trim().to_owned();
            let len = name.chars().count();
            if !(1..=80).contains(&len) {
                modal.error = Some(l10n::tr("Webhook name must be between 1 and 80 characters."));
                cx.notify();
                return;
            }
            modal.renaming = None;
            modal.busy = true;
            modal.error = None;
            (modal.guild_id, id, name)
        };
        let seq = self.next_invite_seq();
        if let Overlay::GuildWebhooks(modal) = &mut self.overlay {
            modal.seq = seq;
        }
        self.backend.update_webhook(seq, guild_id, id, name);
        cx.notify();
    }

    pub(crate) fn guild_webhooks_loaded(
        &mut self,
        seq: u64,
        guild_id: Snowflake,
        result: Result<Vec<GuildWebhook>, String>,
        cx: &mut Context<Self>,
    ) {
        let Overlay::GuildWebhooks(modal) = &mut self.overlay else { return };
        if modal.guild_id != guild_id || modal.seq != seq {
            return;
        }
        modal.loading = false;
        match result {
            Ok(webhooks) => {
                modal.webhooks = webhooks;
                modal.error = None;
            }
            Err(err) => modal.error = Some(err),
        }
        cx.notify();
    }

    pub(crate) fn guild_webhook_saved(
        &mut self,
        seq: u64,
        guild_id: Snowflake,
        result: Result<GuildWebhook, String>,
        cx: &mut Context<Self>,
    ) {
        let Overlay::GuildWebhooks(modal) = &mut self.overlay else { return };
        if modal.guild_id != guild_id || modal.seq != seq {
            return;
        }
        modal.busy = false;
        match result {
            Ok(hook) => {
                if let Some(existing) = modal.webhooks.iter_mut().find(|w| w.id == hook.id) {
                    *existing = hook;
                } else {
                    modal.webhooks.push(hook);
                }
                modal.error = None;
            }
            Err(err) => modal.error = Some(err),
        }
        cx.notify();
    }
}

pub fn render(view: &ClientView, modal: &GuildWebhooksModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let guild_id = modal.guild_id;
    let can_manage = view.backend.state().can_manage_guild(guild_id);
    let can_audit = view.backend.state().guild_permissions(guild_id) & bits::VIEW_AUDIT_LOG != 0;
    let channels = guild_text_channels(view, guild_id);
    let selected_channel_label = modal
        .selected_channel
        .and_then(|id| channels.iter().find(|(cid, _)| *cid == id).map(|(_, name)| format!("#{name}")))
        .unwrap_or_else(|| l10n::tr("No channel"));
    let hide_urls = view.prefs.data.streamer_mode.should_hide_invite_links();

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
                            .id("guild-webhooks-nav-overview")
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
                            .id("guild-webhooks-nav-invites")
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
                .when(can_audit, |d| {
                    d.child(
                        div()
                            .id("guild-webhooks-nav-audit-log")
                            .px_2()
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                            .text_sm()
                            .on_click(cx.listener(move |this, _, window, cx| this.open_guild_audit_log(guild_id, window, cx)))
                            .child(l10n::tr("Activity log")),
                    )
                })
                .child(
                    div()
                        .id("guild-settings-tab-webhooks")
                        .px_2()
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(theme.muted)
                        .text_color(theme.foreground)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(l10n::tr("Webhooks")),
                ),
        )
        .child(
            div().flex_none().px_3().py_3().border_t_1().border_color(theme.border).child(
                Button::new("guild-webhooks-close")
                    .ghost()
                    .small()
                    .w_full()
                    .label(l10n::tr("Close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        );

    let create_bar = div()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .p_3()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            Button::new("guild-webhook-channel")
                .ghost()
                .small()
                .disabled(channels.len() <= 1)
                .label(selected_channel_label)
                .on_click(cx.listener(|this, _, _, cx| this.cycle_webhook_channel(cx))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "guild-webhook-name-input".to_owned())
                .child(Input::new(&modal.name_input).small()),
        )
        .child(
            Button::new("guild-webhook-create")
                .primary()
                .small()
                .disabled(modal.busy || modal.selected_channel.is_none())
                .label(l10n::tr("Create webhook"))
                .on_click(cx.listener(|this, _, window, cx| this.create_guild_webhook(window, cx))),
        )
        .child(
            Button::new("guild-webhooks-refresh")
                .ghost()
                .small()
                .disabled(modal.loading)
                .label(l10n::tr("Refresh"))
                .on_click(cx.listener(|this, _, _, cx| this.refresh_guild_webhooks(cx))),
        );

    let mut list = div()
        .id("guild-webhooks-list")
        .debug_selector(|| "guild-webhooks-list".to_owned())
        .flex()
        .flex_col()
        .gap_2();

    if modal.loading && modal.webhooks.is_empty() {
        list = list.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(l10n::tr("Loading…")));
    } else if modal.webhooks.is_empty() {
        list = list.child(
            div()
                .p_4()
                .debug_selector(|| "guild-webhooks-empty".to_owned())
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(l10n::tr("No webhooks configured.")),
        );
    } else {
        for (idx, hook) in modal.webhooks.iter().enumerate() {
            let ch_label = channels
                .iter()
                .find(|(cid, _)| cid.to_string() == hook.channel_id)
                .map(|(_, name)| format!("#{name}"))
                .unwrap_or_else(|| format!("#{}", hook.channel_id));
            let renaming = modal.renaming.as_deref() == Some(hook.id.as_str());
            let copied = modal.copied_id.as_deref() == Some(hook.id.as_str());
            let actions = if renaming {
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new(("guild-webhook-rename-save", idx))
                            .primary()
                            .small()
                            .disabled(modal.busy)
                            .label(l10n::tr("Save"))
                            .on_click(cx.listener(|this, _, _, cx| this.commit_rename_webhook(cx))),
                    )
                    .child(
                        Button::new(("guild-webhook-rename-cancel", idx))
                            .ghost()
                            .small()
                            .label(l10n::tr("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_rename_webhook(cx))),
                    )
            } else {
                let rename_id = hook.id.clone();
                let copy_btn = hook.token.clone().map(|token| {
                    let id = hook.id.clone();
                    Button::new(("guild-webhook-copy", idx))
                        .ghost()
                        .small()
                        .disabled(hide_urls)
                        .label(if copied { l10n::tr("Copied") } else { l10n::tr("Copy URL") })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_webhook_url(id.clone(), token.clone(), cx);
                        }))
                });
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new(("guild-webhook-rename", idx))
                            .ghost()
                            .small()
                            .disabled(modal.busy)
                            .label(l10n::tr("Rename"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.begin_rename_webhook(rename_id.clone(), window, cx);
                            })),
                    )
                    .children(copy_btn)
            };
            let info = if renaming {
                div().flex_1().min_w_0().child(Input::new(&modal.rename_input).small())
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(SharedString::from(hook.name.clone())))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(ch_label))
            };
            list = list.child(
                div()
                    .id(("guild-webhook-row", idx))
                    .debug_selector(move || format!("guild-webhook-row-{idx}"))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background_secondary)
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(info)
                    .child(actions),
            );
        }
    }

    let body = div()
        .id("guild-webhooks-modal")
        .debug_selector(|| "guild-webhooks-modal".to_owned())
        .flex()
        .flex_col()
        .gap_3()
        .child(create_bar)
        .when_some(modal.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(list);

    let view = cx.weak_entity();
    overlay::settings_modal(sidebar, l10n::tr("Webhooks").into(), body, theme, move |window, cx| {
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
    fn webhooks_modal_opens_and_creates_webhook(cx: &mut gpui_kit::TestAppContext) {
        let guild_id = Snowflake(10);
        let channel_id = Snowflake(20);
        let user_id = Snowflake(1);
        let rt = runtime();
        let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "wh-test",
                "user": { "id": user_id.to_string(), "username": "admin" },
                "guilds": [{
                    "id": guild_id.to_string(),
                    "name": "Hook Guild",
                    "owner_id": user_id.to_string(),
                    "roles": [{
                        "id": guild_id.to_string(),
                        "name": "@everyone",
                        "permissions": (bits::MANAGE_WEBHOOKS).to_string()
                    }],
                    "channels": [{
                        "id": channel_id.to_string(),
                        "guild_id": guild_id.to_string(),
                        "type": 0,
                        "name": "general"
                    }]
                }],
            }),
        });
        let (view, vcx) = open_client(cx, backend, events);

        view.update_in(vcx, |v, window, cx| {
            v.open_guild_webhooks(guild_id, window, cx);
            let Overlay::GuildWebhooks(modal) = &v.overlay else { panic!("expected webhooks modal") };
            assert_eq!(modal.selected_channel, Some(channel_id));
            modal.name_input.update(cx, |input, cx| input.set_value("CI Hook".to_owned(), window, cx));
            v.create_guild_webhook(window, cx);
            let creates = v.backend.sent_webhook_creates.lock().unwrap();
            assert_eq!(creates.len(), 1);
            assert_eq!(creates[0], (channel_id, "CI Hook".to_owned()));
            drop(creates);
            v.guild_webhook_saved(
                match &v.overlay {
                    Overlay::GuildWebhooks(m) => m.seq,
                    _ => panic!("expected webhooks modal"),
                },
                guild_id,
                Ok(GuildWebhook {
                    id: "900".to_owned(),
                    channel_id: channel_id.to_string(),
                    name: "CI Hook".to_owned(),
                    token: Some("tok".to_owned()),
                }),
                cx,
            );
            v.begin_rename_webhook("900".to_owned(), window, cx);
            assert!(matches!(&v.overlay, Overlay::GuildWebhooks(m) if m.renaming.as_deref() == Some("900")));
            if let Overlay::GuildWebhooks(m) = &v.overlay {
                m.rename_input.update(cx, |input, cx| input.set_value("   ".to_owned(), window, cx));
            }
            v.commit_rename_webhook(cx);
            assert!(matches!(&v.overlay, Overlay::GuildWebhooks(m) if m.error.is_some()));
            v.cancel_rename_webhook(cx);
            assert!(matches!(&v.overlay, Overlay::GuildWebhooks(m) if m.renaming.is_none()));
        });
    }
}
