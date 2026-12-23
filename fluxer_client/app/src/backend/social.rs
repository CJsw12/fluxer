//! Social & community actions on [`Backend`]: friend requests, accept/remove,
//! block/unblock, guild invites, and leaving communities.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::{CreateGuildRequest, CreateInviteRequest, DiscoveryGuildQuery, RestError, parse_user_tag};
use fluxer_client_core::state::{ClientState, Snowflake};
use serde_json::{Value, json};

use super::{Backend, UiEvent, lock};

/// Cached state for an inline message invite embed (`InviteEmbed.tsx`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteEmbedCacheEntry {
    Loading,
    Loaded(InvitePreview),
    Invalid(String),
}

fn invite_embed_cache() -> &'static Mutex<HashMap<String, InviteEmbedCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, InviteEmbedCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Reads the cached invite embed state for `code` without triggering network I/O.
pub fn cached_invite_embed(code: &str) -> Option<InviteEmbedCacheEntry> {
    lock(invite_embed_cache()).get(code).cloned()
}

/// Stores an invite embed state in the cache.
pub fn set_cached_invite_embed(code: String, entry: InviteEmbedCacheEntry) {
    lock(invite_embed_cache()).insert(code, entry);
}

#[cfg(test)]
pub fn clear_invite_embed_cache() {
    lock(invite_embed_cache()).clear();
}

/// Metadata returned by `POST /channels/{channel_id}/invites`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedInvite {
    pub code: String,
    pub max_age: u32,
    pub max_uses: u32,
    pub temporary: bool,
}

/// Summary returned by `GET /invites/{code}` before accepting an invite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitePreview {
    pub code: String,
    pub guild_name: String,
    pub guild_id: Option<Snowflake>,
    pub guild_icon: Option<String>,
    pub channel_id: Option<Snowflake>,
    pub channel_name: Option<String>,
    pub member_count: Option<u64>,
    pub presence_count: Option<u64>,
    pub invites_disabled: bool,
    pub is_group_dm: bool,
}

/// Destination returned by `POST /invites/{code}` for either a guild invite
/// (`guild_id`) or a group DM invite (`channel_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedInvite {
    pub guild_id: Option<Snowflake>,
    pub channel_id: Option<Snowflake>,
}

/// Structured failure from `POST /invites/{code}` so the UI can show
/// reason-specific guidance (`InviteCommands.tsx:110-190`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteAcceptError {
    pub code: Option<String>,
    pub message: String,
}

/// Destination returned by `POST /guilds` when creating a community.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreatedGuild {
    pub guild_id: Snowflake,
    pub system_channel_id: Option<Snowflake>,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocialCall {
    SendFriendByTag { username: String, discriminator: Option<String> },
    SendFriendById(Snowflake),
    AcceptFriend(Snowflake),
    RemoveRelationship(Snowflake),
    BlockUser(Snowflake),
    FetchInvite(String),
    AcceptInvite(String),
    CreateGuild { name: String, icon: Option<String> },
    LeaveGuild { guild_id: Snowflake, delete_messages: bool, has_password: bool },
}

const LEAVE_GUILD_MFA_WEB_MESSAGE: &str = "Two-factor verification is required to leave this community and delete your messages. Complete leaving this community in the web client.";
const LEAVE_GUILD_VERIFY_WEB_MESSAGE: &str = "Additional verification is required to leave this community and delete your messages. Enter your password, or complete leaving this community in the web client.";
const LEAVE_GUILD_UNCERTAIN_DELETE_MESSAGE: &str = "We couldn't confirm whether you left the community or your messages were deleted. Check the community in the web client to see what happened.";
const LEAVE_GUILD_CLEANUP_FAILED_MESSAGE: &str = "You left the community, but message cleanup failed, so some messages may remain. Check the community in the web client to see what happened.";
const LEAVE_GUILD_OLD_SERVER_MESSAGE: &str = "This community server may be older or out of date and doesn't support leaving while deleting your messages. You can still leave the community without deleting your messages.";

pub(crate) fn format_leave_guild_error(err: &RestError, delete_messages: bool) -> String {
    let uncertain_delete = delete_messages && err.outcome_unknown();
    match err {
        RestError::Api(api) => match api.code.as_str() {
            // The server leaves the community before attempting message cleanup; this
            // error means the leave succeeded even though deletion is unconfirmed.
            "GUILD_LEFT_MESSAGE_CLEANUP_FAILED" => LEAVE_GUILD_CLEANUP_FAILED_MESSAGE.to_owned(),
            "INVALID_PASSWORD" | "INVALID_CREDENTIALS" | "WRONG_PASSWORD" => {
                "Incorrect password. Could not leave community.".to_owned()
            }
            "SUDO_MODE_REQUIRED" | "SUDO_REQUIRED" | "REAUTHENTICATION_REQUIRED" => {
                // The sensitive-response path always drops the body, so `has_mfa` is never
                // available here; give neutral guidance that covers password or web-completion.
                LEAVE_GUILD_VERIFY_WEB_MESSAGE.to_owned()
            }
            "SUDO_SECOND_FACTOR_REQUIRED" | "INVALID_MFA_CODE" | "MFA_EMAIL_VERIFICATION_REQUIRED" => {
                LEAVE_GUILD_MFA_WEB_MESSAGE.to_owned()
            }
            "SINGLE_COMMUNITY_CANNOT_LEAVE" => "You cannot leave this community.".to_owned(),
            "UNKNOWN_GUILD" => "This community is no longer available.".to_owned(),
            // Older servers lack the dedicated delete-messages route and answer with a
            // redacted 404. Never retry through the legacy route automatically.
            "API_ERROR" if api.status == 404 && delete_messages => LEAVE_GUILD_OLD_SERVER_MESSAGE.to_owned(),
            _ if uncertain_delete => LEAVE_GUILD_UNCERTAIN_DELETE_MESSAGE.to_owned(),
            _ if delete_messages => "Could not leave community and delete your messages. Please try again.".to_owned(),
            _ => "Could not leave community. Please try again.".to_owned(),
        },
        RestError::RateLimited { .. } => "Too many attempts. Please wait a moment and try again.".to_owned(),
        _ if uncertain_delete => LEAVE_GUILD_UNCERTAIN_DELETE_MESSAGE.to_owned(),
        _ if delete_messages => "Could not leave community and delete your messages. Please try again.".to_owned(),
        _ => "Could not leave community. Please try again.".to_owned(),
    }
}

/// Outcome of settling a leave request against the current membership generation.
pub(crate) struct LeaveSettlement {
    pub(crate) membership_gen: u64,
    /// The membership ended for this leave (or its echo was already applied), so a
    /// duplicate gateway `GUILD_DELETE` bump must not drop the UI result.
    pub(crate) left: bool,
    /// Emit `StateChanged` so the view reconciles a locally applied `GUILD_DELETE`.
    pub(crate) state_changed: bool,
    pub(crate) error: Option<String>,
}

fn apply_synthetic_guild_delete(state: &mut ClientState, guild_id: Snowflake) -> u64 {
    state.apply(&Dispatch {
        t: "GUILD_DELETE".to_owned(),
        s: 0,
        d: json!({ "id": guild_id.to_string() }),
    });
    state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0)
}

/// Applies a leave REST result with the same membership-generation guard used by
/// the gateway echo: a success or cleanup failure reflects the leave locally when
/// the echo has not arrived yet, reuses the echo generation when it has, and drops
/// the result for a rejoin or new membership (`None`).
pub(crate) fn leave_guild_result(
    state: &mut ClientState,
    guild_id: Snowflake,
    expected_membership_gen: u64,
    result: Result<(), RestError>,
    delete_messages: bool,
) -> Option<LeaveSettlement> {
    let current_gen = state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0);
    let same_leave_echo =
        current_gen == expected_membership_gen.wrapping_add(1) && !state.guilds.contains_key(&guild_id);
    match result {
        Ok(()) => {
            let membership_gen = if current_gen == expected_membership_gen {
                apply_synthetic_guild_delete(state, guild_id)
            } else if same_leave_echo {
                // The gateway GUILD_DELETE for this same leave arrived before the ACK.
                current_gen
            } else {
                return None;
            };
            Some(LeaveSettlement {
                membership_gen,
                left: true,
                state_changed: true,
                error: None,
            })
        }
        Err(err) => {
            let cleanup_failed = err.code() == Some("GUILD_LEFT_MESSAGE_CLEANUP_FAILED");
            let uncertain_delete = delete_messages && err.outcome_unknown();
            let membership_gen = if current_gen == expected_membership_gen {
                if cleanup_failed {
                    // The server already left the guild; reflect it locally even though
                    // the response is an error.
                    apply_synthetic_guild_delete(state, guild_id)
                } else {
                    current_gen
                }
            } else if same_leave_echo && (cleanup_failed || uncertain_delete) {
                // The gateway echo for this same leave arrived before the error ACK.
                // Stale only if the membership was rejoined or replaced (checked above).
                current_gen
            } else {
                return None;
            };
            Some(LeaveSettlement {
                membership_gen,
                left: cleanup_failed || uncertain_delete || same_leave_echo,
                state_changed: cleanup_failed && current_gen == expected_membership_gen,
                error: Some(format_leave_guild_error(&err, delete_messages)),
            })
        }
    }
}

pub(crate) fn format_create_guild_error(err: &RestError) -> String {
    match err {
        RestError::Api(api) if api.code == "UNCLAIMED_ACCOUNT_CANNOT_CREATE_GUILDS" => {
            "Claim your account before creating a community.".to_owned()
        }
        RestError::Api(api) if !api.message.trim().is_empty() => api.message.clone(),
        _ => err.to_string(),
    }
}

fn extract_path_code(path: &str) -> Option<&str> {
    let last = path.rsplit('/').find(|segment| !segment.is_empty())?;
    if matches!(last.to_ascii_lowercase().as_str(), "invite" | "i") {
        return None;
    }
    Some(last)
}

/// Extracts a bare invite code from either a code (`abc123`) or URL
/// (`https://fluxer.gg/abc123`, `https://fluxer.app/invite/abc123?x=1`).
pub fn extract_invite_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_query = trimmed.split(['?', '#']).next().unwrap_or_default();
    if without_query.split('/').any(|segment| segment == "..") {
        return None;
    }
    let code = if let Some((_, rest)) = without_query.split_once("://") {
        let (_, path) = rest.split_once('/')?;
        extract_path_code(path)?
    } else if let Some((_, path)) = without_query.split_once('/') {
        extract_path_code(path)?
    } else {
        without_query
    };
    if code.is_empty()
        || code.len() > 64
        || !code.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return None;
    }
    Some(code.to_owned())
}

/// Extracts unique Fluxer invite codes from invite URLs inside a message body.
/// Recognizes `fluxer://invite/<code>`, `https://fluxer.gg/<code>`, and
/// `https?://<host>/(invite|i)/<code>` links (capped at 5 per message).
pub fn extract_invite_codes_from_message(content: &str) -> Vec<String> {
    let mut codes = Vec::new();
    for raw_token in content.split_whitespace() {
        let token = raw_token.trim_matches(|c: char| {
            matches!(c, '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\'' | ',' | '.' | '!' | '?' | ';' | ':')
        });
        let lower = token.to_ascii_lowercase();
        let candidate = if let Some(rest) = token.strip_prefix("fluxer://").or_else(|| {
            lower.starts_with("fluxer://").then(|| &token["fluxer://".len()..])
        }) {
            let without_q = rest.split(['?', '#']).next().unwrap_or_default();
            let mut parts = without_q.split('/').filter(|s| !s.is_empty());
            match (parts.next(), parts.next(), parts.next()) {
                (Some(prefix), Some(code), None) if prefix.eq_ignore_ascii_case("invite") => Some(code),
                _ => None,
            }
        } else if lower.starts_with("https://") || lower.starts_with("http://") {
            let without_scheme = token.split_once("://").map_or("", |(_, rest)| rest);
            let without_q = without_scheme.split(['?', '#']).next().unwrap_or_default();
            let Some((host, path)) = without_q.split_once('/') else {
                continue;
            };
            let host_lower = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
            let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            if host_lower == "fluxer.gg" || host_lower.ends_with(".fluxer.gg") {
                if segments.len() == 1 {
                    Some(segments[0])
                } else if segments.len() == 2 && matches!(segments[0].to_ascii_lowercase().as_str(), "invite" | "i") {
                    Some(segments[1])
                } else {
                    None
                }
            } else if segments.len() == 2 && matches!(segments[0].to_ascii_lowercase().as_str(), "invite" | "i") {
                Some(segments[1])
            } else {
                None
            }
        } else {
            None
        };
        let Some(code) = candidate else {
            continue;
        };
        if code.is_empty()
            || code.len() > 64
            || matches!(code.to_ascii_lowercase().as_str(), "invite" | "i")
            || !code.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            continue;
        }
        if !codes.iter().any(|existing: &String| existing == code) {
            codes.push(code.to_owned());
            if codes.len() >= 5 {
                break;
            }
        }
    }
    codes
}

pub fn parse_invite_preview(code: &str, value: &Value) -> InvitePreview {
    let guild = value.get("guild");
    let guild_id = guild
        .and_then(|g| g.get("id"))
        .and_then(Value::as_str)
        .and_then(Snowflake::parse);
    let guild_icon = guild
        .and_then(|g| g.get("icon"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let invites_disabled = guild
        .and_then(|g| g.get("features"))
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|f| f.as_str() == Some("INVITES_DISABLED")))
        || value
            .get("invites_disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let channel_id = value
        .get("channel")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
        .and_then(Snowflake::parse);
    let raw_channel_name = value
        .get("channel")
        .and_then(|c| c.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let guild_name = guild
        .and_then(|g| g.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| if guild_id.is_none() { raw_channel_name.clone() } else { None })
        .unwrap_or_else(|| code.to_owned());
    let channel_name = if guild_id.is_some() { raw_channel_name } else { None };
    let member_count = value
        .get("member_count")
        .or_else(|| value.get("approximate_member_count"))
        .and_then(Value::as_u64);
    let presence_count = value
        .get("presence_count")
        .or_else(|| value.get("approximate_presence_count"))
        .and_then(Value::as_u64);
    InvitePreview {
        code: code.to_owned(),
        guild_name,
        guild_id,
        guild_icon,
        channel_id,
        channel_name,
        member_count,
        presence_count,
        invites_disabled,
        is_group_dm: guild_id.is_none(),
    }
}

impl Backend {
    /// Parses `name#1234` (or bare username) and sends `POST /users/@me/relationships`.
    pub fn send_friend_request_by_tag(&self, input: String) {
        let (username, discriminator) = match parse_user_tag(&input) {
            Ok(parsed) => parsed,
            Err(err) => {
                let _ = self.events.send(UiEvent::FriendRequestSent {
                    input,
                    error: Some(err.to_string()),
                });
                return;
            }
        };
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::SendFriendByTag {
            username: username.clone(),
            discriminator: discriminator.clone(),
        });
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.send_friend_request_by_tag(&username, discriminator.as_deref()).await {
                Ok(val) => {
                    if val.is_object() {
                        lock(&state).apply(&Dispatch {
                            t: "RELATIONSHIP_ADD".to_owned(),
                            s: 0,
                            d: val,
                        });
                        let _ = events.send(UiEvent::StateChanged);
                    }
                    let _ = events.send(UiEvent::FriendRequestSent { input, error: None });
                }
                Err(err) => {
                    let _ = events.send(UiEvent::FriendRequestSent {
                        input,
                        error: Some(err.to_string()),
                    });
                }
            }
        });
    }

    pub fn send_friend_request(&self, user_id: Snowflake) {
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::SendFriendById(user_id));
        self.run_relationship_upsert(
            "Could not send friend request",
            move |rest| Box::pin(async move { rest.send_friend_request(&user_id.to_string(), false).await }),
        );
    }

    pub fn accept_friend_request(&self, user_id: Snowflake) {
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::AcceptFriend(user_id));
        self.run_relationship_upsert(
            "Could not accept friend request",
            move |rest| Box::pin(async move { rest.accept_friend_request(&user_id.to_string()).await }),
        );
    }

    pub fn set_friend_nickname(&self, user_id: Snowflake, nickname: Option<String>) {
        self.run_relationship_upsert(
            "Could not change friend nickname",
            move |rest| Box::pin(async move { rest.set_relationship_nickname(&user_id.to_string(), nickname.as_deref()).await }),
        );
    }

    pub fn remove_relationship(&self, user_id: Snowflake) {
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::RemoveRelationship(user_id));
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.remove_relationship(&user_id.to_string()).await {
                Ok(()) => {
                    lock(&state).apply(&Dispatch {
                        t: "RELATIONSHIP_REMOVE".to_owned(),
                        s: 0,
                        d: json!({ "id": user_id.to_string() }),
                    });
                    let _ = events.send(UiEvent::StateChanged);
                }
                Err(err) => {
                    let _ = events.send(UiEvent::ActionFailed {
                        error: format!("Could not update relationship: {err}"),
                    });
                }
            }
        });
    }

    pub fn block_user(&self, user_id: Snowflake) {
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::BlockUser(user_id));
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.block_user(&user_id.to_string()).await {
                Ok(val) => {
                    let payload = if val.get("id").is_some() {
                        val
                    } else {
                        json!({ "id": user_id.to_string(), "type": 2 })
                    };
                    lock(&state).apply(&Dispatch {
                        t: "RELATIONSHIP_ADD".to_owned(),
                        s: 0,
                        d: payload,
                    });
                    let _ = events.send(UiEvent::StateChanged);
                }
                Err(err) => {
                    let _ = events.send(UiEvent::ActionFailed {
                        error: format!("Could not block user: {err}"),
                    });
                }
            }
        });
    }

    fn run_relationship_upsert(
        &self,
        action_label: &'static str,
        call: impl FnOnce(
                std::sync::Arc<fluxer_client_core::rest::RestClient>,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<Value, fluxer_client_core::rest::RestError>> + Send>,
            > + Send
            + 'static,
    ) {
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match call(rest).await {
                Ok(val) => {
                    if val.is_object() {
                        lock(&state).apply(&Dispatch {
                            t: "RELATIONSHIP_ADD".to_owned(),
                            s: 0,
                            d: val,
                        });
                        let _ = events.send(UiEvent::StateChanged);
                    }
                }
                Err(err) => {
                    let _ = events.send(UiEvent::ActionFailed {
                        error: format!("{action_label}: {err}"),
                    });
                }
            }
        });
    }

    pub fn fetch_invite(&self, code: String) {
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::FetchInvite(code.clone()));
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .get_invite(&code)
                .await
                .map(|val| parse_invite_preview(&code, &val))
                .map_err(|err| err.to_string());
            match &result {
                Ok(preview) => set_cached_invite_embed(code.clone(), InviteEmbedCacheEntry::Loaded(preview.clone())),
                Err(err) => set_cached_invite_embed(code.clone(), InviteEmbedCacheEntry::Invalid(err.clone())),
            }
            let _ = events.send(UiEvent::InvitePreviewLoaded { code, result });
        });
    }

    /// Fetches `GET /invites/{code}` once per code for inline message invite cards,
    /// storing the result in the invite embed cache and notifying the UI via `StateChanged`.
    pub fn ensure_invite_embed_fetched(&self, code: String) {
        {
            let mut cache = lock(invite_embed_cache());
            if cache.contains_key(&code) {
                return;
            }
            cache.insert(code.clone(), InviteEmbedCacheEntry::Loading);
        }
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let entry = match rest.get_invite(&code).await {
                Ok(val) => InviteEmbedCacheEntry::Loaded(parse_invite_preview(&code, &val)),
                Err(err) => InviteEmbedCacheEntry::Invalid(err.to_string()),
            };
            set_cached_invite_embed(code, entry);
            let _ = events.send(UiEvent::StateChanged);
        });
    }

    pub fn accept_invite(&self, code: String) {
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::AcceptInvite(code.clone()));
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .accept_invite(&code)
                .await
                .map(|val| AcceptedInvite {
                    guild_id: val
                        .get("guild")
                        .and_then(|g| g.get("id"))
                        .and_then(Value::as_str)
                        .and_then(Snowflake::parse),
                    channel_id: val
                        .get("channel")
                        .and_then(|c| c.get("id"))
                        .and_then(Value::as_str)
                        .and_then(Snowflake::parse),
                })
                .map_err(|err| InviteAcceptError {
                    code: err.code().map(str::to_owned),
                    message: err.to_string(),
                });
            let _ = events.send(UiEvent::InviteAccepted { code, result });
        });
    }

    pub fn create_guild(&self, seq: u64, name: String, icon: Option<String>) {
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::CreateGuild {
            name: name.clone(),
            icon: icon.clone(),
        });
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = match rest.create_guild(&CreateGuildRequest { name, icon }).await {
                Ok(val) => {
                    let guild_id = val.get("id").and_then(Value::as_str).and_then(Snowflake::parse);
                    let system_channel_id =
                        val.get("system_channel_id").and_then(Value::as_str).and_then(Snowflake::parse);
                    match guild_id {
                        Some(guild_id) => Ok(CreatedGuild { guild_id, system_channel_id }),
                        None => Err("Server returned a community without an ID.".to_owned()),
                    }
                }
                Err(err) => Err(format_create_guild_error(&err)),
            };
            let _ = events.send(UiEvent::GuildCreated { seq, result });
        });
    }

    pub fn leave_guild(
        &self,
        guild_id: Snowflake,
        expected_membership_gen: u64,
        delete_messages: bool,
        password: Option<String>,
    ) {
        let expected_token_gen = self.rest.token_generation();
        let (expected_user, expected_ready_gen, can_leave) = {
            let state = self.state();
            let uid = state.current_user_id();
            let gen_ok = state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_membership_gen;
            let ok = gen_ok
                && uid.is_some_and(|u| {
                    state.guilds.get(&guild_id).is_some_and(|g| g.owner_id != Some(u))
                });
            (uid, state.ready_generation(), ok)
        };
        let Some(expected_user) = expected_user else { return };
        if !can_leave {
            return;
        }
        let effective_password = if delete_messages {
            password.filter(|p| !p.is_empty())
        } else {
            None
        };
        #[cfg(test)]
        super::lock_sent(&self.sent_social).push(SocialCall::LeaveGuild {
            guild_id,
            delete_messages,
            has_password: effective_password.is_some(),
        });
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let closed = self.closed.clone();
        self.runtime.spawn(async move {
            let should_send = || {
                if closed.load(std::sync::atomic::Ordering::Acquire)
                    || rest.token_generation() != expected_token_gen
                {
                    return false;
                }
                let st = lock(&state);
                !closed.load(std::sync::atomic::Ordering::Acquire)
                    && rest.token_generation() == expected_token_gen
                    && st.current_user_id() == Some(expected_user)
                    && st.ready_generation() == expected_ready_gen
                    && st.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_membership_gen
                    && st.guilds.get(&guild_id).is_some_and(|g| g.owner_id != Some(expected_user))
            };
            let result = rest
                .leave_guild_guarded(
                    &guild_id.to_string(),
                    delete_messages,
                    effective_password.as_deref(),
                    Some(expected_token_gen),
                    Some(&should_send),
                )
                .await;
            if closed.load(std::sync::atomic::Ordering::Acquire)
                || rest.token_generation() != expected_token_gen
            {
                return;
            }
            let settlement = {
                let mut st = lock(&state);
                if closed.load(std::sync::atomic::Ordering::Acquire)
                    || rest.token_generation() != expected_token_gen
                    || st.current_user_id() != Some(expected_user)
                    || st.ready_generation() != expected_ready_gen
                {
                    return;
                }
                let Some(settlement) =
                    leave_guild_result(&mut st, guild_id, expected_membership_gen, result, delete_messages)
                else {
                    // Rejoined or a new membership exists: this result is stale.
                    return;
                };
                settlement
            };
            let _ = events.send(UiEvent::GuildLeft {
                guild_id,
                user_id: Some(expected_user),
                ready_gen: expected_ready_gen,
                membership_gen: settlement.membership_gen,
                left: settlement.left,
                error: settlement.error,
            });
            if settlement.state_changed {
                let _ = events.send(UiEvent::StateChanged);
            }
        });
    }

    /// Creates a channel invite (`POST /channels/{c}/invites`), echoing `seq`.
    pub fn create_channel_invite(&self, seq: u64, channel_id: Snowflake, request: CreateInviteRequest) {
        #[cfg(test)]
        super::lock_sent(&self.sent_invites).push((channel_id, request.clone()));
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .create_channel_invite(&channel_id.to_string(), &request)
                .await
                .map_err(|err| err.to_string())
                .and_then(|val| {
                    let code = val
                        .get("code")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "Server response did not include an invite code.".to_owned())?
                        .to_owned();
                    let max_age = val
                        .get("max_age")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok())
                        .unwrap_or_else(|| request.max_age.unwrap_or(0));
                    let max_uses = val
                        .get("max_uses")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok())
                        .unwrap_or_else(|| request.max_uses.unwrap_or(0));
                    let temporary = val
                        .get("temporary")
                        .and_then(Value::as_bool)
                        .unwrap_or_else(|| request.temporary.unwrap_or(false));
                    Ok(CreatedInvite { code, max_age, max_uses, temporary })
                });
            let _ = events.send(UiEvent::InviteCreated { seq, channel_id, result });
        });
    }

    /// Loads active invites for a guild (`GET /guilds/{g}/invites`).
    pub fn list_guild_invites(&self, seq: u64, guild_id: Snowflake) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .list_guild_invites(&guild_id.to_string())
                .await
                .map(|val| fluxer_client_core::rest::parse_guild_invites(&val))
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::GuildInvitesLoaded { seq, guild_id, result });
        });
    }

    /// Revokes an invite code (`DELETE /invites/{code}`).
    pub fn delete_invite(&self, seq: u64, guild_id: Snowflake, code: String) {
        #[cfg(test)]
        super::lock_sent(&self.sent_invite_deletes).push((guild_id, code.clone()));
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let error = rest.delete_invite(&code).await.err().map(|err| err.to_string());
            let _ = events.send(UiEvent::GuildInviteDeleted { seq, guild_id, code, error });
        });
    }

    /// Pauses or enables community invites (`PATCH /guilds/{g}` with `features`).
    pub fn set_guild_invites_disabled(&self, seq: u64, guild_id: Snowflake, disabled: bool) {
        let mut features: Vec<String> = lock(&self.state)
            .guilds
            .get(&guild_id)
            .map(|g| g.toggleable_features())
            .unwrap_or_default();
        features.retain(|f| f != "INVITES_DISABLED");
        if disabled {
            features.push("INVITES_DISABLED".to_owned());
        }
        let patch = fluxer_client_core::rest::GuildPatch {
            features: Some(features),
            ..Default::default()
        };
        #[cfg(test)]
        super::lock_sent(&self.sent_guild_patches).push((guild_id, patch.clone()));
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.update_guild(&guild_id.to_string(), &patch).await {
                Ok(val) => {
                    lock(&state).apply(&Dispatch { t: "GUILD_UPDATE".to_owned(), s: 0, d: val });
                    let _ = events.send(UiEvent::StateChanged);
                    let _ = events.send(UiEvent::GuildInvitesPausedUpdated {
                        seq,
                        guild_id,
                        disabled,
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = events.send(UiEvent::GuildInvitesPausedUpdated {
                        seq,
                        guild_id,
                        disabled,
                        error: Some(err.to_string()),
                    });
                }
            }
        });
    }

    /// Toggles `CLONE_EMOJI_ENABLED` or `CLONE_STICKER_ENABLED` (`PATCH /guilds/{g}` with `features`).
    pub fn set_guild_clone_allowed(&self, seq: u64, guild_id: Snowflake, sticker: bool, allowed: bool) {
        let feature = if sticker { "CLONE_STICKER_ENABLED" } else { "CLONE_EMOJI_ENABLED" };
        let mut features: Vec<String> = lock(&self.state)
            .guilds
            .get(&guild_id)
            .map(|g| g.toggleable_features())
            .unwrap_or_default();
        features.retain(|f| f != feature);
        if allowed {
            features.push(feature.to_owned());
        }
        let patch = fluxer_client_core::rest::GuildPatch {
            features: Some(features),
            ..Default::default()
        };
        #[cfg(test)]
        super::lock_sent(&self.sent_guild_patches).push((guild_id, patch.clone()));
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.update_guild(&guild_id.to_string(), &patch).await {
                Ok(val) => {
                    lock(&state).apply(&Dispatch { t: "GUILD_UPDATE".to_owned(), s: 0, d: val });
                    let _ = events.send(UiEvent::StateChanged);
                    let _ = events.send(UiEvent::GuildCloneAllowedUpdated {
                        seq,
                        guild_id,
                        sticker,
                        allowed,
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = events.send(UiEvent::GuildCloneAllowedUpdated {
                        seq,
                        guild_id,
                        sticker,
                        allowed,
                        error: Some(err.to_string()),
                    });
                }
            }
        });
    }

    /// Loads custom invite code metadata (`GET /guilds/{g}/vanity-url`).
    pub fn get_guild_vanity_url(&self, seq: u64, guild_id: Snowflake) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .get_guild_vanity_url(&guild_id.to_string())
                .await
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::GuildVanityUrlLoaded { seq, guild_id, result });
        });
    }

    /// Updates or removes custom invite code (`PATCH /guilds/{g}/vanity-url`).
    pub fn update_guild_vanity_url(&self, seq: u64, guild_id: Snowflake, code: Option<String>) {
        #[cfg(test)]
        super::lock_sent(&self.sent_vanity_updates).push((guild_id, code.clone()));
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .update_guild_vanity_url(&guild_id.to_string(), code.as_deref())
                .await
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::GuildVanityUrlUpdated { seq, guild_id, result });
        });
    }

    /// Fetches audit log entries (`GET /guilds/{g}/audit-logs`).
    pub fn list_guild_audit_logs(
        &self,
        seq: u64,
        guild_id: Snowflake,
        before: Option<String>,
        action_type: Option<u16>,
        append: bool,
    ) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .list_guild_audit_logs(&guild_id.to_string(), before.as_deref(), action_type, 50)
                .await
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::GuildAuditLogsLoaded { seq, guild_id, append, result });
        });
    }

    /// Lists webhooks in a guild (`GET /guilds/{g}/webhooks`).
    pub fn list_guild_webhooks(&self, seq: u64, guild_id: Snowflake) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .list_guild_webhooks(&guild_id.to_string())
                .await
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::GuildWebhooksLoaded { seq, guild_id, result });
        });
    }

    /// Creates a webhook in `channel_id` (`POST /channels/{c}/webhooks`).
    pub fn create_channel_webhook(&self, seq: u64, guild_id: Snowflake, channel_id: Snowflake, name: String) {
        #[cfg(test)]
        super::lock_sent(&self.sent_webhook_creates).push((channel_id, name.clone()));
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .create_channel_webhook(&channel_id.to_string(), &name)
                .await
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::GuildWebhookSaved { seq, guild_id, result });
        });
    }

    /// Renames a webhook (`PATCH /webhooks/{w}`).
    pub fn update_webhook(&self, seq: u64, guild_id: Snowflake, webhook_id: String, name: String) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .update_webhook(&webhook_id, &name)
                .await
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::GuildWebhookSaved { seq, guild_id, result });
        });
    }

    /// Builds the full executable webhook URL.
    pub fn webhook_url(&self, webhook_id: &str, token: &str) -> String {
        format!(
            "{}/v{}/webhooks/{webhook_id}/{token}",
            self.rest.api_base().trim_end_matches('/'),
            self.rest.api_code_version()
        )
    }

    /// Requests deletion of all current user messages in `guild_id`, echoing `seq`.
    pub fn bulk_delete_my_guild_messages(&self, seq: u64, guild_id: Snowflake, password: Option<String>) {
        #[cfg(test)]
        super::lock_sent(&self.sent_guild_bulk_deletes)
            .push((guild_id, password.as_deref().is_some_and(|p| !p.trim().is_empty())));
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.bulk_delete_my_guild_messages(&guild_id.to_string(), password.as_deref()).await {
                Ok(()) => {
                    if lock(&state).remove_own_messages_in_guild(guild_id) {
                        let _ = events.send(UiEvent::StateChanged);
                    }
                    let _ = events.send(UiEvent::GuildMessagesBulkDeleted { seq, guild_id, error: None });
                }
                Err(err) => {
                    let _ = events.send(UiEvent::GuildMessagesBulkDeleted {
                        seq,
                        guild_id,
                        error: Some(err.to_string()),
                    });
                }
            }
        });
    }

    /// Purges all messages in the personal notes channel (`POST /channels/{c}/messages/purge`).
    pub fn purge_personal_notes(&self, seq: u64, channel_id: Snowflake) {
        #[cfg(test)]
        super::lock_sent(&self.sent_personal_notes_purges).push(channel_id);
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = match rest.purge_personal_notes_messages(&channel_id.to_string()).await {
                Ok(deleted) => {
                    if lock(&state).clear_channel_messages(channel_id) {
                        let _ = events.send(UiEvent::StateChanged);
                    }
                    Ok(deleted)
                }
                Err(err) => Err(err.to_string()),
            };
            let _ = events.send(UiEvent::PersonalNotesPurged { seq, channel_id, result });
        });
    }

    pub fn fetch_discovery_categories(&self) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest.list_discovery_categories().await.map_err(|err| err.to_string());
            let _ = events.send(UiEvent::DiscoveryCategoriesLoaded { result });
        });
    }

    pub fn search_discovery_guilds(&self, seq: u64, query: DiscoveryGuildQuery) {
        #[cfg(test)]
        super::lock_sent(&self.sent_discovery_searches).push(query.clone());
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let offset = query.offset;
            let result = rest
                .search_discovery_guilds(&query)
                .await
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::DiscoveryGuildsLoaded { seq, offset, result });
        });
    }

    pub fn join_discovery_guild(&self, seq: u64, guild_id: Snowflake) {
        #[cfg(test)]
        super::lock_sent(&self.sent_discovery_joins).push(guild_id);
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let error = rest
                .join_discovery_guild(&guild_id.to_string())
                .await
                .err()
                .map(|err| err.to_string());
            let _ = events.send(UiEvent::DiscoveryGuildJoined { seq, guild_id, error });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_invite_code_handles_urls_and_rejects_bad_input() {
        assert_eq!(extract_invite_code("abc123").as_deref(), Some("abc123"));
        assert_eq!(
            extract_invite_code("  https://fluxer.gg/fluxer-port/  ").as_deref(),
            Some("fluxer-port")
        );
        assert_eq!(extract_invite_code("fluxer.gg/my_code").as_deref(), Some("my_code"));
        assert_eq!(
            extract_invite_code("https://fluxer.app/invite/my_code?ref=home#top").as_deref(),
            Some("my_code")
        );
        assert_eq!(extract_invite_code(""), None);
        assert_eq!(extract_invite_code("   "), None);
        assert_eq!(extract_invite_code("has space"), None);
        assert_eq!(extract_invite_code("https://fluxer.gg/"), None);
        assert_eq!(extract_invite_code("fluxer.gg/"), None);
        assert_eq!(extract_invite_code("https://fluxer.app/invite/"), None);
        assert_eq!(extract_invite_code("../admin"), None);
        assert_eq!(extract_invite_code("fluxer.gg"), None);
        assert_eq!(extract_invite_code(&"a".repeat(65)), None);
    }

    #[test]
    fn parse_invite_preview_reads_guild_group_dm_and_counts() {
        let preview = parse_invite_preview(
            "port-invite",
            &json!({
                "guild": { "id": "99", "name": "Rust Testers" },
                "channel": { "id": "101", "name": "welcome" },
                "member_count": 42,
                "presence_count": 7
            }),
        );
        assert_eq!(
            preview,
            InvitePreview {
                code: "port-invite".to_owned(),
                guild_name: "Rust Testers".to_owned(),
                guild_id: Some(Snowflake(99)),
                guild_icon: None,
                channel_id: Some(Snowflake(101)),
                channel_name: Some("welcome".to_owned()),
                member_count: Some(42),
                presence_count: Some(7),
                invites_disabled: false,
                is_group_dm: false,
            }
        );

        let dm_preview = parse_invite_preview(
            "dm-invite",
            &json!({
                "channel": { "id": "505", "name": "Weekend Crew" },
                "member_count": 5
            }),
        );
        assert_eq!(
            dm_preview,
            InvitePreview {
                code: "dm-invite".to_owned(),
                guild_name: "Weekend Crew".to_owned(),
                guild_id: None,
                guild_icon: None,
                channel_id: Some(Snowflake(505)),
                channel_name: None,
                member_count: Some(5),
                presence_count: None,
                invites_disabled: false,
                is_group_dm: true,
            }
        );
    }

    #[test]
    fn extract_invite_codes_from_message_parses_urls_only() {
        assert_eq!(
            extract_invite_codes_from_message("join https://fluxer.gg/abc123 and https://example.com/invite/xyz_9!"),
            vec!["abc123".to_owned(), "xyz_9".to_owned()]
        );
        assert_eq!(
            extract_invite_codes_from_message("fluxer://invite/local-1 https://fluxer.gg/local-1"),
            vec!["local-1".to_owned()]
        );
        assert!(extract_invite_codes_from_message("plain words without links").is_empty());
    }
}
