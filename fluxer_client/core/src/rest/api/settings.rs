//! User and per-guild settings. Route: `fluxer_api/src/api/user/controllers/UserAccountController.ts`
//! (`PATCH /users/@me/settings`, `PATCH /users/@me/guilds/{g|@me}/settings`).
//! Both bodies allow partial updates at the top level.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::Method;
use serde::Serialize;
use serde_json::Value;

use super::check_snowflake;
use crate::rest::client::{Auth, RequestOptions, RestClient};
use crate::rest::error::RestError;

/// `UserSettingsUpdateRequest.custom_status` (`CustomStatusPayload`). The
/// server requires `text` 1..=128 chars, `expires_at` in the future and
/// ignores `emoji_name` when `emoji_id` is set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CustomStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// ISO 8601 timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji_name: Option<String>,
}

/// Subset of `UserSettingsUpdateRequest`. `None` omits a field;
/// `custom_status: Some(None)` sends `null` to clear it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct UserSettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub afk_timeout: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced_preferences: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced_preferences_base_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animate_emoji: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gif_auto_play: Option<bool>,
    /// 0 always, 1 on interaction, 2 never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animate_stickers: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_attachment_media: Option<bool>,
    /// `online` | `dnd` | `idle` | `invisible`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_status: Option<Option<CustomStatus>>,
    /// `dark` | `dark_legacy` | `coal` | `light` | `system`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Locale code such as `en-US`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// Ordered guild IDs of the sidebar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_positions: Option<Vec<String>>,
    /// Compact message display mode (`UserSettings.message_display_compact`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_display_compact: Option<bool>,
    /// Trusted external link domains (`UserSettings.trusted_domains`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trusted_domains: Option<Vec<String>>,
    /// Guild IDs where non-friend DMs from members are restricted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restricted_guilds: Option<Vec<String>>,
    /// Guild IDs where DMs from bots in that community are restricted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_restricted_guilds: Option<Vec<String>>,
    /// Profile visibility level: `0` all guilds, `1` small guilds only, `2` friends only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_privacy: Option<u8>,
    /// Whether newly joined communities restrict non-friend DMs by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_guilds_restricted: Option<bool>,
    /// Whether newly joined communities restrict bot DMs by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_default_guilds_restricted: Option<bool>,
    /// Bitfield for who can send friend requests (`FriendSourceFlags`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub friend_source_flags: Option<u32>,
    /// Bitfield for who can start incoming calls (`IncomingCallFlags`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incoming_call_flags: Option<u32>,
    /// Bitfield for who can add this user to group DMs (`GroupDmAddPermissionFlags`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_dm_add_permission_flags: Option<u32>,
    /// Sensitive media filter for friend DMs (`0` show, `1` blur, `2` block).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_content_friend_dm_filter: Option<u8>,
    /// Sensitive media filter for non-friend DMs (`0` show, `1` blur, `2` block).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_content_non_friend_dm_filter: Option<u8>,
    /// Sensitive media filter for community channels (`0` show, `1` blur, `2` block).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_content_guild_filter: Option<u8>,
}

// The server stores a complete protobuf snapshot. Keep every untouched wire field
// byte-for-byte, including fields this client does not understand.
struct PreferenceField<'a> {
    number: u64,
    wire: u64,
    value: &'a [u8],
    bytes: &'a [u8],
}

fn take_varint(input: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input.split_first()?;
        *input = rest;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

fn preference_fields(mut input: &[u8]) -> Option<Vec<PreferenceField<'_>>> {
    let mut fields = Vec::new();
    while !input.is_empty() {
        let start = input;
        let tag = take_varint(&mut input)?;
        let number = tag >> 3;
        let wire = tag & 7;
        if number == 0 || number > (1 << 29) - 1 {
            return None;
        }
        let value = if wire == 0 {
            let start = input;
            take_varint(&mut input)?;
            &start[..start.len() - input.len()]
        } else {
            let len = match wire {
                1 => 8,
                2 => usize::try_from(take_varint(&mut input)?).ok()?,
                5 => 4,
                _ => return None,
            };
            let (value, rest) = input.split_at_checked(len)?;
            input = rest;
            value
        };
        fields.push(PreferenceField { number, wire, value, bytes: &start[..start.len() - input.len()] });
    }
    Some(fields)
}

fn push_varint(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn push_message(bytes: &mut Vec<u8>, field: u64, message: &[u8]) {
    push_varint(bytes, (field << 3) | 2);
    push_varint(bytes, message.len() as u64);
    bytes.extend_from_slice(message);
}

fn preference_snapshot(raw: &Value) -> Option<Vec<u8>> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    match raw.get("synced_preferences") {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(value) => STANDARD.decode(value.as_str()?).ok(),
    }
}

fn nested_preference(snapshot: &[u8], group: u64) -> Option<Vec<u8>> {
    let mut combined = Vec::new();
    for field in preference_fields(snapshot)? {
        if field.number == group && field.wire == 2 {
            combined.extend_from_slice(field.value);
        }
    }
    Some(combined)
}

fn preference_patch(snapshot: &[u8], group: u64, message: &[u8]) -> Option<UserSettingsPatch> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest as _, Sha256};
    let mut bytes = Vec::with_capacity(snapshot.len());
    for field in preference_fields(snapshot)? {
        if field.number != group || field.wire != 2 {
            bytes.extend_from_slice(field.bytes);
        }
    }
    push_message(&mut bytes, group, message);
    Some(UserSettingsPatch {
        synced_preferences: Some(STANDARD.encode(bytes)),
        synced_preferences_base_hash: Some(format!("{:x}", Sha256::digest(snapshot))),
        ..Default::default()
    })
}

const ACCESSIBILITY: u64 = 1;
const SCROLL_ON_SEND: u64 = 61;
const FAVORITES: u64 = 40;
const FAVORITE_CHANNEL: u64 = 1;

impl UserSettingsPatch {
    pub fn scroll_on_send(raw: &Value) -> bool {
        let read = || {
            let snapshot = preference_snapshot(raw)?;
            let group = nested_preference(&snapshot, ACCESSIBILITY)?;
            let mut value = true;
            for field in preference_fields(&group)? {
                if field.number == SCROLL_ON_SEND && field.wire == 0 {
                    value = take_varint(&mut &*field.value)? != 0;
                }
            }
            Some(value)
        };
        read().unwrap_or(true)
    }

    pub fn with_scroll_on_send(raw: &Value, enabled: bool) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, ACCESSIBILITY)?;
        let mut bytes = Vec::new();
        for field in preference_fields(&group)? {
            if field.number != SCROLL_ON_SEND || field.wire != 0 {
                bytes.extend_from_slice(field.bytes);
            }
        }
        push_varint(&mut bytes, SCROLL_ON_SEND << 3);
        push_varint(&mut bytes, u64::from(enabled));
        preference_patch(&snapshot, ACCESSIBILITY, &bytes)
    }

    pub fn is_channel_favorite(raw: &Value, channel: &str) -> bool {
        let read = || {
            let snapshot = preference_snapshot(raw)?;
            let group = nested_preference(&snapshot, FAVORITES)?;
            for field in preference_fields(&group)? {
                if field.number == FAVORITE_CHANNEL && field.wire == 2 && favorite_id(field.value)? == channel.as_bytes() {
                    return Some(true);
                }
            }
            Some(false)
        };
        read().unwrap_or(false)
    }

    pub fn toggle_channel_favorite(raw: &Value, channel: &str, guild: &str) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let mut bytes = Vec::new();
        let mut existing = false;
        let mut count = 0;
        for field in preference_fields(&group)? {
            if field.number == FAVORITE_CHANNEL && field.wire == 2 {
                if favorite_id(field.value)? == channel.as_bytes() {
                    existing = true;
                    continue;
                }
                count += 1;
            }
            bytes.extend_from_slice(field.bytes);
        }
        if !existing {
            let mut entry = Vec::new();
            push_message(&mut entry, 1, channel.as_bytes());
            push_message(&mut entry, 2, guild.as_bytes());
            push_varint(&mut entry, 4 << 3);
            push_varint(&mut entry, count);
            push_message(&mut bytes, FAVORITE_CHANNEL, &entry);
        }
        preference_patch(&snapshot, FAVORITES, &bytes)
    }
}

fn favorite_id(bytes: &[u8]) -> Option<&[u8]> {
    preference_fields(bytes)?.into_iter().rev()
        .find(|field| field.number == 1 && field.wire == 2).map(|field| field.value)
}

/// `MuteConfigSchema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MuteConfig {
    /// ISO 8601 end time; `None` serializes as `null` (muted until unmuted).
    pub end_time: Option<String>,
    /// Selected duration in milliseconds (the web client's `selected_time_window`, `MuteOptions.ts`).
    pub selected_time_window: i64,
}

/// `ChannelOverrideSchema` requires `collapsed`, `message_notifications`, and `muted`.
/// Flags are omitted so the server retains the existing bits for each channel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ChannelOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    /// 0 all, 1 mentions only, 2 none, 3 inherit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_notifications: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute_config: Option<Option<MuteConfig>>,
    /// 0 all, 1 mentions only, 2 none, 3 inherit. `Some(None)` sends null.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread_badges: Option<Option<u8>>,
}

/// Subset of `UserGuildSettingsUpdateRequest`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GuildSettingsPatch {
    /// 0 all, 1 mentions only, 2 none, 3 inherit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_notifications: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute_config: Option<Option<MuteConfig>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suppress_everyone: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suppress_roles: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_muted_channels: Option<bool>,
    /// Replacement map for visible overrides; `Some(None)` clears visible overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_overrides: Option<Option<BTreeMap<String, ChannelOverride>>>,
}

fn validate_user_settings_patch(patch: &UserSettingsPatch) -> Result<(), RestError> {
    if patch.afk_timeout.is_some_and(|seconds| !(60..=600).contains(&seconds)) {
        return Err(RestError::InvalidArgument("afk_timeout"));
    }
    if patch.animate_stickers.is_some_and(|value| value > 2) {
        return Err(RestError::InvalidArgument("animate_stickers"));
    }
    if let Some(Some(status)) = &patch.custom_status
        && let Some(id) = &status.emoji_id
    {
        check_snowflake(id, "emoji_id")?;
    }
    for id in patch.guild_positions.iter().flatten() {
        check_snowflake(id, "guild_positions")?;
    }
    for id in patch.restricted_guilds.iter().flatten() {
        check_snowflake(id, "restricted_guilds")?;
    }
    for id in patch.bot_restricted_guilds.iter().flatten() {
        check_snowflake(id, "bot_restricted_guilds")?;
    }
    if let Some(domains) = &patch.trusted_domains {
        if domains.len() > 1000
            || domains
                .iter()
                .any(|d| d.is_empty() || d.len() > 253 || d.chars().any(char::is_control))
        {
            return Err(RestError::InvalidArgument("trusted_domains"));
        }
    }
    if let Some(level) = patch.profile_privacy
        && level > 2
    {
        return Err(RestError::InvalidArgument("profile_privacy"));
    }
    if let Some(level) = patch.sensitive_content_friend_dm_filter
        && level > 2
    {
        return Err(RestError::InvalidArgument("sensitive_content_friend_dm_filter"));
    }
    if let Some(level) = patch.sensitive_content_non_friend_dm_filter
        && level > 2
    {
        return Err(RestError::InvalidArgument("sensitive_content_non_friend_dm_filter"));
    }
    if let Some(level) = patch.sensitive_content_guild_filter
        && level > 2
    {
        return Err(RestError::InvalidArgument("sensitive_content_guild_filter"));
    }
    Ok(())
}

impl RestClient {
    /// `PATCH /users/@me/settings` → `UserSettingsResponse`.
    pub async fn update_user_settings(&self, patch: &UserSettingsPatch) -> Result<Value, RestError> {
        validate_user_settings_patch(patch)?;
        let body = to_body(patch)?;
        self.request(Method::PATCH, "/users/@me/settings", &[], Some(&body), Auth::Required).await
    }

    /// `PATCH /users/@me/guilds/{guild_id}/settings` → `UserGuildSettingsResponse`.
    pub async fn update_guild_settings(&self, guild_id: &str, patch: &GuildSettingsPatch) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/users/@me/guilds/{guild_id}/settings");
        self.patch_guild_settings(&path, patch).await
    }

    /// `PATCH /users/@me/guilds/@me/settings`: the same settings for DMs and group DMs.
    pub async fn update_dm_settings(&self, patch: &GuildSettingsPatch) -> Result<Value, RestError> {
        self.patch_guild_settings("/users/@me/guilds/@me/settings", patch).await
    }

    /// Test probe: use the full channel_threads view for snapshots and restoration.
    #[doc(hidden)]
    pub async fn probe_notification_overrides(
        &self,
        guild: Option<crate::state::Snowflake>,
        overrides: Option<Value>,
    ) -> Result<Value, RestError> {
        let guild = guild.map_or_else(|| "@me".to_owned(), |id| id.to_string());
        let path = format!("/users/@me/guilds/{guild}/settings");
        let body = match overrides {
            Some(value) => serde_json::json!({"channel_overrides": value}),
            None => serde_json::json!({}),
        };
        let options = RequestOptions {
            timeout: Some(Duration::from_secs(8)),
            rate_limit_retries: Some(0),
            ..RequestOptions::default()
        };
        self.request_with(Method::PATCH, &path, &[], Some(&body), Auth::Required, options).await
    }

    async fn patch_guild_settings(&self, path: &str, patch: &GuildSettingsPatch) -> Result<Value, RestError> {
        if let Some(Some(overrides)) = &patch.channel_overrides {
            for id in overrides.keys() {
                check_snowflake(id, "channel_overrides key")?;
            }
        }
        let body = to_body(patch)?;
        // The gateway omits hidden forum overrides. Let the server preserve them on replacement.
        let options = RequestOptions {
            omit_channel_threads: patch.channel_overrides.is_some(),
            ..RequestOptions::default()
        };
        self.request_with(Method::PATCH, path, &[], Some(&body), Auth::Required, options).await
    }
}

fn to_body(patch: &impl Serialize) -> Result<Value, RestError> {
    serde_json::to_value(patch).map_err(|_| RestError::InvalidArgument("settings body"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synced_preferences_preserve_unrelated_fields_and_reject_bad_snapshots() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded| serde_json::json!({"synced_preferences": encoded});
        let mut input = vec![0x18, 0x07];
        push_message(&mut input, ACCESSIBILITY, &[0x28, 0x01]);
        let before = raw(STANDARD.encode(&input));
        assert!(UserSettingsPatch::scroll_on_send(&before));
        let patch = UserSettingsPatch::with_scroll_on_send(&before, false).unwrap();
        assert_eq!(
            patch.synced_preferences_base_hash.as_deref(),
            Some(format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&input)).as_str())
        );
        let after = raw(patch.synced_preferences.unwrap());
        assert!(!UserSettingsPatch::scroll_on_send(&after));
        let bytes = preference_snapshot(&after).unwrap();
        assert!(bytes.starts_with(&[0x18, 0x07]));
        assert!(nested_preference(&bytes, ACCESSIBILITY).unwrap().starts_with(&[0x28, 0x01]));
        let favorite = UserSettingsPatch::toggle_channel_favorite(&after, "42", "@me").unwrap();
        let favorite_raw = raw(favorite.synced_preferences.unwrap());
        assert!(UserSettingsPatch::is_channel_favorite(&favorite_raw, "42"));
        assert!(!UserSettingsPatch::scroll_on_send(&favorite_raw));
        let removed = UserSettingsPatch::toggle_channel_favorite(&favorite_raw, "42", "@me").unwrap();
        assert!(!UserSettingsPatch::is_channel_favorite(&raw(removed.synced_preferences.unwrap()), "42"));
        assert!(UserSettingsPatch::with_scroll_on_send(&raw(STANDARD.encode([0x0a, 0x04, 0x01])), false).is_none());
    }

    #[test]
    fn channel_override_serializes_unread_badges_without_flags() {
        let mut channel = ChannelOverride {
            collapsed: Some(false),
            muted: Some(true),
            message_notifications: Some(3),
            ..Default::default()
        };
        let base = serde_json::json!({"collapsed": false, "muted": true, "message_notifications": 3});
        assert_eq!(to_body(&channel).unwrap(), base);
        for (badges, expected) in [(None, Value::Null), (Some(0), Value::from(0))] {
            channel.unread_badges = Some(badges);
            let mut body = base.clone();
            body["unread_badges"] = expected;
            assert_eq!(to_body(&channel).unwrap(), body);
        }
    }

    #[test]
    fn user_settings_patch_serializes_media_preferences_and_preserves_false() {
        let mut patch = UserSettingsPatch {
            animate_emoji: Some(false),
            gif_auto_play: Some(false),
            animate_stickers: Some(2),
            inline_attachment_media: Some(false),
            ..Default::default()
        };
        assert!(validate_user_settings_patch(&patch).is_ok());
        assert_eq!(
            to_body(&patch).unwrap(),
            serde_json::json!({
                "animate_emoji": false,
                "gif_auto_play": false,
                "animate_stickers": 2,
                "inline_attachment_media": false,
            })
        );
        patch.animate_stickers = Some(3);
        assert!(matches!(validate_user_settings_patch(&patch), Err(RestError::InvalidArgument("animate_stickers"))));
    }

    #[test]
    fn user_settings_patch_serializes_and_validates_trusted_domains() {
        let patch = UserSettingsPatch {
            message_display_compact: Some(true),
            trusted_domains: Some(vec!["example.org".to_owned(), "*.fluxer.app".to_owned()]),
            ..Default::default()
        };
        assert!(validate_user_settings_patch(&patch).is_ok());
        let body = to_body(&patch).expect("serialize");
        assert_eq!(
            body,
            serde_json::json!({ "message_display_compact": true, "trusted_domains": ["example.org", "*.fluxer.app"] })
        );

        let empty_entry = UserSettingsPatch {
            trusted_domains: Some(vec!["".to_owned()]),
            ..Default::default()
        };
        assert!(matches!(validate_user_settings_patch(&empty_entry), Err(RestError::InvalidArgument("trusted_domains"))));

        let too_long = UserSettingsPatch {
            trusted_domains: Some(vec!["a".repeat(254)]),
            ..Default::default()
        };
        assert!(matches!(validate_user_settings_patch(&too_long), Err(RestError::InvalidArgument("trusted_domains"))));

        let control_char = UserSettingsPatch {
            trusted_domains: Some(vec!["bad\ndomain".to_owned()]),
            ..Default::default()
        };
        assert!(matches!(validate_user_settings_patch(&control_char), Err(RestError::InvalidArgument("trusted_domains"))));

        let too_many = UserSettingsPatch {
            trusted_domains: Some(vec!["a.org".to_owned(); 1001]),
            ..Default::default()
        };
        assert!(matches!(validate_user_settings_patch(&too_many), Err(RestError::InvalidArgument("trusted_domains"))));
    }
}
