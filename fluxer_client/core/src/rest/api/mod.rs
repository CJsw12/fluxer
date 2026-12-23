//! REST endpoints, one module per API domain. New endpoints go in the
//! matching module (or a new one registered here) so parallel work does not
//! touch the same file. Bodies are raw JSON until state DTOs are wired in;
//! guild/channel/DM lists come from the gateway READY payload.

mod access;
mod applications;
mod channels;
mod connections;
pub(super) mod entrance_sounds;
mod guild_discovery;
mod gifs;
mod guild_membership;
mod guilds;
mod invites;
mod emojis;
mod memes;
mod messages;
mod notes;
mod reactions;
mod read_states;
mod relationships;
mod reports;
mod saved_messages;
mod search;
mod sessions;
mod settings;
mod stickers;
mod stream_previews;
mod threads;
mod typing;
mod users;

pub use gifs::Gif;
pub use access::{RolePatch, validate_role_name};
pub use applications::{DeveloperApplication, DeveloperApplicationBot};
pub use connections::{
    CONNECTION_VISIBILITY_EVERYONE, CONNECTION_VISIBILITY_FRIENDS, CONNECTION_VISIBILITY_MUTUAL_GUILDS,
    ConnectionPatch, MAX_CONNECTIONS_PER_USER, UserConnection,
};
pub use channels::{
    CreateGuildChannelRequest, GroupDmPatch, GuildChannelPatch, MAX_CHANNEL_NAME_UTF16,
    MAX_CHANNEL_RATE_LIMIT_PER_USER, MAX_CHANNEL_TOPIC_UTF16, MAX_GROUP_DM_OTHER_RECIPIENTS,
    VOICE_CHANNEL_BITRATE_DEFAULT, VOICE_CHANNEL_BITRATE_MAX, VOICE_CHANNEL_BITRATE_MIN,
    VOICE_CHANNEL_CONNECTION_LIMIT_DEFAULT, VOICE_CHANNEL_CONNECTION_LIMIT_MAX, VOICE_CHANNEL_CONNECTION_LIMIT_MIN, VOICE_CHANNEL_USER_LIMIT_MAX, validate_create_guild_channel,
    validate_guild_channel_patch,
};
pub use guilds::{
    BanMemberRequest, CreateGuildRequest, GuildBanEntry, GuildMemberPatch, GuildMemberSearchHit,
    GuildMemberSearchRequest, GuildMemberSearchResponse, GuildPatch, MAX_AFK_TIMEOUT_SECONDS,
    MAX_AUDIT_LOG_REASON_UTF16, MAX_BAN_DELETE_MESSAGE_SECONDS, MAX_GUILD_NAME_UTF16, MAX_MEMBER_BIO_UTF16,
    MAX_MEMBER_PRONOUNS_UTF16, MAX_MEMBER_SEARCH_LIMIT, MAX_MEMBER_SEARCH_ROLES, MAX_NICKNAME_UTF16,
    MAX_TEMP_BAN_DURATION_SECONDS, MIN_AFK_TIMEOUT_SECONDS, SUPPRESS_JOIN_NOTIFICATIONS_FLAG, validate_guild_patch,
    MAX_TIMEOUT_DURATION_SECONDS, MIN_TEMP_BAN_DURATION_SECONDS, MemberQuery, normalize_audit_log_reason,
    validate_audit_log_reason, validate_ban_request, validate_create_guild_request, validate_member_patch,
    validate_member_search_request, AuditLogChange, GuildAuditLogEntry, GuildAuditLogPage, GuildVanityUrl,
    audit_log_action_label, parse_guild_audit_log_page, validate_vanity_code, GuildWebhook,
};
pub use guild_discovery::{
    DiscoveryCategory, DiscoveryCategoryCount, DiscoveryGuild, DiscoveryGuildList, DiscoveryGuildQuery,
};
pub use invites::{
    CreateInviteRequest, GuildInviteMetadata, MAX_INVITE_AGE_SECONDS, MAX_INVITE_USES, parse_guild_invites,
};
pub use relationships::parse_user_tag;
pub use sessions::{AuthSession, AuthSessionClientInfo, AuthSessionLocation};
pub use settings::{
    ChannelOverride, ChannelTypingIndicatorMode, CustomStatus, DmMessagePreviewMode, GuildSettingsPatch, HdrDisplayMode, MAX_FAVORITE_EMOJI, MAX_FAVORITE_GIFS, MuteConfig,
    FavoriteCategory, FavoriteChannel, FavoriteGifEntry, FavoriteGifMediaFormat, FavoriteGifSettings, FavoritesList, SpellcheckPrefs, UserSettingsPatch, serialize_guild_settings_patch,
};
pub use memes::{
    CreateFavoriteMemeRequest, SaveMessageMemeRequest, create_favorite_meme_body, delete_favorite_meme_path,
    save_message_meme_body, save_message_meme_path,
};
pub(in crate::rest) use messages::message_body;
pub use messages::{
    EditMessageRequest, ExistingAttachment, MessageQuery, MessageReference, PinsQuery, SendMessageRequest,
    message_attachment_path,
};
pub use reactions::{ReactionEmoji, ReactionUsersPage, ReactionUsersQuery, encode_uri_component};
pub use read_states::AckRequest;
pub use reports::{
    MAX_REPORT_REVISION_LEN, MAX_REPORT_STEPS, ReportFlowOption, ReportFlowResponse, ReportFlowScreen,
    ReportFlowSubmissionRequest, validate_report_submission,
};
pub use saved_messages::SavedMessagesQuery;
pub use threads::{
    CreateThreadFromMessageRequest, CreateThreadRequest, MAX_THREAD_NAME_UTF16, THREAD_AUTO_ARCHIVE_DURATIONS,
    ThreadListResponse,
    ThreadMemberSettingsPatch, validate_thread_name,
};
pub use typing::{
    TYPING_IMMEDIATE_SEND_IDLE, TYPING_SEND_DELAY, TYPING_THROTTLE, TypingCooldown, TypingPlan, TypingThrottle,
};
pub use search::{
    MessageContentType, MessageSearchOutcome, MessageSearchPage, MessageSearchRequest, MessageSearchScope,
    MessageSearchSortBy, MessageSearchSortOrder, date_to_snowflake_range, parse_message_search_response,
    validate_search_request,
};
pub use users::ProfileQuery;

use crate::rest::error::RestError;

/// Snowflakes are decimal u64 strings; checking them keeps caller input from
/// altering the request path.
pub(in crate::rest) fn check_snowflake(value: &str, what: &'static str) -> Result<(), RestError> {
    if !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(RestError::InvalidArgument(what))
    }
}
