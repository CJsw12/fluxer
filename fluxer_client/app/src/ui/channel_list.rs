//! Channel sidebar: heading, the channels of the selected place, and the
//! user panel at the bottom.

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, AppContext as _, Context, DragMoveEvent, FontWeight, MouseButton, Render, Role, SharedString, deferred,
    div, img, prelude::*, px, rgb, rgba,
};
use fluxer_client_core::state::{
    Channel, ChannelKind, ClientState, Snowflake,
    message_notifications::{ALL_MESSAGES, NO_MESSAGES, ONLY_MENTIONS},
};

use super::avatar::{AvatarSpec, render_avatar, render_group_dm_avatar};
use super::{access::Scope, badge};
use crate::client_view::ClientView;
use crate::css_generated::checkbox as checkbox_css;
use crate::css_generated::{channel_item as channel_item_css, channel_item_icon as channel_item_icon_css, channel_list_content as channel_list_css};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::sidebar_menus::{SidebarMenuKind, open_context_menu};
use crate::view_model::{ChannelIcon, ChannelItem, Place};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChannelDropIndicator {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChannelDropPosition {
    Before,
    After,
    Inside,
}

/// Drag-and-drop state stored outside render callbacks on `ClientView`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChannelDragState {
    pub(crate) dragging: Option<Snowflake>,
    pub(crate) hover_target: Option<Snowflake>,
    pub(crate) hover_indicator: Option<ChannelDropIndicator>,
    pub(crate) hover_valid: bool,
    /// Voice participant being dragged (`VoiceParticipantItem` `isDragging`, opacity 0.5).
    pub(crate) member_dragging: Option<Snowflake>,
}

/// Drag item of a voice participant row (`{userId, guildId, currentChannelId}`
/// in `VoiceParticipantItem.tsx`); only started with `MOVE_MEMBERS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VoiceMemberDragPayload {
    pub(crate) guild_id: Snowflake,
    pub(crate) user_id: Snowflake,
    pub(crate) current_channel_id: Snowflake,
    pub(crate) name: SharedString,
}

/// What dropping a participant on a voice channel row does (`ChannelItem.tsx:346-368`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VoiceDropAction {
    /// The dragged participant is the current user: connect to the channel.
    JoinSelf,
    /// Move another member with `PATCH /guilds/{id}/members/{user}`.
    MoveMember,
}

/// Drop rules: the dropper needs `MOVE_MEMBERS`; the same channel is ignored;
/// another member must be able to `CONNECT` to the target.
pub(crate) fn voice_drop_action(
    can_move_members: bool,
    current_channel: Snowflake,
    target_channel: Snowflake,
    target_is_voice: bool,
    is_self: bool,
    member_can_connect: bool,
) -> Option<VoiceDropAction> {
    if !can_move_members || !target_is_voice || current_channel == target_channel {
        return None;
    }
    if is_self {
        return Some(VoiceDropAction::JoinSelf);
    }
    member_can_connect.then_some(VoiceDropAction::MoveMember)
}

struct VoiceMemberDragPreview(SharedString);

impl Render for VoiceMemberDragPreview {
    fn render(&mut self, _: &mut gpui_kit::Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().text_xs().child(self.0.clone())
    }
}

#[derive(Clone, Debug)]
struct ChannelDragPayload {
    guild_id: Snowflake,
    channel_id: Snowflake,
    name: SharedString,
}

struct ChannelDragPreview(SharedString);

impl Render for ChannelDragPreview {
    fn render(&mut self, _: &mut gpui_kit::Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().text_xs().child(self.0.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChannelMovePlan {
    pub(crate) channel_id: Snowflake,
    pub(crate) new_parent_id: Option<Snowflake>,
    pub(crate) preceding_sibling_id: Option<Snowflake>,
    pub(crate) position: u32,
    pub(crate) updates: Vec<(Snowflake, i32, Option<Snowflake>)>,
}

fn channel_layout_rank(kind: ChannelKind) -> u8 {
    match kind {
        ChannelKind::GuildText
        | ChannelKind::GuildAnnouncement
        | ChannelKind::GuildLink
        | ChannelKind::GuildForum
        | ChannelKind::GuildMedia => 0,
        ChannelKind::GuildVoice => 1,
        _ => 2,
    }
}

fn is_text_like(kind: ChannelKind) -> bool {
    channel_layout_rank(kind) == 0
}

pub(crate) fn can_drop_channel(
    dragged_kind: ChannelKind,
    target_kind: ChannelKind,
    target_parent_id: Option<Snowflake>,
    dragged_id: Snowflake,
    target_id: Snowflake,
) -> bool {
    if dragged_id == target_id || target_kind.is_private() || target_kind.is_thread() {
        return false;
    }
    if dragged_kind.is_category() {
        return target_parent_id.is_none() || target_kind.is_category();
    }
    if dragged_kind == ChannelKind::GuildVoice {
        return target_kind.is_category() || target_kind == ChannelKind::GuildVoice || is_text_like(target_kind);
    }
    target_kind != ChannelKind::GuildVoice
}

fn sort_channels_for_ordering<'a>(channels: &[&'a Channel]) -> Vec<&'a Channel> {
    let by_id: BTreeSet<Snowflake> = channels.iter().map(|c| c.id).collect();
    let mut children_by_parent: BTreeMap<Snowflake, Vec<&'a Channel>> = BTreeMap::new();
    let mut roots: Vec<&'a Channel> = Vec::new();
    for &ch in channels {
        match ch.parent_id {
            Some(pid) if by_id.contains(&pid) => children_by_parent.entry(pid).or_default().push(ch),
            _ => roots.push(ch),
        }
    }
    roots.sort_by_key(|c| (c.position, c.id));
    let mut ordered = Vec::with_capacity(channels.len());
    let mut seen = BTreeSet::new();
    for root in roots {
        ordered.push(root);
        seen.insert(root.id);
        if root.kind.is_category()
            && let Some(mut children) = children_by_parent.remove(&root.id)
        {
            children.sort_by_key(|c| (channel_layout_rank(c.kind), c.position, c.id));
            for child in children {
                ordered.push(child);
                seen.insert(child.id);
            }
        }
    }
    let mut remaining: Vec<&'a Channel> = channels.iter().copied().filter(|c| !seen.contains(&c.id)).collect();
    remaining.sort_by_key(|c| (c.position, c.id));
    ordered.extend(remaining);
    ordered
}

fn category_span_end(list: &[&Channel], category_id: Snowflake) -> usize {
    let Some(start) = list.iter().position(|c| c.id == category_id) else {
        return list.len();
    };
    let mut end = start + 1;
    while end < list.len() && list[end].parent_id == Some(category_id) {
        end += 1;
    }
    end
}

fn current_preceding_sibling(ordered: &[&Channel], target: &Channel) -> Option<Snowflake> {
    let idx = ordered.iter().position(|c| c.id == target.id)?;
    for cand in ordered[..idx].iter().rev() {
        if cand.parent_id == target.parent_id {
            return Some(cand.id);
        }
    }
    None
}

fn build_optimistic_updates(
    final_list: &[&Channel],
    moved_id: Snowflake,
    new_parent_id: Option<Snowflake>,
) -> Vec<(Snowflake, i32, Option<Snowflake>)> {
    let effective_parent = |c: &Channel| if c.id == moved_id { new_parent_id } else { c.parent_id };
    let mut counters: BTreeMap<(Option<Snowflake>, u8), i32> = BTreeMap::new();
    let mut updates = Vec::with_capacity(final_list.len());
    for &ch in final_list {
        let parent = effective_parent(ch);
        let bucket = (parent, channel_layout_rank(ch.kind));
        let pos = counters.entry(bucket).or_insert(0);
        let assigned = *pos;
        *pos += 1;
        if ch.position != assigned || ch.parent_id != parent {
            updates.push((ch.id, assigned, parent));
        }
    }
    updates
}

pub(crate) fn plan_channel_move(
    state: &ClientState,
    guild_id: Snowflake,
    dragged_id: Snowflake,
    target_id: Snowflake,
    drop_pos: ChannelDropPosition,
) -> Option<ChannelMovePlan> {
    let guild_channels: Vec<&Channel> = state
        .channels
        .values()
        .filter(|c| c.guild_id == Some(guild_id) && !c.kind.is_thread())
        .collect();
    let dragged = guild_channels.iter().copied().find(|c| c.id == dragged_id)?;
    let target = guild_channels.iter().copied().find(|c| c.id == target_id)?;
    if !can_drop_channel(dragged.kind, target.kind, target.parent_id, dragged_id, target_id) {
        return None;
    }
    let ordered = sort_channels_for_ordering(&guild_channels);
    let is_category = dragged.kind.is_category();
    let block: Vec<&Channel> = if is_category {
        ordered
            .iter()
            .copied()
            .filter(|c| c.id == dragged_id || c.parent_id == Some(dragged_id))
            .collect()
    } else {
        vec![dragged]
    };
    let block_ids: BTreeSet<Snowflake> = block.iter().map(|c| c.id).collect();
    if block_ids.contains(&target_id) {
        return None;
    }
    let base_list: Vec<&Channel> = ordered.iter().copied().filter(|c| !block_ids.contains(&c.id)).collect();
    let target_idx = base_list.iter().position(|c| c.id == target_id)?;
    let target_ch = base_list[target_idx];

    let (mut insert_idx, new_parent_id) = if is_category {
        let idx = match drop_pos {
            ChannelDropPosition::Before => target_idx,
            ChannelDropPosition::After | ChannelDropPosition::Inside => {
                if target_ch.kind.is_category() {
                    category_span_end(&base_list, target_ch.id)
                } else {
                    target_idx + 1
                }
            }
        };
        (idx, None)
    } else if target_ch.kind.is_category() {
        match drop_pos {
            ChannelDropPosition::Before => (target_idx, None),
            ChannelDropPosition::After | ChannelDropPosition::Inside => {
                (category_span_end(&base_list, target_ch.id), Some(target_ch.id))
            }
        }
    } else {
        let idx = match drop_pos {
            ChannelDropPosition::Before => target_idx,
            ChannelDropPosition::After | ChannelDropPosition::Inside => target_idx + 1,
        };
        (idx, target_ch.parent_id)
    };

    if !is_category && let Some(pid) = new_parent_id {
        let siblings: Vec<(usize, &Channel)> = base_list
            .iter()
            .enumerate()
            .filter(|(_, c)| c.parent_id == Some(pid))
            .map(|(i, c)| (i, *c))
            .collect();
        if dragged.kind == ChannelKind::GuildVoice {
            let last_text = siblings.iter().filter(|(_, c)| is_text_like(c.kind)).map(|(i, _)| *i).max();
            let cat_idx = base_list.iter().position(|c| c.id == pid).unwrap_or(0);
            let min_idx = last_text.map_or(cat_idx + 1, |i| i + 1);
            if insert_idx < min_idx {
                insert_idx = min_idx;
            }
        } else if is_text_like(dragged.kind)
            && let Some(first_voice) = siblings
                .iter()
                .filter(|(_, c)| c.kind == ChannelKind::GuildVoice)
                .map(|(i, _)| *i)
                .min()
            && insert_idx > first_voice
        {
            insert_idx = first_voice;
        }
    }

    let mut final_list = Vec::with_capacity(base_list.len() + block.len());
    final_list.extend_from_slice(&base_list[..insert_idx]);
    final_list.extend_from_slice(&block);
    final_list.extend_from_slice(&base_list[insert_idx..]);

    let inserted_idx = final_list.iter().position(|c| c.id == dragged_id)?;
    let preceding_sibling_id = final_list[..inserted_idx]
        .iter()
        .rev()
        .find(|cand| {
            if is_category {
                cand.parent_id.is_none()
            } else {
                cand.parent_id == new_parent_id
            }
        })
        .map(|c| c.id);

    if dragged.parent_id == new_parent_id && current_preceding_sibling(&ordered, dragged) == preceding_sibling_id {
        return None;
    }

    let siblings_without_block: Vec<&Channel> = ordered
        .iter()
        .copied()
        .filter(|c| c.parent_id == new_parent_id && !block_ids.contains(&c.id))
        .collect();
    let position = match preceding_sibling_id {
        None => 0u32,
        Some(prev_id) => {
            let idx = siblings_without_block.iter().position(|c| c.id == prev_id)?;
            u32::try_from(idx + 1).ok()?
        }
    };
    let updates = build_optimistic_updates(&final_list, dragged_id, new_parent_id);

    Some(ChannelMovePlan {
        channel_id: dragged_id,
        new_parent_id,
        preceding_sibling_id,
        position,
        updates,
    })
}

pub(crate) fn plan_channel_step_move(
    state: &ClientState,
    guild_id: Snowflake,
    channel_id: Snowflake,
    delta: i32,
) -> Option<ChannelMovePlan> {
    if delta == 0 {
        return None;
    }
    let ch = state.channels.get(&channel_id).filter(|c| c.guild_id == Some(guild_id))?;
    let mut peers: Vec<&Channel> = state
        .channels
        .values()
        .filter(|c| {
            c.guild_id == Some(guild_id)
                && !c.kind.is_thread()
                && c.parent_id == ch.parent_id
                && channel_layout_rank(c.kind) == channel_layout_rank(ch.kind)
        })
        .collect();
    peers.sort_by_key(|c| (c.position, c.id));
    let idx = peers.iter().position(|c| c.id == channel_id)?;
    if delta < 0 {
        let prev = peers.get(idx.checked_sub(1)?)?;
        plan_channel_move(state, guild_id, channel_id, prev.id, ChannelDropPosition::Before)
    } else {
        let next = peers.get(idx + 1)?;
        plan_channel_move(state, guild_id, channel_id, next.id, ChannelDropPosition::After)
    }
}

pub(crate) fn plan_channel_move_to_category(
    state: &ClientState,
    guild_id: Snowflake,
    channel_id: Snowflake,
    target_category: Option<Snowflake>,
) -> Option<ChannelMovePlan> {
    let ch = state.channels.get(&channel_id).filter(|c| c.guild_id == Some(guild_id))?;
    if ch.kind.is_category() || ch.parent_id == target_category {
        return None;
    }
    if let Some(cat_id) = target_category {
        return plan_channel_move(state, guild_id, channel_id, cat_id, ChannelDropPosition::Inside);
    }
    let guild_channels: Vec<&Channel> = state
        .channels
        .values()
        .filter(|c| c.guild_id == Some(guild_id) && !c.kind.is_thread())
        .collect();
    let ordered = sort_channels_for_ordering(&guild_channels);
    if let Some(last_root) = ordered
        .iter()
        .rev()
        .find(|c| c.parent_id.is_none() && !c.kind.is_category() && channel_layout_rank(c.kind) == channel_layout_rank(ch.kind))
    {
        return plan_channel_move(state, guild_id, channel_id, last_root.id, ChannelDropPosition::After);
    }
    if let Some(first_root) = ordered.iter().find(|c| c.parent_id.is_none()) {
        return plan_channel_move(state, guild_id, channel_id, first_root.id, ChannelDropPosition::Before);
    }
    None
}

impl ClientView {
    pub(crate) fn reorder_guild_channel(
        &mut self,
        guild_id: Snowflake,
        channel_id: Snowflake,
        target_id: Snowflake,
        drop_pos: ChannelDropPosition,
        cx: &mut Context<Self>,
    ) -> bool {
        let plan = {
            let state = self.backend.state();
            if !state.can_manage_guild_channels(guild_id) {
                return false;
            }
            plan_channel_move(&state, guild_id, channel_id, target_id, drop_pos)
        };
        let Some(plan) = plan else {
            self.channel_drag = ChannelDragState::default();
            cx.notify();
            return false;
        };
        self.apply_channel_move_plan(guild_id, plan, cx);
        true
    }

    pub(crate) fn move_guild_channel_step(
        &mut self,
        channel_id: Snowflake,
        delta: i32,
        cx: &mut Context<Self>,
    ) -> bool {
        let plan = {
            let state = self.backend.state();
            let Some(guild_id) = state.channels.get(&channel_id).and_then(|c| c.guild_id) else {
                return false;
            };
            if !state.can_manage_guild_channels(guild_id) {
                return false;
            }
            plan_channel_step_move(&state, guild_id, channel_id, delta).map(|p| (guild_id, p))
        };
        let Some((guild_id, plan)) = plan else { return false };
        self.apply_channel_move_plan(guild_id, plan, cx);
        true
    }

    pub(crate) fn move_guild_channel_to_category(
        &mut self,
        channel_id: Snowflake,
        parent_id: Option<Snowflake>,
        cx: &mut Context<Self>,
    ) -> bool {
        let plan = {
            let state = self.backend.state();
            let Some(guild_id) = state.channels.get(&channel_id).and_then(|c| c.guild_id) else {
                return false;
            };
            if !state.can_manage_guild_channels(guild_id) {
                return false;
            }
            plan_channel_move_to_category(&state, guild_id, channel_id, parent_id).map(|p| (guild_id, p))
        };
        let Some((guild_id, plan)) = plan else { return false };
        self.apply_channel_move_plan(guild_id, plan, cx);
        true
    }

    fn apply_channel_move_plan(&mut self, guild_id: Snowflake, plan: ChannelMovePlan, cx: &mut Context<Self>) {
        self.channel_drag = ChannelDragState::default();
        self.backend.reorder_guild_channel(
            guild_id,
            plan.channel_id,
            plan.position,
            plan.new_parent_id,
            plan.preceding_sibling_id,
            false,
            plan.updates,
        );
        self.refresh(cx);
    }

    pub(crate) fn category_collapsed(&self, state: &ClientState, guild: Snowflake, category: Snowflake) -> bool {
        state.current_user_id()
            .and_then(|account| self.prefs.data.category_collapse.get(&account))
            .and_then(|categories| categories.get(&category)).copied()
            .unwrap_or_else(|| state.category_collapsed(guild, category))
    }

    pub(crate) fn set_category_collapsed(&mut self, categories: &[Snowflake], collapsed: bool, cx: &mut Context<Self>) {
        let account = self.backend.state().current_user_id();
        if let Some(account) = account {
            self.prefs.set_category_collapse(account, categories, collapsed);
            self.refresh(cx);
        }
    }
}

pub fn render(view: &ClientView, theme: &Theme, window: &mut gpui_kit::Window, cx: &mut Context<ClientView>) -> AnyElement {
    if view.place == Place::Explore {
        return super::explore::render_sidebar(view, theme, cx);
    }
    if view.favorites_selected {
        return super::favorites_list::render_sidebar(view, theme, cx);
    }
    let header_bar = match view.place {
        Place::Home => div()
            .h(px(theme.sizes.header_height))
            .flex_none()
            .px_2()
            .bg(theme.background_secondary)
            .border_b_1()
            .border_color(theme.user_area_divider)
            .flex()
            .items_center()
            .flx("channel.direct-message.dm-list.dm-list-header.show.button")
            .child(
                div()
                    .id("dm-quick-switcher-btn")
                    .role(Role::Button)
                    .aria_label(l10n::tr("Quick switcher"))
                    .debug_selector(|| "dm-quick-switcher-btn".to_owned())
                    .relative()
                    .w_full()
                    .h(px(28.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(px(12.))
                    .rounded(px(6.))
                    .text_color(theme.muted_foreground)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover_bg).text_color(theme.foreground))
                    .on_click(cx.listener(|this, _, window, cx| this.open_quick_switcher(window, cx)))
                    .flx("channel.direct-message.dm-list.dm-list-header-button")
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(19.5))
                            .font_weight(FontWeight::MEDIUM)
                            .flx("channel.direct-message.dm-list.dm-list-header-text")
                            .child(l10n::tr("Quick switcher")),
                    )
                    .child(
                        div()
                            .absolute()
                            .right(px(8.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .flex_none()
                            .flx("channel.direct-message.dm-list.dm-list-header-shortcut")
                            .child(
                                div()
                                    .h(px(18.))
                                    .min_w(px(18.))
                                    .px(px(4.))
                                    .rounded(px(4.))
                                    .bg(theme.background_modifier_accent)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child("CTRL"),
                            )
                            .child(
                                div()
                                    .h(px(18.))
                                    .min_w(px(18.))
                                    .px(px(4.))
                                    .rounded(px(4.))
                                    .bg(theme.background_modifier_accent)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child("K"),
                            ),
                    ),
            )
            .into_any_element(),
        Place::Guild(id) => {
            let name = view
                .guilds
                .iter()
                .find(|g| g.id == id)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            let can_manage_guild = view.backend.state().can_manage_guild(id);
            let can_manage_roles = view.backend.state().can_manage_guild_roles(id);
            let can_open_settings = can_manage_guild || can_manage_roles;
            let menu_open = view.guild_header_popout_open;
            let header_row = div()
                .relative()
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
                .hover(|s| s.bg(theme.hover_bg))
                .id("guild-header")
                .role(Role::Button)
                .aria_label(l10n::tr("Community menu"))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.toggle_guild_header_popout(cx)))
                .flx("app.guild-header.header-wrapper")
                .flx("app.guild-header-shell.button.context-menu-wrapper")
                .child(
                    div()
                        .id("guild-header-title")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .text_color(theme.foreground)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flx_text("app.guild-header.guild-name", name.to_string())
                        .child(name),
                )
                .child(
                    div()
                        .debug_selector(|| "guild-header-menu-btn".to_owned())
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(16.))
                        .text_color(theme.foreground)
                        .child({
                            let caret = Icon::new(AppIcon::CaretDown).with_size(px(16.));
                            if menu_open { caret.rotate(gpui_kit::radians(std::f32::consts::PI)) } else { caret }
                        })
                        .flx("app.guild-header.caret-icon"),
                );

            let dark = theme.background.l < 0.5;
            let popout_bg: gpui_kit::Hsla = if dark { rgb(0x2a2730).into() } else { theme.background_secondary };
            let popout_border: gpui_kit::Hsla = if dark { rgba(0xc9c5d326).into() } else { theme.border };
            let item_color: gpui_kit::Hsla = if dark { rgb(0xf4f4f6).into() } else { theme.foreground };
            let danger_color: gpui_kit::Hsla = rgb(0xe8605f).into();
            let is_owner = view.current_guild_is_owner();
            let can_manage = view.can_manage_guild_channels;
            let (can_invite, hide_muted) = {
                let state = view.backend.state();
                (
                    crate::ui::invite_modal::can_invite_in_guild(&state, id, view.selected_channel),
                    state.guild_hides_muted_channels(id),
                )
            };
            let hover_bg = theme.hover_bg;
            let item = move |key: &'static str, label: &'static str, color: gpui_kit::Hsla| {
                div()
                    .id(key)
                    .debug_selector(move || key.to_owned())
                    .flx("guild.guild-header-popout.guild-header-popout-item.item-button.select")
                    .w_full()
                    .h(px(32.))
                    .flex_none()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(color)
                    .hover(move |s| s.bg(hover_bg))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .flx_text("guild.guild-header-popout.guild-header-popout-item.item-title", label)
                            .child(l10n::tr(label)),
                    )
            };
            let icon = |i: AppIcon, color: gpui_kit::Hsla| {
                div().flex_none().size(px(20.)).mr(px(1.)).child(Icon::new(i).with_size(px(20.)).text_color(color))
            };
            let popout = menu_open.then(|| {
                let c = item_color;
                let list = div()
                    .id("guild-header-popout")
                    .debug_selector(|| "guild-header-popout".to_owned())
                    .flx("guild.guild-header-popout.container")
                    .absolute()
                    .top(px(theme.sizes.header_height + 8.))
                    .left(px(16.))
                    .w(px(288.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(popout_border)
                    .bg(popout_bg)
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(can_invite, |d| {
                        d.child(
                            item("guild-popout-invite", "Invite members", c)
                                .child(icon(AppIcon::UserPlusFill, c))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.guild_header_popout_open = false;
                                    this.open_invite_members(id, window, cx);
                                })),
                        )
                    })
                    .when(can_open_settings, |d| {
                        d.child(
                            item("guild-popout-roles", "Community settings", c)
                                .child(icon(AppIcon::Gear, c))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.guild_header_popout_open = false;
                                    if this.backend.state().can_manage_guild(id) {
                                        this.open_guild_overview(id, window, cx);
                                    } else {
                                        this.open_access(Scope::Guild(id), window, cx);
                                    }
                                })),
                        )
                    })
                    .when(can_manage, |d| {
                        d.child(
                            item("guild-popout-create-channel", "Create channel", c)
                                .child(icon(AppIcon::PlusCircleFill, c))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.guild_header_popout_open = false;
                                    this.open_create_channel(None, window, cx);
                                })),
                        )
                        .child(
                            item("guild-popout-create-category", "Create category", c)
                                .child(icon(AppIcon::FolderPlusFill, c))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.guild_header_popout_open = false;
                                    this.open_create_category(window, cx);
                                })),
                        )
                    })
                    .child(
                        item("guild-popout-notifications", "Notification settings", c)
                            .child(icon(AppIcon::Bell, c))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.guild_header_popout_open = false;
                                this.open_guild_notifications(id, window, cx);
                            })),
                    )
                    .child(
                        item("guild-popout-privacy", "Privacy settings", c)
                            .child(icon(AppIcon::Shield, c))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.guild_header_popout_open = false;
                                this.open_guild_privacy(id, window, cx);
                            })),
                    )
                    .child(
                        item("guild-popout-edit-profile", "Edit community profile", c)
                            .child(icon(AppIcon::UserCircle, c))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.guild_header_popout_open = false;
                                this.open_guild_profile(id, window, cx);
                            })),
                    )
                    .child(
                        item("guild-popout-hide-muted", "Hide muted channels", c)
                            .flx("guild.guild-header-popout.guild-header-popout-checkbox-item.item-button.click")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_hide_muted_channels(id, cx);
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(checkbox_css::CHECKBOX_WIDTH))
                                    .h(px(checkbox_css::CHECKBOX_HEIGHT))
                                    .mr(px(1.))
                                    .rounded(px(checkbox_css::BOX_BORDER_RADIUS))
                                    .border(px(checkbox_css::CHECKBOX_BORDER_WIDTH))
                                    .border_color(c)
                                    .when(hide_muted, |d| d.bg(c))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(hide_muted, |d| {
                                        d.child(Icon::new(AppIcon::Check).with_size(px(14.)).text_color(popout_bg))
                                    }),
                            ),
                    )
                    .when(!is_owner, |d| {
                        d.child(
                            item("guild-popout-delete-messages", "Delete my messages", danger_color)
                                .child(icon(AppIcon::Trash, danger_color))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.guild_header_popout_open = false;
                                    this.open_delete_my_guild_messages(id, window, cx);
                                })),
                        )
                        .child(
                            item("guild-popout-leave", "Leave community", danger_color)
                                .child(icon(AppIcon::SignOutFill, danger_color))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.guild_header_popout_open = false;
                                    this.open_leave_guild(id, window, cx);
                                })),
                        )
                    });
                deferred(list).with_priority(10)
            });

            div()
                .relative()
                .flex()
                .flex_col()
                .child(header_row)
                .children(popout)
                .into_any_element()
        }
        Place::Explore => return super::explore::render_sidebar(view, theme, cx),
    };
    let scroller = div()
        .id("channel-list")
        .role(Role::Navigation)
        .aria_label(l10n::tr("Channels"))
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .when(view.place == Place::Home, |d| {
            d.bg(theme.background_secondary)
                .flx("channel.direct-message.dm-list.desktop-scroller")
        })
        .when(view.place != Place::Home, |d| {
            d.on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.close_overlay(window, cx);
                    if let Place::Guild(guild_id) = this.place {
                        open_context_menu(SidebarMenuKind::ChannelList(guild_id), this, ev, cx);
                    }
                }),
            )
        })
        .track_scroll(&view.channel_list_scroll)
        .on_scroll(cx.listener(|_, _, _, cx| {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(45))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }))
        .overflow_y_scroll();
    let mut list = div()
        .when(view.place != Place::Home, |d| channel_list_css::apply_channel_groups_container(d, theme))
        .flex()
        .flex_col()
        .w_full()
        .pt(px(if view.place == Place::Home { 0. } else { 11. }))
        .pb(px(if view.place == Place::Home { 0. } else { 10. })) // official `bottom-drop-zone` (10px)
        .gap(px(1.))
        .children(crate::parity_probe::scroll_anchor("app.channel-list-content.channel-list-scroller", 0))
        .when(view.place == Place::Home, |d| {
            d.px(px(8.)).flx("channel.direct-message.dm-list.scroller-content")
        });
    if view.place == Place::Home {
        let notes_id = view
            .backend
            .state()
            .dm_channels()
            .into_iter()
            .find(|c| c.kind == fluxer_client_core::state::ChannelKind::DmPersonalNotes)
            .map(|c| c.id);
        let friends_active = view.selected_channel.is_none();
        let notes_active = notes_id.is_some() && view.selected_channel == notes_id;
        let flx = ClickableFlx {
            button: "channel.direct-message.dm-list.clickable-item.clickable-item.button",
            inner: "channel.direct-message.dm-list.clickable-item-inner",
            content: "channel.direct-message.dm-list.clickable-item-content",
            icon: "channel.direct-message.dm-list.clickable-item-icon",
            icon_svg: "channel.direct-message.dm-list.icon-size5--4",
            text: "channel.direct-message.dm-list.clickable-item-text",
        };
        let flx_notes = ClickableFlx {
            button: "channel.direct-message.dm-list.clickable-item.clickable-item.button",
            inner: "",
            content: "channel.direct-message.dm-list.clickable-item-content--2",
            icon: "channel.direct-message.dm-list.clickable-item-icon--2",
            icon_svg: "channel.direct-message.dm-list.icon-size5--5",
            text: "channel.direct-message.dm-list.clickable-item-text--2",
        };
        let pending = view.pending_incoming;
        let notes_target_id = notes_id.or_else(|| view.backend.state().current_user_id());
        list = list
            // `DirectMessageList` leading `var(--spacing-2)` spacer.
            .child(div().flex_none().h(px(8.)).flx("channel.direct-message.dm-list.div--2"))
            .child(clickable_item(
                "home-friends",
                l10n::tr("Friends"),
                AppIcon::UsersThreeFill,
                friends_active,
                flx,
                theme,
                (pending > 0).then(|| badge(pending, theme).into_any_element()),
                None,
                cx.listener(|this, _, _, cx| this.open_friends(cx)),
            ))
            .child(clickable_item(
                "home-personal-notes",
                l10n::tr("Personal notes"),
                AppIcon::NotePencilFill,
                notes_active,
                flx_notes,
                theme,
                None,
                notes_target_id.map(|cid| {
                    Box::new(cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_personal_notes_menu(cid, ev.position, window, cx);
                    }))
                        as Box<dyn Fn(&gpui_kit::MouseDownEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static>
                }),
                cx.listener(|this, _, _, cx| this.open_personal_notes(cx)),
            ))
            // `.dmSectionSeparator`: 1px, full width, 0.5rem vertical margin.
            .child(
                div()
                    .flex_none()
                    .h(px(1.))
                    .my(px(8.))
                    .mx(px(-8.))
                    .bg(theme.subtle_fill)
                    .flx("channel.direct-message.dm-list.dm-section-separator"),
            )
            // `.dmSectionHeader`: 0.5rem margins and inline padding.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .my(px(8.))
                    .px(px(8.))
                    .flx("channel.direct-message.dm-list.dm-section-header")
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .text_color(theme.muted_foreground)
                            .flx("channel.direct-message.dm-list.dm-section-header-text")
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .line_height(px(16.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .flx("channel.direct-message.dm-list.dm-section-header-label")
                                    .child(l10n::tr("Direct messages")),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .size(px(16.))
                            .debug_selector(|| "create-group-dm-btn".to_owned())
                            .flx("channel.direct-message.direct-message-list.dm-list.dm-create-button-tooltip-target")
                            .child(
                                div()
                                    .id("create-group-dm-btn")
                                    .role(Role::Button)
                                    .aria_label(l10n::tr("Create group DM"))
                                    .size(px(16.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_color(theme.muted_foreground)
                                    .hover(|s| s.text_color(theme.foreground))
                                    .on_click(cx.listener(|this, _, window, cx| this.open_create_group_dm(window, cx)))
                                    .flx("channel.direct-message.dm-list.dm-create-button.open-create-dm-modal")
                                    .tooltip(move |window, cx| Tooltip::new(l10n::tr("Create DM")).build(window, cx))
                                    .child(
                                        div()
                                            .size(px(16.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flx("channel.direct-message.dm-list.icon-size4--2")
                                            .child(Icon::new(AppIcon::Plus).with_size(px(16.))),
                                    ),
                            ),
                    ),
            );
    }
    let mut floating_edges = crate::client_view::unread::FloatingUnreadEdges::default();
    if view.place == Place::Home {
        let mut dm_list = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .bg(theme.background_secondary)
            .flx("channel.direct-message.dm-list.dm-channel-list");
        for c in &view.channels {
            dm_list = dm_list.child(render_channel(view, c, theme, window, cx));
        }
        list = list
            .child(dm_list)
            .child(div().flex_none().h(px(super::user_panel::user_area_bottom_reserve())).flx("channel.direct-message.dm-list.bottom-spacer"));
    } else {
        let state = view.backend.state();
        let visible_channels: Vec<_> = view.channels.iter().filter(|c| {
            if Some(c.id) == view.selected_channel || Some(c.id) == view.voice.channel_id {
                return true;
            }
            let Place::Guild(guild_id) = view.place else { return true };
            state.channels.get(&c.id).and_then(|channel| channel.parent_id)
                .is_none_or(|parent| !view.category_collapsed(&state, guild_id, parent))
        }).collect();
        drop(state);
        let mut floating_rows = Vec::new();
        let mut y = 11.0_f32;
        for c in &visible_channels {
            let row_h = if c.is_category {
                32.0
            } else if c.is_thread {
                30.0
            } else {
                32.0
            };
            if !c.is_category {
                let disp = channel_unread_display_for(view, c, false);
                let severity = if disp.has_mentions {
                    Some(crate::client_view::unread::UnreadSeverity::Mention)
                } else if disp.show_dot && !disp.dot_muted {
                    Some(crate::client_view::unread::UnreadSeverity::Unread)
                } else {
                    None
                };
                if let Some(severity) = severity {
                    floating_rows.push(crate::client_view::unread::FloatingUnreadRow {
                        top: y,
                        bottom: y + row_h,
                        severity,
                    });
                }
            }
            y += row_h + 1.0;
            list = list.child(render_channel(view, c, theme, window, cx));
        }
        let scroll_top = (-f32::from(view.channel_list_scroll.offset().y)).max(0.0);
        let viewport_h = f32::from(view.channel_list_scroll.bounds().size.height);
        floating_edges = crate::client_view::unread::compute_floating_unread_edges(
            &floating_rows,
            scroll_top,
            viewport_h,
        );
        // Official `bottomSpacer`: keep the last channel clear of the floating user area
        // (card + voice connection panel + inset), whose height varies.
        list = list.child(div().flex_none().h(px(super::user_panel::user_area_bottom_reserve())));
    }
    let floating_overlay = render_floating_unread_overlay(floating_edges, theme, cx);
    div()
        .flex()
        .flex_col()
        .w(px(view.effective_sidebar_width()))
        .h_full()
        .flex_none()
        .bg(theme.background_secondary)
        .when(view.place == Place::Home, |d| {
            d.flx("channel.direct-message.dm-list.dm-list-container")
        })
        .child(header_bar)
        .child(
            div().relative().flex_1().min_h_0().flex().flex_col()
                .children(crate::parity_probe::scroll_viewport("app.channel-list-content.channel-list-scroller"))
                .when(view.prefs.advanced_flag("accessibility-smooth-scrolling", true), |d| {
                    d.child(super::message_list::smooth_wheel("channel-list-wheel", false))
                })
                .child(scroller.child(list))
                .children(floating_overlay),
        )
        .into_any_element()
}

/// Official `ScrollIndicatorOverlay`: top/bottom floating "New messages" pills for off-screen unread channels.
#[inline(never)]
fn render_floating_unread_overlay(
    edges: crate::client_view::unread::FloatingUnreadEdges,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let pill = |id: &'static str,
                flx: &'static str,
                target: crate::client_view::unread::FloatingUnreadTarget,
                is_top: bool,
                cx: &mut Context<ClientView>| {
        let bg = match target.severity {
            crate::client_view::unread::UnreadSeverity::Mention => theme.danger,
            crate::client_view::unread::UnreadSeverity::Unread => theme.nagbar_neutral,
        };
        let label = l10n::tr("New messages");
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .debug_selector(move || id.to_owned())
            .px(px(12.))
            .py(px(4.))
            .rounded(px(999.))
            .bg(bg)
            .text_color(theme.on_fill)
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(FontWeight::SEMIBOLD)
            .shadow_md()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.scroll_channel_list_to_unread(target, is_top, cx);
            }))
            .flx(flx)
            .child(label)
    };
    if let Some(target) = edges.top {
        out.push(
            div()
                .absolute()
                .top(px(8.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(pill(
                    "channel-list-unread-top",
                    "app.channel-list-content.floating-unread-top",
                    target,
                    true,
                    cx,
                ))
                .into_any_element(),
        );
    }
    if let Some(target) = edges.bottom {
        out.push(
            div()
                .absolute()
                .bottom(px(80.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(pill(
                    "channel-list-unread-bottom",
                    "app.channel-list-content.floating-unread-bottom",
                    target,
                    false,
                    cx,
                ))
                .into_any_element(),
        );
    }
    out
}

/// Parity tags of one `ClickableItem` row of the DM list.
struct ClickableFlx {
    button: &'static str,
    inner: &'static str,
    content: &'static str,
    icon: &'static str,
    icon_svg: &'static str,
    text: &'static str,
}

/// `DirectMessageList.module.css .clickableItem`: a 42px row with a 32px
/// round icon (`--guild-list-foreground`, brand when selected) and a
/// 16px/500 label.
#[allow(clippy::too_many_arguments)]
fn clickable_item(
    id: &'static str,
    label: String,
    icon: AppIcon,
    selected: bool,
    flx: ClickableFlx,
    theme: &Theme,
    trailing: Option<AnyElement>,
    on_right_click: Option<Box<dyn Fn(&gpui_kit::MouseDownEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static>>,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let (fg, icon_bg, icon_fg) = if selected {
        (theme.foreground, theme.brand, theme.on_fill)
    } else {
        (theme.muted_foreground, theme.guild_list_foreground, theme.foreground)
    };
    let content = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .flex_none()
                .size(px(32.))
                .rounded_full()
                .bg(icon_bg)
                .flex()
                .items_center()
                .justify_center()
                .flx(flx.icon)
                .child(
                    div()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flx(flx.icon_svg)
                        .child(Icon::new(icon).with_size(px(20.)).text_color(icon_fg)),
                ),
        )
        .child(
            div()
                .text_size(px(16.))
                .line_height(px(24.))
                .font_weight(FontWeight::MEDIUM)
                .flx(flx.text)
                .child(label.clone()),
        )
        .flx(flx.content);
    let mut inner = div().flex().flex_row().items_center().justify_between().w_full().child(content);
    if let Some(trailing) = trailing {
        inner = inner.child(trailing);
    }
    if !flx.inner.is_empty() {
        inner = inner.flx(flx.inner);
    }
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(selected)
        .debug_selector(move || id.to_owned())
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .w_full()
        .h(px(42.))
        .px(px(8.))
        .rounded(px(6.))
        .text_color(fg)
        .cursor_pointer()
        .when(selected, |d| d.bg(theme.subtle_fill))
        .when(!selected, |d| d.hover(|s| s.bg(theme.hover_bg).text_color(theme.foreground)))
        .when_some(on_right_click, |d, handler| d.on_mouse_down(gpui_kit::MouseButton::Right, handler))
        .on_click(on_click)
        .flx(flx.button)
        .child(inner)
        .into_any_element()
}

/// Resolved unread indicator display for a channel row (`ChannelUnreadState.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChannelUnreadDisplay {
    has_mentions: bool,
    is_highlight: bool,
    show_dot: bool,
    dot_muted: bool,
}

fn channel_unread_display(
    has_unread: bool,
    mention_count: u32,
    is_muted: bool,
    show_faded_muted_unread: bool,
    unread_badges_level: Option<i8>,
) -> ChannelUnreadDisplay {
    let raw_has_mentions = mention_count > 0;
    match unread_badges_level {
        Some(NO_MESSAGES) => ChannelUnreadDisplay {
            has_mentions: false,
            is_highlight: false,
            show_dot: false,
            dot_muted: false,
        },
        Some(ONLY_MENTIONS) => ChannelUnreadDisplay {
            has_mentions: raw_has_mentions,
            is_highlight: raw_has_mentions,
            show_dot: has_unread,
            dot_muted: has_unread,
        },
        Some(ALL_MESSAGES) => ChannelUnreadDisplay {
            has_mentions: raw_has_mentions,
            is_highlight: raw_has_mentions || has_unread,
            show_dot: has_unread,
            dot_muted: false,
        },
        _ => {
            let show_dot = has_unread && (!is_muted || show_faded_muted_unread);
            ChannelUnreadDisplay {
                has_mentions: raw_has_mentions,
                is_highlight: raw_has_mentions || (has_unread && !is_muted),
                show_dot,
                dot_muted: show_dot && is_muted,
            }
        }
    }
}

fn effective_unread_badges_level(view: &ClientView, c: &ChannelItem) -> Option<i8> {
    let Place::Guild(guild) = view.place else { return None };
    let state = view.backend.state();
    if !state.current_user_id().is_some_and(|id| view.prefs.data.unread_badge_customization_accounts.contains(&id)) {
        return None;
    }
    let settings = state.guild_settings.get(&Some(guild))?;
    if settings.muted {
        return Some(NO_MESSAGES);
    }
    let explicit = |level: i8| (ALL_MESSAGES..=NO_MESSAGES).contains(&level);
    let guild_level = settings.raw.get("message_notifications")
        .and_then(serde_json::Value::as_i64)
        .and_then(|level| i8::try_from(level).ok())
        .filter(|&level| explicit(level))
        .or_else(|| state.guilds.get(&guild).map(|guild| guild.effective_message_notifications()));
    if let Some(level @ (ALL_MESSAGES | NO_MESSAGES)) = guild_level {
        return Some(level);
    }
    let parent = state.channels.get(&c.id).and_then(|channel| channel.parent_id);
    let override_for = |id| settings.channel_overrides.get(&id)
        .and_then(|channel| channel.unread_badges).filter(|&level| explicit(level));
    override_for(c.id).or_else(|| parent.and_then(override_for)).or_else(|| {
        settings.raw.get("unread_badges").and_then(serde_json::Value::as_i64)
            .and_then(|level| i8::try_from(level).ok()).filter(|&level| explicit(level))
    })
}

fn channel_unread_display_for(view: &ClientView, c: &ChannelItem, show_faded_muted_unread: bool) -> ChannelUnreadDisplay {
    let level = effective_unread_badges_level(view, c);
    channel_unread_display(c.unread.unread, c.unread.mention_count, c.muted, show_faded_muted_unread, level)
}

/// Sidebar thread row nested under its parent channel (`SidebarThreadList.tsx`,
/// `SidebarThreadList.module.css`).
#[inline(never)]
fn render_sidebar_thread(
    view: &ClientView,
    c: &ChannelItem,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let thread_id = c.id;
    let selected = view.selected_channel == Some(thread_id)
        || view.thread_panel.as_ref().is_some_and(|p| p.thread_id == thread_id);
    let unread = c.unread.unread && !c.muted;
    let text_color = if selected || unread {
        theme.foreground
    } else if c.muted {
        theme.text_tertiary_muted
    } else {
        theme.muted_foreground
    };
    let spine_color = theme.muted_foreground.opacity(0.35);

    div()
        .id(("sidebar-thread-row", thread_id.0))
        .debug_selector(move || format!("sidebar-thread-{}", thread_id.0))
        .relative()
        .w_full()
        .h(px(30.))
        .pl(px(28.))
        .pr(px(8.))
        .flex()
        .flex_row()
        .items_center()
        .flx("threads.sidebar-thread-list.row")
        // Vertical spine continuation
        .child(
            div()
                .absolute()
                .left(px(22.))
                .top_0()
                .w(px(2.))
                .h(if c.is_last_thread { px(16.) } else { px(30.) })
                .bg(spine_color),
        )
        // Horizontal L-bend reach to the thread item
        .child(
            div()
                .absolute()
                .left(px(22.))
                .top(px(14.))
                .w(px(8.))
                .h(px(2.))
                .bg(spine_color),
        )
        .child(
            div()
                .id(("sidebar-thread-btn", thread_id.0))
                .flex_1()
                .min_w_0()
                .h(px(28.))
                .pl(px(6.))
                .pr(px(6.))
                .rounded(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.hover_bg))
                .hover(|s| s.bg(theme.hover_bg).text_color(theme.foreground))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_thread_panel(cx);
                    this.select_channel(thread_id, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .font_weight(if selected || unread { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                        .text_color(text_color)
                        .child(c.name.clone()),
                )
                .when(c.unread.mention_count > 0, |d| d.child(crate::ui::badge(c.unread.mention_count, theme))),
        )
        .into_any_element()
}

fn render_channel(view: &ClientView, c: &ChannelItem, theme: &Theme, window: &mut gpui_kit::Window, cx: &mut Context<ClientView>) -> AnyElement {
    let (muted_fg, fg) = (theme.text_tertiary_muted, theme.foreground);
    let row_group: SharedString = format!("channel-row-{}", c.id.0).into();
    let permissions = match view.place {
        Place::Guild(guild) if c.can_manage_permissions => {
            let channel = c.id;
            Some(div().id(("channel-permissions-wrap", channel.0))
                .debug_selector(move || format!("channel-permissions-{}", channel.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(Button::new(("channel-permissions", channel.0)).ghost().xsmall()
                    .icon(AppIcon::SlidersHorizontal)
                    .tooltip(l10n::tr("Permissions"))
                    .accessibility_label(l10n::tr("Permissions"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_access(Scope::Channel { guild, channel }, window, cx);
                    }))))
        }
        _ => None,
    };
    if c.is_thread {
        return render_sidebar_thread(view, c, theme, cx);
    }
    if c.is_category {
        let cat_id = c.id;
        let collapsed = match view.place {
            Place::Guild(guild_id) => view.category_collapsed(&view.backend.state(), guild_id, cat_id),
            _ => false,
        };
        let create_sel = format!("create-in-category-{}", cat_id.0);
        let edit_sel = format!("edit-channel-{}", cat_id.0);
        let has_affordances = c.can_manage || permissions.is_some();
        let drag_guild = match view.place {
            Place::Guild(guild_id) if view.can_manage_guild_channels => Some(guild_id),
            _ => None,
        };
        let cat_drop_indicator = (view.channel_drag.hover_target == Some(cat_id))
            .then_some(view.channel_drag.hover_indicator)
            .flatten()
            .map(|ind| render_drop_indicator(ind, view.channel_drag.hover_valid, theme));
        let cat_drag_name = c.name.clone();
        let weak_drag = cx.weak_entity();
        return div()
            .id(("category-row", cat_id.0))
            .group(row_group.clone())
            .when(true, |d| channel_item_css::apply_channel_item_category(d, theme))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .mx_2()
            .px_2()
            .mt(px(3.))
            .h(px(32.))
            .flex_none()
            .flx("app.generic-channel-item.long-pressable.click")
            .when_some(drag_guild, |d, guild_id| {
                d.on_drag(
                    ChannelDragPayload { guild_id, channel_id: cat_id, name: cat_drag_name },
                    move |drag, _, _, cx| {
                        let id = drag.channel_id;
                        let _ = weak_drag.update(cx, |this, cx| {
                            this.channel_drag.dragging = Some(id);
                            cx.notify();
                        });
                        cx.new(|_| ChannelDragPreview(drag.name.clone()))
                    },
                )
                .on_drag_move::<ChannelDragPayload>(cx.listener(
                    move |this, event: &DragMoveEvent<ChannelDragPayload>, _, cx| {
                        update_channel_drag_hover(this, cat_id, event, cx);
                    },
                ))
                .on_drop(cx.listener(move |this, drag: &ChannelDragPayload, _, cx| {
                    let indicator = if this.channel_drag.hover_target == Some(cat_id) {
                        this.channel_drag.hover_indicator.unwrap_or(ChannelDropIndicator::Bottom)
                    } else {
                        ChannelDropIndicator::Bottom
                    };
                    let drop_pos = match indicator {
                        ChannelDropIndicator::Top => ChannelDropPosition::Before,
                        ChannelDropIndicator::Bottom => ChannelDropPosition::Inside,
                    };
                    this.reorder_guild_channel(drag.guild_id, drag.channel_id, cat_id, drop_pos, cx);
                }))
            })
            .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.close_overlay(window, cx);
                        open_context_menu(SidebarMenuKind::Category(cat_id), this, ev, cx);
                    }),
            )
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(muted_fg)
            .font_weight(FontWeight::SEMIBOLD)
            .children(cat_drop_indicator)
            .child(
                div()
                    .id(("category-name", cat_id.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| view.set_category_collapsed(&[cat_id], !collapsed, cx)))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .flx_text("app.channel-item-content.category-name", c.name.to_string())
                    .flx("app.channel-item-content.category-content")
                    .flx("app.channel-item-content.tooltip--2")
                    .flx("app.channel-item-content.tooltip--3")
                    .tooltip({
                        let tip = c.name.clone();
                        move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .child(c.name.clone()),
            )
            .when(has_affordances, |d| {
                d.child(
                    div()
                        .id(("category-hover-affordance", cat_id.0))
                        .absolute()
                        .right(px(28.))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .flex_row_reverse()
                        .items_center()
                        .gap(px(2.))
                        .opacity(0.)
                        .group_hover(row_group.clone(), |s| s.opacity(1.))
                        .when(c.can_manage, |d| {
                            d.child(
                                div()
                                    .debug_selector(move || edit_sel.clone())
                                    .child(
                                        Button::new(("edit-channel", cat_id.0))
                                            .ghost()
                                            .xsmall()
                                            .icon(AppIcon::Gear)
                                            .tooltip(l10n::tr("Category settings"))
                                            .accessibility_label(l10n::tr("Category settings"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_edit_channel(cat_id, window, cx);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(move || create_sel.clone())
                                    .flx("app.channel-item.tooltip--2")
                                    .child(
                                        Button::new(("create-in-category", cat_id.0))
                                            .ghost()
                                            .xsmall()
                                            .icon(AppIcon::Plus)
                                            .tooltip(l10n::tr("Create channel"))
                                            .accessibility_label(l10n::tr("Create channel"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_create_channel(Some(cat_id), window, cx);
                                            })),
                                    ),
                            )
                        })
                        .children(permissions),
                )
            })
            .child(
                div()
                    .flex_none()
                    .size(px(12.))
                    .flx("app.channel-item.category-icon")
                    .flx("app.channel-item-content.channel-item-actions")
                    .child(Icon::new(if collapsed { AppIcon::CaretRight } else { AppIcon::CaretDown }).with_size(px(12.)).text_color(muted_fg)),
            )
            .into_any_element();
    }
    let is_voice = c.icon == ChannelIcon::Voice;
    let voice_active = is_voice && view.voice.channel_id == Some(c.id);
    let selected = (view.selected_channel == Some(c.id) && view.voice_join_preview.is_none())
        || voice_active
        || view.voice_join_preview == Some(c.id);
    let is_dm = c.icon == ChannelIcon::Dm;
    let (typing_mode, show_faded_muted_unread, dm_preview_mode, channel_typers, pinned, nickname, dm_status) = {
        let state = view.backend.state();
        let typing_mode = fluxer_client_core::rest::UserSettingsPatch::channel_typing_indicator_mode(
            &state.user_settings.raw,
        );
        let show_faded = fluxer_client_core::rest::UserSettingsPatch::show_faded_unread_on_muted_channels(
            &state.user_settings.raw,
        );
        let dm_preview = fluxer_client_core::rest::UserSettingsPatch::dm_message_preview_mode(
            &state.user_settings.raw,
        );
        let typers = if typing_mode != fluxer_client_core::rest::ChannelTypingIndicatorMode::Hidden {
            super::typing::channel_typers(&state, view.backend.media(), c.id, super::typing::now_ms())
        } else {
            Vec::new()
        };
        let nickname = state.channels.get(&c.id)
            .filter(|channel| channel.kind == fluxer_client_core::state::ChannelKind::Dm)
            .and_then(|channel| channel.recipients.iter().find(|user| Some(user.id) != state.current_user_id()))
            .and_then(|user| state.friend_nickname(user.id))
            .map(|nick| SharedString::from(nick.to_owned()));
        // `DMListItem.tsx`: a 1:1 DM without a message preview shows the peer's custom status instead.
        let one_to_one = state.channels.get(&c.id).is_some_and(|channel| channel.kind == ChannelKind::Dm);
        let dm_status = if is_dm && one_to_one { c.dm_user_id } else { None }
            .and_then(|user| state.presences.get(&user))
            .and_then(|p| p.custom_status.as_ref())
            .and_then(|s| super::custom_status_modal::display_parts(s, view.backend.media(), chrono::Utc::now()));
        (typing_mode, show_faded, dm_preview, typers, is_dm && state.pinned_dms.contains(&c.id), nickname, dm_status)
    };
    let dm_status = dm_status.filter(|_| c.dm_user_id.is_some());
    let display_name = nickname.unwrap_or_else(|| c.name.clone());
    let unread_disp = channel_unread_display_for(view, c, show_faded_muted_unread);
    let highlight_unread = unread_disp.is_highlight;
    let show_dm_preview = c.icon == ChannelIcon::Dm
        && c.dm_preview.is_some()
        && match dm_preview_mode {
            fluxer_client_core::rest::DmMessagePreviewMode::All => true,
            fluxer_client_core::rest::DmMessagePreviewMode::UnreadOnly => c.unread.unread,
            fluxer_client_core::rest::DmMessagePreviewMode::None => false,
        };
    let dm_status = dm_status.filter(|_| !show_dm_preview);
    let can_edit_row = view.place != Place::Home && c.can_manage;
    // Keep scoped permissions reachable when the server denies the channel editor.
    let row_permissions = if can_edit_row { None } else { permissions };
    // Official `canInviteToChannel(channel.id, guildId)`: the row's own channel must be invitable.
    let invite_guild = match view.place {
        Place::Guild(guild) => {
            let state = view.backend.state();
            (crate::ui::invite_modal::invitable_channel_id(&state, guild, Some(c.id)) == Some(c.id)).then_some(guild)
        }
        _ => None,
    };
    let channel_aria_label = if is_voice {
        format!("{} ({})", c.name, l10n::tr("Voice channel"))
    } else {
        display_name.to_string()
    };
    let (close_id, is_group_dm) = (c.id, c.is_group_dm);
    let drag_guild = match view.place {
        Place::Guild(guild_id) if !is_dm && view.can_manage_guild_channels => Some(guild_id),
        _ => None,
    };
    let row_drop_indicator = (!is_dm && view.channel_drag.hover_target == Some(close_id))
        .then_some(view.channel_drag.hover_indicator)
        .flatten()
        .map(|ind| render_drop_indicator(ind, view.channel_drag.hover_valid, theme));
    let row_drag_name = c.name.clone();
    let weak_drag = cx.weak_entity();
    let mut row = div()
        .id(("channel", c.id.0))
        .group(row_group.clone())
        .when(!is_dm, |d| channel_item_css::apply_channel_item_regular(d, theme))
        .role(Role::Button)
        .aria_label(channel_aria_label)
        .aria_selected(selected)
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(if is_dm { 12. } else { 6. }))
        .when(!is_dm, |d| d.mx_2())
        .pl_2()
        .pr_2()
        .when(is_dm, |d| d.h(px(42.)).flex_none())
        .when(!is_dm, |d| d.min_h(px(32.)))
        .text_size(px(16.))
        .line_height(px(20.))
        .font_weight(FontWeight::MEDIUM)
        .rounded(px(6.))
        .when(!is_dm, |d| d.flx("app.generic-channel-item.long-pressable.click"))
        .when(is_dm, |d| d.flx("channel.direct-message.dm-list-item.dm-item-selected.navigate-to"))
        .when_some(drag_guild, |d, guild_id| {
            d.on_drag(
                ChannelDragPayload { guild_id, channel_id: close_id, name: row_drag_name },
                move |drag, _, _, cx| {
                    let id = drag.channel_id;
                    let _ = weak_drag.update(cx, |this, cx| {
                        this.channel_drag.dragging = Some(id);
                        cx.notify();
                    });
                    cx.new(|_| ChannelDragPreview(drag.name.clone()))
                },
            )
            .on_drag_move::<ChannelDragPayload>(cx.listener(
                move |this, event: &DragMoveEvent<ChannelDragPayload>, _, cx| {
                    update_channel_drag_hover(this, close_id, event, cx);
                },
            ))
            .on_drop(cx.listener(move |this, drag: &ChannelDragPayload, _, cx| {
                let indicator = if this.channel_drag.hover_target == Some(close_id) {
                    this.channel_drag.hover_indicator.unwrap_or(ChannelDropIndicator::Bottom)
                } else {
                    ChannelDropIndicator::Bottom
                };
                let drop_pos = match indicator {
                    ChannelDropIndicator::Top => ChannelDropPosition::Before,
                    ChannelDropIndicator::Bottom => ChannelDropPosition::After,
                };
                this.reorder_guild_channel(drag.guild_id, drag.channel_id, close_id, drop_pos, cx);
            }))
        })
        .when(is_voice && !is_dm, |d| {
            let hover_bg = theme.hover_bg;
            d.drag_over::<VoiceMemberDragPayload>(move |style, drag, _, _| {
                if drag.current_channel_id == close_id { style } else { style.bg(hover_bg) }
            })
            .on_drop(cx.listener(move |this, drag: &VoiceMemberDragPayload, _, cx| {
                this.drop_voice_member(drag, close_id, cx);
            }))
        })
        .when(is_dm, |d| d.on_mouse_down(MouseButton::Right, cx.listener(move |view, event, window, cx| {
            cx.stop_propagation();
            view.close_overlay(window, cx);
            open_context_menu(SidebarMenuKind::Dm(close_id), view, event, cx);
        })))
        .when(!is_dm, |d| d.on_mouse_down(MouseButton::Right, cx.listener(move |view, event, window, cx| {
            cx.stop_propagation();
            view.close_overlay(window, cx);
            open_context_menu(SidebarMenuKind::Channel(close_id), view, event, cx);
        })))
        .children(row_drop_indicator)
        .text_color(if is_dm && !selected && !highlight_unread {
            theme.muted_foreground
        } else if (highlight_unread || selected) && (c.has_messages || is_voice) {
            fg
        } else {
            muted_fg
        })
        .when(selected, |d| d.bg(if is_dm { theme.subtle_fill } else { theme.accent }))
        .when(!selected, |d| d.hover(|s| s.bg(theme.hover_bg).text_color(fg)))
        .when(selected, |d| d.hover(|s| s.text_color(fg)))
        .when(is_voice || c.has_messages, |d| d.cursor_pointer())
        .when(unread_disp.show_dot && !selected, |d| {
            d.child(
                div()
                    .absolute()
                    .left(px(-8.))
                    .top(px(12.))
                    .w(px(4.))
                    .h(px(8.))
                    .rounded_r(px(4.))
                    .bg(if unread_disp.dot_muted { fg.opacity(0.45) } else { fg }),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(if is_dm { 12. } else { 6. }))
                .when(is_dm, |d| {
                    d.flx("channel.direct-message.dm-list-item.dm-item-content--2")
                })
                .when(!is_dm, |d| {
                    d.flx("app.channel-item.channel-item-core.tooltip")
                        .flx("app.channel-item.channel-item-core.tooltip--2")
                })
                .child(if c.icon == ChannelIcon::Dm {
                    let avatar = AvatarSpec {
                        user_id: c.dm_user_id.unwrap_or(c.id),
                        avatar_url: c.dm_avatar_url.clone(),
                        display_name: c.name.clone(),
                        size: 32.,
                        status: c.dm_status,
                        status_border_bg: Some(theme.background_secondary),
                    };
                    div()
                        .debug_selector(|| "dm-row-avatar".to_owned())
                        .flex_none()
                        .size(px(32.))
                        .when(is_dm, |d| d.flx("channel.direct-message.dm-list-item.dm-item-avatar-wrapper--2"))
                        .child(if c.is_group_dm {
                            render_group_dm_avatar(avatar, theme)
                        } else {
                            render_avatar(avatar, theme)
                        })
                        .into_any_element()
                } else {
                    let icon = match c.icon {
                        ChannelIcon::Voice => AppIcon::VoiceChannel,
                        ChannelIcon::Announcement => AppIcon::AnnouncementChannel,
                        ChannelIcon::Forum => AppIcon::ForumChannel,
                        ChannelIcon::Thread => AppIcon::Chats,
                        ChannelIcon::Link => AppIcon::LinkChannel,
                        _ => AppIcon::TextChannel,
                    };
                    div()
                        .id(("channel-icon", c.id.0))
                        .size(px(20.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .flex_none()
                                .size(px(20.))
                                .flx(match c.icon {
                                    ChannelIcon::Voice => "channel.channel-utils.get-icon.voice-channel-icon",
                                    _ => "channel.channel-utils.get-icon.text-channel-icon",
                                })
                                .child(
                                    Icon::new(icon)
                                        .with_size(px(20.))
                                        .text_color(if selected { fg } else { muted_fg }),
                                ),
                        )
                        .flx("app.channel-item-content.div")
                        .flx("app.channel-item-icon.tooltip")
                        .tooltip({
                            let tip = c.name.clone();
                            move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .into_any_element()
                })
                .child(if is_dm {
                    // `.dmItemInfo` / `.dmItemName` (20px lines) around the name text, plus optional preview.
                    let info = div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .when(!show_dm_preview && dm_status.is_none(), |d| d.h(px(20.)))
                        .flx("channel.direct-message.dm-list-item.dm-item-info--2")
                        .child(
                            div()
                                .min_w_0()
                                .h(px(20.))
                                .flex()
                                .flex_row()
                                .items_center()
                                .flx("channel.direct-message.dm-list-item.dm-item-name--2")
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .flx_text("channel.direct-message.dm-list-item.dm-item-name-text--2", display_name.to_string())
                                        .child(display_name.clone()),
                                )
                                .when(pinned, |d| d.child(
                                    div()
                                        .flex_none()
                                        .flx("channel.direct-message.dm-list-item.dm-item-pin-icon--2")
                                        .child(Icon::new(AppIcon::PushPin).with_size(px(14.)).text_color(theme.muted_foreground)),
                                )),
                        );
                    let info = info.children(dm_status.map(|(text, emoji, url)| {
                        div()
                            .min_w_0()
                            .h(px(16.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme.muted_foreground)
                            .children(emoji.map(|emoji| {
                                div().flex_none().size(px(14.)).flex().items_center().justify_center().child(match url {
                                    Some(url) => img(url).size(px(14.)).into_any_element(),
                                    None => div().child(emoji).into_any_element(),
                                })
                            }))
                            .children((!text.is_empty()).then(|| div().min_w_0().truncate().child(text)))
                    }));
                    if show_dm_preview && let Some(preview) = &c.dm_preview {
                        info.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(theme.muted_foreground)
                                .flx("channel.direct-message.dm-list-item.dm-item-preview")
                                .child(preview.clone()),
                        )
                        .into_any_element()
                    } else {
                        info.into_any_element()
                    }
                } else {
                    div()
                        .id(("channel-name", c.id.0))
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .flx_text("app.channel-item-content.channel-name", c.name.to_string())
                        .flx("app.channel-item-content.tooltip")
                        .tooltip({
                            let tip = c.name.clone();
                            move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .child(c.name.clone())
                        .into_any_element()
                })
                .when(is_dm, |d| {
                    let close_fg = if selected { fg } else { theme.muted_foreground };
                    d.child(
                        div()
                            .id(("dm-close", c.id.0))
                            .role(Role::Button)
                            .aria_label(format!("{} {}", l10n::tr("Close Direct Message"), c.name))
                            .flex_none()
                            .size(px(24.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(16.))
                            .line_height(px(24.))
                            .font_weight(FontWeight::NORMAL)
                            .cursor_pointer()
                            .opacity(0.)
                            .group_hover(row_group.clone(), |s| s.opacity(1.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_overlay(window, cx);
                                this.close_dm_channel(close_id, is_group_dm, window, cx);
                            }))
                            .when(is_dm, |d| {
                                d.flx("channel.direct-message.dm-list-item.dm-item-close-button.remove-channel")
                            })
                            .child(
                                div()
                                    .size(px(16.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(is_dm, |d| d.flx("channel.direct-message.dm-list-item.icon-size4"))
                                    .child(Icon::new(AppIcon::X).with_size(px(16.)).text_color(close_fg)),
                            ),
                    )
                }),
        )
        // Official trailing slot: gap plus reserved icon space (16px when selected).
        .when(!is_dm, |d| d.child(div().flex_none().w(px(if selected { 16. } else { 0. }))));
    if let Some(typing_el) = super::typing::channel_list_typing_indicator(&channel_typers, typing_mode, theme) {
        row = row.child(typing_el);
    }
    if c.muted {
        row = row.child(Icon::new(AppIcon::BellSlash).xsmall());
    }
    if unread_disp.has_mentions {
        row = row.child(badge(c.unread.mention_count, theme));
    } else if unread_disp.show_dot && !unread_disp.dot_muted {
        row = row.child(div().text_color(fg).child("•"));
    } else if unread_disp.show_dot && unread_disp.dot_muted {
        row = row.child(div().text_color(fg.opacity(0.45)).child("•"));
    }
    let voice_members = if is_voice {
        view.voice.members_in_channel(c.id)
    } else {
        Vec::new()
    };
    let hover_affordances_active = can_edit_row || invite_guild.is_some() || row_permissions.is_some();
    if is_voice && c.user_limit > 0 && !(selected && hover_affordances_active) {
        // Official `ChannelItem.tsx` + `VoiceChannelUserCount`: shown only when `user_limit > 0`,
        // and hidden whenever hover affordances (invite/settings) are visible (selected or hovered).
        let count_label = format!("{:02}/{:02}", voice_members.len(), c.user_limit);
        row = row.child(
            div()
                .mr(px(8.))
                .px(px(6.))
                .h(px(16.))
                .rounded(px(8.))
                .bg(theme.background_modifier_accent)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted_fg)
                .flx("app.channel-item.voice-user-count")
                .when(hover_affordances_active, |d| {
                    d.group_hover(row_group.clone(), |s| s.opacity(0.))
                })
                .child(count_label),
        );
    }
    if can_edit_row || invite_guild.is_some() || row_permissions.is_some() {
        let ch_id = c.id;
        let invite_sel = format!("invite-channel-{}", ch_id.0);
        let edit_sel = format!("edit-channel-{}", ch_id.0);
        row = row.child(
            div()
                .id(("channel-hover-affordance", ch_id.0))
                .absolute()
                .right(px(8.))
                .top_0()
                .bottom_0()
                .flex()
                .flex_row_reverse()
                .items_center()
                .gap(px(4.))
                .opacity(if selected { 1. } else { 0. })
                .when(!selected, |d| d.group_hover(row_group, |s| s.opacity(1.)))
                .when(can_edit_row, |d| {
                    d.child(
                        div()
                            .id(("edit-channel-wrap", ch_id.0))
                            .debug_selector(move || edit_sel.clone())
                            .flx("app.channel-item.channel-settings-button")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(
                                Button::new(("edit-channel", ch_id.0))
                                    .ghost()
                                    .xsmall()
                                    .icon(AppIcon::Gear)
                                    .tooltip(l10n::tr("Channel settings"))
                                    .accessibility_label(l10n::tr("Channel settings"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_edit_channel(ch_id, window, cx);
                                    })),
                            ),
                    )
                })
                .when_some(invite_guild, |d, guild| {
                    // Official `ChannelItemIcon`: a bare 16px icon button (no ghost padding),
                    // text-primary-muted at rest, text-primary on hover / when selected.
                    let (rest_fg, hover_fg) = (theme.muted_foreground, theme.foreground);
                    d.child(
                        div()
                            .id(("invite-channel", ch_id.0))
                            .when(true, |d| channel_item_icon_css::apply_icon_button(d, theme))
                            .role(Role::Button)
                            .aria_label(l10n::tr("Invite members"))
                            .debug_selector(move || invite_sel.clone())
                            .flex_none()
                            .text_color(if selected { hover_fg } else { rest_fg })
                            .hover(move |s| s.text_color(hover_fg))
                            .when(selected, |d| d.flx("app.channel-item.hover-affordance"))
                            .tooltip(|window, cx| Tooltip::new(l10n::tr("Invite members")).build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_invite_members_for(guild, Some(ch_id), window, cx);
                            }))
                            .child(Icon::new(AppIcon::UserPlusFill).with_size(px(16.))),
                    )
                })
                .children(row_permissions),
        );
    }
    if c.has_messages {
        let id = c.id;
        row = row.on_click(cx.listener(move |this, _, _, cx| this.select_channel(id, cx)));
    } else if is_voice {
        let id = c.id;
        // Official `ChannelItem.handleClick`/`handleDoubleClick`: see `voice_channel_row_clicked`.
        row = row.on_click(cx.listener(move |this, ev: &gpui_kit::ClickEvent, window, cx| {
            this.voice_channel_row_clicked(id, ev.click_count(), window, cx);
        }));
    }
    if !is_voice {
        return row.into_any_element();
    }
    let members = voice_members;
    if members.is_empty() {
        return row.into_any_element();
    }
    let mut list = div()
        .pl(px(24.))
        .pr(px(8.))
        .pt(px(4.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .flx("app.voice-participants-list.container");
    let can_drag_members = match view.place {
        Place::Guild(guild) => view.backend.state().can_move_members(guild),
        _ => false,
    };
    let weak_member_drag = cx.weak_entity();
    for member in members {
        let uid = member.user_id;
        let display = view.voice_member_name(member.guild_id, uid);
        let drag_payload = member.guild_id.filter(|_| can_drag_members).map(|guild_id| VoiceMemberDragPayload {
            guild_id,
            user_id: uid,
            current_channel_id: member.channel_id,
            name: display.clone(),
        });
        let being_dragged = view.channel_drag.member_dragging == Some(uid) && cx.has_active_drag();
        let weak_member_drag = weak_member_drag.clone();
        let member_avatar = view.voice_member_avatar_url(member.guild_id, uid);
        let is_muted = member.self_mute || member.mute;
        let is_deaf = member.self_deaf || member.deaf;
        let is_streaming = member.self_stream;
        let member_channel = member.channel_id;
        let is_speaking = view.voice.channel_id == Some(member_channel)
            && view.voice.is_speaking(uid)
            && !is_muted
            && !is_deaf;
        let stream_preview = super::video_viewer::stream_preview_target(view, &member);
        let has_stream_preview = stream_preview.is_some();
        let hover_member = member.clone();
        list = list.child(
            div()
                .id(("voice-member", uid.0))
                .h(px(32.))
                .px(px(6.))
                .rounded(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover_bg))
                .when(being_dragged, |row| row.opacity(0.5))
                .when_some(drag_payload, |row, payload| {
                    row.on_drag(payload, move |drag, _, _, cx| {
                        let id = drag.user_id;
                        let _ = weak_member_drag.update(cx, |this, cx| {
                            this.channel_drag.member_dragging = Some(id);
                            cx.notify();
                        });
                        cx.new(|_| VoiceMemberDragPreview(drag.name.clone()))
                    })
                })
                .when(is_streaming, |row| {
                    row.on_click(cx.listener(move |this, ev: &gpui_kit::ClickEvent, _, cx| {
                        if ev.click_count() >= 2 {
                            this.watch_and_focus_member_stream(member_channel, uid, cx);
                        }
                    }))
                })
                .when(has_stream_preview, |row| {
                    // Official `StreamWatchHoverPopout`: open 200ms, card 16px right of the row,
                    // close 150ms with a safe polygon (see `ui::stream_hover`); keyboard focus
                    // opens it too (`useFocus`).
                    let focus = view.stream_row_focus_handle(&hover_member, window, cx);
                    row.child(super::stream_hover::track_row(uid))
                        .track_focus(&focus)
                        .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                            this.stream_row_hover(hover_member.clone(), *hovered, window, cx);
                        }))
                })
                .flx("app.voice-participant-item.participant-row.click")
                // Official `VoiceParticipantContextMenu`: profile, user volume and local mute (the
                // voice panel's participant menu); the entrance sound row is not implemented.
                .on_mouse_down(
                    MouseButton::Right,
                    super::voice_panel::open_context_menu(super::voice_panel::VoiceMenuKind::ParticipantAvatar(uid), cx),
                )
                .child(
                    div()
                        .rounded_full()
                        .border_2()
                        .border_color(if is_speaking {
                            theme.status_online
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .child(render_avatar(
                            AvatarSpec {
                                user_id: uid,
                                avatar_url: member_avatar,
                                display_name: display.clone(),
                                size: 24.,
                                status: None,
                                status_border_bg: None,
                            },
                            theme,
                        )),
                )
                .child(
                    div()
                        .id(("voice-member-name", uid.0))
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted_fg)
                        .truncate()
                        .flx_text("app.voice-participant-item.participant-name", display.to_string())
                        .flx("app.voice-participant-item.tooltip")
                        .when(!has_stream_preview, |row| {
                            row.tooltip({
                                let tip = display.clone();
                                move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                            })
                        })
                        .child(display),
                )
                .when(is_streaming || is_muted || is_deaf, |row| {
                    row.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .flex_none()
                            .flx("app.voice-participant-item.icons-container")
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .flx("app.voice-state-icons.container")
                                    .when(is_streaming, |r| {
                                        r.child(
                                            div()
                                                .id(("voice-member-live", uid.0))
                                                .debug_selector(move || format!("voice-member-live-{}", uid.0))
                                                // Official `LiveBadge.module.css`: pill, 6px/2px padding, 10px/600, line-height 1.
                                                .px(px(6.))
                                                .py(px(2.))
                                                .rounded(px(9999.))
                                                .bg(theme.danger)
                                                .text_color(theme.on_fill)
                                                .text_size(px(10.))
                                                .line_height(px(10.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .flx("app.voice-state-icons.tooltip")
                                                .when(!has_stream_preview, |badge| {
                                                    badge.tooltip(move |window, cx| {
                                                        Tooltip::new(l10n::tr("Screen sharing"))
                                                            .build(window, cx)
                                                    })
                                                })
                                                .child("LIVE"),
                                        )
                                    })
                                    .when(is_muted, |r| {
                                        r.child(
                                            div()
                                                .id(("voice-member-muted", uid.0))
                                                .debug_selector(move || format!("voice-member-muted-{}", uid.0))
                                                .size(px(16.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .flx("app.voice-state-icons.icon")
                                                .flx("app.voice-state-icons.tooltip--2")
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(l10n::tr("Muted")).build(window, cx)
                                                })
                                                .child(
                                                    Icon::new(AppIcon::MicrophoneSlash)
                                                        .with_size(px(16.))
                                                        .text_color(theme.muted_foreground),
                                                ),
                                        )
                                    })
                                    .when(is_deaf, |r| {
                                        r.child(
                                            div()
                                                .id(("voice-member-deaf", uid.0))
                                                .debug_selector(move || format!("voice-member-deaf-{}", uid.0))
                                                .size(px(16.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .flx("app.voice-state-icons.icon")
                                                .flx("app.voice-state-icons.tooltip--3")
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(l10n::tr("Deafened")).build(window, cx)
                                                })
                                                .child(
                                                    Icon::new(AppIcon::SpeakerSlash)
                                                        .with_size(px(16.))
                                                        .text_color(theme.muted_foreground),
                                                ),
                                        )
                                    }),
                            ),
                    )
                }),
        );
    }
    div().flex().flex_col().child(row).child(list).into_any_element()
}

fn update_channel_drag_hover(
    this: &mut ClientView,
    target_id: Snowflake,
    event: &DragMoveEvent<ChannelDragPayload>,
    cx: &mut Context<ClientView>,
) {
    if !event.bounds.contains(&event.event.position) {
        if this.channel_drag.hover_target == Some(target_id) {
            this.channel_drag.hover_target = None;
            this.channel_drag.hover_indicator = None;
            cx.notify();
        }
        return;
    }
    let rel_y = f32::from(event.event.position.y - event.bounds.origin.y);
    let height = f32::from(event.bounds.size.height);
    let indicator = if rel_y < height * 0.5 {
        ChannelDropIndicator::Top
    } else {
        ChannelDropIndicator::Bottom
    };
    let valid = this.channel_drag.dragging.is_some_and(|drag_id| {
        let state = this.backend.state();
        let Some(dragged) = state.channels.get(&drag_id) else { return false };
        let Some(target) = state.channels.get(&target_id) else { return false };
        can_drop_channel(dragged.kind, target.kind, target.parent_id, drag_id, target_id)
    });
    if this.channel_drag.hover_target != Some(target_id)
        || this.channel_drag.hover_indicator != Some(indicator)
        || this.channel_drag.hover_valid != valid
    {
        this.channel_drag.hover_target = Some(target_id);
        this.channel_drag.hover_indicator = Some(indicator);
        this.channel_drag.hover_valid = valid;
        cx.notify();
    }
}

fn render_drop_indicator(indicator: ChannelDropIndicator, valid: bool, theme: &Theme) -> AnyElement {
    let color = if valid { theme.brand } else { theme.danger };
    let bar = div().absolute().left_0().right_0().h(px(2.)).rounded(px(1.)).bg(color);
    match indicator {
        ChannelDropIndicator::Top => bar.top_0().into_any_element(),
        ChannelDropIndicator::Bottom => bar.bottom_0().into_any_element(),
    }
}

#[cfg(test)]
mod unread_display_tests {
    use super::*;

    #[test]
    fn unread_badge_levels_follow_channel_unread_state() {
        // Nothing: no dot, no mention badge.
        let d = channel_unread_display(true, 3, false, false, Some(NO_MESSAGES));
        assert!(!d.show_dot && !d.has_mentions && !d.is_highlight);
        // Only @mentions: dot is muted, mention badge and highlight stay.
        let d = channel_unread_display(true, 2, false, false, Some(ONLY_MENTIONS));
        assert!(d.show_dot && d.dot_muted && d.has_mentions && d.is_highlight);
        let d = channel_unread_display(true, 0, false, false, Some(ONLY_MENTIONS));
        assert!(d.show_dot && d.dot_muted && !d.is_highlight);
        // All: dot is solid even for muted channels.
        let d = channel_unread_display(true, 0, true, false, Some(ALL_MESSAGES));
        assert!(d.show_dot && !d.dot_muted && d.is_highlight);
        // Default: existing mute rules.
        let d = channel_unread_display(true, 0, true, false, None);
        assert!(!d.show_dot && !d.is_highlight);
        let d = channel_unread_display(true, 0, true, true, None);
        assert!(d.show_dot && d.dot_muted);
        let d = channel_unread_display(true, 0, false, false, None);
        assert!(d.show_dot && !d.dot_muted && d.is_highlight);
    }
}

#[cfg(test)]
mod voice_drop_tests {
    use super::*;

    #[test]
    fn voice_drop_follows_official_rules() {
        let (cur, tgt) = (Snowflake(1), Snowflake(2));
        // Needs MOVE_MEMBERS, a voice target and a different channel.
        assert_eq!(voice_drop_action(false, cur, tgt, true, false, true), None);
        assert_eq!(voice_drop_action(true, cur, cur, true, false, true), None);
        assert_eq!(voice_drop_action(true, cur, tgt, false, false, true), None);
        // Another member must be able to CONNECT; the current user just joins.
        assert_eq!(voice_drop_action(true, cur, tgt, true, false, false), None);
        assert_eq!(voice_drop_action(true, cur, tgt, true, false, true), Some(VoiceDropAction::MoveMember));
        assert_eq!(voice_drop_action(true, cur, tgt, true, true, false), Some(VoiceDropAction::JoinSelf));
    }
}

#[cfg(test)]
mod reorder_tests {
    use super::*;
    use serde_json::json;

    fn sample_guild_state() -> (ClientState, Snowflake, Snowflake, Snowflake, Snowflake, Snowflake, Snowflake) {
        let mut state = ClientState::new();
        let guild = Snowflake(1);
        let cat_a = Snowflake(10);
        let cat_b = Snowflake(11);
        let ch_1 = Snowflake(20);
        let ch_2 = Snowflake(21);
        let voice_1 = Snowflake(30);
        for raw in [
            json!({ "id": cat_a, "guild_id": "1", "type": 4, "name": "Cat A", "position": 0 }),
            json!({ "id": cat_b, "guild_id": "1", "type": 4, "name": "Cat B", "position": 1 }),
            json!({ "id": ch_1, "guild_id": "1", "type": 0, "name": "general", "position": 0, "parent_id": cat_a }),
            json!({ "id": ch_2, "guild_id": "1", "type": 0, "name": "random", "position": 1, "parent_id": cat_a }),
            json!({ "id": voice_1, "guild_id": "1", "type": 2, "name": "voice", "position": 0, "parent_id": cat_b }),
        ] {
            let ch: Channel = serde_json::from_value(raw).unwrap();
            state.channels.insert(ch.id, ch);
        }
        (state, guild, cat_a, cat_b, ch_1, ch_2, voice_1)
    }

    #[test]
    fn reorders_channel_within_category_and_moves_between_categories() {
        let (state, guild, cat_a, cat_b, ch_1, ch_2, voice_1) = sample_guild_state();

        // Move ch_2 before ch_1 within cat_a.
        let plan = plan_channel_move(&state, guild, ch_2, ch_1, ChannelDropPosition::Before).unwrap();
        assert_eq!(plan.channel_id, ch_2);
        assert_eq!(plan.new_parent_id, Some(cat_a));
        assert_eq!(plan.preceding_sibling_id, None);
        assert_eq!(plan.position, 0);

        // Move ch_1 into cat_b (clamped before voice_1).
        let move_cat = plan_channel_move(&state, guild, ch_1, cat_b, ChannelDropPosition::Inside).unwrap();
        assert_eq!(move_cat.channel_id, ch_1);
        assert_eq!(move_cat.new_parent_id, Some(cat_b));
        assert_eq!(move_cat.preceding_sibling_id, None);
        assert_eq!(move_cat.position, 0);

        // Reorder category cat_b before cat_a.
        let move_cat_order = plan_channel_move(&state, guild, cat_b, cat_a, ChannelDropPosition::Before).unwrap();
        assert_eq!(move_cat_order.channel_id, cat_b);
        assert_eq!(move_cat_order.new_parent_id, None);
        assert_eq!(move_cat_order.preceding_sibling_id, None);
        assert_eq!(move_cat_order.position, 0);

        // Text channel cannot drop directly onto a voice channel.
        assert!(!can_drop_channel(
            ChannelKind::GuildText,
            ChannelKind::GuildVoice,
            Some(cat_b),
            ch_1,
            voice_1,
        ));
    }

    #[test]
    fn step_move_and_category_move_helpers_build_valid_plans() {
        let (state, guild, cat_a, cat_b, ch_1, ch_2, _) = sample_guild_state();
        let step_up = plan_channel_step_move(&state, guild, ch_2, -1).unwrap();
        assert_eq!(step_up.new_parent_id, Some(cat_a));
        assert_eq!(step_up.position, 0);
        assert!(plan_channel_step_move(&state, guild, ch_1, -1).is_none());

        let to_cat_b = plan_channel_move_to_category(&state, guild, ch_1, Some(cat_b)).unwrap();
        assert_eq!(to_cat_b.new_parent_id, Some(cat_b));

        let to_root = plan_channel_move_to_category(&state, guild, ch_1, None).unwrap();
        assert_eq!(to_root.new_parent_id, None);
    }
}
