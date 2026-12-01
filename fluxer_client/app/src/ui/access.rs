//! Guild roles and per-channel permission overwrites.

use fluxer_client_core::rest::{RolePatch, validate_role_name};
use fluxer_client_core::state::{ClientState, PermissionOverwrite, Role, Snowflake, bits};
use crate::icons::AppIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, EntityInputHandler as _, FocusHandle, Focusable as _, FontWeight,
    SharedString, Subscription, Window, div, prelude::*, px, rgb,
};

use crate::backend::access::{AccessChange, find_overwrite};
use crate::client_view::ClientView;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::{
    l10n,
    overlay::{self, Overlay},
};
use crate::view_model::Place;

pub const CONTEXT: &str = "AccessEditor";

// Fluxer setup branding's THEME_COLOR_PRESETS, in source order.
const COLOR_PRESETS: &[(&str, u32)] = &[
    ("Indigo", 0x4641d9),
    ("Violet", 0x7c3aed),
    ("Fuchsia", 0xc026d3),
    ("Rose", 0xe11d48),
    ("Orange", 0xea580c),
    ("Amber", 0xca8a04),
    ("Green", 0x16a34a),
    ("Teal", 0x0d9488),
    ("Sky blue", 0x0284c7),
    ("Slate gray", 0x475569),
];

fn parse_role_color(value: &str) -> Option<u32> {
    let value = value.trim();
    let hex = value.strip_prefix('#').unwrap_or(value);
    if !matches!(hex.len(), 3 | 6) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let color = u32::from_str_radix(hex, 16).ok()?;
    if hex.len() == 6 {
        return Some(color);
    }
    let [r, g, b] = [color >> 8, (color >> 4) & 0xf, color & 0xf];
    Some((r * 17 << 16) | (g * 17 << 8) | b * 17)
}

fn role_color_field(
    modal: &AccessModal, disabled: bool, theme: &Theme, cx: &mut Context<ClientView>,
) -> impl IntoElement {
    let value = modal.color_input.read(cx).value();
    let color = parse_role_color(&value);
    let mut colors = div().flex().flex_wrap().gap_1();
    for &(name, preset) in COLOR_PRESETS {
        colors = colors.child(
            div().flx_text("access-role-color-preset", format!("{preset:06x}")).child(
                Button::new(("access-role-color", preset as usize))
                    .ghost()
                    .small()
                    .selected(color == Some(preset))
                    .disabled(disabled)
                    .accessibility_label(l10n::tr(name))
                    .tooltip(l10n::tr(name))
                    .child(div().size(px(16.)).rounded_full().bg(rgb(preset)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_role_color(preset, window, cx);
                    })),
            ),
        );
    }
    let invalid = color.is_none().then(|| l10n::tr("Enter a valid hex color."));
    div().flex().flex_col().gap_2()
        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground).child(l10n::tr("Role color")))
        .child(div().flex().items_center().gap_2()
            .child(div().flex_1().child(Input::new(&modal.color_input).small().disabled(disabled)))
            .child(div().flx("access-role-color-clear").child(
                Button::new("access-role-color-clear").ghost().small().disabled(disabled || color == Some(0))
                .label(l10n::tr("Reset"))
                .on_click(cx.listener(|this, _, window, cx| this.set_role_color(0, window, cx))))))
        .child(colors)
        .when_some(invalid, |field, error| field.child(div().text_xs().text_color(theme.danger).child(error)))
}

#[derive(Clone, Copy)]
pub enum Scope {
    Guild(Snowflake),
    Channel { guild: Snowflake, channel: Snowflake },
}

impl Scope {
    fn guild(self) -> Snowflake {
        match self {
            Self::Guild(guild) | Self::Channel { guild, .. } => guild,
        }
    }

    fn allows(self, place: Place, state: &ClientState) -> bool {
        place == Place::Guild(self.guild())
            && match self {
                Self::Guild(guild) => state.can_manage_guild_roles(guild),
                Self::Channel { guild, channel } => {
                    state.channels.get(&channel).is_some_and(|c| c.guild_id == Some(guild))
                        && state.can_manage_channel_permissions(channel)
                }
            }
    }
}

enum Draft {
    List,
    NewRole,
    Role {
        before: Role,
        permissions: u64,
        hoist: bool,
        mentionable: bool,
    },
    Overwrite {
        label: String,
        before: Option<PermissionOverwrite>,
        after: PermissionOverwrite,
    },
}

pub struct AccessModal {
    scope: Scope,
    draft: Draft,
    input: Entity<InputState>,
    color_input: Entity<InputState>,
    focus: FocusHandle,
    confirming_delete: bool,
    error: Option<String>,
    _subscription: Subscription,
    _color_subscription: Subscription,
}

impl AccessModal {
    pub fn allowed(&self, place: Place, state: &ClientState) -> bool {
        self.scope.allows(place, state)
    }

    /// Name field of the open draft (probe `modal_set`).
    pub(crate) fn name_input(&self) -> Entity<InputState> {
        self.input.clone()
    }

    pub(crate) fn color_input(&self) -> Entity<InputState> {
        self.color_input.clone()
    }
}

impl ClientView {
    fn set_role_color(&mut self, color: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Overlay::Access(modal) = &self.overlay
            && matches!(modal.draft, Draft::Role { .. })
        {
            modal.color_input.update(cx, |input, cx| input.set_value(format!("#{color:06X}"), window, cx));
            cx.notify();
        }
    }

    pub(crate) fn open_access(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if self.access_pending.is_some() || !scope.allows(self.place, &self.backend.state()) {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Role name")));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this: &mut Self, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. }
                    if input.update(cx, |s, cx| s.marked_text_range(window, cx)).is_none() =>
                {
                    this.submit_access(false, cx);
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let color_input = cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB"));
        let color_subscription = cx.subscribe(&color_input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.overlay = Overlay::Access(AccessModal {
            scope,
            draft: Draft::List,
            input,
            color_input,
            focus,
            confirming_delete: false,
            error: None,
            _subscription: subscription,
            _color_subscription: color_subscription,
        });
        cx.notify();
    }

    fn change_access_draft(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::Access(modal) = &mut self.overlay else {
            return;
        };
        if self.access_pending.is_some() {
            return;
        }
        if let Draft::Role { before, .. } = &draft {
            let color = format!("#{:06X}", before.color);
            modal.color_input.update(cx, |input, cx| input.set_value(color, window, cx));
        }
        match &draft {
            Draft::NewRole => {
                modal.input.update(cx, |input, cx| input.set_value("", window, cx));
                modal.input.read(cx).focus_handle(cx).focus(window, cx);
            }
            Draft::Role { before, .. } if before.id != modal.scope.guild() => {
                modal
                    .input
                    .update(cx, |input, cx| input.set_value(&before.name, window, cx));
                modal.input.read(cx).focus_handle(cx).focus(window, cx);
            }
            _ => modal.focus.focus(window, cx),
        }
        modal.draft = draft;
        modal.confirming_delete = false;
        modal.error = None;
        cx.notify();
    }

    fn set_permission(&mut self, bit: u64, value: Option<bool>, cx: &mut Context<Self>) {
        let Overlay::Access(modal) = &mut self.overlay else {
            return;
        };
        if self.access_pending.is_some() {
            return;
        }
        match &mut modal.draft {
            Draft::Role { permissions, .. } => {
                if value == Some(true) {
                    *permissions |= bit;
                } else {
                    *permissions &= !bit;
                }
            }
            Draft::Overwrite { after, .. } => {
                after.allow &= !bit;
                after.deny &= !bit;
                match value {
                    Some(true) => after.allow |= bit,
                    Some(false) => after.deny |= bit,
                    None => {}
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn submit_access(&mut self, delete: bool, cx: &mut Context<Self>) {
        let Overlay::Access(modal) = &mut self.overlay else {
            return;
        };
        if self.access_pending.is_some() || (!delete && modal.confirming_delete) {
            return;
        }
        let guild = modal.scope.guild();
        let name = modal.input.read(cx).value().trim().to_owned();
        let change = match &modal.draft {
            Draft::NewRole if !delete => AccessChange::CreateRole { guild, name },
            Draft::Role {
                before,
                permissions,
                hoist,
                mentionable,
            } if !delete => {
                let Some(color) = parse_role_color(&modal.color_input.read(cx).value()) else {
                    modal.error = Some(l10n::tr("Enter a valid hex color."));
                    cx.notify();
                    return;
                };
                let patch = RolePatch {
                    name: (before.id != guild && name != before.name).then_some(name),
                    color: (i64::from(color) != before.color).then_some(color),
                    permissions: (*permissions != before.permissions).then_some(*permissions),
                    hoist: (*hoist != before.hoist).then_some(*hoist),
                    mentionable: (*mentionable != before.mentionable).then_some(*mentionable),
                };
                if patch == RolePatch::default() {
                    return;
                }
                AccessChange::EditRole {
                    guild,
                    before: before.clone(),
                    patch,
                }
            }
            Draft::Role { before, .. } if modal.confirming_delete => AccessChange::DeleteRole {
                guild,
                before: before.clone(),
            },
            Draft::Overwrite { before, after, .. } => {
                let Scope::Channel { channel, .. } = modal.scope else {
                    return;
                };
                if delete && (!modal.confirming_delete || before.is_none())
                    || !delete
                        && (before.as_ref() == Some(after) || before.is_none() && after.allow | after.deny == 0)
                {
                    return;
                }
                AccessChange::Overwrite {
                    channel,
                    target: after.id,
                    before: before.clone(),
                    after: (!delete).then(|| after.clone()),
                }
            }
            _ => return,
        };
        let name = match &change {
            AccessChange::CreateRole { name, .. } => Some(name),
            AccessChange::EditRole { patch, .. } => patch.name.as_ref(),
            _ => None,
        };
        if name.is_some_and(|name| validate_role_name(name).is_err()) {
            modal.error = Some(l10n::tr("Role name must be 1–100 characters."));
            cx.notify();
            return;
        }
        self.start_access_change(change, cx);
    }

    pub(super) fn start_access_change(&mut self, change: AccessChange, cx: &mut Context<Self>) {
        if self.access_pending.is_some() {
            return;
        }
        let seq = self.next_channel_mgmt_seq();
        if let Overlay::Access(modal) = &mut self.overlay {
            modal.error = None;
            modal.confirming_delete = false;
        }
        self.access_pending = Some(seq);
        self.backend.change_access(seq, change);
        cx.notify();
    }

    pub(crate) fn finish_access_change(&mut self, seq: u64, error: Option<String>, cx: &mut Context<Self>) {
        if self.access_pending != Some(seq) {
            return;
        }
        self.access_pending = None;
        if let Overlay::Access(modal) = &mut self.overlay {
            if error.is_none() {
                modal.draft = Draft::List;
                let focus = modal.focus.clone();
                let _ = self.window_handle.update(cx, |_, window, cx| focus.focus(window, cx));
            }
            modal.error = error;
        } else if let Some(error) = error {
            self.error = Some(error.into());
        }
        self.refresh_open_profile();
        cx.notify();
    }
}

#[cfg(test)]
mod color_tests {
    use super::*;

    #[test]
    fn role_color_input_accepts_full_short_and_reset_values() {
        assert_eq!(parse_role_color(" #28A7ff "), Some(2_664_447));
        assert_eq!(parse_role_color("#abc"), Some(11_189_196));
        assert_eq!(parse_role_color("#000000"), Some(0));
        for invalid in ["", "#12", "#12345g", "+12345", "#12345678"] {
            assert_eq!(parse_role_color(invalid), None);
        }
    }
}

// (permission, label, available in the channel editor)
const PERMISSIONS: &[(u64, &str, bool)] = &[
    (bits::ADMINISTRATOR, "Administrator", false),
    (bits::MANAGE_GUILD, "Manage community", false),
    (bits::MANAGE_ROLES, "Manage roles", true),
    (bits::MANAGE_CHANNELS, "Manage channels", true),
    (bits::VIEW_AUDIT_LOG, "View activity log", false),
    (bits::KICK_MEMBERS, "Kick members", false),
    (bits::BAN_MEMBERS, "Ban members", false),
    (bits::MODERATE_MEMBERS, "Timeout members", false),
    (bits::CHANGE_NICKNAME, "Change nickname", false),
    (bits::MANAGE_NICKNAMES, "Manage nicknames", false),
    (bits::CREATE_EXPRESSIONS, "Create expressions", false),
    (bits::MANAGE_EXPRESSIONS, "Manage expressions", false),
    (bits::MANAGE_WEBHOOKS, "Manage webhooks", true),
    (bits::CREATE_INSTANT_INVITE, "Create invite links", true),
    (bits::VIEW_CHANNEL, "View channel", true),
    (bits::VIEW_CHANNEL_MEMBERS, "View channel members", true),
    (bits::SEND_MESSAGES, "Send messages", true),
    (bits::SEND_TTS_MESSAGES, "Send text-to-speech messages", true),
    (bits::READ_MESSAGE_HISTORY, "Read message history", true),
    (bits::MANAGE_MESSAGES, "Manage messages", true),
    (bits::PIN_MESSAGES, "Pin messages", true),
    (bits::EMBED_LINKS, "Embed links", true),
    (bits::ATTACH_FILES, "Attach files", true),
    (bits::ADD_REACTIONS, "Add reactions", true),
    (bits::MENTION_EVERYONE, "Mention everyone", true),
    (bits::USE_EXTERNAL_EMOJIS, "Use external emoji", true),
    (bits::USE_EXTERNAL_STICKERS, "Use external stickers", true),
    (bits::BYPASS_SLOWMODE, "Bypass slowmode", true),
    (bits::CONNECT, "Connect", true),
    (bits::SPEAK, "Speak", true),
    (bits::STREAM, "Video and screen share", true),
    (bits::PRIORITY_SPEAKER, "Priority speaker", true),
    (bits::USE_VAD, "Use voice activity", true),
    (bits::MUTE_MEMBERS, "Mute members", true),
    (bits::DEAFEN_MEMBERS, "Deafen members", true),
    (bits::MOVE_MEMBERS, "Move members", true),
    (bits::UPDATE_RTC_REGION, "Change voice region", true),
];

fn permission_rows(
    allow: u64,
    overwrite: Option<(u64, Option<&PermissionOverwrite>)>,
    editable: u64,
    busy: bool,
    cx: &mut Context<ClientView>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let mut list = div()
        .id("access-permission-list")
        .max_h(px(400.))
        .overflow_y_scroll()
        .flex()
        .flex_col();
    for &(bit, label, channel) in PERMISSIONS {
        if overwrite.is_some() && !channel {
            continue;
        }
        let mut row = div()
            .flex()
            .items_center()
            .gap_2()
            .py_1()
            .child(div().flex_1().child(l10n::tr(label)));
        if let Some((deny, before)) = overwrite {
            let (saved_allow, saved_deny) = before.map_or((0, 0), |o| (o.allow, o.deny));
            for (i, value, label, selected) in [
                (0, Some(true), "Allow", allow & bit != 0),
                (1, None, "Inherit", (allow | deny) & bit == 0),
                (2, Some(false), "Deny", deny & bit != 0),
            ] {
                let would_grant =
                    value == Some(true) && saved_allow & bit == 0 || value != Some(false) && saved_deny & bit != 0;
                row = row.child(
                    Button::new(("overwrite-perm", bit * 4 + i))
                        .small()
                        .ghost()
                        .selected(selected)
                        .label(l10n::tr(label))
                        .disabled(busy || would_grant && editable & bit == 0)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_permission(bit, value, cx))),
                );
            }
        } else {
            let enabled = allow & bit != 0;
            row = row.child(
                div()
                    .when(bit == bits::CHANGE_NICKNAME, |d| d.flx("probe.roles.change-nickname"))
                    .child(
                        Button::new(("role-perm", bit))
                            .small()
                            .ghost()
                            .selected(enabled)
                            .label(l10n::tr(if enabled { "On" } else { "Off" }))
                            .disabled(busy || !enabled && editable & bit == 0)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_permission(bit, Some(!enabled), cx))),
                    ),
            );
        }
        list = list.child(row);
    }
    list
}

fn role_rows(
    state: &ClientState,
    guild: Snowflake,
    selected_role: Option<Snowflake>,
    busy: bool,
    cx: &mut Context<ClientView>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let mut roles: Vec<_> = state.guilds[&guild].roles.values().collect();
    roles.sort_by_key(|role| (role.id == guild, std::cmp::Reverse(role.position), role.id));
    let mut list = div()
        .id("access-role-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1();
    for (index, role) in roles.iter().enumerate() {
        let editable = state.can_manage_role(guild, role.id);
        let id = role.id.0;
        let is_selected = selected_role == Some(role.id);
        let role = (*role).clone();
        let label = if role.id == guild {
            "@everyone".to_owned()
        } else {
            role.name.clone()
        };
        let mut row = div().flex().items_center().gap_1().child(
            div().flex_1().min_w_0().flx_text("probe.roles.role", label.clone())
                .when(id == guild.0, |d| d.flx("probe.roles.everyone")).child(
                Button::new(("access-role", id))
                    .small()
                    .ghost()
                    .w_full()
                    .selected(is_selected)
                    .label(label)
                    .disabled(busy || !editable)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_access_draft(
                            Draft::Role {
                                permissions: role.permissions,
                                hoist: role.hoist,
                                mentionable: role.mentionable,
                                before: role.clone(),
                            },
                            window,
                            cx,
                        );
                    })),
            ),
        );
        if editable && id != guild.0 {
            for (offset, title) in [(-1, "Move up"), (1, "Move down")] {
                let adjacent = index
                    .checked_add_signed(offset)
                    .and_then(|index| roles.get(index))
                    .filter(|role| role.id != guild && state.can_manage_role(guild, role.id));
                if let Some(adjacent) = adjacent {
                    let adjacent = adjacent.id;
                    row = row.child(
                        Button::new((title, id))
                            .small()
                            .ghost()
                            .label(l10n::tr(title))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.start_access_change(
                                    AccessChange::MoveRole {
                                        guild,
                                        role: Snowflake(id),
                                        adjacent,
                                    },
                                    cx,
                                )
                            })),
                    );
                }
            }
        }
        list = list.child(row);
    }
    list
}

fn overwrite_rows(
    state: &ClientState,
    guild: Snowflake,
    channel: Snowflake,
    selected_target: Option<Snowflake>,
    busy: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let mut targets: Vec<_> = state.guilds[&guild]
        .roles
        .values()
        .map(|role| {
            (
                role.id,
                0,
                if role.id == guild {
                    "@everyone".to_owned()
                } else {
                    role.name.clone()
                },
            )
        })
        .collect();
    // shortcut: only cached members appear here, add server search for large guilds.
    if let Some(members) = state.members.get(&guild) {
        targets.extend(members.iter().map(|(&id, member)| {
            (
                id,
                1,
                member
                    .nick
                    .as_deref()
                    .unwrap_or_else(|| member.user.display_name())
                    .to_owned(),
            )
        }));
    }
    for existing in &state.channels[&channel].permission_overwrites {
        if !targets.iter().any(|(id, _, _)| *id == existing.id) {
            targets.push((existing.id, existing.kind, existing.id.to_string()));
        }
    }
    targets.sort_unstable_by(|a, b| (a.0 != guild, a.1, &a.2, a.0).cmp(&(b.0 != guild, b.1, &b.2, b.0)));
    let mut list = div()
        .id("access-overwrite-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1();
    for (id, kind, name) in targets {
        let before = find_overwrite(state, channel, id).cloned();
        let after = before.clone().unwrap_or(PermissionOverwrite {
            id,
            kind,
            allow: 0,
            deny: 0,
        });
        let is_selected = selected_target == Some(id);
        let tag = if kind == 0 { "Role" } else { "Member" };
        list = list.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .when(is_selected, |d| d.bg(theme.accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().text_sm().truncate().child(name.clone()))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(l10n::tr(tag))),
                )
                .child(
                    Button::new(("access-overwrite", id.0))
                        .small()
                        .ghost()
                        .selected(is_selected)
                        .label(l10n::tr(if before.is_some() { "Edit" } else { "Add" }))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.change_access_draft(
                                Draft::Overwrite {
                                    label: name.clone(),
                                    before: before.clone(),
                                    after: after.clone(),
                                },
                                window,
                                cx,
                            )
                        })),
                ),
        );
    }
    list
}

pub fn render(view: &ClientView, modal: &AccessModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let busy = view.access_pending.is_some();
    let state = view.backend.state();
    let guild = modal.scope.guild();
    let scope_title = match modal.scope {
        Scope::Guild(_) => "Roles",
        Scope::Channel { .. } => "Channel permissions",
    };

    let selected_role = match &modal.draft {
        Draft::Role { before, .. } => Some(before.id),
        _ => None,
    };
    let selected_target = match &modal.draft {
        Draft::Overwrite { after, .. } => Some(after.id),
        _ => None,
    };

    let allowed = modal.allowed(view.place, &state);
    let can_edit_channel = match modal.scope {
        Scope::Channel { channel, .. } => state.can_manage_channel(channel),
        Scope::Guild(_) => false,
    };
    let can_manage_guild = matches!(modal.scope, Scope::Guild(_)) && state.can_manage_guild(guild);
    let can_view_bans = matches!(modal.scope, Scope::Guild(_)) && state.can_ban_members(guild);
    let can_view_members = matches!(modal.scope, Scope::Guild(_))
        && crate::ui::guild_members_modal::can_search_members(&state, guild);
    let sidebar_list: AnyElement = if allowed {
        match modal.scope {
            Scope::Guild(_) => role_rows(&state, guild, selected_role, busy, cx).into_any_element(),
            Scope::Channel { channel, .. } => {
                overwrite_rows(&state, guild, channel, selected_target, busy, theme, cx).into_any_element()
            }
        }
    } else {
        div().into_any_element()
    };

    let mut body = div().flex().flex_col().gap_4();
    let mut header_title = l10n::tr(scope_title);
    let mut can_delete = false;
    let mut save = false;
    let mut can_save = true;
    let mut stale = false;
    if allowed {
        match &modal.draft {
            Draft::List => {
                let hint = match modal.scope {
                    Scope::Guild(_) => l10n::tr("Select a role to edit its permissions, or create a new role."),
                    Scope::Channel { .. } => l10n::tr("Select a role or member to edit channel permissions."),
                };
                body = body.child(
                    div()
                        .p_4()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background_secondary)
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(hint),
                );
            }
            Draft::NewRole => {
                save = true;
                header_title = l10n::tr("Create role");
                body = body.child(
                    div()
                        .p_4()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background_secondary)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Role name")),
                        )
                        .child(Input::new(&modal.input).small()),
                );
            }
            Draft::Role {
                before,
                permissions,
                hoist,
                mentionable,
            } => {
                header_title = if before.id == guild {
                    "@everyone".to_owned()
                } else {
                    before.name.clone()
                };
                let editable = state.can_manage_role(guild, before.id)
                    && state.guilds[&guild].roles.get(&before.id) == Some(before);
                stale = !editable;
                let own = state.guild_permissions(guild);
                save = true;
                can_delete = editable && before.id != guild;
                can_save = editable
                    && parse_role_color(&modal.color_input.read(cx).value()).is_some()
                    && (*permissions == before.permissions
                        || state.can_write_role_permissions(guild, *permissions));
                body = body
                    .when(before.id != guild, |body| {
                        body.child(
                            div()
                                .p_4()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background_secondary)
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
                                                .child(l10n::tr("Role name")),
                                        )
                                        .child(Input::new(&modal.input).small()),
                                )
                                .child(div().h(px(1.)).bg(theme.border))
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(
                                            Button::new("access-role-hoist")
                                                .small()
                                                .ghost()
                                                .selected(*hoist)
                                                .label(l10n::tr("Display role members separately"))
                                                .disabled(busy || !editable)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Overlay::Access(modal) = &mut this.overlay
                                                        && let Draft::Role { hoist, .. } = &mut modal.draft
                                                    {
                                                        *hoist = !*hoist;
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                        .child(
                                            Button::new("access-role-mentionable")
                                                .small()
                                                .ghost()
                                                .selected(*mentionable)
                                                .label(l10n::tr("Allow mentions for this role"))
                                                .disabled(busy || !editable)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Overlay::Access(modal) = &mut this.overlay
                                                        && let Draft::Role { mentionable, .. } = &mut modal.draft
                                                    {
                                                        *mentionable = !*mentionable;
                                                        cx.notify();
                                                    }
                                                })),
                                        ),
                                ),
                        )
                    })
                    .child(role_color_field(modal, busy || !editable, theme, cx))
                    .child(
                        div()
                            .p_4()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background_secondary)
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr("Permissions")),
                            )
                            .child(permission_rows(*permissions, None, own, busy || !editable, cx)),
                    );
            }
            Draft::Overwrite { label, before, after } => {
                let Scope::Channel { channel, .. } = modal.scope else {
                    unreachable!()
                };
                header_title = label.clone();
                let editable = find_overwrite(&state, channel, after.id) == before.as_ref();
                stale = !editable;
                save = true;
                can_delete = editable
                    && before.is_some()
                    && state.can_write_channel_overwrite(channel, before.as_ref(), None);
                let changed = before.as_ref() != Some(after) && (before.is_some() || after.allow | after.deny != 0);
                can_save =
                    editable && changed && state.can_write_channel_overwrite(channel, before.as_ref(), Some(after));
                body = body.child(
                    div()
                        .p_4()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background_secondary)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Permissions")),
                        )
                        .child(permission_rows(
                            after.allow,
                            Some((after.deny, before.as_ref())),
                            state.channel_permissions(channel),
                            busy || !editable,
                            cx,
                        )),
                );
            }
        }
    }
    drop(state);
    let mut footer = div().flex().justify_end().gap_2();
    if save {
        footer = footer.child(
            Button::new("access-back")
                .small()
                .ghost()
                .label(l10n::tr("Back"))
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.change_access_draft(Draft::List, window, cx))),
        );
        if can_delete {
            let confirm = modal.confirming_delete;
            footer = footer.child(
                Button::new("access-delete")
                    .small()
                    .danger()
                    .label(l10n::tr(if confirm { "Confirm deletion" } else { "Delete" }))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if confirm {
                            this.submit_access(true, cx);
                        } else if let Overlay::Access(modal) = &mut this.overlay {
                            modal.confirming_delete = true;
                            cx.notify();
                        }
                    })),
            );
        }
        footer = footer.child(
            div().flx("probe.roles.save").child(
                Button::new("access-save")
                    .small()
                    .primary()
                    .label(l10n::tr("Save"))
                    .disabled(busy || !can_save || modal.confirming_delete)
                    .on_click(cx.listener(|this, _, _, cx| this.submit_access(false, cx))),
            ),
        );
    } else {
        footer = footer.child(
            Button::new("access-close")
                .small()
                .ghost()
                .label(l10n::tr("Close"))
                .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
        );
    }
    let error = modal
        .error
        .clone()
        .or_else(|| stale.then(|| l10n::tr("This item changed. Go back and reopen it.")));

    let nav_tabs = match modal.scope {
        Scope::Channel { channel, .. } => div()
            .flex()
            .flex_col()
            .gap_1()
            .when(can_edit_channel, |d| {
                d.child(
                    div()
                        .id("channel-settings-tab-overview")
                        .debug_selector(|| "channel-settings-tab-overview".to_owned())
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
                            this.open_edit_channel(channel, window, cx);
                        }))
                        .child(Icon::new(AppIcon::Hash).small())
                        .child(div().text_sm().truncate().child(l10n::tr("Overview"))),
                )
            })
            .child(
                div()
                    .id("channel-settings-tab-permissions")
                    .debug_selector(|| "channel-settings-tab-permissions".to_owned())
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
                    .child(Icon::new(AppIcon::SlidersHorizontal).small())
                    .child(div().text_sm().truncate().child(l10n::tr("Permissions"))),
            ),
        Scope::Guild(guild_id) => div()
            .flex()
            .flex_col()
            .gap_1()
            .when(can_manage_guild, |d| {
                d.child(crate::ui::guild_overview_tab::overview_tab(guild_id, theme, cx))
            })
            .child(
                div()
                    .id("guild-settings-tab-roles")
                    .debug_selector(|| "guild-settings-tab-roles".to_owned())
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
                    .child(Icon::new(AppIcon::SlidersHorizontal).small())
                    .child(div().text_sm().truncate().child(l10n::tr("Roles"))),
            )
            .when(can_manage_guild, |d| {
                d.child(crate::ui::guild_invites_tab::invites_tab(guild_id, theme, cx))
            })
            .when(can_view_members, |d| d.child(crate::ui::guild_members_modal::members_tab(theme, cx)))
            .when(can_view_bans, |d| {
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
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_guild_bans(window, cx);
                        }))
                        .child(Icon::new(AppIcon::Prohibit).small())
                        .child(div().text_sm().truncate().child(l10n::tr("Bans"))),
                )
            }),
    };

    let sidebar = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .px_3()
                .pt_3()
                .pb_3()
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap_2()
                .child(nav_tabs)
                .when(allowed && matches!(modal.scope, Scope::Guild(_)), |d| {
                    d.child(
                        div().flx("probe.roles.create").child(Button::new("access-new-role")
                            .small()
                            .primary()
                            .w_full()
                            .label(l10n::tr("Create role"))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.change_access_draft(Draft::NewRole, window, cx)
                            }))),
                    )
                }),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .px_2()
                .py_2()
                .flex()
                .flex_col()
                .child(sidebar_list),
        );

    let full_body = body
        .when_some(error.map(SharedString::from), |d, error| {
            d.child(div().text_xs().text_color(theme.danger).child(error))
        })
        .child(footer);

    let view = cx.weak_entity();
    div()
        .id("access-modal")
        .debug_selector(|| "access-modal".to_owned())
        .key_context(CONTEXT)
        .track_focus(&modal.focus)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(overlay::settings_modal(
            sidebar,
            SharedString::from(header_title),
            full_body,
            theme,
            move |window, cx| {
                let _ = view.update(cx, |this, cx| this.close_overlay(window, cx));
            },
        ))
        .into_any_element()
}

#[cfg(test)]
impl ClientView {
    pub(crate) fn test_access_create_role(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.change_access_draft(Draft::NewRole, window, cx);
        if let Overlay::Access(modal) = &self.overlay {
            modal.input.update(cx, |input, cx| input.set_value(name, window, cx));
        }
        self.submit_access(false, cx);
    }

    pub(crate) fn test_access_edit_role(
        &mut self,
        before: Role,
        new_name: &str,
        add_perm: u64,
        hoist: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let permissions = before.permissions;
        let mentionable = before.mentionable;
        self.change_access_draft(
            Draft::Role {
                before,
                permissions,
                hoist,
                mentionable,
            },
            window,
            cx,
        );
        if let Overlay::Access(modal) = &self.overlay {
            modal
                .input
                .update(cx, |input, cx| input.set_value(new_name, window, cx));
        }
        self.set_permission(add_perm, Some(true), cx);
        self.submit_access(false, cx);
    }

    pub(crate) fn test_access_delete_role(&mut self, before: Role, window: &mut Window, cx: &mut Context<Self>) {
        let permissions = before.permissions;
        let hoist = before.hoist;
        let mentionable = before.mentionable;
        self.change_access_draft(
            Draft::Role {
                before,
                permissions,
                hoist,
                mentionable,
            },
            window,
            cx,
        );
        if let Overlay::Access(modal) = &mut self.overlay {
            modal.confirming_delete = true;
        }
        self.submit_access(true, cx);
    }
}
