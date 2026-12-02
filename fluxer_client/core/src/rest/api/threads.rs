//! Thread endpoints (`ThreadController.ts`, `ThreadCommands.ts`).

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::check_snowflake;
use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;
use crate::state::{Channel, ThreadMember};

/// `THREAD_NAME_MAX_LENGTH` in `ThreadConstants.ts`.
pub const MAX_THREAD_NAME_UTF16: usize = 100;
/// `AUTO_ARCHIVE_DURATIONS` in minutes (`ThreadConstants.ts`).
pub const THREAD_AUTO_ARCHIVE_DURATIONS: &[u32] = &[60, 1440, 4320, 10080];

/// `POST /channels/{channel_id}/messages/{message_id}/threads` body
/// (`StartThreadFromMessageRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreateThreadFromMessageRequest {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_archive_duration: Option<u32>,
}

/// `POST /channels/{channel_id}/threads` body (`CreateThreadRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreateThreadRequest {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_archive_duration: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invitable: Option<bool>,
}

/// `PATCH /channels/{thread_id}/thread-members/@me/settings` body (`ThreadCommands.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ThreadMemberSettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute_config: Option<Option<Value>>,
}

/// Decoded thread list response (`GET /channels/{c}/threads`, archived threads).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ThreadListResponse {
    #[serde(default)]
    pub threads: Vec<Channel>,
    #[serde(default)]
    pub members: Vec<ThreadMember>,
    #[serde(default)]
    pub has_more: bool,
}

/// Validates and trims a thread name (`1..=100` UTF-16 units).
pub fn validate_thread_name(name: &str) -> Result<String, RestError> {
    let trimmed = name.trim();
    let utf16_len = trimmed.encode_utf16().count();
    if trimmed.is_empty() || utf16_len > MAX_THREAD_NAME_UTF16 {
        return Err(RestError::InvalidArgument("thread name must be 1..=100 UTF-16 units"));
    }
    Ok(trimmed.to_owned())
}

impl RestClient {
    /// `POST /channels/{channel_id}/messages/{message_id}/threads` -> thread channel object.
    pub async fn create_thread_from_message(
        &self,
        channel_id: &str,
        message_id: &str,
        req: &CreateThreadFromMessageRequest,
    ) -> Result<Value, RestError> {
        check_snowflake(channel_id, "channel_id")?;
        check_snowflake(message_id, "message_id")?;
        let name = validate_thread_name(&req.name)?;
        if let Some(duration) = req.auto_archive_duration
            && !THREAD_AUTO_ARCHIVE_DURATIONS.contains(&duration)
        {
            return Err(RestError::InvalidArgument("invalid thread auto_archive_duration"));
        }
        let body = serde_json::to_value(CreateThreadFromMessageRequest {
            name,
            auto_archive_duration: req.auto_archive_duration,
        })
        .map_err(|e| RestError::Decode(e.to_string()))?;
        let path = format!("/channels/{channel_id}/messages/{message_id}/threads");
        self.request(Method::POST, &path, &[], Some(&body), Auth::Required)
            .await
    }

    /// `POST /channels/{channel_id}/threads` -> thread channel object (without starter message).
    pub async fn create_thread(
        &self,
        channel_id: &str,
        req: &CreateThreadRequest,
    ) -> Result<Value, RestError> {
        check_snowflake(channel_id, "channel_id")?;
        let name = validate_thread_name(&req.name)?;
        if let Some(duration) = req.auto_archive_duration
            && !THREAD_AUTO_ARCHIVE_DURATIONS.contains(&duration)
        {
            return Err(RestError::InvalidArgument("invalid thread auto_archive_duration"));
        }
        let body = serde_json::to_value(CreateThreadRequest {
            name,
            kind: req.kind,
            auto_archive_duration: req.auto_archive_duration,
            invitable: req.invitable,
        })
        .map_err(|e| RestError::Decode(e.to_string()))?;
        let path = format!("/channels/{channel_id}/threads");
        self.request(Method::POST, &path, &[], Some(&body), Auth::Required)
            .await
    }

    /// `GET /channels/{channel_id}/threads` -> active threads in a channel.
    pub async fn get_channel_threads(&self, channel_id: &str) -> Result<ThreadListResponse, RestError> {
        check_snowflake(channel_id, "channel_id")?;
        let path = format!("/channels/{channel_id}/threads");
        let val = self.request(Method::GET, &path, &[], None, Auth::Required).await?;
        serde_json::from_value(val).map_err(|e| RestError::Decode(e.to_string()))
    }

    /// `GET /channels/{thread_id}/thread-members` -> thread members list.
    pub async fn get_thread_members(&self, thread_id: &str) -> Result<Vec<ThreadMember>, RestError> {
        check_snowflake(thread_id, "thread_id")?;
        let path = format!("/channels/{thread_id}/thread-members");
        let val = self.request(Method::GET, &path, &[], None, Auth::Required).await?;
        serde_json::from_value(val).map_err(|e| RestError::Decode(e.to_string()))
    }

    /// `PUT /channels/{thread_id}/thread-members/@me` -> join thread.
    pub async fn join_thread(&self, thread_id: &str) -> Result<(), RestError> {
        check_snowflake(thread_id, "thread_id")?;
        let path = format!("/channels/{thread_id}/thread-members/@me");
        let _ = self.request(Method::PUT, &path, &[], None, Auth::Required).await?;
        Ok(())
    }

    /// `DELETE /channels/{thread_id}/thread-members/@me` -> leave thread.
    pub async fn leave_thread(&self, thread_id: &str) -> Result<(), RestError> {
        check_snowflake(thread_id, "thread_id")?;
        let path = format!("/channels/{thread_id}/thread-members/@me");
        let _ = self.request(Method::DELETE, &path, &[], None, Auth::Required).await?;
        Ok(())
    }

    /// `PATCH /channels/{thread_id}/thread-members/@me/settings` -> update mute/notification settings.
    pub async fn update_thread_member_settings(
        &self,
        thread_id: &str,
        patch: &ThreadMemberSettingsPatch,
    ) -> Result<Value, RestError> {
        check_snowflake(thread_id, "thread_id")?;
        let body = serde_json::to_value(patch).map_err(|e| RestError::Decode(e.to_string()))?;
        let path = format!("/channels/{thread_id}/thread-members/@me/settings");
        self.request(Method::PATCH, &path, &[], Some(&body), Auth::Required)
            .await
    }
}
