//! Guild sticker endpoints (`GuildStickerController`).

use reqwest::Method;
use serde_json::Value;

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
}
