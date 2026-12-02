//! Guild sticker endpoints (`GuildStickerController`).

use reqwest::Method;
use serde_json::{Value, json};

use super::check_snowflake;
use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;

impl RestClient {
    /// `GET /guilds/{guild_id}/stickers` -> `GuildStickerWithUserResponse[]` (raw JSON).
    pub async fn list_guild_stickers(&self, guild_id: &str) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/guilds/{guild_id}/stickers");
        self.request(Method::GET, &path, &[], None, Auth::Required).await
    }

    /// `PATCH /guilds/{guild_id}/stickers/{sticker_id}` with `{ name, description, tags }`
    /// (`GuildStickerCommands.update`; the schema defaults omitted tags to none, so all three are sent).
    pub async fn update_guild_sticker(
        &self,
        guild_id: &str,
        sticker_id: &str,
        name: &str,
        description: &str,
        tags: &[String],
    ) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        check_snowflake(sticker_id, "sticker_id")?;
        let path = format!("/guilds/{guild_id}/stickers/{sticker_id}");
        let mut body = json!({ "name": name, "tags": tags });
        if !description.is_empty() {
            body["description"] = json!(description);
        }
        self.request(Method::PATCH, &path, &[], Some(&body), Auth::Required).await
    }

    /// `DELETE /guilds/{guild_id}/stickers/{sticker_id}` (`GuildStickerCommands.remove`, without `purge`).
    pub async fn delete_guild_sticker(&self, guild_id: &str, sticker_id: &str) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        check_snowflake(sticker_id, "sticker_id")?;
        let path = format!("/guilds/{guild_id}/stickers/{sticker_id}");
        self.request(Method::DELETE, &path, &[], None, Auth::Required).await
    }
}
