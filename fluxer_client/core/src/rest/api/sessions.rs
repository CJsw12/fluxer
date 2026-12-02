use std::fmt;

use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use crate::rest::{RestClient, RestError, Secret, SecretToken, SecurityVerification};

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct AuthSession {
    pub id_hash: Secret,
    pub client_info: Option<AuthSessionClientInfo>,
    pub masked_ip: Option<Secret>,
    pub approx_last_used_at: Option<String>,
    pub current: bool,
}

impl fmt::Debug for AuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthSession")
            .field("current", &self.current)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AuthSessionClientInfo {
    pub platform: Option<String>,
    pub os: Option<String>,
    pub browser: Option<String>,
    pub device: Option<String>,
    pub location: Option<AuthSessionLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AuthSessionLocation {
    pub city: Option<String>,
    pub region: Option<String>,
    pub country: Option<String>,
}

impl RestClient {
    pub async fn list_auth_sessions(&self) -> Result<Vec<AuthSession>, RestError> {
        self.auth_sessions_with_token(None).await
    }

    async fn auth_sessions_with_token(&self, token: Option<&SecretToken>) -> Result<Vec<AuthSession>, RestError> {
        let value = self
            .security_request(Method::GET, "/auth/sessions", None, token)
            .await?;
        serde_json::from_value(value).map_err(|_| RestError::Decode("unexpected session list response".to_owned()))
    }

    /// Rechecks the confirmed targets against the session used for the logout request.
    pub async fn logout_other_sessions(
        &self,
        confirmed: &[Secret],
        verification: Option<&SecurityVerification>,
    ) -> Result<(), RestError> {
        if confirmed.is_empty() {
            return Ok(());
        }
        let token = self.token_snapshot().await.0.ok_or(RestError::NotAuthenticated)?;
        let sessions = self.auth_sessions_with_token(Some(&token)).await?;
        let mut current = sessions.iter().filter(|session| session.current);
        let active = current
            .next()
            .ok_or(RestError::InvalidArgument("current session could not be identified"))?;
        if active.id_hash.expose().is_empty() || current.next().is_some() {
            return Err(RestError::InvalidArgument("current session could not be identified"));
        }
        let hashes: Vec<_> = sessions
            .iter()
            .filter(|session| session.id_hash != active.id_hash && !session.id_hash.expose().is_empty())
            .filter(|session| confirmed.contains(&session.id_hash))
            .map(|session| session.id_hash.expose())
            .collect();
        if hashes.is_empty() {
            return Ok(());
        }
        let mut body = json!({ "session_id_hashes": hashes });
        if let Some(verification) = verification {
            verification.add_to(&mut body);
        }
        self.security_request(Method::POST, "/auth/sessions/logout", Some(&body), Some(&token))
            .await
            .map(|_| ())
    }
}
