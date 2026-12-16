//! Favorite memes / saved media endpoints (`Endpoints.ts:271-275`,
//! `FavoriteMemeCommands.tsx`).

use reqwest::Method;
use serde::Serialize;
use serde_json::Value;

use super::check_snowflake;
use super::messages::message_path;
use crate::rest::client::{Auth, RequestOptions, RestClient};
use crate::rest::error::RestError;

/// Request body for `POST /channels/{channel_id}/messages/{message_id}/memes`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SaveMessageMemeRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embed_index: Option<u32>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

/// Request body for `POST /users/@me/memes` (`favoriteMemeFromUrlBody`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CreateFavoriteMemeRequest {
    pub url: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gif_slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gif_provider: Option<String>,
}

pub fn create_favorite_meme_body(req: &CreateFavoriteMemeRequest) -> Result<Value, RestError> {
    if req.url.trim().is_empty() {
        return Err(RestError::InvalidArgument("meme url must not be empty"));
    }
    if req.name.trim().is_empty() {
        return Err(RestError::InvalidArgument("meme name must not be empty"));
    }
    serde_json::to_value(req).map_err(|e| RestError::Decode(e.to_string()))
}

pub fn save_message_meme_path(channel_id: &str, message_id: &str) -> Result<String, RestError> {
    let base = message_path(channel_id, message_id)?;
    Ok(format!("{base}/memes"))
}

pub fn delete_favorite_meme_path(meme_id: &str) -> Result<String, RestError> {
    check_snowflake(meme_id, "meme_id")?;
    Ok(format!("/users/@me/memes/{meme_id}"))
}

pub fn save_message_meme_body(req: &SaveMessageMemeRequest) -> Result<Value, RestError> {
    if req.name.trim().is_empty() {
        return Err(RestError::InvalidArgument("meme name must not be empty"));
    }
    if let Some(attachment_id) = &req.attachment_id {
        check_snowflake(attachment_id, "attachment_id")?;
    }
    serde_json::to_value(req).map_err(|e| RestError::Decode(e.to_string()))
}

impl RestClient {
    /// `GET /users/@me/memes` -> list of saved favorite memes.
    pub async fn get_favorite_memes(&self) -> Result<Vec<crate::state::FavoriteMeme>, RestError> {
        let val = self.request(Method::GET, "/users/@me/memes", &[], None, Auth::Required).await?;
        serde_json::from_value(val).map_err(|e| RestError::Decode(e.to_string()))
    }

    /// `POST /channels/{channel_id}/messages/{message_id}/memes` -> saved meme JSON.
    pub async fn save_message_meme(
        &self,
        channel_id: &str,
        message_id: &str,
        req: &SaveMessageMemeRequest,
    ) -> Result<Value, RestError> {
        let path = save_message_meme_path(channel_id, message_id)?;
        let body = save_message_meme_body(req)?;
        self.request(Method::POST, &path, &[], Some(&body), Auth::Required).await
    }

    /// `POST /users/@me/memes` -> saved meme JSON created from a GIF URL.
    pub async fn create_favorite_meme_from_url(&self, req: &CreateFavoriteMemeRequest) -> Result<Value, RestError> {
        let body = create_favorite_meme_body(req)?;
        self.request(Method::POST, "/users/@me/memes", &[], Some(&body), Auth::Required).await
    }

    /// `POST /users/@me/memes` pinned to `expected_token_gen` so a queued request cannot run
    /// under a different account's token.
    pub async fn create_favorite_meme_from_url_for_generation(
        &self,
        req: &CreateFavoriteMemeRequest,
        expected_token_gen: u64,
    ) -> Result<Value, RestError> {
        let body = create_favorite_meme_body(req)?;
        let options = RequestOptions {
            expected_token_generation: Some(expected_token_gen),
            ..RequestOptions::default()
        };
        self.request_with(Method::POST, "/users/@me/memes", &[], Some(&body), Auth::Required, options)
            .await
    }

    /// `POST /channels/{channel_id}/messages/{message_id}/memes` pinned to `expected_token_gen`.
    pub async fn save_message_meme_for_generation(
        &self,
        channel_id: &str,
        message_id: &str,
        req: &SaveMessageMemeRequest,
        expected_token_gen: u64,
    ) -> Result<Value, RestError> {
        let path = save_message_meme_path(channel_id, message_id)?;
        let body = save_message_meme_body(req)?;
        let options = RequestOptions {
            expected_token_generation: Some(expected_token_gen),
            ..RequestOptions::default()
        };
        self.request_with(Method::POST, &path, &[], Some(&body), Auth::Required, options)
            .await
    }

    /// `DELETE /users/@me/memes/{meme_id}` (204).
    pub async fn delete_favorite_meme(&self, meme_id: &str) -> Result<(), RestError> {
        let path = delete_favorite_meme_path(meme_id)?;
        self.request(Method::DELETE, &path, &[], None, Auth::Required).await?;
        Ok(())
    }

    /// `DELETE /users/@me/memes/{meme_id}` pinned to `expected_token_gen`.
    pub async fn delete_favorite_meme_for_generation(
        &self,
        meme_id: &str,
        expected_token_gen: u64,
    ) -> Result<(), RestError> {
        let path = delete_favorite_meme_path(meme_id)?;
        let options = RequestOptions {
            expected_token_generation: Some(expected_token_gen),
            ..RequestOptions::default()
        };
        self.request_with(Method::DELETE, &path, &[], None, Auth::Required, options).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn save_message_meme_path_validates_snowflakes() {
        assert_eq!(
            save_message_meme_path("100", "200").expect("valid path"),
            "/channels/100/messages/200/memes"
        );
        assert!(matches!(
            save_message_meme_path("bad", "200"),
            Err(RestError::InvalidArgument("channel_id"))
        ));
        assert!(matches!(
            save_message_meme_path("100", ""),
            Err(RestError::InvalidArgument("message_id"))
        ));
    }

    #[test]
    fn delete_favorite_meme_path_validates_snowflake() {
        assert_eq!(
            delete_favorite_meme_path("300").expect("valid path"),
            "/users/@me/memes/300"
        );
        assert!(matches!(
            delete_favorite_meme_path("not-a-snowflake"),
            Err(RestError::InvalidArgument("meme_id"))
        ));
    }

    #[test]
    fn favorite_meme_ready_and_gateway_events_update_state() {
        let mut state = crate::state::ClientState::default();
        let ready = crate::Dispatch {
            t: "READY".into(),
            s: 1,
            d: json!({
                "user": { "id": "1", "username": "u" },
                "guilds": [],
                "private_channels": [],
                "favorite_memes": [
                    { "id": "10", "name": "First", "content_type": "image/png", "url": "https://x/1.png" }
                ]
            }),
        };
        state.apply(&ready);
        assert_eq!(state.favorite_memes.len(), 1);
        assert_eq!(state.favorite_memes[0].name, "First");

        state.apply(&crate::Dispatch {
            t: "FAVORITE_MEME_CREATE".into(),
            s: 2,
            d: json!({ "id": "11", "name": "Second", "content_type": "image/gif", "is_gifv": true, "url": "https://x/2.gif" }),
        });
        assert_eq!(state.favorite_memes.len(), 2);

        state.apply(&crate::Dispatch {
            t: "FAVORITE_MEME_UPDATE".into(),
            s: 3,
            d: json!({ "id": "10", "name": "Renamed", "content_type": "image/png", "url": "https://x/1.png" }),
        });
        assert_eq!(state.favorite_memes[0].name, "Renamed");

        state.apply(&crate::Dispatch {
            t: "FAVORITE_MEME_DELETE".into(),
            s: 4,
            d: json!({ "id": "10" }),
        });
        assert_eq!(state.favorite_memes.len(), 1);
        assert_eq!(state.favorite_memes[0].id, "11");
    }

    #[test]
    fn save_message_meme_body_omits_none_and_validates_fields() {
        let minimal = SaveMessageMemeRequest {
            attachment_id: Some("400".into()),
            name: "cat".into(),
            ..SaveMessageMemeRequest::default()
        };
        assert_eq!(
            save_message_meme_body(&minimal).expect("minimal body"),
            json!({ "attachment_id": "400", "name": "cat" })
        );

        let full = SaveMessageMemeRequest {
            attachment_id: None,
            embed_index: Some(0),
            name: "gif".into(),
            alt_text: Some("funny".into()),
            tags: Some(vec!["react".into(), "cat".into()]),
        };
        assert_eq!(
            save_message_meme_body(&full).expect("full body"),
            json!({
                "embed_index": 0,
                "name": "gif",
                "alt_text": "funny",
                "tags": ["react", "cat"]
            })
        );

        let empty_name = SaveMessageMemeRequest {
            name: "   ".into(),
            ..SaveMessageMemeRequest::default()
        };
        assert!(matches!(
            save_message_meme_body(&empty_name),
            Err(RestError::InvalidArgument(_))
        ));

        let bad_attachment = SaveMessageMemeRequest {
            attachment_id: Some("abc".into()),
            name: "ok".into(),
            ..SaveMessageMemeRequest::default()
        };
        assert!(matches!(
            save_message_meme_body(&bad_attachment),
            Err(RestError::InvalidArgument("attachment_id"))
        ));
    }
}
