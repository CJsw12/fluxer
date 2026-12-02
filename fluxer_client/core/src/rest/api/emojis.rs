//! Guild emoji endpoints (`GuildEmojiController`): cloning an emoji into another guild.

use reqwest::Method;
use serde_json::{Value, json};

use super::check_snowflake;
use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;

/// `POST /guilds/{guild_id}/emojis/clone` path (`Endpoints.ts` `GUILD_EMOJIS_CLONE`).
pub fn clone_emoji_path(guild_id: &str) -> Result<String, RestError> {
    check_snowflake(guild_id, "guild_id")?;
    Ok(format!("/guilds/{guild_id}/emojis/clone"))
}

/// `{ source_emoji_id }` (`GuildEmojiCommands.clone`).
pub fn clone_emoji_body(source_emoji_id: &str) -> Result<Value, RestError> {
    check_snowflake(source_emoji_id, "source_emoji_id")?;
    Ok(json!({ "source_emoji_id": source_emoji_id }))
}

impl RestClient {
    /// `GET /guilds/{guild_id}/emojis` -> `GuildEmojiWithUser[]` (raw JSON).
    pub async fn list_guild_emojis(&self, guild_id: &str) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/guilds/{guild_id}/emojis");
        self.request(Method::GET, &path, &[], None, Auth::Required).await
    }

    /// `POST /guilds/{guild_id}/emojis/bulk` with `{ emojis: [{ name, image }] }` -> `{ success, failed }`
    /// (`GuildEmojiCommands.bulkUpload`); `image` is a base64 data URL.
    pub async fn bulk_create_guild_emojis(&self, guild_id: &str, emojis: &[(String, String)]) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/guilds/{guild_id}/emojis/bulk");
        let body = json!({
            "emojis": emojis.iter().map(|(name, image)| json!({ "name": name, "image": image })).collect::<Vec<_>>(),
        });
        self.request(Method::POST, &path, &[], Some(&body), Auth::Required).await
    }

    /// `PATCH /guilds/{guild_id}/emojis/{emoji_id}` with `{ name }` (`GuildEmojiCommands.update`).
    pub async fn rename_guild_emoji(&self, guild_id: &str, emoji_id: &str, name: &str) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        check_snowflake(emoji_id, "emoji_id")?;
        let path = format!("/guilds/{guild_id}/emojis/{emoji_id}");
        self.request(Method::PATCH, &path, &[], Some(&json!({ "name": name })), Auth::Required).await
    }

    /// `DELETE /guilds/{guild_id}/emojis/{emoji_id}` (`GuildEmojiCommands.remove`, without `purge`).
    pub async fn delete_guild_emoji(&self, guild_id: &str, emoji_id: &str) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        check_snowflake(emoji_id, "emoji_id")?;
        let path = format!("/guilds/{guild_id}/emojis/{emoji_id}");
        self.request(Method::DELETE, &path, &[], None, Auth::Required).await
    }

    /// Clones `source_emoji_id` into `guild_id` (needs `MANAGE_EXPRESSIONS` there, a free slot and a clonable source).
    pub async fn clone_guild_emoji(&self, guild_id: &str, source_emoji_id: &str) -> Result<Value, RestError> {
        let path = clone_emoji_path(guild_id)?;
        let body = clone_emoji_body(source_emoji_id)?;
        self.request(Method::POST, &path, &[], Some(&body), Auth::Required).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_request_uses_the_official_path_and_body() {
        assert_eq!(clone_emoji_path("123").unwrap(), "/guilds/123/emojis/clone");
        assert_eq!(clone_emoji_body("456").unwrap(), json!({ "source_emoji_id": "456" }));
        assert!(clone_emoji_path("../x").is_err());
        assert!(clone_emoji_body("not-a-number").is_err());
    }
}
