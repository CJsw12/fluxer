//! Account settings: READY `user_settings` / `user_guild_settings`,
//! USER_SETTINGS_UPDATE and USER_GUILD_SETTINGS_UPDATE (`UserSettings.ts`,
//! `UserGuildSettings.ts`). The raw JSON is kept (merged like TS
//! `{...existing, ...updates}`) and the essentials are typed from it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{id_value, parse, parse_list};
use crate::state::client::{ClientState, StateChange};
use crate::state::handlers::presence::CustomStatus;
use crate::state::ids::Snowflake;
use crate::state::model::{null_default, parse_timestamp_ms};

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
    fn from_raw(raw: Value) -> Self {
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
        self.set_user_settings(raw);
    }

    pub(in crate::state) fn load_ready_guild_settings(&mut self, d: &Value) {
        self.guild_settings.clear();
        self.favorites_settings = None;
        for item in d.get("user_guild_settings").and_then(Value::as_array).into_iter().flatten() {
            let settings = UserGuildSettings::from_raw(item.clone());
            match settings_scope(item) {
                SettingsScope::Dm => {
                    self.guild_settings.insert(None, settings);
                }
                SettingsScope::Guild(id) => {
                    self.guild_settings.insert(Some(id), settings);
                }
                SettingsScope::Favorites => self.favorites_settings = Some(settings),
                SettingsScope::Ignored => {}
            }
        }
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
        let merged = merge_object(&self.user_settings.raw, patch);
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
        if let Some(prev_raw) = self.user_settings.raw.get("trusted_domains").cloned()
            && prev_raw != next
            && !self.superseded_trusted_domains.contains(&prev_raw)
        {
            self.superseded_trusted_domains.push(prev_raw);
        }
        if let Some(prev_pending) = self.pending_trusted_domains_echo.replace(next.clone())
            && prev_pending != next
            && !self.superseded_trusted_domains.contains(&prev_pending)
        {
            self.superseded_trusted_domains.push(prev_pending);
        }
        self.trusted_domains_optimistic = false;
        if self.user_settings.raw.get("trusted_domains") != Some(&next) {
            self.trusted_domains_rev = self.trusted_domains_rev.wrapping_add(1);
        }
        let patch = serde_json::json!({ "trusted_domains": next });
        let merged = merge_object(&self.user_settings.raw, &patch);
        self.set_user_settings(merged);
    }

    /// Partial or full settings object, merged into the current one.
    pub(in crate::state) fn apply_user_settings_update(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        if !d.is_object() {
            return;
        }
        let mut filtered_storage: Option<Value> = None;
        if let Some(next_domains) = d.get("trusted_domains") {
            if self.pending_trusted_domains_echo.as_ref() == Some(next_domains) {
                self.pending_trusted_domains_echo = None;
                self.superseded_trusted_domains.clear();
            } else if let Some(idx) = self.superseded_trusted_domains.iter().position(|v| v == next_domains) {
                // Earlier superseded values strictly before `idx` have now been passed on Gateway.
                if idx > 0 {
                    self.superseded_trusted_domains.drain(..idx);
                }
                let mut cloned = d.clone();
                if let Some(obj) = cloned.as_object_mut() {
                    obj.remove("trusted_domains");
                }
                filtered_storage = Some(cloned);
            } else {
                self.pending_trusted_domains_echo = None;
                self.superseded_trusted_domains.clear();
            }
        }
        let effective = filtered_storage.as_ref().unwrap_or(d);
        if let Some(next_domains) = effective.get("trusted_domains") {
            let was_optimistic = std::mem::take(&mut self.trusted_domains_optimistic);
            if was_optimistic || self.user_settings.raw.get("trusted_domains") != Some(next_domains) {
                self.trusted_domains_rev = self.trusted_domains_rev.wrapping_add(1);
            }
        }
        let merged = merge_object(&self.user_settings.raw, effective);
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
        let merged = match self.guild_settings.get(&guild_id) {
            Some(existing) => merge_object(&existing.raw, d),
            None => d.clone(),
        };
        self.guild_settings.insert(guild_id, UserGuildSettings::from_raw(merged));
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
}
