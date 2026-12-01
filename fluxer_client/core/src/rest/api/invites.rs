//! Invite endpoints. Route: `fluxer_api/src/api/invite/InviteController.ts`.

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{check_snowflake, encode_uri_component};
use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;
use crate::state::{Snowflake, User};

/// Limits like `MAX_INVITE_USES` are enforced by the server; only obviously
/// bad input is rejected here.
const MAX_INVITE_CODE_BYTES: usize = 64;
/// `LimitConstants.ts:44`: maximum invite max_age in seconds (7 days).
pub const MAX_INVITE_AGE_SECONDS: u32 = 604_800;
/// `LimitConstants.ts:43`: maximum invite max_uses.
pub const MAX_INVITE_USES: u32 = 100;

/// Entry returned by `GET /guilds/{g}/invites` or `GET /channels/{c}/invites`
/// (`GuildInviteMetadataResponse`, `InviteSchemas.ts:70-79`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuildInviteMetadata {
    pub code: String,
    #[serde(default)]
    pub uses: u32,
    #[serde(default)]
    pub max_uses: u32,
    #[serde(default)]
    pub max_age: u32,
    #[serde(default)]
    pub temporary: bool,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub inviter: Option<User>,
    #[serde(default)]
    pub channel_id: Option<Snowflake>,
    #[serde(default)]
    pub channel_name: Option<String>,
}

/// Parses `GET /guilds/{g}/invites` JSON array into [`GuildInviteMetadata`] entries.
pub fn parse_guild_invites(val: &Value) -> Vec<GuildInviteMetadata> {
    let Some(arr) = val.as_array() else { return Vec::new() };
    arr.iter()
        .filter_map(|item| {
            let code = item.get("code").and_then(Value::as_str)?.to_owned();
            if code.is_empty() {
                return None;
            }
            let uses = item.get("uses").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
            let max_uses = item.get("max_uses").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
            let max_age = item.get("max_age").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
            let temporary = item.get("temporary").and_then(Value::as_bool).unwrap_or(false);
            let created_at = item.get("created_at").and_then(Value::as_str).map(str::to_owned);
            let expires_at = item.get("expires_at").and_then(Value::as_str).map(str::to_owned);
            let inviter = item.get("inviter").and_then(|v| serde_json::from_value::<User>(v.clone()).ok());
            let channel_id = item
                .get("channel")
                .and_then(|c| c.get("id"))
                .and_then(Value::as_str)
                .and_then(Snowflake::parse);
            let channel_name = item
                .get("channel")
                .and_then(|c| c.get("name"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(GuildInviteMetadata {
                code,
                uses,
                max_uses,
                max_age,
                temporary,
                created_at,
                expires_at,
                inviter,
                channel_id,
                channel_name,
            })
        })
        .collect()
}

/// `ChannelInviteCreateRequest`. `None` fields are omitted so the server
/// defaults apply (0 = unlimited / never, `unique` false, `temporary` false).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateInviteRequest {
    /// Seconds before expiry; 0 for never.
    pub max_age: Option<u32>,
    /// Maximum uses; 0 for unlimited.
    pub max_uses: Option<u32>,
    pub temporary: Option<bool>,
    /// Create a new invite instead of reusing an existing one.
    pub unique: Option<bool>,
}

fn invite_path(code: &str) -> Result<String, RestError> {
    if code.is_empty() || code.len() > MAX_INVITE_CODE_BYTES || code.chars().any(char::is_control) {
        return Err(RestError::InvalidArgument("invite code"));
    }
    Ok(format!("/invites/{}", encode_uri_component(code)))
}

impl RestClient {
    /// `GET /invites/{code}` → invite with `approximate_member_count` /
    /// `approximate_presence_count` for guild invites.
    pub async fn get_invite(&self, code: &str) -> Result<Value, RestError> {
        let path = invite_path(code)?;
        self.request(Method::GET, &path, &[], None, Auth::Required).await
    }

    /// `POST /invites/{code}` (no body) → the invite; the guild arrives over
    /// the gateway as `GUILD_CREATE`.
    pub async fn accept_invite(&self, code: &str) -> Result<Value, RestError> {
        let path = invite_path(code)?;
        self.request(Method::POST, &path, &[], None, Auth::Required).await
    }

    /// `POST /channels/{c}/invites` → `InviteMetadataResponse`.
    pub async fn create_channel_invite(
        &self,
        channel_id: &str,
        request: &CreateInviteRequest,
    ) -> Result<Value, RestError> {
        check_snowflake(channel_id, "channel_id")?;
        let mut body = Map::new();
        if let Some(v) = request.max_age {
            body.insert("max_age".into(), json!(v));
        }
        if let Some(v) = request.max_uses {
            body.insert("max_uses".into(), json!(v));
        }
        if let Some(v) = request.temporary {
            body.insert("temporary".into(), json!(v));
        }
        if let Some(v) = request.unique {
            body.insert("unique".into(), json!(v));
        }
        let path = format!("/channels/{channel_id}/invites");
        self.request(Method::POST, &path, &[], Some(&Value::Object(body)), Auth::Required).await
    }

    /// `DELETE /invites/{code}` (204).
    pub async fn delete_invite(&self, code: &str) -> Result<(), RestError> {
        let path = invite_path(code)?;
        self.request(Method::DELETE, &path, &[], None, Auth::Required).await?;
        Ok(())
    }

    /// `GET /guilds/{g}/invites` → `InviteMetadataResponse[]`.
    pub async fn list_guild_invites(&self, guild_id: &str) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/guilds/{guild_id}/invites");
        self.request(Method::GET, &path, &[], None, Auth::Required).await
    }

    /// `GET /channels/{c}/invites` → `InviteMetadataResponse[]`.
    pub async fn list_channel_invites(&self, channel_id: &str) -> Result<Value, RestError> {
        check_snowflake(channel_id, "channel_id")?;
        let path = format!("/channels/{channel_id}/invites");
        self.request(Method::GET, &path, &[], None, Auth::Required).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_guild_invites_metadata() {
        let raw = json!([
            {
                "code": "abc123",
                "uses": 3,
                "max_uses": 10,
                "max_age": 3600,
                "temporary": true,
                "created_at": "2026-12-01T10:00:00Z",
                "expires_at": "2026-12-01T11:00:00Z",
                "inviter": { "id": "42", "username": "alice", "discriminator": "0001" },
                "channel": { "id": "77", "name": "general" }
            },
            {
                "code": "",
                "uses": 0
            }
        ]);
        let invites = parse_guild_invites(&raw);
        assert_eq!(invites.len(), 1);
        let inv = &invites[0];
        assert_eq!(inv.code, "abc123");
        assert_eq!(inv.uses, 3);
        assert_eq!(inv.max_uses, 10);
        assert_eq!(inv.max_age, 3600);
        assert!(inv.temporary);
        assert_eq!(inv.channel_id, Some(Snowflake(77)));
        assert_eq!(inv.channel_name.as_deref(), Some("general"));
        assert_eq!(inv.inviter.as_ref().map(|u| u.username.as_str()), Some("alice"));
    }
}
