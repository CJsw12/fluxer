//! Invite members modal (`InviteModal.tsx`, `InviteUtils.ts`).

use std::collections::{HashMap, HashSet};

use fluxer_client_core::rest::{CreateInviteRequest, MAX_INVITE_AGE_SECONDS, MAX_INVITE_USES};
use fluxer_client_core::state::{ChannelKind, ClientState, Snowflake};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, Focusable as _, FontWeight, SharedString,
    Subscription, Window, div, prelude::*, px,
};

use crate::backend::CreatedInvite;
use crate::client_view::ClientView;
use crate::css_generated::modal as modal_css;
use crate::icons::AppIcon;
use crate::theme::Theme;
use crate::ui::overlay::Overlay;
use crate::ui::friends::{FriendsTab, build_friend_rows};
use crate::ui::{l10n, overlay};
use crate::view_model::channel_name;
use crate::parity_probe::FlxExt as _;

pub const CONTEXT: &str = "InviteMembersModal";

const DEFAULT_MAX_AGE: u32 = 604_800; // 7 days
const DEFAULT_MAX_USES: u32 = 0; // unlimited

const AGE_PRESETS: &[(u32, &str)] = &[
    (0, "Never"),
    (1800, "30m"),
    (3600, "1h"),
    (21_600, "6h"),
    (43_200, "12h"),
    (86_400, "1d"),
    (604_800, "7d"),
];

const USES_PRESETS: &[(u32, &str)] = &[
    (0, "No limit"),
    (1, "1"),
    (5, "5"),
    (10, "10"),
    (25, "25"),
    (50, "50"),
    (100, "100"),
];

pub struct InviteMembersModal {
    pub seq: u64,
    pub guild_id: Snowflake,
    pub channel_id: Option<Snowflake>,
    pub guild_name: SharedString,
    pub channel_name: SharedString,
    pub query: Entity<InputState>,
    pub age_input: Entity<InputState>,
    pub uses_input: Entity<InputState>,
    pub invite: Option<CreatedInvite>,
    pub loading: bool,
    pub copied: bool,
    pub error: Option<String>,
    sending: HashSet<Snowflake>,
    sent_recipients: HashSet<Snowflake>,
    pub editing_settings: bool,
    pub age_custom: bool,
    pub uses_custom: bool,
    pub max_age: u32,
    pub max_uses: u32,
    pub temporary: bool,
    pub _subscriptions: Vec<Subscription>,
}

fn is_invitable_channel(state: &ClientState, guild_id: Snowflake, channel_id: Snowflake) -> bool {
    state.channels.get(&channel_id).is_some_and(|c| {
        c.guild_id == Some(guild_id)
            && !c.kind.is_category()
            && !c.kind.is_private()
            && !matches!(
                c.kind,
                ChannelKind::AnnouncementThread | ChannelKind::PublicThread | ChannelKind::PrivateThread
            )
            && state.can_create_invite(c.id)
    })
}

/// Resolves the channel to target for a guild invite, preferring `preferred` when
/// invitable, else sorting text/announcement channels first, then `(position, id)`.
pub fn invitable_channel_id(
    state: &ClientState,
    guild_id: Snowflake,
    preferred: Option<Snowflake>,
) -> Option<Snowflake> {
    let _guild = state.guilds.get(&guild_id)?;
    if let Some(cid) = preferred
        && is_invitable_channel(state, guild_id, cid)
    {
        return Some(cid);
    }
    let mut candidates: Vec<(bool, i32, Snowflake)> = state
        .channels
        .values()
        .filter(|c| is_invitable_channel(state, guild_id, c.id))
        .map(|c| {
            let not_text_first = !matches!(c.kind, ChannelKind::GuildText | ChannelKind::GuildAnnouncement);
            (not_text_first, c.position, c.id)
        })
        .collect();
    candidates.sort_unstable();
    candidates.first().map(|(_, _, id)| *id)
}

pub fn can_invite_in_guild(state: &ClientState, guild_id: Snowflake, preferred: Option<Snowflake>) -> bool {
    invitable_channel_id(state, guild_id, preferred).is_some()
}

fn age_summary(max_age: u32) -> String {
    match max_age {
        1800 => "30 minutes".to_owned(),
        3600 => "1 hour".to_owned(),
        21_600 => "6 hours".to_owned(),
        43_200 => "12 hours".to_owned(),
        86_400 => "1 day".to_owned(),
        604_800 => "7 days".to_owned(),
        0 => "never".to_owned(),
        s => format!("{s} seconds"),
    }
}

pub(crate) fn parse_clamped_u32(raw: &str, max: u32) -> u32 {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return 0;
    }
    digits.parse::<u64>().unwrap_or(max as u64).min(max as u64) as u32
}

fn recipients(state: &ClientState, guild_id: Snowflake) -> Vec<(Snowflake, Option<Snowflake>, String, String)> {
    let mut direct_channels = HashMap::new();
    let mut groups = Vec::new();
    for channel in state.dm_channels() {
        match channel.kind {
            ChannelKind::Dm => {
                if let Some(user) = channel.recipients.first() {
                    direct_channels.entry(user.id).or_insert(channel.id);
                }
            }
            ChannelKind::GroupDm => groups.push((channel.id, Some(channel.id), channel_name(channel), String::new())),
            _ => {}
        }
    }
    let members = state.members.get(&guild_id);
    let friends = build_friend_rows(state, None, FriendsTab::All).into_iter()
        .filter(|friend| !members.is_some_and(|members| members.contains_key(&friend.user_id)))
        .map(|friend| (
            friend.user_id, direct_channels.get(&friend.user_id).copied(),
            friend.display_name.to_string(), friend.username_tag.to_string(),
        ));
    groups.extend(friends);
    groups
}

impl ClientView {
    pub(crate) fn open_invite_members(&mut self, guild_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        self.open_invite_members_for(guild_id, self.selected_channel, window, cx);
    }

    /// Opens the invite modal targeting `preferred` when it is invitable
    /// (channel row `UserPlusIcon`: `<InviteModal channelId={channel.id} />`).
    pub(crate) fn open_invite_members_for(
        &mut self,
        guild_id: Snowflake,
        preferred: Option<Snowflake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (channel_id, guild_name, ch_name) = {
            let state = self.backend.state();
            let cid = invitable_channel_id(&state, guild_id, preferred);
            let guild_name: SharedString = state
                .guilds
                .get(&guild_id)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| "Community".to_owned())
                .into();
            let ch_name: SharedString = cid
                .and_then(|id| state.channels.get(&id))
                .map(channel_name)
                .unwrap_or_else(|| "general".to_owned())
                .into();
            (cid, guild_name, ch_name)
        };

        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Search for friends")));
        let sub_q = cx.subscribe_in(&query, window, |this: &mut Self, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) && matches!(this.overlay, Overlay::InviteMembers(_)) {
                cx.notify();
            }
        });
        let age_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(l10n::tr("Seconds (0 = never, max 604800)"))
        });
        let sub_age = cx.subscribe_in(&age_input, window, |this: &mut Self, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change)
                && let Overlay::InviteMembers(modal) = &mut this.overlay
                && modal.age_custom
            {
                modal.max_age = parse_clamped_u32(input.read(cx).value().as_ref(), MAX_INVITE_AGE_SECONDS);
                cx.notify();
            }
        });
        let uses_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(l10n::tr("Uses (0 = no limit, max 100)"))
        });
        let sub_uses = cx.subscribe_in(&uses_input, window, |this: &mut Self, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change)
                && let Overlay::InviteMembers(modal) = &mut this.overlay
                && modal.uses_custom
            {
                modal.max_uses = parse_clamped_u32(input.read(cx).value().as_ref(), MAX_INVITE_USES);
                cx.notify();
            }
        });
        let seq = self.next_invite_seq();
        let focus = query.read(cx).focus_handle(cx);
        self.overlay = Overlay::InviteMembers(InviteMembersModal {
            seq,
            guild_id,
            channel_id,
            guild_name,
            channel_name: ch_name,
            query,
            age_input,
            uses_input,
            invite: None,
            loading: channel_id.is_some(),
            copied: false,
            error: None,
            sending: HashSet::new(),
            sent_recipients: HashSet::new(),
            editing_settings: false,
            age_custom: false,
            uses_custom: false,
            max_age: DEFAULT_MAX_AGE,
            max_uses: DEFAULT_MAX_USES,
            temporary: false,
            _subscriptions: vec![sub_q, sub_age, sub_uses],
        });
        window.focus(&focus, cx);
        if let Some(channel_id) = channel_id {
            self.backend.create_channel_invite(
                seq,
                channel_id,
                CreateInviteRequest {
                    max_age: Some(DEFAULT_MAX_AGE),
                    max_uses: Some(DEFAULT_MAX_USES),
                    temporary: Some(false),
                    unique: None,
                },
            );
        }
        cx.notify();
    }

    pub(crate) fn copy_invite_link(&mut self, cx: &mut Context<Self>) {
        if self.prefs.data.streamer_mode.should_hide_invite_links() {
            return;
        }
        let Some(url) = ({
            let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
            let Some(inv) = modal.invite.as_ref() else { return };
            modal.copied = true;
            Some(self.backend.invite_url(&inv.code))
        }) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        cx.notify();
    }

    fn send_invite_to_recipient(
        &mut self, recipient: Snowflake, channel_id: Option<Snowflake>, cx: &mut Context<Self>,
    ) {
        let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
        let Some(inv) = modal.invite.as_ref() else { return };
        if modal.loading || modal.sent_recipients.contains(&recipient) || !modal.sending.insert(recipient) {
            return;
        }
        modal.error = None;
        let query_id = modal.query.entity_id();
        let send = self.backend.send_invite_in_background(recipient, channel_id, self.backend.invite_url(&inv.code));
        cx.spawn(async move |this, cx| {
            let result = send.await.unwrap_or_else(|err| Err(err.to_string()));
            let _ = this.update(cx, |view, cx| {
                if let Overlay::InviteMembers(modal) = &mut view.overlay
                    && modal.query.entity_id() == query_id
                {
                    modal.sending.remove(&recipient);
                    match result {
                        Ok(()) => { modal.sent_recipients.insert(recipient); }
                        Err(error) => modal.error = Some(error),
                    }
                    cx.notify();
                }
            });
        }).detach();
        cx.notify();
    }

    pub(crate) fn toggle_invite_settings(&mut self, editing: bool, cx: &mut Context<Self>) {
        let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
        modal.editing_settings = editing;
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn set_invite_max_age(&mut self, max_age: u32, cx: &mut Context<Self>) {
        let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
        modal.age_custom = false;
        modal.max_age = max_age.min(MAX_INVITE_AGE_SECONDS);
        cx.notify();
    }

    pub(crate) fn set_invite_age_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (age_input, current) = {
            let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
            modal.age_custom = true;
            (modal.age_input.clone(), modal.max_age)
        };
        age_input.update(cx, |s, cx| s.set_value(current.to_string(), window, cx));
        let focus = age_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn set_invite_max_uses(&mut self, max_uses: u32, cx: &mut Context<Self>) {
        let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
        modal.uses_custom = false;
        modal.max_uses = max_uses.min(MAX_INVITE_USES);
        cx.notify();
    }

    pub(crate) fn set_invite_uses_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (uses_input, current) = {
            let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
            modal.uses_custom = true;
            (modal.uses_input.clone(), modal.max_uses)
        };
        uses_input.update(cx, |s, cx| s.set_value(current.to_string(), window, cx));
        let focus = uses_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn set_invite_temporary(&mut self, temporary: bool, cx: &mut Context<Self>) {
        let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
        modal.temporary = temporary;
        cx.notify();
    }

    pub(crate) fn regenerate_invite_link(&mut self, cx: &mut Context<Self>) {
        let next_seq = self.next_invite_seq();
        let (channel_id, request) = {
            let Overlay::InviteMembers(modal) = &mut self.overlay else { return };
            let Some(channel_id) = modal.channel_id else { return };
            if modal.loading {
                return;
            }
            modal.seq = next_seq;
            modal.loading = true;
            modal.copied = false;
            modal.error = None;
            modal.editing_settings = false;
            (
                channel_id,
                CreateInviteRequest {
                    max_age: Some(modal.max_age),
                    max_uses: Some(modal.max_uses),
                    temporary: Some(modal.temporary),
                    unique: Some(true),
                },
            )
        };
        self.backend.create_channel_invite(next_seq, channel_id, request);
        cx.notify();
    }
}

pub fn render(
    view: &ClientView,
    modal: &InviteMembersModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let (unavailable, invites_paused) = {
        let state = view.backend.state();
        let unavailable = modal.channel_id.is_none()
            || invitable_channel_id(&state, modal.guild_id, modal.channel_id) != modal.channel_id;
        let paused = state.guilds.get(&modal.guild_id).is_some_and(|g| g.invites_disabled);
        (unavailable, paused)
    };
    let header_title = if unavailable {
        l10n::tr("Invite friends")
    } else if modal.editing_settings {
        l10n::tr("Invite link settings")
    } else {
        format!("{} {}", l10n::tr("Invite friends to"), modal.guild_name)
    };

    let header = div()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(div().text_lg().font_weight(FontWeight::BOLD).truncate().child(header_title))
                .when(!unavailable && !modal.editing_settings, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(AppIcon::Hash).with_size(px(13.)).text_color(theme.muted_foreground))
                            .child(modal.channel_name.clone()),
                    )
                }),
        )
        .child(
            div().debug_selector(|| "invite-close-btn".to_owned()).child(
                Button::new("invite-close-btn")
                    .ghost()
                    .small()
                    .icon(AppIcon::X)
                    .accessibility_label(l10n::tr("Close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        );

    let body = if unavailable {
        div().flex().flex_col().items_center().gap_3().py_4()
            .debug_selector(|| "invite-unavailable".to_owned())
            .child(Icon::new(AppIcon::WarningFill).with_size(px(48.)).text_color(theme.alert_warning))
            .child(div().text_color(theme.muted_foreground)
                .child(l10n::tr("There are no channels available to create an invite for.")))
    } else if modal.editing_settings {
        let mut age_row = div().flex().flex_row().flex_wrap().gap_1();
        for &(secs, label) in AGE_PRESETS {
            let selected = !modal.age_custom && modal.max_age == secs;
            let sel = format!("invite-age-{secs}");
            age_row = age_row.child(
                div().debug_selector(move || sel.clone()).child(
                    Button::new(("invite-age", secs as u64))
                        .ghost()
                        .small()
                        .selected(selected)
                        .label(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_invite_max_age(secs, cx))),
                ),
            );
        }
        age_row = age_row.child(
            div().debug_selector(|| "invite-age-custom".to_owned()).child(
                Button::new("invite-age-custom")
                    .ghost()
                    .small()
                    .selected(modal.age_custom)
                    .label(l10n::tr("Custom"))
                    .on_click(cx.listener(|this, _, window, cx| this.set_invite_age_custom(window, cx))),
            ),
        );

        let mut uses_row = div().flex().flex_row().flex_wrap().gap_1();
        for &(uses, label) in USES_PRESETS {
            let selected = !modal.uses_custom && modal.max_uses == uses;
            let sel = format!("invite-uses-{uses}");
            uses_row = uses_row.child(
                div().debug_selector(move || sel.clone()).child(
                    Button::new(("invite-uses", uses as u64))
                        .ghost()
                        .small()
                        .selected(selected)
                        .label(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_invite_max_uses(uses, cx))),
                ),
            );
        }
        uses_row = uses_row.child(
            div().debug_selector(|| "invite-uses-custom".to_owned()).child(
                Button::new("invite-uses-custom")
                    .ghost()
                    .small()
                    .selected(modal.uses_custom)
                    .label(l10n::tr("Custom"))
                    .on_click(cx.listener(|this, _, window, cx| this.set_invite_uses_custom(window, cx))),
            ),
        );

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Expire after")),
                    )
                    .child(age_row)
                    .when(modal.age_custom, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .pt_1()
                                .child(
                                    div()
                                        .debug_selector(|| "invite-age-custom-input".to_owned())
                                        .child(Input::new(&modal.age_input).small()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "{}: {} (0–{MAX_INVITE_AGE_SECONDS}s)",
                                            l10n::tr("Effective duration"),
                                            age_summary(modal.max_age)
                                        )),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Max number of uses")),
                    )
                    .child(uses_row)
                    .when(modal.uses_custom, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .pt_1()
                                .child(
                                    div()
                                        .debug_selector(|| "invite-uses-custom-input".to_owned())
                                        .child(Input::new(&modal.uses_input).small()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(if modal.max_uses == 0 {
                                            format!("{}: {} (0–{MAX_INVITE_USES})", l10n::tr("Effective limit"), l10n::tr("No limit"))
                                        } else {
                                            format!("{}: {} (0–{MAX_INVITE_USES})", l10n::tr("Effective limit"), modal.max_uses)
                                        }),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(l10n::tr("Grant temporary membership")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr("Temporary members are kicked when they disconnect unless a role is assigned.")),
                            ),
                    )
                    .child(
                        div().debug_selector(|| "invite-temp-switch".to_owned()).child(
                            Switch::new("invite-temp-switch")
                                .checked(modal.temporary)
                                .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                    this.set_invite_temporary(*checked, cx);
                                })),
                        ),
                    ),
            )
            .when_some(modal.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "invite-settings-cancel-btn".to_owned()).child(
                            Button::new("invite-settings-cancel-btn")
                                .ghost()
                                .small()
                                .label(l10n::tr("Cancel"))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_invite_settings(false, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "invite-generate-btn".to_owned()).child(
                            Button::new("invite-generate-btn")
                                .primary()
                                .small()
                                .disabled(modal.loading)
                                .label(l10n::tr("Generate a new link"))
                                .on_click(cx.listener(|this, _, _, cx| this.regenerate_invite_link(cx))),
                        ),
                    ),
            )
    } else {
        let q = modal.query.read(cx).value().trim().to_lowercase();
        let recipients = recipients(&view.backend.state(), modal.guild_id);
        let mut matches = recipients.into_iter()
            .filter(|(_, _, name, tag)| q.is_empty() || name.to_lowercase().contains(&q) || tag.to_lowercase().contains(&q))
            .peekable();

        let mut dm_list = div()
            .id("invite-dm-list")
            .max_h(px(190.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();

        if matches.peek().is_none() {
            dm_list = dm_list.child(
                div()
                    .py_4()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .flx("app.recipient-list.no-results")
                    .child(l10n::tr("No results found")),
            );
        } else {
            for (cid, channel_id, name, _) in matches {
                let is_group = channel_id == Some(cid);
                let sent = modal.sent_recipients.contains(&cid);
                let sel = format!("invite-send-dm-{}", cid.0);
                let can_send = modal.invite.is_some() && !modal.loading && !sent && !modal.sending.contains(&cid);
                dm_list = dm_list.child(
                    div()
                        .id(("invite-dm-row", cid.0))
                        .px_2()
                        .py_1p5()
                        .rounded(px(6.))
                        .hover(|s| s.bg(theme.hover_bg))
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
                                .min_w_0()
                                .child(
                                    Icon::new(if is_group { AppIcon::UsersThree } else { AppIcon::Chats })
                                        .with_size(px(16.))
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div().truncate().text_sm().font_weight(FontWeight::MEDIUM)
                                        .flx_text("app.recipient-list.friend-name", name.clone()).child(name),
                                ),
                        )
                        .child(
                            div().debug_selector(move || sel.clone()).child(
                                Button::new(("invite-send-dm", cid.0))
                                    .ghost()
                                    .small()
                                    .disabled(!can_send)
                                    .label(if sent { l10n::tr("Sent") } else { l10n::tr("Send") })
                                    .on_click(cx.listener(move |this, _, _, cx| this.send_invite_to_recipient(cid, channel_id, cx))),
                            ),
                        ),
                );
            }
        }

        let hide_invites = view.prefs.data.streamer_mode.should_hide_invite_links();
        let invite_url_text: SharedString = match (&modal.invite, modal.loading) {
            (_, true) => l10n::tr("Generating invite link…").into(),
            (Some(_), false) if hide_invites => l10n::tr("Link hidden while sharing").into(),
            (Some(inv), false) => view.backend.invite_url(&inv.code).into(),
            (None, false) => l10n::tr("Unavailable").into(),
        };
        let copy_label = if modal.copied {
            l10n::tr("Copied")
        } else {
            l10n::tr("Copy")
        };

        let link_footnote = modal.invite.as_ref().map(|inv| {
            let expiry = age_summary(inv.max_age);
            if inv.max_uses == 0 {
                format!("Your invite link expires in {expiry}.")
            } else {
                format!("Your invite link expires in {expiry} ({} max uses).", inv.max_uses)
            }
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .when(invites_paused, |d| {
                d.child(
                    div()
                        .debug_selector(|| "invite-paused-banner".to_owned())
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
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(l10n::tr("Invites are paused in this community by an admin. You can still create links, but they cannot be used until invites are enabled.")),
                        ),
                )
            })
            .child(div().debug_selector(|| "invite-search-input".to_owned()).child(Input::new(&modal.query).small()))
            .child(dm_list)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Or, send a community invite link to a friend")),
                    )
                    .child(
                        div()
                            .px_2p5()
                            .py_1p5()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .id("invite-url-text")
                                    .debug_selector(|| "invite-url-text".to_owned())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(invite_url_text),
                            )
                            .child(
                                div().debug_selector(|| "invite-copy-btn".to_owned()).child(
                                    Button::new("invite-copy-btn")
                                        .primary()
                                        .small()
                                        .disabled(modal.invite.is_none() || modal.loading || hide_invites)
                                        .label(copy_label)
                                        .on_click(cx.listener(|this, _, _, cx| this.copy_invite_link(cx))),
                                ),
                            ),
                    )
                    .when_some(link_footnote, |d, note| {
                        d.child(div().text_xs().text_color(theme.muted_foreground).child(note))
                    })
                    .child(
                        div().flex().flex_row().justify_start().child(
                            div().debug_selector(|| "invite-edit-link-btn".to_owned()).child(
                                Button::new("invite-edit-link-btn")
                                    .ghost()
                                    .small()
                                    .label(l10n::tr("Edit invite link"))
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_invite_settings(true, cx))),
                            ),
                        ),
                    ),
            )
            .when_some(modal.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
    };

    let content = div()
        .id("invite-members-modal")
        .debug_selector(|| "invite-members-modal".to_owned())
        .key_context(CONTEXT)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(header)
        .child(body);

    let view = cx.weak_entity();
    overlay::modal_sized(content, overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}
