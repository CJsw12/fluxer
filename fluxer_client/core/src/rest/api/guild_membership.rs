//! Leaving a guild. Route: `fluxer_api/src/api/guild/controllers/GuildBaseController.ts`
//! (`leave_guild`); web caller: `GuildCommands.ts::leave`.

use reqwest::Method;
use serde_json::{Value, json};

use super::check_snowflake;
use crate::rest::client::{Auth, RequestOptions, RestClient};
use crate::rest::error::RestError;

/// Keeps only allowlisted error codes when `delete_messages` is true so a password
/// reflected in an unexpected error code, message, or field error cannot leak via Display/Debug.
fn sanitize_leave_guild_error(err: RestError, delete_messages: bool) -> RestError {
    if !delete_messages {
        return err;
    }
    match err {
        RestError::Api(mut api) => {
            if !matches!(
                api.code.as_str(),
                "INVALID_PASSWORD"
                    | "INVALID_CREDENTIALS"
                    | "WRONG_PASSWORD"
                    | "SUDO_MODE_REQUIRED"
                    | "SUDO_REQUIRED"
                    | "REAUTHENTICATION_REQUIRED"
                    | "SINGLE_COMMUNITY_CANNOT_LEAVE"
                    | "UNKNOWN_GUILD"
                    | "GUILD_LEFT_MESSAGE_CLEANUP_FAILED"
            ) {
                api.code = "API_ERROR".to_owned();
            }
            api.message.clear();
            api.errors.clear();
            api.body = Value::Null;
            RestError::Api(api)
        }
        other => other,
    }
}

impl RestClient {
    /// `DELETE /users/@me/guilds/{g}` (204), or
    /// `DELETE /users/@me/guilds/{g}/leave-and-delete-messages` when
    /// `delete_messages` is true. The dedicated route never falls back to the
    /// legacy `?delete_messages=true` request; older servers also verified
    /// sudo, but deleted messages before validating whether the caller could
    /// leave the guild.
    pub async fn leave_guild(&self, guild_id: &str, delete_messages: bool) -> Result<(), RestError> {
        self.leave_guild_guarded(guild_id, delete_messages, None, None, None).await
    }

    /// `DELETE /users/@me/guilds/{g}` (204) or
    /// `DELETE /users/@me/guilds/{g}/leave-and-delete-messages` (204) with
    /// optional sudo password (only sent when `delete_messages` is `true`),
    /// pinned to `expected_token_gen` and `should_send`.
    pub async fn leave_guild_guarded(
        &self,
        guild_id: &str,
        delete_messages: bool,
        password: Option<&str>,
        expected_token_gen: Option<u64>,
        should_send: Option<&(dyn Fn() -> bool + Send + Sync)>,
    ) -> Result<(), RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = if delete_messages {
            format!("/users/@me/guilds/{guild_id}/leave-and-delete-messages")
        } else {
            format!("/users/@me/guilds/{guild_id}")
        };
        let query: Vec<(&str, String)> = Vec::new();
        let body = if delete_messages {
            Some(match password.filter(|p| !p.is_empty()) {
                Some(pwd) => json!({ "password": pwd }),
                None => json!({}),
            })
        } else {
            None
        };
        let options = RequestOptions {
            expected_token_generation: expected_token_gen,
            should_send,
            sensitive_response: delete_messages,
            disable_redirects: true,
            ..RequestOptions::default()
        };
        let _: Value = self
            .request_with(Method::DELETE, &path, &query, body.as_ref(), Auth::Required, options)
            .await
            .map_err(|err| sanitize_leave_guild_error(err, delete_messages))?;
        Ok(())
    }

    /// `POST /users/@me/guilds/{g}/messages/bulk-delete-mine` (202 Accepted).
    /// Sends optional account password for sudo verification when provided.
    pub async fn bulk_delete_my_guild_messages(
        &self,
        guild_id: &str,
        password: Option<&str>,
    ) -> Result<(), RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let body = match password.map(str::trim).filter(|p| !p.is_empty()) {
            Some(pwd) => json!({ "password": pwd }),
            None => json!({}),
        };
        let path = format!("/users/@me/guilds/{guild_id}/messages/bulk-delete-mine");
        let _: Value = self
            .request(Method::POST, &path, &[], Some(&body), Auth::Required)
            .await?;
        Ok(())
    }
}
