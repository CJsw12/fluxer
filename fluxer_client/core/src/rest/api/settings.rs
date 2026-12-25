//! User and per-guild settings. Route: `fluxer_api/src/api/user/controllers/UserAccountController.ts`
//! (`PATCH /users/@me/settings`, `PATCH /users/@me/guilds/{g|@me}/settings`).
//! Both bodies allow partial updates at the top level.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::Method;
use serde::Serialize;
use serde_json::Value;

use super::check_snowflake;
use crate::rest::client::{Auth, RequestOptions, RestClient};
use crate::rest::error::RestError;

/// `UserSettingsUpdateRequest.custom_status` (`CustomStatusPayload`). The
/// server requires `text` 1..=128 chars, `expires_at` in the future and
/// ignores `emoji_name` when `emoji_id` is set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CustomStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// ISO 8601 timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji_name: Option<String>,
}

/// Subset of `UserSettingsUpdateRequest`. `None` omits a field;
/// `custom_status: Some(None)` sends `null` to clear it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct UserSettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub afk_timeout: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced_preferences: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced_preferences_base_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animate_emoji: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gif_auto_play: Option<bool>,
    /// Developer mode (`UserSettings.developerMode`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub developer_mode: Option<bool>,
    /// 0 always, 1 on interaction, 2 never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animate_stickers: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_attachment_media: Option<bool>,
    /// `online` | `dnd` | `idle` | `invisible`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_status: Option<Option<CustomStatus>>,
    /// `dark` | `dark_legacy` | `coal` | `light` | `system`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Locale code such as `en-US`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// `TimeFormatTypes`: 0 auto, 1 12-hour, 2 24-hour.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_format: Option<u8>,
    /// `TimestampFormatTypes`: 0 auto, 1 ISO 8601, 2 day-month-year, 3 month-day-year.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_format: Option<u8>,
    /// Regional format locale; `Some(None)` clears it (null = same as language).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regional_format: Option<Option<String>>,
    /// Ordered guild IDs of the sidebar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_positions: Option<Vec<String>>,
    /// Compact message display mode (`UserSettings.message_display_compact`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_display_compact: Option<bool>,
    /// Trusted external link domains (`UserSettings.trusted_domains`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trusted_domains: Option<Vec<String>>,
    /// Guild IDs where non-friend DMs from members are restricted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restricted_guilds: Option<Vec<String>>,
    /// Guild IDs where DMs from bots in that community are restricted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_restricted_guilds: Option<Vec<String>>,
    /// Profile visibility level: `0` all guilds, `1` small guilds only, `2` friends only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_privacy: Option<u8>,
    /// Version of the privacy setup prompt the user has acknowledged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub privacy_setup_version: Option<u64>,
    /// Whether newly joined communities restrict non-friend DMs by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_guilds_restricted: Option<bool>,
    /// Whether newly joined communities hide muted channels by default (`UserSettings.default_hide_muted_channels`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_hide_muted_channels: Option<bool>,
    /// Whether newly joined communities restrict bot DMs by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_default_guilds_restricted: Option<bool>,
    /// Bitfield for who can send friend requests (`FriendSourceFlags`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub friend_source_flags: Option<u32>,
    /// Bitfield for who can start incoming calls (`IncomingCallFlags`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incoming_call_flags: Option<u32>,
    /// Bitfield for who can add this user to group DMs (`GroupDmAddPermissionFlags`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_dm_add_permission_flags: Option<u32>,
    /// Sensitive media filter for friend DMs (`0` show, `1` blur, `2` block).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_content_friend_dm_filter: Option<u8>,
    /// Sensitive media filter for non-friend DMs (`0` show, `1` blur, `2` block).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_content_non_friend_dm_filter: Option<u8>,
    /// Sensitive media filter for community channels (`0` show, `1` blur, `2` block).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_content_guild_filter: Option<u8>,
}

// The server stores a complete protobuf snapshot. Keep every untouched wire field
// byte-for-byte, including fields this client does not understand.
struct PreferenceField<'a> {
    number: u64,
    wire: u64,
    value: &'a [u8],
    bytes: &'a [u8],
}

fn take_varint(input: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input.split_first()?;
        *input = rest;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

const MAX_PROTO_GROUP_DEPTH: usize = 32;

fn skip_proto_group(input: &mut &[u8], group_number: u64, depth: usize) -> Option<()> {
    if depth >= MAX_PROTO_GROUP_DEPTH {
        return None;
    }
    while !input.is_empty() {
        let tag = take_varint(input)?;
        let number = tag >> 3;
        let wire = tag & 7;
        if number == 0 || number > (1 << 29) - 1 {
            return None;
        }
        match wire {
            0 => {
                take_varint(input)?;
            }
            1 => {
                let (_, rest) = input.split_at_checked(8)?;
                *input = rest;
            }
            2 => {
                let len = usize::try_from(take_varint(input)?).ok()?;
                let (_, rest) = input.split_at_checked(len)?;
                *input = rest;
            }
            3 => {
                skip_proto_group(input, number, depth + 1)?;
            }
            4 => {
                return (number == group_number).then_some(());
            }
            5 => {
                let (_, rest) = input.split_at_checked(4)?;
                *input = rest;
            }
            _ => return None,
        }
    }
    None
}

fn preference_fields(mut input: &[u8]) -> Option<Vec<PreferenceField<'_>>> {
    let mut fields = Vec::new();
    while !input.is_empty() {
        let start = input;
        let tag = take_varint(&mut input)?;
        let number = tag >> 3;
        let wire = tag & 7;
        if number == 0 || number > (1 << 29) - 1 {
            return None;
        }
        let value = if wire == 0 {
            let start = input;
            take_varint(&mut input)?;
            &start[..start.len() - input.len()]
        } else if wire == 3 {
            let val_start = input;
            skip_proto_group(&mut input, number, 0)?;
            &val_start[..val_start.len() - input.len()]
        } else {
            let len = match wire {
                1 => 8,
                2 => usize::try_from(take_varint(&mut input)?).ok()?,
                5 => 4,
                _ => return None,
            };
            let (value, rest) = input.split_at_checked(len)?;
            input = rest;
            value
        };
        fields.push(PreferenceField { number, wire, value, bytes: &start[..start.len() - input.len()] });
    }
    Some(fields)
}

fn push_varint(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn push_message(bytes: &mut Vec<u8>, field: u64, message: &[u8]) {
    push_varint(bytes, (field << 3) | 2);
    push_varint(bytes, message.len() as u64);
    bytes.extend_from_slice(message);
}

fn preference_snapshot(raw: &Value) -> Option<Vec<u8>> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    match raw.get("synced_preferences") {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(value) => STANDARD.decode(value.as_str()?).ok(),
    }
}

fn has_preference_group(snapshot: &[u8], group: u64) -> Option<bool> {
    Some(preference_fields(snapshot)?.into_iter().any(|field| field.number == group && field.wire == 2))
}

fn nested_preference(snapshot: &[u8], group: u64) -> Option<Vec<u8>> {
    let mut combined = Vec::new();
    for field in preference_fields(snapshot)? {
        if field.number == group && field.wire == 2 {
            // Validate each repeated submessage independently before merging, matching
            // the server's protobuf codec so split malformed bytes cannot form a fake field.
            preference_fields(field.value)?;
            combined.extend_from_slice(field.value);
        }
    }
    Some(combined)
}

fn preference_patch(snapshot: &[u8], group: u64, message: &[u8]) -> Option<UserSettingsPatch> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest as _, Sha256};
    let mut bytes = Vec::with_capacity(snapshot.len());
    for field in preference_fields(snapshot)? {
        if field.number != group || field.wire != 2 {
            bytes.extend_from_slice(field.bytes);
        }
    }
    push_message(&mut bytes, group, message);
    Some(UserSettingsPatch {
        synced_preferences: Some(STANDARD.encode(bytes)),
        synced_preferences_base_hash: Some(format!("{:x}", Sha256::digest(snapshot))),
        ..Default::default()
    })
}

const ACCESSIBILITY: u64 = 1;
const SATURATION_FACTOR: u64 = 1;
const ALWAYS_UNDERLINE_LINKS: u64 = 2;
const AUTO_SEND_KLIPY_GIFS: u64 = 20;
const VOICE_CHANNEL_JOIN_REQUIRES_DOUBLE_CLICK: u64 = 44;
const SHOW_FAVORITES: u64 = 46;
const ENABLE_TTS_COMMAND: u64 = 49;
const TTS_RATE: u64 = 50;
const CHANNEL_TYPING_INDICATOR_MODE: u64 = 32;
const DM_MESSAGE_PREVIEW_MODE: u64 = 48;
const SHOW_FADED_UNREAD_ON_MUTED_CHANNELS: u64 = 51;
const CONFIRM_BEFORE_JOINING_VOICE_CHANNELS: u64 = 57;
const SCREEN_READER_ANNOUNCE_NEW_MESSAGES: u64 = 58;
const CONFIRM_BEFORE_STARTING_CALLS: u64 = 53;
const HDR_DISPLAY_MODE: u64 = 54;
const ANIMATE_GIF_PICKER: u64 = 68;
const VOICE_PROMPTS: u64 = 109;
const SKIP_P2P_JOIN_CONFIRM: u64 = 3;
const ENABLE_TEXT_SELECTION: u64 = 3;
const SHOW_TEXTAREA_FOCUS_RING: u64 = 5;
const HIDE_KEYBOARD_HINTS: u64 = 6;
const ESCAPE_EXITS_KEYBOARD_MODE: u64 = 7;
const SHOW_CONTEXT_MENU_SHORTCUTS: u64 = 52;
const STAY_INTERACTIVE_WHEN_UNFOCUSED: u64 = 56;
const SCROLL_ON_SEND: u64 = 61;
const DIM_STRIKETHROUGH_TEXT: u64 = 62;
const FAVORITES: u64 = 40;
const FAVORITE_CHANNEL: u64 = 1;
const SIDEBAR: u64 = 42;
const INLINE_DMS_COLLAPSED: u64 = 1;
const PRIVACY: u64 = 80;
const SHOW_ACTIVE_NOW: u64 = 2;
const SANITIZE_URLS: u64 = 82;
const CHAT_INPUT: u64 = 112;
const CONVERT_EMOTICONS: u64 = 1;

/// `AccessibilitySettings.channel_typing_indicator_mode` (`accessibility.proto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChannelTypingIndicatorMode {
    #[default]
    Avatars = 1,
    IndicatorOnly = 2,
    Hidden = 3,
}

impl ChannelTypingIndicatorMode {
    pub fn from_proto(value: u64) -> Self {
        match value {
            2 => Self::IndicatorOnly,
            3 => Self::Hidden,
            _ => Self::Avatars,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Avatars => "avatars",
            Self::IndicatorOnly => "indicator_only",
            Self::Hidden => "hidden",
        }
    }
}

/// `AccessibilitySettings.dm_message_preview_mode` (`accessibility.proto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DmMessagePreviewMode {
    All = 1,
    UnreadOnly = 2,
    #[default]
    None = 3,
}

impl DmMessagePreviewMode {
    pub fn from_proto(value: u64) -> Self {
        match value {
            1 => Self::All,
            2 => Self::UnreadOnly,
            _ => Self::None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::UnreadOnly => "unread_only",
            Self::None => "none",
        }
    }
}

/// `AccessibilitySettings.hdr_display_mode` (`accessibility.proto` field 54).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HdrDisplayMode {
    #[default]
    Full = 1,
    Standard = 2,
}

impl HdrDisplayMode {
    pub fn from_proto(value: u64) -> Self {
        match value {
            2 => Self::Standard,
            _ => Self::Full,
        }
    }
}

fn read_top_level_varint_pref(raw: &Value, field_number: u64) -> Option<u64> {
    let snapshot = preference_snapshot(raw)?;
    let mut found = None;
    for field in preference_fields(&snapshot)? {
        if field.number == field_number && field.wire == 0 {
            found = Some(take_varint(&mut &*field.value)?);
        }
    }
    found
}

fn write_top_level_varint_pref(raw: &Value, field_number: u64, value: Option<u64>) -> Option<UserSettingsPatch> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest as _, Sha256};
    let snapshot = preference_snapshot(raw)?;
    let mut bytes = Vec::with_capacity(snapshot.len() + 3);
    for field in preference_fields(&snapshot)? {
        if field.number != field_number || field.wire != 0 {
            bytes.extend_from_slice(field.bytes);
        }
    }
    if let Some(value) = value {
        push_varint(&mut bytes, field_number << 3);
        push_varint(&mut bytes, value);
    }
    Some(UserSettingsPatch {
        synced_preferences: Some(STANDARD.encode(bytes)),
        synced_preferences_base_hash: Some(format!("{:x}", Sha256::digest(snapshot))),
        ..Default::default()
    })
}

fn read_varint_pref(raw: &Value, group_id: u64, field_number: u64) -> Option<u64> {
    let snapshot = preference_snapshot(raw)?;
    let group = nested_preference(&snapshot, group_id)?;
    let mut found = None;
    for field in preference_fields(&group)? {
        if field.number == field_number && field.wire == 0 {
            found = Some(take_varint(&mut &*field.value)?);
        }
    }
    found
}

fn write_varint_pref(raw: &Value, group_id: u64, field_number: u64, value: u64) -> Option<UserSettingsPatch> {
    let snapshot = preference_snapshot(raw)?;
    let had_group = has_preference_group(&snapshot, group_id)?;
    let group = nested_preference(&snapshot, group_id)?;
    let mut bytes = Vec::new();
    for field in preference_fields(&group)? {
        if field.number != field_number || field.wire != 0 {
            bytes.extend_from_slice(field.bytes);
        }
    }
    // `AccessibilitySettings.auto_send_klipy_gifs` (field 20) is a non-optional proto3 bool whose
    // app default is `true`. When creating the `accessibility` submessage for another field,
    // preserve that default explicitly so canonical proto3 encoding does not flip it to `false`.
    if group_id == ACCESSIBILITY && !had_group && field_number != AUTO_SEND_KLIPY_GIFS {
        push_varint(&mut bytes, AUTO_SEND_KLIPY_GIFS << 3);
        push_varint(&mut bytes, 1);
    }
    push_varint(&mut bytes, field_number << 3);
    push_varint(&mut bytes, value);
    preference_patch(&snapshot, group_id, &bytes)
}

fn clear_varint_pref(raw: &Value, group_id: u64, field_number: u64) -> Option<UserSettingsPatch> {
    let snapshot = preference_snapshot(raw)?;
    let group = nested_preference(&snapshot, group_id)?;
    let mut bytes = Vec::new();
    for field in preference_fields(&group)? {
        if field.number != field_number || field.wire != 0 {
            bytes.extend_from_slice(field.bytes);
        }
    }
    preference_patch(&snapshot, group_id, &bytes)
}

fn read_double_pref(raw: &Value, group_id: u64, field_number: u64) -> Option<f64> {
    let snapshot = preference_snapshot(raw)?;
    let group = nested_preference(&snapshot, group_id)?;
    let mut found = None;
    for field in preference_fields(&group)? {
        if field.number == field_number && field.wire == 1 {
            let bytes: [u8; 8] = field.value.try_into().ok()?;
            found = Some(f64::from_le_bytes(bytes));
        }
    }
    found.filter(|value| value.is_finite())
}

fn write_double_pref(raw: &Value, group_id: u64, field_number: u64, value: f64) -> Option<UserSettingsPatch> {
    if !value.is_finite() {
        return None;
    }
    let snapshot = preference_snapshot(raw)?;
    let had_group = has_preference_group(&snapshot, group_id)?;
    let group = nested_preference(&snapshot, group_id)?;
    let mut bytes = Vec::new();
    for field in preference_fields(&group)? {
        if field.number != field_number || field.wire != 1 {
            bytes.extend_from_slice(field.bytes);
        }
    }
    // Same guard as `write_varint_pref`: preserve `auto_send_klipy_gifs = true` when creating `accessibility`.
    if group_id == ACCESSIBILITY && !had_group {
        push_varint(&mut bytes, AUTO_SEND_KLIPY_GIFS << 3);
        push_varint(&mut bytes, 1);
    }
    push_varint(&mut bytes, (field_number << 3) | 1);
    bytes.extend_from_slice(&value.to_le_bytes());
    preference_patch(&snapshot, group_id, &bytes)
}

impl UserSettingsPatch {
    /// `SyncedPreferences.sanitize_urls` (field 82, proto3 bool, default off).
    pub fn sanitize_urls(raw: &Value) -> bool {
        read_top_level_varint_pref(raw, SANITIZE_URLS).is_some_and(|value| value != 0)
    }

    pub fn with_sanitize_urls(raw: &Value, enabled: bool) -> Option<Self> {
        write_top_level_varint_pref(raw, SANITIZE_URLS, enabled.then_some(1))
    }

    /// `ChatInputSettings.convert_emoticons` (`preferences.proto` field 112 -> field 1, optional bool, default off).
    pub fn convert_emoticons(raw: &Value) -> bool {
        read_varint_pref(raw, CHAT_INPUT, CONVERT_EMOTICONS).is_some_and(|v| v != 0)
    }

    pub fn with_convert_emoticons(raw: &Value, enabled: bool) -> Option<Self> {
        if enabled {
            write_varint_pref(raw, CHAT_INPUT, CONVERT_EMOTICONS, 1)
        } else {
            clear_varint_pref(raw, CHAT_INPUT, CONVERT_EMOTICONS)
        }
    }

    pub fn scroll_on_send(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, SCROLL_ON_SEND).map_or(true, |v| v != 0)
    }

    pub fn with_scroll_on_send(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, SCROLL_ON_SEND, u64::from(enabled))
    }

    /// `AccessibilitySettings.auto_send_klipy_gifs` (`accessibility.proto` field 20, non-optional proto3 bool, default on).
    /// When no `accessibility` submessage exists yet (fresh/empty snapshot), the default is `true`.
    /// Once an `accessibility` submessage exists, omitting field 20 encodes `false` in canonical proto3.
    pub fn auto_send_klipy_gifs(raw: &Value) -> bool {
        let Some(snapshot) = preference_snapshot(raw) else {
            return true;
        };
        let Some(has_group) = has_preference_group(&snapshot, ACCESSIBILITY) else {
            return true;
        };
        if !has_group {
            return true;
        }
        let Some(group) = nested_preference(&snapshot, ACCESSIBILITY) else {
            return true;
        };
        let Some(fields) = preference_fields(&group) else {
            return true;
        };
        let mut found = None;
        for field in fields {
            if field.number == AUTO_SEND_KLIPY_GIFS && field.wire == 0 {
                let Some(v) = take_varint(&mut &*field.value) else {
                    return true;
                };
                found = Some(v);
            }
        }
        found.is_some_and(|v| v != 0)
    }

    pub fn with_auto_send_klipy_gifs(raw: &Value, enabled: bool) -> Option<Self> {
        if enabled {
            write_varint_pref(raw, ACCESSIBILITY, AUTO_SEND_KLIPY_GIFS, 1)
        } else {
            clear_varint_pref(raw, ACCESSIBILITY, AUTO_SEND_KLIPY_GIFS)
        }
    }

    pub fn channel_typing_indicator_mode(raw: &Value) -> ChannelTypingIndicatorMode {
        read_varint_pref(raw, ACCESSIBILITY, CHANNEL_TYPING_INDICATOR_MODE)
            .map(ChannelTypingIndicatorMode::from_proto)
            .unwrap_or_default()
    }

    pub fn with_channel_typing_indicator_mode(raw: &Value, mode: ChannelTypingIndicatorMode) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, CHANNEL_TYPING_INDICATOR_MODE, mode as u64)
    }

    pub fn show_faded_unread_on_muted_channels(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, SHOW_FADED_UNREAD_ON_MUTED_CHANNELS).is_some_and(|v| v != 0)
    }

    pub fn with_show_faded_unread_on_muted_channels(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, SHOW_FADED_UNREAD_ON_MUTED_CHANNELS, u64::from(enabled))
    }

    pub fn inline_dms_collapsed(raw: &Value) -> bool {
        read_varint_pref(raw, SIDEBAR, INLINE_DMS_COLLAPSED).is_some_and(|v| v != 0)
    }

    pub fn with_inline_dms_collapsed(raw: &Value, collapsed: bool) -> Option<Self> {
        write_varint_pref(raw, SIDEBAR, INLINE_DMS_COLLAPSED, u64::from(collapsed))
    }

    /// `PrivacyPreferences.show_active_now` (`preferences.proto` group 80, field 2, default on).
    pub fn show_active_now(raw: &Value) -> bool {
        read_varint_pref(raw, PRIVACY, SHOW_ACTIVE_NOW).map_or(true, |v| v != 0)
    }

    pub fn with_show_active_now(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, PRIVACY, SHOW_ACTIVE_NOW, u64::from(enabled))
    }

    pub fn dm_message_preview_mode(raw: &Value) -> DmMessagePreviewMode {
        read_varint_pref(raw, ACCESSIBILITY, DM_MESSAGE_PREVIEW_MODE)
            .map(DmMessagePreviewMode::from_proto)
            .unwrap_or_default()
    }

    pub fn with_dm_message_preview_mode(raw: &Value, mode: DmMessagePreviewMode) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, DM_MESSAGE_PREVIEW_MODE, mode as u64)
    }

    pub fn hdr_display_mode(raw: &Value) -> HdrDisplayMode {
        read_varint_pref(raw, ACCESSIBILITY, HDR_DISPLAY_MODE)
            .map(HdrDisplayMode::from_proto)
            .unwrap_or_default()
    }

    pub fn with_hdr_display_mode(raw: &Value, mode: HdrDisplayMode) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, HDR_DISPLAY_MODE, mode as u64)
    }

    pub fn always_underline_links(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, ALWAYS_UNDERLINE_LINKS).is_some_and(|v| v != 0)
    }

    pub fn with_always_underline_links(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, ALWAYS_UNDERLINE_LINKS, u64::from(enabled))
    }

    /// `AccessibilitySettings.enable_text_selection` (default off).
    pub fn enable_text_selection(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, ENABLE_TEXT_SELECTION).is_some_and(|v| v != 0)
    }

    pub fn with_enable_text_selection(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, ENABLE_TEXT_SELECTION, u64::from(enabled))
    }

    /// `AccessibilitySettings.show_textarea_focus_ring` (default on).
    pub fn show_textarea_focus_ring(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, SHOW_TEXTAREA_FOCUS_RING).map_or(true, |v| v != 0)
    }

    pub fn with_show_textarea_focus_ring(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, SHOW_TEXTAREA_FOCUS_RING, u64::from(enabled))
    }

    /// `AccessibilitySettings.hide_keyboard_hints` (default off; the Advanced switch is the inverse).
    pub fn hide_keyboard_hints(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, HIDE_KEYBOARD_HINTS).is_some_and(|v| v != 0)
    }

    pub fn with_hide_keyboard_hints(raw: &Value, hidden: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, HIDE_KEYBOARD_HINTS, u64::from(hidden))
    }

    /// `AccessibilitySettings.escape_exits_keyboard_mode` (default off).
    pub fn escape_exits_keyboard_mode(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, ESCAPE_EXITS_KEYBOARD_MODE).is_some_and(|v| v != 0)
    }

    pub fn with_escape_exits_keyboard_mode(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, ESCAPE_EXITS_KEYBOARD_MODE, u64::from(enabled))
    }

    /// `AccessibilitySettings.show_context_menu_shortcuts` (default off).
    pub fn show_context_menu_shortcuts(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, SHOW_CONTEXT_MENU_SHORTCUTS).is_some_and(|v| v != 0)
    }

    pub fn with_show_context_menu_shortcuts(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, SHOW_CONTEXT_MENU_SHORTCUTS, u64::from(enabled))
    }

    /// `AccessibilitySettings.stay_interactive_when_unfocused` (default off).
    pub fn stay_interactive_when_unfocused(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, STAY_INTERACTIVE_WHEN_UNFOCUSED).is_some_and(|v| v != 0)
    }

    pub fn with_stay_interactive_when_unfocused(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, STAY_INTERACTIVE_WHEN_UNFOCUSED, u64::from(enabled))
    }

    pub fn enable_tts_command(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, ENABLE_TTS_COMMAND).map_or(true, |v| v != 0)
    }

    pub fn with_enable_tts_command(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, ENABLE_TTS_COMMAND, u64::from(enabled))
    }

    /// `AccessibilitySettings.tts_rate` (`accessibility.proto` field 50, optional double, default `1.0`, clamped `[0.1, 2.0]`).
    pub fn tts_rate(raw: &Value) -> f64 {
        read_double_pref(raw, ACCESSIBILITY, TTS_RATE)
            .unwrap_or(1.0)
            .clamp(0.1, 2.0)
    }

    /// Updates `AccessibilitySettings.tts_rate`; rejects non-finite values and clamps finite values to `[0.1, 2.0]`.
    pub fn with_tts_rate(raw: &Value, rate: f64) -> Option<Self> {
        if !rate.is_finite() {
            return None;
        }
        write_double_pref(raw, ACCESSIBILITY, TTS_RATE, rate.clamp(0.1, 2.0))
    }

    /// `AccessibilitySettings.voice_channel_join_requires_double_click` (default off).
    pub fn voice_channel_join_requires_double_click(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, VOICE_CHANNEL_JOIN_REQUIRES_DOUBLE_CLICK).is_some_and(|v| v != 0)
    }

    pub fn with_voice_channel_join_requires_double_click(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, VOICE_CHANNEL_JOIN_REQUIRES_DOUBLE_CLICK, u64::from(enabled))
    }

    /// `AccessibilitySettings.saturation_factor` (`accessibility.proto` field 1, optional double, default `1.0`, clamped `[0.0, 1.0]`).
    pub fn saturation_factor(raw: &Value) -> f64 {
        read_double_pref(raw, ACCESSIBILITY, SATURATION_FACTOR)
            .unwrap_or(1.0)
            .clamp(0.0, 1.0)
    }

    pub fn with_saturation_factor(raw: &Value, factor: f64) -> Option<Self> {
        if !factor.is_finite() {
            return None;
        }
        write_double_pref(raw, ACCESSIBILITY, SATURATION_FACTOR, factor.clamp(0.0, 1.0))
    }

    /// `AccessibilitySettings.screen_reader_announce_new_messages` (field 58, optional bool, default off).
    pub fn screen_reader_announce_new_messages(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, SCREEN_READER_ANNOUNCE_NEW_MESSAGES).is_some_and(|v| v != 0)
    }

    pub fn with_screen_reader_announce_new_messages(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, SCREEN_READER_ANNOUNCE_NEW_MESSAGES, u64::from(enabled))
    }

    /// `VoicePromptsState.skip_p2p_join_confirm` (`preferences.proto` group 109, field 3, default off).
    pub fn skip_p2p_join_confirm(raw: &Value) -> bool {
        read_varint_pref(raw, VOICE_PROMPTS, SKIP_P2P_JOIN_CONFIRM).is_some_and(|v| v != 0)
    }

    pub fn with_skip_p2p_join_confirm(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, VOICE_PROMPTS, SKIP_P2P_JOIN_CONFIRM, u64::from(enabled))
    }

    /// `AccessibilitySettings.confirm_before_joining_voice_channels` (default off).
    pub fn confirm_before_joining_voice_channels(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, CONFIRM_BEFORE_JOINING_VOICE_CHANNELS).is_some_and(|v| v != 0)
    }

    pub fn with_confirm_before_joining_voice_channels(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, CONFIRM_BEFORE_JOINING_VOICE_CHANNELS, u64::from(enabled))
    }

    /// `AccessibilitySettings.confirm_before_starting_calls` (`accessibility.proto` field 53, optional bool, default on).
    pub fn confirm_before_starting_calls(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, CONFIRM_BEFORE_STARTING_CALLS).map_or(true, |v| v != 0)
    }

    pub fn with_confirm_before_starting_calls(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, CONFIRM_BEFORE_STARTING_CALLS, u64::from(enabled))
    }

    /// `AccessibilitySettings.animate_gif_picker` (`accessibility.proto` field 68, optional bool, default on).
    pub fn animate_gif_picker(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, ANIMATE_GIF_PICKER).map_or(true, |v| v != 0)
    }

    pub fn with_animate_gif_picker(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, ANIMATE_GIF_PICKER, u64::from(enabled))
    }

    pub fn show_favorites(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, SHOW_FAVORITES).map_or(true, |v| v != 0)
    }

    pub fn with_show_favorites(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, SHOW_FAVORITES, u64::from(enabled))
    }

    pub fn dim_strikethrough_text(raw: &Value) -> bool {
        read_varint_pref(raw, ACCESSIBILITY, DIM_STRIKETHROUGH_TEXT).map_or(true, |v| v != 0)
    }

    pub fn with_dim_strikethrough_text(raw: &Value, enabled: bool) -> Option<Self> {
        write_varint_pref(raw, ACCESSIBILITY, DIM_STRIKETHROUGH_TEXT, u64::from(enabled))
    }

    pub fn is_channel_favorite(raw: &Value, channel: &str) -> bool {
        let read = || {
            let snapshot = preference_snapshot(raw)?;
            let group = nested_preference(&snapshot, FAVORITES)?;
            for field in preference_fields(&group)? {
                if field.number == FAVORITE_CHANNEL && field.wire == 2 && favorite_id(field.value)? == channel.as_bytes() {
                    return Some(true);
                }
            }
            Some(false)
        };
        read().unwrap_or(false)
    }

    /// Adds `channel` (appended, `position` = current count) or removes it and renumbers the
    /// remaining entries like official `Favorites.ts` (`removeChannel` + `reorderChannels`).
    /// Every other entry keeps its `parent_id`, `nickname` and unknown fields, and the group's
    /// categories, collapsed ids and flags are copied byte for byte.
    pub fn toggle_channel_favorite(raw: &Value, channel: &str, guild: &str) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        let mut existing = false;
        for field in &fields {
            if field.number == FAVORITE_CHANNEL && field.wire == 2 && favorite_id(field.value)? == channel.as_bytes() {
                existing = true;
            }
        }
        let mut bytes = Vec::new();
        let mut count: u64 = 0;
        for field in &fields {
            if field.number == FAVORITE_CHANNEL && field.wire == 2 {
                if favorite_id(field.value)? == channel.as_bytes() {
                    continue;
                }
                if existing {
                    let entry = with_favorite_position(field.value, count)?;
                    push_message(&mut bytes, FAVORITE_CHANNEL, &entry);
                } else {
                    bytes.extend_from_slice(field.bytes);
                }
                count += 1;
            } else {
                bytes.extend_from_slice(field.bytes);
            }
        }
        if !existing {
            let mut entry = Vec::new();
            push_message(&mut entry, 1, channel.as_bytes());
            push_message(&mut entry, 2, guild.as_bytes());
            push_varint(&mut entry, 4 << 3);
            push_varint(&mut entry, count);
            push_message(&mut bytes, FAVORITE_CHANNEL, &entry);
        }
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// `FavoritesState` (group 40) decoded for display; unreadable data yields an empty list.
    pub fn favorites_list(raw: &Value) -> FavoritesList {
        read_favorites(raw).unwrap_or_default()
    }

    /// `FavoritesState.hide_muted_channels`; the rest of the group is kept.
    pub fn with_favorites_hide_muted(raw: &Value, hide: bool) -> Option<Self> {
        write_varint_pref(raw, FAVORITES, FAVORITES_HIDE_MUTED, u64::from(hide))
    }

    /// Removes `channel` from favorites without ever re-adding it (safe across 409 conflict retries).
    /// Returns `None` when `channel` is not currently present.
    pub fn remove_channel_favorite(raw: &Value, channel: &str) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        let mut found = false;
        let mut bytes = Vec::with_capacity(group.len());
        let mut count: u64 = 0;
        for field in &fields {
            if field.number == FAVORITE_CHANNEL && field.wire == 2 {
                if favorite_id(field.value).is_some_and(|id| id == channel.as_bytes()) {
                    found = true;
                    continue;
                }
                if let Some(entry) = with_favorite_position(field.value, count) {
                    push_message(&mut bytes, FAVORITE_CHANNEL, &entry);
                } else {
                    bytes.extend_from_slice(field.bytes);
                }
                count += 1;
            } else {
                bytes.extend_from_slice(field.bytes);
            }
        }
        if !found {
            return None;
        }
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// Idempotent add-only helper for `AddFavoriteChannelModal`.
    /// Returns `None` if `channel`/`guild` is empty, `channel` is already present, or `parent_id` does not exist.
    pub fn with_channel_added_to_favorites(
        raw: &Value,
        channel: &str,
        guild: &str,
        parent_id: Option<&str>,
    ) -> Option<Self> {
        let channel = channel.trim();
        let guild = guild.trim();
        if channel.is_empty() || guild.is_empty() {
            return None;
        }
        let target_parent = match parent_id {
            None => None,
            Some(p) => {
                let trimmed = p.trim();
                if trimmed.is_empty() {
                    return None;
                }
                Some(trimmed)
            }
        };
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        if let Some(cat_id) = target_parent {
            let cat_exists = fields.iter().any(|field| {
                field.number == FAVORITE_CATEGORY
                    && field.wire == 2
                    && read_favorite_category(field.value).is_some_and(|c| c.id == cat_id)
            });
            if !cat_exists {
                return None;
            }
        }
        let mut next_pos: i64 = 0;
        let mut bytes = Vec::with_capacity(group.len() + channel.len() + guild.len() + 16);
        for field in &fields {
            if field.number == FAVORITE_CHANNEL && field.wire == 2 {
                if favorite_id(field.value).is_some_and(|id| id == channel.as_bytes()) {
                    return None;
                }
                if let Some(parsed) = read_favorite_channel(field.value) {
                    next_pos = next_pos.max(i64::from(parsed.position).saturating_add(1).min(i64::from(i32::MAX)));
                }
            }
            bytes.extend_from_slice(field.bytes);
        }
        let mut entry = Vec::new();
        push_message(&mut entry, 1, channel.as_bytes());
        push_message(&mut entry, 2, guild.as_bytes());
        if let Some(parent) = target_parent {
            push_message(&mut entry, 3, parent.as_bytes());
        }
        push_varint(&mut entry, 4 << 3);
        push_varint(&mut entry, next_pos.max(0) as u64);
        push_message(&mut bytes, FAVORITE_CHANNEL, &entry);
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// Sets or clears `FavoriteChannel.nickname` (field 5) for `channel`, preserving all other fields.
    pub fn with_favorite_channel_nickname(raw: &Value, channel: &str, nickname: Option<&str>) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        let trimmed = nickname.map(str::trim).filter(|s| !s.is_empty());
        let mut found = false;
        let mut bytes = Vec::with_capacity(group.len() + trimmed.map_or(0, |s| s.len() + 2));
        for field in &fields {
            if field.number == FAVORITE_CHANNEL
                && field.wire == 2
                && favorite_id(field.value).is_some_and(|id| id == channel.as_bytes())
            {
                found = true;
                let entry = with_favorite_string_field(field.value, 5, trimmed)?;
                push_message(&mut bytes, FAVORITE_CHANNEL, &entry);
            } else {
                bytes.extend_from_slice(field.bytes);
            }
        }
        if !found {
            return None;
        }
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// Moves `channel` to the end of `parent_id` (`None` = uncategorized), renumbering all channels `0..n`.
    /// Validates that `channel` exists and that any target category exists.
    /// Keeps the first valid entry per channel ID consistently with `read_favorites`.
    pub fn with_favorite_channel_moved(raw: &Value, channel: &str, parent_id: Option<&str>) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        let target_parent = match parent_id {
            None => None,
            Some(p) => {
                let trimmed = p.trim();
                if trimmed.is_empty() {
                    return None;
                }
                Some(trimmed)
            }
        };
        if let Some(cat_id) = target_parent {
            let cat_exists = fields.iter().any(|field| {
                field.number == FAVORITE_CATEGORY
                    && field.wire == 2
                    && read_favorite_category(field.value).is_some_and(|c| c.id == cat_id)
            });
            if !cat_exists {
                return None;
            }
        }
        // Collect unique valid channel entries (first occurrence wins, matching `read_favorites`).
        let mut entries: Vec<(i32, Option<String>, Vec<u8>, bool)> = Vec::new();
        let mut seen_ids: Vec<String> = Vec::new();
        let mut malformed: Vec<Vec<u8>> = Vec::new();
        let mut found = false;
        for field in &fields {
            if field.number == FAVORITE_CHANNEL && field.wire == 2 {
                if let Some(parsed) = read_favorite_channel(field.value) {
                    if seen_ids.iter().any(|id| id == &parsed.channel_id) {
                        continue;
                    }
                    let is_target = parsed.channel_id == channel;
                    if is_target {
                        found = true;
                    }
                    seen_ids.push(parsed.channel_id);
                    entries.push((parsed.position, parsed.parent_id, field.value.to_vec(), is_target));
                } else {
                    malformed.push(field.value.to_vec());
                }
            }
        }
        if !found {
            return None;
        }
        entries.sort_by_key(|(pos, _, _, _)| *pos);
        let moved_ix = entries.iter().position(|(_, _, _, is_target)| *is_target)?;
        let (_, _, moved_bytes, _) = entries.remove(moved_ix);
        let updated_bytes = with_favorite_string_field(&moved_bytes, 3, target_parent)?;
        let insert_at = entries
            .iter()
            .rposition(|(_, p, _, _)| p.as_deref() == target_parent)
            .map_or(entries.len(), |ix| ix + 1);
        entries.insert(
            insert_at,
            (0, target_parent.map(str::to_owned), updated_bytes, true),
        );
        // Emit non-channel fields verbatim and re-emit channel entries in new position order.
        let mut bytes = Vec::with_capacity(group.len() + 16);
        let mut emitted_channels = false;
        for field in &fields {
            if field.number == FAVORITE_CHANNEL && field.wire == 2 {
                if !emitted_channels {
                    for (pos, (_, _, entry_bytes, _)) in entries.iter().enumerate() {
                        let renumbered = with_favorite_position(entry_bytes, pos as u64)?;
                        push_message(&mut bytes, FAVORITE_CHANNEL, &renumbered);
                    }
                    for raw_entry in &malformed {
                        push_message(&mut bytes, FAVORITE_CHANNEL, raw_entry);
                    }
                    emitted_channels = true;
                }
            } else {
                bytes.extend_from_slice(field.bytes);
            }
        }
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// Appends a new `FavoriteCategory` (`position` = `max_position + 1`, or `0` if empty).
    /// Rejects empty or duplicate ids and empty names.
    pub fn with_favorite_category_created(raw: &Value, id: &str, name: &str) -> Option<Self> {
        let id = id.trim();
        let name = name.trim();
        if id.is_empty() || name.is_empty() {
            return None;
        }
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        let mut next_pos: i64 = 0;
        let mut bytes = Vec::with_capacity(group.len() + id.len() + name.len() + 8);
        for field in &fields {
            if field.number == FAVORITE_CATEGORY && field.wire == 2 {
                if favorite_id(field.value).is_some_and(|existing| existing == id.as_bytes()) {
                    return None;
                }
                if let Some(cat) = read_favorite_category(field.value) {
                    next_pos = next_pos.max(i64::from(cat.position).saturating_add(1).min(i64::from(i32::MAX)));
                }
            }
            bytes.extend_from_slice(field.bytes);
        }
        let mut cat = Vec::new();
        push_message(&mut cat, 1, id.as_bytes());
        push_message(&mut cat, 2, name.as_bytes());
        push_varint(&mut cat, 3 << 3);
        push_varint(&mut cat, next_pos.max(0) as u64);
        push_message(&mut bytes, FAVORITE_CATEGORY, &cat);
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// Renames `FavoriteCategory.name` (field 2) for `category_id`, preserving unknown fields.
    pub fn with_favorite_category_renamed(raw: &Value, category_id: &str, name: &str) -> Option<Self> {
        let name = name.trim();
        if category_id.is_empty() || name.is_empty() {
            return None;
        }
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        let mut found = false;
        let mut bytes = Vec::with_capacity(group.len() + name.len() + 4);
        for field in &fields {
            if field.number == FAVORITE_CATEGORY
                && field.wire == 2
                && favorite_id(field.value).is_some_and(|id| id == category_id.as_bytes())
            {
                found = true;
                let updated = with_favorite_string_field(field.value, 2, Some(name))?;
                push_message(&mut bytes, FAVORITE_CATEGORY, &updated);
            } else {
                bytes.extend_from_slice(field.bytes);
            }
        }
        if !found {
            return None;
        }
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// Removes `category_id`, renumbers remaining categories `0..n` in display (`position`) order,
    /// clears `parent_id` on channels that belonged to it, and drops `category_id` from `collapsed_category_ids`.
    pub fn with_favorite_category_removed(raw: &Value, category_id: &str) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        let mut found = false;
        let mut remaining_cats: Vec<(i32, Vec<u8>)> = Vec::new();
        let mut malformed_cats: Vec<Vec<u8>> = Vec::new();
        for field in &fields {
            if field.number == FAVORITE_CATEGORY && field.wire == 2 {
                if favorite_id(field.value).is_some_and(|id| id == category_id.as_bytes()) {
                    found = true;
                    continue;
                }
                if let Some(cat) = read_favorite_category(field.value) {
                    remaining_cats.push((cat.position, field.value.to_vec()));
                } else {
                    malformed_cats.push(field.value.to_vec());
                }
            }
        }
        if !found {
            return None;
        }
        remaining_cats.sort_by_key(|(pos, _)| *pos);
        let mut emitted_cats = false;
        let mut bytes = Vec::with_capacity(group.len());
        for field in &fields {
            match (field.number, field.wire) {
                (FAVORITE_CATEGORY, 2) => {
                    if !emitted_cats {
                        for (pos, (_, cat_bytes)) in remaining_cats.iter().enumerate() {
                            let renumbered = with_favorite_varint_field(cat_bytes, 3, pos as u64)?;
                            push_message(&mut bytes, FAVORITE_CATEGORY, &renumbered);
                        }
                        for raw_cat in &malformed_cats {
                            push_message(&mut bytes, FAVORITE_CATEGORY, raw_cat);
                        }
                        emitted_cats = true;
                    }
                }
                (FAVORITE_CHANNEL, 2) => {
                    if read_favorite_channel(field.value)
                        .is_some_and(|ch| ch.parent_id.as_deref() == Some(category_id))
                    {
                        let cleared = with_favorite_string_field(field.value, 3, None)?;
                        push_message(&mut bytes, FAVORITE_CHANNEL, &cleared);
                    } else {
                        bytes.extend_from_slice(field.bytes);
                    }
                }
                (FAVORITE_COLLAPSED, 2) if field.value == category_id.as_bytes() => {}
                _ => bytes.extend_from_slice(field.bytes),
            }
        }
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// Adds or removes `category_id` in `FavoritesState.collapsed_category_ids` (outer field 3), deduplicating.
    pub fn with_favorite_category_collapsed(raw: &Value, category_id: &str, collapsed: bool) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITES)?;
        let fields = preference_fields(&group)?;
        if collapsed {
            let exists = fields.iter().any(|field| {
                field.number == FAVORITE_CATEGORY
                    && field.wire == 2
                    && read_favorite_category(field.value).is_some_and(|c| c.id == category_id)
            });
            if !exists {
                return None;
            }
        }
        let mut bytes = Vec::with_capacity(group.len() + category_id.len() + 2);
        for field in &fields {
            if field.number == FAVORITE_COLLAPSED && field.wire == 2 && field.value == category_id.as_bytes() {
                continue;
            }
            bytes.extend_from_slice(field.bytes);
        }
        if collapsed {
            push_message(&mut bytes, FAVORITE_COLLAPSED, category_id.as_bytes());
        }
        preference_patch(&snapshot, FAVORITES, &bytes)
    }

    /// `FavoriteGifSettings.save_as_saved_media` (`favorite_gifs` group 25, field 2, default off).
    pub fn favorite_gifs_save_as_saved_media(raw: &Value) -> bool {
        read_varint_pref(raw, FAVORITE_GIFS, FAVORITE_GIF_SAVE_AS_SAVED_MEDIA).is_some_and(|value| value != 0)
    }

    /// Updates only `save_as_saved_media` inside the `favorite_gifs` bundle. Existing entries,
    /// `seen_first_time_prompt`, unknown group fields, and every other synced preference are kept.
    pub fn with_favorite_gifs_save_as_saved_media(raw: &Value, enabled: bool) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITE_GIFS)?;
        let mut bytes = Vec::new();
        for field in preference_fields(&group)? {
            if field.number != FAVORITE_GIF_SAVE_AS_SAVED_MEDIA || field.wire != 0 {
                bytes.extend_from_slice(field.bytes);
            }
        }
        if enabled {
            push_varint(&mut bytes, FAVORITE_GIF_SAVE_AS_SAVED_MEDIA << 3);
            push_varint(&mut bytes, 1);
        }
        preference_patch(&snapshot, FAVORITE_GIFS, &bytes)
    }

    /// Decodes the synced `favorite_gifs` bundle (`preferences.proto` group 25).
    pub fn favorite_gifs(raw: &Value) -> FavoriteGifSettings {
        read_favorite_gifs(raw).unwrap_or_default()
    }

    /// Whether `url` is already in the URL-only favorite GIF list (`FavoriteGif.hasUrl`).
    pub fn has_favorite_gif(raw: &Value, url: &str) -> bool {
        Self::favorite_gifs(raw).entries.iter().any(|entry| entry.url == url)
    }

    /// Appends `entry` to the synchronized `favorite_gifs.entries` list, preserving every
    /// existing entry byte-for-byte and every other field. Returns `None` for a duplicate,
    /// empty URL, or when the `MAX_FAVORITE_GIFS` limit is reached.
    pub fn with_favorite_gif_added(raw: &Value, entry: &FavoriteGifEntry) -> Option<Self> {
        if entry.url.trim().is_empty() {
            return None;
        }
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITE_GIFS)?;
        let fields = preference_fields(&group)?;
        let mut entries = 0usize;
        for field in &fields {
            if field.number == FAVORITE_GIF_ENTRIES && field.wire == 2 {
                entries += 1;
                if read_favorite_gif_entry(field.value).is_some_and(|existing| existing.url == entry.url) {
                    return None;
                }
            }
        }
        if entries >= MAX_FAVORITE_GIFS {
            return None;
        }
        let mut bytes = Vec::new();
        for field in &fields {
            bytes.extend_from_slice(field.bytes);
        }
        push_message(&mut bytes, FAVORITE_GIF_ENTRIES, &encode_favorite_gif_entry(entry)?);
        preference_patch(&snapshot, FAVORITE_GIFS, &bytes)
    }

    /// Removes the URL-only favorite GIF whose URL matches `url`; other entries and fields are kept.
    /// Returns `None` when no matching entry exists.
    pub fn with_favorite_gif_removed(raw: &Value, url: &str) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, FAVORITE_GIFS)?;
        let fields = preference_fields(&group)?;
        let mut found = false;
        let mut bytes = Vec::new();
        for field in &fields {
            if field.number == FAVORITE_GIF_ENTRIES
                && field.wire == 2
                && read_favorite_gif_entry(field.value).is_some_and(|existing| existing.url == url)
            {
                found = true;
                continue;
            }
            bytes.extend_from_slice(field.bytes);
        }
        if !found {
            return None;
        }
        preference_patch(&snapshot, FAVORITE_GIFS, &bytes)
    }
}

const FAVORITE_CATEGORY: u64 = 2;
const FAVORITE_COLLAPSED: u64 = 3;
const FAVORITES_HIDE_MUTED: u64 = 4;
const FAVORITE_GIFS: u64 = 25;
const FAVORITE_GIF_ENTRIES: u64 = 1;
const FAVORITE_GIF_SAVE_AS_SAVED_MEDIA: u64 = 2;
const FAVORITE_GIF_SEEN_FIRST_TIME_PROMPT: u64 = 3;
/// Official `MAX_FAVORITE_GIFS` (`LimitConstants.ts`).
pub const MAX_FAVORITE_GIFS: usize = 10000;

/// `FavoriteChannel` (`preferences.proto`): `channel_id=1, guild_id=2, parent_id=3, position=4, nickname=5`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FavoriteChannel {
    pub channel_id: String,
    pub guild_id: String,
    /// Category id; `None` = uncategorized.
    pub parent_id: Option<String>,
    pub position: i32,
    pub nickname: Option<String>,
}

/// `FavoriteCategory`: `id=1, name=2, position=3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FavoriteCategory {
    pub id: String,
    pub name: String,
    pub position: i32,
}

/// Read-only view of `FavoritesState`; channels and categories are sorted by `position`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FavoritesList {
    pub channels: Vec<FavoriteChannel>,
    pub categories: Vec<FavoriteCategory>,
    pub collapsed_category_ids: Vec<String>,
    pub hide_muted_channels: bool,
}

fn utf8(bytes: &[u8]) -> Option<String> {
    String::from_utf8(bytes.to_vec()).ok()
}

fn read_favorite_channel(bytes: &[u8]) -> Option<FavoriteChannel> {
    let mut out = FavoriteChannel { channel_id: String::new(), guild_id: String::new(), parent_id: None, position: 0, nickname: None };
    for field in preference_fields(bytes)? {
        match (field.number, field.wire) {
            (1, 2) => out.channel_id = utf8(field.value)?,
            (2, 2) => out.guild_id = utf8(field.value)?,
            (3, 2) => out.parent_id = Some(utf8(field.value)?).filter(|s| !s.is_empty()),
            (4, 0) => out.position = take_varint(&mut &*field.value)? as i32,
            (5, 2) => out.nickname = Some(utf8(field.value)?).filter(|s| !s.is_empty()),
            _ => {}
        }
    }
    (!out.channel_id.is_empty()).then_some(out)
}

fn read_favorite_category(bytes: &[u8]) -> Option<FavoriteCategory> {
    let mut out = FavoriteCategory { id: String::new(), name: String::new(), position: 0 };
    for field in preference_fields(bytes)? {
        match (field.number, field.wire) {
            (1, 2) => out.id = utf8(field.value)?,
            (2, 2) => out.name = utf8(field.value)?,
            (3, 0) => out.position = take_varint(&mut &*field.value)? as i32,
            _ => {}
        }
    }
    (!out.id.is_empty()).then_some(out)
}

fn read_favorites(raw: &Value) -> Option<FavoritesList> {
    let snapshot = preference_snapshot(raw)?;
    let group = nested_preference(&snapshot, FAVORITES)?;
    let mut list = FavoritesList::default();
    for field in preference_fields(&group)? {
        match (field.number, field.wire) {
            (FAVORITE_CHANNEL, 2) => {
                // A malformed entry is skipped; the first entry of a channel id wins.
                if let Some(entry) = read_favorite_channel(field.value)
                    && !list.channels.iter().any(|c| c.channel_id == entry.channel_id)
                {
                    list.channels.push(entry);
                }
            }
            (FAVORITE_CATEGORY, 2) => list.categories.extend(read_favorite_category(field.value)),
            (FAVORITE_COLLAPSED, 2) => list.collapsed_category_ids.extend(utf8(field.value)),
            (FAVORITES_HIDE_MUTED, 0) => list.hide_muted_channels = take_varint(&mut &*field.value)? != 0,
            _ => {}
        }
    }
    list.channels.sort_by_key(|c| c.position);
    list.categories.sort_by_key(|c| c.position);
    Some(list)
}

/// Rewrites only `position` (field 4) of one serialized `FavoriteChannel`.
fn with_favorite_position(entry: &[u8], position: u64) -> Option<Vec<u8>> {
    with_favorite_varint_field(entry, 4, position)
}

fn with_favorite_varint_field(entry: &[u8], field_number: u64, value: u64) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(entry.len() + 2);
    for field in preference_fields(entry)? {
        if !(field.number == field_number && field.wire == 0) {
            out.extend_from_slice(field.bytes);
        }
    }
    push_varint(&mut out, field_number << 3);
    push_varint(&mut out, value);
    Some(out)
}

fn with_favorite_string_field(entry: &[u8], field_number: u64, value: Option<&str>) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(entry.len() + value.map_or(0, |s| s.len() + 2));
    for field in preference_fields(entry)? {
        if !(field.number == field_number && field.wire == 2) {
            out.extend_from_slice(field.bytes);
        }
    }
    if let Some(s) = value {
        push_message(&mut out, field_number, s.as_bytes());
    }
    Some(out)
}

/// `FavoriteGifMediaFormat` (`pickers.proto`): `src=1, proxy_src=2, width=3, height=4`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FavoriteGifMediaFormat {
    pub src: String,
    pub proxy_src: String,
    pub width: u32,
    pub height: u32,
}

/// `FavoriteGifEntry` (`pickers.proto`): `url=1, proxy_url=2, width=3, height=4, media=5,
/// content_type=6, placeholder=7`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FavoriteGifEntry {
    pub url: String,
    pub proxy_url: String,
    pub width: u32,
    pub height: u32,
    pub media: BTreeMap<String, FavoriteGifMediaFormat>,
    pub content_type: String,
    pub placeholder: Option<String>,
}

/// `FavoriteGifSettings` (`pickers.proto` group 25).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FavoriteGifSettings {
    pub entries: Vec<FavoriteGifEntry>,
    pub save_as_saved_media: bool,
    pub seen_first_time_prompt: bool,
}

fn read_favorite_gif_media_format(bytes: &[u8]) -> Option<FavoriteGifMediaFormat> {
    let mut out = FavoriteGifMediaFormat::default();
    for field in preference_fields(bytes)? {
        match (field.number, field.wire) {
            (1, 2) => out.src = utf8(field.value)?,
            (2, 2) => out.proxy_src = utf8(field.value)?,
            (3, 0) => out.width = u32::try_from(take_varint(&mut &*field.value)?).ok()?,
            (4, 0) => out.height = u32::try_from(take_varint(&mut &*field.value)?).ok()?,
            _ => {}
        }
    }
    Some(out)
}

fn read_favorite_gif_entry(bytes: &[u8]) -> Option<FavoriteGifEntry> {
    let mut out = FavoriteGifEntry::default();
    for field in preference_fields(bytes)? {
        match (field.number, field.wire) {
            (1, 2) => out.url = utf8(field.value)?,
            (2, 2) => out.proxy_url = utf8(field.value)?,
            (3, 0) => out.width = u32::try_from(take_varint(&mut &*field.value)?).ok()?,
            (4, 0) => out.height = u32::try_from(take_varint(&mut &*field.value)?).ok()?,
            (5, 2) => {
                let mut key = None;
                let mut value = None;
                for map_field in preference_fields(field.value)? {
                    match (map_field.number, map_field.wire) {
                        (1, 2) => key = utf8(map_field.value),
                        (2, 2) => value = read_favorite_gif_media_format(map_field.value),
                        _ => {}
                    }
                }
                if let Some(key) = key
                    && !key.is_empty()
                    && let Some(value) = value
                {
                    out.media.insert(key, value);
                }
            }
            (6, 2) => out.content_type = utf8(field.value)?,
            (7, 2) => out.placeholder = Some(utf8(field.value)?).filter(|s| !s.is_empty()),
            _ => {}
        }
    }
    (!out.url.is_empty()).then_some(out)
}

fn encode_favorite_gif_media_format(format: &FavoriteGifMediaFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    if !format.src.is_empty() {
        push_message(&mut bytes, 1, format.src.as_bytes());
    }
    if !format.proxy_src.is_empty() {
        push_message(&mut bytes, 2, format.proxy_src.as_bytes());
    }
    if format.width != 0 {
        push_varint(&mut bytes, 3 << 3);
        push_varint(&mut bytes, u64::from(format.width));
    }
    if format.height != 0 {
        push_varint(&mut bytes, 4 << 3);
        push_varint(&mut bytes, u64::from(format.height));
    }
    bytes
}

fn encode_favorite_gif_entry(entry: &FavoriteGifEntry) -> Option<Vec<u8>> {
    if entry.url.trim().is_empty() {
        return None;
    }
    let mut bytes = Vec::new();
    push_message(&mut bytes, 1, entry.url.as_bytes());
    if !entry.proxy_url.is_empty() {
        push_message(&mut bytes, 2, entry.proxy_url.as_bytes());
    }
    if entry.width != 0 {
        push_varint(&mut bytes, 3 << 3);
        push_varint(&mut bytes, u64::from(entry.width));
    }
    if entry.height != 0 {
        push_varint(&mut bytes, 4 << 3);
        push_varint(&mut bytes, u64::from(entry.height));
    }
    for (key, format) in &entry.media {
        let mut map_entry = Vec::new();
        push_message(&mut map_entry, 1, key.as_bytes());
        let value = encode_favorite_gif_media_format(format);
        if !value.is_empty() {
            push_message(&mut map_entry, 2, &value);
        }
        push_message(&mut bytes, 5, &map_entry);
    }
    if !entry.content_type.is_empty() {
        push_message(&mut bytes, 6, entry.content_type.as_bytes());
    }
    if let Some(placeholder) = &entry.placeholder
        && !placeholder.is_empty()
    {
        push_message(&mut bytes, 7, placeholder.as_bytes());
    }
    Some(bytes)
}

fn read_favorite_gifs(raw: &Value) -> Option<FavoriteGifSettings> {
    let snapshot = preference_snapshot(raw)?;
    let group = nested_preference(&snapshot, FAVORITE_GIFS)?;
    let mut settings = FavoriteGifSettings::default();
    for field in preference_fields(&group)? {
        match (field.number, field.wire) {
            (FAVORITE_GIF_ENTRIES, 2) => {
                if let Some(entry) = read_favorite_gif_entry(field.value)
                    && !settings.entries.iter().any(|existing| existing.url == entry.url)
                {
                    settings.entries.push(entry);
                }
            }
            (FAVORITE_GIF_SAVE_AS_SAVED_MEDIA, 0) => {
                settings.save_as_saved_media = take_varint(&mut &*field.value)? != 0;
            }
            (FAVORITE_GIF_SEEN_FIRST_TIME_PROMPT, 0) => {
                settings.seen_first_time_prompt = take_varint(&mut &*field.value)? != 0;
            }
            _ => {}
        }
    }
    Some(settings)
}

const SPELLCHECK: u64 = 101;
const EMOJI_PICKER: u64 = 20;
const FAVORITE_EMOJI_IDS: u64 = 2;
/// Official `EmojiPicker.ts` keeps at most 500 favorite emoji.
pub const MAX_FAVORITE_EMOJI: usize = 500;

/// `SpellcheckSettings` (`preferences.proto`): `enabled=1, languages=2, personal_dictionary=3, auto_detect=4, engine=5`.
/// Defaults match the official `Spellcheck.ts` store (enabled, `auto` engine, auto-detect on).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellcheckPrefs {
    pub enabled: bool,
    /// `auto`, `hunspell` or `system`.
    pub engine: String,
    pub auto_detect: bool,
    pub languages: Vec<String>,
    pub personal_dictionary: Vec<String>,
}

impl Default for SpellcheckPrefs {
    fn default() -> Self {
        Self { enabled: true, engine: "auto".to_owned(), auto_detect: true, languages: Vec::new(), personal_dictionary: Vec::new() }
    }
}

fn repeated_strings(group: &[u8], number: u64) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for field in preference_fields(group)? {
        if field.number == number && field.wire == 2 {
            out.push(String::from_utf8(field.value.to_vec()).ok()?);
        }
    }
    Some(out)
}

/// Official `normalizePersonal`: trim, drop empties and duplicates.
fn normalize_words(words: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in words {
        let word = word.trim();
        if !word.is_empty() && !out.iter().any(|w| w == word) {
            out.push(word.to_owned());
        }
    }
    out
}

fn read_spellcheck(raw: &Value) -> Option<SpellcheckPrefs> {
    let snapshot = preference_snapshot(raw)?;
    let group = nested_preference(&snapshot, SPELLCHECK)?;
    let mut prefs = SpellcheckPrefs::default();
    for field in preference_fields(&group)? {
        match (field.number, field.wire) {
            (1, 0) => prefs.enabled = take_varint(&mut &*field.value)? != 0,
            (4, 0) => prefs.auto_detect = take_varint(&mut &*field.value)? != 0,
            (5, 2) => {
                if let Ok(engine) = std::str::from_utf8(field.value)
                    && matches!(engine, "auto" | "hunspell" | "system")
                {
                    prefs.engine = engine.to_owned();
                }
            }
            _ => {}
        }
    }
    prefs.languages = repeated_strings(&group, 2)?;
    prefs.personal_dictionary = normalize_words(&repeated_strings(&group, 3)?);
    Some(prefs)
}

impl UserSettingsPatch {
    /// Server `spellcheck` preference (group 101); unreadable data falls back to the official defaults.
    pub fn spellcheck(raw: &Value) -> SpellcheckPrefs {
        read_spellcheck(raw).unwrap_or_default()
    }

    /// Reads the current `spellcheck` group, applies `change` and writes the whole group back
    /// (every known field is rewritten, unknown fields are kept).
    pub fn with_spellcheck(raw: &Value, change: impl FnOnce(&mut SpellcheckPrefs)) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, SPELLCHECK)?;
        let mut prefs = read_spellcheck(raw)?;
        change(&mut prefs);
        prefs.personal_dictionary = normalize_words(&prefs.personal_dictionary);
        let mut bytes = Vec::new();
        for field in preference_fields(&group)? {
            let is_known = matches!((field.number, field.wire), (1 | 4, 0) | (2 | 3 | 5, 2));
            if !is_known {
                bytes.extend_from_slice(field.bytes);
            }
        }
        push_varint(&mut bytes, 1 << 3);
        push_varint(&mut bytes, u64::from(prefs.enabled));
        for language in &prefs.languages {
            push_message(&mut bytes, 2, language.as_bytes());
        }
        for word in &prefs.personal_dictionary {
            push_message(&mut bytes, 3, word.as_bytes());
        }
        push_varint(&mut bytes, 4 << 3);
        push_varint(&mut bytes, u64::from(prefs.auto_detect));
        push_message(&mut bytes, 5, prefs.engine.as_bytes());
        preference_patch(&snapshot, SPELLCHECK, &bytes)
    }

    /// `EmojiPickerState.favorite_emoji_ids`: `custom:{guildId}:{emojiId}` or `unicode:{uniqueName}`.
    pub fn favorite_emoji_ids(raw: &Value) -> Vec<String> {
        let read = || {
            let snapshot = preference_snapshot(raw)?;
            let group = nested_preference(&snapshot, EMOJI_PICKER)?;
            repeated_strings(&group, FAVORITE_EMOJI_IDS)
        };
        read().unwrap_or_default()
    }

    pub fn is_emoji_favorite(raw: &Value, key: &str) -> bool {
        Self::favorite_emoji_ids(raw).iter().any(|id| id == key)
    }

    /// Adds or removes `key` (newest last, capped at [`MAX_FAVORITE_EMOJI`]); other picker state is kept.
    pub fn toggle_emoji_favorite(raw: &Value, key: &str) -> Option<Self> {
        let snapshot = preference_snapshot(raw)?;
        let group = nested_preference(&snapshot, EMOJI_PICKER)?;
        let mut ids = repeated_strings(&group, FAVORITE_EMOJI_IDS)?;
        if let Some(index) = ids.iter().position(|id| id == key) {
            ids.remove(index);
        } else {
            if ids.len() >= MAX_FAVORITE_EMOJI {
                return None;
            }
            ids.push(key.to_owned());
        }
        let mut bytes = Vec::new();
        for field in preference_fields(&group)? {
            if !(field.number == FAVORITE_EMOJI_IDS && field.wire == 2) {
                bytes.extend_from_slice(field.bytes);
            }
        }
        for id in &ids {
            push_message(&mut bytes, FAVORITE_EMOJI_IDS, id.as_bytes());
        }
        preference_patch(&snapshot, EMOJI_PICKER, &bytes)
    }
}

fn favorite_id(bytes: &[u8]) -> Option<&[u8]> {
    preference_fields(bytes)?.into_iter().rev()
        .find(|field| field.number == 1 && field.wire == 2).map(|field| field.value)
}

/// `MuteConfigSchema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MuteConfig {
    /// ISO 8601 end time; `None` serializes as `null` (muted until unmuted).
    pub end_time: Option<String>,
    /// Selected duration in milliseconds (the web client's `selected_time_window`, `MuteOptions.ts`).
    pub selected_time_window: i64,
}

/// `ChannelOverrideSchema` requires `collapsed`, `message_notifications`, and `muted`.
/// Flags are omitted so the server retains the existing bits for each channel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ChannelOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    /// 0 all, 1 mentions only, 2 none, 3 inherit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_notifications: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute_config: Option<Option<MuteConfig>>,
    /// 0 all, 1 mentions only, 2 none, 3 inherit. `Some(None)` sends null.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread_badges: Option<Option<u8>>,
}

/// Subset of `UserGuildSettingsUpdateRequest`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GuildSettingsPatch {
    /// 0 all, 1 mentions only, 2 none, 3 inherit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_notifications: Option<u8>,
    /// 0 all, 1 mentions only, 2 none; `Some(None)` sends null (= Default/inherit).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread_badges: Option<Option<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute_config: Option<Option<MuteConfig>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suppress_everyone: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suppress_roles: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_muted_channels: Option<bool>,
    /// Replacement map for visible overrides; `Some(None)` clears visible overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_overrides: Option<Option<BTreeMap<String, ChannelOverride>>>,
}

fn validate_user_settings_patch(patch: &UserSettingsPatch) -> Result<(), RestError> {
    if patch.afk_timeout.is_some_and(|seconds| !(60..=600).contains(&seconds)) {
        return Err(RestError::InvalidArgument("afk_timeout"));
    }
    if patch.animate_stickers.is_some_and(|value| value > 2) {
        return Err(RestError::InvalidArgument("animate_stickers"));
    }
    if patch.time_format.is_some_and(|value| value > 2) {
        return Err(RestError::InvalidArgument("time_format"));
    }
    if patch.timestamp_format.is_some_and(|value| value > 3) {
        return Err(RestError::InvalidArgument("timestamp_format"));
    }
    if let Some(Some(status)) = &patch.custom_status
        && let Some(id) = &status.emoji_id
    {
        check_snowflake(id, "emoji_id")?;
    }
    for id in patch.guild_positions.iter().flatten() {
        check_snowflake(id, "guild_positions")?;
    }
    for id in patch.restricted_guilds.iter().flatten() {
        check_snowflake(id, "restricted_guilds")?;
    }
    for id in patch.bot_restricted_guilds.iter().flatten() {
        check_snowflake(id, "bot_restricted_guilds")?;
    }
    if let Some(domains) = &patch.trusted_domains {
        if domains.len() > 1000
            || domains
                .iter()
                .any(|d| d.is_empty() || d.len() > 253 || d.chars().any(char::is_control))
        {
            return Err(RestError::InvalidArgument("trusted_domains"));
        }
    }
    if let Some(level) = patch.profile_privacy
        && level > 2
    {
        return Err(RestError::InvalidArgument("profile_privacy"));
    }
    if let Some(level) = patch.sensitive_content_friend_dm_filter
        && level > 2
    {
        return Err(RestError::InvalidArgument("sensitive_content_friend_dm_filter"));
    }
    if let Some(level) = patch.sensitive_content_non_friend_dm_filter
        && level > 2
    {
        return Err(RestError::InvalidArgument("sensitive_content_non_friend_dm_filter"));
    }
    if let Some(level) = patch.sensitive_content_guild_filter
        && level > 2
    {
        return Err(RestError::InvalidArgument("sensitive_content_guild_filter"));
    }
    Ok(())
}

impl RestClient {
    /// `GET /users/@me/settings` guarded by `expected_token_gen` and `should_send`.
    pub async fn get_user_settings_guarded(
        &self,
        expected_token_gen: u64,
        should_send: Option<&(dyn Fn() -> bool + Send + Sync)>,
    ) -> Result<Value, RestError> {
        let options = RequestOptions {
            expected_token_generation: Some(expected_token_gen),
            should_send,
            ..RequestOptions::default()
        };
        self.request_with(Method::GET, "/users/@me/settings", &[], None, Auth::Required, options)
            .await
    }

    /// `PATCH /users/@me/settings` → `UserSettingsResponse`.
    pub async fn update_user_settings(&self, patch: &UserSettingsPatch) -> Result<Value, RestError> {
        self.patch_user_settings_with_options(patch, RequestOptions::default()).await
    }

    /// `PATCH /users/@me/settings` pinned to `expected_token_gen`.
    pub async fn update_user_settings_for_generation(
        &self,
        patch: &UserSettingsPatch,
        expected_token_gen: u64,
    ) -> Result<Value, RestError> {
        self.update_user_settings_guarded(patch, expected_token_gen, None).await
    }

    /// `PATCH /users/@me/settings` pinned to `expected_token_gen` and `should_send`.
    pub async fn update_user_settings_guarded(
        &self,
        patch: &UserSettingsPatch,
        expected_token_gen: u64,
        should_send: Option<&(dyn Fn() -> bool + Send + Sync)>,
    ) -> Result<Value, RestError> {
        let options = RequestOptions {
            expected_token_generation: Some(expected_token_gen),
            should_send,
            ..RequestOptions::default()
        };
        self.patch_user_settings_with_options(patch, options).await
    }

    async fn patch_user_settings_with_options(
        &self,
        patch: &UserSettingsPatch,
        options: RequestOptions<'_>,
    ) -> Result<Value, RestError> {
        validate_user_settings_patch(patch)?;
        let body = to_body(patch)?;
        self.request_with(Method::PATCH, "/users/@me/settings", &[], Some(&body), Auth::Required, options)
            .await
    }

    /// `PATCH /users/@me/guilds/{guild_id}/settings` → `UserGuildSettingsResponse`.
    pub async fn update_guild_settings(&self, guild_id: &str, patch: &GuildSettingsPatch) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/users/@me/guilds/{guild_id}/settings");
        self.patch_guild_settings(&path, patch, None, None).await
    }

    /// `PATCH /users/@me/guilds/{guild_id}/settings` pinned to `expected_token_gen`.
    pub async fn update_guild_settings_for_generation(
        &self,
        guild_id: &str,
        patch: &GuildSettingsPatch,
        expected_token_gen: u64,
    ) -> Result<Value, RestError> {
        self.update_guild_settings_guarded(guild_id, patch, expected_token_gen, None).await
    }

    /// `PATCH /users/@me/guilds/{guild_id}/settings` pinned to `expected_token_gen` and `should_send`.
    pub async fn update_guild_settings_guarded(
        &self,
        guild_id: &str,
        patch: &GuildSettingsPatch,
        expected_token_gen: u64,
        should_send: Option<&(dyn Fn() -> bool + Send + Sync)>,
    ) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/users/@me/guilds/{guild_id}/settings");
        self.patch_guild_settings(&path, patch, Some(expected_token_gen), should_send).await
    }

    /// `PATCH /users/@me/guilds/@me/settings`: the same settings for DMs and group DMs.
    pub async fn update_dm_settings(&self, patch: &GuildSettingsPatch) -> Result<Value, RestError> {
        self.patch_guild_settings("/users/@me/guilds/@me/settings", patch, None, None).await
    }

    /// `PATCH /users/@me/guilds/@me/settings` pinned to `expected_token_gen`.
    pub async fn update_dm_settings_for_generation(
        &self,
        patch: &GuildSettingsPatch,
        expected_token_gen: u64,
    ) -> Result<Value, RestError> {
        self.update_dm_settings_guarded(patch, expected_token_gen, None).await
    }

    /// `PATCH /users/@me/guilds/@me/settings` pinned to `expected_token_gen` and `should_send`.
    pub async fn update_dm_settings_guarded(
        &self,
        patch: &GuildSettingsPatch,
        expected_token_gen: u64,
        should_send: Option<&(dyn Fn() -> bool + Send + Sync)>,
    ) -> Result<Value, RestError> {
        self.patch_guild_settings("/users/@me/guilds/@me/settings", patch, Some(expected_token_gen), should_send)
            .await
    }

    /// `PATCH /users/@me/guilds/{guild_id}/settings` rebuilding the serialized body right before every attempt/retry.
    pub async fn update_guild_settings_dynamic<'a>(
        &self,
        guild_id: &str,
        expected_token_gen: u64,
        omit_channel_threads: bool,
        should_send: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
        build_body: &'a (dyn Fn() -> Result<Vec<u8>, RestError> + Send + Sync),
    ) -> Result<Value, RestError> {
        check_snowflake(guild_id, "guild_id")?;
        let path = format!("/users/@me/guilds/{guild_id}/settings");
        self.patch_guild_settings_dynamic(&path, expected_token_gen, omit_channel_threads, should_send, build_body)
            .await
    }

    /// `PATCH /users/@me/guilds/@me/settings` rebuilding the serialized body right before every attempt/retry.
    pub async fn update_dm_settings_dynamic<'a>(
        &self,
        expected_token_gen: u64,
        omit_channel_threads: bool,
        should_send: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
        build_body: &'a (dyn Fn() -> Result<Vec<u8>, RestError> + Send + Sync),
    ) -> Result<Value, RestError> {
        self.patch_guild_settings_dynamic(
            "/users/@me/guilds/@me/settings",
            expected_token_gen,
            omit_channel_threads,
            should_send,
            build_body,
        )
        .await
    }

    /// `PATCH /users/@me/guilds/@favorites/settings` (official `FAVORITES_GUILD_ID`): the Favorites mute.
    /// Servers that only accept snowflake guild ids answer 400.
    pub async fn update_favorites_settings(&self, patch: &GuildSettingsPatch) -> Result<Value, RestError> {
        self.patch_guild_settings("/users/@me/guilds/@favorites/settings", patch, None, None).await
    }

    /// Test probe: use the full channel_threads view for snapshots and restoration.
    #[doc(hidden)]
    pub async fn probe_notification_overrides(
        &self,
        guild: Option<crate::state::Snowflake>,
        overrides: Option<Value>,
    ) -> Result<Value, RestError> {
        let guild = guild.map_or_else(|| "@me".to_owned(), |id| id.to_string());
        let path = format!("/users/@me/guilds/{guild}/settings");
        let body = match overrides {
            Some(value) => serde_json::json!({"channel_overrides": value}),
            None => serde_json::json!({}),
        };
        let options = RequestOptions {
            timeout: Some(Duration::from_secs(8)),
            rate_limit_retries: Some(0),
            ..RequestOptions::default()
        };
        self.request_with(Method::PATCH, &path, &[], Some(&body), Auth::Required, options).await
    }

    async fn patch_guild_settings<'a>(
        &self,
        path: &str,
        patch: &GuildSettingsPatch,
        expected_token_gen: Option<u64>,
        should_send: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
    ) -> Result<Value, RestError> {
        if let Some(Some(overrides)) = &patch.channel_overrides {
            for id in overrides.keys() {
                check_snowflake(id, "channel_overrides key")?;
            }
        }
        let body = to_body(patch)?;
        // The gateway omits hidden forum overrides (for guilds, not DMs). Match the gateway view
        // on all guild settings PATCHes so HTTP responses never leak hidden forum overrides into
        // local state or disagree with delayed same-version Gateway echoes.
        let options = RequestOptions {
            omit_channel_threads: patch.channel_overrides.is_some()
                || (path != "/users/@me/guilds/@me/settings" && path != "/users/@me/guilds/@favorites/settings"),
            expected_token_generation: expected_token_gen,
            should_send,
            ..RequestOptions::default()
        };
        self.request_with(Method::PATCH, path, &[], Some(&body), Auth::Required, options).await
    }

    async fn patch_guild_settings_dynamic<'a>(
        &self,
        path: &str,
        expected_token_gen: u64,
        omit_channel_threads: bool,
        should_send: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
        build_body: &'a (dyn Fn() -> Result<Vec<u8>, RestError> + Send + Sync),
    ) -> Result<Value, RestError> {
        let options = RequestOptions {
            omit_channel_threads,
            expected_token_generation: Some(expected_token_gen),
            should_send,
            ..RequestOptions::default()
        };
        self.request_dynamic_json(Method::PATCH, path, &[], build_body, Auth::Required, options).await
    }
}

/// Validates and serializes a [`GuildSettingsPatch`] while still holding caller state locks.
pub fn serialize_guild_settings_patch(patch: &GuildSettingsPatch) -> Result<Vec<u8>, RestError> {
    if let Some(Some(overrides)) = &patch.channel_overrides {
        for id in overrides.keys() {
            check_snowflake(id, "channel_overrides key")?;
        }
    }
    serde_json::to_vec(patch).map_err(|_| RestError::InvalidArgument("settings body"))
}

fn to_body(patch: &impl Serialize) -> Result<Value, RestError> {
    serde_json::to_value(patch).map_err(|_| RestError::InvalidArgument("settings body"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synced_preferences_preserve_unrelated_fields_and_reject_bad_snapshots() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded| serde_json::json!({"synced_preferences": encoded});
        let mut input = vec![0x18, 0x07];
        push_message(&mut input, ACCESSIBILITY, &[0x28, 0x01]);
        let before = raw(STANDARD.encode(&input));
        assert!(UserSettingsPatch::scroll_on_send(&before));
        let patch = UserSettingsPatch::with_scroll_on_send(&before, false).unwrap();
        assert_eq!(
            patch.synced_preferences_base_hash.as_deref(),
            Some(format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&input)).as_str())
        );
        let after = raw(patch.synced_preferences.unwrap());
        assert!(!UserSettingsPatch::scroll_on_send(&after));
        let bytes = preference_snapshot(&after).unwrap();
        assert!(bytes.starts_with(&[0x18, 0x07]));
        assert!(nested_preference(&bytes, ACCESSIBILITY).unwrap().starts_with(&[0x28, 0x01]));
        let favorite = UserSettingsPatch::toggle_channel_favorite(&after, "42", "@me").unwrap();
        let favorite_raw = raw(favorite.synced_preferences.unwrap());
        assert!(UserSettingsPatch::is_channel_favorite(&favorite_raw, "42"));
        assert!(!UserSettingsPatch::scroll_on_send(&favorite_raw));
        assert!(UserSettingsPatch::show_favorites(&favorite_raw));
        assert!(UserSettingsPatch::enable_tts_command(&favorite_raw));
        let hidden = raw(UserSettingsPatch::with_show_favorites(&favorite_raw, false).unwrap().synced_preferences.unwrap());
        let hidden = raw(UserSettingsPatch::with_enable_tts_command(&hidden, false).unwrap().synced_preferences.unwrap());
        assert!(!UserSettingsPatch::show_favorites(&hidden));
        assert!(!UserSettingsPatch::enable_tts_command(&hidden));
        assert!(UserSettingsPatch::is_channel_favorite(&hidden, "42"));
        let removed = UserSettingsPatch::toggle_channel_favorite(&favorite_raw, "42", "@me").unwrap();
        assert!(!UserSettingsPatch::is_channel_favorite(&raw(removed.synced_preferences.unwrap()), "42"));
        assert!(UserSettingsPatch::with_scroll_on_send(&raw(STANDARD.encode([0x0a, 0x04, 0x01])), false).is_none());
    }

    #[test]
    fn tts_rate_round_trips_clamps_rejects_non_finite_and_preserves_defaults() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded: String| serde_json::json!({ "synced_preferences": encoded });

        assert!((UserSettingsPatch::tts_rate(&serde_json::json!({})) - 1.0).abs() < f64::EPSILON);
        assert!(UserSettingsPatch::with_tts_rate(&serde_json::json!({}), f64::NAN).is_none());
        assert!(UserSettingsPatch::with_tts_rate(&serde_json::json!({}), f64::INFINITY).is_none());
        assert!(UserSettingsPatch::with_tts_rate(&serde_json::json!({}), f64::NEG_INFINITY).is_none());

        // Creating the accessibility submessage preserves `auto_send_klipy_gifs = true` and unknown fields.
        let mut base = Vec::new();
        push_varint(&mut base, 3 << 3);
        push_varint(&mut base, 7);
        let base_raw = raw(STANDARD.encode(base));
        let first = UserSettingsPatch::with_tts_rate(&base_raw, 1.5).unwrap();
        let first_raw = raw(first.synced_preferences.unwrap());
        assert!((UserSettingsPatch::tts_rate(&first_raw) - 1.5).abs() < f64::EPSILON);
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&first_raw));
        let first_bytes = preference_snapshot(&first_raw).unwrap();
        assert!(first_bytes.starts_with(&[0x18, 0x07]));

        for rate in [0.1_f64, 0.5, 1.0, 1.5, 2.0] {
            let patch = UserSettingsPatch::with_tts_rate(&first_raw, rate).unwrap();
            let updated = raw(patch.synced_preferences.unwrap());
            assert!((UserSettingsPatch::tts_rate(&updated) - rate).abs() < f64::EPSILON);
        }

        let low = raw(UserSettingsPatch::with_tts_rate(&first_raw, -3.0).unwrap().synced_preferences.unwrap());
        assert!((UserSettingsPatch::tts_rate(&low) - 0.1).abs() < f64::EPSILON);
        let high = raw(UserSettingsPatch::with_tts_rate(&first_raw, 9.0).unwrap().synced_preferences.unwrap());
        assert!((UserSettingsPatch::tts_rate(&high) - 2.0).abs() < f64::EPSILON);

        // Last-occurrence-wins: a trailing NaN overrides an earlier finite value and falls back to 1.0.
        let mut group = Vec::new();
        push_varint(&mut group, (TTS_RATE << 3) | 1);
        group.extend_from_slice(&1.5_f64.to_le_bytes());
        push_varint(&mut group, (TTS_RATE << 3) | 1);
        group.extend_from_slice(&f64::NAN.to_le_bytes());
        let mut outer = Vec::new();
        push_message(&mut outer, ACCESSIBILITY, &group);
        let trailing_nan = raw(STANDARD.encode(outer));
        assert!((UserSettingsPatch::tts_rate(&trailing_nan) - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn hdr_display_mode_round_trips_defaults_full_and_preserves_unknown_fields() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded: String| serde_json::json!({ "synced_preferences": encoded });

        assert_eq!(UserSettingsPatch::hdr_display_mode(&serde_json::json!({})), HdrDisplayMode::Full);
        assert_eq!(HdrDisplayMode::from_proto(99), HdrDisplayMode::Full);

        let mut base = Vec::new();
        push_varint(&mut base, 3 << 3);
        push_varint(&mut base, 7);
        let base_raw = raw(STANDARD.encode(base));

        let std_raw = raw(UserSettingsPatch::with_hdr_display_mode(&base_raw, HdrDisplayMode::Standard)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert_eq!(UserSettingsPatch::hdr_display_mode(&std_raw), HdrDisplayMode::Standard);
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&std_raw));
        assert!(preference_snapshot(&std_raw).unwrap().starts_with(&[0x18, 0x07]));

        let full_raw = raw(UserSettingsPatch::with_hdr_display_mode(&std_raw, HdrDisplayMode::Full)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert_eq!(UserSettingsPatch::hdr_display_mode(&full_raw), HdrDisplayMode::Full);
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&full_raw));
    }

    #[test]
    fn show_active_now_round_trips_and_preserves_privacy_fields() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded: String| serde_json::json!({ "synced_preferences": encoded });

        assert!(UserSettingsPatch::show_active_now(&serde_json::json!({})));

        let mut privacy = Vec::new();
        push_varint(&mut privacy, 1 << 3);
        push_varint(&mut privacy, 1); // disable_stream_previews = true
        push_message(&mut privacy, 9, b"unknown");
        let mut outer = Vec::new();
        push_message(&mut outer, PRIVACY, &privacy);
        let base_raw = raw(STANDARD.encode(outer));

        let off_raw = raw(UserSettingsPatch::with_show_active_now(&base_raw, false)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!(!UserSettingsPatch::show_active_now(&off_raw));
        let group = nested_preference(&preference_snapshot(&off_raw).unwrap(), PRIVACY).unwrap();
        assert!(group.starts_with(&[0x08, 0x01]));
        assert!(group.windows(7).any(|w| w == b"unknown"));

        let on_raw = raw(UserSettingsPatch::with_show_active_now(&off_raw, true)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!(UserSettingsPatch::show_active_now(&on_raw));
    }

    #[test]
    fn preference_fields_preserves_unknown_proto2_groups_and_rejects_malformed() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded: String| serde_json::json!({ "synced_preferences": encoded });

        // Top-level unknown group (field 99) + nested unknown group (field 7) inside PrivacyPreferences.
        let mut inner_group = Vec::new();
        push_varint(&mut inner_group, (7 << 3) | 3);
        push_varint(&mut inner_group, 1 << 3);
        push_varint(&mut inner_group, 42);
        push_varint(&mut inner_group, (7 << 3) | 4);

        let mut privacy = inner_group.clone();
        push_varint(&mut privacy, SHOW_ACTIVE_NOW << 3);
        push_varint(&mut privacy, 0); // false

        let mut outer = Vec::new();
        push_varint(&mut outer, (99 << 3) | 3);
        push_message(&mut outer, 1, b"grp");
        push_varint(&mut outer, (99 << 3) | 4);
        let top_group = outer.clone();
        push_message(&mut outer, PRIVACY, &privacy);

        let base = raw(STANDARD.encode(&outer));
        assert!(!UserSettingsPatch::show_active_now(&base));

        let toggled = raw(UserSettingsPatch::with_show_active_now(&base, true)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!(UserSettingsPatch::show_active_now(&toggled));
        let snap = preference_snapshot(&toggled).unwrap();
        assert!(snap.starts_with(&top_group));
        let priv_after = nested_preference(&snap, PRIVACY).unwrap();
        assert!(priv_after.starts_with(&inner_group));

        // Stray end group (wire 4).
        let mut stray = Vec::new();
        push_varint(&mut stray, (7 << 3) | 4);
        assert!(preference_fields(&stray).is_none());

        // Mismatched end group.
        let mut mismatch = Vec::new();
        push_varint(&mut mismatch, (7 << 3) | 3);
        push_varint(&mut mismatch, (8 << 3) | 4);
        assert!(preference_fields(&mismatch).is_none());

        // Unclosed start group.
        let mut unclosed = Vec::new();
        push_varint(&mut unclosed, (7 << 3) | 3);
        push_varint(&mut unclosed, 1 << 3);
        push_varint(&mut unclosed, 1);
        assert!(preference_fields(&unclosed).is_none());

        // Excessive nesting depth (> MAX_PROTO_GROUP_DEPTH).
        let mut deep = Vec::new();
        for _ in 0..=MAX_PROTO_GROUP_DEPTH {
            push_varint(&mut deep, (7 << 3) | 3);
        }
        for _ in 0..=MAX_PROTO_GROUP_DEPTH {
            push_varint(&mut deep, (7 << 3) | 4);
        }
        assert!(preference_fields(&deep).is_none());

        // `with_spellcheck` preserves unknown wire-type-3 groups even on field numbers 1..=5.
        let mut spell_grp = Vec::new();
        push_varint(&mut spell_grp, (2 << 3) | 3);
        push_varint(&mut spell_grp, 1 << 3);
        push_varint(&mut spell_grp, 99);
        push_varint(&mut spell_grp, (2 << 3) | 4);
        let spell_unknown = spell_grp.clone();
        push_varint(&mut spell_grp, 1 << 3);
        push_varint(&mut spell_grp, 1);
        let mut spell_outer = Vec::new();
        push_message(&mut spell_outer, SPELLCHECK, &spell_grp);
        let spell_raw = raw(STANDARD.encode(&spell_outer));
        let spell_updated = raw(UserSettingsPatch::with_spellcheck(&spell_raw, |p| p.enabled = false)
            .unwrap()
            .synced_preferences
            .unwrap());
        let spell_after = nested_preference(&preference_snapshot(&spell_updated).unwrap(), SPELLCHECK).unwrap();
        assert!(spell_after.starts_with(&spell_unknown));
    }

    #[test]
    fn saturation_announce_and_skip_p2p_round_trip_and_preserve_siblings() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded: String| serde_json::json!({ "synced_preferences": encoded });

        assert!((UserSettingsPatch::saturation_factor(&serde_json::json!({})) - 1.0).abs() < f64::EPSILON);
        assert!(UserSettingsPatch::with_saturation_factor(&serde_json::json!({}), f64::NAN).is_none());
        assert!(UserSettingsPatch::with_saturation_factor(&serde_json::json!({}), f64::INFINITY).is_none());
        assert!(!UserSettingsPatch::screen_reader_announce_new_messages(&serde_json::json!({})));
        assert!(!UserSettingsPatch::skip_p2p_join_confirm(&serde_json::json!({})));

        let sat = raw(UserSettingsPatch::with_saturation_factor(&serde_json::json!({}), 0.42)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!((UserSettingsPatch::saturation_factor(&sat) - 0.42).abs() < f64::EPSILON);
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&sat));
        let clamped_low = raw(UserSettingsPatch::with_saturation_factor(&sat, -1.0).unwrap().synced_preferences.unwrap());
        assert!((UserSettingsPatch::saturation_factor(&clamped_low) - 0.0).abs() < f64::EPSILON);
        let clamped_hi = raw(UserSettingsPatch::with_saturation_factor(&sat, 2.5).unwrap().synced_preferences.unwrap());
        assert!((UserSettingsPatch::saturation_factor(&clamped_hi) - 1.0).abs() < f64::EPSILON);

        let ann = raw(UserSettingsPatch::with_screen_reader_announce_new_messages(&sat, true)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!(UserSettingsPatch::screen_reader_announce_new_messages(&ann));
        assert!((UserSettingsPatch::saturation_factor(&ann) - 0.42).abs() < f64::EPSILON);

        // Preserve sibling fields (1 & 2) inside `VoicePromptsState` (group 109).
        let mut vp = Vec::new();
        push_varint(&mut vp, 1 << 3);
        push_varint(&mut vp, 1);
        push_varint(&mut vp, 2 << 3);
        push_varint(&mut vp, 1);
        let mut outer = Vec::new();
        push_message(&mut outer, VOICE_PROMPTS, &vp);
        let vp_base = raw(STANDARD.encode(&outer));
        let vp_next = raw(UserSettingsPatch::with_skip_p2p_join_confirm(&vp_base, true)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!(UserSettingsPatch::skip_p2p_join_confirm(&vp_next));
        let vp_after = nested_preference(&preference_snapshot(&vp_next).unwrap(), VOICE_PROMPTS).unwrap();
        assert!(vp_after.starts_with(&[0x08, 0x01, 0x10, 0x01]));
    }

    fn favorite_entry(channel: &str, guild: &str, parent: Option<&str>, position: u64, nickname: Option<&str>, unknown: bool) -> Vec<u8> {
        let mut entry = Vec::new();
        push_message(&mut entry, 1, channel.as_bytes());
        push_message(&mut entry, 2, guild.as_bytes());
        if let Some(parent) = parent {
            push_message(&mut entry, 3, parent.as_bytes());
        }
        push_varint(&mut entry, 4 << 3);
        push_varint(&mut entry, position);
        if let Some(nickname) = nickname {
            push_message(&mut entry, 5, nickname.as_bytes());
        }
        if unknown {
            push_message(&mut entry, 9, b"future");
        }
        entry
    }

    #[test]
    fn favorites_toggle_keeps_parent_nickname_categories_and_unknown_fields() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |patch: UserSettingsPatch| serde_json::json!({"synced_preferences": patch.synced_preferences.unwrap()});
        let mut group = Vec::new();
        push_message(&mut group, FAVORITE_CHANNEL, &favorite_entry("10", "1", Some("c1"), 0, Some("General"), true));
        push_message(&mut group, FAVORITE_CHANNEL, &favorite_entry("20", "1", None, 1, None, false));
        push_message(&mut group, FAVORITE_CHANNEL, &favorite_entry("30", "2", Some("c1"), 2, Some("Chat"), false));
        let mut category = Vec::new();
        push_message(&mut category, 1, b"c1");
        push_message(&mut category, 2, "Best".as_bytes());
        push_varint(&mut category, 3 << 3);
        push_varint(&mut category, 0);
        push_message(&mut group, FAVORITE_CATEGORY, &category);
        push_message(&mut group, FAVORITE_COLLAPSED, b"c1");
        push_varint(&mut group, FAVORITES_HIDE_MUTED << 3);
        push_varint(&mut group, 1);
        push_message(&mut group, 15, b"unknown-group-field");
        let mut input = Vec::new();
        push_message(&mut input, ACCESSIBILITY, &[0x28, 0x01]);
        push_message(&mut input, FAVORITES, &group);
        let base = serde_json::json!({"synced_preferences": STANDARD.encode(&input)});

        let list = UserSettingsPatch::favorites_list(&base);
        assert_eq!(list.channels.len(), 3);
        assert_eq!(list.channels[0].nickname.as_deref(), Some("General"));
        assert_eq!(list.channels[0].parent_id.as_deref(), Some("c1"));
        assert_eq!(list.channels[1].parent_id, None);
        assert_eq!((list.categories[0].id.as_str(), list.categories[0].name.as_str()), ("c1", "Best"));
        assert_eq!(list.collapsed_category_ids, ["c1"]);
        assert!(list.hide_muted_channels);

        // Adding keeps every existing entry byte for byte and appends at position = count.
        let added = raw(UserSettingsPatch::toggle_channel_favorite(&base, "40", "2").unwrap());
        let list = UserSettingsPatch::favorites_list(&added);
        assert_eq!(list.channels.len(), 4);
        assert_eq!(list.channels[3].channel_id, "40");
        assert_eq!(list.channels[3].position, 3);
        let bytes = preference_snapshot(&added).unwrap();
        let group_after = nested_preference(&bytes, FAVORITES).unwrap();
        assert!(group_after.starts_with(&group[..group.len() - 21]), "existing entries are unchanged");
        assert!(group_after.windows(19).any(|w| w == b"unknown-group-field"));
        assert!(nested_preference(&bytes, ACCESSIBILITY).unwrap().starts_with(&[0x28, 0x01]));

        // Removing a middle entry renumbers the rest and keeps parent/nickname/unknown fields.
        let removed = raw(UserSettingsPatch::toggle_channel_favorite(&added, "20", "1").unwrap());
        let list = UserSettingsPatch::favorites_list(&removed);
        let ids: Vec<_> = list.channels.iter().map(|c| (c.channel_id.as_str(), c.position)).collect();
        assert_eq!(ids, [("10", 0), ("30", 1), ("40", 2)]);
        assert_eq!(list.channels[0].nickname.as_deref(), Some("General"));
        assert_eq!(list.channels[1].parent_id.as_deref(), Some("c1"));
        assert_eq!(list.categories.len(), 1);
        assert_eq!(list.collapsed_category_ids, ["c1"]);
        assert!(list.hide_muted_channels);
        let bytes = preference_snapshot(&removed).unwrap();
        let group_after = nested_preference(&bytes, FAVORITES).unwrap();
        assert!(group_after.windows(6).any(|w| w == b"future"));
        assert!(group_after.windows(19).any(|w| w == b"unknown-group-field"));

        // A later add does not collide with an existing position.
        let again = raw(UserSettingsPatch::toggle_channel_favorite(&removed, "50", "1").unwrap());
        let positions: Vec<_> = UserSettingsPatch::favorites_list(&again).channels.iter().map(|c| c.position).collect();
        assert_eq!(positions, [0, 1, 2, 3]);

        // hide_muted toggles without losing channels.
        let shown = raw(UserSettingsPatch::with_favorites_hide_muted(&again, false).unwrap());
        let list = UserSettingsPatch::favorites_list(&shown);
        assert!(!list.hide_muted_channels);
        assert_eq!(list.channels.len(), 4);
        assert_eq!(list.channels[0].nickname.as_deref(), Some("General"));
        assert_eq!(UserSettingsPatch::favorites_list(&serde_json::json!({})), FavoritesList::default());
    }

    #[test]
    fn favorites_mutations_preserve_unknown_fields_and_maintain_invariants() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |patch: UserSettingsPatch| serde_json::json!({"synced_preferences": patch.synced_preferences.unwrap()});
        let mut group = Vec::new();
        push_message(&mut group, FAVORITE_CHANNEL, &favorite_entry("10", "1", None, 0, None, true));
        push_message(&mut group, FAVORITE_CHANNEL, &favorite_entry("20", "1", None, 1, Some("Old"), false));
        push_message(&mut group, 15, b"unknown-group-field");
        let mut input = Vec::new();
        push_message(&mut input, FAVORITES, &group);
        let base = serde_json::json!({"synced_preferences": STANDARD.encode(&input)});

        // Nickname set, trim, and clear.
        assert!(UserSettingsPatch::with_favorite_channel_nickname(&base, "999", Some("X")).is_none());
        let nick = raw(UserSettingsPatch::with_favorite_channel_nickname(&base, "10", Some("  Main  ")).unwrap());
        assert_eq!(UserSettingsPatch::favorites_list(&nick).channels[0].nickname.as_deref(), Some("Main"));
        let cleared = raw(UserSettingsPatch::with_favorite_channel_nickname(&nick, "10", Some("   ")).unwrap());
        assert_eq!(UserSettingsPatch::favorites_list(&cleared).channels[0].nickname, None);
        assert!(preference_snapshot(&cleared).unwrap().windows(6).any(|w| w == b"future"));

        // Category create + validation.
        assert!(UserSettingsPatch::with_favorite_category_created(&cleared, "", "Work").is_none());
        assert!(UserSettingsPatch::with_favorite_category_created(&cleared, "c1", "   ").is_none());
        let cat1 = raw(UserSettingsPatch::with_favorite_category_created(&cleared, "c1", "Work").unwrap());
        assert!(UserSettingsPatch::with_favorite_category_created(&cat1, "c1", "Dup").is_none());
        let cat2 = raw(UserSettingsPatch::with_favorite_category_created(&cat1, "c2", "Play").unwrap());
        let list = UserSettingsPatch::favorites_list(&cat2);
        assert_eq!(list.categories.iter().map(|c| (c.id.as_str(), c.position)).collect::<Vec<_>>(), [("c1", 0), ("c2", 1)]);

        // Move channel into category and back to uncategorized.
        assert!(UserSettingsPatch::with_favorite_channel_moved(&cat2, "10", Some("missing")).is_none());
        assert!(UserSettingsPatch::with_favorite_channel_moved(&cat2, "999", Some("c1")).is_none());
        let moved = raw(UserSettingsPatch::with_favorite_channel_moved(&cat2, "10", Some("c1")).unwrap());
        let list = UserSettingsPatch::favorites_list(&moved);
        let ch10 = list.channels.iter().find(|c| c.channel_id == "10").unwrap();
        assert_eq!(ch10.parent_id.as_deref(), Some("c1"));
        assert_eq!(list.channels.iter().map(|c| c.position).collect::<Vec<_>>(), [0, 1]);

        // Category rename + validation.
        assert!(UserSettingsPatch::with_favorite_category_renamed(&moved, "missing", "New").is_none());
        assert!(UserSettingsPatch::with_favorite_category_renamed(&moved, "c1", "  ").is_none());
        let renamed = raw(UserSettingsPatch::with_favorite_category_renamed(&moved, "c1", "Office").unwrap());
        assert_eq!(UserSettingsPatch::favorites_list(&renamed).categories[0].name, "Office");

        // Collapse persists and deduplicates.
        assert!(UserSettingsPatch::with_favorite_category_collapsed(&renamed, "missing", true).is_none());
        let collapsed = raw(UserSettingsPatch::with_favorite_category_collapsed(&renamed, "c1", true).unwrap());
        let collapsed = raw(UserSettingsPatch::with_favorite_category_collapsed(&collapsed, "c1", true).unwrap());
        assert_eq!(UserSettingsPatch::favorites_list(&collapsed).collapsed_category_ids, ["c1"]);

        // Category remove clears parent_id on member channels, clears collapsed id, and renumbers categories.
        assert!(UserSettingsPatch::with_favorite_category_removed(&collapsed, "missing").is_none());
        let removed = raw(UserSettingsPatch::with_favorite_category_removed(&collapsed, "c1").unwrap());
        let list = UserSettingsPatch::favorites_list(&removed);
        assert_eq!(list.categories.iter().map(|c| (c.id.as_str(), c.position)).collect::<Vec<_>>(), [("c2", 0)]);
        assert!(list.collapsed_category_ids.is_empty());
        assert!(list.channels.iter().all(|c| c.parent_id.is_none()));
        let bytes = preference_snapshot(&removed).unwrap();
        assert!(bytes.windows(19).any(|w| w == b"unknown-group-field"));
        assert!(bytes.windows(6).any(|w| w == b"future"));

        // Remove-only helper never re-adds a missing entry (safe across 409 retries).
        let after_rm = raw(UserSettingsPatch::remove_channel_favorite(&removed, "10").unwrap());
        assert!(!UserSettingsPatch::is_channel_favorite(&after_rm, "10"));
        assert!(UserSettingsPatch::remove_channel_favorite(&after_rm, "10").is_none());

        // Appending a category after sparse positions (`0, 4`) appends at `5`, and removing preserves order.
        let mut sparse_group = Vec::new();
        for (id, name, pos) in [("a", "A", 4u64), ("b", "B", 0u64), ("c", "C", 2u64)] {
            let mut cat = Vec::new();
            push_message(&mut cat, 1, id.as_bytes());
            push_message(&mut cat, 2, name.as_bytes());
            push_varint(&mut cat, 3 << 3);
            push_varint(&mut cat, pos);
            push_message(&mut sparse_group, FAVORITE_CATEGORY, &cat);
        }
        let mut sparse_outer = Vec::new();
        push_message(&mut sparse_outer, FAVORITES, &sparse_group);
        let sparse = serde_json::json!({"synced_preferences": STANDARD.encode(&sparse_outer)});
        let appended = raw(UserSettingsPatch::with_favorite_category_created(&sparse, "d", "D").unwrap());
        let d_pos = UserSettingsPatch::favorites_list(&appended).categories.into_iter().find(|c| c.id == "d").unwrap().position;
        assert_eq!(d_pos, 5);
        let deleted_mid = raw(UserSettingsPatch::with_favorite_category_removed(&appended, "c").unwrap());
        let order: Vec<_> = UserSettingsPatch::favorites_list(&deleted_mid)
            .categories
            .into_iter()
            .map(|c| (c.id, c.position))
            .collect();
        assert_eq!(order, [("b".to_owned(), 0), ("a".to_owned(), 1), ("d".to_owned(), 2)]);

        // Idempotent add-only helper: adds uncategorized or in category, rejects duplicates and missing categories.
        assert!(UserSettingsPatch::with_channel_added_to_favorites(&deleted_mid, "", "1", None).is_none());
        assert!(UserSettingsPatch::with_channel_added_to_favorites(&deleted_mid, "50", "", None).is_none());
        assert!(UserSettingsPatch::with_channel_added_to_favorites(&deleted_mid, "50", "1", Some("missing")).is_none());
        let added_cat = raw(UserSettingsPatch::with_channel_added_to_favorites(&deleted_mid, "50", "1", Some("b")).unwrap());
        let ch50 = UserSettingsPatch::favorites_list(&added_cat).channels.into_iter().find(|c| c.channel_id == "50").unwrap();
        assert_eq!(ch50.parent_id.as_deref(), Some("b"));
        assert_eq!(ch50.position, 0);
        assert!(UserSettingsPatch::with_channel_added_to_favorites(&added_cat, "50", "1", None).is_none());
        let added_root = raw(UserSettingsPatch::with_channel_added_to_favorites(&added_cat, "60", "2", None).unwrap());
        let ch60 = UserSettingsPatch::favorites_list(&added_root).channels.into_iter().find(|c| c.channel_id == "60").unwrap();
        assert_eq!(ch60.parent_id, None);
        assert_eq!(ch60.position, 1);

        // Sparse channel positions (`4`) -> next is `5`, and `i32::MAX` clamps safely.
        let mut max_entry = Vec::new();
        push_message(&mut max_entry, 1, b"70");
        push_message(&mut max_entry, 2, b"1");
        push_varint(&mut max_entry, 4 << 3);
        push_varint(&mut max_entry, i32::MAX as u64);
        let mut max_group = Vec::new();
        push_message(&mut max_group, FAVORITE_CHANNEL, &max_entry);
        let mut max_outer = Vec::new();
        push_message(&mut max_outer, FAVORITES, &max_group);
        let max_raw = serde_json::json!({"synced_preferences": STANDARD.encode(&max_outer)});
        let after_max = raw(UserSettingsPatch::with_channel_added_to_favorites(&max_raw, "71", "1", None).unwrap());
        let ch71 = UserSettingsPatch::favorites_list(&after_max).channels.into_iter().find(|c| c.channel_id == "71").unwrap();
        assert_eq!(ch71.position, i32::MAX);
    }

    #[test]
    fn sanitize_urls_round_trips_preserving_other_top_level_fields() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded| serde_json::json!({"synced_preferences": encoded});
        assert!(!UserSettingsPatch::sanitize_urls(&serde_json::json!({})));
        let mut input = Vec::new();
        push_message(&mut input, ACCESSIBILITY, &[0x28, 0x01]);
        push_varint(&mut input, 7 << 3);
        push_varint(&mut input, 9);
        let base = raw(STANDARD.encode(&input));
        let enabled = UserSettingsPatch::with_sanitize_urls(&base, true).unwrap();
        assert!(enabled.synced_preferences_base_hash.is_some());
        let enabled_raw = raw(enabled.synced_preferences.unwrap());
        assert!(UserSettingsPatch::sanitize_urls(&enabled_raw));
        assert!(UserSettingsPatch::scroll_on_send(&enabled_raw));
        let bytes = preference_snapshot(&enabled_raw).unwrap();
        assert!(bytes.windows(2).any(|w| w == [7 << 3, 0x09]), "unknown top-level field kept");
        let disabled = UserSettingsPatch::with_sanitize_urls(&enabled_raw, false).unwrap();
        let disabled_raw = raw(disabled.synced_preferences.unwrap());
        assert!(!UserSettingsPatch::sanitize_urls(&disabled_raw));
        assert!(UserSettingsPatch::scroll_on_send(&disabled_raw));
        assert_eq!(preference_snapshot(&disabled_raw).unwrap(), input);
    }

    #[test]
    fn favorite_gifs_bundle_persists_flag_and_entries_without_clobbering() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded| serde_json::json!({ "synced_preferences": encoded });
        let mut group = Vec::new();
        push_varint(&mut group, FAVORITE_GIF_SEEN_FIRST_TIME_PROMPT << 3);
        push_varint(&mut group, 1);
        push_message(&mut group, 9, b"future-group-field");
        let mut input = Vec::new();
        push_message(&mut input, ACCESSIBILITY, &[0x28, 0x01]);
        push_message(&mut input, FAVORITE_GIFS, &group);
        push_message(&mut input, 90, b"future-top-level");
        let base = raw(STANDARD.encode(&input));
        assert!(!UserSettingsPatch::favorite_gifs_save_as_saved_media(&base));
        let initial = UserSettingsPatch::favorite_gifs(&base);
        assert!(initial.entries.is_empty());
        assert!(initial.seen_first_time_prompt);

        let enabled = UserSettingsPatch::with_favorite_gifs_save_as_saved_media(&base, true).unwrap();
        let enabled_raw = raw(enabled.synced_preferences.unwrap());
        assert!(UserSettingsPatch::favorite_gifs_save_as_saved_media(&enabled_raw));
        assert!(UserSettingsPatch::favorite_gifs(&enabled_raw).seen_first_time_prompt);
        assert!(UserSettingsPatch::scroll_on_send(&enabled_raw));
        let bytes = preference_snapshot(&enabled_raw).unwrap();
        assert!(preference_fields(&bytes).unwrap().iter().any(|f| f.number == 90));
        let group_bytes = nested_preference(&bytes, FAVORITE_GIFS).unwrap();
        assert!(preference_fields(&group_bytes).unwrap().iter().any(|f| f.number == 9));

        let first = FavoriteGifEntry {
            url: "https://media.example.test/cat.gif".to_owned(),
            proxy_url: "https://media.example.test/cat_proxy.gif".to_owned(),
            width: 200,
            height: 120,
            media: BTreeMap::from([(
                "mp4".to_owned(),
                FavoriteGifMediaFormat {
                    src: "https://media.example.test/cat.mp4".to_owned(),
                    proxy_src: "https://media.example.test/cat_proxy.mp4".to_owned(),
                    width: 640,
                    height: 360,
                },
            )]),
            content_type: "video/mp4".to_owned(),
            placeholder: Some("thumbhash".to_owned()),
        };
        let second = FavoriteGifEntry {
            url: "https://media.example.test/dog.gif".to_owned(),
            proxy_url: String::new(),
            width: 100,
            height: 80,
            ..Default::default()
        };
        let added_one = UserSettingsPatch::with_favorite_gif_added(&enabled_raw, &first).unwrap();
        let added_one_raw = raw(added_one.synced_preferences.unwrap());
        assert!(UserSettingsPatch::has_favorite_gif(&added_one_raw, &first.url));
        assert!(UserSettingsPatch::favorite_gifs_save_as_saved_media(&added_one_raw));
        let parsed = UserSettingsPatch::favorite_gifs(&added_one_raw);
        assert_eq!(parsed.entries, vec![first.clone()]);
        assert!(parsed.seen_first_time_prompt);
        assert!(UserSettingsPatch::with_favorite_gif_added(&added_one_raw, &first).is_none());

        let added_two = UserSettingsPatch::with_favorite_gif_added(&added_one_raw, &second).unwrap();
        let added_two_raw = raw(added_two.synced_preferences.unwrap());
        let parsed = UserSettingsPatch::favorite_gifs(&added_two_raw);
        assert_eq!(parsed.entries, vec![first.clone(), second.clone()]);
        assert!(UserSettingsPatch::favorite_gifs_save_as_saved_media(&added_two_raw));

        let removed = UserSettingsPatch::with_favorite_gif_removed(&added_two_raw, &first.url).unwrap();
        let removed_raw = raw(removed.synced_preferences.unwrap());
        assert_eq!(UserSettingsPatch::favorite_gifs(&removed_raw).entries, vec![second]);
        assert!(UserSettingsPatch::with_favorite_gif_removed(&removed_raw, &first.url).is_none());

        let disabled = UserSettingsPatch::with_favorite_gifs_save_as_saved_media(&removed_raw, false).unwrap();
        let disabled_raw = raw(disabled.synced_preferences.unwrap());
        assert!(!UserSettingsPatch::favorite_gifs_save_as_saved_media(&disabled_raw));
        assert_eq!(UserSettingsPatch::favorite_gifs(&disabled_raw).entries.len(), 1);
        assert!(UserSettingsPatch::with_favorite_gifs_save_as_saved_media(&raw(STANDARD.encode([0x0a, 0x04, 0x01])), true).is_none());
    }

    #[test]
    fn synced_preferences_round_trip_spellcheck_and_favorite_emoji() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |patch: UserSettingsPatch| serde_json::json!({"synced_preferences": patch.synced_preferences.unwrap()});
        let empty = serde_json::json!({});
        assert_eq!(UserSettingsPatch::spellcheck(&empty), SpellcheckPrefs::default());
        let s1 = raw(UserSettingsPatch::with_spellcheck(&empty, |p| {
            p.enabled = false;
            p.engine = "hunspell".to_owned();
            p.auto_detect = false;
            p.languages = vec!["en-US".to_owned(), "ko".to_owned()];
            p.personal_dictionary = vec![" fluxer ".to_owned(), "fluxer".to_owned(), String::new(), "Orca".to_owned()];
        }).unwrap());
        let read = UserSettingsPatch::spellcheck(&s1);
        assert!(!read.enabled && !read.auto_detect);
        assert_eq!(read.engine, "hunspell");
        assert_eq!(read.languages, ["en-US", "ko"]);
        assert_eq!(read.personal_dictionary, ["fluxer", "Orca"]);
        let s2 = raw(UserSettingsPatch::with_spellcheck(&s1, |p| p.personal_dictionary.retain(|w| w != "fluxer")).unwrap());
        assert_eq!(UserSettingsPatch::spellcheck(&s2).personal_dictionary, ["Orca"]);
        assert_eq!(UserSettingsPatch::spellcheck(&s2).engine, "hunspell");

        // Unrelated groups survive and the emoji picker group keeps its other fields.
        let mut input = Vec::new();
        push_message(&mut input, ACCESSIBILITY, &[0x28, 0x01]);
        let mut picker = Vec::new();
        push_message(&mut picker, 3, b"collapsed");
        push_message(&mut input, EMOJI_PICKER, &picker);
        let base = serde_json::json!({"synced_preferences": STANDARD.encode(&input)});
        assert!(UserSettingsPatch::favorite_emoji_ids(&base).is_empty());
        let f1 = raw(UserSettingsPatch::toggle_emoji_favorite(&base, "custom:1:2").unwrap());
        let f2 = raw(UserSettingsPatch::toggle_emoji_favorite(&f1, "unicode:smile").unwrap());
        assert_eq!(UserSettingsPatch::favorite_emoji_ids(&f2), ["custom:1:2", "unicode:smile"]);
        assert!(UserSettingsPatch::is_emoji_favorite(&f2, "unicode:smile"));
        let bytes = preference_snapshot(&f2).unwrap();
        assert!(nested_preference(&bytes, ACCESSIBILITY).unwrap().starts_with(&[0x28, 0x01]));
        assert!(nested_preference(&bytes, EMOJI_PICKER).unwrap().windows(9).any(|w| w == b"collapsed"));
        let f3 = raw(UserSettingsPatch::toggle_emoji_favorite(&f2, "custom:1:2").unwrap());
        assert_eq!(UserSettingsPatch::favorite_emoji_ids(&f3), ["unicode:smile"]);
        assert!(UserSettingsPatch::scroll_on_send(&f3));
    }

    #[test]
    fn synced_preferences_round_trip_channel_and_accessibility_settings() {
        let raw = |patch: UserSettingsPatch| serde_json::json!({"synced_preferences": patch.synced_preferences.unwrap()});
        let empty = serde_json::json!({});
        assert_eq!(UserSettingsPatch::channel_typing_indicator_mode(&empty), ChannelTypingIndicatorMode::Avatars);
        assert!(!UserSettingsPatch::show_faded_unread_on_muted_channels(&empty));
        assert!(!UserSettingsPatch::inline_dms_collapsed(&empty));
        assert_eq!(UserSettingsPatch::dm_message_preview_mode(&empty), DmMessagePreviewMode::None);
        assert!(!UserSettingsPatch::always_underline_links(&empty));
        assert!(UserSettingsPatch::dim_strikethrough_text(&empty));

        let s1 = raw(UserSettingsPatch::with_channel_typing_indicator_mode(&empty, ChannelTypingIndicatorMode::IndicatorOnly).unwrap());
        let s2 = raw(UserSettingsPatch::with_show_faded_unread_on_muted_channels(&s1, true).unwrap());
        let s3 = raw(UserSettingsPatch::with_inline_dms_collapsed(&s2, true).unwrap());
        let s4 = raw(UserSettingsPatch::with_dm_message_preview_mode(&s3, DmMessagePreviewMode::UnreadOnly).unwrap());
        let s5 = raw(UserSettingsPatch::with_always_underline_links(&s4, true).unwrap());
        let s6 = raw(UserSettingsPatch::with_dim_strikethrough_text(&s5, false).unwrap());

        assert_eq!(UserSettingsPatch::channel_typing_indicator_mode(&s6), ChannelTypingIndicatorMode::IndicatorOnly);
        assert!(UserSettingsPatch::show_faded_unread_on_muted_channels(&s6));
        assert!(UserSettingsPatch::inline_dms_collapsed(&s6));
        assert_eq!(UserSettingsPatch::dm_message_preview_mode(&s6), DmMessagePreviewMode::UnreadOnly);
        assert!(UserSettingsPatch::always_underline_links(&s6));
        assert!(!UserSettingsPatch::dim_strikethrough_text(&s6));
        assert!(UserSettingsPatch::scroll_on_send(&s6));
    }

    #[test]
    fn synced_preferences_round_trip_keyboard_and_display_flags() {
        let raw = |patch: UserSettingsPatch| serde_json::json!({"synced_preferences": patch.synced_preferences.unwrap()});
        let empty = serde_json::json!({});
        assert!(!UserSettingsPatch::enable_text_selection(&empty));
        assert!(UserSettingsPatch::show_textarea_focus_ring(&empty));
        assert!(!UserSettingsPatch::hide_keyboard_hints(&empty));
        assert!(!UserSettingsPatch::escape_exits_keyboard_mode(&empty));
        assert!(!UserSettingsPatch::show_context_menu_shortcuts(&empty));
        assert!(!UserSettingsPatch::stay_interactive_when_unfocused(&empty));
        let s1 = raw(UserSettingsPatch::with_show_textarea_focus_ring(&empty, false).unwrap());
        let s2 = raw(UserSettingsPatch::with_escape_exits_keyboard_mode(&s1, true).unwrap());
        let s3 = raw(UserSettingsPatch::with_hide_keyboard_hints(&s2, true).unwrap());
        let s4 = raw(UserSettingsPatch::with_enable_text_selection(&s3, true).unwrap());
        let s5 = raw(UserSettingsPatch::with_show_context_menu_shortcuts(&s4, true).unwrap());
        let s6 = raw(UserSettingsPatch::with_stay_interactive_when_unfocused(&s5, true).unwrap());
        assert!(!UserSettingsPatch::show_textarea_focus_ring(&s6));
        assert!(UserSettingsPatch::escape_exits_keyboard_mode(&s6));
        assert!(UserSettingsPatch::hide_keyboard_hints(&s6));
        assert!(UserSettingsPatch::enable_text_selection(&s6));
        assert!(UserSettingsPatch::show_context_menu_shortcuts(&s6));
        assert!(UserSettingsPatch::stay_interactive_when_unfocused(&s6));
        // Unrelated defaults survive the rewrites.
        assert!(UserSettingsPatch::scroll_on_send(&s6));
        assert!(UserSettingsPatch::dim_strikethrough_text(&s6));
    }

    #[test]
    fn synced_preferences_round_trip_voice_join_settings() {
        let raw = |patch: UserSettingsPatch| serde_json::json!({"synced_preferences": patch.synced_preferences.unwrap()});
        let empty = serde_json::json!({});
        assert!(!UserSettingsPatch::voice_channel_join_requires_double_click(&empty));
        assert!(!UserSettingsPatch::confirm_before_joining_voice_channels(&empty));
        let s1 = raw(UserSettingsPatch::with_voice_channel_join_requires_double_click(&empty, true).unwrap());
        let s2 = raw(UserSettingsPatch::with_confirm_before_joining_voice_channels(&s1, true).unwrap());
        assert!(UserSettingsPatch::voice_channel_join_requires_double_click(&s2));
        assert!(UserSettingsPatch::confirm_before_joining_voice_channels(&s2));
        let s3 = raw(UserSettingsPatch::with_voice_channel_join_requires_double_click(&s2, false).unwrap());
        assert!(!UserSettingsPatch::voice_channel_join_requires_double_click(&s3));
        assert!(UserSettingsPatch::confirm_before_joining_voice_channels(&s3));
    }

    #[test]
    fn synced_preferences_round_trip_auto_send_klipy_gifs_proto3_canonical() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |patch: UserSettingsPatch| serde_json::json!({"synced_preferences": patch.synced_preferences.unwrap()});
        let empty = serde_json::json!({});

        // Fresh/unset snapshot defaults to true.
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&empty));

        // Unrelated group only (no accessibility submessage) still defaults to true.
        let sidebar_only = raw(UserSettingsPatch::with_inline_dms_collapsed(&empty, true).unwrap());
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&sidebar_only));

        // Writing another accessibility pref first preserves default auto_send_klipy_gifs = true.
        let other_a11y = raw(UserSettingsPatch::with_scroll_on_send(&empty, false).unwrap());
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&other_a11y));
        assert!(!UserSettingsPatch::scroll_on_send(&other_a11y));

        // Turning OFF from empty produces canonical proto3 accessibility submessage (`0x0a 0x00`, field 20 omitted)
        // which decodes as false even after server canonical re-encoding.
        let off_patch = UserSettingsPatch::with_auto_send_klipy_gifs(&empty, false).unwrap();
        assert_eq!(
            off_patch.synced_preferences_base_hash.as_deref(),
            Some(format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&[])).as_str())
        );
        let off_bytes = STANDARD.decode(off_patch.synced_preferences.as_deref().unwrap()).unwrap();
        assert_eq!(off_bytes, vec![0x0a, 0x00]);
        let off_raw = raw(off_patch);
        assert!(!UserSettingsPatch::auto_send_klipy_gifs(&off_raw));

        // Turning back ON writes field 20 = 1 and restores true.
        let on_raw = raw(UserSettingsPatch::with_auto_send_klipy_gifs(&off_raw, true).unwrap());
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&on_raw));

        // Round-trip alongside another accessibility setting preserves both.
        let both_off = raw(UserSettingsPatch::with_auto_send_klipy_gifs(&other_a11y, false).unwrap());
        assert!(!UserSettingsPatch::auto_send_klipy_gifs(&both_off));
        assert!(!UserSettingsPatch::scroll_on_send(&both_off));
        let restored = raw(UserSettingsPatch::with_auto_send_klipy_gifs(&both_off, true).unwrap());
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&restored));
        assert!(!UserSettingsPatch::scroll_on_send(&restored));

        // Corrupted snapshots (including split malformed repeated submessages that would falsely
        // merge into field 20 = 1 if concatenated before validation) are rejected on write and
        // fall back safely to default true on read.
        let bad = serde_json::json!({"synced_preferences": STANDARD.encode([0x0a, 0x05, 0x01])});
        assert!(UserSettingsPatch::with_auto_send_klipy_gifs(&bad, false).is_none());
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&bad));
        let split_bad = serde_json::json!({"synced_preferences": STANDARD.encode([0x0a, 0x01, 0xa0, 0x0a, 0x02, 0x01, 0x01])});
        assert!(UserSettingsPatch::with_auto_send_klipy_gifs(&split_bad, false).is_none());
        assert!(UserSettingsPatch::with_auto_send_klipy_gifs(&split_bad, true).is_none());
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&split_bad));
    }

    #[test]
    fn channel_override_serializes_unread_badges_without_flags() {
        let mut channel = ChannelOverride {
            collapsed: Some(false),
            muted: Some(true),
            message_notifications: Some(3),
            ..Default::default()
        };
        let base = serde_json::json!({"collapsed": false, "muted": true, "message_notifications": 3});
        assert_eq!(to_body(&channel).unwrap(), base);
        for (badges, expected) in [(None, Value::Null), (Some(0), Value::from(0))] {
            channel.unread_badges = Some(badges);
            let mut body = base.clone();
            body["unread_badges"] = expected;
            assert_eq!(to_body(&channel).unwrap(), body);
        }
    }

    #[test]
    fn user_settings_patch_serializes_media_preferences_and_preserves_false() {
        let mut patch = UserSettingsPatch {
            animate_emoji: Some(false),
            gif_auto_play: Some(false),
            animate_stickers: Some(2),
            inline_attachment_media: Some(false),
            ..Default::default()
        };
        assert!(validate_user_settings_patch(&patch).is_ok());
        assert_eq!(
            to_body(&patch).unwrap(),
            serde_json::json!({
                "animate_emoji": false,
                "gif_auto_play": false,
                "animate_stickers": 2,
                "inline_attachment_media": false,
            })
        );
        patch.animate_stickers = Some(3);
        assert!(matches!(validate_user_settings_patch(&patch), Err(RestError::InvalidArgument("animate_stickers"))));
    }

    #[test]
    fn user_settings_patch_serializes_and_validates_trusted_domains() {
        let patch = UserSettingsPatch {
            message_display_compact: Some(true),
            trusted_domains: Some(vec!["example.org".to_owned(), "*.fluxer.app".to_owned()]),
            ..Default::default()
        };
        assert!(validate_user_settings_patch(&patch).is_ok());
        let body = to_body(&patch).expect("serialize");
        assert_eq!(
            body,
            serde_json::json!({ "message_display_compact": true, "trusted_domains": ["example.org", "*.fluxer.app"] })
        );

        let empty_entry = UserSettingsPatch {
            trusted_domains: Some(vec!["".to_owned()]),
            ..Default::default()
        };
        assert!(matches!(validate_user_settings_patch(&empty_entry), Err(RestError::InvalidArgument("trusted_domains"))));

        let too_long = UserSettingsPatch {
            trusted_domains: Some(vec!["a".repeat(254)]),
            ..Default::default()
        };
        assert!(matches!(validate_user_settings_patch(&too_long), Err(RestError::InvalidArgument("trusted_domains"))));

        let control_char = UserSettingsPatch {
            trusted_domains: Some(vec!["bad\ndomain".to_owned()]),
            ..Default::default()
        };
        assert!(matches!(validate_user_settings_patch(&control_char), Err(RestError::InvalidArgument("trusted_domains"))));

        let too_many = UserSettingsPatch {
            trusted_domains: Some(vec!["a.org".to_owned(); 1001]),
            ..Default::default()
        };
        assert!(matches!(validate_user_settings_patch(&too_many), Err(RestError::InvalidArgument("trusted_domains"))));
    }

    #[test]
    fn user_settings_patch_serializes_default_hide_muted_channels() {
        let omitted = UserSettingsPatch::default();
        assert_eq!(to_body(&omitted).unwrap(), serde_json::json!({}));

        for value in [true, false] {
            let patch = UserSettingsPatch {
                default_hide_muted_channels: Some(value),
                ..Default::default()
            };
            assert!(validate_user_settings_patch(&patch).is_ok());
            assert_eq!(
                to_body(&patch).unwrap(),
                serde_json::json!({ "default_hide_muted_channels": value })
            );
        }
    }

    #[test]
    fn convert_emoticons_roundtrips_and_preserves_unknown_fields() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded| serde_json::json!({ "synced_preferences": encoded });

        assert!(!UserSettingsPatch::convert_emoticons(&serde_json::json!({})));

        let mut initial = vec![0x18, 0x07]; // unrelated top-level varint field 3 = 7
        let mut chat_input = Vec::new();
        push_varint(&mut chat_input, 9 << 3); // unknown field inside ChatInputSettings
        push_varint(&mut chat_input, 42);
        push_message(&mut initial, CHAT_INPUT, &chat_input);
        let before = raw(STANDARD.encode(&initial));
        assert!(!UserSettingsPatch::convert_emoticons(&before));

        let enabled = UserSettingsPatch::with_convert_emoticons(&before, true).unwrap();
        let after_on = raw(enabled.synced_preferences.unwrap());
        assert!(UserSettingsPatch::convert_emoticons(&after_on));
        let bytes_on = preference_snapshot(&after_on).unwrap();
        assert!(bytes_on.starts_with(&[0x18, 0x07]));
        let chat_on = nested_preference(&bytes_on, CHAT_INPUT).unwrap();
        assert!(preference_fields(&chat_on).unwrap().iter().any(|f| f.number == 9 && f.wire == 0));

        let disabled = UserSettingsPatch::with_convert_emoticons(&after_on, false).unwrap();
        let after_off = raw(disabled.synced_preferences.unwrap());
        assert!(!UserSettingsPatch::convert_emoticons(&after_off));
        let bytes_off = preference_snapshot(&after_off).unwrap();
        assert!(bytes_off.starts_with(&[0x18, 0x07]));
        let chat_off = nested_preference(&bytes_off, CHAT_INPUT).unwrap();
        assert!(preference_fields(&chat_off).unwrap().iter().any(|f| f.number == 9 && f.wire == 0));

        // Malformed snapshot is rejected.
        assert!(UserSettingsPatch::with_convert_emoticons(&raw(STANDARD.encode([0x0a, 0x04, 0x01])), true).is_none());
    }

    #[test]
    fn confirm_before_starting_calls_and_animate_gif_picker_roundtrip() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let raw = |encoded| serde_json::json!({ "synced_preferences": encoded });

        assert!(UserSettingsPatch::confirm_before_starting_calls(&serde_json::json!({})));
        assert!(UserSettingsPatch::animate_gif_picker(&serde_json::json!({})));

        let off_calls = raw(UserSettingsPatch::with_confirm_before_starting_calls(&serde_json::json!({}), false)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!(!UserSettingsPatch::confirm_before_starting_calls(&off_calls));
        assert!(UserSettingsPatch::animate_gif_picker(&off_calls));
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&off_calls));

        let off_both = raw(UserSettingsPatch::with_animate_gif_picker(&off_calls, false)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!(!UserSettingsPatch::confirm_before_starting_calls(&off_both));
        assert!(!UserSettingsPatch::animate_gif_picker(&off_both));
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&off_both));

        let on_both = raw(UserSettingsPatch::with_confirm_before_starting_calls(&off_both, true)
            .unwrap()
            .synced_preferences
            .unwrap());
        let on_both = raw(UserSettingsPatch::with_animate_gif_picker(&on_both, true)
            .unwrap()
            .synced_preferences
            .unwrap());
        assert!(UserSettingsPatch::confirm_before_starting_calls(&on_both));
        assert!(UserSettingsPatch::animate_gif_picker(&on_both));

        assert!(
            UserSettingsPatch::with_confirm_before_starting_calls(&raw(STANDARD.encode([0x0a, 0x04, 0x01])), false)
                .is_none()
        );
        assert!(
            UserSettingsPatch::with_animate_gif_picker(&raw(STANDARD.encode([0x0a, 0x04, 0x01])), false).is_none()
        );
    }
}
