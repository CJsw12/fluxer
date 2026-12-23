//! Network side of a logged-in session: REST client, gateway connection and
//! the shared `ClientState`. Everything here runs on the tokio runtime; the
//! UI only receives `UiEvent`s and reads the state under the mutex.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use fluxer_client_core::gateway::{self, Compression, GatewayConfig, GatewayEvent, GatewayHandle, IdentifyProperties};
use fluxer_client_core::rest::{
    AckRequest, AuthSession, BackupCode, ClientIdentity, ConnectionPatch, DeveloperApplication, DiscoveryCategory, DiscoveryGuildList,
    DiscoveryOptions, Endpoints, GuildBanEntry, MessageQuery, MessageSearchOutcome, PinsQuery, RestClient, RestConfig,
    RestError, Secret, SecretToken, SecurityVerification, SendMessageRequest, TransportPolicy, UserConnection, UserProfileFull, WebAuthnCredential,
    attachment_file_size_limit, discover_with,
};
#[cfg(test)]
use fluxer_client_core::rest::{
    CreateInviteRequest, DiscoveryGuildQuery, GuildSettingsPatch, MessageSearchRequest, UserSettingsPatch,
};
use fluxer_client_core::state::{ClientState, LoadMode, Message, PAGE_SIZE, Snowflake};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::notify::{
    Notification, NotifyFocus, RelationshipNotification, SpeechCandidate, notification_for,
    relationship_notification_for,
};

const REPLY_TARGET_RETRY_DELAY: Duration = Duration::from_secs(2);
type ReplyTargetRequests = BTreeMap<(u64, Snowflake, Snowflake), Option<Instant>>;

/// Which official small error modal to open (`ui/error_modal.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorModalKind {
    /// `MessageSendFailedModal`; `attachments` selects the upload wording.
    SendFailed { attachments: bool },
    SendTooQuick { retry_after_secs: Option<u64> },
    /// `MessageEditTooQuickModal`; `retry_after_secs` is the rounded-up wait, if known.
    EditTooQuick { retry_after_secs: Option<u64> },
    /// `PinFailedModal`; `dm_restricted` selects the interaction-blocked wording.
    PinFailed { unpin: bool, dm_restricted: bool },
    /// `useEntranceSound` library quota reached (`LIBRARY_FULL_*`), opened over Settings.
    EntranceSoundLibraryFull { max: usize },
    /// `useEntranceSound` rejected file (`Invalid audio file`): over the size limit or an unsupported type.
    EntranceSoundRejected { too_large: bool },
    /// `TooManyAttachmentsModal`: more than `max` files in one message.
    TooManyAttachments { max: usize },
    /// `FileSizeTooLargeModal`; `files` is the oversized file count when known (`oversizedFileCount`).
    FileSizeTooLarge { limit: u64, files: Option<usize> },
}

impl ErrorModalKind {
    /// Modals opened from Settings stack over it (`overlay_parent`) instead of being skipped.
    pub fn stacks_over_settings(&self) -> bool {
        matches!(self, Self::EntranceSoundLibraryFull { .. } | Self::EntranceSoundRejected { .. })
    }
}

pub(crate) enum TotpAction {
    Enable { key: Secret, code: Secret },
    Disable(Secret),
    BackupCodes { regenerate: bool },
}

/// Which two-factor write a [`UiEvent::TotpActionFinished`] answers (the dialog may be gone by then).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TotpKind {
    Enable,
    Disable,
    View,
    Regenerate,
}

impl TotpAction {
    fn kind(&self) -> TotpKind {
        match self {
            TotpAction::Enable { .. } => TotpKind::Enable,
            TotpAction::Disable(_) => TotpKind::Disable,
            TotpAction::BackupCodes { regenerate: false } => TotpKind::View,
            TotpAction::BackupCodes { regenerate: true } => TotpKind::Regenerate,
        }
    }
}

/// A failed account-security request, already worded for the user.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AccountSecurityError {
    pub message: String,
    /// The write may have been applied; the UI must not retry on its own and re-reads the state.
    pub outcome_unknown: bool,
}

/// Error codes whose meaning is "the account state is not what this client showed".
fn security_state_is_stale(code: Option<&str>) -> bool {
    matches!(code, Some("TWO_FA_ALREADY_ENABLED" | "TOTP_NOT_ENABLED"))
}

pub(crate) fn account_security_failure(error: &RestError) -> AccountSecurityError {
    use crate::ui::l10n::tr;
    let outcome_unknown = error.outcome_unknown();
    let message = match error.code() {
        Some("SUDO_MODE_REQUIRED") => tr("Verification is required. Use your current password or authenticator code when prompted, or finish in the web client if your account uses a different verification method."),
        Some("INVALID_PASSWORD") => tr("That password is incorrect."),
        Some("INVALID_MFA_CODE") => tr("That authenticator code is invalid or expired."),
        // Official `ErrorI18nMessages.ts` wording.
        Some("TWO_FA_ALREADY_ENABLED") => tr("Two-factor authentication is already enabled."),
        Some("TOTP_NOT_ENABLED") => tr("Two-factor authentication using an authenticator app isn't enabled for this account."),
        Some("PASSWORD_NOT_SET") => tr("Password isn't set."),
        Some("SUDO_SECOND_FACTOR_REQUIRED") => tr("Confirm it's you with your authenticator app, passkey or a backup code."),
        Some("MFA_EMAIL_VERIFICATION_REQUIRED") => tr("Confirm your email address to use two-factor authentication or passkeys."),
        Some(code) if !code.starts_with("HTTP_") && !outcome_unknown => {
            format!("{} ({code})", tr("The account security request failed. Try again."))
        }
        _ if outcome_unknown => tr("We couldn't confirm whether the change was applied. Check your account security settings before trying again."),
        _ => match error {
            RestError::RateLimited { .. } => tr("Too many requests. Try again in a moment."),
            RestError::NotAuthenticated => tr("Sign in again to manage account security."),
            RestError::InvalidArgument(_) => tr("The current device could not be identified. Refresh the device list and try again."),
            _ => tr("The account security request failed. Try again."),
        },
    };
    AccountSecurityError { message, outcome_unknown }
}

/// Re-reads `authenticator_types` after a security write whose outcome is unknown or contradicted
/// the cached state, then asks the UI to redraw the Account card.
async fn resync_authenticators(rest: &RestClient, state: &Arc<Mutex<ClientState>>, events: &mpsc::UnboundedSender<UiEvent>) {
    if let Ok(me) = rest.get_me().await {
        lock(state).sync_authenticator_types(&me);
        let _ = events.send(UiEvent::StateChanged);
    }
}

fn account_security_error(error: RestError) -> String {
    account_security_failure(&error).message
}

/// Something the UI should react to. The UI re-reads the state on every
/// event, so events only say *that* something changed plus status/errors.
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    StateChanged,
    GuildAvailable { guild_id: Snowflake },
    Gateway(GatewayStatus),
    /// A REST page for the channel was applied (or failed).
    HistoryLoaded { channel_id: Snowflake, stamp: HistoryStamp, error: Option<String> },
    /// A plain message send failed (shown as "Message not sent: ...").
    SendFailed { error: String },
    /// A message action (reply, reaction, edit, delete) failed; `error`
    /// already names the action.
    ActionFailed { error: String },
    /// Like `ActionFailed`, but scoped to the `(user_id, ready_gen)` session (and optional
    /// `(guild_id, guild_membership_gen)` pairs) that initiated the request so stale errors queued before
    /// a reconnect `READY`, guild leave, or `close_session()` are dropped when drained.
    SessionActionFailed {
        user_id: Option<Snowflake>,
        ready_gen: u64,
        guild_scopes: Vec<(Snowflake, u64)>,
        error: String,
    },
    /// A GIF picker request finished (`seq` identifies the request; stale ones are ignored).
    GifsLoaded { seq: u64, result: Result<Vec<fluxer_client_core::rest::Gif>, String> },
    /// A failure the official client shows as a small error modal
    /// (`MessageEditTooQuickModal`, `PinFailedModal`, `MessageSendFailedModal`).
    ErrorModal(ErrorModalKind),
    /// `open_dm` created (or found) the DM channel; it is in the state.
    DmOpened { channel_id: Snowflake },
    /// `ENTRANCE_SOUND_PLAY`: another member's entrance sound should play in our voice channel.
    EntranceSoundPlay { user_id: Snowflake, channel_id: Snowflake, hash: String, url: String, duration_ms: u64 },
    /// An incoming message should play a sound and maybe show a toast.
    Notify(Notification),
    /// An incoming friend request or accepted friend should play a sound and show a toast.
    NotifyRelationship(RelationshipNotification),
    Narrate(SpeechCandidate),
    /// A toast was clicked: focus the window, open the channel, and jump to the message.
    NotificationClicked { guild_id: Option<Snowflake>, channel_id: Snowflake, message_id: Snowflake },
    /// A friend request / friend accepted toast was clicked: focus the window and open Friends.
    RelationshipNotificationClicked { open_pending: bool },
    /// Upload progress of the pending message `nonce`, 0..=100.
    UploadProgress { nonce: Snowflake, percent: u8 },
    /// The upload finished, even if its optimistic row was evicted.
    UploadEnded { nonce: Snowflake, error: Option<UploadFailure> },
    /// A user profile fetch finished.
    ProfileLoaded {
        user_id: Snowflake,
        guild_id: Option<Snowflake>,
        result: Result<UserProfileFull, String>,
    },
    /// A user note save finished (error is `Some` on failure after rollback).
    NoteSaved { user_id: Snowflake, error: Option<String> },
    AvatarUpdated { error: Option<String> },
    /// Result of `POST /guilds/{id}/emojis/clone` (the reactions modal `Clone emoji to...` item).
    EmojiCloned { source: String, target: String, error: Option<String> },
    /// `GET /guilds/{g}/emojis` or `/stickers` finished (Community settings Emoji / Stickers tabs).
    GuildExpressionsLoaded { seq: u64, guild_id: Snowflake, sticker: bool, result: Result<serde_json::Value, String> },
    /// Upload, rename or delete of a guild emoji or sticker finished; `error` is the server message (a bulk upload
    /// joins its per-file failures).
    GuildExpressionChanged { seq: u64, guild_id: Snowflake, sticker: bool, error: Option<String> },
    /// Friend request by username/tag finished.
    FriendRequestSent { input: String, error: Option<String> },
    /// `GET /invites/{code}` preview finished.
    InvitePreviewLoaded { code: String, result: Result<InvitePreview, String> },
    /// `POST /invites/{code}` accept finished; `Ok(AcceptedInvite)`.
    InviteAccepted { code: String, result: Result<AcceptedInvite, InviteAcceptError> },
    /// `POST /guilds` community creation finished; `Ok(CreatedGuild)`.
    GuildCreated { seq: u64, result: Result<CreatedGuild, String> },
    /// `DELETE /users/@me/guilds/{id}` finished. Scoped to the `(user_id, ready_gen)`
    /// session and the `(guild_id, membership_gen)` membership so results queued
    /// before a reconnect, account switch, or rejoin are dropped when drained.
    /// `left` is set when the membership ended for this leave (success, cleanup
    /// failure after leaving, or its gateway `GUILD_DELETE` echo already arrived),
    /// allowing the UI guard to accept one duplicate echo generation bump.
    GuildLeft {
        guild_id: Snowflake,
        user_id: Option<Snowflake>,
        ready_gen: u64,
        membership_gen: u64,
        left: bool,
        error: Option<String>,
    },
    /// `POST /search/messages` finished for client request `seq`.
    SearchLoaded { seq: u64, result: Result<MessageSearchOutcome, String> },
    /// `POST /users/@me/channels` finished for a group DM (`Ok(channel_id)`).
    GroupDmCreated { seq: u64, result: Result<Snowflake, String> },
    /// `DELETE /channels/{id}` finished for a group DM.
    GroupDmLeft { channel_id: Snowflake, error: Option<String> },
    /// `POST /guilds/{guild_id}/channels` finished (`Ok(channel_id)`).
    ChannelCreated { seq: u64, guild_id: Snowflake, result: Result<Snowflake, String> },
    /// `GET /channels/{channel_id}/rtc-regions` finished (empty on failure).
    RtcRegionsLoaded { channel_id: Snowflake, regions: Vec<(String, String)> },
    /// `PATCH /channels/{channel_id}` finished.
    ChannelUpdated { seq: u64, channel_id: Snowflake, error: Option<String> },
    /// `DELETE /channels/{channel_id}` finished for a guild channel or category.
    ChannelDeleted { seq: u64, channel_id: Snowflake, error: Option<String> },
    AccessChanged { seq: u64, error: Option<String> },
    /// `GET /users/@me/memes` finished (fallback when READY `favorite_memes` was empty).
    FavoriteMemesLoaded {
        seq: u64,
        result: Result<Vec<fluxer_client_core::state::FavoriteMeme>, String>,
    },
    /// `POST /channels/{c}/messages/{m}/memes` finished.
    FavoriteMemeSaved {
        meme_id: String,
        attachment_id: Option<String>,
        url: String,
        error: Option<String>,
    },
    /// `DELETE /users/@me/memes/{id}` finished.
    FavoriteMemeDeleted {
        meme_id: String,
        error: Option<String>,
    },
    /// A URL-only `favoriteGifs` bundle edit finished (clears the star's pending state).
    FavoriteGifsEdited {
        url: Option<String>,
        error: Option<String>,
    },
    /// `DELETE /channels/{c}/messages/{m}/attachments/{a}` finished.
    AttachmentDeleted {
        channel_id: Snowflake,
        message_id: Snowflake,
        attachment_id: String,
        error: Option<String>,
    },
    /// Kick / ban / timeout / nickname update finished for a guild member.
    MemberModerated { seq: u64, guild_id: Snowflake, user_id: Snowflake, error: Option<String> },
    /// `POST /guilds/{guild_id}/members-search` finished.
    GuildMembersSearched {
        seq: u64,
        guild_id: Snowflake,
        result: Result<fluxer_client_core::rest::GuildMemberSearchResponse, String>,
    },
    /// `GET /guilds/{guild_id}/bans` finished.
    GuildBansLoaded { seq: u64, guild_id: Snowflake, result: Result<Vec<GuildBanEntry>, String> },
    /// `DELETE /guilds/{guild_id}/bans/{user_id}` finished.
    MemberUnbanned { seq: u64, guild_id: Snowflake, user_id: Snowflake, error: Option<String> },
    /// Voice session or channel voice member state changed (contains no credentials).
    VoiceChanged,
    /// `GET /users/@me/mfa/webauthn/credentials` finished.
    WebAuthnCredentialsLoaded { result: Result<Vec<WebAuthnCredential>, String> },
    /// Passkey registration or deletion finished (`error: None` means success).
    WebAuthnMutationFinished { status: Option<String>, error: Option<String> },
    TotpActionFinished { request: u64, kind: TotpKind, result: Result<Vec<BackupCode>, AccountSecurityError> },
    AuthSessionsLoaded { request: u64, result: Result<Vec<AuthSession>, String> },
    OtherDevicesLoggedOut { request: u64, result: Result<(), AccountSecurityError> },
    /// `GET /users/@me/connections` finished.
    ConnectionsLoaded { result: Result<Vec<UserConnection>, String> },
    /// `PATCH /users/@me/connections/{type}/{id}` finished.
    ConnectionUpdated { result: Result<UserConnection, String> },
    /// `GET /oauth2/applications/@me` finished.
    ApplicationsLoaded { result: Result<Vec<DeveloperApplication>, String> },
    /// `GET /oauth2/applications/{id}` finished.
    ApplicationLoaded { app_id: String, result: Result<DeveloperApplication, String> },
    /// `GET /channels/{channel_id}/messages/pins` finished.
    PinsLoaded { seq: u64, channel_id: Snowflake, result: Result<Vec<Message>, String> },
    /// `GET /users/@me/saved-messages` finished.
    SavedMessagesLoaded { error: Option<String> },
    /// Forward submission finished for `seq`.
    MessageForwarded { seq: u64, target_channels: Vec<Snowflake>, error: Option<String> },
    /// `POST /channels/{c}/messages/{m}/threads` finished.
    ThreadCreated { seq: u64, result: Result<Snowflake, String> },
    /// `GET /channels/{t}/thread-members` finished.
    ThreadMembersLoaded {
        seq: u64,
        thread_id: Snowflake,
        result: Result<Vec<fluxer_client_core::state::ThreadMember>, String>,
    },
    /// `PATCH /channels/{t}/thread-members/@me/settings` finished.
    ThreadSettingsUpdated {
        thread_id: Snowflake,
        muted: bool,
        error: Option<String>,
    },
    /// `POST /channels/{c}/messages/{m}/crosspost` finished.
    MessagePublished {
        channel_id: Snowflake,
        message_id: Snowflake,
        error: Option<String>,
    },
    /// `GET /reports/flows/{target_type}` finished.
    ReportFlowLoaded {
        seq: u64,
        result: Result<fluxer_client_core::rest::ReportFlowResponse, String>,
    },
    /// `POST /reports/flows/{target_type}/submissions` finished.
    ReportSubmitted { seq: u64, error: Option<String> },
    /// `POST /channels/{c}/invites` finished.
    InviteCreated { seq: u64, channel_id: Snowflake, result: Result<CreatedInvite, String> },
    /// `GET /guilds/{g}/invites` finished.
    GuildInvitesLoaded {
        seq: u64,
        guild_id: Snowflake,
        result: Result<Vec<fluxer_client_core::rest::GuildInviteMetadata>, String>,
    },
    /// `DELETE /invites/{code}` finished.
    GuildInviteDeleted { seq: u64, guild_id: Snowflake, code: String, error: Option<String> },
    /// `PATCH /guilds/{g}` toggling `INVITES_DISABLED` finished.
    GuildInvitesPausedUpdated { seq: u64, guild_id: Snowflake, disabled: bool, error: Option<String> },
    /// `PATCH /guilds/{g}` toggling `CLONE_EMOJI_ENABLED` or `CLONE_STICKER_ENABLED` finished.
    GuildCloneAllowedUpdated { seq: u64, guild_id: Snowflake, sticker: bool, allowed: bool, error: Option<String> },
    /// `GET /guilds/{g}/vanity-url` finished.
    GuildVanityUrlLoaded {
        seq: u64,
        guild_id: Snowflake,
        result: Result<fluxer_client_core::rest::GuildVanityUrl, String>,
    },
    /// `PATCH /guilds/{g}/vanity-url` finished.
    GuildVanityUrlUpdated {
        seq: u64,
        guild_id: Snowflake,
        result: Result<Option<String>, String>,
    },
    /// `GET /guilds/{g}/audit-logs` finished.
    GuildAuditLogsLoaded {
        seq: u64,
        guild_id: Snowflake,
        append: bool,
        result: Result<fluxer_client_core::rest::GuildAuditLogPage, String>,
    },
    /// `GET /guilds/{g}/webhooks` finished.
    GuildWebhooksLoaded {
        seq: u64,
        guild_id: Snowflake,
        result: Result<Vec<fluxer_client_core::rest::GuildWebhook>, String>,
    },
    /// `POST /channels/{c}/webhooks` or `PATCH /webhooks/{w}` finished.
    GuildWebhookSaved {
        seq: u64,
        guild_id: Snowflake,
        result: Result<fluxer_client_core::rest::GuildWebhook, String>,
    },
    /// `PATCH /guilds/{g}` community overview save finished.
    GuildUpdated { seq: u64, guild_id: Snowflake, error: Option<String> },
    /// `POST /guilds/{g}/members-search` for owner transfer candidates finished.
    OwnerTransferCandidatesLoaded {
        seq: u64,
        guild_id: Snowflake,
        result: Result<Vec<fluxer_client_core::rest::GuildMemberSearchHit>, String>,
    },
    /// `POST /users/@me/guilds/{g}/messages/bulk-delete-mine` finished.
    GuildMessagesBulkDeleted { seq: u64, guild_id: Snowflake, error: Option<String> },
    /// `POST /channels/{c}/messages/purge` finished for personal notes.
    PersonalNotesPurged { seq: u64, channel_id: Snowflake, result: Result<u64, String> },
    /// `GET /discovery/categories` finished.
    DiscoveryCategoriesLoaded { result: Result<Vec<DiscoveryCategory>, String> },
    /// `GET /discovery/guilds` finished for `seq` at `offset`.
    DiscoveryGuildsLoaded { seq: u64, offset: u32, result: Result<DiscoveryGuildList, String> },
    /// `POST /discovery/guilds/{g}/join` finished.
    DiscoveryGuildJoined { seq: u64, guild_id: Snowflake, error: Option<String> },
}

#[cfg(test)]
impl UiEvent {
    pub(crate) fn action_failed_error(&self) -> Option<&str> {
        match self {
            Self::ActionFailed { error } | Self::SessionActionFailed { error, .. } => Some(error.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum GatewayStatus {
    Connecting,
    Ready,
    Reconnecting { attempt: u32 },
    Closed { reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryStamp {
    request: u64,
    ready_generation: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UploadFailure {
    pub message: String,
    pub uncertain: bool,
    /// The user cancelled the upload (official: abort, no modal).
    pub cancelled: bool,
    /// The server rejected the file size (413); the per-file limit that applied.
    pub too_large_limit: Option<u64>,
    pub rate_limit: Option<Option<u64>>,
}

/// Instance endpoints plus a REST client for them (token not set yet).
#[derive(Clone)]
pub struct Instance {
    pub endpoints: Endpoints,
    pub rest: Arc<RestClient>,
}

/// Discovery + REST client construction (`discover_with` resolves the typed
/// address itself).
pub async fn connect_instance(input: &str, allow_insecure_loopback: bool) -> Result<Instance> {
    let policy = TransportPolicy { allow_insecure_loopback };
    let options = DiscoveryOptions { policy, ..DiscoveryOptions::default() };
    let endpoints = discover_with(input, &options).await?;
    instance_from_endpoints(endpoints, allow_insecure_loopback)
}

/// REST client for already known endpoints (discovery or the session cache).
pub fn instance_from_endpoints(endpoints: Endpoints, allow_insecure_loopback: bool) -> Result<Instance> {
    let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
    config.policy = TransportPolicy { allow_insecure_loopback };
    let rest = RestClient::new(config)?;
    Ok(Instance { endpoints, rest: Arc::new(rest) })
}

pub fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) use lock as lock_sent;

mod actions;
#[cfg(test)]
mod history_tests;

pub use actions::TypingSender;
pub(crate) mod access;
mod channels;
mod group_dm;
mod guilds;
mod members;
mod moderation;
mod navigation;
mod profile;
mod search;
mod settings;
mod social;
mod upload;
pub(crate) use upload::set_sequential_file_send;
pub(crate) mod voice;
pub(crate) mod voice_ipc;

#[cfg(test)]
pub use channels::GuildChannelCall;
#[cfg(test)]
pub use group_dm::GroupDmCall;
#[cfg(test)]
pub use moderation::ModerationCall;
#[cfg(test)]
pub use social::SocialCall;
#[cfg(test)]
pub(crate) use social::{format_leave_guild_error, leave_guild_result};
pub use social::{
    AcceptedInvite, CreatedGuild, CreatedInvite, InviteAcceptError, InviteEmbedCacheEntry, InvitePreview,
    cached_invite_embed, extract_invite_code, extract_invite_codes_from_message,
};

/// Applies the synced `sanitize_urls` preference to outgoing new-message content
/// (`UrlSanitizationUtils.maybeSanitizeOutgoingMessage`).
pub(super) fn sanitize_outgoing_content(state: &ClientState, content: String) -> String {
    let enabled = fluxer_client_core::rest::UserSettingsPatch::sanitize_urls(&state.user_settings.raw);
    fluxer_client_core::tracking_url::maybe_sanitize_outgoing_message(&content, enabled)
}

/// `applyOutgoingEmoticonConversion` from `MessageRequestUtils.ts` (reads synced `ChatInputSettings.convertEmoticons`).
pub(super) fn apply_emoticon_conversion(state: &ClientState, content: String) -> String {
    let enabled = fluxer_client_core::rest::UserSettingsPatch::convert_emoticons(&state.user_settings.raw);
    if enabled {
        fluxer_client_core::emoticons::convert_emoticons_to_emoji(&content)
    } else {
        content
    }
}

/// `normalizeMessageContent` order: emoticon conversion, then URL tracking sanitization.
pub(super) fn normalize_outgoing_content(state: &ClientState, content: String) -> String {
    let content = apply_emoticon_conversion(state, content);
    sanitize_outgoing_content(state, content)
}

/// A logged-in session. Cloning shares the same connection and state.
#[derive(Clone)]
pub struct Backend {
    runtime: Handle,
    rest: Arc<RestClient>,
    state: Arc<Mutex<ClientState>>,
    events: mpsc::UnboundedSender<UiEvent>,
    gateway: Option<GatewayHandle>,
    last_nonce: Arc<AtomicU64>,
    /// Instance media endpoint (avatars), from discovery.
    media: Option<Arc<str>>,
    attachment_limit_rules: Value,
    pub(crate) static_cdn: Option<Arc<str>>,
    /// Web app origin for `Copy message link`.
    webapp: Option<Arc<str>>,
    /// Invite link base origin from discovery (`endpoints.invite`).
    invite_origin: Option<Arc<str>>,
    /// WebAuthn relying-party origin derived from discovery endpoints.
    webauthn_origin: Option<Arc<str>>,
    /// Hostnames belonging to the active Fluxer instance (trusted external links).
    instance_hosts: Arc<[String]>,
    /// Window focus and viewed channel for the notification decision.
    focus: Arc<NotifyFocus>,
    /// `services.gif_enabled` of the discovery document (the picker's GIF tab and composer button).
    gif_enabled: bool,
    /// `gif.display_name` of the discovery document (search placeholder `Search {name}`).
    gif_provider_name: Option<Arc<str>>,
    /// Monotonic sequence counters so overlapping note/settings saves never
    /// roll back a newer change on an older failure.
    note_seq: Arc<AtomicU64>,
    settings_seq: Arc<AtomicU64>,
    trusted_domains_seq: Arc<AtomicU64>,
    trusted_domains_write_lock: Arc<tokio::sync::Mutex<()>>,
    /// Strict FIFO queue tail for synced-preferences writes so rapid calls execute in
    /// submission order regardless of Tokio task wake ordering.
    pub(super) synced_preferences_queue_tail: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
    pub(super) synced_preferences_in_flight: Arc<AtomicUsize>,
    default_hide_muted_seq: Arc<AtomicU64>,
    default_hide_muted_write_lock: Arc<tokio::sync::Mutex<()>>,
    closed: Arc<AtomicBool>,
    guild_write_locks: Arc<Mutex<BTreeMap<Option<Snowflake>, Arc<tokio::sync::Mutex<()>>>>>,
    guild_settings_seq: Arc<Mutex<BTreeMap<(Option<Snowflake>, String), u64>>>,
    pub(super) guild_settings_in_flight: Arc<Mutex<BTreeMap<(Snowflake, String), usize>>>,
    guild_hide_muted_seq: Arc<Mutex<BTreeMap<Snowflake, u64>>>,
    channel_override_writes: Arc<Mutex<BTreeMap<Option<Snowflake>, settings::ChannelOverrideWrites>>>,
    /// Per-channel monotonic counter so stale `load_page` replies never overwrite a newer jump/reload.
    history_seq: Arc<Mutex<BTreeMap<Snowflake, u64>>>,
    /// Per-channel monotonic counter so stale group DM rename replies never overwrite a newer edit.
    rename_group_dm_seq: Arc<Mutex<BTreeMap<Snowflake, u64>>>,
    /// Per READY generation, `None` means in flight and `Some` is the next retry time.
    reply_target_requests: Arc<Mutex<ReplyTargetRequests>>,
    parent_syncs: channels::PendingChannelSyncs,
    /// Backend-owned voice session, server-issued credentials, and media task handles.
    voice: Arc<Mutex<voice::VoiceManager>>,
    /// Every `POST .../messages` body, in order (tests check what the
    /// composer sent; the test runtime never runs the request).
    #[cfg(test)]
    pub(crate) sent: Arc<Mutex<Vec<(Snowflake, SendMessageRequest)>>>,
    /// Recipients of every `open_dm` call (tests).
    #[cfg(test)]
    pub(crate) opened_dms: Arc<Mutex<Vec<Snowflake>>>,
    /// Every multipart send: channel, JSON part and files (tests).
    #[cfg(test)]
    pub(crate) sent_uploads: Arc<Mutex<Vec<upload::SentUpload>>>,
    /// Every message page requested: channel, mode, anchor id (tests).
    #[cfg(test)]
    pub(crate) page_loads: Arc<Mutex<Vec<(Snowflake, LoadMode, Option<Snowflake>)>>>,
    /// Saved user notes `(user_id, note)` (tests).
    #[cfg(test)]
    pub(crate) saved_notes: Arc<Mutex<Vec<(Snowflake, Option<String>)>>>,
    /// Sent `PATCH /users/@me/settings` payloads (tests).
    #[cfg(test)]
    pub(crate) sent_settings: Arc<Mutex<Vec<UserSettingsPatch>>>,
    /// `(hide, apply_to_existing)` arguments of every `set_default_hide_muted_channels` call (tests).
    #[cfg(test)]
    pub(crate) sent_default_hide_muted: Arc<Mutex<Vec<(bool, bool)>>>,
    #[cfg(test)]
    pub(crate) sent_gif_shares: Arc<Mutex<Vec<(String, String)>>>,
    /// Sent `PATCH /users/@me/guilds/{g|@me}/settings` payloads (tests).
    #[cfg(test)]
    pub(crate) sent_guild_settings: Arc<Mutex<Vec<(Option<Snowflake>, GuildSettingsPatch)>>>,
    /// Recorded social & community actions (tests).
    #[cfg(test)]
    pub(crate) sent_social: Arc<Mutex<Vec<SocialCall>>>,
    /// Sent `POST /search/messages` requests (tests).
    #[cfg(test)]
    pub(crate) sent_searches: Arc<Mutex<Vec<MessageSearchRequest>>>,
    /// Recorded group DM actions (tests).
    #[cfg(test)]
    pub(crate) sent_group_dm: Arc<Mutex<Vec<GroupDmCall>>>,
    /// Recorded guild channel CRUD actions (tests).
    #[cfg(test)]
    pub(crate) sent_guild_channels: Arc<Mutex<Vec<GuildChannelCall>>>,
    /// Recorded guild member moderation actions (tests).
    #[cfg(test)]
    pub(crate) sent_moderation: Arc<Mutex<Vec<ModerationCall>>>,
    /// Recorded gateway opcode 4 VOICE_STATE_UPDATE payloads (tests).
    #[cfg(test)]
    pub(crate) sent_voice_states: Arc<Mutex<Vec<fluxer_client_core::gateway::VoiceStateUpdate>>>,
    /// Recorded `POST /channels/{c}/messages/{m}/threads` payloads (tests).
    #[cfg(test)]
    pub(crate) sent_thread_creates: Arc<Mutex<Vec<(Snowflake, Snowflake, fluxer_client_core::rest::CreateThreadFromMessageRequest)>>>,
    /// Recorded `POST /channels/{c}/invites` requests (tests).
    #[cfg(test)]
    pub(crate) sent_invites: Arc<Mutex<Vec<(Snowflake, CreateInviteRequest)>>>,
    /// Recorded `DELETE /invites/{code}` requests `(guild_id, code)` (tests).
    #[cfg(test)]
    pub(crate) sent_invite_deletes: Arc<Mutex<Vec<(Snowflake, String)>>>,
    /// Recorded `PATCH /guilds/{g}` payloads (tests).
    #[cfg(test)]
    pub(crate) sent_guild_patches: Arc<Mutex<Vec<(Snowflake, fluxer_client_core::rest::GuildPatch)>>>,
    /// Recorded `PATCH /guilds/{g}/vanity-url` payloads (tests).
    #[cfg(test)]
    pub(crate) sent_vanity_updates: Arc<Mutex<Vec<(Snowflake, Option<String>)>>>,
    /// Recorded `POST /channels/{c}/webhooks` payloads (tests).
    #[cfg(test)]
    pub(crate) sent_webhook_creates: Arc<Mutex<Vec<(Snowflake, String)>>>,
    /// Recorded `POST /users/@me/guilds/{g}/messages/bulk-delete-mine` calls `(guild_id, had_password)` (tests).
    #[cfg(test)]
    pub(crate) sent_guild_bulk_deletes: Arc<Mutex<Vec<(Snowflake, bool)>>>,
    /// Recorded `POST /channels/{c}/messages/purge` personal notes purges (tests).
    #[cfg(test)]
    pub(crate) sent_personal_notes_purges: Arc<Mutex<Vec<Snowflake>>>,
    /// Recorded `POST /channels/{c}/call/ring` requests `(channel_id, recipients)` (tests).
    #[cfg(test)]
    pub(crate) sent_call_rings: Arc<Mutex<Vec<(Snowflake, Option<Vec<Snowflake>>)>>>,
    #[cfg(test)]
    pub(crate) sent_call_stop_rings: Arc<Mutex<Vec<(Snowflake, Option<Vec<Snowflake>>)>>>,
    /// Recorded `GET /discovery/guilds` requests (tests).
    #[cfg(test)]
    pub(crate) sent_discovery_searches: Arc<Mutex<Vec<DiscoveryGuildQuery>>>,
    /// Recorded `POST /discovery/guilds/{g}/join` requests (tests).
    #[cfg(test)]
    pub(crate) sent_discovery_joins: Arc<Mutex<Vec<Snowflake>>>,
}

impl Backend {
    /// Starts the gateway and the task that applies its dispatches to the
    /// state. The caller has already set `token` on `instance.rest`.
    pub fn start(
        runtime: Handle,
        instance: Instance,
        token: SecretToken,
    ) -> Result<(Self, mpsc::UnboundedReceiver<UiEvent>)> {
        let url = url::Url::parse(&instance.endpoints.gateway).context("gateway URL from discovery is invalid")?;
        let config = GatewayConfig {
            url,
            token: token.expose().to_owned(),
            properties: IdentifyProperties {
                os: std::env::consts::OS.to_owned(),
                browser: "Fluxer Rust".to_owned(),
                device: "desktop".to_owned(),
                extra: serde_json::Map::new(),
            },
            compress: Compression::ZstdStream,
            flags: 0,
            initial_guild_id: None,
            presence: None,
        };
        let (gateway, gateway_events) = {
            let _guard = runtime.enter();
            gateway::spawn(config)?
        };
        let (mut backend, rx) = Self::new(runtime, instance.rest, Some(gateway));
        backend.media = instance.endpoints.media.as_deref().map(Arc::from);
        backend.attachment_limit_rules = instance.endpoints.attachment_limit_rules();
        backend.gif_enabled = instance
            .endpoints
            .document
            .pointer("/services/gif_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        backend.gif_provider_name = instance
            .endpoints
            .document
            .pointer("/gif/display_name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(Arc::from);
        backend.static_cdn = instance.endpoints.static_cdn.as_deref().map(Arc::from);
        backend.webapp = derive_webapp_origin(&instance.endpoints).map(Arc::from);
        backend.invite_origin = instance.endpoints.invite.as_deref().map(|u| Arc::from(u.trim_end_matches('/')));
        backend.webauthn_origin = crate::webauthn::derive_origin(&instance.endpoints).ok().map(Arc::from);
        let hosts = crate::trusted_domains::hosts_from_urls(
            [
                Some(instance.endpoints.api.as_str()),
                Some(instance.endpoints.gateway.as_str()),
                instance.endpoints.media.as_deref(),
                instance.endpoints.static_cdn.as_deref(),
                instance.endpoints.upload_relay.as_deref(),
                instance.endpoints.invite.as_deref(),
                instance.endpoints.webapp.as_deref(),
            ]
            .into_iter()
            .flatten(),
        );
        backend.instance_hosts = Arc::from(hosts);
        backend.runtime.spawn(pump_gateway(
            gateway_events,
            backend.state.clone(),
            backend.events.clone(),
            backend.focus.clone(),
            backend.rest.clone(),
            backend.parent_syncs.clone(),
            backend.voice.clone(),
            backend.gateway.clone(),
            backend.runtime.clone(),
        ));
        let _ = backend.events.send(UiEvent::Gateway(GatewayStatus::Connecting));
        Ok((backend, rx))
    }

    /// A backend without a gateway connection (tests feed the state directly).
    pub fn new(
        runtime: Handle,
        rest: Arc<RestClient>,
        gateway: Option<GatewayHandle>,
    ) -> (Self, mpsc::UnboundedReceiver<UiEvent>) {
        let (events, rx) = mpsc::unbounded_channel();
        let backend = Self {
            runtime,
            rest,
            state: Arc::new(Mutex::new(ClientState::new())),
            events,
            gateway,
            last_nonce: Arc::new(AtomicU64::new(0)),
            media: None,
            attachment_limit_rules: Value::Null,
            static_cdn: None,
            webapp: None,
            invite_origin: None,
            webauthn_origin: None,
            instance_hosts: Arc::from(Vec::new()),
            gif_enabled: false,
            gif_provider_name: None,
            focus: Arc::default(),
            note_seq: Arc::new(AtomicU64::new(0)),
            settings_seq: Arc::new(AtomicU64::new(0)),
            trusted_domains_seq: Arc::new(AtomicU64::new(0)),
            trusted_domains_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            synced_preferences_queue_tail: Arc::new(Mutex::new(None)),
            synced_preferences_in_flight: Arc::new(AtomicUsize::new(0)),
            default_hide_muted_seq: Arc::new(AtomicU64::new(0)),
            default_hide_muted_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            closed: Arc::new(AtomicBool::new(false)),
            guild_write_locks: Arc::default(),
            guild_settings_seq: Arc::default(),
            guild_settings_in_flight: Arc::default(),
            guild_hide_muted_seq: Arc::default(),
            channel_override_writes: Arc::default(),
            history_seq: Arc::default(),
            rename_group_dm_seq: Arc::default(),
            reply_target_requests: Arc::default(),
            parent_syncs: Default::default(),
            voice: Arc::new(Mutex::new(voice::VoiceManager::new(
                voice_ipc::default_voice_transport(),
            ))),
            #[cfg(test)]
            sent: Arc::default(),
            #[cfg(test)]
            opened_dms: Arc::default(),
            #[cfg(test)]
            sent_uploads: Arc::default(),
            #[cfg(test)]
            page_loads: Arc::default(),
            #[cfg(test)]
            saved_notes: Arc::default(),
            #[cfg(test)]
            sent_settings: Arc::default(),
            #[cfg(test)]
            sent_default_hide_muted: Arc::default(),
            #[cfg(test)]
            sent_gif_shares: Arc::default(),
            #[cfg(test)]
            sent_guild_settings: Arc::default(),
            #[cfg(test)]
            sent_social: Arc::default(),
            #[cfg(test)]
            sent_searches: Arc::default(),
            #[cfg(test)]
            sent_group_dm: Arc::default(),
            #[cfg(test)]
            sent_guild_channels: Arc::default(),
            #[cfg(test)]
            sent_moderation: Arc::default(),
            #[cfg(test)]
            sent_voice_states: Arc::default(),
            #[cfg(test)]
            sent_thread_creates: Arc::default(),
            #[cfg(test)]
            sent_invites: Arc::default(),
            #[cfg(test)]
            sent_invite_deletes: Arc::default(),
            #[cfg(test)]
            sent_guild_patches: Arc::default(),
            #[cfg(test)]
            sent_vanity_updates: Arc::default(),
            #[cfg(test)]
            sent_webhook_creates: Arc::default(),
            #[cfg(test)]
            sent_guild_bulk_deletes: Arc::default(),
            #[cfg(test)]
            sent_personal_notes_purges: Arc::default(),
            #[cfg(test)]
            sent_call_rings: Arc::default(),
            #[cfg(test)]
            sent_call_stop_rings: Arc::default(),
            #[cfg(test)]
            sent_discovery_searches: Arc::default(),
            #[cfg(test)]
            sent_discovery_joins: Arc::default(),
        };
        {
            let rest = backend.rest.clone();
            let runtime = backend.runtime.clone();
            let cleaner: voice::PreviewCleaner = Arc::new(move |guild, channel, connection: String, previous| {
                let rest = rest.clone();
                runtime.spawn(async move {
                    if let Some(previous) = previous {
                        let _ = previous.await;
                    }
                    let _ = rest.delete_stream_preview(guild, channel, &connection).await;
                })
            });
            lock(&backend.voice).set_preview_cleaner(cleaner);
        }
        (backend, rx)
    }

    pub fn state(&self) -> MutexGuard<'_, ClientState> {
        lock(&self.state)
    }

    pub(crate) fn set_attachment_limit_rules(&mut self, endpoints: &Endpoints) {
        self.attachment_limit_rules = endpoints.attachment_limit_rules();
    }

    pub(crate) fn max_attachment_file_size(&self, channel_id: Snowflake) -> u64 {
        let state = self.state();
        let traits = state.current_user.as_ref().map_or(&[][..], |user| user.traits.as_slice());
        let features = state.channels.get(&channel_id)
            .and_then(|channel| channel.guild_id)
            .and_then(|guild_id| state.guilds.get(&guild_id))
            .map_or(&[][..], |guild| guild.features.as_slice());
        attachment_file_size_limit(&self.attachment_limit_rules, traits, features)
    }

    pub(crate) fn run_totp_action(&self, request: u64, action: TotpAction, verification: Option<SecurityVerification>) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        let state = self.state.clone();
        let kind = action.kind();
        self.runtime.spawn(async move {
            let result = match action {
                TotpAction::Enable { key, code } => rest.enable_totp(&key, &code, verification.as_ref()).await,
                TotpAction::Disable(code) => rest.disable_totp(&code).await.map(|()| Vec::new()),
                TotpAction::BackupCodes { regenerate } => rest.backup_codes(regenerate, verification.as_ref()).await,
            };
            let stale = result.as_ref().err().is_some_and(|error| {
                error.outcome_unknown() || security_state_is_stale(error.code())
            });
            let result = result.map_err(|error| account_security_failure(&error));
            let _ = events.send(UiEvent::TotpActionFinished { request, kind, result });
            if stale {
                resync_authenticators(&rest, &state, &events).await;
            }
        });
    }

    pub(crate) fn load_auth_sessions(&self, request: u64) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest.list_auth_sessions().await.map_err(account_security_error);
            let _ = events.send(UiEvent::AuthSessionsLoaded { request, result });
        });
    }

    pub(crate) fn logout_other_devices(&self, request: u64, targets: Vec<Secret>, verification: Option<SecurityVerification>) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .logout_other_sessions(&targets, verification.as_ref())
                .await
                .map_err(|error| account_security_failure(&error));
            let _ = events.send(UiEvent::OtherDevicesLoggedOut { request, result });
        });
    }

    pub fn media(&self) -> Option<&str> {
        self.media.as_deref()
    }

    pub(crate) fn set_media(&mut self, media: Option<String>) {
        self.media = media.map(Arc::from);
    }

    pub fn load_webauthn_credentials(&self) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest
                .list_webauthn_credentials()
                .await
                .map_err(crate::login::describe_rest_error);
            let _ = events.send(UiEvent::WebAuthnCredentialsLoaded { result });
        });
    }

    pub fn load_connections(&self) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest.list_connections().await.map_err(crate::login::describe_rest_error);
            let _ = events.send(UiEvent::ConnectionsLoaded { result });
        });
    }

    pub fn update_connection_visibility(&self, kind: String, connection_id: String, visibility_flags: i32) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let patch = ConnectionPatch {
                visibility_flags: Some(visibility_flags),
                sort_order: None,
            };
            let result = rest
                .update_connection(&kind, &connection_id, &patch)
                .await
                .map_err(crate::login::describe_rest_error);
            let _ = events.send(UiEvent::ConnectionUpdated { result });
        });
    }

    pub fn load_applications(&self) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest.list_applications().await.map_err(crate::login::describe_rest_error);
            let _ = events.send(UiEvent::ApplicationsLoaded { result });
        });
    }

    pub fn load_application_detail(&self, app_id: String) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest.get_application(&app_id).await.map_err(crate::login::describe_rest_error);
            let _ = events.send(UiEvent::ApplicationLoaded { app_id, result });
        });
    }

    pub fn register_webauthn_passkey(&self, name: String, sudo_password: Option<fluxer_client_core::rest::Secret>) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        let origin = self.webauthn_origin.clone();
        self.runtime.spawn(async move {
            let Some(origin) = origin else {
                let _ = events.send(UiEvent::WebAuthnMutationFinished {
                    status: None,
                    error: Some("Instance origin is unavailable for WebAuthn registration.".to_owned()),
                });
                return;
            };
            let rp_id = crate::webauthn::rp_id_for_origin(&origin);
            let options = match rest
                .webauthn_registration_options(rp_id.as_deref(), sudo_password.as_ref())
                .await
            {
                Ok(opts) => opts,
                Err(err) => {
                    let _ = events.send(UiEvent::WebAuthnMutationFinished {
                        status: None,
                        error: Some(crate::login::describe_rest_error(err)),
                    });
                    return;
                }
            };
            let origin_owned = origin.to_string();
            let ceremony = tokio::task::spawn_blocking(move || crate::webauthn::register(&options, &origin_owned))
                .await
                .map_err(|err| format!("Passkey registration task failed: {err}"))
                .and_then(|res| res);
            let (challenge, response) = match ceremony {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = events.send(UiEvent::WebAuthnMutationFinished { status: None, error: Some(err) });
                    return;
                }
            };
            match rest.register_webauthn_credential(&challenge, response, &name).await {
                Ok(()) => {
                    let _ = events.send(UiEvent::WebAuthnMutationFinished {
                        status: Some(format!("Added passkey \"{name}\".")),
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = events.send(UiEvent::WebAuthnMutationFinished {
                        status: None,
                        error: Some(crate::login::describe_rest_error(err)),
                    });
                }
            }
        });
    }

    pub fn delete_webauthn_credential(
        &self,
        credential_id: String,
        sudo_password: Option<fluxer_client_core::rest::Secret>,
    ) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest
                .delete_webauthn_credential(&credential_id, sudo_password.as_ref())
                .await
            {
                Ok(()) => {
                    let _ = events.send(UiEvent::WebAuthnMutationFinished {
                        status: Some("Passkey removed.".to_owned()),
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = events.send(UiEvent::WebAuthnMutationFinished {
                        status: None,
                        error: Some(crate::login::describe_rest_error(err)),
                    });
                }
            }
        });
    }

    pub fn instance_hosts(&self) -> &[String] {
        &self.instance_hosts
    }

    /// Whether the instance serves GIFs (`services.gif_enabled`); the GIF tab is hidden otherwise.
    pub fn gif_enabled(&self) -> bool {
        self.gif_enabled
    }

    /// Display name of the GIF provider for the search placeholder.
    pub fn gif_provider_name(&self) -> &str {
        self.gif_provider_name.as_deref().unwrap_or("GIFs")
    }

    #[cfg(test)]
    pub(crate) fn set_gif_enabled_for_test(&mut self, enabled: bool) {
        self.gif_enabled = enabled;
    }

    #[cfg(test)]
    pub(crate) fn set_instance_hosts_for_test(&mut self, hosts: Vec<String>) {
        self.instance_hosts = Arc::from(hosts);
    }

    #[cfg(test)]
    pub(crate) fn set_media_for_test(&mut self, media: Option<String>) {
        self.media = media.map(Arc::from);
    }

    pub fn web_origin(&self) -> &str {
        self.webapp.as_deref().unwrap_or("https://web.fluxer.app")
    }

    #[cfg(test)]
    pub(crate) fn set_webapp_for_test(&mut self, webapp: Option<String>) {
        self.webapp = webapp.map(|u| Arc::from(u.trim_end_matches('/')));
    }

    pub fn invite_url(&self, code: &str) -> String {
        if let Some(origin) = self.invite_origin.as_deref() {
            format!("{}/{code}", origin.trim_end_matches('/'))
        } else {
            format!("{}/invite/{code}", self.web_origin().trim_end_matches('/'))
        }
    }

    #[cfg(test)]
    pub(crate) fn set_invite_origin_for_test(&mut self, origin: Option<String>) {
        self.invite_origin = origin.map(|u| Arc::from(u.trim_end_matches('/')));
    }

    /// Canonical web URL for jumping to a message (`buildMessageJumpLink`).
    pub fn message_link(
        &self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        message_id: Snowflake,
    ) -> String {
        let base = self.web_origin().trim_end_matches('/');
        let guild_seg = guild_id.map_or_else(|| "@me".to_owned(), |g| g.to_string());
        format!("{base}/channels/{guild_seg}/{channel_id}/{message_id}")
    }

    /// Shared with the gateway task; the UI keeps it current.
    pub fn notify_focus(&self) -> &NotifyFocus {
        &self.focus
    }

    /// For OS callbacks that report back to the UI (toast clicks).
    #[cfg(not(test))]
    pub fn event_sender(&self) -> mpsc::UnboundedSender<UiEvent> {
        self.events.clone()
    }

    /// Marks `message_id` read: local state now (clears the unread dot),
    /// then `POST /read-states/ack`. A failed POST is only logged; the next
    /// READY/MESSAGE_ACK carries the server's state.
    pub fn ack(&self, channel_id: Snowflake, message_id: Snowflake) {
        let changes = self.state().local_ack(channel_id, message_id);
        if !changes.is_empty() {
            let _ = self.events.send(UiEvent::StateChanged);
        }
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            let ack = AckRequest {
                channel_id: channel_id.to_string(),
                message_id: message_id.to_string(),
                mention_count: None,
                manual: false,
            };
            if let Err(err) = rest.ack_message(&ack).await {
                tracing::warn!(%err, %channel_id, "read ack failed");
            }
        });
    }

    /// Asks the gateway to stream member/presence/message events for a guild.
    pub fn subscribe_guild(&self, guild_id: Snowflake) {
        let Some(gateway) = &self.gateway else { return };
        let subscriptions = json!({ guild_id.to_string(): { "active": true, "sync": true } });
        if let Err(err) = gateway.lazy_request(subscriptions) {
            tracing::warn!(%err, "LAZY_REQUEST not queued");
        }
    }

    /// Probes gateway liveness after foreground return or system wake:
    /// wakes a reconnect backoff sleep or sends an immediate heartbeat.
    pub fn probe_gateway_connection(&self) {
        if let Some(gateway) = &self.gateway {
            gateway.probe_connection();
        }
    }

    /// `GET /channels/{id}/messages`: latest page, or the page before `before`.
    pub fn load_messages(&self, channel_id: Snowflake, before: Option<Snowflake>) {
        drop(match before {
            Some(id) => self.load_page(channel_id, LoadMode::Before, Some(id)),
            None => self.load_page(channel_id, LoadMode::Replace, None),
        });
    }

    /// The page after `after` (back towards the newest messages once newer
    /// ones were trimmed from the window).
    pub fn load_newer(&self, channel_id: Snowflake, after: Snowflake) {
        drop(self.load_page(channel_id, LoadMode::After, Some(after)));
    }

    /// `GET /channels/{id}/messages?around=<message_id>&limit=50`: loads a
    /// historical slice centered around `message_id`.
    pub fn load_around(&self, channel_id: Snowflake, message_id: Snowflake) {
        drop(self.load_page(channel_id, LoadMode::Around, Some(message_id)));
    }

    /// `GET /channels/{channel_id}/messages/{message_id}`: resolves an
    /// unloaded reply target (`ReplyPreview::NotLoaded`) in the background.
    /// Suppresses duplicate requests and backs off after failed lookups.
    pub fn fetch_reply_target(
        &self,
        channel_id: Snowflake,
        message_id: Snowflake,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let generation = {
            let state = self.state();
            if !state.can_view_channel(channel_id) {
                return None;
            }
            state.ready_generation()
        };
        let key = (generation, channel_id, message_id);
        {
            let mut requests = lock(&self.reply_target_requests);
            let now = Instant::now();
            let blocked = |retry_at: &Option<Instant>| retry_at.is_none_or(|at| at > now);
            if requests.get(&key).is_some_and(blocked) {
                return None;
            }
            requests.retain(|_, retry_at| blocked(retry_at));
            requests.insert(key, None);
        }
        let rest = self.rest.clone();
        let state = self.state.clone();
        let requests = self.reply_target_requests.clone();
        let events = self.events.clone();
        Some(self.runtime.spawn(async move {
            let result = rest.get_message(&channel_id.to_string(), &message_id.to_string()).await;
            let resolved = match result {
                Ok(body) => match serde_json::from_value::<Message>(body) {
                    Ok(msg) => Some(Some(msg)),
                    Err(err) => {
                        tracing::debug!(%err, "reply target response did not parse");
                        None
                    }
                },
                Err(err) if err.status() == Some(404) => Some(None),
                Err(err) => {
                    tracing::debug!(%err, %channel_id, %message_id, "reply target fetch failed");
                    None
                }
            };
            let failed = resolved.is_none();
            let changed = resolved.is_some_and(|target| {
                let mut st = lock(&state);
                st.ready_generation() == generation
                    && st.can_view_channel(channel_id)
                    && st.messages.resolve_reply_target(channel_id, message_id, target)
            });
            {
                let mut requests = lock(&requests);
                if failed {
                    requests.insert(key, Some(Instant::now() + REPLY_TARGET_RETRY_DELAY));
                } else {
                    requests.remove(&key);
                }
            }
            if changed {
                let _ = events.send(UiEvent::StateChanged);
            }
        }))
    }

    pub(crate) fn history_stamp(&self, channel: Snowflake) -> HistoryStamp {
        let requests = lock(&self.history_seq);
        HistoryStamp {
            request: requests.get(&channel).copied().unwrap_or_default(),
            ready_generation: self.state().ready_generation(),
        }
    }

    #[cfg(test)]
    pub(crate) fn history_loaded(&self, channel_id: Snowflake, error: Option<String>) -> UiEvent {
        UiEvent::HistoryLoaded { channel_id, stamp: self.history_stamp(channel_id), error }
    }

    fn load_page(
        &self,
        channel_id: Snowflake,
        mode: LoadMode,
        anchor: Option<Snowflake>,
    ) -> tokio::task::JoinHandle<()> {
        #[cfg(test)]
        lock_sent(&self.page_loads).push((channel_id, mode, anchor));
        let stamp = {
            // History takes the request lock before state. Callers must release state snapshots first.
            let mut map = lock(&self.history_seq);
            let request = map.entry(channel_id).or_default();
            *request = request.saturating_add(1);
            HistoryStamp { request: *request, ready_generation: self.state().ready_generation() }
        };
        let rest = self.rest.clone();
        let state = self.state.clone();
        let history_seq = self.history_seq.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let anchor_id = anchor;
            let anchor_str = anchor.map(|id| id.to_string());
            let query = MessageQuery {
                before: anchor_str.clone().filter(|_| mode == LoadMode::Before),
                after: anchor_str.clone().filter(|_| mode == LoadMode::After),
                around: anchor_str.filter(|_| mode == LoadMode::Around),
                limit: u8::try_from(PAGE_SIZE).ok(),
                ..MessageQuery::default()
            };
            let result = rest.get_messages(&channel_id.to_string(), &query).await
                .map(|body| parse_messages(&body));
            // A new request and a new READY must not interleave with committing this page.
            let requests = lock(&history_seq);
            if requests.get(&channel_id).copied() != Some(stamp.request) {
                return;
            }
            let mut st = lock(&state);
            if st.ready_generation() != stamp.ready_generation {
                return;
            }
            let error = match result {
                _ if !st.can_view_channel(channel_id) => Some("Missing access".to_owned()),
                Ok(page) => {
                    if mode == LoadMode::Around {
                        let known_latest = st.channels.get(&channel_id).and_then(|c| c.last_message_id);
                        if let Some(target) = anchor_id {
                            st.messages.load_around(channel_id, page, target, known_latest);
                        } else {
                            st.messages.load(channel_id, page, mode);
                        }
                    } else {
                        st.messages.load(channel_id, page, mode);
                    }
                    None
                }
                Err(err) => Some(err.to_string()),
            };
            drop(st);
            drop(requests);
            let _ = events.send(UiEvent::HistoryLoaded { channel_id, stamp, error });
        })
    }

    /// Optimistic send: inserts a pending row now, then POSTs with the nonce.
    /// Returns false if there is no current user yet (before READY).
    pub fn send_message(&self, channel_id: Snowflake, content: String) -> bool {
        let nonce = self.next_nonce();
        let content = {
            let mut state = self.state();
            let Some(author) = state.current_user.clone() else { return false };
            let content = normalize_outgoing_content(&state, content);
            state.messages.insert_pending(channel_id, nonce, content.clone(), author);
            content
        };
        let request = SendMessageRequest { content: Some(content), nonce: nonce.to_string(), ..Default::default() };
        self.post_message(channel_id, nonce, request, |error| UiEvent::SendFailed { error });
        true
    }

    /// `POST /channels/{c}/messages` for the pending row `nonce`: the
    /// response replaces the row, a failure marks it failed and sends
    /// `failed(error)`.
    pub(super) fn post_message(
        &self,
        channel_id: Snowflake,
        nonce: Snowflake,
        request: SendMessageRequest,
        failed: fn(String) -> UiEvent,
    ) {
        #[cfg(test)]
        lock_sent(&self.sent).push((channel_id, request.clone()));
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = rest.send_message_request(&channel_id.to_string(), &request).await;
            let failure = match result {
                Ok(body) => {
                    match serde_json::from_value::<Message>(body) {
                        Ok(message) => {
                            lock(&state).messages.apply_incoming(message);
                        }
                        // Sent; MESSAGE_CREATE will replace the pending row.
                        Err(err) => tracing::warn!(%err, "send response did not parse"),
                    }
                    None
                }
                Err(err) => {
                    lock(&state).messages.mark_failed(nonce);
                    Some(match actions::message_rate_limit(&err) {
                        Some(retry_after_secs) => UiEvent::ErrorModal(ErrorModalKind::SendTooQuick { retry_after_secs }),
                        None => failed(err.to_string()),
                    })
                }
            };
            if let Some(event) = failure {
                let _ = events.send(event);
            }
            let _ = events.send(UiEvent::StateChanged);
        });
    }

    /// Snowflake from the current time, strictly increasing within this session.
    pub(super) fn next_nonce(&self) -> Snowflake {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or_default();
        let candidate = Snowflake::from_unix_ms(now_ms).0;
        let mut previous = self.last_nonce.load(Ordering::Relaxed);
        loop {
            let next = candidate.max(previous.saturating_add(1));
            match self
                .last_nonce
                .compare_exchange_weak(previous, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return Snowflake(next),
                Err(actual) => previous = actual,
            }
        }
    }

    pub fn token_generation(&self) -> u64 {
        self.rest.token_generation()
    }

    /// Closes the gateway and sends `POST /auth/logout` in the background
    /// (core clears the client's token either way). A failed call is only
    /// logged: the caller forgets the session regardless.
    pub fn logout(&self) {
        self.close_session(true);
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            if let Err(err) = rest.logout().await {
                tracing::warn!(%err, "logout request failed");
            }
        });
    }

    /// Parity probe: drops the gateway socket so it reconnects and resumes. False without a gateway.
    pub fn force_gateway_reconnect(&self, hold: std::time::Duration) -> bool {
        self.gateway.as_ref().is_some_and(|gateway| gateway.force_reconnect_hold(hold).is_ok())
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn close(&self) {
        self.close_session(true);
    }

    fn close_session(&self, close_rest: bool) {
        let state_guard = lock(&self.state);
        self.closed.store(true, Ordering::SeqCst);
        self.default_hide_muted_seq.fetch_add(1, Ordering::SeqCst);
        if close_rest {
            self.rest.close();
        }
        drop(state_guard);
        self.shutdown_voice();
        if let Some(gateway) = &self.gateway {
            gateway.close();
        }
    }

    /// Fetches `GET /channels/{channel_id}/messages/pins` and emits `UiEvent::PinsLoaded`.
    pub fn load_pins(&self, seq: u64, channel_id: Snowflake) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let query = PinsQuery { limit: Some(50), before: None };
            let result = rest
                .get_pins(&channel_id.to_string(), &query)
                .await
                .map(|body| parse_pins_body(&body))
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::PinsLoaded { seq, channel_id, result });
        });
    }
}

fn parse_pins_body(body: &Value) -> Vec<Message> {
    if let Some(items) = body.get("items").and_then(Value::as_array) {
        return items
            .iter()
            .filter_map(|item| {
                let raw = item.get("message").unwrap_or(item);
                match serde_json::from_value::<Message>(raw.clone()) {
                    Ok(msg) => Some(msg),
                    Err(err) => {
                        tracing::debug!(%err, "skipping malformed pinned message");
                        None
                    }
                }
            })
            .collect();
    }
    parse_messages(body)
}

/// Skips entries that do not parse instead of failing the whole page.
fn parse_messages(body: &Value) -> Vec<Message> {
    body.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| match serde_json::from_value::<Message>(item.clone()) {
                    Ok(message) => Some(message),
                    Err(err) => {
                        tracing::debug!(%err, "skipping malformed message");
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn derive_webapp_origin(endpoints: &Endpoints) -> Option<String> {
    if let Some(raw) = endpoints.webapp.as_deref() {
        let trimmed = raw.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let parsed = url::Url::parse(&endpoints.api).ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("{}://{}{}", parsed.scheme(), host, port))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

/// Applies a dispatch; a `MESSAGE_CREATE` also yields the notification it
/// raises (decided against the state that now includes it).
pub(crate) fn apply_dispatch(
    state: &Mutex<ClientState>,
    dispatch: &fluxer_client_core::Dispatch,
    focus: &NotifyFocus,
    now_ms: i64,
) -> (bool, Option<Notification>, Option<SpeechCandidate>, Option<RelationshipNotification>) {
    let mut state = lock(state);
    let changed = !state.apply(dispatch).is_empty();
    let (notification, speech, rel_notification) = match dispatch.t.as_str() {
        "MESSAGE_CREATE" => {
            let (n, s) = notification_for(&state, &dispatch.d, focus, now_ms);
            (n, s, None)
        }
        "RELATIONSHIP_ADD" => (None, None, relationship_notification_for(&state, &dispatch.d)),
        _ => (None, None, None),
    };
    (changed, notification, speech, rel_notification)
}

async fn pump_gateway(
    mut gateway_events: mpsc::Receiver<GatewayEvent>,
    state: Arc<Mutex<ClientState>>,
    events: mpsc::UnboundedSender<UiEvent>,
    focus: Arc<NotifyFocus>,
    rest: Arc<RestClient>,
    parent_syncs: channels::PendingChannelSyncs,
    voice: Arc<Mutex<voice::VoiceManager>>,
    gateway: Option<GatewayHandle>,
    runtime: Handle,
) {
    let mut closed = false;
    while let Some(event) = gateway_events.recv().await {
        let ui = match event {
            GatewayEvent::Dispatch(dispatch) => {
                // A panic while applying a dispatch is the official `failDispatchProcessing`: drop the
                // session and re-identify (backoff up to 60 s while it keeps failing).
                let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    apply_dispatch(&state, &dispatch, &focus, now_ms())
                }));
                let Ok((changed, notification, speech, rel_notification)) = applied else {
                    tracing::error!(event = %dispatch.t, seq = dispatch.s, "dispatch processing panicked");
                    if let Some(gateway) = &gateway {
                        gateway.report_dispatch_failure();
                    }
                    continue;
                };
                if let Some(gateway) = &gateway {
                    gateway.report_dispatch_success();
                }
                channels::recheck_parent_sync(&dispatch, &state, &rest, &events, &parent_syncs);
                voice::on_gateway_dispatch(&dispatch, &state, &voice, gateway.as_ref(), &runtime, &events);
                if let Some(notification) = notification
                    && events.send(UiEvent::Notify(notification)).is_err()
                {
                    return;
                }
                if let Some(rel_notification) = rel_notification
                    && events.send(UiEvent::NotifyRelationship(rel_notification)).is_err()
                {
                    return;
                }
                if let Some(speech) = speech
                    && events.send(UiEvent::Narrate(speech)).is_err()
                {
                    return;
                }
                if !changed {
                    continue;
                }
                match dispatch.t.as_str() {
                    "GUILD_CREATE" | "GUILD_SYNC"
                        if dispatch.d.get("unavailable").and_then(Value::as_bool) != Some(true) =>
                    {
                        dispatch.d.get("id").and_then(Value::as_str).and_then(Snowflake::parse)
                            .map_or(UiEvent::StateChanged, |guild_id| UiEvent::GuildAvailable { guild_id })
                    }
                    _ => UiEvent::StateChanged,
                }
            }
            GatewayEvent::Ready { session_id } => {
                voice::on_gateway_ready(&session_id, &voice, gateway.as_ref(), &events);
                UiEvent::Gateway(GatewayStatus::Ready)
            }
            GatewayEvent::Resumed => UiEvent::Gateway(GatewayStatus::Ready),
            GatewayEvent::Reconnecting { attempt, .. } => UiEvent::Gateway(GatewayStatus::Reconnecting { attempt }),
            GatewayEvent::InvalidSession { resumable } => {
                if !resumable {
                    voice::on_gateway_reset(&voice, &events);
                }
                UiEvent::Gateway(GatewayStatus::Connecting)
            }
            GatewayEvent::Closed { code, reason } => {
                closed = true;
                voice::on_gateway_reset(&voice, &events);
                UiEvent::Gateway(GatewayStatus::Closed { reason: format!("{code} {reason}") })
            }
        };
        if events.send(ui).is_err() {
            return;
        }
    }
    voice::on_gateway_reset(&voice, &events);
    if !closed {
        let _ = events.send(UiEvent::Gateway(GatewayStatus::Closed { reason: "connection ended".to_owned() }));
    }
}
