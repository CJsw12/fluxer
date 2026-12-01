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
