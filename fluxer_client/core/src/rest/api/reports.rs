//! Report flow endpoints (`GET /reports/flows/{target_type}`,
//! `POST /reports/flows/{target_type}/submissions`).
//! Schemas: `ReportFlowSchemas.ts`, `ReportFlowScreens.ts`.

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::check_snowflake;
use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;

pub const MAX_REPORT_REVISION_LEN: usize = 64;
pub const MAX_REPORT_STEPS: usize = 16;

/// One selectable option inside a report flow screen (`ReportFlowOption`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportFlowOption {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_screen_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub in_app_only: bool,
}

/// One screen in a server-driven report flow (`ReportFlowScreen`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportFlowScreen {
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub options: Vec<ReportFlowOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_screen_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub in_app_only: bool,
}

/// `GET /reports/flows/{target_type}` response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReportFlowResponse {
    #[serde(default)]
    pub revision_hash: String,
    #[serde(default)]
    pub start_screen_id: String,
    #[serde(default)]
    pub screens: Vec<ReportFlowScreen>,
    #[serde(default)]
    pub notices: Vec<Value>,
}

/// `POST /reports/flows/{target_type}/submissions` request body (`ReportFlowSchemas.ts:143-153`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportFlowSubmissionRequest {
    pub revision_hash: String,
    pub steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Target of a community report (`ReportFlowGuildSubmissionRequest.guild_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<String>,
}

/// Validates `ReportFlowSubmissionRequest` bounds before network I/O.
pub fn validate_report_submission(req: &ReportFlowSubmissionRequest) -> Result<(), RestError> {
    if req.revision_hash.is_empty() || req.revision_hash.len() > MAX_REPORT_REVISION_LEN {
        return Err(RestError::InvalidArgument("revision_hash"));
    }
    if req.steps.is_empty() || req.steps.len() > MAX_REPORT_STEPS {
        return Err(RestError::InvalidArgument("steps"));
    }
    if let Some(ch) = &req.channel_id {
        check_snowflake(ch, "channel_id")?;
    }
    if let Some(msg) = &req.message_id {
        check_snowflake(msg, "message_id")?;
    }
    if let Some(guild) = &req.guild_id {
        check_snowflake(guild, "guild_id")?;
    }
    Ok(())
}

fn check_target_type(target_type: &str) -> Result<(), RestError> {
    if matches!(target_type, "message" | "user" | "guild") {
        Ok(())
    } else {
        Err(RestError::InvalidArgument("target_type"))
    }
}

impl RestClient {
    /// `GET /reports/flows/{target_type}` -> server-driven report flow definition.
    pub async fn get_report_flow(&self, target_type: &str) -> Result<ReportFlowResponse, RestError> {
        check_target_type(target_type)?;
        let path = format!("/reports/flows/{target_type}");
        let val = self.request(Method::GET, &path, &[], None, Auth::Required).await?;
        serde_json::from_value(val).map_err(|e| RestError::Decode(e.to_string()))
    }

    /// `POST /reports/flows/{target_type}/submissions` -> submit a completed report flow.
    pub async fn submit_report(
        &self,
        target_type: &str,
        req: &ReportFlowSubmissionRequest,
    ) -> Result<Value, RestError> {
        check_target_type(target_type)?;
        validate_report_submission(req)?;
        let body = serde_json::to_value(req).map_err(|e| RestError::Decode(e.to_string()))?;
        let path = format!("/reports/flows/{target_type}/submissions");
        self.request(Method::POST, &path, &[], Some(&body), Auth::Required)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_submission_validation_accepts_valid_message_report() {
        let req = ReportFlowSubmissionRequest {
            revision_hash: "rev123".to_owned(),
            steps: vec!["root_message".to_owned(), "spam".to_owned()],
            locale: Some("en-US".to_owned()),
            channel_id: Some("123456789".to_owned()),
            message_id: Some("987654321".to_owned()),
            ..Default::default()
        };
        assert!(validate_report_submission(&req).is_ok());
    }

    #[test]
    fn guild_report_submission_validates_guild_id_and_serializes_it() {
        let mut req = ReportFlowSubmissionRequest {
            revision_hash: "rev123".to_owned(),
            steps: vec!["root_guild".to_owned(), "spam".to_owned()],
            guild_id: Some("123456789".to_owned()),
            ..Default::default()
        };
        assert!(validate_report_submission(&req).is_ok());
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["guild_id"], "123456789");
        assert!(body.get("channel_id").is_none() && body.get("message_id").is_none());
        req.guild_id = Some("not-a-snowflake".to_owned());
        assert!(validate_report_submission(&req).is_err());
    }

    #[test]
    fn report_submission_validation_rejects_empty_steps_or_bad_hash() {
        let mut req = ReportFlowSubmissionRequest {
            revision_hash: String::new(),
            steps: vec!["spam".to_owned()],
            ..Default::default()
        };
        assert!(validate_report_submission(&req).is_err());

        req.revision_hash = "abc".to_owned();
        req.steps.clear();
        assert!(validate_report_submission(&req).is_err());

        req.steps = (0..17).map(|i| format!("s{i}")).collect();
        assert!(validate_report_submission(&req).is_err());

        req.steps = vec!["spam".to_owned()];
        req.message_id = Some("not-a-snowflake".to_owned());
        assert!(validate_report_submission(&req).is_err());
    }

    #[test]
    fn report_flow_response_decodes_minimal_server_payload() {
        let raw = serde_json::json!({
            "revision_hash": "hash-v1",
            "start_screen_id": "root_message",
            "screens": [
                {
                    "id": "root_message",
                    "type": "select",
                    "title": "Report message",
                    "subtitle": "Pick the closest match.",
                    "options": [
                        { "id": "spam", "label": "Spam or unwanted ads", "reason": "spam" }
                    ]
                }
            ]
        });
        let flow: ReportFlowResponse = serde_json::from_value(raw).unwrap();
        assert_eq!(flow.revision_hash, "hash-v1");
        assert_eq!(flow.start_screen_id, "root_message");
        assert_eq!(flow.screens.len(), 1);
        assert_eq!(flow.screens[0].options[0].reason.as_deref(), Some("spam"));
    }
}
