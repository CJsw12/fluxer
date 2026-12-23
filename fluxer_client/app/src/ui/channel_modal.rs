//! Guild channel create (`Overlay::CreateChannel`) and edit/delete
//! (`Overlay::EditChannel`) modals.

use std::collections::BTreeSet;

use fluxer_client_core::rest::{
    CreateGuildChannelRequest, GuildChannelPatch, MAX_CHANNEL_NAME_UTF16, MAX_CHANNEL_TOPIC_UTF16, RestError,
    VOICE_CHANNEL_BITRATE_DEFAULT, VOICE_CHANNEL_CONNECTION_LIMIT_DEFAULT, VOICE_CHANNEL_CONNECTION_LIMIT_MAX,
    VOICE_CHANNEL_CONNECTION_LIMIT_MIN, validate_create_guild_channel,
    VOICE_CHANNEL_USER_LIMIT_MAX, validate_guild_channel_patch,
};
use fluxer_client_core::state::VOICE_BITRATE_MAX_STANDARD;
use fluxer_client_core::state::{ChannelKind, ClientState, PermissionOverwrite, Snowflake, bits};
use crate::icons::AppIcon;
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EntityInputHandler as _, FocusHandle, Focusable as _,
    FontWeight, SharedString, Subscription, Window, div, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::css_generated::modal as modal_css;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::overlay::Overlay;
use crate::settings_model::SettingsEffect;
use crate::ui::settings::voice_video::SettingsSlider;
use crate::ui::{l10n, overlay};
use crate::view_model::{Place, channel_name};

pub const CREATE_CONTEXT: &str = "CreateChannelModal";
pub const EDIT_CONTEXT: &str = "EditChannelModal";

pub const SLOWMODE_OPTIONS: &[(u32, &str)] = &[
    (0, "Off"),
    (5, "5s"),
    (10, "10s"),
    (15, "15s"),
    (30, "30s"),
    (60, "1 minute"),
    (300, "5 minutes"),
    (600, "10 minutes"),
    (900, "15 minutes"),
    (1800, "30 minutes"),
    (3600, "1 hour"),
    (21600, "6 hours"),
];

pub struct DuplicateChannelSource {
    #[allow(dead_code)]
    pub source_channel_id: Snowflake,
    pub source_name: String,
    pub topic: Option<String>,
    pub rate_limit_per_user: Option<u32>,
    pub bitrate: Option<u32>,
    pub user_limit: Option<u32>,
    pub voice_connection_limit: Option<u32>,
    pub permission_overwrites: Vec<PermissionOverwrite>,
}

pub struct CreateChannelModal {
    pub seq: u64,
    pub guild_id: Snowflake,
    pub can_manage_root: bool,
    pub parent_id: Option<Snowflake>,
    pub categories: Vec<(Snowflake, SharedString)>,
    pub kind: ChannelKind,
    pub name_input: Entity<InputState>,
    pub nsfw: bool,
    pub duplicate: Option<DuplicateChannelSource>,
    private: bool,
    access_step: bool,
    access_search: Entity<InputState>,
    access_targets: BTreeSet<(u8, Snowflake)>,
    pub submitting: bool,
    pub error: Option<String>,
    pub _subscription: Subscription,
    _access_subscription: Subscription,
}

fn can_create_private(state: &ClientState, guild: Snowflake, parent: Option<Snowflake>) -> bool {
    let permissions = match parent {
        Some(parent) => state.channel_permissions(parent),
        None => state.guild_permissions(guild),
    };
    permissions & bits::MANAGE_ROLES != 0
}

fn private_channel_overwrites(
    guild: Snowflake,
    kind: ChannelKind,
    creator: Snowflake,
    mut targets: BTreeSet<(u8, Snowflake)>,
) -> Vec<PermissionOverwrite> {
    targets.insert((1, creator));
    let access = if kind == ChannelKind::GuildVoice { bits::VIEW_CHANNEL | bits::CONNECT } else { bits::VIEW_CHANNEL };
    std::iter::once(PermissionOverwrite { id: guild, kind: 0, allow: 0, deny: bits::VIEW_CHANNEL })
        .chain(targets.into_iter().map(|(kind, id)| PermissionOverwrite { id, kind, allow: access, deny: 0 }))
        .collect()
}

pub struct EditChannelModal {
    pub seq: u64,
    pub guild_id: Snowflake,
    pub channel_id: Snowflake,
    pub original_kind: ChannelKind,
    pub kind: ChannelKind,
    pub original_name: String,
    pub original_topic: String,
    pub original_parent_id: Option<Snowflake>,
    pub original_nsfw: bool,
    pub original_slowmode: u32,
    /// Voice channels only: bitrate in kbps and participant cap (0 = no limit).
    pub original_bitrate_kbps: u32,
    pub original_user_limit: u32,
    pub max_bitrate_kbps: u32,
    pub bitrate_kbps: u32,
    pub user_limit: u32,
    /// Voice channels only: per-member connection cap (1..=100) and pinned RTC region (`None` = automatic).
    pub original_connection_limit: u32,
    pub connection_limit: u32,
    pub original_region: Option<String>,
    pub region: Option<String>,
    /// `(id, label)` from `GET /channels/{id}/rtc-regions`; empty until loaded or when it failed.
    pub regions: Vec<(String, String)>,
    pub can_manage_root: bool,
    pub can_manage_permissions: bool,
    pub can_change_parent: bool,
    pub can_sync_parent: bool,
    pub sync_permissions: bool,
    pub categories: Vec<(Snowflake, SharedString)>,
    pub name_input: Entity<InputState>,
    pub topic_input: Option<Entity<InputState>>,
    pub parent_id: Option<Snowflake>,
    pub nsfw: bool,
    pub slowmode: u32,
    pub confirming_delete: bool,
    delete_from_menu: bool,
    category_child_count: usize,
    pub submitting: bool,
    pub error: Option<String>,
    pub focus: FocusHandle,
    pub _subscriptions: Vec<Subscription>,
}

impl EditChannelModal {
    pub fn sync_state(&mut self, state: &ClientState) {
        self.categories = manageable_categories(state, self.guild_id);
        if let Some(channel) = state.channels.get(&self.channel_id)
            && channel.parent_id == self.parent_id
            && channel.parent_id != self.original_parent_id
        {
            self.original_parent_id = channel.parent_id;
            self.sync_permissions = false;
        }
        self.can_sync_parent = self.parent_id.is_some_and(|parent| state.can_sync_channel_parent(self.channel_id, parent));
        let valid_cat = |pid: Snowflake| {
            state
                .channels
                .get(&pid)
                .is_some_and(|c| c.guild_id == Some(self.guild_id) && c.kind.is_category())
        };
        if let Some(pid) = self.parent_id
            && !valid_cat(pid)
        {
            self.parent_id = None;
        }
        if let Some(pid) = self.original_parent_id
            && !valid_cat(pid)
        {
            self.original_parent_id = None;
        }
        self.can_manage_root = state.can_manage_guild_channels(self.guild_id);
        self.can_manage_permissions = state.can_manage_channel_permissions(self.channel_id);
        self.can_change_parent = !self.original_kind.is_category()
            && (!self.categories.is_empty() || (self.can_manage_root && self.original_parent_id.is_some()));
    }

    pub fn build_patch(&self, cx: &App) -> GuildChannelPatch {
        let name = self.name_input.read(cx).value().trim().to_owned();
        let name_patch = (name != self.original_name).then_some(name);
        let kind_patch = (self.kind != self.original_kind).then_some(self.kind);
        let topic_patch = self.topic_input.as_ref().and_then(|input| {
            let trimmed = input.read(cx).value().trim().to_owned();
            if trimmed == self.original_topic {
                None
            } else if trimmed.is_empty() {
                Some(None)
            } else {
                Some(Some(trimmed))
            }
        });
        let parent_patch = if !self.original_kind.is_category() && self.parent_id != self.original_parent_id {
            Some(self.parent_id.map(|id| id.to_string()))
        } else {
            None
        };
        let nsfw_override =
            (!self.original_kind.is_category() && self.nsfw != self.original_nsfw).then_some(Some(self.nsfw));
        let is_voice = self.original_kind == ChannelKind::GuildVoice;
        let bitrate_patch = (is_voice && self.bitrate_kbps != self.original_bitrate_kbps)
            .then(|| self.bitrate_kbps.min(self.max_bitrate_kbps) * 1000);
        let user_limit_patch = (is_voice && self.user_limit != self.original_user_limit).then_some(self.user_limit);
        let connection_limit_patch = (is_voice && self.connection_limit != self.original_connection_limit)
            .then(|| self.connection_limit.clamp(VOICE_CHANNEL_CONNECTION_LIMIT_MIN, VOICE_CHANNEL_CONNECTION_LIMIT_MAX));
        let region_patch = (is_voice && self.region != self.original_region).then(|| self.region.clone());
        let slowmode_patch = (matches!(
            self.original_kind,
            ChannelKind::GuildText | ChannelKind::GuildAnnouncement
        ) && self.slowmode != self.original_slowmode)
            .then_some(self.slowmode);
        GuildChannelPatch {
            name: name_patch,
            kind: kind_patch,
            topic: topic_patch,
            parent_id: parent_patch,
            nsfw: None,
            nsfw_override,
            rate_limit_per_user: slowmode_patch,
            bitrate: bitrate_patch,
            user_limit: user_limit_patch,
            voice_connection_limit: connection_limit_patch,
            rtc_region: region_patch,
        }
    }

    /// Applies a loaded region list; a pinned region missing from the list falls back to
    /// automatic (official `ChannelOverviewTab` resets unknown values to `null`).
    pub fn set_regions(&mut self, regions: Vec<(String, String)>) {
        if let Some(current) = &self.region
            && !regions.iter().any(|(id, _)| id == current)
        {
            self.region = None;
            self.original_region = None;
        }
        self.regions = regions;
    }
}

fn manageable_categories(state: &ClientState, guild_id: Snowflake) -> Vec<(Snowflake, SharedString)> {
    let mut cats: Vec<_> = state
        .channels
        .values()
        .filter(|c| c.guild_id == Some(guild_id) && c.kind.is_category() && state.can_manage_channel(c.id))
        .collect();
    cats.sort_by_key(|c| (c.position, c.id));
    cats.into_iter().map(|c| (c.id, SharedString::from(channel_name(c)))).collect()
}

fn friendly_channel_error(err: RestError) -> String {
    match err {
        RestError::InvalidArgument("name") => {
            format!("Channel name must be 1–{MAX_CHANNEL_NAME_UTF16} characters.")
        }
        RestError::InvalidArgument("topic") => {
            format!("Channel topic must be 1–{MAX_CHANNEL_TOPIC_UTF16} characters.")
        }
        other => other.to_string(),
    }
}

fn section_label(label: String, theme: &Theme) -> gpui_kit::Div {
    div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(label)
}

/// Official `SettingsControlRow` + `Slider`: label on the left, current value and a Reset button on the right.
fn voice_slider_row(
    label: &str,
    value_text: String,
    reset: Option<(&'static str, SettingsEffect)>,
    slider: SettingsSlider,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(section_label(l10n::tr(label), theme)))
                .child(div().text_xs().text_color(theme.foreground).child(value_text))
                .when_some(reset, |d, (id, effect)| {
                    d.child(div().debug_selector(move || id.to_owned()).child(
                        Button::new(id).ghost().small().label(l10n::tr("Reset")).flx("app.voice-channel-settings.slider-reset").on_click(cx.listener(
                            move |this, _, window, cx| this.apply_settings_effect(effect.clone(), window, cx),
                        )),
                    ))
                }),
        )
        .child(slider)
}

impl ClientView {
    pub(crate) fn open_create_channel(
        &mut self,
        parent_id: Option<Snowflake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_create_channel_with_kind(parent_id, ChannelKind::GuildText, window, cx);
    }

    pub(crate) fn open_create_category(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_create_channel_with_kind(None, ChannelKind::GuildCategory, window, cx);
    }

    fn open_create_channel_with_kind(
        &mut self,
        mut parent_id: Option<Snowflake>,
        initial_kind: ChannelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Place::Guild(guild_id) = self.place else { return };
        if initial_kind == ChannelKind::GuildCategory {
            parent_id = None;
        }
        let (can_manage_root, categories) = {
            let state = self.backend.state();
            if !state.guilds.contains_key(&guild_id) {
                return;
            }
            let can_manage_root = state.can_manage_guild_channels(guild_id);
            match parent_id {
                None => {
                    if !can_manage_root {
                        return;
                    }
                }
                Some(cat_id) => {
                    let valid_cat = state
                        .channels
                        .get(&cat_id)
                        .is_some_and(|c| c.guild_id == Some(guild_id) && c.kind.is_category())
                        && state.can_manage_channel(cat_id);
                    if !valid_cat {
                        return;
                    }
                }
            }
            (can_manage_root, manageable_categories(&state, guild_id))
        };

        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let seq = self.next_channel_mgmt_seq();
        let placeholder = if initial_kind == ChannelKind::GuildCategory {
            l10n::tr("Category name")
        } else {
            l10n::tr("Channel name")
        };
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription =
            cx.subscribe_in(&name_input, window, |this: &mut Self, input_entity, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift: false, .. } => {
                    if input_entity.update(cx, |s, cx| s.marked_text_range(window, cx)).is_some() {
                        return;
                    }
                    this.submit_create_channel(window, cx);
                }
                InputEvent::Change => {
                    if let Overlay::CreateChannel(modal) = &mut this.overlay {
                        modal.error = None;
                        cx.notify();
                    }
                }
                _ => {}
            });
        let focus = name_input.read(cx).focus_handle(cx);
        let access_search = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Search members or roles")));
        let access_subscription = cx.subscribe(&access_search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.overlay = Overlay::CreateChannel(CreateChannelModal {
            seq,
            guild_id,
            can_manage_root,
            parent_id,
            categories,
            kind: initial_kind,
            name_input,
            nsfw: false,
            duplicate: None,
            private: false,
            access_step: false,
            access_search,
            access_targets: BTreeSet::new(),
            submitting: false,
            error: None,
            _subscription: subscription,
            _access_subscription: access_subscription,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn open_duplicate_channel(
        &mut self,
        channel_id: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((guild_id, kind, parent_id, nsfw, source)) = ({
            let state = self.backend.state();
            let ch = state.channels.get(&channel_id);
            ch.and_then(|ch| {
                let guild_id = ch.guild_id?;
                if ch.kind.is_category()
                    || ch.kind.is_private()
                    || ch.kind.is_thread()
                    || !state.can_manage_guild_channels(guild_id)
                {
                    return None;
                }
                let source_name = ch.name.as_deref().map(str::trim).unwrap_or_default().to_owned();
                let topic = ch
                    .topic
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned);
                Some((
                    guild_id,
                    ch.kind,
                    ch.parent_id,
                    ch.nsfw,
                    DuplicateChannelSource {
                        source_channel_id: channel_id,
                        source_name,
                        topic,
                        rate_limit_per_user: ch.rate_limit_per_user,
                        bitrate: ch.bitrate,
                        user_limit: ch.user_limit,
                        voice_connection_limit: ch.voice_connection_limit,
                        permission_overwrites: ch.permission_overwrites.clone(),
                    },
                ))
            })
        }) else {
            return;
        };

        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let seq = self.next_channel_mgmt_seq();
        let initial_name = source.source_name.clone();
        let name_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(l10n::tr("Channel name"));
            state.set_value(&initial_name, window, cx);
            state
        });
        let subscription =
            cx.subscribe_in(&name_input, window, |this: &mut Self, input_entity, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift: false, .. } => {
                    if input_entity.update(cx, |s, cx| s.marked_text_range(window, cx)).is_some() {
                        return;
                    }
                    this.submit_create_channel(window, cx);
                }
                InputEvent::Change => {
                    if let Overlay::CreateChannel(modal) = &mut this.overlay {
                        modal.error = None;
                        cx.notify();
                    }
                }
                _ => {}
            });
        let focus = name_input.read(cx).focus_handle(cx);
        let access_search = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Search members or roles")));
        let access_subscription = cx.subscribe(&access_search, |_, _, _: &InputEvent, _| {});
        self.overlay = Overlay::CreateChannel(CreateChannelModal {
            seq,
            guild_id,
            can_manage_root: true,
            parent_id,
            categories: Vec::new(),
            kind,
            name_input,
            nsfw,
            duplicate: Some(source),
            private: false,
            access_step: false,
            access_search,
            access_targets: BTreeSet::new(),
            submitting: false,
            error: None,
            _subscription: subscription,
            _access_subscription: access_subscription,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn set_create_channel_kind(&mut self, kind: ChannelKind, cx: &mut Context<Self>) {
        let Overlay::CreateChannel(modal) = &mut self.overlay else { return };
        if modal.submitting {
            return;
        }
        if !matches!(
            kind,
            ChannelKind::GuildText | ChannelKind::GuildAnnouncement | ChannelKind::GuildVoice | ChannelKind::GuildCategory
        ) {
            return;
        }
        if kind == ChannelKind::GuildCategory && !modal.can_manage_root {
            return;
        }
        modal.kind = kind;
        modal.error = None;
        if kind == ChannelKind::GuildCategory {
            modal.parent_id = None;
            modal.nsfw = false;
            modal.private = false;
        }
        cx.notify();
    }

    pub(crate) fn set_create_channel_parent(&mut self, parent_id: Option<Snowflake>, cx: &mut Context<Self>) {
        let Overlay::CreateChannel(modal) = &mut self.overlay else { return };
        if modal.submitting || modal.kind == ChannelKind::GuildCategory {
            return;
        }
        match parent_id {
            None if !modal.can_manage_root => return,
            Some(pid) if !modal.categories.iter().any(|(id, _)| *id == pid) => return,
            _ => {}
        }
        modal.parent_id = parent_id;
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn set_create_channel_nsfw(&mut self, checked: bool, cx: &mut Context<Self>) {
        let Overlay::CreateChannel(modal) = &mut self.overlay else { return };
        if modal.submitting || modal.kind == ChannelKind::GuildCategory {
            return;
        }
        modal.nsfw = checked;
        cx.notify();
    }

    pub(crate) fn submit_create_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (guild_id, request) = {
            let Overlay::CreateChannel(modal) = &mut self.overlay else { return };
            if modal.submitting {
                return;
            }
            let kind = modal.kind;
            let parent_id = if kind == ChannelKind::GuildCategory { None } else { modal.parent_id };
            let raw_name = modal.name_input.read(cx).value().to_string();
            let req = if let Some(dup) = &modal.duplicate {
                let allowed = self.backend.state().can_manage_guild_channels(modal.guild_id);
                if !allowed {
                    modal.error = Some("Missing permission to create channel here.".to_owned());
                    cx.notify();
                    return;
                }
                build_duplicate_channel_request(raw_name.trim(), kind, parent_id, modal.nsfw, dup)
            } else {
                let allowed = {
                    let state = self.backend.state();
                    match parent_id {
                        None => state.can_manage_guild_channels(modal.guild_id),
                        Some(cat_id) => {
                            state
                                .channels
                                .get(&cat_id)
                                .is_some_and(|c| c.guild_id == Some(modal.guild_id) && c.kind.is_category())
                                && state.can_manage_channel(cat_id)
                        }
                    }
                };
                if !allowed {
                    modal.error = Some("Missing permission to create channel here.".to_owned());
                    cx.notify();
                    return;
                }
                let mut permission_overwrites = Vec::new();
                if modal.private {
                    let state = self.backend.state();
                    let Some(creator) =
                        state.current_user_id().filter(|_| can_create_private(&state, modal.guild_id, parent_id))
                    else {
                        modal.error = Some(l10n::tr("Missing Permissions"));
                        cx.notify();
                        return;
                    };
                    if modal.access_step {
                        permission_overwrites = private_channel_overwrites(
                            modal.guild_id,
                            kind,
                            creator,
                            modal.access_targets.clone(),
                        );
                    }
                }
                CreateGuildChannelRequest {
                    name: raw_name.trim().to_owned(),
                    kind,
                    parent_id: parent_id.map(|id| id.to_string()),
                    topic: None,
                    nsfw: if kind == ChannelKind::GuildCategory { None } else { Some(modal.nsfw) },
                    rate_limit_per_user: None,
                    bitrate: (kind == ChannelKind::GuildVoice).then_some(VOICE_CHANNEL_BITRATE_DEFAULT),
                    user_limit: (kind == ChannelKind::GuildVoice).then_some(0),
                    voice_connection_limit: (kind == ChannelKind::GuildVoice)
                        .then_some(VOICE_CHANNEL_CONNECTION_LIMIT_DEFAULT),
                    permission_overwrites,
                }
            };
            if let Err(err) = validate_create_guild_channel(&req) {
                modal.error = Some(friendly_channel_error(err));
                cx.notify();
                return;
            }
            if modal.duplicate.is_none() && modal.private && !modal.access_step {
                modal.access_step = true;
                modal.error = None;
                modal.access_search.read(cx).focus_handle(cx).focus(window, cx);
                cx.notify();
                return;
            }
            (modal.guild_id, req)
        };
        let seq = self.next_channel_mgmt_seq();
        if let Overlay::CreateChannel(modal) = &mut self.overlay {
            modal.seq = seq;
            modal.submitting = true;
            modal.error = None;
        } else {
            return;
        }
        self.backend.create_guild_channel(seq, guild_id, request);
        cx.notify();
    }

    pub(crate) fn open_edit_channel(
        &mut self,
        channel_id: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (
            guild_id,
            kind,
            name,
            topic,
            parent_id,
            nsfw,
            slowmode,
            (bitrate_kbps, user_limit, max_bitrate_kbps),
            can_manage_root,
            can_manage_permissions,
            categories,
        ) = {
            let state = self.backend.state();
            let Some(ch) = state.channels.get(&channel_id) else { return };
            let Some(guild_id) = ch.guild_id else { return };
            if ch.kind.is_private() || ch.kind.is_thread() || !state.can_manage_channel(channel_id) {
                return;
            }
            let can_manage_root = state.can_manage_guild_channels(guild_id);
            let can_manage_permissions = state.can_manage_channel_permissions(channel_id);
            let categories = manageable_categories(&state, guild_id);
            (
                guild_id,
                ch.kind,
                ch.name.as_deref().map(str::trim).unwrap_or_default().to_owned(),
                ch.topic.as_deref().map(str::trim).unwrap_or_default().to_owned(),
                ch.parent_id,
                ch.nsfw,
                ch.rate_limit_per_user.unwrap_or(0),
                (
                    ch.bitrate.unwrap_or(VOICE_CHANNEL_BITRATE_DEFAULT) / 1000,
                    ch.user_limit.unwrap_or(0),
                    state.guilds.get(&guild_id).map_or(VOICE_BITRATE_MAX_STANDARD, |g| g.max_voice_bitrate) / 1000,
                ),
                can_manage_root,
                can_manage_permissions,
                categories,
            )
        };

        let can_change_parent =
            !kind.is_category() && (!categories.is_empty() || (can_manage_root && parent_id.is_some()));
        let (connection_limit, region) = {
            let state = self.backend.state();
            let ch = state.channels.get(&channel_id);
            (
                ch.and_then(|c| c.voice_connection_limit)
                    .unwrap_or(VOICE_CHANNEL_CONNECTION_LIMIT_DEFAULT)
                    .clamp(VOICE_CHANNEL_CONNECTION_LIMIT_MIN, VOICE_CHANNEL_CONNECTION_LIMIT_MAX),
                ch.and_then(|c| c.rtc_region.clone()).filter(|r| !r.is_empty()),
            )
        };
        if kind == ChannelKind::GuildVoice {
            self.backend.load_rtc_regions(channel_id);
        }

        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let seq = self.next_channel_mgmt_seq();
        let initial_name = name.clone();
        let name_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(if kind.is_category() {
                l10n::tr("Category name")
            } else {
                l10n::tr("Channel name")
            });
            state.set_value(&initial_name, window, cx);
            state
        });
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &name_input,
            window,
            |this: &mut Self, input_entity, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift: false, .. } => {
                    if input_entity.update(cx, |s, cx| s.marked_text_range(window, cx)).is_some() {
                        return;
                    }
                    this.submit_edit_channel(cx);
                }
                InputEvent::Change => {
                    if let Overlay::EditChannel(modal) = &mut this.overlay {
                        modal.error = None;
                        cx.notify();
                    }
                }
                _ => {}
            },
        ));
        let topic_input = if matches!(kind, ChannelKind::GuildText | ChannelKind::GuildAnnouncement) {
            let initial_topic = topic.clone();
            let input = cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(l10n::tr("Topic"));
                if !initial_topic.is_empty() {
                    state.set_value(&initial_topic, window, cx);
                }
                state
            });
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                |this: &mut Self, input_entity, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter { shift: false, .. } => {
                        if input_entity.update(cx, |s, cx| s.marked_text_range(window, cx)).is_some() {
                            return;
                        }
                        this.submit_edit_channel(cx);
                    }
                    InputEvent::Change => {
                        if let Overlay::EditChannel(modal) = &mut this.overlay {
                            modal.error = None;
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            ));
            Some(input)
        } else {
            None
        };

        let name_focus = name_input.read(cx).focus_handle(cx);
        self.overlay = Overlay::EditChannel(EditChannelModal {
            seq,
            guild_id,
            channel_id,
            original_kind: kind,
            kind,
            original_name: name,
            original_topic: topic,
            original_parent_id: parent_id,
            original_nsfw: nsfw,
            original_slowmode: slowmode,
            original_bitrate_kbps: bitrate_kbps,
            original_user_limit: user_limit,
            max_bitrate_kbps,
            bitrate_kbps,
            user_limit,
            original_connection_limit: connection_limit,
            connection_limit,
            original_region: region.clone(),
            region,
            regions: Vec::new(),
            can_manage_root,
            can_manage_permissions,
            can_change_parent,
            can_sync_parent: false,
            sync_permissions: false,
            categories,
            name_input,
            topic_input,
            parent_id,
            nsfw,
            slowmode,
            confirming_delete: false,
            delete_from_menu: false,
            category_child_count: 0,
            submitting: false,
            error: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        });
        window.focus(&name_focus, cx);
        cx.notify();
    }

    pub(crate) fn toggle_edit_channel_announcement(&mut self, checked: bool, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting
            || !matches!(modal.original_kind, ChannelKind::GuildText | ChannelKind::GuildAnnouncement)
        {
            return;
        }
        modal.kind = if checked { ChannelKind::GuildAnnouncement } else { ChannelKind::GuildText };
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn set_edit_channel_nsfw(&mut self, checked: bool, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting || modal.original_kind.is_category() {
            return;
        }
        modal.nsfw = checked;
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn set_edit_channel_slowmode(&mut self, secs: u32, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting
            || !matches!(modal.original_kind, ChannelKind::GuildText | ChannelKind::GuildAnnouncement)
        {
            return;
        }
        modal.slowmode = secs;
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn set_edit_channel_bitrate(&mut self, kbps: u32, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting || modal.original_kind != ChannelKind::GuildVoice {
            return;
        }
        modal.bitrate_kbps = kbps.clamp(8, modal.max_bitrate_kbps);
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn set_edit_channel_user_limit(&mut self, limit: u32, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting || modal.original_kind != ChannelKind::GuildVoice {
            return;
        }
        modal.user_limit = limit.min(VOICE_CHANNEL_USER_LIMIT_MAX);
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn set_edit_channel_connection_limit(&mut self, limit: u32, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting || modal.original_kind != ChannelKind::GuildVoice {
            return;
        }
        modal.connection_limit = limit.clamp(VOICE_CHANNEL_CONNECTION_LIMIT_MIN, VOICE_CHANNEL_CONNECTION_LIMIT_MAX);
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn set_edit_channel_region(&mut self, region: Option<String>, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting || modal.original_kind != ChannelKind::GuildVoice {
            return;
        }
        modal.region = region;
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn finish_rtc_regions(&mut self, channel_id: Snowflake, regions: Vec<(String, String)>, cx: &mut Context<Self>) {
        if let Overlay::EditChannel(modal) = &mut self.overlay
            && modal.channel_id == channel_id
        {
            modal.set_regions(regions);
            cx.notify();
        }
    }

    pub(crate) fn set_edit_channel_parent(&mut self, parent_id: Option<Snowflake>, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting || modal.original_kind.is_category() {
            return;
        }
        if parent_id != modal.original_parent_id {
            match parent_id {
                None if !modal.can_manage_root => return,
                Some(pid) if !modal.categories.iter().any(|(id, _)| *id == pid) => return,
                _ => {}
            }
        }
        modal.parent_id = parent_id;
        modal.sync_permissions = false;
        modal.can_sync_parent = parent_id.is_some_and(|parent| self.backend.state().can_sync_channel_parent(modal.channel_id, parent));
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn submit_edit_channel(&mut self, cx: &mut Context<Self>) {
        let (channel_id, patch, sync_move) = {
            let Overlay::EditChannel(modal) = &mut self.overlay else { return };
            if modal.submitting {
                return;
            }
            let patch = modal.build_patch(cx);
            if patch.is_empty() {
                return;
            }
            let allowed = {
                let state = self.backend.state();
                let base = state.can_manage_channel(modal.channel_id);
                let parent_ok = match &patch.parent_id {
                    None => true,
                    Some(None) => state.can_manage_guild_channels(modal.guild_id),
                    Some(Some(_)) => modal.parent_id.is_some_and(|pid| {
                        state
                            .channels
                            .get(&pid)
                            .is_some_and(|c| c.guild_id == Some(modal.guild_id) && c.kind.is_category())
                            && state.can_manage_channel(pid)
                    }),
                };
                base && parent_ok
            };
            if !allowed {
                modal.error = Some("Missing permission to edit this channel.".to_owned());
                cx.notify();
                return;
            }
            if let Err(err) = validate_guild_channel_patch(&patch) {
                modal.error = Some(friendly_channel_error(err));
                cx.notify();
                return;
            }
            let sync_move = if modal.sync_permissions {
                let Some(parent) = modal.parent_id else { return };
                if !modal.can_sync_parent {
                    modal.error = Some(l10n::tr("You no longer have permission to sync with this category."));
                    cx.notify();
                    return;
                }
                Some((modal.guild_id, modal.original_parent_id, parent))
            } else {
                None
            };
            (modal.channel_id, patch, sync_move)
        };
        let seq = self.next_channel_mgmt_seq();
        if let Overlay::EditChannel(modal) = &mut self.overlay {
            modal.seq = seq;
            modal.submitting = true;
            modal.confirming_delete = false;
            modal.error = None;
        } else {
            return;
        }
        if let Some((guild, before, parent)) = sync_move {
            let other = GuildChannelPatch { parent_id: None, ..patch };
            self.backend.move_channel_and_sync(seq, guild, channel_id, before, parent, other);
        } else {
            self.backend.update_guild_channel(seq, channel_id, patch);
        }
        cx.notify();
    }

    pub(crate) fn request_edit_channel_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting {
            return;
        }
        modal.confirming_delete = true;
        if modal.original_kind.is_category() {
            modal.category_child_count = self.backend.state().channels.values()
                .filter(|channel| channel.parent_id == Some(modal.channel_id) && !channel.kind.is_category())
                .count();
        }
        modal.error = None;
        let focus = modal.focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn open_category_delete(&mut self, category_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        self.open_edit_channel(category_id, window, cx);
        if let Overlay::EditChannel(modal) = &mut self.overlay
            && modal.channel_id == category_id
        {
            modal.delete_from_menu = true;
            self.request_edit_channel_delete(window, cx);
        }
    }

    pub(crate) fn cancel_edit_channel_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::EditChannel(modal) = &mut self.overlay else { return };
        if modal.submitting {
            return;
        }
        if modal.delete_from_menu {
            self.close_overlay(window, cx);
            return;
        }
        modal.confirming_delete = false;
        modal.error = None;
        let focus = modal.focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn handle_edit_channel_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.overlay, Overlay::EditChannel(m) if m.confirming_delete) {
            self.cancel_edit_channel_delete(window, cx);
        } else {
            self.close_overlay(window, cx);
        }
    }

    pub(crate) fn confirm_delete_channel(&mut self, cx: &mut Context<Self>) {
        let channel_id = {
            let Overlay::EditChannel(modal) = &mut self.overlay else { return };
            if modal.submitting || (!modal.confirming_delete && !modal.delete_from_menu) {
                return;
            }
            if !self.backend.state().can_manage_channel(modal.channel_id) {
                modal.confirming_delete = modal.delete_from_menu;
                modal.error = Some("Missing permission to delete this channel.".to_owned());
                cx.notify();
                return;
            }
            modal.channel_id
        };
        let seq = self.next_channel_mgmt_seq();
        if let Overlay::EditChannel(modal) = &mut self.overlay {
            modal.seq = seq;
            modal.submitting = true;
            modal.error = None;
        } else {
            return;
        }
        self.backend.delete_guild_channel(seq, channel_id);
        cx.notify();
    }
}

fn build_duplicate_channel_request(
    trimmed_name: &str,
    kind: ChannelKind,
    parent_id: Option<Snowflake>,
    nsfw: bool,
    src: &DuplicateChannelSource,
) -> CreateGuildChannelRequest {
    let is_voice = kind == ChannelKind::GuildVoice;
    let supports_text_fields = !matches!(kind, ChannelKind::GuildCategory | ChannelKind::GuildVoice);
    CreateGuildChannelRequest {
        name: trimmed_name.to_owned(),
        kind,
        parent_id: parent_id.map(|id| id.to_string()),
        topic: supports_text_fields.then(|| src.topic.clone()).flatten(),
        nsfw: (kind != ChannelKind::GuildCategory).then_some(nsfw),
        rate_limit_per_user: supports_text_fields.then_some(src.rate_limit_per_user).flatten(),
        bitrate: is_voice.then(|| src.bitrate.unwrap_or(VOICE_CHANNEL_BITRATE_DEFAULT)),
        user_limit: is_voice.then(|| src.user_limit.unwrap_or(0)),
        voice_connection_limit: is_voice
            .then(|| src.voice_connection_limit.unwrap_or(VOICE_CHANNEL_CONNECTION_LIMIT_DEFAULT)),
        permission_overwrites: src.permission_overwrites.clone(),
    }
}

pub fn render_create(
    modal: &CreateChannelModal, state: &ClientState, theme: &Theme, cx: &mut Context<ClientView>,
) -> AnyElement {
    if let Some(dup) = &modal.duplicate {
        return render_duplicate(modal, dup, theme, cx);
    }
    let type_choices: &[(ChannelKind, &str, &str)] = if modal.can_manage_root {
        &[
            (ChannelKind::GuildText, "Text", "create-channel-type-text"),
            (ChannelKind::GuildAnnouncement, "Announcement", "create-channel-type-announcement"),
            (ChannelKind::GuildVoice, "Voice", "create-channel-type-voice"),
            (ChannelKind::GuildCategory, "Category", "create-channel-type-category"),
        ]
    } else {
        &[
            (ChannelKind::GuildText, "Text", "create-channel-type-text"),
            (ChannelKind::GuildAnnouncement, "Announcement", "create-channel-type-announcement"),
            (ChannelKind::GuildVoice, "Voice", "create-channel-type-voice"),
        ]
    };

    let mut type_row = div().flex().flex_row().flex_wrap().gap_1();
    for (kind, label, selector) in type_choices {
        let k = *kind;
        let selected = modal.kind == k;
        let sel_str = (*selector).to_owned();
        type_row = type_row.child(
            div().debug_selector(move || sel_str.clone()).child(
                Button::new((*selector).to_owned())
                    .ghost()
                    .small()
                    .selected(selected)
                    .label(l10n::tr(label))
                    .flx("app.create-channel-modal.channel-type-option")
                    .on_click(cx.listener(move |this, _, _, cx| this.set_create_channel_kind(k, cx))),
            ),
        );
    }

    let show_parent = modal.kind != ChannelKind::GuildCategory && (!modal.categories.is_empty() || modal.can_manage_root);
    let parent_section = if show_parent {
        let mut row = div().flex().flex_row().flex_wrap().gap_1();
        if modal.can_manage_root {
            row = row.child(
                div().debug_selector(|| "create-channel-parent-none".to_owned()).child(
                    Button::new("create-channel-parent-none")
                        .ghost()
                        .small()
                        .selected(modal.parent_id.is_none())
                        .label(l10n::tr("No category"))
                        .on_click(cx.listener(|this, _, _, cx| this.set_create_channel_parent(None, cx))),
                ),
            );
        }
        for (cat_id, cat_name) in &modal.categories {
            let cid = *cat_id;
            let sel = format!("create-channel-parent-{}", cid.0);
            row = row.child(
                div().debug_selector(move || sel.clone()).child(
                    Button::new(("create-channel-parent", cid.0))
                        .ghost()
                        .small()
                        .selected(modal.parent_id == Some(cid))
                        .label(cat_name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| this.set_create_channel_parent(Some(cid), cx))),
                ),
            );
        }
        Some(div().flex().flex_col().gap_1().child(section_label(l10n::tr("Category"), theme)).child(row))
    } else {
        None
    };

    let nsfw_row = (modal.kind != ChannelKind::GuildCategory).then(|| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(div().text_sm().child("NSFW / Age-restricted"))
            .child(
                div().debug_selector(|| "create-channel-nsfw".to_owned()).child(
                    Switch::new("create-channel-nsfw")
                        .checked(modal.nsfw)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            this.set_create_channel_nsfw(*checked, cx);
                        })),
                ),
            )
    });

    let can_create_private = can_create_private(state, modal.guild_id, modal.parent_id);
    let title = if modal.access_step {
        l10n::tr("Add members or roles")
    } else if modal.kind == ChannelKind::GuildCategory {
        l10n::tr("Create category")
    } else {
        l10n::tr("Create channel")
    };

    let content = div()
        .id("create-channel-modal")
        .debug_selector(|| "create-channel-modal".to_owned())
        .key_context(CREATE_CONTEXT)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(div().text_lg().font_weight(FontWeight::BOLD).child(title))
        .when(modal.access_step, |d| d.child(render_create_access(modal, state, theme, cx)))
        .when(!modal.access_step, |d| {
            d.child(div().flex().flex_col().gap_1().child(section_label(l10n::tr("Channel type"), theme)).child(type_row))
            .child(div()
                .flex()
                .flex_col()
                .gap_1()
                .child(section_label(
                    if modal.kind == ChannelKind::GuildCategory {
                        l10n::tr("Category name")
                    } else {
                        l10n::tr("Channel name")
                    },
                    theme,
                ))
                .child(Input::new(&modal.name_input).small()))
            .children(parent_section)
            .children(nsfw_row)
            .when(!modal.kind.is_category(), |d| {
                d.child(div().flex().items_center().justify_between()
                    .child(div().text_sm().child(l10n::tr("Private channel")))
                    .child(div().flx("create-channel-private").child(Switch::new("create-channel-private")
                        .accessibility_label(l10n::tr("Private channel"))
                        .checked(modal.private)
                        .disabled(modal.submitting || !can_create_private && !modal.private)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            if let Overlay::CreateChannel(modal) = &mut this.overlay {
                                modal.private = *checked;
                                modal.error = None;
                                cx.notify();
                            }
                        })))))
            })
        })
        .when_some(modal.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(modal_css::LAYOUT_FOOTER_GAP))
                .child(
                    div().debug_selector(|| "create-channel-cancel".to_owned()).flx("create-channel-cancel").child(
                        Button::new("create-channel-cancel")
                            .ghost()
                            .small()
                            .disabled(modal.access_step && modal.submitting)
                            .label(l10n::tr(if modal.access_step { "Back" } else { "Cancel" }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Overlay::CreateChannel(modal) = &mut this.overlay
                                    && modal.access_step
                                {
                                    modal.access_step = false;
                                    modal.error = None;
                                    modal.name_input.read(cx).focus_handle(cx).focus(window, cx);
                                    cx.notify();
                                } else {
                                    this.close_overlay(window, cx);
                                }
                            })),
                    ),
                )
                .child(
                    div().debug_selector(|| "create-channel-submit".to_owned()).flx("create-channel-submit").child(
                        Button::new("create-channel-submit")
                            .primary()
                            .small()
                            .disabled(modal.submitting)
                            .label(if modal.submitting {
                                l10n::tr("Loading…")
                            } else if modal.access_step && modal.access_targets.is_empty() {
                                l10n::tr("Skip")
                            } else if modal.private && !modal.access_step {
                                l10n::tr("Next")
                            } else if modal.kind == ChannelKind::GuildCategory {
                                l10n::tr("Create category")
                            } else {
                                l10n::tr("Create channel")
                            })
                            .on_click(cx.listener(|this, _, window, cx| this.submit_create_channel(window, cx))),
                    ),
                ),
        );

    let view = cx.weak_entity();
    overlay::modal_sized(content, overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

fn render_duplicate(
    modal: &CreateChannelModal,
    dup: &DuplicateChannelSource,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let channel_label = if dup.source_name.is_empty() {
        l10n::tr("this channel")
    } else {
        format!("#{}", dup.source_name)
    };
    let helper_text = if modal.kind == ChannelKind::GuildVoice {
        format!(
            "The new voice channel will reuse the permissions, user limit, and bitrate from {channel_label}."
        )
    } else {
        format!("The new channel will reuse the permissions from {channel_label}.")
    };
    let content = div()
        .id("duplicate-channel-modal")
        .debug_selector(|| "duplicate-channel-modal".to_owned())
        .key_context(CREATE_CONTEXT)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .flx("channel.channel-duplicate-modal.modal-root")
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .flx("channel.channel-duplicate-modal.modal-header")
                .child(l10n::tr("Duplicate Channel")),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flx("channel.channel-duplicate-modal.modal-content")
                .child(section_label(l10n::tr("Channel name"), theme))
                .child(
                    div()
                        .flx("channel.channel-duplicate-modal.input")
                        .child(Input::new(&modal.name_input).small()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .flx("channel.channel-duplicate-modal.helper-text")
                        .child(helper_text),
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
                .gap(px(modal_css::LAYOUT_FOOTER_GAP))
                .flx("channel.channel-duplicate-modal.modal-footer")
                .child(
                    div()
                        .debug_selector(|| "create-channel-cancel".to_owned())
                        .flx("channel.channel-duplicate-modal.button.pop")
                        .child(
                            Button::new("create-channel-cancel")
                                .ghost()
                                .small()
                                .label(l10n::tr("Cancel"))
                                .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "create-channel-submit".to_owned())
                        .flx("channel.channel-duplicate-modal.button.submit")
                        .child(
                            Button::new("create-channel-submit")
                                .primary()
                                .small()
                                .disabled(modal.submitting)
                                .label(if modal.submitting {
                                    l10n::tr("Loading…")
                                } else {
                                    l10n::tr("Create channel")
                                })
                                .on_click(cx.listener(|this, _, window, cx| this.submit_create_channel(window, cx))),
                        ),
                ),
        );

    let view = cx.weak_entity();
    overlay::modal_sized(content, overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

fn render_create_access(
    modal: &CreateChannelModal, state: &ClientState, theme: &Theme, cx: &mut Context<ClientView>,
) -> impl IntoElement {
    let guild = modal.guild_id;
    let query = modal.access_search.read(cx).value().trim().to_lowercase();
    let mut roles: Vec<_> = state.guilds.get(&guild).into_iter().flat_map(|g| g.roles.values())
        .filter(|role| role.id != guild && role.name.to_lowercase().contains(&query))
        .collect();
    roles.sort_by_key(|role| (std::cmp::Reverse(role.position), role.id));
    // shortcut: search covers cached members, add gateway member search for large guilds.
    let mut members: Vec<_> = state.members.get(&guild).into_iter().flat_map(|members| members.values())
        .filter(|member| Some(member.user.id) != state.current_user_id())
        .filter_map(|member| {
            let name = member.nick.as_deref().unwrap_or_else(|| member.user.display_name());
            (name.to_lowercase().contains(&query) || member.user.username.to_lowercase().contains(&query))
                .then_some((member.user.id, name))
        })
        .collect();
    members.sort_by_key(|&(id, name)| (name, id));
    let mut rows = div().id("create-channel-access").max_h(px(240.)).overflow_y_scroll()
        .flex().flex_col().items_start().gap_1();
    let targets = roles.into_iter().map(|role| (0, role.id, role.name.as_str()))
        .chain(members.into_iter().map(|(id, name)| (1, id, name)));
    let mut last_kind = None;
    for (kind, id, name) in targets {
        if last_kind != Some(kind) {
            rows = rows.child(section_label(l10n::tr(if kind == 0 { "Roles" } else { "Members" }), theme));
            last_kind = Some(kind);
        }
        rows = rows.child(
            div().flx_text("create-channel-access-target", format!("{kind}:{id}")).child(
                Checkbox::new((if kind == 0 { "create-channel-role" } else { "create-channel-member" }, id.0))
                    .label(name.to_owned())
                    .checked(modal.access_targets.contains(&(kind, id)))
                    .disabled(modal.submitting)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Overlay::CreateChannel(modal) = &mut this.overlay {
                            if *checked {
                                modal.access_targets.insert((kind, id));
                            } else {
                                modal.access_targets.remove(&(kind, id));
                            }
                            cx.notify();
                        }
                    })),
            ),
        );
    }
    div().flex().flex_col().gap_2()
        .child(Input::new(&modal.access_search).small())
        .child(div().text_sm().text_color(theme.muted_foreground)
            .child(l10n::tr("Only the members and roles you pick, plus admins, can view this channel.")))
        .when(last_kind.is_none(), |d| d.child(l10n::tr("No matching members or roles")))
        .child(rows)
}

#[cfg(test)]
mod private_channel_tests {
    use super::*;

    #[test]
    fn private_channels_deny_everyone_and_keep_creator_access() {
        let guild = Snowflake(10);
        let role = Snowflake(20);
        let creator = Snowflake(30);
        let targets = BTreeSet::from([(0, role), (1, creator)]);
        for (kind, allow) in [
            (ChannelKind::GuildText, bits::VIEW_CHANNEL),
            (ChannelKind::GuildVoice, bits::VIEW_CHANNEL | bits::CONNECT),
        ] {
            let overwrites = private_channel_overwrites(guild, kind, creator, targets.clone());
            assert_eq!(overwrites, [
                PermissionOverwrite { id: guild, kind: 0, allow: 0, deny: bits::VIEW_CHANNEL },
                PermissionOverwrite { id: role, kind: 0, allow, deny: 0 },
                PermissionOverwrite { id: creator, kind: 1, allow, deny: 0 },
            ]);
        }
    }

    #[test]
    fn duplicate_channel_request_copies_overwrites_parent_and_kind_settings() {
        let overwrite = PermissionOverwrite {
            id: Snowflake(99),
            kind: 0,
            allow: bits::VIEW_CHANNEL,
            deny: bits::SEND_MESSAGES,
        };
        let text_src = DuplicateChannelSource {
            source_channel_id: Snowflake(10),
            source_name: "rules".into(),
            topic: Some("Server rules".into()),
            rate_limit_per_user: Some(15),
            bitrate: None,
            user_limit: None,
            voice_connection_limit: None,
            permission_overwrites: vec![overwrite.clone()],
        };
        let text_req = build_duplicate_channel_request(
            "rules-copy",
            ChannelKind::GuildText,
            Some(Snowflake(5)),
            true,
            &text_src,
        );
        assert_eq!(text_req.name, "rules-copy");
        assert_eq!(text_req.parent_id.as_deref(), Some("5"));
        assert_eq!(text_req.topic.as_deref(), Some("Server rules"));
        assert_eq!(text_req.nsfw, Some(true));
        assert_eq!(text_req.rate_limit_per_user, Some(15));
        assert_eq!(text_req.bitrate, None);
        assert_eq!(text_req.permission_overwrites, vec![overwrite.clone()]);
        assert!(validate_create_guild_channel(&text_req).is_ok());

        let voice_src = DuplicateChannelSource {
            source_channel_id: Snowflake(11),
            source_name: "lounge".into(),
            topic: Some("ignored".into()),
            rate_limit_per_user: Some(10),
            bitrate: Some(96_000),
            user_limit: Some(8),
            voice_connection_limit: Some(3),
            permission_overwrites: vec![overwrite.clone()],
        };
        let voice_req = build_duplicate_channel_request(
            "lounge-2",
            ChannelKind::GuildVoice,
            Some(Snowflake(6)),
            false,
            &voice_src,
        );
        assert_eq!(voice_req.topic, None);
        assert_eq!(voice_req.rate_limit_per_user, None);
        assert_eq!(voice_req.bitrate, Some(96_000));
        assert_eq!(voice_req.user_limit, Some(8));
        assert_eq!(voice_req.voice_connection_limit, Some(3));
        assert_eq!(voice_req.permission_overwrites, vec![overwrite]);
        assert!(validate_create_guild_channel(&voice_req).is_ok());
    }
}

pub fn render_edit(modal: &EditChannelModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let dirty = !modal.build_patch(cx).is_empty();
    let is_cat = modal.original_kind.is_category();
    let is_text_or_ann = matches!(modal.original_kind, ChannelKind::GuildText | ChannelKind::GuildAnnouncement);

    let title = if is_cat {
        l10n::tr("Category settings")
    } else {
        l10n::tr("Channel settings")
    };

    let topic_section = modal.topic_input.as_ref().map(|topic_input| {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_label(l10n::tr("Topic"), theme))
            .child(Input::new(topic_input).small())
    });

    let announcement_section = is_text_or_ann.then(|| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(div().text_sm().child(l10n::tr("Announcement")))
            .child(
                div().debug_selector(|| "edit-channel-announcement".to_owned()).child(
                    Switch::new("edit-channel-announcement")
                        .checked(modal.kind == ChannelKind::GuildAnnouncement)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            this.toggle_edit_channel_announcement(*checked, cx);
                        })),
                ),
            )
    });

    let slowmode_section = is_text_or_ann.then(|| {
        let mut row = div().flex().flex_row().flex_wrap().gap_1();
        for &(secs, label) in SLOWMODE_OPTIONS {
            let sel = format!("edit-channel-slowmode-{secs}");
            row = row.child(
                div().debug_selector(move || sel.clone()).child(
                    Button::new(("edit-channel-slowmode", secs as u64))
                        .ghost()
                        .small()
                        .selected(modal.slowmode == secs)
                        .label(l10n::tr(label))
                        .flx("channel.channel-tabs.channel-overview-tab.slowmode-option")
                        .on_click(cx.listener(move |this, _, _, cx| this.set_edit_channel_slowmode(secs, cx))),
                ),
            );
        }
        div().flex().flex_col().gap_1().child(section_label(l10n::tr("Slowmode"), theme)).child(row)
    });

    let is_voice_channel = modal.original_kind == ChannelKind::GuildVoice;
    let bitrate_section = is_voice_channel.then(|| {
        let max = modal.max_bitrate_kbps.max(9);
        let mut marks: Vec<u16> = [8u16, 64, 128, 256].into_iter().filter(|m| u32::from(*m) < max).collect();
        marks.push(max as u16);
        let kbps = modal.bitrate_kbps.clamp(8, max) as u16;
        voice_slider_row(
            "Voice quality",
            format!("{kbps} kbps"),
            (kbps != 64).then_some(("edit-channel-bitrate-reset", SettingsEffect::EditChannelBitrateChanged(64))),
            SettingsSlider {
                id: "edit-channel-bitrate",
                label: l10n::tr("Voice quality"),
                value: kbps,
                range: 8..=max as u16,
                marks: marks.into(),
                mark_suffix: "",
                highlight_mark: None,
                live: true,
                step: 1,
                theme: theme.clone(),
                view: cx.entity().downgrade(),
                effect: SettingsEffect::EditChannelBitrateChanged,
            },
            theme,
            cx,
        )
    });
    let user_limit_section = is_voice_channel.then(|| {
        let limit = modal.user_limit.min(VOICE_CHANNEL_USER_LIMIT_MAX) as u16;
        let shown = if limit == 0 { l10n::tr("∞ No limit").to_string() } else { format!("{limit}") };
        voice_slider_row(
            "User limit",
            shown,
            (limit != 0).then_some(("edit-channel-user-limit-reset", SettingsEffect::EditChannelUserLimitChanged(0))),
            SettingsSlider {
                id: "edit-channel-user-limit",
                label: l10n::tr("User limit"),
                value: limit,
                range: 0..=VOICE_CHANNEL_USER_LIMIT_MAX as u16,
                marks: (&[0u16, 25, 50, 75, 99][..]).into(),
                mark_suffix: "",
                highlight_mark: None,
                live: true,
                step: 1,
                theme: theme.clone(),
                view: cx.entity().downgrade(),
                effect: SettingsEffect::EditChannelUserLimitChanged,
            },
            theme,
            cx,
        )
    });

    let connection_limit_section = is_voice_channel.then(|| {
        let limit = modal.connection_limit.clamp(VOICE_CHANNEL_CONNECTION_LIMIT_MIN, VOICE_CHANNEL_CONNECTION_LIMIT_MAX) as u16;
        let shown = if limit == 1 { String::new() } else { format!("{limit}") };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(voice_slider_row(
                "Connection limit",
                shown,
                (u32::from(limit) != VOICE_CHANNEL_CONNECTION_LIMIT_DEFAULT).then_some((
                    "edit-channel-connection-limit-reset",
                    SettingsEffect::EditChannelConnectionLimitChanged(VOICE_CHANNEL_CONNECTION_LIMIT_DEFAULT as u16),
                )),
                SettingsSlider {
                    id: "edit-channel-connection-limit",
                    label: l10n::tr("Connection limit"),
                    value: limit,
                    range: VOICE_CHANNEL_CONNECTION_LIMIT_MIN as u16..=VOICE_CHANNEL_CONNECTION_LIMIT_MAX as u16,
                    marks: (&[1u16, 25, 50, 75, 100][..]).into(),
                    mark_suffix: "",
                    highlight_mark: None,
                    live: true,
                    step: 1,
                    theme: theme.clone(),
                    view: cx.entity().downgrade(),
                    effect: SettingsEffect::EditChannelConnectionLimitChanged,
                },
                theme,
                cx,
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(l10n::tr("Per member, across all devices.")),
            )
    });
    let region_section = is_voice_channel.then(|| {
        let mut row = div().flex().flex_row().flex_wrap().gap_1();
        row = row.child(
            div().debug_selector(|| "edit-channel-region-auto".to_owned()).child(
                Button::new("edit-channel-region-auto")
                    .ghost()
                    .small()
                    .selected(modal.region.is_none())
                    .label(l10n::tr("Automatic"))
                    .on_click(cx.listener(|this, _, _, cx| this.set_edit_channel_region(None, cx))),
            ),
        );
        for (idx, (id, label)) in modal.regions.iter().enumerate() {
            let sel = format!("edit-channel-region-{id}");
            let id = id.clone();
            row = row.child(
                div().debug_selector(move || sel.clone()).child(
                    Button::new(("edit-channel-region", idx as u64))
                        .ghost()
                        .small()
                        .selected(modal.region.as_deref() == Some(id.as_str()))
                        .label(label.clone())
                        .on_click(cx.listener(move |this, _, _, cx| this.set_edit_channel_region(Some(id.clone()), cx))),
                ),
            );
        }
        div().flex().flex_col().gap_1().child(section_label(l10n::tr("Region"), theme)).child(row)
    });

    let parent_section = if modal.can_change_parent {
        let mut row = div().flex().flex_row().flex_wrap().gap_1();
        if modal.can_manage_root || modal.original_parent_id.is_none() {
            row = row.child(
                div().debug_selector(|| "edit-channel-parent-none".to_owned()).child(
                    Button::new("edit-channel-parent-none")
                        .ghost()
                        .small()
                        .selected(modal.parent_id.is_none())
                        .label(l10n::tr("No category"))
                        .on_click(cx.listener(|this, _, _, cx| this.set_edit_channel_parent(None, cx))),
                ),
            );
        }
        for (cat_id, cat_name) in &modal.categories {
            let cid = *cat_id;
            let sel = format!("edit-channel-parent-{}", cid.0);
            row = row.child(
                div().debug_selector(move || sel.clone()).child(
                    Button::new(("edit-channel-parent", cid.0))
                        .ghost()
                        .small()
                        .selected(modal.parent_id == Some(cid))
                        .label(cat_name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| this.set_edit_channel_parent(Some(cid), cx))),
                ),
            );
        }
        Some(div().flex().flex_col().gap_1().child(section_label(l10n::tr("Category"), theme)).child(row)
            .when(modal.can_sync_parent || modal.sync_permissions, |d| d.child(
                Button::new("edit-channel-sync-parent").small().ghost().selected(modal.sync_permissions)
                    .label(l10n::tr("Sync permissions with category")).disabled(modal.submitting)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Overlay::EditChannel(modal) = &mut this.overlay
                            && !modal.submitting && (modal.can_sync_parent || modal.sync_permissions)
                        {
                            modal.sync_permissions = !modal.sync_permissions;
                            cx.notify();
                        }
                    }))
            )))
    } else {
        None
    };

    let nsfw_section = (!is_cat).then(|| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(div().text_sm().child("NSFW / Age-restricted"))
            .child(
                div().debug_selector(|| "edit-channel-nsfw".to_owned()).child(
                    Switch::new("edit-channel-nsfw")
                        .checked(modal.nsfw)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            this.set_edit_channel_nsfw(*checked, cx);
                        })),
                ),
            )
    });

    let delete_label = if is_cat {
        l10n::tr("Delete category")
    } else {
        l10n::tr("Delete channel")
    };

    let sidebar_header_label = if is_cat {
        modal.original_name.clone()
    } else {
        format!("# {}", modal.original_name)
    };

    let delete_dialog = (modal.confirming_delete || modal.delete_from_menu).then(|| {
        let view = cx.weak_entity();
        let prompt = if is_cat {
            let count = modal.category_child_count.to_string();
            let text = match modal.category_child_count {
                0 => "Delete the category \"{categoryName}\"? Can't be undone.",
                1 => "Are you sure you want to delete the category \"{categoryName}\"? The channel inside will be moved to the top of the channel list.",
                _ => "Are you sure you want to delete the category \"{categoryName}\"? All {channelCount} channels inside will be moved to the top of the channel list.",
            };
            l10n::tr_args(text, &[("categoryName", modal.original_name.as_str()), ("channelCount", &count)])
        } else {
            l10n::tr_args(
                "Are you sure you want to delete {channelName}? This cannot be undone.",
                &[("channelName", modal.original_name.as_str())],
            )
        };
        let content = div()
            .debug_selector(|| "edit-channel-delete-dialog".to_owned())
            .flx("channel.channel-delete-modal.modal-root")
            .when(modal.delete_from_menu, |d| {
                d.flx("ui.action-menu.items.category-menu-data.handle-delete-category.confirm-modal")
            })
            .p(px(modal_css::LAYOUT_PADDING))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_lg().font_weight(FontWeight::BOLD).child(delete_label.clone()))
            .child(div().text_sm().text_color(theme.muted_foreground).child(prompt))
            .when_some(modal.error.clone(), |d, error| d.child(div().text_sm().text_color(theme.danger).child(error)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "edit-channel-delete-cancel".to_owned()).child(
                            Button::new("edit-channel-delete-cancel")
                                .ghost()
                                .small()
                                .disabled(modal.submitting)
                                .label(l10n::tr("Cancel"))
                                .on_click(cx.listener(|this, _, window, cx| this.cancel_edit_channel_delete(window, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "edit-channel-delete-confirm".to_owned()).child(
                            Button::new("edit-channel-delete-confirm")
                                .danger()
                                .small()
                                .disabled(modal.submitting)
                                .label(if modal.submitting { l10n::tr("Loading…") } else { delete_label.clone() })
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_delete_channel(cx))),
                        ),
                    ),
            );
        overlay::modal_sized(content, overlay::ModalSize::Small, theme, move |window, cx| {
            let _ = view.update(cx, |view, cx| view.cancel_edit_channel_delete(window, cx));
        })
    });
    let sidebar_footer = div()
        .flex_none()
        .px_3()
        .py_3()
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .debug_selector(|| "edit-channel-delete".to_owned())
                .flx("app.desktop-channel-settings-view.settings-modal-sidebar-item.delete-channel")
                .child(
                    Button::new("edit-channel-delete")
                        .danger()
                        .small()
                        .w_full()
                        .disabled(modal.submitting || modal.confirming_delete)
                        .label(delete_label)
                        .on_click(cx.listener(|this, _, window, cx| this.request_edit_channel_delete(window, cx))),
                ),
        );

    let sidebar = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .px_4()
                .pt_4()
                .pb_3()
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(title.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .truncate()
                        .child(sidebar_header_label),
                ),
        )
        .child({
            let guild_id = modal.guild_id;
            let channel_id = modal.channel_id;
            let can_perms = modal.can_manage_permissions;
            div()
                .flex_1()
                .min_h_0()
                .px_2()
                .py_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .id("channel-settings-tab-overview")
                        .debug_selector(|| "channel-settings-tab-overview".to_owned())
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
                        .flx("app.desktop-entity-settings-view.settings-modal-sidebar-item.tab-select")
                        .child(Icon::new(if is_cat { AppIcon::SlidersHorizontal } else { AppIcon::Hash }).small())
                        .child(div().text_sm().truncate().child(l10n::tr("Overview"))),
                )
                .when(can_perms, |d| {
                    d.child(
                        div()
                            .id("channel-settings-tab-permissions")
                            .debug_selector(|| "channel-settings-tab-permissions".to_owned())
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
                            .flx("app.desktop-entity-settings-view.settings-modal-sidebar-item.tab-select--2")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_access(
                                    crate::ui::access::Scope::Channel {
                                        guild: guild_id,
                                        channel: channel_id,
                                    },
                                    window,
                                    cx,
                                );
                            }))
                            .child(Icon::new(AppIcon::SlidersHorizontal).small())
                            .child(div().text_sm().truncate().child(l10n::tr("Permissions"))),
                    )
                })
        })
        .child(sidebar_footer);

    let general_card = div()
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
                .child(section_label(
                    if is_cat { l10n::tr("Category name") } else { l10n::tr("Channel name") },
                    theme,
                ))
                .child(Input::new(&modal.name_input).small()),
        )
        .when_some(topic_section, |d, sec| {
            d.child(div().h(px(1.)).bg(theme.border)).child(sec)
        })
        .when_some(parent_section, |d, sec| {
            d.child(div().h(px(1.)).bg(theme.border)).child(sec)
        });

    let has_options = announcement_section.is_some()
        || slowmode_section.is_some()
        || bitrate_section.is_some()
        || nsfw_section.is_some();
    let options_card = has_options.then(|| {
        let mut card = div()
            .p_4()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background_secondary)
            .flex()
            .flex_col()
            .gap_3();
        let mut first = true;
        if let Some(sec) = announcement_section {
            first = false;
            card = card.child(sec);
        }
        if let Some(sec) = slowmode_section {
            if !first {
                card = card.child(div().h(px(1.)).bg(theme.border));
            }
            first = false;
            card = card.child(sec);
        }
        for sec in [bitrate_section, user_limit_section, connection_limit_section, region_section].into_iter().flatten() {
            if !first {
                card = card.child(div().h(px(1.)).bg(theme.border));
            }
            first = false;
            card = card.child(sec);
        }
        if let Some(sec) = nsfw_section {
            if !first {
                card = card.child(div().h(px(1.)).bg(theme.border));
            }
            card = card.child(sec);
        }
        card
    });

    let action_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap_2()
        .pt_1()
        .child(
            div().debug_selector(|| "edit-channel-cancel".to_owned()).child(
                Button::new("edit-channel-cancel")
                    .ghost()
                    .small()
                    .label(l10n::tr("Cancel"))
                    .flx("app.channel-settings.cancel")
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        )
        .child(
            div().debug_selector(|| "edit-channel-save".to_owned()).child(
                Button::new("edit-channel-save")
                    .primary()
                    .small()
                    .disabled(!dirty || modal.submitting)
                    .label(if modal.submitting { l10n::tr("Loading…") } else { l10n::tr("Save changes") })
                    .flx("channel.channel-tabs.channel-overview-tab.form.save")
                    .on_click(cx.listener(|this, _, _, cx| this.submit_edit_channel(cx))),
            ),
        );

    let body = div()
        .flex()
        .flex_col()
        .gap_4()
        .child(general_card)
        .children(options_card)
        .when_some(modal.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(action_bar);

    let view = cx.weak_entity();
    div()
        .id("edit-channel-modal")
        .debug_selector(|| "edit-channel-modal".to_owned())
        .key_context(EDIT_CONTEXT)
        .track_focus(&modal.focus)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.handle_edit_channel_escape(window, cx);
        }))
        .children((!modal.delete_from_menu).then(|| overlay::settings_modal(
            sidebar,
            SharedString::from(l10n::tr("Overview")),
            body,
            theme,
            move |window, cx| {
                let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
            },
        )))
        .children(delete_dialog)
        .into_any_element()
}
