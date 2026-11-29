use reqwest::Method;
use serde_json::json;

use super::encode_uri_component;
use crate::rest::client::{Auth, RequestOptions, RestClient, base64_encode};
use crate::rest::error::RestError;
use crate::state::Snowflake;

const MAX_PREVIEW_BYTES: usize = 1_000_000;

fn preview_path(
    guild_id: Option<Snowflake>,
    channel_id: Snowflake,
    connection_id: &str,
) -> Result<String, RestError> {
    if connection_id.is_empty() || connection_id.contains(':') {
        return Err(RestError::InvalidArgument("stream connection ID"));
    }
    let guild = guild_id.map_or_else(|| "dm".to_owned(), |id| id.to_string());
    Ok(format!(
        "/streams/{guild}:{channel_id}:{}/preview",
        encode_uri_component(connection_id)
    ))
}

impl RestClient {
    pub async fn stream_preview(
        &self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        connection_id: &str,
    ) -> Result<Option<Vec<u8>>, RestError> {
        let path = preview_path(guild_id, channel_id, connection_id)?;
        match self.get_bytes(&path, MAX_PREVIEW_BYTES).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(RestError::Api(error)) if error.status == 404 => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn upload_stream_preview(
        &self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        connection_id: &str,
        jpeg: &[u8],
    ) -> Result<(), RestError> {
        if jpeg.is_empty() || jpeg.len() > MAX_PREVIEW_BYTES {
            return Err(RestError::InvalidArgument("stream preview size"));
        }
        let path = preview_path(guild_id, channel_id, connection_id)?;
        let body = json!({
            "channel_id": channel_id.to_string(),
            "content_type": "image/jpeg",
            "thumbnail": base64_encode(jpeg),
        });
        let options = RequestOptions {
            rate_limit_retries: Some(0),
            ..RequestOptions::default()
        };
        self.request_with(
            Method::POST,
            &path,
            &[],
            Some(&body),
            Auth::Required,
            options,
        )
        .await?;
        Ok(())
    }

    pub async fn delete_stream_preview(
        &self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        connection_id: &str,
    ) -> Result<(), RestError> {
        let path = preview_path(guild_id, channel_id, connection_id)?;
        let options = RequestOptions {
            rate_limit_retries: Some(0),
            ..RequestOptions::default()
        };
        self.request_with(Method::DELETE, &path, &[], None, Auth::Required, options)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_path_encodes_the_connection_as_a_single_segment() {
        assert_eq!(
            preview_path(Some(Snowflake(1)), Snowflake(2), "foo/bar?baz").unwrap(),
            "/streams/1:2:foo%2Fbar%3Fbaz/preview"
        );
        assert_eq!(
            preview_path(None, Snowflake(2), "abc").unwrap(),
            "/streams/dm:2:abc/preview"
        );
        assert!(preview_path(None, Snowflake(2), "a:b").is_err());
    }
}
