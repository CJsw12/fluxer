//! `ClientState`: the entity caches, the dispatch router and cross-domain
//! UI queries. Each event's reducer lives in `handlers/<domain>.rs`; a new
//! event is one arm in [`ClientState::apply_at`] plus a method in its
//! domain file. Mirrors the foreground MobX stores where they differ from
//! the snapshot reducer (mention counting on MESSAGE_CREATE), see
//! `STATE_MODEL.md`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Serialize;

use super::handlers::calls::ActiveCall;
use super::handlers::emojis::GuildEmoji;
use super::handlers::stickers::GuildSticker;
use super::handlers::member_list::MemberLists;
use super::handlers::presence::Presence;
use super::handlers::relationships::Relationship;
use super::handlers::typing::Typer;
use super::handlers::user_settings::{ChannelOverridesEcho, UserGuildSettings, UserSettings};
use super::ids::Snowflake;
use super::messages::MessageStore;
use super::model::{Channel, ChannelKind, Guild, Member, Message, ReadState, User, parse_timestamp_ms};
use super::permissions::{bits, compute_permissions, has, thread_view_permissions};
use crate::Dispatch;

/// What changed, so the UI knows what to redraw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum StateChange {
    /// Everything was replaced (READY).
    Ready,
    /// Guild added or its name/icon/owner/count changed (guild list).
    GuildUpserted { guild_id: Snowflake },
    /// Guild left, deleted or became unavailable (outage).
    GuildRemoved { guild_id: Snowflake, unavailable: bool },
    /// Channel created/updated. `guild_id: None` = DM list.
    ChannelUpserted { channel_id: Snowflake, guild_id: Option<Snowflake> },
    ChannelRemoved { channel_id: Snowflake, guild_id: Option<Snowflake> },
    /// Roles or the current user's member changed: recompute visibility
    /// and send permission for every channel of the guild.
    PermissionsChanged { guild_id: Snowflake },
    MemberUpdated { guild_id: Snowflake, user_id: Snowflake },
    UserUpdated { user_id: Snowflake },
    /// The channel's message window changed.
    MessagesChanged { channel_id: Snowflake },
    /// Unread flag or mention count of the channel may have changed.
    ReadStateChanged { channel_id: Snowflake },
    /// The set of users typing in the channel changed.
    TypingChanged { channel_id: Snowflake },
    /// Another user's presence (status, custom status) changed.
    PresenceUpdated { user_id: Snowflake },
    /// Friend / block / request state with this user changed.
    RelationshipChanged { user_id: Snowflake },
    PinnedDmsChanged,
    /// A user note changed (READY, USER_NOTE_UPDATE, local echo).
    NotesChanged,
    /// `user_settings` changed (theme, locale, status, guild folders).
    UserSettingsChanged,
    /// Notification settings of a guild (`None` = DMs) changed.
    GuildSettingsChanged { guild_id: Option<Snowflake> },
    /// The guild's custom emoji list changed.
    EmojisChanged { guild_id: Snowflake },
    /// A lazy member list changed (`GUILD_MEMBER_LIST_UPDATE`).
    MemberListChanged { guild_id: Snowflake, list_id: String, channel_id: Option<Snowflake> },
    /// Saved (bookmarked) messages changed (`SAVED_MESSAGE_CREATE`/`DELETE` or REST load).
    SavedMessagesChanged,
    /// A DM or group DM call started, updated its ringing list, or ended (`CALL_*`).
    CallUpdated { channel_id: Snowflake },
}

/// One bookmarked message entry (`SavedMessageEntry.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct SavedMessageEntry {
    pub id: Snowflake,
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub message: Option<Message>,
}

/// Unread indicator for a channel or guild.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Unread {
    pub unread: bool,
    pub mention_count: u32,
}

/// A category with its children, or a top-level channel (`children` empty).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChannelTreeNode {
    pub channel: Channel,
    pub children: Vec<Channel>,
}

/// Client state for one account. Network-free: feed it `Dispatch` frames
/// and REST results.
/// Saved media / favorite meme entry (`FavoriteMeme.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FavoriteMeme {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub alt_text: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub attachment_id: Option<String>,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub is_gifv: bool,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub gif_slug: Option<String>,
    #[serde(default)]
    pub gif_provider: Option<String>,
}

#[derive(Debug, Default)]
pub struct ClientState {
    pub session_id: Option<String>,
    pub(super) ready_generation: u64,
    pub current_user: Option<User>,
    pub(super) current_user_mfa_enabled: Option<bool>,
    pub(super) current_user_authenticator_types: Vec<u8>,
    pub users: BTreeMap<Snowflake, User>,
    pub guilds: BTreeMap<Snowflake, Guild>,
    pub unavailable_guilds: BTreeSet<Snowflake>,
    /// Channel identities retained while a guild is temporarily unavailable.
    pub(super) unavailable_channels: BTreeMap<Snowflake, Snowflake>,
    pub channels: BTreeMap<Snowflake, Channel>,
    /// Account-specific pin order from READY and USER_PINNED_DMS_UPDATE.
    pub pinned_dms: Vec<Snowflake>,
    /// Saved media / favorite memes from READY (`favorite_memes`) and `FAVORITE_MEME_*`.
    pub favorite_memes: Vec<FavoriteMeme>,
    pub(super) denied_channel_access: BTreeSet<Snowflake>,
    /// guild id -> user id -> member. READY carries only some members;
    /// the current user's member is the one that matters here.
    pub members: BTreeMap<Snowflake, BTreeMap<Snowflake, Member>>,
    pub read_states: BTreeMap<Snowflake, ReadState>,
    /// Guild order from `user_settings.guild_folders[].guild_ids`.
    pub guild_order: Vec<Snowflake>,
    pub messages: MessageStore,
    /// user id -> relationship (friends, blocks, requests).
    pub relationships: BTreeMap<Snowflake, Relationship>,
    /// user id -> presence of other users; the current user is never
    /// stored (TS `Presence.handlePresenceUpdate`). Missing = offline.
    pub presences: BTreeMap<Snowflake, Presence>,
    /// user id -> private note shown on their profile.
    pub notes: BTreeMap<Snowflake, String>,
    /// channel id -> users typing there, in start order.
    pub typing: BTreeMap<Snowflake, Vec<Typer>>,
    /// DM / group DM channel id -> active call metadata (`CALL_CREATE`/`UPDATE`/`DELETE`).
    pub calls: BTreeMap<Snowflake, ActiveCall>,
    pub user_settings: UserSettings,
    /// Monotonic counter incremented on every `READY` and every `USER_SETTINGS_UPDATE`
    /// that changes `trusted_domains`, so stale REST replies cannot overwrite newer state.
    pub trusted_domains_rev: u64,
    /// Latest REST-confirmed `trusted_domains` awaiting its matching Gateway echo.
    pub(super) pending_trusted_domains_echo: Option<serde_json::Value>,
    /// Earlier REST-confirmed `trusted_domains` values superseded by a newer REST
    /// confirmation before their Gateway echo arrived (preventing delayed echoes like
    /// an earlier Enable `["*"]` from reverting a confirmed Disable `[]`).
    pub(super) superseded_trusted_domains: Vec<serde_json::Value>,
    /// True while `user_settings.raw["trusted_domains"]` reflects an unconfirmed local
    /// optimistic write (e.g., Clear), so a matching Gateway confirmation still bumps
    /// `trusted_domains_rev` and prevents a failed local PATCH from rolling back over it.
    pub(super) trusted_domains_optimistic: bool,
    /// Latest REST-confirmed `synced_preferences` awaiting its matching Gateway echo.
    pub(super) pending_synced_preferences_echo: Option<serde_json::Value>,
    /// Pre-write `synced_preferences` snapshot captured when the first local REST confirmation
    /// arrives with no pending echo, cleared once the matching echo arrives.
    pub(super) prior_synced_preferences_before_echo: Option<serde_json::Value>,
    /// Earlier REST-confirmed `synced_preferences` values superseded by a newer REST
    /// confirmation before their Gateway echo arrived (consumed one-for-one on match).
    pub(super) superseded_synced_preferences: Vec<serde_json::Value>,
    /// Monotonic counter bumped on every non-stripped Gateway `USER_SETTINGS_UPDATE`
    /// carrying `synced_preferences`, so an in-flight 409-recovery GET cannot overwrite it.
    pub synced_preferences_gw_rev: u64,
    /// Monotonic revision bumped whenever `user_settings.raw["default_hide_muted_channels"]` changes or is confirmed.
    pub default_hide_muted_rev: u64,
    /// Monotonic counter bumped only on non-stripped Authoritative `USER_SETTINGS_UPDATE` changes to `default_hide_muted_channels`.
    pub default_hide_muted_gw_rev: u64,
    pub(super) default_hide_muted_confirmed: bool,
    pub(super) default_hide_muted_expected_echoes: VecDeque<bool>,
    pub(super) default_hide_muted_prior_before_echo: Option<bool>,
    pub(super) default_hide_muted_optimistic: bool,
    pub(super) default_hide_muted_superseded: Vec<bool>,
    /// Last Gateway/READY snapshot of `user_settings` (never modified by local optimistic or HTTP writes).
    pub(super) user_settings_gateway_raw: serde_json::Map<String, serde_json::Value>,
    /// Per-guild revision bumped whenever `hide_muted_channels` changes or is confirmed.
    pub guild_hide_muted_rev: BTreeMap<Snowflake, u64>,
    /// Per-guild counter bumped only on non-stripped Authoritative `USER_GUILD_SETTINGS_UPDATE` changes to `hide_muted_channels`.
    pub guild_hide_muted_gw_rev: BTreeMap<Snowflake, u64>,
    /// Per-guild Pareto frontier `(version -> gw_rev)` of Gateway `hide_muted_channels` bumps.
    pub(super) guild_hide_muted_gw_rev_by_version: BTreeMap<Snowflake, BTreeMap<i64, u64>>,
    /// Per-guild counter bumped when a versionless (`version == None`) Gateway update confirms or changes `hide_muted_channels`.
    pub guild_hide_muted_versionless_gw_rev: BTreeMap<Snowflake, u64>,
    pub(super) guild_hide_muted_confirmed: BTreeMap<Snowflake, bool>,
    pub(super) guild_hide_muted_expected_echoes: BTreeMap<Snowflake, VecDeque<(bool, Option<i64>)>>,
    pub(super) guild_hide_muted_prior_before_echo: BTreeMap<Snowflake, bool>,
    pub(super) guild_hide_muted_optimistic: BTreeSet<Snowflake>,
    pub(super) guild_hide_muted_superseded: BTreeMap<Snowflake, Vec<bool>>,
    /// Unbounded-while-unread set of rejected `(version, hide_muted_channels)` HTTP 200 responses superseded by Gateway.
    pub(super) guild_hide_muted_rejected_version: BTreeMap<Snowflake, BTreeSet<(i64, bool)>>,
    /// Set of `(version, hide_muted_channels)` pairs returned by our own non-hide HTTP 200 guild writes.
    pub(super) guild_own_non_hide_versions: BTreeMap<Snowflake, BTreeSet<(i64, bool)>>,
    /// Number of in-flight non-hide guild settings/override HTTP writes per guild.
    pub(super) guild_in_flight_non_hide_writes: BTreeMap<Snowflake, usize>,
    /// Count of active bulk `default_hide_muted_channels` operations watching `guild_own_non_hide_versions`.
    pub(super) active_bulk_hide_ops: usize,
    /// Versioned same-hide Gateway payloads deferred while a non-hide guild HTTP write is in flight.
    pub(super) guild_deferred_same_hide_gw_versions: BTreeMap<Snowflake, VecDeque<(i64, serde_json::Value)>>,
    /// Bounded queue of `(version, snapshot)` HTTP 200 guild settings responses per scope.
    pub(super) guild_http_observed_snapshots: BTreeMap<Option<Snowflake>, VecDeque<(i64, serde_json::Value)>>,
    /// Last server-confirmed top-level non-hide guild/DM settings fields (from READY, Gateway, or HTTP 200).
    pub(super) guild_settings_confirmed: BTreeMap<Option<Snowflake>, serde_json::Map<String, serde_json::Value>>,
    /// Top-level non-hide guild setting keys with an unconfirmed optimistic local edit in flight.
    pub(super) guild_settings_optimistic: BTreeSet<(Snowflake, String)>,
    /// Superseded optimistic values for top-level non-hide guild settings awaiting delayed Gateway echoes.
    pub(super) guild_settings_superseded: BTreeMap<(Snowflake, String), Vec<serde_json::Value>>,
    /// Per-guild (`None` = DMs) last Gateway/READY settings snapshot (never modified by local optimistic or HTTP writes).
    pub(super) guild_settings_gateway_raw: BTreeMap<Option<Snowflake>, serde_json::Value>,
    /// Highest `UserGuildSettingsResponse.version` observed on the actual Gateway/`READY` stream (`None` = DMs).
    pub(super) guild_settings_gateway_version: BTreeMap<Option<Snowflake>, i64>,
    /// Per-(guild, field) counter bumped on Gateway `USER_GUILD_SETTINGS_UPDATE` changes (`None` = DMs).
    pub guild_field_gw_rev: BTreeMap<(Option<Snowflake>, String), u64>,
    /// Per-(guild, field) counter bumped when a versionless (`version == None`) Gateway update confirms or changes that field (`None` = DMs).
    pub guild_field_versionless_gw_rev: BTreeMap<(Option<Snowflake>, String), u64>,
    /// Last server-confirmed `channel_overrides` per guild (`None` = DMs) from READY, Gateway, or accepted HTTP 200.
    pub channel_overrides_confirmed: BTreeMap<Option<Snowflake>, UserGuildSettings>,
    /// Highest server-confirmed `UserGuildSettingsResponse.version` observed for `channel_overrides` per guild (`None` = DMs).
    pub channel_overrides_version: BTreeMap<Option<Snowflake>, i64>,
    /// Highest server-confirmed `UserGuildSettingsResponse.version` observed for the guild row (`None` = DMs).
    pub guild_settings_version: BTreeMap<Option<Snowflake>, i64>,
    /// Counter bumped on Gateway `USER_GUILD_SETTINGS_UPDATE` frames containing `channel_overrides`.
    pub channel_overrides_gw_rev: BTreeMap<Option<Snowflake>, u64>,
    /// Counter bumped when a versionless (`version == None`) Gateway update contains `channel_overrides`.
    pub channel_overrides_versionless_gw_rev: BTreeMap<Option<Snowflake>, u64>,
    /// Per-(guild, channel) counter bumped only when Gateway `USER_GUILD_SETTINGS_UPDATE` adds, changes, or removes that channel's override.
    pub channel_override_gw_rev: BTreeMap<(Option<Snowflake>, Snowflake), u64>,
    /// Per-(guild, channel, field) counter bumped only when Gateway `USER_GUILD_SETTINGS_UPDATE` changes that specific field.
    pub channel_override_field_gw_rev: BTreeMap<(Option<Snowflake>, Snowflake, &'static str), u64>,
    /// HTTP-confirmed snapshots awaiting their Gateway echoes, in write order.
    pub(super) channel_overrides_pending_vless_echoes: BTreeMap<Option<Snowflake>, VecDeque<ChannelOverridesEcho>>,
    /// Latest suppressed Gateway snapshot. An older echo for the final pending write
    /// establishes that this snapshot is newer than that write.
    pub(super) channel_overrides_deferred_suppressed_gw: BTreeMap<Option<Snowflake>, (i64, serde_json::Value)>,
    /// Per-guild membership generation bumped on join (when absent) and removal, so leave+rejoin invalidates in-flight writes.
    pub guild_membership_gen: BTreeMap<Snowflake, u64>,
    /// Buffered `USER_GUILD_SETTINGS_UPDATE` payloads arriving before `GUILD_CREATE` on join/rejoin.
    pub(super) pending_guild_settings: BTreeMap<Snowflake, serde_json::Value>,
    /// Last observed `guild_settings_version` for permanently deleted guilds to reject stale post-delete echoes.
    pub(super) deleted_guild_settings_version: BTreeMap<Snowflake, Option<i64>>,
    /// Guilds whose current settings came solely from replaying a `version > 1` pending frame on rejoin.
    pub(super) pending_rejoin_unverified_guilds: BTreeSet<Snowflake>,
    /// Minimum pre-leave guild settings version to reject if delayed after rejoin.
    pub(super) rejoin_pre_leave_floor: BTreeMap<Snowflake, i64>,
    /// guild id (`None` = DMs) -> the user's notification settings.
    pub guild_settings: BTreeMap<Option<Snowflake>, UserGuildSettings>,
    /// Settings of the `@favorites` pseudo guild (`USER_GUILD_SETTINGS_UPDATE` with `guild_id: "@favorites"`),
    /// kept apart so they never overwrite the DM scope (`None` key).
    pub favorites_settings: Option<UserGuildSettings>,
    /// guild id -> custom emojis.
    pub emojis: BTreeMap<Snowflake, Vec<GuildEmoji>>,
    /// guild id -> stickers (guild payload `stickers`, GUILD_STICKERS_UPDATE).
    pub stickers: BTreeMap<Snowflake, Vec<GuildSticker>>,
    /// guild id -> (user, connection) -> voice channel id.
    pub(super) guild_voice: BTreeMap<Snowflake, BTreeMap<(Snowflake, String), (Snowflake, bool)>>,
    /// DM / group DM channel id -> (user, connection) -> `e2ee_capable`.
    pub(super) dm_voice: BTreeMap<Snowflake, BTreeMap<(Snowflake, String), bool>>,
    /// Guilds with the `VOICE_E2EE` feature (`computeChannelE2EEStatus` returns `none` without it).
    pub(super) voice_e2ee_guilds: BTreeSet<Snowflake>,
    /// guild id -> `online_count` from the guild payload.
    pub(super) guild_online_counts: BTreeMap<Snowflake, u64>,
    /// Lazy member lists (`GUILD_MEMBER_LIST_UPDATE`).
    pub member_lists: MemberLists,
    /// Bookmarked messages keyed by `message_id`.
    pub saved_messages: BTreeMap<Snowflake, SavedMessageEntry>,
    /// True after `GET /users/@me/saved-messages` completed for this session.
    pub saved_messages_loaded: bool,
}

/// `channelLayoutRank`: text-like channels, then voice, then the rest.
fn sidebar_rank(kind: ChannelKind) -> u8 {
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

impl ClientState {
    pub fn ready_generation(&self) -> u64 {
        self.ready_generation
    }

    pub fn is_unavailable_channel(&self, channel: Snowflake) -> bool {
        self.unavailable_channels.contains_key(&channel)
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn current_user_id(&self) -> Option<Snowflake> {
        self.current_user.as_ref().map(|u| u.id)
    }

    pub fn has_totp_authenticator(&self) -> bool {
        self.current_user_authenticator_types.contains(&0)
    }

    pub fn has_mfa_authenticator(&self) -> bool {
        !self.current_user_authenticator_types.is_empty() || self.current_user_mfa_enabled == Some(true)
    }

    pub fn set_totp_authenticator(&mut self, enabled: bool) {
        // UserAuthenticatorTypes.TOTP is 0 in the gateway user payload.
        self.current_user_authenticator_types.retain(|kind| *kind != 0);
        if enabled {
            self.current_user_authenticator_types.push(0);
        }
        self.current_user_mfa_enabled = Some(!self.current_user_authenticator_types.is_empty());
    }

    /// Re-reads the second-factor fields from a `GET /users/@me` payload, so the Account card
    /// follows the server after a security write whose outcome was never confirmed.
    pub fn sync_authenticator_types(&mut self, me: &serde_json::Value) {
        if let Some(types) = me.get("authenticator_types")
            && let Ok(types) = serde_json::from_value(types.clone())
        {
            self.current_user_authenticator_types = types;
            self.current_user_mfa_enabled = me
                .get("mfa_enabled")
                .and_then(serde_json::Value::as_bool)
                .or(Some(!self.current_user_authenticator_types.is_empty()));
        }
    }

    /// Apply one gateway dispatch at the current wall-clock time. Unknown
    /// events are ignored.
    pub fn apply(&mut self, dispatch: &Dispatch) -> Vec<StateChange> {
        self.apply_at(dispatch, now_ms())
    }

    /// [`Self::apply`] with an explicit clock (Unix ms), used for typing
    /// expiry. One arm per event; the reducers live in `handlers/`.
    pub fn apply_at(&mut self, dispatch: &Dispatch, now_ms: i64) -> Vec<StateChange> {
        let d = &dispatch.d;
        let mut out = Vec::new();
        let out_ref = &mut out;
        match dispatch.t.as_str() {
            // handlers/ready.rs, handlers/users.rs
            "READY" => self.apply_ready(d, out_ref),
            "USER_UPDATE" => self.apply_user_update(d, out_ref),
            // handlers/guilds.rs
            "GUILD_CREATE" | "GUILD_SYNC" => self.apply_guild_create(d, out_ref),
            "GUILD_UPDATE" => self.apply_guild_update(d, out_ref),
            "VOICE_STATE_UPDATE" => self.apply_voice_state_update(d, out_ref),
            "GUILD_DELETE" => self.apply_guild_delete(d, out_ref),
            "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => self.apply_role_upsert(d, out_ref),
            "GUILD_ROLE_UPDATE_BULK" => self.apply_role_bulk(d, out_ref),
            "GUILD_ROLE_DELETE" => self.apply_role_delete(d, out_ref),
            // handlers/emojis.rs
            "GUILD_EMOJIS_UPDATE" => self.apply_guild_emojis_update(d, out_ref),
            // handlers/stickers.rs
            "GUILD_STICKERS_UPDATE" => self.apply_guild_stickers_update(d, out_ref),
            // handlers/members.rs, handlers/member_list.rs
            "GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE" => self.apply_member_upsert(d, out_ref),
            "GUILD_MEMBER_REMOVE" => self.apply_member_remove(d, out_ref),
            "GUILD_MEMBER_LIST_UPDATE" => self.apply_member_list_update(d, out_ref),
            // handlers/channels.rs
            "CHANNEL_CREATE" | "THREAD_CREATE" => self.apply_channel_create(d, out_ref),
            "CHANNEL_UPDATE" | "THREAD_UPDATE" => {
                if dispatch.s != 0 && d.get("permission_overwrites").is_some()
                    && let Some(id) = d.get("id").and_then(|id| id.as_str()).and_then(Snowflake::parse)
                {
                    self.denied_channel_access.remove(&id);
                }
                self.apply_channel_update(d, out_ref);
            }
            "CHANNEL_UPDATE_BULK" => self.apply_channel_update_bulk(d, out_ref),
            "CHANNEL_DELETE" | "THREAD_DELETE" => self.apply_channel_delete(d, out_ref),
            "THREAD_LIST_SYNC" => self.apply_thread_list_sync(d, out_ref),
            "THREAD_MEMBER_UPDATE" => self.apply_thread_member_update(d, out_ref),
            "THREAD_MEMBERS_UPDATE" => self.apply_thread_members_update(d, out_ref),
            "CHANNEL_RECIPIENT_ADD" => self.apply_channel_recipient_add(d, out_ref),
            "CHANNEL_RECIPIENT_REMOVE" => self.apply_channel_recipient_remove(d, out_ref),
            "USER_PINNED_DMS_UPDATE" => {
                if let Ok(pins) = serde_json::from_value::<Vec<Snowflake>>(d.clone())
                    && self.pinned_dms != pins
                {
                    self.pinned_dms = pins;
                    out_ref.push(StateChange::PinnedDmsChanged);
                }
            }
            "PASSIVE_UPDATES" => self.apply_passive_updates(d, out_ref),
            // handlers/messages.rs
            "MESSAGE_CREATE" => self.apply_message_create(d, out_ref),
            "MESSAGE_UPDATE" => self.apply_message_update(d, out_ref),
            "MESSAGE_DELETE" => self.apply_message_delete(d, out_ref),
            "MESSAGE_DELETE_BULK" => self.apply_message_delete_bulk(d, out_ref),
            "SAVED_MESSAGE_CREATE" => self.apply_saved_message_create(d, out_ref),
            "SAVED_MESSAGE_DELETE" => self.apply_saved_message_delete(d, out_ref),
            // handlers/reactions.rs
            "MESSAGE_REACTION_ADD" => self.apply_reaction_add(d, out_ref),
            "MESSAGE_REACTION_ADD_MANY" => self.apply_reaction_add_many(d, out_ref),
            "MESSAGE_REACTION_REMOVE" => self.apply_reaction_remove(d, out_ref),
            "MESSAGE_REACTION_REMOVE_ALL" => self.apply_reaction_remove_all(d, out_ref),
            "MESSAGE_REACTION_REMOVE_EMOJI" => self.apply_reaction_remove_emoji(d, out_ref),
            // handlers/read_states.rs
            "MESSAGE_ACK" => self.apply_message_ack(d, out_ref),
            // handlers/typing.rs
            "TYPING_START" => self.apply_typing_start(d, now_ms, out_ref),
            // handlers/presence.rs
            "PRESENCE_UPDATE" => self.apply_presence_update(d, out_ref),
            "PRESENCE_UPDATE_BULK" => self.apply_presence_update_bulk(d, out_ref),
            // handlers/relationships.rs
            "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => self.apply_relationship_upsert(d, out_ref),
            "RELATIONSHIP_REMOVE" => self.apply_relationship_remove(d, out_ref),
            // handlers/notes.rs
            "USER_NOTE_UPDATE" => self.apply_user_note_update(d, out_ref),
            // handlers/calls.rs
            "CALL_CREATE" => self.apply_call_create(d, out_ref),
            "CALL_UPDATE" => self.apply_call_update(d, out_ref),
            "CALL_DELETE" => self.apply_call_delete(d, out_ref),
            // handlers/user_settings.rs
            "USER_SETTINGS_UPDATE" => self.apply_user_settings_update(d, out_ref),
            "USER_GUILD_SETTINGS_UPDATE" => self.apply_user_guild_settings_update(d, out_ref),
            "FAVORITE_MEME_CREATE" | "FAVORITE_MEME_UPDATE" => {
                if let Ok(meme) = serde_json::from_value::<FavoriteMeme>(d.clone())
                    && !meme.id.is_empty()
                {
                    if let Some(existing) = self.favorite_memes.iter_mut().find(|m| m.id == meme.id) {
                        *existing = meme;
                    } else {
                        self.favorite_memes.push(meme);
                    }
                }
            }
            "FAVORITE_MEME_DELETE" => {
                if let Some(id) = d.get("id").and_then(serde_json::Value::as_str) {
                    self.favorite_memes.retain(|m| m.id != id);
                }
            }
            other => tracing::debug!(event = other, "ignored dispatch"),
        }
        out
    }

    // ---- queries --------------------------------------------------------

    /// Guilds in folder order; guilds not in any folder first, by name
    /// (`GuildList.sortGuildArrayInPlace`).
    pub fn sorted_guilds(&self) -> Vec<&Guild> {
        let index = |id: Snowflake| self.guild_order.iter().position(|g| *g == id);
        let mut list: Vec<&Guild> = self.guilds.values().collect();
        list.sort_by(|a, b| match (index(a.id), index(b.id)) {
            (None, None) => a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)),
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(x), Some(y)) => x.cmp(&y),
        });
        list
    }

    /// Channel tree for a guild in sidebar order (`ChannelOrganization.ts`
    /// `organizeChannels`): channels without a category first, then each
    /// category (by position, id) with its children. Inside each group text
    /// channels (text, announcement, link, forum, media) come before voice
    /// channels, each sorted by (position, id) (`compareChannelOrdering`).
    /// Threads and channels the current user cannot view are omitted;
    /// categories with no visible children are hidden.
    pub fn channel_tree(&self, guild_id: Snowflake) -> Vec<ChannelTreeNode> {
        let mut visible: Vec<&Channel> = self
            .channels
            .values()
            .filter(|c| c.guild_id == Some(guild_id) && !c.kind.is_thread() && self.can_view_channel(c.id))
            .collect();
        visible.sort_by_key(|c| (sidebar_rank(c.kind), c.position, c.id));
        let category_ids: BTreeSet<Snowflake> = self
            .channels
            .values()
            .filter(|c| c.guild_id == Some(guild_id) && c.kind.is_category())
            .map(|c| c.id)
            .collect();
        let in_category = |c: &Channel| c.parent_id.is_some_and(|p| category_ids.contains(&p));
        let mut nodes: Vec<ChannelTreeNode> = visible
            .iter()
            .filter(|c| !c.kind.is_category() && !in_category(c))
            .map(|c| ChannelTreeNode { channel: (*c).clone(), children: Vec::new() })
            .collect();
        for category in visible.iter().filter(|c| c.kind.is_category()) {
            let children: Vec<Channel> = visible
                .iter()
                .filter(|c| !c.kind.is_category() && c.parent_id == Some(category.id))
                .map(|c| (*c).clone())
                .collect();
            // Categories with no visible children are hidden to members, but shown
            // to managers so newly created empty categories stay reachable.
            if !children.is_empty() || self.can_manage_channel(category.id) || self.can_manage_channel_permissions(category.id) {
                nodes.push(ChannelTreeNode { channel: (*category).clone(), children });
            }
        }
        nodes
    }

    /// Active (non-archived) threads belonging to `parent_id`, sorted by most recent activity
    /// (`last_message_id` desc, fallback `id` desc).
    pub fn threads_for_parent(&self, parent_id: Snowflake) -> Vec<&Channel> {
        let mut list: Vec<&Channel> = self
            .channels
            .values()
            .filter(|c| {
                c.kind.is_thread()
                    && c.parent_id == Some(parent_id)
                    && !c.thread_metadata.as_ref().is_some_and(|m| m.archived)
                    && self.can_view_channel(c.id)
            })
            .collect();
        list.sort_by(|a, b| {
            let ka = a.last_message_id.unwrap_or(a.id);
            let kb = b.last_message_id.unwrap_or(b.id);
            kb.cmp(&ka).then(b.id.cmp(&a.id))
        });
        list
    }

    /// Thread spawned from `message_id` inside `channel_id`, if present (`ChannelThreads.getThread`).
    pub fn thread_for_message(&self, message_id: Snowflake, channel_id: Snowflake) -> Option<&Channel> {
        let ch = self.channels.get(&message_id)?;
        if ch.kind.is_thread() && ch.parent_id == Some(channel_id) {
            Some(ch)
        } else {
            None
        }
    }

    /// Pinned private channels in server order, followed by newest activity first.
    pub fn dm_channels(&self) -> Vec<&Channel> {
        let mut list: Vec<&Channel> = self
            .channels
            .values()
            .filter(|c| c.guild_id.is_none() && c.kind.is_private())
            .collect();
        list.sort_by(|a, b| {
            let ka = a.last_message_id.unwrap_or(a.id);
            let kb = b.last_message_id.unwrap_or(b.id);
            let rank = |id| self.pinned_dms.iter().position(|&pinned| pinned == id).unwrap_or(usize::MAX);
            rank(a.id).cmp(&rank(b.id)).then_with(|| kb.cmp(&ka))
        });
        list
    }

    /// `ReadStateEntryStatusMachine.isUnread`: unread if the ack is older
    /// than the channel's newest message. Without an ack, the newest message
    /// must be newer than the ack floor (`ReadStateEntry.ackFloorTimestamp`):
    /// the guild's `joined_at`, else the channel's creation time.
    pub fn channel_unread(&self, channel_id: Snowflake) -> Unread {
        let Some(channel) = self.channels.get(&channel_id) else {
            return Unread::default();
        };
        if !channel.kind.has_messages() {
            return Unread::default();
        }
        let rs = self.read_states.get(&channel_id);
        let unread = match (channel.last_message_id, rs.and_then(|r| r.ack_message_id)) {
            (None, _) => false,
            (Some(last), Some(ack)) => ack < last,
            (Some(last), None) => {
                let floor = self.ack_floor_ms(channel);
                i64::try_from(last.timestamp_ms()).is_ok_and(|ts| ts > floor)
            }
        };
        Unread { unread, mention_count: rs.map_or(0, |r| r.mention_count) }
    }

    /// Where the "NEW" divider goes when an unread channel is opened: messages
    /// with a larger id are unread. The ack, else the ack floor as the
    /// smallest snowflake of that millisecond. `None` when nothing is unread.
    pub fn unread_anchor(&self, channel_id: Snowflake) -> Option<Snowflake> {
        if !self.channel_unread(channel_id).unread {
            return None;
        }
        let channel = self.channels.get(&channel_id)?;
        match self.read_states.get(&channel_id).and_then(|r| r.ack_message_id) {
            Some(ack) => Some(ack),
            None => {
                let floor = u64::try_from(self.ack_floor_ms(channel)).unwrap_or(0);
                // Messages in the floor's own millisecond are not newer.
                Some(Snowflake(Snowflake::from_unix_ms(floor.saturating_add(1)).0.saturating_sub(1)))
            }
        }
    }

    /// `ReadStateEntry.ackFloorTimestamp`: guild `joined_at`, else the
    /// channel's creation time, in Unix ms.
    fn ack_floor_ms(&self, channel: &Channel) -> i64 {
        let joined_at = channel
            .guild_id
            .and_then(|g| self.guilds.get(&g))
            .and_then(|g| g.joined_at.as_deref())
            .and_then(parse_timestamp_ms)
            .filter(|ms| *ms != 0);
        joined_at.unwrap_or_else(|| i64::try_from(channel.id.timestamp_ms()).unwrap_or(i64::MAX))
    }

    /// Any viewable channel unread; mentions summed.
    pub fn guild_unread(&self, guild_id: Snowflake) -> Unread {
        let mut total = Unread::default();
        for c in self.channels.values().filter(|c| c.guild_id == Some(guild_id)) {
            if !self.can_view_channel(c.id) {
                continue;
            }
            let u = self.channel_unread(c.id);
            total.unread |= u.unread;
            total.mention_count = total.mention_count.saturating_add(u.mention_count);
        }
        total
    }

    /// Current user's guild-level permissions (before channel overwrites);
    /// 0 when not signed in or the guild is unknown.
    pub fn guild_permissions(&self, guild_id: Snowflake) -> u64 {
        let Some(me) = self.current_user_id() else { return 0 };
        let Some(guild) = self.guilds.get(&guild_id) else { return 0 };
        let member = self.members.get(&guild_id).and_then(|m| m.get(&me));
        compute_permissions(guild, me, member, None)
    }

    /// Current user's permissions in a guild channel; 0 for DMs and unknown
    /// channels. Threads derive from their parent channel
    /// (`Permission.ts:117-140`, `thread_view_permissions`); a thread whose
    /// parent is unknown gets 0.
    pub fn channel_permissions(&self, channel_id: Snowflake) -> u64 {
        if self.has_denied_channel_access(channel_id) {
            return 0;
        }
        let Some(channel) = self.channels.get(&channel_id) else { return 0 };
        if channel.kind.is_thread() {
            return match channel.parent_id {
                Some(parent) if self.channels.get(&parent).is_some_and(|p| !p.kind.is_thread()) => {
                    thread_view_permissions(self.channel_permissions(parent))
                }
                _ => 0,
            };
        }
        let Some(me) = self.current_user_id() else { return 0 };
        let Some(guild) = channel.guild_id.and_then(|g| self.guilds.get(&g)) else { return 0 };
        let member = self.members.get(&guild.id).and_then(|m| m.get(&me));
        compute_permissions(guild, me, member, Some(channel))
    }

    pub fn has_denied_channel_access(&self, channel: Snowflake) -> bool {
        self.denied_channel_access.contains(&channel)
    }

    /// A confirmed REST access denial can arrive before a permission update.
    pub fn set_denied_channel_access(&mut self, channel: Snowflake, denied: bool) {
        if denied {
            self.denied_channel_access.insert(channel);
        } else {
            self.denied_channel_access.remove(&channel);
        }
    }

    /// Private channels are always viewable (they come from READY /
    /// CHANNEL_CREATE for this user only).
    pub fn can_view_channel(&self, channel_id: Snowflake) -> bool {
        match self.channels.get(&channel_id) {
            Some(c) if c.kind.is_private() => true,
            Some(_) => has(self.channel_permissions(channel_id), bits::VIEW_CHANNEL),
            None => false,
        }
    }

    /// `ChannelTextarea.tsx:23-33` at the current wall-clock time.
    pub fn can_send_messages(&self, channel_id: Snowflake) -> bool {
        self.can_send_messages_at(channel_id, now_ms())
    }

    pub fn blocked_dm_recipient(&self, channel_id: Snowflake) -> Option<Snowflake> {
        let channel = self.channels.get(&channel_id)?;
        if channel.kind != ChannelKind::Dm {
            return None;
        }
        channel.recipients.iter().map(|user| user.id)
            .find(|&id| Some(id) != self.current_user_id() && self.is_blocked(id))
    }

    /// `ChannelTextarea.tsx:23-33`: DMs with blocked recipients cannot send. Guild
    /// channels need VIEW_CHANNEL and SEND_MESSAGES and the current user
    /// must not be timed out (`GuildMembers.isUserTimedOut`, no owner or
    /// admin exemption in the UI). Slowmode is not checked.
    pub fn can_send_messages_at(&self, channel_id: Snowflake, now_ms: i64) -> bool {
        let Some(channel) = self.channels.get(&channel_id) else { return false };
        if channel.kind.is_private() {
            return self.blocked_dm_recipient(channel_id).is_none();
        }
        if !channel.kind.has_messages()
            || !has(self.channel_permissions(channel_id), bits::VIEW_CHANNEL | bits::SEND_MESSAGES)
        {
            return false;
        }
        let timed_out = channel
            .guild_id
            .zip(self.current_user_id())
            .and_then(|(g, me)| self.members.get(&g)?.get(&me))
            .is_some_and(|m| m.is_timed_out(now_ms));
        !timed_out
    }

    /// True when the current user is exempt from slowmode in `channel_id`
    /// (`SlowmodeIndicator.tsx`: private channels or BYPASS_SLOWMODE / MANAGE_CHANNELS / MANAGE_MESSAGES).
    pub fn is_slowmode_bypassed(&self, channel_id: Snowflake) -> bool {
        let Some(channel) = self.channels.get(&channel_id) else { return true };
        if channel.kind.is_private() {
            return true;
        }
        let perms = self.channel_permissions(channel_id);
        has(perms, bits::BYPASS_SLOWMODE)
            || has(perms, bits::MANAGE_CHANNELS)
            || has(perms, bits::MANAGE_MESSAGES)
    }

    /// Effective slowmode interval in seconds for `channel_id` (0 when none or bypassed).
    pub fn channel_slowmode_seconds(&self, channel_id: Snowflake) -> u32 {
        let Some(channel) = self.channels.get(&channel_id) else { return 0 };
        let secs = channel.rate_limit_per_user.unwrap_or(0);
        if secs == 0 || self.is_slowmode_bypassed(channel_id) {
            return 0;
        }
        secs
    }

    pub fn is_message_saved(&self, message_id: Snowflake) -> bool {
        self.saved_messages.contains_key(&message_id)
    }

    pub fn set_saved_messages(&mut self, entries: Vec<SavedMessageEntry>) {
        self.saved_messages.clear();
        for entry in entries {
            self.saved_messages.insert(entry.message_id, entry);
        }
        self.saved_messages_loaded = true;
    }

    pub fn apply_local_saved_message(&mut self, entry: SavedMessageEntry) {
        self.saved_messages.insert(entry.message_id, entry);
    }

    pub fn remove_local_saved_message(&mut self, message_id: Snowflake) -> Option<SavedMessageEntry> {
        self.saved_messages.remove(&message_id)
    }
}

/// Wall-clock Unix milliseconds.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
