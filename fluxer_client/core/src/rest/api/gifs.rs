//! GIF picker endpoints (`GifCommands.ts`): `GET /gifs/{search,trending,suggest}` and
//! `POST /gifs/register-share`. The server proxies the configured GIF provider, so these fail
//! when no provider key is configured.

use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;

/// Max `q` length accepted by the server (`GifController`).
pub const MAX_GIF_QUERY_CHARS: usize = 256;

/// One GIF result (`Gif` in `GifCommands.ts`); the per-format `media` map is not kept.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Gif {
    pub id: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub title: String,
    /// Provider page URL; the shared link when no slug-based URL can be built.
    pub url: String,
    #[serde(default)]
    pub src: String,
    /// Media-proxy URL of the animated image, used for the grid tile.
    #[serde(default)]
    pub proxy_src: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

fn parse_gifs(body: Value) -> Result<Vec<Gif>, RestError> {
    serde_json::from_value(body).map_err(|e| RestError::Decode(e.to_string()))
}

fn checked_query(q: &str) -> Result<&str, RestError> {
    let q = q.trim();
    if q.is_empty() || q.chars().count() > MAX_GIF_QUERY_CHARS {
        return Err(RestError::InvalidArgument("gif query must be 1..=256 chars"));
    }
    Ok(q)
}

impl RestClient {
    /// `GET /gifs/search?q&locale`.
    pub async fn search_gifs(&self, q: &str, locale: &str) -> Result<Vec<Gif>, RestError> {
        let params = [("q", checked_query(q)?.to_owned()), ("locale", locale.to_owned())];
        parse_gifs(self.request(Method::GET, "/gifs/search", &params, None, Auth::Required).await?)
    }

    /// `GET /gifs/trending?locale`.
    pub async fn trending_gifs(&self, locale: &str) -> Result<Vec<Gif>, RestError> {
        let params = [("locale", locale.to_owned())];
        parse_gifs(self.request(Method::GET, "/gifs/trending", &params, None, Auth::Required).await?)
    }

    /// `GET /gifs/suggest?q&locale` -> search term suggestions.
    pub async fn suggest_gifs(&self, q: &str, locale: &str) -> Result<Vec<String>, RestError> {
        let params = [("q", checked_query(q)?.to_owned()), ("locale", locale.to_owned())];
        let body = self.request(Method::GET, "/gifs/suggest", &params, None, Auth::Required).await?;
        serde_json::from_value(body).map_err(|e| RestError::Decode(e.to_string()))
    }

    /// `POST /gifs/register-share {id, q, locale}`; the picker ignores failures.
    pub async fn register_gif_share(&self, id: &str, q: &str, locale: &str) -> Result<(), RestError> {
        let body = json!({ "id": id, "q": q, "locale": locale });
        self.request(Method::POST, "/gifs/register-share", &[], Some(&body), Auth::Required).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gifs_parse_and_ignore_unknown_fields() {
        let gifs = parse_gifs(json!([{
            "id": "1", "slug": "abc", "provider": "tenor", "title": "t", "url": "https://x/abc",
            "src": "https://x/a.mp4", "proxy_src": "https://p/a.gif", "width": 320, "height": 200,
            "media": {"gif": {"src": "s", "proxy_src": "p", "width": 1, "height": 1}}, "placeholder": null
        }]))
        .expect("parses");
        assert_eq!((gifs[0].width, gifs[0].height, gifs[0].proxy_src.as_str()), (320, 200, "https://p/a.gif"));
    }

    #[test]
    fn query_is_trimmed_and_bounded() {
        assert!(checked_query("  ").is_err());
        assert_eq!(checked_query(" cat ").expect("ok"), "cat");
        assert!(checked_query(&"a".repeat(257)).is_err());
    }
}
