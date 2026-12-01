//! Reaction endpoints (`MessageInteractionController.ts`,
//! `ReactionCommands.tsx`).

use reqwest::Method;
use serde_json::Value;

use super::check_snowflake;
use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;
use super::messages::message_path;

/// A reaction emoji: unicode (`id: None`, `name` is the emoji itself) or
/// custom (`name` plus emoji `id`), like `ReactionEmoji` in `ReactionUtils.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReactionEmoji {
    pub name: String,
    pub id: Option<String>,
}

impl ReactionEmoji {
    pub fn unicode(emoji: impl Into<String>) -> Self {
        Self { name: emoji.into(), id: None }
    }

    pub fn custom(name: impl Into<String>, id: impl Into<String>) -> Self {
        Self { name: name.into(), id: Some(id.into()) }
    }

    /// The `:emoji` path segment: `encodeURIComponent(id ? name:id : name)`
    /// (`ReactionCommands.tsx::makeUrl`).
    pub fn path_segment(&self) -> Result<String, RestError> {
        let name = self.name.as_str();
        if name.is_empty() || name.len() > MAX_EMOJI_NAME_BYTES || name.chars().any(char::is_control) {
            return Err(RestError::InvalidArgument("emoji name"));
        }
        // "." / ".." would be removed by URL path normalisation.
        if name.bytes().all(|b| b == b'.') {
            return Err(RestError::InvalidArgument("emoji name"));
        }
        let raw = match &self.id {
            Some(id) => {
                check_snowflake(id, "emoji id")?;
                format!("{name}:{id}")
            }
            None => name.to_owned(),
        };
        Ok(encode_uri_component(&raw))
    }
}

const MAX_EMOJI_NAME_BYTES: usize = 128;

/// `GET .../reactions/{emoji}/users` query (`ReactionUsersQuerySchema`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReactionUsersQuery {
    /// 1..=100.
    pub limit: Option<u8>,
    /// User ID cursor (`next_after` of the previous page).
    pub after: Option<String>,
}

impl RestClient {
    /// `PUT .../reactions/{emoji}/@me` (204). `session_id` is the gateway
    /// session, sent like `ReactionCommands.tsx::sessionQuery`.
    pub async fn add_reaction(
        &self,
        channel_id: &str,
        message_id: &str,
        emoji: &ReactionEmoji,
        session_id: Option<&str>,
    ) -> Result<(), RestError> {
        let path = format!("{}/@me", reaction_path(channel_id, message_id, emoji)?);
        let query = session_query(session_id)?;
        self.request(Method::PUT, &path, &query, None, Auth::Required).await?;
        Ok(())
    }

    /// `DELETE .../reactions/{emoji}/@me` (204).
    pub async fn remove_own_reaction(
        &self,
        channel_id: &str,
        message_id: &str,
        emoji: &ReactionEmoji,
        session_id: Option<&str>,
    ) -> Result<(), RestError> {
        let path = format!("{}/@me", reaction_path(channel_id, message_id, emoji)?);
        let query = session_query(session_id)?;
        self.request(Method::DELETE, &path, &query, None, Auth::Required).await?;
        Ok(())
    }

    /// `DELETE .../messages/{id}/reactions` (204): clears every reaction (MANAGE_MESSAGES).
    pub async fn remove_all_reactions(&self, channel_id: &str, message_id: &str) -> Result<(), RestError> {
        let path = format!("{}/reactions", message_path(channel_id, message_id)?);
        self.request(Method::DELETE, &path, &[], None, Auth::Required).await?;
        Ok(())
    }

    /// `DELETE .../reactions/{emoji}/{user_id}` (204): removes another user's reaction
    /// (MANAGE_MESSAGES; `ReactionCommands.tsx::removeReaction` with a user id).
    pub async fn remove_user_reaction(
        &self,
        channel_id: &str,
        message_id: &str,
        emoji: &ReactionEmoji,
        user_id: &str,
    ) -> Result<(), RestError> {
        check_snowflake(user_id, "user id")?;
        let path = format!("{}/{user_id}", reaction_path(channel_id, message_id, emoji)?);
        self.request(Method::DELETE, &path, &[], None, Auth::Required).await?;
        Ok(())
    }

    /// `DELETE .../reactions/{emoji}` (204): clears one emoji for everyone (MANAGE_MESSAGES,
    /// `ReactionCommands.tsx::removeReactionEmoji`).
    pub async fn remove_reaction_emoji(
        &self,
        channel_id: &str,
        message_id: &str,
        emoji: &ReactionEmoji,
    ) -> Result<(), RestError> {
        let path = reaction_path(channel_id, message_id, emoji)?;
        self.request(Method::DELETE, &path, &[], None, Auth::Required).await?;
        Ok(())
    }

    /// `GET .../reactions/{emoji}/users` → `{items: [UserPartial], has_more, next_after?}`.
    pub async fn get_reaction_users(
        &self,
        channel_id: &str,
        message_id: &str,
        emoji: &ReactionEmoji,
        query: &ReactionUsersQuery,
    ) -> Result<Value, RestError> {
        let path = format!("{}/users", reaction_path(channel_id, message_id, emoji)?);
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(limit) = query.limit {
            if !(1..=100).contains(&limit) {
                return Err(RestError::InvalidArgument("reaction users limit must be 1..=100"));
            }
            params.push(("limit", limit.to_string()));
        }
        if let Some(after) = &query.after {
            check_snowflake(after, "after")?;
            params.push(("after", after.clone()));
        }
        self.request(Method::GET, &path, &params, None, Auth::Required).await
    }
}

/// One page of `GET .../reactions/{emoji}/users` (`MessageReactionsModal` loads 100 per page and
/// continues `after` the last user id).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReactionUsersPage {
    pub items: Vec<crate::state::User>,
    pub has_more: bool,
    pub next_after: Option<String>,
}

impl ReactionUsersPage {
    /// Accepts `{items, has_more, next_after}` or a bare user array; users that fail to parse are skipped.
    pub fn from_value(value: &Value) -> Self {
        let list = value.get("items").unwrap_or(value);
        let items: Vec<crate::state::User> = list
            .as_array()
            .map(|users| users.iter().filter_map(|u| serde_json::from_value(u.clone()).ok()).collect())
            .unwrap_or_default();
        let has_more = value.get("has_more").and_then(Value::as_bool).unwrap_or(false);
        let next_after = value
            .get("next_after")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| has_more.then(|| items.last().map(|u| u.id.to_string())).flatten());
        Self { items, has_more, next_after }
    }
}

fn reaction_path(channel_id: &str, message_id: &str, emoji: &ReactionEmoji) -> Result<String, RestError> {
    let base = message_path(channel_id, message_id)?;
    Ok(format!("{base}/reactions/{}", emoji.path_segment()?))
}

/// `SessionIdQuerySchema`: optional, 1..=64 chars.
fn session_query(session_id: Option<&str>) -> Result<Vec<(&'static str, String)>, RestError> {
    match session_id {
        None => Ok(Vec::new()),
        Some(id) if !id.is_empty() && id.chars().count() <= 64 => Ok(vec![("session_id", id.to_owned())]),
        Some(_) => Err(RestError::InvalidArgument("session_id must be 1..=64 chars")),
    }
}

/// JavaScript `encodeURIComponent`: UTF-8 bytes percent-encoded except
/// `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
pub fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len() * 3);
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::ReactionUsersPage;

    #[test]
    fn reaction_users_page_reads_items_and_cursor() {
        let page = ReactionUsersPage::from_value(&json!({
            "items": [{"id": "11", "username": "a"}, {"id": "12", "username": "b"}],
            "has_more": true,
            "next_after": "12"
        }));
        assert_eq!(page.items.len(), 2);
        assert!(page.has_more);
        assert_eq!(page.next_after.as_deref(), Some("12"));
    }

    #[test]
    fn reaction_users_page_derives_cursor_and_accepts_bare_arrays() {
        let page = ReactionUsersPage::from_value(&json!({"items": [{"id": "21", "username": "c"}], "has_more": true}));
        assert_eq!(page.next_after.as_deref(), Some("21"));
        let bare = ReactionUsersPage::from_value(&json!([{"id": "31", "username": "d"}]));
        assert_eq!(bare.items.len(), 1);
        assert!(!bare.has_more && bare.next_after.is_none());
    }
}
