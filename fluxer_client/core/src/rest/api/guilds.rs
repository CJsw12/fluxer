//! Guild reads & member moderation endpoints.
//! Routes: `fluxer_api/src/api/guild/controllers/GuildMemberController.ts`.
//!
//! The web client does not page members over REST: the member sidebar uses
//! gateway `LAZY_REQUEST` and lookups use gateway `REQUEST_GUILD_MEMBERS`
//! (`GatewaySocket.ts`). [`RestClient::list_guild_members`] exists for
//! tooling and small guilds; member kick/ban/unban/timeout/nickname edit map
//! directly to `DELETE/PUT/PATCH /guilds/{g}/members/...` and `/bans/...`.

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::check_snowflake;
use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;
use crate::state::{Snowflake, User, parse_timestamp_ms};

/// `GuildCreateRequest.name` max length (`GuildCreateShared.tsx` `maxLength: 100`).
pub const MAX_GUILD_NAME_UTF16: usize = 100;
/// `AUDIT_LOG_REASON_MAX_LENGTH` (`ChannelValidators.ts:118`).
pub const MAX_AUDIT_LOG_REASON_UTF16: usize = 512;
/// `GuildMemberUpdateRequest.nick` max length (`GuildRequestSchemas.ts:135`).
pub const MAX_NICKNAME_UTF16: usize = 32;
/// `GuildMemberUpdateRequest.bio` max length (`GuildRequestSchemas.ts:145`).
pub const MAX_MEMBER_BIO_UTF16: usize = 320;
/// `GuildMemberUpdateRequest.pronouns` max length (`GuildRequestSchemas.ts:148`).
pub const MAX_MEMBER_PRONOUNS_UTF16: usize = 40;
/// Maximum recent message purge window on ban (`GuildRequestSchemas.ts:319`).
pub const MAX_BAN_DELETE_MESSAGE_SECONDS: u32 = 604_800;
/// `MIN_TEMP_BAN_DURATION_SECONDS` (`LimitConstants.ts:112`).
pub const MIN_TEMP_BAN_DURATION_SECONDS: u32 = 60;
/// `MAX_TEMP_BAN_DURATION_SECONDS` (`LimitConstants.ts:113`).
pub const MAX_TEMP_BAN_DURATION_SECONDS: u32 = 2 * 365 * 24 * 60 * 60;
/// Maximum timeout duration (28 days).
pub const MAX_TIMEOUT_DURATION_SECONDS: u32 = 28 * 24 * 60 * 60;
/// `GuildRequestSchemas.ts:74-79`: AFK timeout bounds in seconds (1m..=60m).
pub const MIN_AFK_TIMEOUT_SECONDS: u32 = 60;
pub const MAX_AFK_TIMEOUT_SECONDS: u32 = 3600;
/// `GuildRequestSchemas.ts:115-120`: maximum toggleable feature entries per patch.
pub const MAX_GUILD_FEATURES: usize = 100;
/// `GuildConstants.ts:62`: `SystemChannelFlags.SUPPRESS_JOIN_NOTIFICATIONS`.
pub const SUPPRESS_JOIN_NOTIFICATIONS_FLAG: u32 = 1 << 0;

/// Entry returned by `GET /guilds/{g}/bans` (`GuildBanResponse`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuildBanEntry {
    pub user: User,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub moderator_id: Option<String>,
    #[serde(default)]
    pub banned_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// `GuildMemberSearchRequest.limit` max (`GuildMemberSearchSchemas.ts`).
pub const MAX_MEMBER_SEARCH_LIMIT: u32 = 100;
/// `GuildMemberSearchRequest.query` max length.
pub const MAX_MEMBER_SEARCH_QUERY: usize = 100;
/// `GuildMemberSearchRequest.role_ids` max count.
pub const MAX_MEMBER_SEARCH_ROLES: usize = 10;

/// Request body for `POST /guilds/{g}/members-search`
/// (`GuildMemberSearchRequest`); `role_ids` requires members to hold *all* roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GuildMemberSearchRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    pub limit: u32,
    pub offset: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub role_ids: Vec<String>,
    /// `joinedAt` or `relevance`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_by: Option<&'static str>,
    /// `asc` or `desc`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<&'static str>,
}

impl Default for GuildMemberSearchRequest {
    fn default() -> Self {
        Self { query: None, limit: 25, offset: 0, role_ids: Vec::new(), sort_by: None, sort_order: None }
    }
}

/// One hit of `POST /guilds/{g}/members-search` (`GuildMemberSearchResult` subset).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GuildMemberSearchHit {
    pub user_id: String,
    pub username: String,
    #[serde(default)]
    pub discriminator: Option<String>,
    #[serde(default)]
    pub global_name: Option<String>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub role_ids: Vec<String>,
    #[serde(default)]
    pub joined_at: Option<f64>,
    #[serde(default)]
    pub is_bot: bool,
}

impl GuildMemberSearchHit {
    /// Official `toMemberDisplayData` name order: nickname, global name, username.
    pub fn display_name(&self) -> &str {
        [self.nickname.as_deref(), self.global_name.as_deref()]
            .into_iter()
            .flatten()
            .find(|s| !s.is_empty())
            .unwrap_or(&self.username)
    }
}

/// `GuildMemberSearchResponse` subset.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GuildMemberSearchResponse {
    #[serde(default)]
    pub members: Vec<GuildMemberSearchHit>,
    #[serde(default)]
    pub total_result_count: u64,
    /// The server is still building the member index; results may be partial.
    #[serde(default)]
    pub indexing: bool,
}

/// Validates a members-search body against the official schema bounds.
pub fn validate_member_search_request(req: &GuildMemberSearchRequest) -> Result<(), RestError> {
    if req.limit == 0 || req.limit > MAX_MEMBER_SEARCH_LIMIT {
        return Err(RestError::InvalidArgument("limit"));
    }
    if req.query.as_deref().is_some_and(|q| q.encode_utf16().count() > MAX_MEMBER_SEARCH_QUERY) {
        return Err(RestError::InvalidArgument("query"));
    }
    if req.role_ids.len() > MAX_MEMBER_SEARCH_ROLES {
        return Err(RestError::InvalidArgument("role_ids"));
    }
    for id in &req.role_ids {
        check_snowflake(id, "role_ids")?;
    }
    Ok(())
}

/// Request body for `PUT /guilds/{g}/bans/{u}` (`GuildBanCreateRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BanMemberRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_message_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ban_duration_seconds: Option<u32>,
}

/// Partial update body for `PATCH /guilds/{g}/members/{u|@me}`.
/// Double-option fields emit explicit `null` when `Some(None)` to clear a
/// nickname, remove a timeout, or disconnect a member from voice (`channel_id: null`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GuildMemberPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nick: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bio: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pronouns: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub communication_disabled_until: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deaf: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<Option<Snowflake>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
}

impl GuildMemberPatch {
    pub fn is_empty(&self) -> bool {
        self.nick.is_none()
            && self.bio.is_none()
            && self.pronouns.is_none()
            && self.communication_disabled_until.is_none()
            && self.timeout_reason.is_none()
            && self.mute.is_none()
            && self.deaf.is_none()
            && self.channel_id.is_none()
            && self.connection_id.is_none()
    }
}

/// Normalizes an audit log reason to match server `normalizeString`
/// (`SchemaPrimitives.ts:20-22`): strips `\u{000C}` and `\u{202E}` then trims.
pub fn normalize_audit_log_reason(reason: &str) -> String {
    reason
        .chars()
        .filter(|&c| c != '\u{000C}' && c != '\u{202E}')
        .collect::<String>()
        .trim()
        .to_owned()
}

pub fn validate_audit_log_reason(reason: &str) -> Result<(), RestError> {
    if normalize_audit_log_reason(reason).encode_utf16().count() > MAX_AUDIT_LOG_REASON_UTF16 {
        return Err(RestError::InvalidArgument("reason"));
    }
    Ok(())
}

pub fn validate_ban_request(req: &BanMemberRequest) -> Result<(), RestError> {
    if let Some(secs) = req.delete_message_seconds
        && secs > MAX_BAN_DELETE_MESSAGE_SECONDS
    {
        return Err(RestError::InvalidArgument("delete_message_seconds"));
    }
    if let Some(dur) = req.ban_duration_seconds
        && dur != 0
        && !(MIN_TEMP_BAN_DURATION_SECONDS..=MAX_TEMP_BAN_DURATION_SECONDS).contains(&dur)
    {
        return Err(RestError::InvalidArgument("ban_duration_seconds"));
    }
    if let Some(reason) = &req.reason {
        validate_audit_log_reason(reason)?;
    }
    Ok(())
}

/// Validates member nickname/timeout patch fields. Note: wall-clock relative
/// timeout bounds (server 1-year cap, future check) remain outside this
/// clock-free validator; the UI clamps durations to `60..=MAX_TIMEOUT_DURATION_SECONDS`.
pub fn validate_member_patch(patch: &GuildMemberPatch) -> Result<(), RestError> {
    if patch.is_empty() {
        return Err(RestError::InvalidArgument("patch"));
    }
    if let Some(Some(nick)) = &patch.nick {
        let len = nick.trim().encode_utf16().count();
        if len == 0 || len > MAX_NICKNAME_UTF16 {
            return Err(RestError::InvalidArgument("nick"));
        }
    }
    if let Some(Some(bio)) = &patch.bio {
        let len = bio.trim().encode_utf16().count();
        if len == 0 || len > MAX_MEMBER_BIO_UTF16 {
            return Err(RestError::InvalidArgument("bio"));
        }
    }
    if let Some(Some(pronouns)) = &patch.pronouns {
        let len = pronouns.trim().encode_utf16().count();
        if len == 0 || len > MAX_MEMBER_PRONOUNS_UTF16 {
            return Err(RestError::InvalidArgument("pronouns"));
        }
    }
    if let Some(Some(until)) = &patch.communication_disabled_until {
        let trimmed = until.trim();
        if trimmed.is_empty() || parse_timestamp_ms(trimmed).is_none() {
            return Err(RestError::InvalidArgument("communication_disabled_until"));
        }
    }
    if let Some(reason) = &patch.timeout_reason {
        validate_audit_log_reason(reason)?;
    }
    if let Some(connection_id) = &patch.connection_id
        && connection_id.trim().is_empty()
    {
        return Err(RestError::InvalidArgument("connection_id"));
    }
    Ok(())
}

/// Max base64 data URL length for a 10 MiB image (~13.4 MiB base64 + header).
const MAX_IMAGE_DATA_URL_BYTES: usize = 15 * 1024 * 1024;

pub(crate) fn validate_image_data_url(data_url: &str, field: &'static str) -> Result<(), RestError> {
    if data_url.len() > MAX_IMAGE_DATA_URL_BYTES {
        return Err(RestError::InvalidArgument(field));
    }
    let Some(rest) = data_url.strip_prefix("data:image/") else {
        return Err(RestError::InvalidArgument(field));
    };
    let Some((mime, payload)) = rest.split_once(";base64,") else {
        return Err(RestError::InvalidArgument(field));
    };
    if mime.is_empty() || payload.is_empty() {
        return Err(RestError::InvalidArgument(field));
    }
    Ok(())
}

/// Request body for `POST /guilds` (`GuildCommands.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreateGuildRequest {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Partial update body for `PATCH /guilds/{guild_id}` (`GuildUpdateRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GuildPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `Some(Some(data_url))` sets the icon; `Some(None)` clears it (`"icon": null`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<Option<String>>,
    /// `Some(Some(data_url))` sets the banner; `Some(None)` clears it (`"banner": null`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub banner: Option<Option<String>>,
    /// `Some(Some(data_url))` sets the invite splash; `Some(None)` clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub splash: Option<Option<String>>,
    /// `Some(Some(data_url))` sets the chat embed splash; `Some(None)` clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embed_splash: Option<Option<String>>,
    /// Invite splash card alignment (CENTER = 0, LEFT = 1, RIGHT = 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub splash_card_alignment: Option<u8>,
    /// `Some(Some(id))` sets the system channel; `Some(None)` clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_channel_id: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_channel_flags: Option<u32>,
    /// `Some(Some(id))` sets the AFK voice channel; `Some(None)` clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub afk_channel_id: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub afk_timeout: Option<u32>,
    /// `0` = all messages, `1` = only mentions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_message_notifications: Option<u8>,
    /// `0` = none .. `4` = very high.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_level: Option<u8>,
    /// `0` = disabled, `1` = members without roles, `2` = all members.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit_content_filter: Option<u8>,
    /// Toggleable guild feature flags (e.g. `INVITES_DISABLED`, `TEXT_CHANNEL_FLEXIBLE_NAMES`, `HIDE_OWNER_CROWN`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
    /// `Some(Some(iso))` sets the message history threshold; `Some(None)` turns it off (`"message_history_cutoff": null`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_history_cutoff: Option<Option<String>>,
}

pub fn validate_create_guild_request(req: &CreateGuildRequest) -> Result<(), RestError> {
    let trimmed = req.name.trim();
    if trimmed.is_empty() || trimmed.encode_utf16().count() > MAX_GUILD_NAME_UTF16 {
        return Err(RestError::InvalidArgument("name"));
    }
    if let Some(icon) = &req.icon {
        validate_image_data_url(icon, "icon")?;
    }
    Ok(())
}

pub fn validate_guild_patch(patch: &GuildPatch) -> Result<(), RestError> {
    if patch.name.is_none()
        && patch.icon.is_none()
        && patch.banner.is_none()
        && patch.splash.is_none()
        && patch.embed_splash.is_none()
        && patch.splash_card_alignment.is_none()
        && patch.system_channel_id.is_none()
        && patch.system_channel_flags.is_none()
        && patch.afk_channel_id.is_none()
        && patch.afk_timeout.is_none()
        && patch.default_message_notifications.is_none()
        && patch.verification_level.is_none()
        && patch.explicit_content_filter.is_none()
        && patch.features.is_none()
        && patch.message_history_cutoff.is_none()
    {
        return Err(RestError::InvalidArgument("patch"));
    }
    if let Some(Some(cutoff)) = &patch.message_history_cutoff
        && crate::state::parse_timestamp_ms(cutoff).is_none()
    {
        return Err(RestError::InvalidArgument("message_history_cutoff"));
    }
    if let Some(name) = &patch.name {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.encode_utf16().count() > MAX_GUILD_NAME_UTF16 {
            return Err(RestError::InvalidArgument("name"));
        }
    }
    if let Some(Some(icon)) = &patch.icon {
        validate_image_data_url(icon, "icon")?;
    }
    if let Some(Some(banner)) = &patch.banner {
        validate_image_data_url(banner, "banner")?;
    }
    if let Some(Some(splash)) = &patch.splash {
        validate_image_data_url(splash, "splash")?;
    }
    if let Some(Some(embed_splash)) = &patch.embed_splash {
        validate_image_data_url(embed_splash, "embed_splash")?;
    }
    if let Some(alignment) = patch.splash_card_alignment
        && alignment > 2
    {
        return Err(RestError::InvalidArgument("splash_card_alignment"));
    }
    if let Some(Some(id)) = &patch.system_channel_id {
        check_snowflake(id, "system_channel_id")?;
    }
    if let Some(Some(id)) = &patch.afk_channel_id {
        check_snowflake(id, "afk_channel_id")?;
    }
    if let Some(timeout) = patch.afk_timeout
        && !(MIN_AFK_TIMEOUT_SECONDS..=MAX_AFK_TIMEOUT_SECONDS).contains(&timeout)
    {
        return Err(RestError::InvalidArgument("afk_timeout"));
    }
    if let Some(level) = patch.default_message_notifications
        && level > 1
    {
        return Err(RestError::InvalidArgument("default_message_notifications"));
    }
    if let Some(level) = patch.verification_level
        && level > 4
    {
        return Err(RestError::InvalidArgument("verification_level"));
    }
    if let Some(level) = patch.explicit_content_filter
        && level > 2
    {
        return Err(RestError::InvalidArgument("explicit_content_filter"));
    }
    if let Some(features) = &patch.features
        && features.len() > MAX_GUILD_FEATURES
    {
        return Err(RestError::InvalidArgument("features"));
    }
    Ok(())
}

/// `GET /guilds/{g}/members` query (`GuildMemberListQuery`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberQuery {
    /// 1..=1000; the server default is 1.
    pub limit: Option<u16>,
    /// User ID cursor: members after this user.
    pub after: Option<String>,
}

impl RestClient {
    /// `POST /guilds` → newly created guild JSON (`GuildResponse`).
    pub async fn create_guild(&self, req: &CreateGuildRequest) -> Result<Value, RestError> {
        validate_create_guild_request(req)?;
        let body = CreateGuildRequest {
            name: req.name.trim().to_owned(),
            icon: req.icon.clone(),
        };
        let body = serde_json::to_value(&body).map_err(|e| RestError::Decode(e.to_string()))?;
        self.request(Method::POST, "/guilds", &[], Some(&body), Auth::Required).await
    }

    /// `PATCH /guilds/{guild_id}` → updated `GuildResponse`.
    pub async fn update_guild(&self, guild_id: &str, patch: &GuildPatch) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        validate_guild_patch(patch)?;
        let body = GuildPatch {
            name: patch.name.as_deref().map(|s| s.trim().to_owned()),
            icon: patch.icon.clone(),
            banner: patch.banner.clone(),
            splash: patch.splash.clone(),
            embed_splash: patch.embed_splash.clone(),
            splash_card_alignment: patch.splash_card_alignment,
            system_channel_id: patch.system_channel_id.clone(),
            system_channel_flags: patch.system_channel_flags,
            afk_channel_id: patch.afk_channel_id.clone(),
            afk_timeout: patch.afk_timeout,
            default_message_notifications: patch.default_message_notifications,
            verification_level: patch.verification_level,
            explicit_content_filter: patch.explicit_content_filter,
            features: patch.features.clone(),
            message_history_cutoff: patch.message_history_cutoff.clone(),
        };
        let body = serde_json::to_value(&body).map_err(|e| RestError::Decode(e.to_string()))?;
        let path = format!("/guilds/{guild_id}");
        self.request(Method::PATCH, &path, &[], Some(&body), Auth::Required).await
    }

    /// `GET /guilds/{g}/members` → `GuildMemberResponse[]`, paged with an `after` user ID cursor.
    pub async fn list_guild_members(&self, guild_id: &str, query: &MemberQuery) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(limit) = query.limit {
            if !(1..=1000).contains(&limit) {
                return Err(RestError::InvalidArgument("member limit must be 1..=1000"));
            }
            params.push(("limit", limit.to_string()));
        }
        if let Some(after) = &query.after {
            check_snowflake(after, "after")?;
            params.push(("after", after.clone()));
        }
        let path = format!("/guilds/{guild_id}/members");
        self.request(Method::GET, &path, &params, None, Auth::Required).await
    }

    /// `DELETE /guilds/{guild_id}/members/{user_id}` (204).
    pub async fn kick_guild_member(
        &self,
        guild_id: &str,
        user_id: &str,
        reason: Option<&str>,
    ) -> Result<(), RestError> {
        check_snowflake(guild_id, "guild_id")?;
        check_snowflake(user_id, "user_id")?;
        if let Some(r) = reason {
            validate_audit_log_reason(r)?;
        }
        let path = format!("/guilds/{guild_id}/members/{user_id}");
        self.request_with_reason(Method::DELETE, &path, &[], None, Auth::Required, reason)
            .await?;
        Ok(())
    }

    /// `PUT /guilds/{guild_id}/bans/{user_id}` (204).
    pub async fn ban_guild_member(
        &self,
        guild_id: &str,
        user_id: &str,
        req: &BanMemberRequest,
    ) -> Result<(), RestError> {
        check_snowflake(guild_id, "guild_id")?;
        check_snowflake(user_id, "user_id")?;
        validate_ban_request(req)?;
        let mut normalized = req.clone();
        normalized.reason = normalized
            .reason
            .as_deref()
            .map(normalize_audit_log_reason)
            .filter(|s| !s.is_empty());
        let body = serde_json::to_value(&normalized).map_err(|err| RestError::Decode(err.to_string()))?;
        let path = format!("/guilds/{guild_id}/bans/{user_id}");
        self.request_with_reason(
            Method::PUT,
            &path,
            &[],
            Some(&body),
            Auth::Required,
            normalized.reason.as_deref(),
        )
        .await?;
        Ok(())
    }

    /// `DELETE /guilds/{guild_id}/bans/{user_id}` (204).
    pub async fn unban_guild_member(
        &self,
        guild_id: &str,
        user_id: &str,
        reason: Option<&str>,
    ) -> Result<(), RestError> {
        check_snowflake(guild_id, "guild_id")?;
        check_snowflake(user_id, "user_id")?;
        if let Some(r) = reason {
            validate_audit_log_reason(r)?;
        }
        let path = format!("/guilds/{guild_id}/bans/{user_id}");
        self.request_with_reason(Method::DELETE, &path, &[], None, Auth::Required, reason)
            .await?;
        Ok(())
    }

    /// `GET /guilds/{guild_id}/bans` → `Vec<GuildBanEntry>`.
    pub async fn list_guild_bans(&self, guild_id: &str) -> Result<Vec<GuildBanEntry>, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/guilds/{guild_id}/bans");
        let val = self.request(Method::GET, &path, &[], None, Auth::Required).await?;
        serde_json::from_value(val).map_err(|err| RestError::Decode(err.to_string()))
    }

    /// `POST /guilds/{guild_id}/members-search` (needs MANAGE_GUILD, MANAGE_ROLES, MANAGE_NICKNAMES,
    /// BAN_MEMBERS, MODERATE_MEMBERS or KICK_MEMBERS).
    pub async fn search_guild_members(
        &self,
        guild_id: &str,
        req: &GuildMemberSearchRequest,
    ) -> Result<GuildMemberSearchResponse, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        validate_member_search_request(req)?;
        let body = serde_json::to_value(req).map_err(|err| RestError::Decode(err.to_string()))?;
        let path = format!("/guilds/{guild_id}/members-search");
        let val = self.request(Method::POST, &path, &[], Some(&body), Auth::Required).await?;
        serde_json::from_value(val).map_err(|err| RestError::Decode(err.to_string()))
    }

    /// `PATCH /guilds/{guild_id}/members/{user_id}` → updated `GuildMemberResponse`.
    pub async fn update_guild_member(
        &self,
        guild_id: &str,
        user_id: &str,
        patch: &GuildMemberPatch,
        reason: Option<&str>,
    ) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        check_snowflake(user_id, "user_id")?;
        if let Some(r) = reason {
            validate_audit_log_reason(r)?;
        }
        let body = normalized_member_patch_json(patch)?;
        let path = format!("/guilds/{guild_id}/members/{user_id}");
        self.request_with_reason(Method::PATCH, &path, &[], Some(&body), Auth::Required, reason)
            .await
    }

    /// `PATCH /guilds/{guild_id}/members/@me` → updated `GuildMemberResponse` (nick only).
    pub async fn update_own_guild_member(
        &self,
        guild_id: &str,
        patch: &GuildMemberPatch,
    ) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        if patch.communication_disabled_until.is_some() || patch.timeout_reason.is_some() {
            return Err(RestError::InvalidArgument("communication_disabled_until"));
        }
        let body = normalized_member_patch_json(patch)?;
        let path = format!("/guilds/{guild_id}/members/@me");
        self.request(Method::PATCH, &path, &[], Some(&body), Auth::Required).await
    }

    /// `GET /guilds/{guild_id}/vanity-url` -> `{ code, uses }`.
    pub async fn get_guild_vanity_url(&self, guild_id: &str) -> Result<GuildVanityUrl, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/guilds/{guild_id}/vanity-url");
        let value = self.request(Method::GET, &path, &[], None, Auth::Required).await?;
        serde_json::from_value(value).map_err(|e| RestError::Decode(format!("vanity url: {e}")))
    }

    /// `PATCH /guilds/{guild_id}/vanity-url` with `{ code }` (null removes it).
    pub async fn update_guild_vanity_url(
        &self,
        guild_id: &str,
        code: Option<&str>,
    ) -> Result<Option<String>, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        if let Some(c) = code
            && !validate_vanity_code(c)
        {
            return Err(RestError::InvalidArgument("code"));
        }
        let path = format!("/guilds/{guild_id}/vanity-url");
        let body = serde_json::json!({ "code": code });
        let value = self.request(Method::PATCH, &path, &[], Some(&body), Auth::Required).await?;
        Ok(value.get("code").and_then(Value::as_str).map(str::to_owned))
    }

    /// `GET /guilds/{guild_id}/audit-logs` with optional `before`, `action_type`, and `limit` (1..=100).
    pub async fn list_guild_audit_logs(
        &self,
        guild_id: &str,
        before: Option<&str>,
        action_type: Option<u16>,
        limit: u8,
    ) -> Result<GuildAuditLogPage, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let mut query = vec![("limit", limit.clamp(1, 100).to_string())];
        if let Some(before) = before {
            check_snowflake(before, "before")?;
            query.push(("before", before.to_owned()));
        }
        if let Some(action_type) = action_type {
            query.push(("action_type", action_type.to_string()));
        }
        let path = format!("/guilds/{guild_id}/audit-logs");
        let value = self.request(Method::GET, &path, &query, None, Auth::Required).await?;
        parse_guild_audit_log_page(&value)
    }

    /// `GET /guilds/{guild_id}/webhooks` -> `Vec<GuildWebhook>`.
    pub async fn list_guild_webhooks(&self, guild_id: &str) -> Result<Vec<GuildWebhook>, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/guilds/{guild_id}/webhooks");
        let value = self.request(Method::GET, &path, &[], None, Auth::Required).await?;
        serde_json::from_value(value).map_err(|e| RestError::Decode(format!("guild webhooks: {e}")))
    }

    /// `POST /channels/{channel_id}/webhooks` with `{ name }`.
    pub async fn create_channel_webhook(&self, channel_id: &str, name: &str) -> Result<GuildWebhook, RestError> {
        check_snowflake(channel_id, "channel_id")?;
        let trimmed = name.trim();
        let len = trimmed.chars().count();
        if !(1..=80).contains(&len) {
            return Err(RestError::InvalidArgument("name"));
        }
        let path = format!("/channels/{channel_id}/webhooks");
        let body = serde_json::json!({ "name": trimmed });
        let value = self.request(Method::POST, &path, &[], Some(&body), Auth::Required).await?;
        serde_json::from_value(value).map_err(|e| RestError::Decode(format!("webhook create: {e}")))
    }

    /// `PATCH /webhooks/{webhook_id}` with `{ name }`.
    pub async fn update_webhook(&self, webhook_id: &str, name: &str) -> Result<GuildWebhook, RestError> {
        check_snowflake(webhook_id, "webhook_id")?;
        let trimmed = name.trim();
        let len = trimmed.chars().count();
        if !(1..=80).contains(&len) {
            return Err(RestError::InvalidArgument("name"));
        }
        let path = format!("/webhooks/{webhook_id}");
        let body = serde_json::json!({ "name": trimmed });
        let value = self.request(Method::PATCH, &path, &[], Some(&body), Auth::Required).await?;
        serde_json::from_value(value).map_err(|e| RestError::Decode(format!("webhook update: {e}")))
    }
}

/// Guild webhook summary (`WebhookResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GuildWebhook {
    pub id: String,
    pub channel_id: String,
    pub name: String,
    #[serde(default)]
    pub token: Option<String>,
}

/// One changed field in an audit log entry (`AuditLogChangeSchema`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AuditLogChange {
    pub key: String,
    #[serde(default)]
    pub old_value: Option<Value>,
    #[serde(default)]
    pub new_value: Option<Value>,
}

/// One row from `GET /guilds/{guild_id}/audit-logs` (`GuildAuditLogEntryResponse`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GuildAuditLogEntry {
    pub id: String,
    pub action_type: u16,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub changes: Vec<AuditLogChange>,
}

/// Parsed page of audit log entries paired with actor display names (`users`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GuildAuditLogPage {
    pub entries: Vec<GuildAuditLogEntry>,
    pub users: std::collections::BTreeMap<String, String>,
}

/// Human-readable label for all `AuditLogActionType` values.
pub fn audit_log_action_label(action_type: u16) -> &'static str {
    match action_type {
        1 => "Community updated",
        10 => "Channel created",
        11 => "Channel updated",
        12 => "Channel deleted",
        13 => "Permission overwrite created",
        14 => "Permission overwrite updated",
        15 => "Permission overwrite deleted",
        20 => "Member kicked",
        21 => "Members pruned",
        22 => "Member banned",
        23 => "Member unbanned",
        24 => "Member updated",
        25 => "Member roles updated",
        26 => "Member moved",
        27 => "Member disconnected",
        28 => "Bot added",
        30 => "Role created",
        31 => "Role updated",
        32 => "Role deleted",
        40 => "Invite created",
        41 => "Invite updated",
        42 => "Invite deleted",
        50 => "Webhook created",
        51 => "Webhook updated",
        52 => "Webhook deleted",
        60 => "Emoji created",
        61 => "Emoji updated",
        62 => "Emoji deleted",
        72 => "Message deleted",
        73 => "Messages bulk deleted",
        74 => "Message pinned",
        75 => "Message unpinned",
        90 => "Sticker created",
        91 => "Sticker updated",
        92 => "Sticker deleted",
        110 => "Thread created",
        111 => "Thread updated",
        112 => "Thread deleted",
        _ => "Action",
    }
}

/// Parses `GuildAuditLogListResponse` into entries and a `user_id -> display_name` map.
pub fn parse_guild_audit_log_page(value: &Value) -> Result<GuildAuditLogPage, RestError> {
    let entries_val = value
        .get("audit_log_entries")
        .ok_or_else(|| RestError::Decode("missing audit_log_entries".to_owned()))?;
    let entries: Vec<GuildAuditLogEntry> = serde_json::from_value(entries_val.clone())
        .map_err(|e| RestError::Decode(format!("audit_log_entries: {e}")))?;
    let mut users = std::collections::BTreeMap::new();
    if let Some(list) = value.get("users").and_then(Value::as_array) {
        for user in list {
            let Some(id) = user.get("id").and_then(Value::as_str) else { continue };
            let name = user
                .get("global_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| user.get("username").and_then(Value::as_str))
                .unwrap_or(id);
            users.insert(id.to_owned(), name.to_owned());
        }
    }
    Ok(GuildAuditLogPage { entries, users })
}

/// Custom guild invite code metadata (`GuildVanityURLResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GuildVanityUrl {
    pub code: Option<String>,
    #[serde(default)]
    pub uses: i32,
}

/// `VanityURLCodeType`: 2..=32 ASCII alphanumeric characters or hyphens.
pub fn validate_vanity_code(code: &str) -> bool {
    (2..=32).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn normalized_member_patch_json(patch: &GuildMemberPatch) -> Result<Value, RestError> {
    validate_member_patch(patch)?;
    let mut normalized = patch.clone();
    if let Some(Some(nick)) = &normalized.nick {
        normalized.nick = Some(Some(nick.trim().to_owned()));
    }
    if let Some(Some(bio)) = &normalized.bio {
        normalized.bio = Some(Some(bio.trim().to_owned()));
    }
    if let Some(Some(pronouns)) = &normalized.pronouns {
        normalized.pronouns = Some(Some(pronouns.trim().to_owned()));
    }
    if let Some(Some(until)) = &normalized.communication_disabled_until {
        normalized.communication_disabled_until = Some(Some(until.trim().to_owned()));
    }
    normalized.timeout_reason = normalized
        .timeout_reason
        .as_deref()
        .map(normalize_audit_log_reason)
        .filter(|s| !s.is_empty());
    if let Some(connection_id) = &normalized.connection_id {
        normalized.connection_id = Some(connection_id.trim().to_owned());
    }
    serde_json::to_value(&normalized).map_err(|err| RestError::Decode(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn member_search_body_validation_and_response_decode() {
        let req = GuildMemberSearchRequest {
            query: Some("ann".into()),
            limit: 10,
            offset: 20,
            role_ids: vec!["5".into()],
            sort_by: Some("joinedAt"),
            sort_order: Some("desc"),
        };
        assert!(validate_member_search_request(&req).is_ok());
        assert_eq!(
            serde_json::to_value(&req).unwrap(),
            json!({ "query": "ann", "limit": 10, "offset": 20, "role_ids": ["5"], "sort_by": "joinedAt", "sort_order": "desc" })
        );
        assert_eq!(
            serde_json::to_value(GuildMemberSearchRequest::default()).unwrap(),
            json!({ "limit": 25, "offset": 0 })
        );
        let too_many = GuildMemberSearchRequest { limit: 101, ..Default::default() };
        assert!(matches!(validate_member_search_request(&too_many), Err(RestError::InvalidArgument("limit"))));
        let long = GuildMemberSearchRequest { query: Some("a".repeat(101)), ..Default::default() };
        assert!(matches!(validate_member_search_request(&long), Err(RestError::InvalidArgument("query"))));
        let bad_role = GuildMemberSearchRequest { role_ids: vec!["x".into()], ..Default::default() };
        assert!(matches!(validate_member_search_request(&bad_role), Err(RestError::InvalidArgument("role_ids"))));

        let resp: GuildMemberSearchResponse = serde_json::from_value(json!({
            "guild_id": "1", "page_result_count": 1, "total_result_count": 7, "indexing": false,
            "members": [{
                "id": "1:2", "guild_id": "1", "user_id": "2", "username": "ann", "discriminator": "0001",
                "global_name": "Ann G", "nickname": null, "role_ids": ["5"], "joined_at": 1_700_000_000,
                "is_bot": false, "supplemental": { "join_source_type": null, "source_invite_code": null, "inviter_id": null }
            }]
        }))
        .unwrap();
        assert_eq!(resp.total_result_count, 7);
        assert_eq!(resp.members[0].display_name(), "Ann G");
        assert_eq!(resp.members[0].role_ids, vec!["5".to_owned()]);
    }

    #[test]
    fn validates_ban_reason_nickname_and_timeout_bounds() {
        assert!(validate_ban_request(&BanMemberRequest::default()).is_ok());
        assert!(matches!(
            validate_ban_request(&BanMemberRequest {
                delete_message_seconds: Some(MAX_BAN_DELETE_MESSAGE_SECONDS + 1),
                ..Default::default()
            }),
            Err(RestError::InvalidArgument("delete_message_seconds"))
        ));
        assert!(matches!(
            validate_ban_request(&BanMemberRequest {
                ban_duration_seconds: Some(MIN_TEMP_BAN_DURATION_SECONDS - 1),
                ..Default::default()
            }),
            Err(RestError::InvalidArgument("ban_duration_seconds"))
        ));
        assert!(matches!(
            validate_ban_request(&BanMemberRequest {
                ban_duration_seconds: Some(MAX_TEMP_BAN_DURATION_SECONDS + 1),
                ..Default::default()
            }),
            Err(RestError::InvalidArgument("ban_duration_seconds"))
        ));
        assert!(validate_ban_request(&BanMemberRequest {
            ban_duration_seconds: Some(0),
            reason: Some("😀".repeat(256)),
            ..Default::default()
        })
        .is_ok());
        assert!(validate_audit_log_reason(&format!("\u{000C}{}\u{202E} ", "😀".repeat(256))).is_ok());
        assert_eq!(normalize_audit_log_reason(" \u{000C}spam\u{202E} "), "spam");
        assert!(matches!(
            validate_audit_log_reason(&"😀".repeat(257)),
            Err(RestError::InvalidArgument("reason"))
        ));

        assert!(matches!(
            validate_member_patch(&GuildMemberPatch::default()),
            Err(RestError::InvalidArgument("patch"))
        ));
        assert!(matches!(
            validate_member_patch(&GuildMemberPatch { nick: Some(Some("   ".into())), ..Default::default() }),
            Err(RestError::InvalidArgument("nick"))
        ));
        assert!(matches!(
            validate_member_patch(&GuildMemberPatch {
                nick: Some(Some("😀".repeat(17))),
                ..Default::default()
            }),
            Err(RestError::InvalidArgument("nick"))
        ));
        let clear_nick = GuildMemberPatch { nick: Some(None), ..Default::default() };
        assert!(validate_member_patch(&clear_nick).is_ok());
        assert_eq!(serde_json::to_value(&clear_nick).unwrap(), json!({ "nick": null }));

        let bad_ts = GuildMemberPatch {
            communication_disabled_until: Some(Some("not-a-timestamp".into())),
            ..Default::default()
        };
        assert!(matches!(
            validate_member_patch(&bad_ts),
            Err(RestError::InvalidArgument("communication_disabled_until"))
        ));
        let clear_timeout = GuildMemberPatch {
            communication_disabled_until: Some(None),
            ..Default::default()
        };
        assert_eq!(serde_json::to_value(&clear_timeout).unwrap(), json!({ "communication_disabled_until": null }));

        let server_mute = GuildMemberPatch { mute: Some(true), deaf: Some(false), ..Default::default() };
        assert!(validate_member_patch(&server_mute).is_ok());
        assert_eq!(serde_json::to_value(&server_mute).unwrap(), json!({ "mute": true, "deaf": false }));

        let move_voice = GuildMemberPatch {
            channel_id: Some(Some(Snowflake(42))),
            connection_id: Some("conn-1".into()),
            ..Default::default()
        };
        assert!(validate_member_patch(&move_voice).is_ok());
        assert_eq!(
            serde_json::to_value(&move_voice).unwrap(),
            json!({ "channel_id": "42", "connection_id": "conn-1" })
        );

        let disconnect_voice = GuildMemberPatch {
            channel_id: Some(None),
            connection_id: Some("conn-1".into()),
            ..Default::default()
        };
        assert!(validate_member_patch(&disconnect_voice).is_ok());
        assert_eq!(
            serde_json::to_value(&disconnect_voice).unwrap(),
            json!({ "channel_id": null, "connection_id": "conn-1" })
        );

        let bad_conn = GuildMemberPatch { connection_id: Some("   ".into()), ..Default::default() };
        assert!(matches!(validate_member_patch(&bad_conn), Err(RestError::InvalidArgument("connection_id"))));
    }

    #[test]
    fn validates_guild_icon_data_url_and_patch_body() {
        let valid_icon = "data:image/png;base64,iVBORw0KGgo=".to_owned();
        let req = CreateGuildRequest { name: "Test".into(), icon: Some(valid_icon.clone()) };
        assert!(validate_create_guild_request(&req).is_ok());

        let bad_req = CreateGuildRequest { name: "Test".into(), icon: Some("https://example.com/a.png".into()) };
        assert!(matches!(validate_create_guild_request(&bad_req), Err(RestError::InvalidArgument("icon"))));

        let set_icon = GuildPatch { icon: Some(Some(valid_icon.clone())), ..Default::default() };
        assert!(validate_guild_patch(&set_icon).is_ok());
        assert_eq!(serde_json::to_value(&set_icon).unwrap(), json!({ "icon": valid_icon }));

        let clear_icon = GuildPatch { icon: Some(None), ..Default::default() };
        assert!(validate_guild_patch(&clear_icon).is_ok());
        assert_eq!(serde_json::to_value(&clear_icon).unwrap(), json!({ "icon": null }));

        let wide = GuildPatch {
            banner: Some(Some(valid_icon.clone())),
            splash: Some(None),
            embed_splash: Some(Some(valid_icon.clone())),
            ..Default::default()
        };
        assert!(validate_guild_patch(&wide).is_ok());
        assert_eq!(
            serde_json::to_value(&wide).unwrap(),
            json!({ "banner": valid_icon, "splash": null, "embed_splash": valid_icon })
        );
        let history = GuildPatch { message_history_cutoff: Some(Some("2026-11-01T12:30:00.000Z".to_owned())), ..Default::default() };
        assert!(validate_guild_patch(&history).is_ok());
        assert_eq!(serde_json::to_value(&history).unwrap(), json!({ "message_history_cutoff": "2026-11-01T12:30:00.000Z" }));
        let history_off = GuildPatch { message_history_cutoff: Some(None), ..Default::default() };
        assert!(validate_guild_patch(&history_off).is_ok());
        assert_eq!(serde_json::to_value(&history_off).unwrap(), json!({ "message_history_cutoff": null }));
        let bad_history = GuildPatch { message_history_cutoff: Some(Some("yesterday".to_owned())), ..Default::default() };
        assert!(matches!(validate_guild_patch(&bad_history), Err(RestError::InvalidArgument("message_history_cutoff"))));
        let aligned = GuildPatch { splash_card_alignment: Some(2), ..Default::default() };
        assert!(validate_guild_patch(&aligned).is_ok());
        assert_eq!(serde_json::to_value(&aligned).unwrap(), json!({ "splash_card_alignment": 2 }));
        let bad_alignment = GuildPatch { splash_card_alignment: Some(3), ..Default::default() };
        assert!(matches!(validate_guild_patch(&bad_alignment), Err(RestError::InvalidArgument("splash_card_alignment"))));
        let bad_banner = GuildPatch { banner: Some(Some("not-a-data-url".into())), ..Default::default() };
        assert!(matches!(validate_guild_patch(&bad_banner), Err(RestError::InvalidArgument("banner"))));

        let full = GuildPatch {
            system_channel_id: Some(Some("123".into())),
            system_channel_flags: Some(SUPPRESS_JOIN_NOTIFICATIONS_FLAG),
            afk_channel_id: Some(None),
            afk_timeout: Some(300),
            default_message_notifications: Some(1),
            features: Some(vec!["INVITES_DISABLED".into()]),
            ..Default::default()
        };
        assert!(validate_guild_patch(&full).is_ok());
        assert_eq!(
            serde_json::to_value(&full).unwrap(),
            json!({
                "system_channel_id": "123",
                "system_channel_flags": 1,
                "afk_channel_id": null,
                "afk_timeout": 300,
                "default_message_notifications": 1,
                "features": ["INVITES_DISABLED"]
            })
        );
        assert!(matches!(
            validate_guild_patch(&GuildPatch { afk_timeout: Some(30), ..Default::default() }),
            Err(RestError::InvalidArgument("afk_timeout"))
        ));
        assert!(matches!(
            validate_guild_patch(&GuildPatch { default_message_notifications: Some(2), ..Default::default() }),
            Err(RestError::InvalidArgument("default_message_notifications"))
        ));
        assert!(matches!(
            validate_guild_patch(&GuildPatch { verification_level: Some(5), ..Default::default() }),
            Err(RestError::InvalidArgument("verification_level"))
        ));
        assert!(matches!(
            validate_guild_patch(&GuildPatch { explicit_content_filter: Some(3), ..Default::default() }),
            Err(RestError::InvalidArgument("explicit_content_filter"))
        ));
    }

    #[test]
    fn vanity_url_code_validation_and_rest_guards() {
        assert!(validate_vanity_code("my-guild-1"));
        assert!(validate_vanity_code("ab"));
        assert!(!validate_vanity_code("a"));
        assert!(!validate_vanity_code(&"x".repeat(33)));
        assert!(!validate_vanity_code("bad_code"));
        assert!(!validate_vanity_code("has space"));

        use crate::rest::client::{ClientIdentity, RestConfig};
        use crate::rest::discovery::Endpoints;
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let endpoints = Endpoints {
            api_code_version: 1,
            api: "https://example.invalid/api".to_owned(),
            gateway: "wss://example.invalid/gw".to_owned(),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: "https://example.invalid".to_owned(),
            document: json!({}),
        };
        let client = RestClient::new(RestConfig::new(&endpoints, ClientIdentity::default())).unwrap();
        rt.block_on(async {
            assert!(matches!(
                client.get_guild_vanity_url("not-a-id").await,
                Err(RestError::InvalidArgument("guild_id"))
            ));
            assert!(matches!(
                client.update_guild_vanity_url("123", Some("bad_code")).await,
                Err(RestError::InvalidArgument("code"))
            ));
        });
    }

    #[test]
    fn audit_log_parsing_and_action_labels() {
        let payload = json!({
            "audit_log_entries": [{
                "id": "500",
                "action_type": 22,
                "user_id": "1",
                "target_id": "2",
                "reason": "spam",
                "changes": [{ "key": "name", "old_value": "a", "new_value": "b" }]
            }],
            "users": [
                { "id": "1", "username": "mod", "global_name": "Mod One" },
                { "id": "2", "username": "spammer" }
            ]
        });
        let page = parse_guild_audit_log_page(&payload).unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].id, "500");
        assert_eq!(audit_log_action_label(page.entries[0].action_type), "Member banned");
        assert_eq!(audit_log_action_label(112), "Thread deleted");
        assert_eq!(audit_log_action_label(999), "Action");
        assert_eq!(page.users.get("1").map(String::as_str), Some("Mod One"));
        assert_eq!(page.users.get("2").map(String::as_str), Some("spammer"));
    }

    #[test]
    fn webhook_rest_validation_and_parsing() {
        let parsed: GuildWebhook = serde_json::from_value(json!({
            "id": "900",
            "channel_id": "10",
            "name": "Deploy Hook",
            "token": "secret-tok"
        }))
        .unwrap();
        assert_eq!(parsed.id, "900");
        assert_eq!(parsed.channel_id, "10");
        assert_eq!(parsed.name, "Deploy Hook");
        assert_eq!(parsed.token.as_deref(), Some("secret-tok"));

        use crate::rest::client::{ClientIdentity, RestConfig};
        use crate::rest::discovery::Endpoints;
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let endpoints = Endpoints {
            api_code_version: 1,
            api: "https://example.invalid/api".to_owned(),
            gateway: "wss://example.invalid/gw".to_owned(),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: "https://example.invalid".to_owned(),
            document: json!({}),
        };
        let client = RestClient::new(RestConfig::new(&endpoints, ClientIdentity::default())).unwrap();
        rt.block_on(async {
            assert!(matches!(
                client.list_guild_webhooks("bad").await,
                Err(RestError::InvalidArgument("guild_id"))
            ));
            assert!(matches!(
                client.create_channel_webhook("10", "   ").await,
                Err(RestError::InvalidArgument("name"))
            ));
            assert!(matches!(
                client.update_webhook("900", &"a".repeat(81)).await,
                Err(RestError::InvalidArgument("name"))
            ));
        });
    }
}
