//! Message content parts: attachments, embeds, stickers, reactions and the
//! reply reference (`MessageResponseSchemas.ts`, `EmbedSchemas.ts`).

use serde::{Deserialize, Serialize};

use super::ids::Snowflake;
use super::model::null_default;

/// `MessageAttachmentFlags.IS_SPOILER` (`ChannelConstants.ts:134-138`).
pub const ATTACHMENT_FLAG_SPOILER: u32 = 1 << 3;
/// `MessageAttachmentFlags.CONTAINS_EXPLICIT_MEDIA`.
pub const ATTACHMENT_FLAG_EXPLICIT: u32 = 1 << 4;
/// `MessageAttachmentFlags.IS_ANIMATED`.
pub const ATTACHMENT_FLAG_ANIMATED: u32 = 1 << 5;

/// `MessageTypes.REPLY` (`ChannelConstants.ts:68`).
pub const MESSAGE_TYPE_REPLY: u8 = 19;

/// `MessageFlags` (`ChannelConstants.ts:116-123`).
pub mod message_flags {
    pub const CROSSPOSTED: u64 = 1 << 0;
    pub const IS_CROSSPOST: u64 = 1 << 1;
    pub const SUPPRESS_EMBEDS: u64 = 1 << 2;
    pub const SOURCE_MESSAGE_DELETED: u64 = 1 << 3;
    pub const SUPPRESS_NOTIFICATIONS: u64 = 1 << 12;
    pub const VOICE_MESSAGE: u64 = 1 << 13;
}

/// `MessageAttachmentResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: Snowflake,
    #[serde(default, deserialize_with = "null_default")]
    pub filename: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub size: u64,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub placeholder: Option<String>,
    /// `MessageAttachmentFlags` bits, see [`ATTACHMENT_FLAG_SPOILER`].
    #[serde(default, deserialize_with = "null_default")]
    pub flags: u32,
    /// Audio/video length in seconds.
    #[serde(default, alias = "duration_secs")]
    pub duration: Option<u32>,
    /// Base64-encoded audio waveform byte array (0..=255 per sample, up to 256 points).
    #[serde(default)]
    pub waveform: Option<String>,
    /// ISO 8601 time the attachment URL stops working (`expires_at`).
    #[serde(default)]
    pub expires_at: Option<String>,
    /// The server already expired the attachment (`expired`).
    #[serde(default, deserialize_with = "null_default")]
    pub expired: bool,
}

impl Attachment {
    pub fn is_spoiler(&self) -> bool {
        self.flags & ATTACHMENT_FLAG_SPOILER != 0
    }

    /// Official `Attachment.tsx` voice message predicate:
    /// `VOICE_MESSAGE` flag + `audio/*` content type + non-empty `waveform`.
    pub fn is_voice_message(&self, msg_flags: u64) -> bool {
        msg_flags & message_flags::VOICE_MESSAGE != 0
            && self.content_type.as_deref().is_some_and(|t| t.starts_with("audio/"))
            && self.waveform.as_deref().is_some_and(|w| !w.is_empty())
    }
}

/// Old name of [`Attachment`].
pub type AttachmentSummary = Attachment;

/// `EmbedAuthorResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbedAuthor {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub proxy_icon_url: Option<String>,
}

/// `EmbedFooterResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbedFooter {
    #[serde(default, deserialize_with = "null_default")]
    pub text: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub proxy_icon_url: Option<String>,
}

/// `EmbedProviderResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbedProvider {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// `EmbedMediaResponse`: image, thumbnail, video or audio.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbedMedia {
    #[serde(default, deserialize_with = "null_default")]
    pub url: String,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub duration: Option<u32>,
    /// `EmbedMediaFlags` (explicit = 1 << 4, animated = 1 << 5).
    #[serde(default, deserialize_with = "null_default")]
    pub flags: u32,
    /// Hash of the media bytes; dedupes gallery images.
    #[serde(default)]
    pub content_hash: Option<String>,
    /// Marked mature by the unfurler (also see the explicit flag).
    #[serde(default, deserialize_with = "null_default")]
    pub nsfw: bool,
}

/// `EmbedFieldResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbedField {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub value: String,
    #[serde(default, deserialize_with = "null_default")]
    pub inline: bool,
}

/// `MessageEmbedResponse`. `children` holds at most one nested embed
/// generated by unfurlers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Embed {
    /// rich, image, video, gifv, article, link, ...
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Sidebar colour as `0xRRGGBB`.
    #[serde(default)]
    pub color: Option<u32>,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub author: Option<EmbedAuthor>,
    #[serde(default)]
    pub image: Option<EmbedMedia>,
    #[serde(default)]
    pub thumbnail: Option<EmbedMedia>,
    #[serde(default)]
    pub video: Option<EmbedMedia>,
    #[serde(default)]
    pub audio: Option<EmbedMedia>,
    #[serde(default)]
    pub footer: Option<EmbedFooter>,
    #[serde(default, deserialize_with = "null_default")]
    pub fields: Vec<EmbedField>,
    #[serde(default)]
    pub provider: Option<EmbedProvider>,
    #[serde(default)]
    pub nsfw: Option<bool>,
    #[serde(default, deserialize_with = "null_default")]
    pub children: Vec<Embed>,
}

/// Old name of [`Embed`].
pub type EmbedSummary = Embed;

/// `MessageReferenceResponse`: reply (`kind` 0) or forward (`kind` 1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageReference {
    #[serde(default)]
    pub message_id: Option<Snowflake>,
    #[serde(default)]
    pub channel_id: Option<Snowflake>,
    #[serde(default)]
    pub guild_id: Option<Snowflake>,
    /// `MessageReferenceTypes`: 0 = DEFAULT (reply), 1 = FORWARD.
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub kind: u8,
}

/// A reaction or custom-emoji reference: unicode (`id: None`, `name` is the
/// character) or custom (`id` + `name`). Equality is TS `sameEmoji`
/// (`id` and `name`; `animated` is ignored).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartialEmoji {
    #[serde(default)]
    pub id: Option<Snowflake>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub animated: bool,
}

impl PartialEq for PartialEmoji {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.name == other.name
    }
}

/// `MessageReactionResponse`. The server has no burst (super) reactions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reaction {
    pub emoji: PartialEmoji,
    #[serde(default, deserialize_with = "null_default")]
    pub count: u32,
    /// The current user reacted with this emoji.
    #[serde(default, deserialize_with = "null_default")]
    pub me: bool,
}

/// `MessageStickerResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sticker {
    pub id: Snowflake,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub animated: bool,
}
