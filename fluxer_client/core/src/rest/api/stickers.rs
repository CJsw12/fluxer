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

    /// `POST /guilds/{guild_id}/stickers/bulk` with `{ stickers: [{ name, image }] }` (up to 50).
    pub async fn bulk_create_guild_stickers(
        &self,
        guild_id: &str,
        stickers: &[(String, String)],
    ) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        if stickers.is_empty() || stickers.len() > 50 {
            return Err(RestError::InvalidArgument("stickers"));
        }
        let body = json!({
            "stickers": stickers
                .iter()
                .map(|(name, image)| json!({ "name": name, "image": image }))
                .collect::<Vec<_>>()
        });
        let path = format!("/guilds/{guild_id}/stickers/bulk");
        self.request(Method::POST, &path, &[], Some(&body), Auth::Required).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_create_stickers_rejects_empty_and_bad_guild_id() {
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
                client.bulk_create_guild_stickers("not-a-id", &[("hi".into(), "data:image/png;base64,AA==".into())]).await,
                Err(RestError::InvalidArgument("guild_id"))
            ));
            assert!(matches!(
                client.bulk_create_guild_stickers("123", &[]).await,
                Err(RestError::InvalidArgument("stickers"))
            ));
        });
    }
}
