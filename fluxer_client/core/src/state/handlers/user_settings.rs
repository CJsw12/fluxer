//! Account settings: READY `user_settings` / `user_guild_settings`,
//! USER_SETTINGS_UPDATE and USER_GUILD_SETTINGS_UPDATE (`UserSettings.ts`,
//! `UserGuildSettings.ts`). The raw JSON is kept (merged like TS
//! `{...existing, ...updates}`) and the essentials are typed from it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{id_value, parse, parse_list};
use crate::state::client::{ClientState, StateChange};
use crate::state::handlers::presence::CustomStatus;
use crate::state::ids::Snowflake;
use crate::state::model::{null_default, parse_timestamp_ms};

#[derive(Debug, Clone, PartialEq)]
pub(in crate::state) struct ChannelOverridesEcho {
    snapshot: serde_json::Map<String, Value>,
    sent_after_version: Option<i64>,
    through_version: Option<i64>,
}

impl ChannelOverridesEcho {
    fn matches(&self, snapshot: &serde_json::Map<String, Value>, version: Option<i64>) -> bool {
        version.is_none_or(|version| {
            self.sent_after_version.is_none_or(|floor| version > floor)
                && self.through_version.is_none_or(|cap| version <= cap)
        }) && channel_overrides_maps_equivalent(&self.snapshot, snapshot)
    }
}

/// `user_settings` essentials.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct UserSettings {
    /// The full settings object as last received/merged (`Null` before READY).
    pub raw: Value,
    /// Own status: online, idle, dnd, invisible.
    pub status: Option<String>,
    /// `dark`, `light`, `system`, ...
    pub theme: Option<String>,
    /// BCP 47 locale, e.g. `en-US`.
    pub locale: Option<String>,
    pub custom_status: Option<CustomStatus>,
}

impl UserSettings {
    pub fn animate_emoji(&self) -> Option<bool> {
        self.raw.get("animate_emoji").and_then(Value::as_bool)
    }

    /// `developer_mode` (Advanced -> Developer mode): unlocks Debug message and similar items.
    pub fn developer_mode(&self) -> bool {
        self.raw.get("developer_mode").and_then(Value::as_bool).unwrap_or(false)
    }

    /// `default_hide_muted_channels` (Advanced -> Chat): hides muted channels by default in newly joined communities.
    pub fn default_hide_muted_channels(&self) -> bool {
        self.raw.get("default_hide_muted_channels").and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn gif_auto_play(&self) -> Option<bool> {
        self.raw.get("gif_auto_play").and_then(Value::as_bool)
    }

    pub fn animate_stickers(&self) -> Option<u8> {
        self.raw.get("animate_stickers").and_then(Value::as_u64).filter(|value| *value <= 2).map(|value| value as u8)
    }

    /// `time_format` (`TimeFormatTypes`: 0 auto, 1 12-hour, 2 24-hour).
    pub fn time_format(&self) -> u8 {
        self.raw.get("time_format").and_then(Value::as_u64).filter(|value| *value <= 2).map_or(0, |value| value as u8)
    }

    /// `timestamp_format` (`TimestampFormatTypes`: 0 auto, 1 ISO 8601, 2 D/M/Y, 3 M/D/Y).
    pub fn timestamp_format(&self) -> u8 {
        self.raw.get("timestamp_format").and_then(Value::as_u64).filter(|value| *value <= 3).map_or(0, |value| value as u8)
    }

    /// `regional_format`: a locale code, `system`, or `None` for "same as language".
    pub fn regional_format(&self) -> Option<String> {
        self.raw.get("regional_format").and_then(Value::as_str).map(str::to_owned)
    }

    pub fn inline_attachment_media(&self) -> bool {
        self.raw.get("inline_attachment_media").and_then(Value::as_bool).unwrap_or(true)
    }

    /// Whether compact message display is enabled in `raw`.
    pub fn message_display_compact(&self) -> bool {
        self.raw
            .get("message_display_compact")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// Trusted external link domains configured by the user.
    pub fn trusted_domains(&self) -> Vec<String> {
        self.raw
            .get("trusted_domains")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Guild IDs where non-friend DMs from members are restricted.
    pub fn restricted_guilds(&self) -> Vec<Snowflake> {
        self.raw
            .get("restricted_guilds")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(id_value).collect())
            .unwrap_or_default()
    }

    /// Guild IDs where DMs from bots in that community are restricted.
    pub fn bot_restricted_guilds(&self) -> Vec<Snowflake> {
        self.raw
            .get("bot_restricted_guilds")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(id_value).collect())
            .unwrap_or_default()
    }

    fn from_raw(raw: Value) -> Self {
        let text = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            status: text("status"),
            theme: text("theme"),
            locale: text("locale"),
            custom_status: raw
                .get("custom_status")
                .filter(|v| !v.is_null())
                .and_then(|v| parse::<CustomStatus>(v, "custom_status")),
            raw,
        }
    }
}

/// `mute_config`: a timed mute ends at `end_time`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MuteConfig {
    #[serde(default)]
    pub selected_time_window: Option<i64>,
    #[serde(default)]
    pub end_time: Option<String>,
}

/// `ChannelOverride` (`UserGuildSettings.ts:20-31`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChannelOverride {
    #[serde(default)]
    pub channel_id: Option<Snowflake>,
    #[serde(default, deserialize_with = "null_default")]
    pub collapsed: bool,
    /// `MessageNotifications`; 3 = INHERIT.
    #[serde(default, deserialize_with = "optional_override_integer")]
    pub message_notifications: Option<i8>,
    #[serde(default, deserialize_with = "optional_override_integer")]
    pub unread_badges: Option<i8>,
    #[serde(default, deserialize_with = "optional_override_integer")]
    pub flags: Option<u32>,
    #[serde(default, deserialize_with = "null_default")]
    pub muted: bool,
    #[serde(default)]
    pub mute_config: Option<MuteConfig>,
}

// An invalid optional value must not discard the entire channel override.
fn optional_override_integer<'de, D: serde::Deserializer<'de>, T: TryFrom<i64>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Ok(Value::deserialize(deserializer)?.as_i64().and_then(|n| T::try_from(n).ok()))
}

/// `MessageNotifications` (`NotificationConstants.ts`).
pub mod message_notifications {
    pub const ALL_MESSAGES: i8 = 0;
    pub const ONLY_MENTIONS: i8 = 1;
    pub const NO_MESSAGES: i8 = 2;
    pub const INHERIT: i8 = 3;
}

/// One guild's (or the DM context's) notification settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct UserGuildSettings {
    pub raw: Value,
    pub muted: bool,
    pub mute_config: Option<MuteConfig>,
    /// `MessageNotifications`, default ALL_MESSAGES.
    pub message_notifications: i8,
    pub suppress_everyone: bool,
    pub suppress_roles: bool,
    pub hide_muted_channels: bool,
    pub channel_overrides: BTreeMap<Snowflake, ChannelOverride>,
}

impl UserGuildSettings {
    pub fn from_raw(raw: Value) -> Self {
        let flag = |key: &str| raw.get(key).and_then(Value::as_bool).unwrap_or(false);
        // `channel_overrides` is an array or a record keyed by channel id.
        let mut channel_overrides = BTreeMap::new();
        match raw.get("channel_overrides") {
            overrides @ Some(Value::Array(_)) => {
                for o in parse_list::<ChannelOverride>(overrides, "channel_overrides") {
                    if let Some(id) = o.channel_id {
                        channel_overrides.insert(id, o);
                    }
                }
            }
            Some(Value::Object(map)) => {
                for (key, value) in map {
                    let Some(mut o) = parse::<ChannelOverride>(value, "channel_override") else { continue };
                    let Some(id) = o.channel_id.or_else(|| Snowflake::parse(key)) else { continue };
                    o.channel_id = Some(id);
                    channel_overrides.insert(id, o);
                }
            }
            _ => {}
        }
        Self {
            muted: flag("muted"),
            mute_config: raw
                .get("mute_config")
                .filter(|v| !v.is_null())
                .and_then(|v| parse::<MuteConfig>(v, "mute_config")),
            message_notifications: raw
                .get("message_notifications")
                .and_then(Value::as_i64)
                .and_then(|n| i8::try_from(n).ok())
                .unwrap_or(message_notifications::ALL_MESSAGES),
            suppress_everyone: flag("suppress_everyone"),
            suppress_roles: flag("suppress_roles"),
            hide_muted_channels: flag("hide_muted_channels"),
            channel_overrides,
            raw,
        }
    }
}

/// Muted and not past `mute_config.end_time` (TS clears expired mutes on a
/// timer). An unparsable end time counts as muted.
fn mute_active(muted: bool, config: Option<&MuteConfig>, now_ms: i64) -> bool {
    let end = config.and_then(|c| c.end_time.as_deref()).map(parse_timestamp_ms);
    muted && !matches!(end, Some(Some(end_ms)) if end_ms <= now_ms)
}

/// `{...base, ...patch}` on JSON objects; a non-object base is replaced.
fn merge_object(base: &Value, patch: &Value) -> Value {
    match (base, patch) {
        (Value::Object(base), Value::Object(patch)) => {
            let mut merged = base.clone();
            for (k, v) in patch {
                merged.insert(k.clone(), v.clone());
            }
            Value::Object(merged)
        }
        _ => patch.clone(),
    }
}

/// Which settings scope an entry addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsScope {
    /// Null / missing / `@me`: DMs and group DMs.
    Dm,
    Guild(Snowflake),
    /// `@favorites` pseudo guild (official `AppConstants.FAVORITES_GUILD_ID`).
    Favorites,
    /// Any other non-snowflake id: ignored so it cannot overwrite the DM scope.
    Ignored,
}

fn settings_scope(value: &Value) -> SettingsScope {
    match value.get("guild_id") {
        None | Some(Value::Null) => SettingsScope::Dm,
        Some(Value::String(id)) if id == "@me" => SettingsScope::Dm,
        Some(Value::String(id)) if id == "@favorites" => SettingsScope::Favorites,
        Some(id) => id_value(id).map_or(SettingsScope::Ignored, SettingsScope::Guild),
    }
}

impl ClientState {
    pub(in crate::state) fn load_ready_user_settings(&mut self, d: &Value) {
        let raw = d.get("user_settings").cloned().unwrap_or(Value::Null);
        self.trusted_domains_rev = self.trusted_domains_rev.wrapping_add(1);
        self.pending_trusted_domains_echo = None;
        self.superseded_trusted_domains.clear();
        self.trusted_domains_optimistic = false;
        self.pending_synced_preferences_echo = None;
        self.prior_synced_preferences_before_echo = None;
        self.superseded_synced_preferences.clear();
        self.default_hide_muted_rev = self.default_hide_muted_rev.wrapping_add(1);
        self.default_hide_muted_expected_echoes.clear();
        self.default_hide_muted_prior_before_echo = None;
        self.default_hide_muted_optimistic = false;
        self.default_hide_muted_superseded.clear();
        self.user_settings_gateway_raw = raw.as_object().cloned().unwrap_or_default();
        self.set_user_settings(raw);
        self.default_hide_muted_confirmed = self.user_settings.default_hide_muted_channels();
    }

    pub(in crate::state) fn load_ready_guild_settings(&mut self, d: &Value) {
        self.guild_settings.clear();
        self.favorites_settings = None;
        self.guild_hide_muted_confirmed.clear();
        self.guild_hide_muted_expected_echoes.clear();
        self.guild_hide_muted_prior_before_echo.clear();
        self.guild_hide_muted_optimistic.clear();
        self.guild_hide_muted_superseded.clear();
        self.guild_settings_confirmed.clear();
        self.guild_settings_optimistic.clear();
        self.guild_settings_superseded.clear();
        self.channel_overrides_confirmed.clear();
        self.channel_overrides_version.clear();
        self.channel_overrides_pending_vless_echoes.clear();
        self.channel_overrides_deferred_suppressed_gw.clear();
        self.guild_settings_version.clear();
        self.channel_overrides_gw_rev.clear();
        self.channel_overrides_versionless_gw_rev.clear();
        self.guild_hide_muted_versionless_gw_rev.clear();
        self.guild_hide_muted_gw_rev_by_version.clear();
        self.guild_field_gw_rev.clear();
        self.guild_field_versionless_gw_rev.clear();
        self.channel_override_gw_rev.clear();
        self.channel_override_field_gw_rev.clear();
        self.pending_guild_settings.clear();
        self.deleted_guild_settings_version.clear();
        self.guild_settings_gateway_raw.clear();
        self.guild_settings_gateway_version.clear();
        self.pending_rejoin_unverified_guilds.clear();
        self.rejoin_pre_leave_floor.clear();
        self.guild_hide_muted_rejected_version.clear();
        self.guild_own_non_hide_versions.clear();
        self.guild_in_flight_non_hide_writes.clear();
        self.guild_deferred_same_hide_gw_versions.clear();
        self.guild_http_observed_snapshots.clear();
        for item in d.get("user_guild_settings").and_then(Value::as_array).into_iter().flatten() {
            let settings = UserGuildSettings::from_raw(item.clone());
            let ver = item.get("version").and_then(Value::as_i64);
            match settings_scope(item) {
                SettingsScope::Dm => {
                    self.guild_settings_gateway_raw.insert(None, settings.raw.clone());
                    if let Some(obj) = settings.raw.as_object() {
                        let mut confirmed = obj.clone();
                        confirmed.remove("guild_id");
                        confirmed.remove("hide_muted_channels");
                        self.guild_settings_confirmed.insert(None, confirmed);
                    }
                    if let Some(v) = ver {
                        self.channel_overrides_version.insert(None, v);
                        self.guild_settings_version.insert(None, v);
                        self.guild_settings_gateway_version.insert(None, v);
                    }
                    self.channel_overrides_confirmed.insert(None, settings.clone());
                    self.guild_settings.insert(None, settings);
                }
                SettingsScope::Guild(id) => {
                    self.guild_hide_muted_confirmed.insert(id, settings.hide_muted_channels);
                    self.guild_settings_gateway_raw.insert(Some(id), settings.raw.clone());
                    if let Some(obj) = settings.raw.as_object() {
                        let mut confirmed = obj.clone();
                        confirmed.remove("guild_id");
                        confirmed.remove("hide_muted_channels");
                        self.guild_settings_confirmed.insert(Some(id), confirmed);
                    }
                    if let Some(v) = ver {
                        self.channel_overrides_version.insert(Some(id), v);
                        self.guild_settings_version.insert(Some(id), v);
                        self.guild_settings_gateway_version.insert(Some(id), v);
                    }
                    self.channel_overrides_confirmed.insert(Some(id), settings.clone());
                    self.guild_settings.insert(Some(id), settings);
                }
                SettingsScope::Favorites => self.favorites_settings = Some(settings),
                SettingsScope::Ignored => {}
            }
        }
    }

    /// Last server-confirmed `default_hide_muted_channels` value.
    pub fn default_hide_muted_confirmed(&self) -> bool {
        self.default_hide_muted_confirmed
    }

    /// True while `user_settings.default_hide_muted_channels` holds an unconfirmed optimistic edit.
    pub fn is_default_hide_muted_optimistic(&self) -> bool {
        self.default_hide_muted_optimistic
    }

    /// Last server-confirmed `hide_muted_channels` value for `guild_id`.
    pub fn guild_confirmed_hides_muted_channels(&self, guild_id: Snowflake) -> bool {
        self.guild_hide_muted_confirmed
            .get(&guild_id)
            .copied()
            .unwrap_or_else(|| self.guild_hides_muted_channels(guild_id))
    }

    /// Last server-confirmed value for a top-level guild settings field (`hide_muted_channels` excluded).
    pub fn guild_confirmed_field(&self, guild_id: Snowflake, key: &str) -> Option<Value> {
        self.guild_settings_confirmed.get(&Some(guild_id)).and_then(|m| m.get(key)).cloned()
    }

    /// Records server-confirmed non-hide guild/DM settings fields (from HTTP 200) without clobbering Gateway values for other keys.
    pub fn confirm_guild_settings_fields(&mut self, guild_id: Option<Snowflake>, fields: &serde_json::Map<String, Value>) {
        let entry = self.guild_settings_confirmed.entry(guild_id).or_default();
        for (k, v) in fields {
            if k != "guild_id" && k != "hide_muted_channels" {
                entry.insert(k.clone(), v.clone());
            }
        }
    }

    /// Applies local optimistic/rollback or confirmed non-hide guild/DM settings fields to display `guild_settings`
    /// without altering `guild_settings_confirmed`.
    pub fn apply_local_guild_settings_fields(&mut self, guild_id: Option<Snowflake>, fields: &serde_json::Map<String, Value>) {
        let mut patch_map = fields.clone();
        patch_map.insert("guild_id".to_owned(), guild_id.map_or(Value::Null, |g| Value::String(g.to_string())));
        let patch = Value::Object(patch_map);
        let merged = match self.guild_settings.get(&guild_id) {
            Some(existing) => merge_object(&existing.raw, &patch),
            None => patch,
        };
        self.guild_settings.insert(guild_id, UserGuildSettings::from_raw(merged));
    }

    /// Applies optimistic top-level non-hide guild settings edits to display `guild_settings`,
    /// recording superseded optimistic values so delayed Gateway echoes from an earlier toggle
    /// do not clobber a newer pending edit.
    pub fn apply_optimistic_guild_settings_fields(&mut self, guild_id: Snowflake, fields: &serde_json::Map<String, Value>) {
        for (k, v) in fields {
            if k == "guild_id" || k == "hide_muted_channels" {
                continue;
            }
            if self.guild_settings_optimistic.contains(&(guild_id, k.clone()))
                && let Some(prev) = self
                    .guild_settings
                    .get(&Some(guild_id))
                    .and_then(|s| s.raw.get(k))
                    .cloned()
                && &prev != v
            {
                let list = self.guild_settings_superseded.entry((guild_id, k.clone())).or_default();
                if list.len() >= 8 {
                    list.remove(0);
                }
                list.push(prev);
            }
            self.guild_settings_optimistic.insert((guild_id, k.clone()));
        }
        self.apply_local_guild_settings_fields(Some(guild_id), fields);
    }

    /// Marks or clears `keys` in `guild_settings_optimistic` so same-version Gateway echoes
    /// or unrelated full-row updates do not revert in-flight optimistic UI edits.
    pub fn set_guild_settings_fields_optimistic(
        &mut self,
        guild_id: Snowflake,
        keys: impl IntoIterator<Item = String>,
        optimistic: bool,
    ) {
        for key in keys {
            if optimistic {
                self.guild_settings_optimistic.insert((guild_id, key));
            } else {
                self.guild_settings_optimistic.remove(&(guild_id, key.clone()));
                self.guild_settings_superseded.remove(&(guild_id, key));
            }
        }
    }

    /// Last server-confirmed `channel_overrides` JSON value (`{}` when absent).
    pub fn confirmed_channel_overrides_raw(&self, guild_id: Option<Snowflake>) -> Value {
        self.channel_overrides_confirmed
            .get(&guild_id)
            .and_then(|s| s.raw.get("channel_overrides"))
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()))
    }

    /// Applies local optimistic/rollback `channel_overrides` to display `guild_settings`
    /// without altering `channel_overrides_confirmed` or Gateway revision counters.
    pub fn apply_local_channel_overrides(&mut self, guild_id: Option<Snowflake>, overrides: Value) {
        let patch = serde_json::json!({
            "guild_id": guild_id.map(|g| g.to_string()),
            "channel_overrides": overrides,
        });
        let merged = match self.guild_settings.get(&guild_id) {
            Some(existing) => merge_object(&existing.raw, &patch),
            None => patch,
        };
        self.guild_settings.insert(guild_id, UserGuildSettings::from_raw(merged));
    }

    /// Records the highest observed server `UserGuildSettingsResponse.version` for `guild_id`.
    pub fn record_guild_settings_version(&mut self, guild_id: Option<Snowflake>, version: i64) {
        let entry = self.guild_settings_version.entry(guild_id).or_insert(version);
        if version > *entry {
            *entry = version;
        }
        let known_ver = *entry;
        if let Some(q) = self.guild_http_observed_snapshots.get_mut(&guild_id) {
            q.retain(|(v, _)| *v >= known_ver);
            if q.is_empty() {
                self.guild_http_observed_snapshots.remove(&guild_id);
            }
        }
        if let Some(id) = guild_id
            && self.active_bulk_hide_ops == 0
            && let Some(s) = self.guild_own_non_hide_versions.get_mut(&id)
        {
            s.retain(|&(rv, _)| rv >= known_ver);
            if s.is_empty() {
                self.guild_own_non_hide_versions.remove(&id);
            }
        }
    }

    /// Marks the start of a bulk `default_hide_muted_channels` fan-out so superseded
    /// `guild_own_non_hide_versions` are retained until the bulk operation finishes.
    pub fn begin_bulk_hide_watch(&mut self) {
        self.active_bulk_hide_ops += 1;
    }

    /// Marks a bulk `default_hide_muted_channels` fan-out finished and prunes superseded
    /// `guild_own_non_hide_versions` once no bulk operation remains active.
    pub fn end_bulk_hide_watch(&mut self) {
        self.active_bulk_hide_ops = self.active_bulk_hide_ops.saturating_sub(1);
        if self.active_bulk_hide_ops == 0 {
            self.prune_superseded_own_non_hide_versions();
        }
    }

    fn prune_superseded_own_non_hide_versions(&mut self) {
        let versions = &self.guild_settings_version;
        self.guild_own_non_hide_versions.retain(|id, s| {
            if let Some(&kv) = versions.get(&Some(*id)) {
                s.retain(|&(rv, _)| rv >= kv);
            }
            !s.is_empty()
        });
    }

    /// Records the highest observed server `channel_overrides_version` and `guild_settings_version` for `guild_id`.
    pub fn record_channel_overrides_version(&mut self, guild_id: Option<Snowflake>, version: i64) {
        let entry = self.channel_overrides_version.entry(guild_id).or_insert(version);
        if version > *entry {
            *entry = version;
        }
        self.record_guild_settings_version(guild_id, version);
    }

    /// Records the expected Gateway echo using the last known row version at send time.
    pub fn record_http_channel_overrides_echo(
        &mut self,
        guild_id: Option<Snowflake>,
        version: Option<i64>,
        sent_after_version: Option<i64>,
    ) {
        if let Some(ver) = version
            && self
                .channel_overrides_deferred_suppressed_gw
                .get(&guild_id)
                .is_some_and(|&(dv, _)| ver > dv)
        {
            self.channel_overrides_deferred_suppressed_gw.remove(&guild_id);
        }
        if version.is_some() && !self.channel_overrides_pending_vless_echoes.contains_key(&guild_id) {
            return;
        }
        let q = self.channel_overrides_pending_vless_echoes.entry(guild_id).or_default();
        if let Some(ver) = version {
            let prior_cap = ver.saturating_sub(1);
            for entry in q.iter_mut() {
                if entry.through_version.is_none() {
                    entry.through_version = Some(prior_cap);
                }
            }
        }
        let entry = ChannelOverridesEcho {
            snapshot: extract_channel_overrides_map(
                self.channel_overrides_confirmed.get(&guild_id).map(|s| &s.raw),
            ),
            sent_after_version: match version {
                Some(ver) => ver.checked_sub(1),
                None => sent_after_version,
            },
            through_version: version,
        };
        if q.back() != Some(&entry) {
            q.push_back(entry);
        }
    }

    fn defer_channel_overrides_snapshot(
        &mut self,
        guild_id: Option<Snowflake>,
        version: i64,
        overrides: &Value,
    ) {
        self.record_channel_overrides_version(guild_id, version);
        let deferred = self.channel_overrides_deferred_suppressed_gw.entry(guild_id);
        if let std::collections::btree_map::Entry::Occupied(ref entry) = deferred
            && entry.get().0 > version
        {
            return;
        }
        let snapshot = if overrides.is_null() {
            Value::Object(serde_json::Map::new())
        } else {
            overrides.clone()
        };
        deferred.insert_entry((version, snapshot));
    }

    fn consume_pending_vless_channel_overrides_echo(
        &mut self,
        guild_id: Option<Snowflake>,
        next_map: &serde_json::Map<String, Value>,
        incoming_version: Option<i64>,
        incoming_co_raw: &Value,
    ) -> bool {
        let Some(q) = self.channel_overrides_pending_vless_echoes.get_mut(&guild_id) else {
            return false;
        };
        if q.is_empty() {
            self.channel_overrides_pending_vless_echoes.remove(&guild_id);
            self.channel_overrides_deferred_suppressed_gw.remove(&guild_id);
            return false;
        }
        if let (Some(in_ver), Some(tail_cap)) = (incoming_version, q.back().and_then(|entry| entry.through_version))
            && in_ver > tail_cap
        {
            self.channel_overrides_pending_vless_echoes.remove(&guild_id);
            self.channel_overrides_deferred_suppressed_gw.remove(&guild_id);
            return false;
        }
        if let Some(pos) = q
            .iter()
            .position(|entry| entry.matches(next_map, incoming_version))
        {
            if pos + 1 < q.len() {
                q.drain(..=pos);
                if let Some(in_ver) = incoming_version {
                    self.defer_channel_overrides_snapshot(guild_id, in_ver, incoming_co_raw);
                }
                true
            } else {
                self.channel_overrides_pending_vless_echoes.remove(&guild_id);
                self.channel_overrides_deferred_suppressed_gw.remove(&guild_id);
                false
            }
        } else if matches!((incoming_version, q.back().and_then(|entry| entry.sent_after_version)), (Some(version), Some(floor)) if version <= floor) {
            true
        } else {
            let prev_gw = extract_channel_overrides_map(self.guild_settings_gateway_raw.get(&guild_id));
            if channel_overrides_maps_equivalent(&prev_gw, next_map) {
                if let Some(in_ver) = incoming_version {
                    self.defer_channel_overrides_snapshot(guild_id, in_ver, incoming_co_raw);
                }
                true
            } else {
                self.channel_overrides_pending_vless_echoes.remove(&guild_id);
                self.channel_overrides_deferred_suppressed_gw.remove(&guild_id);
                false
            }
        }
    }

    fn bump_guild_hide_muted_gw_rev(&mut self, guild_id: Snowflake, version: Option<i64>) {
        let gw_rev = self.guild_hide_muted_gw_rev.entry(guild_id).or_insert(0);
        *gw_rev = gw_rev.wrapping_add(1);
        let seq = *gw_rev;
        if let Some(ver) = version {
            let frontier = self.guild_hide_muted_gw_rev_by_version.entry(guild_id).or_default();
            frontier.retain(|&v, _| v > ver);
            frontier.insert(ver, seq);
        } else {
            let vless = self.guild_hide_muted_versionless_gw_rev.entry(guild_id).or_insert(0);
            *vless = vless.wrapping_add(1);
        }
    }

    /// Returns whether Gateway `hide_muted_channels` changed at version `>= base_version` (or versionlessly)
    /// after `(base_gw_rev, base_vless_gw_rev)` was captured.
    pub fn guild_hide_muted_gw_changed_since(
        &self,
        guild_id: Snowflake,
        base_gw_rev: u64,
        base_vless_gw_rev: u64,
        base_version: Option<i64>,
    ) -> bool {
        let cur_vless = self.guild_hide_muted_versionless_gw_rev.get(&guild_id).copied().unwrap_or(0);
        if cur_vless != base_vless_gw_rev {
            return true;
        }
        let cur_gw_rev = self.guild_hide_muted_gw_rev.get(&guild_id).copied().unwrap_or(0);
        if cur_gw_rev == base_gw_rev {
            return false;
        }
        let Some(base_ver) = base_version else {
            return true;
        };
        self.guild_hide_muted_gw_rev_by_version.get(&guild_id).is_some_and(|frontier| {
            frontier.range(base_ver..).any(|(_, &seq)| {
                let d = seq.wrapping_sub(base_gw_rev);
                d > 0 && d < (u64::MAX / 2)
            })
        })
    }

    /// Tracks an in-flight non-hide guild settings or channel override HTTP write.
    pub fn begin_non_hide_guild_write(&mut self, guild_id: Snowflake) {
        *self.guild_in_flight_non_hide_writes.entry(guild_id).or_insert(0) += 1;
    }

    /// Removes `(version, matching snapshot)` from deferred same-hide Gateway echoes if present, returning whether it matched.
    pub fn claim_deferred_same_hide_gw_version(
        &mut self,
        guild_id: Snowflake,
        version: i64,
        http_snapshot: Option<&Value>,
    ) -> bool {
        let Some(snap) = http_snapshot else {
            return false;
        };
        let found = self.guild_deferred_same_hide_gw_versions.get_mut(&guild_id).is_some_and(|q| {
            if let Some(pos) = q
                .iter()
                .position(|(v, gw)| *v == version && deferred_gw_matches_http_snapshot(gw, snap))
            {
                q.remove(pos);
                true
            } else {
                false
            }
        });
        if self
            .guild_deferred_same_hide_gw_versions
            .get(&guild_id)
            .is_some_and(VecDeque::is_empty)
        {
            self.guild_deferred_same_hide_gw_versions.remove(&guild_id);
        }
        found
    }

    /// Marks an in-flight non-hide guild write finished and flushes any unclaimed deferred same-hide
    /// Gateway frames by bumping `guild_hide_muted_gw_rev`.
    pub fn end_non_hide_guild_write(&mut self, guild_id: Snowflake) {
        let should_remove = if let Some(count) = self.guild_in_flight_non_hide_writes.get_mut(&guild_id) {
            if *count <= 1 {
                true
            } else {
                *count -= 1;
                false
            }
        } else {
            false
        };
        if should_remove {
            self.guild_in_flight_non_hide_writes.remove(&guild_id);
            if let Some(deferred) = self.guild_deferred_same_hide_gw_versions.remove(&guild_id)
                && !deferred.is_empty()
            {
                let max_ver = deferred.iter().map(|(v, _)| *v).max();
                self.bump_guild_hide_muted_gw_rev(guild_id, max_ver);
            }
        }
    }

    fn record_http_guild_settings_snapshot(&mut self, guild_id: Option<Snowflake>, version: i64, snapshot: &Value) {
        if self.guild_settings_version.get(&guild_id).copied().is_some_and(|kv| version < kv)
            || self.guild_settings_gateway_version.get(&guild_id).copied().is_some_and(|gv| version < gv)
        {
            return;
        }
        let q = self.guild_http_observed_snapshots.entry(guild_id).or_default();
        q.retain(|(v, _)| *v >= version);
        let entry = (version, snapshot.clone());
        if !q.contains(&entry) {
            if q.len() >= 8 {
                q.pop_front();
            }
            q.push_back(entry);
        }
    }

    /// Records an HTTP 200 `(version, hide_muted_channels)` pair rejected due to a newer
    /// Gateway write, so a delayed Gateway echo of that same rejected version and value stays ignored.
    pub fn record_rejected_guild_hide_muted_version(&mut self, guild_id: Snowflake, version: i64, value: bool) {
        self.guild_hide_muted_rejected_version
            .entry(guild_id)
            .or_default()
            .insert((version, value));
    }

    /// Synchronizes sibling slices (`channel_overrides`, `hide_muted_channels`, top-level confirmed fields)
    /// when an HTTP 200 `UserGuildSettingsResponse` advances `guild_settings_version` for `guild_id`.
    /// Returns `true` if any non-in-flight local display field in `guild_settings` changed.
    #[expect(clippy::too_many_arguments, reason = "explicit flags avoid redundant echoes or clobbering active edits")]
    pub fn sync_sibling_guild_settings_from_http(
        &mut self,
        guild_id: Option<Snowflake>,
        updated: &Value,
        version: i64,
        sync_channel_overrides: bool,
        apply_channel_overrides_to_ui: bool,
        sync_hide_muted: bool,
        sync_other_fields: bool,
        skip_other_keys: &BTreeSet<String>,
        in_flight_other_keys: &BTreeSet<String>,
        already_claimed_deferred: bool,
    ) -> bool {
        let mut changed = false;
        if let Some(id) = guild_id {
            self.pending_rejoin_unverified_guilds.remove(&id);
        }
        self.record_http_guild_settings_snapshot(guild_id, version, updated);
        self.record_guild_settings_version(guild_id, version);
        if updated.get("channel_overrides").is_some() {
            self.record_channel_overrides_version(guild_id, version);
        }
        if sync_channel_overrides && let Some(co) = updated.get("channel_overrides") {
            let co_val = if co.is_null() {
                Value::Object(serde_json::Map::new())
            } else {
                co.clone()
            };
            self.confirm_channel_overrides(guild_id, co_val.clone(), Some(version));
            if apply_channel_overrides_to_ui {
                let prev_co = self
                    .guild_settings
                    .get(&guild_id)
                    .and_then(|s| s.raw.get("channel_overrides"))
                    .cloned();
                self.apply_local_channel_overrides(guild_id, co_val);
                let next_co = self
                    .guild_settings
                    .get(&guild_id)
                    .and_then(|s| s.raw.get("channel_overrides"));
                if next_co != prev_co.as_ref() {
                    changed = true;
                }
            }
        }
        if sync_hide_muted
            && let Some(id) = guild_id
            && let Some(h) = updated.get("hide_muted_channels").and_then(Value::as_bool)
        {
            let confirmed_hide_changed = self.guild_confirmed_hides_muted_channels(id) != h;
            let display_hide_changed = self.guild_hides_muted_channels(id) != h;
            if confirmed_hide_changed {
                self.bump_guild_hide_muted_gw_rev(id, Some(version));
            }
            if !already_claimed_deferred && !self.is_guild_hide_muted_optimistic(id) {
                self.guild_own_non_hide_versions
                    .entry(id)
                    .or_default()
                    .insert((version, h));
            }
            if self.is_guild_hide_muted_optimistic(id) {
                self.record_superseded_confirmed_guild_hide_muted_with_version(id, h, Some(version));
            } else if confirmed_hide_changed || display_hide_changed {
                self.apply_confirmed_guild_hide_muted_with_version(id, h, false, Some(version));
                changed = true;
            }
        }
        if sync_other_fields
            && let Some(obj) = updated.as_object()
        {
            let mut other = serde_json::Map::new();
            let mut apply_other = serde_json::Map::new();
            for (k, v) in obj {
                if k != "guild_id"
                    && k != "hide_muted_channels"
                    && k != "channel_overrides"
                    && k != "version"
                    && !skip_other_keys.contains(k)
                {
                    other.insert(k.clone(), v.clone());
                    if !in_flight_other_keys.contains(k)
                        && self.guild_settings.get(&guild_id).and_then(|s| s.raw.get(k)) != Some(v)
                    {
                        apply_other.insert(k.clone(), v.clone());
                    }
                }
            }
            if !other.is_empty() {
                self.confirm_guild_settings_fields(guild_id, &other);
            }
            if !apply_other.is_empty() {
                self.apply_local_guild_settings_fields(guild_id, &apply_other);
                changed = true;
            }
        }
        changed
    }

    /// Records the full server-confirmed `channel_overrides` snapshot for `guild_id`.
    pub fn confirm_channel_overrides(&mut self, guild_id: Option<Snowflake>, overrides: Value, version: Option<i64>) {
        self.confirm_channel_overrides_inner(guild_id, overrides, version, true, true);
    }

    fn confirm_channel_overrides_inner(
        &mut self,
        guild_id: Option<Snowflake>,
        overrides: Value,
        version: Option<i64>,
        from_http: bool,
        track_vless_echo: bool,
    ) {
        if from_http && let Some(id) = guild_id {
            self.pending_rejoin_unverified_guilds.remove(&id);
        }
        if let Some(ver) = version {
            if self.channel_overrides_version.get(&guild_id).is_some_and(|&kv| ver < kv) {
                return;
            }
            self.channel_overrides_version.insert(guild_id, ver);
            self.record_guild_settings_version(guild_id, ver);
        }
        self.channel_overrides_confirmed.insert(
            guild_id,
            UserGuildSettings::from_raw(serde_json::json!({
                "guild_id": guild_id.map(|g| g.to_string()),
                "channel_overrides": overrides,
            })),
        );
        if from_http && track_vless_echo && version.is_some() {
            self.record_http_channel_overrides_echo(guild_id, version, None);
        }
    }

    /// Merges confirmed field values (or removes keys on `None`) for a single `channel_id`
    /// into `channel_overrides_confirmed`, preserving sibling fields concurrently updated by Gateway.
    pub fn confirm_channel_override_fields(
        &mut self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        fields: &BTreeMap<String, Option<Value>>,
    ) {
        let mut map = extract_channel_overrides_map(self.channel_overrides_confirmed.get(&guild_id).map(|s| &s.raw));
        let key = channel_id.to_string();
        let mut obj = map
            .get(&key)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, v) in fields {
            match v {
                Some(val) => {
                    obj.insert(k.clone(), val.clone());
                }
                None => {
                    obj.remove(k);
                }
            }
        }
        map.insert(key, Value::Object(obj));
        self.confirm_channel_overrides_inner(guild_id, Value::Object(map), None, true, false);
    }

    /// Updates only the specified channel entries in `channel_overrides_confirmed`,
    /// preserving untouched sibling channels confirmed concurrently via Gateway.
    pub fn confirm_channel_override_entries(
        &mut self,
        guild_id: Option<Snowflake>,
        entries: &BTreeMap<Snowflake, Option<Value>>,
    ) {
        let mut map = extract_channel_overrides_map(self.channel_overrides_confirmed.get(&guild_id).map(|s| &s.raw));
        for (channel_id, value) in entries {
            let key = channel_id.to_string();
            match value {
                Some(entry) => {
                    map.insert(key, entry.clone());
                }
                None => {
                    map.remove(&key);
                }
            }
        }
        self.confirm_channel_overrides_inner(guild_id, Value::Object(map), None, true, false);
    }

    /// True while `guild_id`'s local `hide_muted_channels` reflects an unconfirmed optimistic edit.
    pub fn is_guild_hide_muted_optimistic(&self, guild_id: Snowflake) -> bool {
        self.guild_hide_muted_optimistic.contains(&guild_id)
    }

    /// Resynchronizes local optimistic `default_hide_muted_channels` back to the last
    /// server-confirmed value without altering Gateway echo expectations. Returns `true`
    /// if local state changed.
    pub fn reconcile_default_hide_muted_to_confirmed(&mut self) -> bool {
        let confirmed = self.default_hide_muted_confirmed;
        let was_optimistic = std::mem::take(&mut self.default_hide_muted_optimistic);
        self.default_hide_muted_superseded.clear();
        let raw_differs = self.user_settings.default_hide_muted_channels() != confirmed;
        if !was_optimistic && !raw_differs {
            return false;
        }
        if raw_differs {
            self.default_hide_muted_rev = self.default_hide_muted_rev.wrapping_add(1);
        }
        let patch = serde_json::json!({ "default_hide_muted_channels": confirmed });
        let merged = merge_object(&self.user_settings.raw, &patch);
        self.set_user_settings(merged);
        true
    }

    /// Applies a local optimistic `PATCH /users/@me/settings` payload (or its rollback
    /// when `optimistic == false`) without discarding suppressed `trusted_domains`
    /// Gateway echo filters.
    pub fn apply_optimistic_user_settings(&mut self, patch: &Value, optimistic: bool) {
        if !patch.is_object() {
            return;
        }
        if let Some(next_domains) = patch.get("trusted_domains") {
            if optimistic {
                if let Some(prev_raw) = self.user_settings.raw.get("trusted_domains").cloned()
                    && &prev_raw != next_domains
                    && !self.superseded_trusted_domains.contains(&prev_raw)
                {
                    self.superseded_trusted_domains.push(prev_raw);
                }
                if let Some(prev_pending) = self.pending_trusted_domains_echo.replace(next_domains.clone())
                    && &prev_pending != next_domains
                    && !self.superseded_trusted_domains.contains(&prev_pending)
                {
                    self.superseded_trusted_domains.push(prev_pending);
                }
            } else {
                // Rolling back to `next_domains` means `next_domains` is no longer superseded.
                self.superseded_trusted_domains.retain(|v| v != next_domains);
                if !self.superseded_trusted_domains.is_empty() {
                    self.pending_trusted_domains_echo = Some(next_domains.clone());
                } else {
                    self.pending_trusted_domains_echo = None;
                }
            }
            if self.user_settings.raw.get("trusted_domains") != Some(next_domains) {
                self.trusted_domains_rev = self.trusted_domains_rev.wrapping_add(1);
            }
            self.trusted_domains_optimistic = optimistic;
        }
        let mut adjusted: Option<Value> = None;
        if let Some(raw_hide) = patch.get("default_hide_muted_channels") {
            let target_hide = if optimistic {
                raw_hide.as_bool()
            } else {
                Some(self.default_hide_muted_confirmed)
            };
            if let Some(target_hide) = target_hide {
                if !optimistic
                    && let Some(obj) = adjusted.get_or_insert_with(|| patch.clone()).as_object_mut()
                {
                    obj.insert("default_hide_muted_channels".to_owned(), Value::Bool(target_hide));
                }
                let prev_display = self.user_settings.default_hide_muted_channels();
                if optimistic {
                    if self.default_hide_muted_optimistic && prev_display != target_hide {
                        if self.default_hide_muted_superseded.len() >= 8 {
                            self.default_hide_muted_superseded.remove(0);
                        }
                        self.default_hide_muted_superseded.push(prev_display);
                    }
                } else {
                    self.default_hide_muted_superseded.clear();
                }
                if prev_display != target_hide {
                    self.default_hide_muted_rev = self.default_hide_muted_rev.wrapping_add(1);
                }
                self.default_hide_muted_optimistic = optimistic;
            }
        }
        let merged = merge_object(&self.user_settings.raw, adjusted.as_ref().unwrap_or(patch));
        self.set_user_settings(merged);
    }

    /// Applies a server-confirmed `trusted_domains` list from a REST response while
    /// recording both the prior raw value and any earlier pending confirmation so a
    /// delayed Gateway snapshot (e.g., an earlier Enable or locale snapshot carrying
    /// `["*"]` arriving after Disable `[]`) cannot briefly re-enable it before the
    /// matching Disable Gateway echo arrives. Note: upstream `UserSettingsResponse`
    /// carries no version/timestamp, so server-reordered snapshots emitted after the
    /// Disable echo are indistinguishable from a new remote Enable (same as `fluxer_app`).
    pub fn apply_confirmed_trusted_domains(&mut self, confirmed: Vec<Value>) {
        let next = Value::Array(confirmed);
        if let Some(prev_raw) = self.user_settings.raw.get("trusted_domains").cloned() {
            push_superseded_unique(&mut self.superseded_trusted_domains, prev_raw, &next);
        }
        if let Some(prev_pending) = self.pending_trusted_domains_echo.replace(next.clone()) {
            push_superseded_unique(&mut self.superseded_trusted_domains, prev_pending, &next);
        }
        self.trusted_domains_optimistic = false;
        if self.user_settings.raw.get("trusted_domains") != Some(&next) {
            self.trusted_domains_rev = self.trusted_domains_rev.wrapping_add(1);
        }
        let patch = serde_json::json!({ "trusted_domains": next });
        let merged = merge_object(&self.user_settings.raw, &patch);
        self.set_user_settings(merged);
    }

    /// Applies a server-confirmed `synced_preferences` snapshot from a REST response
    /// (PATCH with `expect_gateway_echo = true`, or conflict-recovery GET with `false`).
    pub fn confirm_synced_preferences_from_http(&mut self, next_snapshot: &Value, expect_gateway_echo: bool) {
        if expect_gateway_echo {
            if let Some(prev_pending) = self.pending_synced_preferences_echo.replace(next_snapshot.clone()) {
                // Always record the replaced pending echo (even when equal to `next_snapshot`),
                // so duplicate writes like `A -> A -> B` keep the exact echo count.
                self.superseded_synced_preferences.push(prev_pending);
            } else {
                self.prior_synced_preferences_before_echo = self
                    .user_settings
                    .raw
                    .get("synced_preferences")
                    .filter(|prev| *prev != next_snapshot)
                    .cloned();
            }
        } else if let Some(prev_pending) = self.pending_synced_preferences_echo.take() {
            // A conflict-recovery GET established a newer server snapshot while an earlier
            // local PATCH echo was still in flight; move that echo into `superseded` so it
            // is dropped instead of overwriting the freshly fetched snapshot.
            self.superseded_synced_preferences.push(prev_pending);
            self.prior_synced_preferences_before_echo = None;
        }
        let patch = serde_json::json!({ "synced_preferences": next_snapshot });
        self.apply_optimistic_user_settings(&patch, false);
    }

    /// Applies a server-confirmed `default_hide_muted_channels` boolean from REST while
    /// tracking pending Gateway echoes via FIFO expectation queue.
    pub fn apply_confirmed_default_hide_muted_channels(&mut self, confirmed: bool, expect_gateway_echo: bool) {
        if expect_gateway_echo {
            push_bool_gateway_echo(
                &mut self.default_hide_muted_expected_echoes,
                &mut self.default_hide_muted_prior_before_echo,
                self.default_hide_muted_confirmed,
                confirmed,
            );
        }
        self.default_hide_muted_confirmed = confirmed;
        self.default_hide_muted_optimistic = false;
        self.default_hide_muted_superseded.clear();
        if self.user_settings.raw.get("default_hide_muted_channels").and_then(Value::as_bool) != Some(confirmed) {
            self.default_hide_muted_rev = self.default_hide_muted_rev.wrapping_add(1);
        }
        let patch = serde_json::json!({ "default_hide_muted_channels": confirmed });
        let merged = merge_object(&self.user_settings.raw, &patch);
        self.set_user_settings(merged);
    }

    /// Records the server-confirmed `default_hide_muted_channels` value from a superseded
    /// HTTP 200 without disturbing a newer in-flight optimistic toggle.
    pub fn record_superseded_confirmed_default_hide_muted_channels(&mut self, confirmed: bool) {
        push_bool_gateway_echo(
            &mut self.default_hide_muted_expected_echoes,
            &mut self.default_hide_muted_prior_before_echo,
            self.default_hide_muted_confirmed,
            confirmed,
        );
        self.default_hide_muted_confirmed = confirmed;
    }

    /// Applies an optimistic or rollback local edit to `hide_muted_channels` for `guild_id`
    /// without altering Gateway echo expectations.
    pub fn apply_optimistic_guild_hide_muted(&mut self, guild_id: Snowflake, hide: bool, optimistic: bool) {
        if optimistic {
            let fallback = self.guild_hides_muted_channels(guild_id);
            self.guild_hide_muted_confirmed.entry(guild_id).or_insert(fallback);
        }
        let target = if optimistic {
            hide
        } else {
            self.guild_confirmed_hides_muted_channels(guild_id)
        };
        let prev_raw = self
            .guild_settings
            .get(&Some(guild_id))
            .and_then(|s| s.raw.get("hide_muted_channels").and_then(Value::as_bool));
        if optimistic {
            if self.guild_hide_muted_optimistic.contains(&guild_id) {
                let prev_display = prev_raw.unwrap_or_else(|| self.guild_hides_muted_channels(guild_id));
                if prev_display != target {
                    let list = self.guild_hide_muted_superseded.entry(guild_id).or_default();
                    if list.len() >= 8 {
                        list.remove(0);
                    }
                    list.push(prev_display);
                }
            }
            self.guild_hide_muted_optimistic.insert(guild_id);
        } else {
            self.guild_hide_muted_optimistic.remove(&guild_id);
            self.guild_hide_muted_superseded.remove(&guild_id);
        }
        if prev_raw != Some(target) {
            let rev = self.guild_hide_muted_rev.entry(guild_id).or_insert(0);
            *rev = rev.wrapping_add(1);
        }
        let patch = serde_json::json!({
            "guild_id": guild_id.to_string(),
            "hide_muted_channels": target,
        });
        let merged = match self.guild_settings.get(&Some(guild_id)) {
            Some(existing) => merge_object(&existing.raw, &patch),
            None => patch,
        };
        self.guild_settings.insert(Some(guild_id), UserGuildSettings::from_raw(merged));
    }

    /// Applies a server-confirmed `hide_muted_channels` boolean for `guild_id` without
    /// clobbering sibling guild setting fields.
    pub fn apply_confirmed_guild_hide_muted(&mut self, guild_id: Snowflake, confirmed: bool, expect_gateway_echo: bool) {
        self.apply_confirmed_guild_hide_muted_with_version(guild_id, confirmed, expect_gateway_echo, None);
    }

    /// Version-aware variant of [`Self::apply_confirmed_guild_hide_muted`] so HTTP echo queues
    /// expire when older Gateway frames are dropped by `guild_settings_version`.
    pub fn apply_confirmed_guild_hide_muted_with_version(
        &mut self,
        guild_id: Snowflake,
        confirmed: bool,
        expect_gateway_echo: bool,
        version: Option<i64>,
    ) {
        self.pending_rejoin_unverified_guilds.remove(&guild_id);
        if let Some(ver) = version {
            self.record_guild_settings_version(Some(guild_id), ver);
        }
        let prev_confirmed = self.guild_confirmed_hides_muted_channels(guild_id);
        if expect_gateway_echo {
            let expected = self.guild_hide_muted_expected_echoes.entry(guild_id).or_default();
            let mut prior = self.guild_hide_muted_prior_before_echo.get(&guild_id).copied();
            push_versioned_bool_gateway_echo(expected, &mut prior, prev_confirmed, confirmed, version);
            if let Some(prior_val) = prior {
                self.guild_hide_muted_prior_before_echo.insert(guild_id, prior_val);
            }
        }
        self.guild_hide_muted_confirmed.insert(guild_id, confirmed);
        self.guild_hide_muted_optimistic.remove(&guild_id);
        self.guild_hide_muted_superseded.remove(&guild_id);
        let prev_raw = self
            .guild_settings
            .get(&Some(guild_id))
            .and_then(|s| s.raw.get("hide_muted_channels").and_then(Value::as_bool));
        if prev_raw != Some(confirmed) {
            let rev = self.guild_hide_muted_rev.entry(guild_id).or_insert(0);
            *rev = rev.wrapping_add(1);
        }
        let patch = serde_json::json!({
            "guild_id": guild_id.to_string(),
            "hide_muted_channels": confirmed,
        });
        let merged = match self.guild_settings.get(&Some(guild_id)) {
            Some(existing) => merge_object(&existing.raw, &patch),
            None => patch,
        };
        self.guild_settings.insert(Some(guild_id), UserGuildSettings::from_raw(merged));
    }

    /// Records the server-confirmed `hide_muted_channels` value from a superseded manual
    /// HTTP 200 without disturbing a newer in-flight optimistic toggle on `guild_id`.
    pub fn record_superseded_confirmed_guild_hide_muted(&mut self, guild_id: Snowflake, confirmed: bool) {
        self.record_superseded_confirmed_guild_hide_muted_with_version(guild_id, confirmed, None);
    }

    /// Version-aware variant of [`Self::record_superseded_confirmed_guild_hide_muted`].
    pub fn record_superseded_confirmed_guild_hide_muted_with_version(
        &mut self,
        guild_id: Snowflake,
        confirmed: bool,
        version: Option<i64>,
    ) {
        self.pending_rejoin_unverified_guilds.remove(&guild_id);
        if let Some(ver) = version {
            self.record_guild_settings_version(Some(guild_id), ver);
        }
        let prev_confirmed = self.guild_confirmed_hides_muted_channels(guild_id);
        let expected = self.guild_hide_muted_expected_echoes.entry(guild_id).or_default();
        let mut prior = self.guild_hide_muted_prior_before_echo.get(&guild_id).copied();
        push_versioned_bool_gateway_echo(expected, &mut prior, prev_confirmed, confirmed, version);
        if let Some(prior_val) = prior {
            self.guild_hide_muted_prior_before_echo.insert(guild_id, prior_val);
        }
        self.guild_hide_muted_confirmed.insert(guild_id, confirmed);
    }

    /// Partial or full settings object, merged into the current one.
    pub(in crate::state) fn apply_user_settings_update(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        if !d.is_object() {
            return;
        }
        let mut cloned: Option<Value> = None;
        if let Some(next_domains) = d.get("trusted_domains")
            && filter_echo_value(
                &mut self.pending_trusted_domains_echo,
                &mut self.superseded_trusted_domains,
                next_domains,
            )
            && let Some(obj) = cloned.get_or_insert_with(|| d.clone()).as_object_mut()
        {
            obj.remove("trusted_domains");
        }
        if let Some(next_synced) = d.get("synced_preferences") {
            if filter_synced_preferences_echo(
                &mut self.pending_synced_preferences_echo,
                &mut self.prior_synced_preferences_before_echo,
                &mut self.superseded_synced_preferences,
                next_synced,
            ) {
                if let Some(obj) = cloned.get_or_insert_with(|| d.clone()).as_object_mut() {
                    obj.remove("synced_preferences");
                }
            } else {
                self.synced_preferences_gw_rev = self.synced_preferences_gw_rev.wrapping_add(1);
            }
        }
        let mut dhm_outcome = None;
        let mut dhm_has_other_change = false;
        if let Some(next_hide) = d.get("default_hide_muted_channels").and_then(Value::as_bool) {
            dhm_has_other_change = d.as_object().is_some_and(|obj| {
                obj.iter().any(|(k, v)| {
                    if k == "default_hide_muted_channels" {
                        return false;
                    }
                    let prev = self.user_settings_gateway_raw.get(k);
                    !matches!((prev, v), (None, Value::Null)) && prev != Some(v)
                })
            });
            let outcome = process_bool_gateway_echo(
                &mut self.default_hide_muted_expected_echoes,
                &mut self.default_hide_muted_prior_before_echo,
                next_hide,
                dhm_has_other_change,
            );
            let strip = match outcome {
                BoolGatewayOutcome::Suppress => true,
                BoolGatewayOutcome::MatchedOwnEcho => {
                    self.default_hide_muted_confirmed = next_hide;
                    if self.default_hide_muted_optimistic
                        && let Some(pos) = self.default_hide_muted_superseded.iter().position(|&v| v == next_hide)
                    {
                        self.default_hide_muted_superseded.remove(pos);
                    }
                    self.default_hide_muted_optimistic
                }
                BoolGatewayOutcome::Authoritative => {
                    let prev_confirmed = self.default_hide_muted_confirmed;
                    self.default_hide_muted_confirmed = next_hide;
                    if self.default_hide_muted_optimistic
                        && let Some(pos) = self.default_hide_muted_superseded.iter().position(|&v| v == next_hide)
                    {
                        self.default_hide_muted_superseded.remove(pos);
                        true
                    } else {
                        dhm_has_other_change
                            && self.default_hide_muted_optimistic
                            && next_hide == prev_confirmed
                            && next_hide != self.user_settings.default_hide_muted_channels()
                    }
                }
            };
            if strip && let Some(obj) = cloned.get_or_insert_with(|| d.clone()).as_object_mut() {
                obj.remove("default_hide_muted_channels");
            }
            dhm_outcome = Some(outcome);
        }
        let effective = cloned.as_ref().unwrap_or(d);
        if let Some(next_domains) = effective.get("trusted_domains") {
            let was_optimistic = std::mem::take(&mut self.trusted_domains_optimistic);
            if was_optimistic || self.user_settings.raw.get("trusted_domains") != Some(next_domains) {
                self.trusted_domains_rev = self.trusted_domains_rev.wrapping_add(1);
            }
        }
        if let Some(next_hide) = effective.get("default_hide_muted_channels").and_then(Value::as_bool) {
            let was_optimistic = std::mem::take(&mut self.default_hide_muted_optimistic);
            self.default_hide_muted_superseded.clear();
            let prev_raw = self.user_settings.raw.get("default_hide_muted_channels").and_then(Value::as_bool);
            if matches!(dhm_outcome, Some(BoolGatewayOutcome::Authoritative)) {
                if was_optimistic || prev_raw != Some(next_hide) || !dhm_has_other_change {
                    self.default_hide_muted_gw_rev = self.default_hide_muted_gw_rev.wrapping_add(1);
                }
                if was_optimistic || prev_raw != Some(next_hide) {
                    self.default_hide_muted_rev = self.default_hide_muted_rev.wrapping_add(1);
                }
            }
        }
        let merged = merge_object(&self.user_settings.raw, effective);
        if let Some(obj) = effective.as_object() {
            for (k, v) in obj {
                self.user_settings_gateway_raw.insert(k.clone(), v.clone());
            }
        }
        self.set_user_settings(merged);
        out.push(StateChange::UserSettingsChanged);
    }

    pub(in crate::state) fn apply_user_guild_settings_update(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        if !d.is_object() {
            return;
        }
        let guild_id = match settings_scope(d) {
            SettingsScope::Dm => None,
            SettingsScope::Guild(id) => Some(id),
            SettingsScope::Favorites => {
                let merged = match &self.favorites_settings {
                    Some(existing) => merge_object(&existing.raw, d),
                    None => d.clone(),
                };
                self.favorites_settings = Some(UserGuildSettings::from_raw(merged));
                out.push(StateChange::UserSettingsChanged);
                return;
            }
            SettingsScope::Ignored => return,
        };
        let incoming_version = d.get("version").and_then(Value::as_i64);
        if let Some(id) = guild_id
            && !self.guilds.contains_key(&id)
            && !self.unavailable_guilds.contains(&id)
            && !self.guild_settings.contains_key(&Some(id))
        {
            if let Some(Some(del_ver)) = self.deleted_guild_settings_version.get(&id)
                && incoming_version.is_some_and(|iv| iv <= *del_ver && iv != 1)
            {
                return;
            }
            match self.pending_guild_settings.get(&id) {
                Some(existing) => {
                    let prev_ver = existing.get("version").and_then(Value::as_i64);
                    if incoming_version == Some(1) && prev_ver.is_some_and(|pv| pv > 1) {
                        self.pending_guild_settings.insert(id, d.clone());
                    } else if !matches!((incoming_version, prev_ver), (Some(iv), Some(pv)) if iv < pv) {
                        let merged = merge_object(existing, d);
                        self.pending_guild_settings.insert(id, merged);
                    }
                }
                None => {
                    if self.pending_guild_settings.len() >= 64 {
                        self.pending_guild_settings.pop_first();
                    }
                    self.pending_guild_settings.insert(id, d.clone());
                }
            }
            return;
        }
        if let Some(id) = guild_id
            && incoming_version == Some(1)
            && self.pending_rejoin_unverified_guilds.remove(&id)
        {
            if let Some(pv) = self.guild_settings_version.get(&Some(id)).copied().filter(|&v| v > 1) {
                let entry = self.rejoin_pre_leave_floor.entry(id).or_insert(pv);
                if pv < *entry {
                    *entry = pv;
                }
            } else {
                self.rejoin_pre_leave_floor.entry(id).or_insert(2);
            }
            self.guild_hide_muted_confirmed.remove(&id);
            self.guild_hide_muted_expected_echoes.remove(&id);
            self.guild_hide_muted_prior_before_echo.remove(&id);
            self.guild_hide_muted_optimistic.remove(&id);
            self.guild_hide_muted_superseded.remove(&id);
            self.guild_settings_confirmed.remove(&Some(id));
            self.guild_settings_gateway_raw.remove(&Some(id));
            self.guild_settings_gateway_version.remove(&Some(id));
            self.guild_hide_muted_gw_rev_by_version.remove(&id);
            self.guild_settings_optimistic.retain(|(g, _)| *g != id);
            self.guild_settings_superseded.retain(|(g, _), _| *g != id);
            self.channel_overrides_confirmed.remove(&Some(id));
            self.channel_overrides_version.remove(&Some(id));
            self.channel_overrides_pending_vless_echoes.remove(&Some(id));
            self.channel_overrides_deferred_suppressed_gw.remove(&Some(id));
            self.guild_settings_version.remove(&Some(id));
            self.guild_settings.remove(&Some(id));
            self.guild_hide_muted_rejected_version.remove(&id);
            self.guild_own_non_hide_versions.remove(&id);
            self.guild_in_flight_non_hide_writes.remove(&id);
            self.guild_deferred_same_hide_gw_versions.remove(&id);
            self.guild_http_observed_snapshots.remove(&Some(id));
        }
        if let (Some(id), Some(in_ver)) = (guild_id, incoming_version)
            && !self.pending_rejoin_unverified_guilds.contains(&id)
            && let Some(&floor) = self.rejoin_pre_leave_floor.get(&id)
        {
            let cur_ver = self.guild_settings_version.get(&Some(id)).copied().unwrap_or(0);
            if in_ver >= floor && in_ver > cur_ver + 1 {
                return;
            }
        }
        if let (Some(in_ver), Some(&known_ver)) = (incoming_version, self.guild_settings_version.get(&guild_id))
            && in_ver <= known_ver
        {
            let is_newer_gw = self
                .guild_settings_gateway_version
                .get(&guild_id)
                .copied()
                .is_none_or(|gv| in_ver > gv);
            let mut same_ver_changed = false;
            let mut applied_concurrent_same_ver_co: Option<Value> = None;
            let mut suppressed_same_ver_gw_co: Option<Value> = None;
            if in_ver < known_ver
                && d.get("channel_overrides").is_some()
                && let Some(&(def_ver, _)) = self.channel_overrides_deferred_suppressed_gw.get(&guild_id)
                && in_ver < def_ver
            {
                let next_map = extract_channel_overrides_map(Some(d));
                let matched_pos_and_len = self.channel_overrides_pending_vless_echoes.get(&guild_id).and_then(|q| {
                    q.iter()
                        .position(|entry| entry.matches(&next_map, Some(in_ver)))
                        .map(|pos| (pos, q.len()))
                });
                if let Some((pos, len)) = matched_pos_and_len {
                    if pos + 1 < len {
                        if let Some(q) = self.channel_overrides_pending_vless_echoes.get_mut(&guild_id) {
                            q.drain(..=pos);
                        }
                    } else {
                        self.channel_overrides_pending_vless_echoes.remove(&guild_id);
                        if let Some((sup_ver, sup_co)) = self.channel_overrides_deferred_suppressed_gw.remove(&guild_id) {
                            let prev_map = extract_channel_overrides_map(
                                self.channel_overrides_confirmed.get(&guild_id).map(|s| &s.raw),
                            );
                            let sup_map = extract_channel_overrides_map(Some(&serde_json::json!({ "channel_overrides": sup_co })));
                            let keys: BTreeSet<&String> = prev_map.keys().chain(sup_map.keys()).collect();
                            for key in keys {
                                if prev_map.get(key) != sup_map.get(key)
                                    && let Ok(raw_id) = key.parse::<u64>()
                                {
                                    let channel_id = Snowflake(raw_id);
                                    let ch_gw_rev = self.channel_override_gw_rev.entry((guild_id, channel_id)).or_insert(0);
                                    *ch_gw_rev = ch_gw_rev.wrapping_add(1);
                                    let prev_obj = prev_map.get(key).and_then(Value::as_object);
                                    let next_obj = sup_map.get(key).and_then(Value::as_object);
                                    let entry_deleted = prev_obj.is_some() && next_obj.is_none();
                                    for field in CHANNEL_OVERRIDE_FIELDS {
                                        if entry_deleted
                                            || normalized_override_field_value(prev_obj, field)
                                                != normalized_override_field_value(next_obj, field)
                                        {
                                            let field_gw_rev = self
                                                .channel_override_field_gw_rev
                                                .entry((guild_id, channel_id, field))
                                                .or_insert(0);
                                            *field_gw_rev = field_gw_rev.wrapping_add(1);
                                        }
                                    }
                                }
                            }
                            let gw_rev = self.channel_overrides_gw_rev.entry(guild_id).or_insert(0);
                            *gw_rev = gw_rev.wrapping_add(1);
                            self.confirm_channel_overrides_inner(guild_id, sup_co.clone(), Some(sup_ver), false, false);
                            self.apply_local_channel_overrides(guild_id, sup_co);
                            same_ver_changed = true;
                        }
                    }
                }
            }
            if in_ver == known_ver
                && let Some(next_co) = d.get("channel_overrides")
            {
                let prev_map = extract_channel_overrides_map(
                    self.channel_overrides_confirmed.get(&guild_id).map(|s| &s.raw),
                );
                let next_map = extract_channel_overrides_map(Some(d));
                let matches_http_snap = self.guild_http_observed_snapshots.get(&guild_id).is_some_and(|q| {
                    q.iter()
                        .any(|(ver, snap)| *ver == in_ver && snap.get("channel_overrides").is_some() && gw_matches_http_snapshot(d, snap))
                });
                let co_val = if next_co.is_null() {
                    Value::Object(serde_json::Map::new())
                } else {
                    next_co.clone()
                };
                if matches_http_snap {
                    if let Some(q) = self.channel_overrides_pending_vless_echoes.get_mut(&guild_id)
                        && let Some(pos) = q.iter().position(|entry| entry.matches(&next_map, Some(in_ver)))
                    {
                        if pos + 1 < q.len() {
                            q.drain(..=pos);
                        } else {
                            self.channel_overrides_pending_vless_echoes.remove(&guild_id);
                            self.channel_overrides_deferred_suppressed_gw.remove(&guild_id);
                        }
                    }
                    suppressed_same_ver_gw_co = Some(co_val);
                } else if self.consume_pending_vless_channel_overrides_echo(guild_id, &next_map, Some(in_ver), next_co) {
                    suppressed_same_ver_gw_co = Some(co_val);
                } else if !channel_overrides_maps_equivalent(&next_map, &prev_map) {
                    let keys: BTreeSet<&String> = prev_map.keys().chain(next_map.keys()).collect();
                    for key in keys {
                        if prev_map.get(key) != next_map.get(key)
                            && let Ok(raw_id) = key.parse::<u64>()
                        {
                            let channel_id = Snowflake(raw_id);
                            let ch_gw_rev = self.channel_override_gw_rev.entry((guild_id, channel_id)).or_insert(0);
                            *ch_gw_rev = ch_gw_rev.wrapping_add(1);
                            let prev_obj = prev_map.get(key).and_then(Value::as_object);
                            let next_obj = next_map.get(key).and_then(Value::as_object);
                            let entry_deleted = prev_obj.is_some() && next_obj.is_none();
                            for field in CHANNEL_OVERRIDE_FIELDS {
                                if entry_deleted
                                    || normalized_override_field_value(prev_obj, field)
                                        != normalized_override_field_value(next_obj, field)
                                {
                                    let field_gw_rev = self
                                        .channel_override_field_gw_rev
                                        .entry((guild_id, channel_id, field))
                                        .or_insert(0);
                                    *field_gw_rev = field_gw_rev.wrapping_add(1);
                                }
                            }
                        }
                    }
                    let gw_rev = self.channel_overrides_gw_rev.entry(guild_id).or_insert(0);
                    *gw_rev = gw_rev.wrapping_add(1);
                    self.confirm_channel_overrides_inner(guild_id, co_val.clone(), Some(in_ver), false, false);
                    self.apply_local_channel_overrides(guild_id, co_val.clone());
                    applied_concurrent_same_ver_co = Some(co_val);
                    same_ver_changed = true;
                }
            }
            if let Some(id) = guild_id {
                let incoming_hide = d.get("hide_muted_channels").and_then(Value::as_bool);
                let is_own_non_hide_echo = incoming_hide.is_some_and(|h| {
                    let matched = self
                        .guild_own_non_hide_versions
                        .get_mut(&id)
                        .is_some_and(|s| s.remove(&(in_ver, h)));
                    if self
                        .guild_own_non_hide_versions
                        .get(&id)
                        .is_some_and(BTreeSet::is_empty)
                    {
                        self.guild_own_non_hide_versions.remove(&id);
                    }
                    matched
                });
                let mut strip_gw_hide = false;
                let mut applied_concurrent_same_ver_hide: Option<bool> = None;
                if let Some(next_hide) = incoming_hide {
                    let is_rejected_hide_echo = self
                        .guild_hide_muted_rejected_version
                        .get(&id)
                        .is_some_and(|q| q.contains(&(in_ver, next_hide)));
                    if is_rejected_hide_echo {
                        strip_gw_hide = true;
                    } else {
                        let has_other_change =
                            guild_hide_has_other_change_vs_gw(self.guild_settings_gateway_raw.get(&Some(id)), d);
                        let expected = self.guild_hide_muted_expected_echoes.entry(id).or_default();
                        let had_same_ver_expected_hide = expected
                            .iter()
                            .find(|&&(_, ev)| ev == Some(in_ver))
                            .map(|&(v, _)| v);
                        let mut prior = self.guild_hide_muted_prior_before_echo.remove(&id);
                        let outcome = process_versioned_bool_gateway_echo(
                            expected,
                            &mut prior,
                            next_hide,
                            Some(in_ver),
                            has_other_change,
                        );
                        if let Some(remaining_prior) = prior {
                            self.guild_hide_muted_prior_before_echo.insert(id, remaining_prior);
                        }
                        if expected.is_empty() {
                            self.guild_hide_muted_expected_echoes.remove(&id);
                        }
                        let concurrent_same_ver_remote_hide = in_ver == known_ver
                            && matches!(outcome, BoolGatewayOutcome::Authoritative)
                            && !is_own_non_hide_echo
                            && next_hide != self.guild_confirmed_hides_muted_channels(id);
                        if concurrent_same_ver_remote_hide {
                            let prev_confirmed = self.guild_confirmed_hides_muted_channels(id);
                            let cur_optimistic = self.guild_hide_muted_optimistic.contains(&id);
                            let matched_superseded = if cur_optimistic
                                && let Some(list) = self.guild_hide_muted_superseded.get_mut(&id)
                                && let Some(pos) = list.iter().position(|&v| v == next_hide)
                            {
                                list.remove(pos);
                                if list.is_empty() {
                                    self.guild_hide_muted_superseded.remove(&id);
                                }
                                true
                            } else {
                                false
                            };
                            let suppressed_stale_snapshot = !matched_superseded
                                && has_other_change
                                && cur_optimistic
                                && next_hide == prev_confirmed
                                && next_hide != self.guild_hides_muted_channels(id);
                            if matched_superseded || !suppressed_stale_snapshot {
                                self.bump_guild_hide_muted_gw_rev(id, Some(in_ver));
                                self.guild_hide_muted_confirmed.insert(id, next_hide);
                                if let Some(superseded_own_hide) = had_same_ver_expected_hide
                                    && superseded_own_hide != next_hide
                                {
                                    self.record_rejected_guild_hide_muted_version(id, in_ver, superseded_own_hide);
                                }
                            }
                            if matched_superseded || suppressed_stale_snapshot {
                                strip_gw_hide = true;
                            } else {
                                self.guild_hide_muted_optimistic.remove(&id);
                                self.guild_hide_muted_superseded.remove(&id);
                                let rev = self.guild_hide_muted_rev.entry(id).or_insert(0);
                                *rev = rev.wrapping_add(1);
                                let patch = serde_json::json!({
                                    "guild_id": id.to_string(),
                                    "hide_muted_channels": next_hide,
                                });
                                let merged = match self.guild_settings.get(&Some(id)) {
                                    Some(existing) => merge_object(&existing.raw, &patch),
                                    None => patch,
                                };
                                self.guild_settings.insert(Some(id), UserGuildSettings::from_raw(merged));
                                applied_concurrent_same_ver_hide = Some(next_hide);
                                same_ver_changed = true;
                            }
                        } else {
                            strip_gw_hide = matches!(outcome, BoolGatewayOutcome::Suppress)
                                || (matches!(outcome, BoolGatewayOutcome::MatchedOwnEcho)
                                    && self.guild_hide_muted_optimistic.contains(&id));
                            if is_newer_gw
                                && matches!(outcome, BoolGatewayOutcome::Authoritative)
                                && !is_own_non_hide_echo
                            {
                                let prev_gw_hide = self
                                    .guild_settings_gateway_raw
                                    .get(&Some(id))
                                    .and_then(|v| v.get("hide_muted_channels").and_then(Value::as_bool));
                                if prev_gw_hide.unwrap_or(false) != next_hide {
                                    self.bump_guild_hide_muted_gw_rev(id, Some(in_ver));
                                } else if !has_other_change {
                                    if self.guild_in_flight_non_hide_writes.get(&id).copied().unwrap_or(0) > 0 {
                                        let q = self.guild_deferred_same_hide_gw_versions.entry(id).or_default();
                                        let entry = (in_ver, d.clone());
                                        if !q.contains(&entry) {
                                            if q.len() >= 8 {
                                                q.pop_front();
                                            }
                                            q.push_back(entry);
                                        }
                                    } else {
                                        self.bump_guild_hide_muted_gw_rev(id, Some(in_ver));
                                    }
                                }
                            }
                        }
                    }
                } else if let Some(expected) = self.guild_hide_muted_expected_echoes.get_mut(&id) {
                    expected.retain(|&(_, ev)| ev.is_none_or(|v| v > in_ver));
                    if expected.is_empty() {
                        self.guild_hide_muted_expected_echoes.remove(&id);
                        self.guild_hide_muted_prior_before_echo.remove(&id);
                    }
                }
                let mut applied_concurrent_same_ver_fields = serde_json::Map::new();
                if in_ver == known_ver
                    && let Some(d_obj) = d.as_object()
                {
                    for (k, v) in d_obj {
                        if k == "guild_id"
                            || k == "hide_muted_channels"
                            || k == "channel_overrides"
                            || k == "version"
                        {
                            continue;
                        }
                        let prev_confirmed = self.guild_settings_confirmed.get(&guild_id).and_then(|m| m.get(k));
                        let matches_http_snap = self
                            .guild_http_observed_snapshots
                            .get(&guild_id)
                            .is_some_and(|q| q.iter().any(|(ver, snap)| *ver == in_ver && gw_matches_http_snapshot(d, snap)));
                        if prev_confirmed != Some(v) && !matches_http_snap {
                            let is_optimistic = self.guild_settings_optimistic.contains(&(id, k.clone()));
                            if is_optimistic
                                && let Some(list) = self.guild_settings_superseded.get_mut(&(id, k.clone()))
                                && let Some(pos) = list.iter().position(|sv| sv == v)
                            {
                                list.remove(pos);
                                if list.is_empty() {
                                    self.guild_settings_superseded.remove(&(id, k.clone()));
                                }
                                self.guild_settings_confirmed
                                    .entry(guild_id)
                                    .or_default()
                                    .insert(k.clone(), v.clone());
                                let gw_rev = self.guild_field_gw_rev.entry((guild_id, k.clone())).or_insert(0);
                                *gw_rev = gw_rev.wrapping_add(1);
                            } else {
                                let mut single = serde_json::Map::new();
                                single.insert(k.clone(), v.clone());
                                self.confirm_guild_settings_fields(guild_id, &single);
                                self.guild_settings_optimistic.remove(&(id, k.clone()));
                                self.guild_settings_superseded.remove(&(id, k.clone()));
                                let gw_rev = self.guild_field_gw_rev.entry((guild_id, k.clone())).or_insert(0);
                                *gw_rev = gw_rev.wrapping_add(1);
                                applied_concurrent_same_ver_fields.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    if !applied_concurrent_same_ver_fields.is_empty() {
                        self.apply_local_guild_settings_fields(guild_id, &applied_concurrent_same_ver_fields);
                        same_ver_changed = true;
                    }
                }
                if is_newer_gw {
                    if let Some(q) = self.guild_hide_muted_rejected_version.get_mut(&id) {
                        q.retain(|&(rv, _)| rv >= in_ver);
                        if q.is_empty() {
                            self.guild_hide_muted_rejected_version.remove(&id);
                        }
                    }
                    if let Some(s) = self.guild_own_non_hide_versions.get_mut(&id) {
                        s.retain(|&(rv, _)| rv >= in_ver);
                        if s.is_empty() {
                            self.guild_own_non_hide_versions.remove(&id);
                        }
                    }
                    let mut gw_patch = None;
                    if strip_gw_hide {
                        let mut clone = d.clone();
                        if let Some(m) = clone.as_object_mut() {
                            m.remove("hide_muted_channels");
                        }
                        gw_patch = Some(clone);
                    }
                    let gw_eff = gw_patch.as_ref().unwrap_or(d);
                    let next_gw = match self.guild_settings_gateway_raw.get(&Some(id)) {
                        Some(existing) => merge_object(existing, gw_eff),
                        None => gw_eff.clone(),
                    };
                    self.guild_settings_gateway_raw.insert(Some(id), next_gw);
                } else {
                    let mut extra = applied_concurrent_same_ver_fields;
                    if let Some(next_hide) = applied_concurrent_same_ver_hide {
                        extra.insert("hide_muted_channels".to_owned(), Value::Bool(next_hide));
                    }
                    if let Some(co_val) = applied_concurrent_same_ver_co.or(suppressed_same_ver_gw_co) {
                        extra.insert("channel_overrides".to_owned(), co_val);
                    }
                    if !extra.is_empty() {
                        let patch = Value::Object(extra);
                        let next_gw = match self.guild_settings_gateway_raw.get(&Some(id)) {
                            Some(existing) => merge_object(existing, &patch),
                            None => patch,
                        };
                        self.guild_settings_gateway_raw.insert(Some(id), next_gw);
                    }
                }
            } else {
                let mut applied_concurrent_same_ver_fields = serde_json::Map::new();
                if in_ver == known_ver
                    && let Some(d_obj) = d.as_object()
                {
                    for (k, v) in d_obj {
                        if k == "guild_id"
                            || k == "hide_muted_channels"
                            || k == "channel_overrides"
                            || k == "version"
                        {
                            continue;
                        }
                        let prev_confirmed = self.guild_settings_confirmed.get(&None).and_then(|m| m.get(k));
                        let matches_http_snap = self
                            .guild_http_observed_snapshots
                            .get(&None)
                            .is_some_and(|q| q.iter().any(|(ver, snap)| *ver == in_ver && gw_matches_http_snapshot(d, snap)));
                        if prev_confirmed != Some(v) && !matches_http_snap {
                            let mut single = serde_json::Map::new();
                            single.insert(k.clone(), v.clone());
                            self.confirm_guild_settings_fields(None, &single);
                            let gw_rev = self.guild_field_gw_rev.entry((None, k.clone())).or_insert(0);
                            *gw_rev = gw_rev.wrapping_add(1);
                            applied_concurrent_same_ver_fields.insert(k.clone(), v.clone());
                        }
                    }
                    if !applied_concurrent_same_ver_fields.is_empty() {
                        self.apply_local_guild_settings_fields(None, &applied_concurrent_same_ver_fields);
                        same_ver_changed = true;
                    }
                }
                if is_newer_gw {
                    let next_gw = match self.guild_settings_gateway_raw.get(&None) {
                        Some(existing) => merge_object(existing, d),
                        None => d.clone(),
                    };
                    self.guild_settings_gateway_raw.insert(None, next_gw);
                } else {
                    let mut extra = applied_concurrent_same_ver_fields;
                    if let Some(co_val) = applied_concurrent_same_ver_co.or(suppressed_same_ver_gw_co) {
                        extra.insert("channel_overrides".to_owned(), co_val);
                    }
                    if !extra.is_empty() {
                        let patch = Value::Object(extra);
                        let next_gw = match self.guild_settings_gateway_raw.get(&None) {
                            Some(existing) => merge_object(existing, &patch),
                            None => patch,
                        };
                        self.guild_settings_gateway_raw.insert(None, next_gw);
                    }
                }
            }
            if is_newer_gw {
                self.guild_settings_gateway_version.insert(guild_id, in_ver);
                if let Some(q) = self.guild_http_observed_snapshots.get_mut(&guild_id) {
                    q.retain(|(v, _)| *v >= in_ver);
                    if q.is_empty() {
                        self.guild_http_observed_snapshots.remove(&guild_id);
                    }
                }
            }
            if same_ver_changed {
                out.push(StateChange::GuildSettingsChanged { guild_id });
            }
            return;
        }
        let mut cloned: Option<Value> = None;
        let mut guild_outcome = None;
        let mut guild_hide_has_other_change = false;
        if let Some(id) = guild_id
            && let Some(next_hide) = d.get("hide_muted_channels").and_then(Value::as_bool)
        {
            guild_hide_has_other_change =
                guild_hide_has_other_change_vs_gw(self.guild_settings_gateway_raw.get(&Some(id)), d);
            let expected = self.guild_hide_muted_expected_echoes.entry(id).or_default();
            let mut prior = self.guild_hide_muted_prior_before_echo.remove(&id);
            let outcome = process_versioned_bool_gateway_echo(
                expected,
                &mut prior,
                next_hide,
                incoming_version,
                guild_hide_has_other_change,
            );
            if let Some(remaining_prior) = prior {
                self.guild_hide_muted_prior_before_echo.insert(id, remaining_prior);
            }
            if expected.is_empty() {
                self.guild_hide_muted_expected_echoes.remove(&id);
            }
            let strip = match outcome {
                BoolGatewayOutcome::Suppress => true,
                BoolGatewayOutcome::MatchedOwnEcho => {
                    self.guild_hide_muted_confirmed.insert(id, next_hide);
                    let cur_optimistic = self.guild_hide_muted_optimistic.contains(&id);
                    if cur_optimistic
                        && let Some(list) = self.guild_hide_muted_superseded.get_mut(&id)
                        && let Some(pos) = list.iter().position(|&v| v == next_hide)
                    {
                        list.remove(pos);
                        if list.is_empty() {
                            self.guild_hide_muted_superseded.remove(&id);
                        }
                    }
                    cur_optimistic
                }
                BoolGatewayOutcome::Authoritative => {
                    let prev_confirmed = self.guild_confirmed_hides_muted_channels(id);
                    self.guild_hide_muted_confirmed.insert(id, next_hide);
                    let cur_optimistic = self.guild_hide_muted_optimistic.contains(&id);
                    if cur_optimistic
                        && let Some(list) = self.guild_hide_muted_superseded.get_mut(&id)
                        && let Some(pos) = list.iter().position(|&v| v == next_hide)
                    {
                        list.remove(pos);
                        if list.is_empty() {
                            self.guild_hide_muted_superseded.remove(&id);
                        }
                        self.bump_guild_hide_muted_gw_rev(id, incoming_version);
                        true
                    } else {
                        guild_hide_has_other_change
                            && cur_optimistic
                            && next_hide == prev_confirmed
                            && next_hide != self.guild_hides_muted_channels(id)
                    }
                }
            };
            if strip && let Some(obj) = cloned.get_or_insert_with(|| d.clone()).as_object_mut() {
                obj.remove("hide_muted_channels");
            }
            guild_outcome = Some(outcome);
        }
        let mut suppressed_vless_gw_co: Option<Value> = None;
        if let Some(next_co) = d.get("channel_overrides") {
            if let (Some(in_ver), Some(&known_ver)) = (incoming_version, self.channel_overrides_version.get(&guild_id))
                && in_ver <= known_ver
            {
                if in_ver == known_ver
                    && self
                        .channel_overrides_pending_vless_echoes
                        .get(&guild_id)
                        .is_some_and(|q| {
                            q.back().is_some_and(|entry| entry.matches(&extract_channel_overrides_map(Some(d)), Some(in_ver)))
                        })
                {
                    self.channel_overrides_pending_vless_echoes.remove(&guild_id);
                    self.channel_overrides_deferred_suppressed_gw.remove(&guild_id);
                }
                if let Some(obj) = cloned.get_or_insert_with(|| d.clone()).as_object_mut() {
                    obj.remove("channel_overrides");
                }
            } else {
                let next_map = extract_channel_overrides_map(Some(d));
                if self.consume_pending_vless_channel_overrides_echo(
                    guild_id,
                    &next_map,
                    incoming_version,
                    next_co,
                ) {
                    suppressed_vless_gw_co = Some(next_co.clone());
                    if let Some(obj) = cloned.get_or_insert_with(|| d.clone()).as_object_mut() {
                        obj.remove("channel_overrides");
                    }
                }
            }
        }
        if let Some(d_obj) = d.as_object() {
            let is_same_or_older_ver = matches!(
                (incoming_version, self.guild_settings_version.get(&guild_id)),
                (Some(iv), Some(&kv)) if iv <= kv
            );
            for (k, v) in d_obj {
                if k == "guild_id"
                    || k == "hide_muted_channels"
                    || k == "channel_overrides"
                    || k == "version"
                {
                    continue;
                }
                let is_optimistic = guild_id.is_some_and(|id| self.guild_settings_optimistic.contains(&(id, k.clone())));
                if is_optimistic
                    && let Some(id) = guild_id
                    && let Some(list) = self.guild_settings_superseded.get_mut(&(id, k.clone()))
                    && let Some(pos) = list.iter().position(|sv| sv == v)
                {
                    list.remove(pos);
                    if list.is_empty() {
                        self.guild_settings_superseded.remove(&(id, k.clone()));
                    }
                    self.guild_settings_confirmed
                        .entry(guild_id)
                        .or_default()
                        .insert(k.clone(), v.clone());
                    let gw_rev = self.guild_field_gw_rev.entry((guild_id, k.clone())).or_insert(0);
                    *gw_rev = gw_rev.wrapping_add(1);
                    if incoming_version.is_none() {
                        let vless = self
                            .guild_field_versionless_gw_rev
                            .entry((guild_id, k.clone()))
                            .or_insert(0);
                        *vless = vless.wrapping_add(1);
                    }
                    if let Some(obj) = cloned.get_or_insert_with(|| d.clone()).as_object_mut() {
                        obj.remove(k);
                    }
                    continue;
                }
                let prev_confirmed = self.guild_settings_confirmed.get(&guild_id).and_then(|m| m.get(k));
                let display_differs = self
                    .guild_settings
                    .get(&guild_id)
                    .and_then(|s| s.raw.get(k))
                    != Some(v);
                if ((is_same_or_older_ver && prev_confirmed == Some(v))
                    || (is_optimistic && prev_confirmed == Some(v) && display_differs))
                    && let Some(obj) = cloned.get_or_insert_with(|| d.clone()).as_object_mut()
                {
                    obj.remove(k);
                }
            }
        }
        let effective = cloned.as_ref().unwrap_or(d);
        if let Some(id) = guild_id
            && let Some(next_hide) = effective.get("hide_muted_channels").and_then(Value::as_bool)
        {
            let was_optimistic = self.guild_hide_muted_optimistic.remove(&id);
            self.guild_hide_muted_superseded.remove(&id);
            let prev_hide = self
                .guild_settings
                .get(&Some(id))
                .and_then(|s| s.raw.get("hide_muted_channels").and_then(Value::as_bool))
                .unwrap_or(false);
            if matches!(guild_outcome, Some(BoolGatewayOutcome::Authoritative)) {
                if was_optimistic || prev_hide != next_hide {
                    self.bump_guild_hide_muted_gw_rev(id, incoming_version);
                    let rev = self.guild_hide_muted_rev.entry(id).or_insert(0);
                    *rev = rev.wrapping_add(1);
                } else if !guild_hide_has_other_change {
                    if let Some(in_ver) = incoming_version
                        && self.guild_in_flight_non_hide_writes.get(&id).copied().unwrap_or(0) > 0
                    {
                        let q = self.guild_deferred_same_hide_gw_versions.entry(id).or_default();
                        let entry = (in_ver, d.clone());
                        if !q.contains(&entry) {
                            if q.len() >= 8 {
                                q.pop_front();
                            }
                            q.push_back(entry);
                        }
                    } else {
                        self.bump_guild_hide_muted_gw_rev(id, incoming_version);
                    }
                }
            }
        }
        let merged = match self.guild_settings.get(&guild_id) {
            Some(existing) => merge_object(&existing.raw, effective),
            None => effective.clone(),
        };
        if let Some(next_overrides) = effective.get("channel_overrides") {
            let prev_map = extract_channel_overrides_map(
                self.channel_overrides_confirmed.get(&guild_id).map(|s| &s.raw),
            );
            let next_map = extract_channel_overrides_map(Some(effective));
            let keys: BTreeSet<&String> = prev_map.keys().chain(next_map.keys()).collect();
            for key in keys {
                if prev_map.get(key) != next_map.get(key)
                    && let Ok(raw_id) = key.parse::<u64>()
                {
                    let channel_id = Snowflake(raw_id);
                    let ch_gw_rev = self.channel_override_gw_rev.entry((guild_id, channel_id)).or_insert(0);
                    *ch_gw_rev = ch_gw_rev.wrapping_add(1);
                    let prev_obj = prev_map.get(key).and_then(Value::as_object);
                    let next_obj = next_map.get(key).and_then(Value::as_object);
                    let entry_deleted = prev_obj.is_some() && next_obj.is_none();
                    for field in CHANNEL_OVERRIDE_FIELDS {
                        if entry_deleted
                            || normalized_override_field_value(prev_obj, field)
                                != normalized_override_field_value(next_obj, field)
                        {
                            let field_gw_rev = self
                                .channel_override_field_gw_rev
                                .entry((guild_id, channel_id, field))
                                .or_insert(0);
                            *field_gw_rev = field_gw_rev.wrapping_add(1);
                        }
                    }
                }
            }
            let gw_rev = self.channel_overrides_gw_rev.entry(guild_id).or_insert(0);
            *gw_rev = gw_rev.wrapping_add(1);
            if incoming_version.is_none() {
                let vless = self.channel_overrides_versionless_gw_rev.entry(guild_id).or_insert(0);
                *vless = vless.wrapping_add(1);
            }
            self.confirm_channel_overrides_inner(guild_id, next_overrides.clone(), incoming_version, false, false);
        }
        if let Some(obj) = effective.as_object() {
            for k in obj.keys() {
                if k != "guild_id" && k != "hide_muted_channels" {
                    let gw_rev = self.guild_field_gw_rev.entry((guild_id, k.clone())).or_insert(0);
                    *gw_rev = gw_rev.wrapping_add(1);
                    if incoming_version.is_none() {
                        let vless = self
                            .guild_field_versionless_gw_rev
                            .entry((guild_id, k.clone()))
                            .or_insert(0);
                        *vless = vless.wrapping_add(1);
                    }
                    if let Some(id) = guild_id
                        && k != "channel_overrides"
                        && k != "version"
                    {
                        self.guild_settings_optimistic.remove(&(id, k.clone()));
                        self.guild_settings_superseded.remove(&(id, k.clone()));
                    }
                }
            }
            self.confirm_guild_settings_fields(guild_id, obj);
        }
        self.guild_settings.insert(guild_id, UserGuildSettings::from_raw(merged));
        let gw_patch = if let Some(co_val) = suppressed_vless_gw_co {
            let mut obj = effective.as_object().cloned().unwrap_or_default();
            obj.insert("channel_overrides".to_owned(), co_val);
            Some(Value::Object(obj))
        } else {
            None
        };
        let gw_eff = gw_patch.as_ref().unwrap_or(effective);
        let next_gw = match self.guild_settings_gateway_raw.get(&guild_id) {
            Some(existing) => merge_object(existing, gw_eff),
            None => gw_eff.clone(),
        };
        self.guild_settings_gateway_raw.insert(guild_id, next_gw);
        if let Some(in_ver) = incoming_version {
            let gv = self.guild_settings_gateway_version.entry(guild_id).or_insert(in_ver);
            if in_ver > *gv {
                *gv = in_ver;
            }
            let cur_gv = *gv;
            if let Some(q) = self.guild_http_observed_snapshots.get_mut(&guild_id) {
                q.retain(|(v, _)| *v >= cur_gv);
                if q.is_empty() {
                    self.guild_http_observed_snapshots.remove(&guild_id);
                }
            }
            if let Some(id) = guild_id {
                if let Some(q) = self.guild_hide_muted_rejected_version.get_mut(&id) {
                    q.retain(|&(rv, _)| rv >= cur_gv);
                    if q.is_empty() {
                        self.guild_hide_muted_rejected_version.remove(&id);
                    }
                }
                if let Some(s) = self.guild_own_non_hide_versions.get_mut(&id) {
                    s.retain(|&(rv, _)| rv >= cur_gv);
                    if s.is_empty() {
                        self.guild_own_non_hide_versions.remove(&id);
                    }
                }
            }
        }
        if let Some(in_ver) = incoming_version {
            self.record_guild_settings_version(guild_id, in_ver);
        }
        out.push(StateChange::GuildSettingsChanged { guild_id });
    }

    /// Typed fields and the guild order (`guild_folders[].guild_ids`) from
    /// the raw settings.
    fn set_user_settings(&mut self, raw: Value) {
        if let Some(folders) = raw.get("guild_folders").and_then(Value::as_array) {
            self.guild_order = folders
                .iter()
                .filter_map(|f| f.get("guild_ids").and_then(Value::as_array))
                .flatten()
                .filter_map(id_value)
                .collect();
        }
        self.user_settings = UserSettings::from_raw(raw);
    }

    /// Guild (`None` = DMs) muted at `now_ms`.
    pub fn is_guild_muted(&self, guild_id: Option<Snowflake>, now_ms: i64) -> bool {
        self.guild_settings
            .get(&guild_id)
            .is_some_and(|s| mute_active(s.muted, s.mute_config.as_ref(), now_ms))
    }

    /// Channel muted by its own override at `now_ms` (guild mute not
    /// included; combine with [`Self::is_guild_muted`]).
    pub fn is_channel_muted(&self, guild_id: Option<Snowflake>, channel_id: Snowflake, now_ms: i64) -> bool {
        self.guild_settings
            .get(&guild_id)
            .and_then(|s| s.channel_overrides.get(&channel_id))
            .is_some_and(|o| mute_active(o.muted, o.mute_config.as_ref(), now_ms))
    }

    /// True when the user enabled "Hide muted channels" for `guild_id`.
    pub fn guild_hides_muted_channels(&self, guild_id: Snowflake) -> bool {
        self.guild_settings
            .get(&Some(guild_id))
            .is_some_and(|s| s.hide_muted_channels)
    }

    pub fn category_collapsed(&self, guild_id: Snowflake, category_id: Snowflake) -> bool {
        self.guild_settings
            .get(&Some(guild_id))
            .and_then(|settings| settings.channel_overrides.get(&category_id))
            .is_some_and(|category| category.collapsed)
    }
}

enum BoolGatewayOutcome {
    Suppress,
    MatchedOwnEcho,
    Authoritative,
}

fn gw_matches_http_snapshot(gw: &Value, http: &Value) -> bool {
    let (Some(gw_obj), Some(http_obj)) = (gw.as_object(), http.as_object()) else {
        return false;
    };
    for (k, gv) in gw_obj {
        if k == "guild_id" || k == "version" {
            continue;
        }
        if k == "channel_overrides" {
            if http.get("channel_overrides").is_none()
                || !channel_overrides_maps_equivalent(
                    &extract_channel_overrides_map(Some(gw)),
                    &extract_channel_overrides_map(Some(http)),
                )
            {
                return false;
            }
        } else if !http.get(k).map_or(gv.is_null(), |hv| hv == gv) {
            return false;
        }
    }
    for (k, hv) in http_obj {
        if k == "guild_id" || k == "version" {
            continue;
        }
        if k == "channel_overrides" {
            if gw.get("channel_overrides").is_none() && !extract_channel_overrides_map(Some(http)).is_empty() {
                return false;
            }
        } else if !gw.get(k).map_or(hv.is_null(), |gv| gv == hv) {
            return false;
        }
    }
    true
}

fn deferred_gw_matches_http_snapshot(gw: &Value, http: &Value) -> bool {
    let gw_hide = gw.get("hide_muted_channels").and_then(Value::as_bool);
    let http_hide = http.get("hide_muted_channels").and_then(Value::as_bool);
    gw_hide.is_some() && gw_hide == http_hide && gw_matches_http_snapshot(gw, http)
}

fn guild_hide_has_other_change_vs_gw(prev_gw: Option<&Value>, d: &Value) -> bool {
    d.as_object().is_some_and(|obj| {
        obj.iter().any(|(k, v)| {
            if k == "guild_id" || k == "hide_muted_channels" || k == "version" {
                return false;
            }
            if k == "channel_overrides" {
                let prev_co = extract_channel_overrides_map(prev_gw);
                let next_co = extract_channel_overrides_map(Some(d));
                return prev_co != next_co;
            }
            let prev = prev_gw.and_then(|val| val.get(k));
            !matches!((prev, v), (None, Value::Null)) && prev != Some(v)
        })
    })
}

fn push_bool_gateway_echo(
    expected: &mut VecDeque<bool>,
    prior: &mut Option<bool>,
    prev_confirmed: bool,
    confirmed: bool,
) {
    if expected.is_empty() && prev_confirmed != confirmed {
        *prior = Some(prev_confirmed);
    }
    if expected.len() >= 8 {
        expected.pop_front();
    }
    expected.push_back(confirmed);
}

fn process_bool_gateway_echo(
    expected: &mut VecDeque<bool>,
    prior: &mut Option<bool>,
    incoming: bool,
    preserve_prior: bool,
) -> BoolGatewayOutcome {
    if expected.is_empty() {
        *prior = None;
        return BoolGatewayOutcome::Authoritative;
    }
    if expected.len() == 1 && expected.front() == Some(&incoming) {
        expected.pop_front();
        *prior = None;
        return BoolGatewayOutcome::MatchedOwnEcho;
    }
    if expected.front() == Some(&incoming) {
        expected.pop_front();
        *prior = None;
        return BoolGatewayOutcome::Suppress;
    }
    if *prior == Some(incoming) {
        if !preserve_prior {
            *prior = None;
        }
        return BoolGatewayOutcome::Suppress;
    }
    if expected.back() == Some(&incoming) {
        expected.clear();
        *prior = None;
        return BoolGatewayOutcome::MatchedOwnEcho;
    }
    expected.clear();
    *prior = None;
    BoolGatewayOutcome::Authoritative
}

fn push_versioned_bool_gateway_echo(
    expected: &mut VecDeque<(bool, Option<i64>)>,
    prior: &mut Option<bool>,
    prev_confirmed: bool,
    confirmed: bool,
    version: Option<i64>,
) {
    if let Some(ver) = version {
        expected.retain(|&(_, ev)| ev.is_none_or(|v| v >= ver));
    }
    if expected.is_empty() && prev_confirmed != confirmed {
        *prior = Some(prev_confirmed);
    }
    if expected.len() >= 8 {
        expected.pop_front();
    }
    expected.push_back((confirmed, version));
}

fn process_versioned_bool_gateway_echo(
    expected: &mut VecDeque<(bool, Option<i64>)>,
    prior: &mut Option<bool>,
    incoming: bool,
    incoming_version: Option<i64>,
    preserve_prior: bool,
) -> BoolGatewayOutcome {
    if let Some(in_ver) = incoming_version {
        expected.retain(|&(_, ev)| ev.is_none_or(|v| v >= in_ver));
        if let Some(pos) = expected.iter().position(|&(_, ev)| ev == Some(in_ver)) {
            let (expected_val, _) = expected[pos];
            if expected_val == incoming {
                expected.drain(..=pos);
                if expected.is_empty() {
                    *prior = None;
                    return BoolGatewayOutcome::MatchedOwnEcho;
                }
                return BoolGatewayOutcome::Suppress;
            }
            if preserve_prior && *prior == Some(incoming) {
                return BoolGatewayOutcome::Suppress;
            }
            expected.retain(|&(_, ev)| ev.is_some_and(|v| v > in_ver));
            if expected.is_empty() {
                *prior = None;
            }
            return BoolGatewayOutcome::Authoritative;
        }
        if expected.iter().any(|&(_, ev)| ev.is_some_and(|v| v > in_ver)) {
            return BoolGatewayOutcome::Suppress;
        }
        if expected.is_empty() {
            *prior = None;
            return BoolGatewayOutcome::Authoritative;
        }
    }
    if expected.is_empty() {
        *prior = None;
        return BoolGatewayOutcome::Authoritative;
    }
    if expected.len() == 1 && expected.front().is_some_and(|&(val, _)| val == incoming) {
        expected.pop_front();
        *prior = None;
        return BoolGatewayOutcome::MatchedOwnEcho;
    }
    if expected.front().is_some_and(|&(val, _)| val == incoming) {
        expected.pop_front();
        *prior = None;
        return BoolGatewayOutcome::Suppress;
    }
    if *prior == Some(incoming) {
        if !preserve_prior {
            *prior = None;
        }
        return BoolGatewayOutcome::Suppress;
    }
    if expected.back().is_some_and(|&(val, _)| val == incoming) {
        expected.clear();
        *prior = None;
        return BoolGatewayOutcome::MatchedOwnEcho;
    }
    expected.clear();
    *prior = None;
    BoolGatewayOutcome::Authoritative
}

fn push_superseded_unique<T: PartialEq>(superseded: &mut Vec<T>, candidate: T, next: &T) {
    if &candidate != next && !superseded.contains(&candidate) {
        superseded.push(candidate);
    }
}

const CHANNEL_OVERRIDE_FIELDS: [&str; 6] = [
    "muted",
    "mute_config",
    "message_notifications",
    "collapsed",
    "unread_badges",
    "flags",
];

fn normalized_override_field_value(obj: Option<&serde_json::Map<String, Value>>, field: &str) -> Value {
    match field {
        "muted" | "collapsed" => obj.and_then(|o| o.get(field)).and_then(Value::as_bool).unwrap_or(false).into(),
        "mute_config" => obj.and_then(|o| o.get(field)).cloned().unwrap_or(Value::Null),
        "message_notifications" => obj
            .and_then(|o| o.get(field))
            .and_then(Value::as_i64)
            .unwrap_or(i64::from(message_notifications::INHERIT))
            .into(),
        "flags" => match obj.and_then(|o| o.get(field)).and_then(Value::as_u64) {
            Some(v) if v != 0 => Value::from(v),
            _ => Value::Null,
        },
        _ => obj.and_then(|o| o.get(field)).cloned().unwrap_or(Value::Null),
    }
}

fn channel_overrides_maps_equivalent(
    a: &serde_json::Map<String, Value>,
    b: &serde_json::Map<String, Value>,
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|(k, av)| {
        let Some(bv) = b.get(k) else {
            return false;
        };
        let ao = av.as_object();
        let bo = bv.as_object();
        CHANNEL_OVERRIDE_FIELDS
            .iter()
            .all(|&f| normalized_override_field_value(ao, f) == normalized_override_field_value(bo, f))
    })
}

fn extract_channel_overrides_map(raw: Option<&Value>) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    match raw.and_then(|v| v.get("channel_overrides")) {
        Some(Value::Object(map)) => {
            for (k, v) in map {
                out.insert(k.clone(), v.clone());
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(id) = item.get("channel_id").and_then(|id| {
                    id.as_str().map(str::to_owned).or_else(|| id.as_u64().map(|id| id.to_string()))
                }) {
                    out.insert(id, item.clone());
                }
            }
        }
        _ => {}
    }
    out
}

fn filter_echo_value<T: PartialEq>(pending: &mut Option<T>, superseded: &mut Vec<T>, incoming: &T) -> bool {
    if pending.as_ref() == Some(incoming) {
        *pending = None;
        superseded.clear();
        false
    } else if let Some(idx) = superseded.iter().position(|v| v == incoming) {
        if idx > 0 {
            superseded.drain(..idx);
        }
        true
    } else {
        *pending = None;
        superseded.clear();
        false
    }
}

/// Filters delayed local `synced_preferences` echoes from `USER_SETTINGS_UPDATE`.
/// Note: upstream `UserSettingsResponse` carries no version/origin id, so a remote revert
/// that matches the pre-write `prior` value while `pending` is still in flight is
/// indistinguishable from a delayed pre-write snapshot (same limitation as `trusted_domains`).
fn filter_synced_preferences_echo<T: PartialEq>(
    pending: &mut Option<T>,
    prior: &mut Option<T>,
    superseded: &mut Vec<T>,
    incoming: &T,
) -> bool {
    if pending.as_ref() == Some(incoming) {
        *pending = None;
        *prior = None;
        false
    } else if let Some(idx) = superseded.iter().position(|v| v == incoming) {
        // Consume one expected delayed echo from an earlier local REST write before
        // checking `prior`, so `A -> B -> A -> C` and `A -> A -> B` keep exact counts
        // and a subsequent genuine remote revert applies.
        superseded.remove(idx);
        true
    } else if pending.is_some() && prior.as_ref() == Some(incoming) {
        true
    } else {
        if let Some(prev) = pending.take() {
            superseded.push(prev);
        }
        *prior = None;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Dispatch;
    use serde_json::json;

    #[test]
    fn channel_override_fields_survive_ready_and_gateway_updates() {
        let mut state = ClientState::new();
        let guild = Some(Snowflake(1));
        let channel = Snowflake(11);
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "fixture",
                "user": {"id": "100", "username": "me"},
                "user_guild_settings": [{
                    "guild_id": "1",
                    "channel_overrides": [{"channel_id": "11", "message_notifications": 0, "unread_badges": 0, "flags": 8192}]
                }]
            }),
        });
        let ready = &state.guild_settings[&guild].channel_overrides[&channel];
        assert_eq!(ready.message_notifications, Some(0));
        assert_eq!(ready.unread_badges, Some(0));
        assert_eq!(ready.flags, Some(8192));

        state.apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {"11": {"message_notifications": 256, "unread_badges": null, "flags": 16384}}
            }),
        });
        let updated = &state.guild_settings[&guild].channel_overrides[&channel];
        assert_eq!(updated.message_notifications, None);
        assert_eq!(updated.unread_badges, None);
        assert_eq!(updated.flags, Some(16384));
    }

    #[test]
    fn compact_and_trusted_domains_read_from_user_settings_updates() {
        let mut state = ClientState::new();
        assert!(!state.user_settings.message_display_compact());
        assert!(state.user_settings.trusted_domains().is_empty());

        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 1,
            d: json!({
                "message_display_compact": true,
                "trusted_domains": ["example.org", 42, "docs.rs"]
            }),
        });
        assert!(state.user_settings.message_display_compact());
        assert_eq!(state.user_settings.trusted_domains(), vec!["example.org", "docs.rs"]);
    }

    #[test]
    fn http_confirmed_synced_preferences_suppresses_stale_gateway_echo() {
        let mut state = ClientState::new();
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s1",
                "user": { "id": "1", "username": "me" },
                "user_settings": { "synced_preferences": "snap-1" },
                "guilds": []
            }),
        });
        assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-1")));

        // HTTP confirms snap-2 while an older Gateway echo carrying snap-1 is still in flight.
        state.confirm_synced_preferences_from_http(&json!("snap-2"), true);
        assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-2")));

        // Delayed snap-1 echo while snap-2 is pending must be ignored.
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "synced_preferences": "snap-1" }),
        });
        assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-2")));

        // Matching snap-2 echo arrives and clears the pending baseline.
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "synced_preferences": "snap-2" }),
        });
        assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-2")));

        // A later genuine remote revert back to snap-1 applies.
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 4,
            d: json!({ "synced_preferences": "snap-1" }),
        });
        assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-1")));
    }

    #[test]
    fn http_confirmed_synced_preferences_drops_out_of_order_gateway_b_then_a() {
        let mut state = ClientState::new();
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s1",
                "user": { "id": "1", "username": "me" },
                "user_settings": { "synced_preferences": "snap-0" },
                "guilds": []
            }),
        });
        // REST confirms A then B; Gateway delivers B then delayed A.
        state.confirm_synced_preferences_from_http(&json!("snap-a"), true);
        state.confirm_synced_preferences_from_http(&json!("snap-b"), true);
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "synced_preferences": "snap-b" }),
        });
        assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-b")));
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "synced_preferences": "snap-a" }),
        });
        assert_eq!(
            state.user_settings.raw.get("synced_preferences"),
            Some(&json!("snap-b")),
            "delayed snap-a echo from the earlier REST write must be consumed without reverting"
        );
        // A subsequent genuine remote revert to snap-a applies once the delayed echo was consumed.
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 4,
            d: json!({ "synced_preferences": "snap-a" }),
        });
        assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-a")));
    }

    #[test]
    fn http_confirmed_synced_preferences_preserves_duplicate_echo_counts_and_get_does_not_add_echo() {
        let mut state = ClientState::new();
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s1",
                "user": { "id": "1", "username": "me" },
                "user_settings": { "synced_preferences": "snap-0" },
                "guilds": []
            }),
        });
        // REST confirms A -> B -> A -> C; Gateway delivers C -> A -> A (both delayed A echoes dropped).
        state.confirm_synced_preferences_from_http(&json!("snap-a"), true);
        state.confirm_synced_preferences_from_http(&json!("snap-b"), true);
        state.confirm_synced_preferences_from_http(&json!("snap-a"), true);
        state.confirm_synced_preferences_from_http(&json!("snap-c"), true);
        for (seq, snap) in [(2, "snap-c"), (3, "snap-a"), (4, "snap-a")] {
            state.apply(&Dispatch {
                t: "USER_SETTINGS_UPDATE".to_owned(),
                s: seq,
                d: json!({ "synced_preferences": snap }),
            });
            assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-c")));
        }

        // Conflict-recovery GET (expect_gateway_echo = false) must NOT register a fake echo.
        state.confirm_synced_preferences_from_http(&json!("snap-get"), false);
        state.confirm_synced_preferences_from_http(&json!("snap-patch"), true);
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 5,
            d: json!({ "synced_preferences": "snap-patch" }),
        });
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 6,
            d: json!({ "synced_preferences": "snap-get" }),
        });
        assert_eq!(
            state.user_settings.raw.get("synced_preferences"),
            Some(&json!("snap-get")),
            "remote revert to GET-fetched snapshot must not be swallowed as a local echo"
        );

        // PATCH A -> A -> B preserves both A counts so Gateway B -> A -> A drops both A's.
        state.confirm_synced_preferences_from_http(&json!("snap-x"), true);
        state.confirm_synced_preferences_from_http(&json!("snap-x"), true);
        state.confirm_synced_preferences_from_http(&json!("snap-y"), true);
        for (seq, snap) in [(7, "snap-y"), (8, "snap-x"), (9, "snap-x")] {
            state.apply(&Dispatch {
                t: "USER_SETTINGS_UPDATE".to_owned(),
                s: seq,
                d: json!({ "synced_preferences": snap }),
            });
            assert_eq!(state.user_settings.raw.get("synced_preferences"), Some(&json!("snap-y")));
        }

        // Conflict-recovery GET B while PATCH A is pending drops the delayed A echo
        // even when Gateway B arrives before delayed A.
        state.confirm_synced_preferences_from_http(&json!("snap-pending"), true);
        state.confirm_synced_preferences_from_http(&json!("snap-fetched"), false);
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 10,
            d: json!({ "synced_preferences": "snap-fetched" }),
        });
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 11,
            d: json!({ "synced_preferences": "snap-pending" }),
        });
        assert_eq!(
            state.user_settings.raw.get("synced_preferences"),
            Some(&json!("snap-fetched")),
            "delayed PATCH echo must not overwrite a newer 409-recovery GET snapshot even after Gateway B"
        );

        // Initial A -> PATCH B -> A -> C, then Gateway A -> C -> A:
        // first A consumes the superseded count before checking `prior`, C applies,
        // and the final A applies as a genuine remote revert.
        let mut s2 = ClientState::new();
        s2.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s2",
                "user": { "id": "1", "username": "me" },
                "user_settings": { "synced_preferences": "A" },
                "guilds": []
            }),
        });
        s2.confirm_synced_preferences_from_http(&json!("B"), true);
        s2.confirm_synced_preferences_from_http(&json!("A"), true);
        s2.confirm_synced_preferences_from_http(&json!("C"), true);
        s2.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "synced_preferences": "A" }),
        });
        assert_eq!(s2.user_settings.raw.get("synced_preferences"), Some(&json!("C")));
        let rev_before_c = s2.synced_preferences_gw_rev;
        s2.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "synced_preferences": "C" }),
        });
        assert_eq!(s2.user_settings.raw.get("synced_preferences"), Some(&json!("C")));
        assert_eq!(s2.synced_preferences_gw_rev, rev_before_c + 1, "Gateway C echo must be accepted");
        s2.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 4,
            d: json!({ "synced_preferences": "A" }),
        });
        assert_eq!(
            s2.user_settings.raw.get("synced_preferences"),
            Some(&json!("A")),
            "final A after consuming delayed A echo must apply as a genuine remote revert"
        );

        // PATCH A -> remote Gateway B -> delayed Gateway A keeps B; a subsequent A reverts.
        s2.confirm_synced_preferences_from_http(&json!("P1"), true);
        s2.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 5,
            d: json!({ "synced_preferences": "R2" }),
        });
        assert_eq!(s2.user_settings.raw.get("synced_preferences"), Some(&json!("R2")));
        s2.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 6,
            d: json!({ "synced_preferences": "P1" }),
        });
        assert_eq!(
            s2.user_settings.raw.get("synced_preferences"),
            Some(&json!("R2")),
            "delayed P1 echo after remote R2 must be dropped"
        );
        s2.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 7,
            d: json!({ "synced_preferences": "P1" }),
        });
        assert_eq!(
            s2.user_settings.raw.get("synced_preferences"),
            Some(&json!("P1")),
            "subsequent genuine remote revert to P1 applies"
        );
    }
}
