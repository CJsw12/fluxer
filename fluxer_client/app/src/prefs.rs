//! Device-local client preferences (`prefs.json`), kept next to the session
//! store. The file holds only theme, notification/sound, autostart/tray
//! switches and the locale; it never contains account tokens.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use fluxer_client_core::state::Snowflake;
use serde::Deserialize as _;
use serde_json::{Value, json};

use crate::theme::{
    DEFAULT_FONT_SIZE, DEFAULT_UI_ZOOM, DisplayPrefs, MAX_FONT_SIZE, MAX_UI_ZOOM, MIN_FONT_SIZE, MIN_UI_ZOOM, ThemeKind,
};
use crate::trusted_domains;

pub const FILE_NAME: &str = "prefs.json";
pub const MIN_VOICE_VOLUME: u16 = 0;
pub const MAX_VOICE_VOLUME: u16 = 200;
pub const DEFAULT_VOICE_VOLUME: u16 = 100;
pub const MAX_ENTRANCE_SOUND_VOLUME: u16 = 200;
pub const DEFAULT_ENTRANCE_SOUND_VOLUME: u16 = 100;

/// Live-measured official layout resize bounds (`Logs/parity/m93_official/resize_spec.json`).
pub const SIDEBAR_WIDTH_MIN: u16 = 200;
pub const SIDEBAR_WIDTH_MAX: u16 = 480;
pub const SIDEBAR_WIDTH_DEFAULT: u16 = 320;
pub const VOICE_CALL_HEIGHT_MIN: u16 = 320;
pub const VOICE_CALL_HEIGHT_MAX: u16 = 1049;
pub const VOICE_CALL_HEIGHT_DEFAULT: u16 = 320;
pub const EMOJI_PICKER_WIDTH_MIN: u16 = 400;
pub const EMOJI_PICKER_WIDTH_MAX: u16 = 1200;
pub const EMOJI_PICKER_WIDTH_DEFAULT: u16 = 592;
pub const EMOJI_PICKER_WIDTH_STEP: u16 = 48;
pub const EMOJI_PICKER_HEIGHT_MIN: u16 = 360;
pub const EMOJI_PICKER_HEIGHT_MAX: u16 = 1040;
pub const EMOJI_PICKER_HEIGHT_DEFAULT: u16 = 690;

/// Snaps `raw` emoji picker width to official 48px grid track steps (`400 + 48 * k`), clamped within `max_w`.
pub fn snap_emoji_picker_width(raw: f32, max_w: f32) -> u16 {
    let min_w = EMOJI_PICKER_WIDTH_MIN as f32;
    let step = EMOJI_PICKER_WIDTH_STEP as f32;
    let cap = max_w.clamp(min_w, EMOJI_PICKER_WIDTH_MAX as f32);
    let max_steps = ((cap - min_w) / step).floor().max(0.0);
    let snapped_max = min_w + max_steps * step;
    let steps = ((raw - min_w) / step).round().max(0.0);
    (min_w + steps * step).clamp(min_w, snapped_max).round() as u16
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReducedMotionPref {
    #[default]
    System,
    On,
    Off,
}

impl ReducedMotionPref {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::On => "on",
            Self::Off => "off",
        }
    }

    pub fn from_str(raw: &str) -> Self {
        match raw {
            "on" => Self::On,
            "off" => Self::Off,
            _ => Self::System,
        }
    }
}

fn normalize_device_name(raw: Option<&str>) -> Option<String> {
    raw.filter(|s| !s.trim().is_empty()).map(str::to_owned)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomKeybindEntry {
    pub id: String,
    pub action: Option<String>,
    pub combo: String,
    pub enabled: bool,
}

impl CustomKeybindEntry {
    fn from_value(value: &Value, fallback_index: usize) -> Option<Self> {
        let obj = value.as_object()?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("kb-{}", fallback_index + 1));
        let action = obj
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let combo = obj
            .get("combo")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        Some(Self {
            id,
            action,
            combo,
            enabled,
        })
    }

    fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "action": self.action,
            "combo": self.combo,
            "enabled": self.enabled,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct VoiceParticipantPrefs {
    #[serde(deserialize_with = "deserialize_participant_volumes")]
    pub volumes: BTreeMap<Snowflake, u16>,
    #[serde(deserialize_with = "deserialize_participant_mutes")]
    pub local_mutes: BTreeSet<Snowflake>,
}

fn deserialize_participant_volumes<'de, D: serde::Deserializer<'de>>(input: D) -> Result<BTreeMap<Snowflake, u16>, D::Error> {
    let value = Value::deserialize(input)?;
    Ok(value.as_object().into_iter().flatten().filter_map(|(id, volume)| {
        let id = Snowflake::parse(id)?;
        let volume = volume.as_u64()?.min(u64::from(MAX_VOICE_VOLUME)) as u16;
        (volume != DEFAULT_VOICE_VOLUME).then_some((id, volume))
    }).collect())
}

fn deserialize_participant_mutes<'de, D: serde::Deserializer<'de>>(input: D) -> Result<BTreeSet<Snowflake>, D::Error> {
    let value = Value::deserialize(input)?;
    Ok(value.as_array().into_iter().flatten().filter_map(|id| Snowflake::deserialize(id).ok()).collect())
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct StreamerModePrefs {
    pub manual_enabled: bool,
    pub auto_enable: bool,
    pub hide_personal_information: bool,
    pub hide_invite_links: bool,
    pub disable_sounds: bool,
    pub disable_notifications: bool,
}

impl Default for StreamerModePrefs {
    fn default() -> Self {
        Self {
            manual_enabled: false,
            auto_enable: true,
            hide_personal_information: true,
            hide_invite_links: true,
            disable_sounds: true,
            disable_notifications: true,
        }
    }
}

impl StreamerModePrefs {
    /// Effective streamer mode state: manual switch, or auto-detection while a capture app (OBS,
    /// XSplit) runs (`StreamerModeState`: `manualEnabled || (autoEnable && autoDetectedCaptureApp)`).
    pub fn is_enabled(&self) -> bool {
        self.manual_enabled || (self.auto_enable && crate::streamer_detect::detected())
    }

    pub fn should_hide_personal_information(&self) -> bool {
        self.is_enabled() && self.hide_personal_information
    }

    pub fn should_hide_invite_links(&self) -> bool {
        self.is_enabled() && self.hide_invite_links
    }

    pub fn should_disable_sounds(&self) -> bool {
        self.is_enabled() && self.disable_sounds
    }

    pub fn should_disable_notifications(&self) -> bool {
        self.is_enabled() && self.disable_notifications
    }
}

/// Official `NicknameUtils.ts` `truncateStreamerModeName`: first grapheme/char + `…`.
pub fn mask_streamer_name(name: &str) -> String {
    let trimmed = name.trim();
    match trimmed.chars().next() {
        Some(first) => format!("{first}…"),
        None => "…".to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    pub theme: ThemeKind,
    pub notifications: bool,
    pub dismiss_desktop_notification_notice: bool,
    pub sounds: bool,
    /// Master volume of notification and voice sounds in percent (0..=200).
    pub notification_volume: u16,
    pub tts_notification_mode: crate::notify::TtsNotificationMode,
    /// Settings ids (`notify::Sound::setting_id` and the message sound ids) of sounds switched off.
    pub disabled_sounds: BTreeSet<String>,
    pub locale: String,
    pub autostart: bool,
    pub start_minimized: bool,
    pub minimize_to_tray: bool,
    pub close_to_tray: bool,
    pub remember_window_state: bool,
    pub window_state: Option<crate::window_state::SavedBounds>,
    pub show_tray_icon: bool,
    pub colored_tray_icon: bool,
    /// Dark-gray unread badge on the taskbar button instead of red (`darkTaskbarBadge`).
    pub dark_taskbar_badge: bool,
    /// Hide messages from blocked users completely instead of showing collapsed placeholders (`AdvancedSettings.hideBlockedMessages`).
    pub hide_blocked_messages: bool,
    pub keep_attachments_on_empty_edit: bool,
    /// Skip the "Mark inbox as read?" confirmation modal (`Inbox.skipMarkAllAsReadConfirmation`).
    pub skip_mark_all_as_read_confirmation: bool,
    pub streamer_mode: StreamerModePrefs,
    pub pause_own_screen_share_preview_on_unfocus: bool,
    pub disable_screen_share_pip_popout: bool,
    /// Focus layout hides the members row (`VoiceCallLayout.focusMembersVisible`, persisted).
    pub voice_focus_members_hidden: bool,
    /// Focus layout user-resized members row height in px (`VoiceCallLayout.focusMembersRowHeight`, `None` = default).
    pub voice_focus_members_row_height: Option<u16>,
    /// Composer right-side action buttons (`Accessibility.showGifButton` / `showMemesButton` / `showStickersButton` / `showEmojiButton` / `showMessageSendButton`).
    pub composer_show_gifs: bool,
    pub composer_show_media: bool,
    pub composer_show_stickers: bool,
    pub composer_show_emoji: bool,
    pub composer_show_send: bool,
    /// Floating stream PiP corner: 0 top-left, 1 top-right, 2 bottom-left, 3 bottom-right (`PiP.corner`).
    pub voice_pip_corner: u8,
    /// Floating stream PiP width in px (`PiP.width`, default 320).
    pub voice_pip_width: u32,
    pub disable_stream_previews: bool,
    /// Start uploading attachments as soon as they are added (`privacy.preuploadMessageAttachments`).
    pub preupload_attachments: bool,
    /// Send file messages one after another in the order sent (`accessibility.sequentialFileSend`).
    pub sequential_file_send: bool,
    /// Show the emoji clone shortcut in expression menus (`AdvancedSettings.expressionCloneShortcutsEnabled`, device-local, default off).
    pub expression_clone_shortcuts: bool,
    /// Screen-share codec opt-ins (`VoiceSettings.screenShareAv1OptIn` / `screenShareHevcOptIn`).
    pub screen_share_av1_opt_in: bool,
    pub screen_share_hevc_opt_in: bool,
    /// Per-device participant volume sliders in voice menus (`VoiceSettings.showConnectionVolumeControls`).
    pub show_connection_volume_controls: bool,
    /// Show prompts when new audio input/output devices are detected (inverted `NewDeviceMonitoring.suppressAlerts`).
    pub show_new_device_alerts: bool,
    /// Where the entrance sound plays: `off`, `all`, `servers` or `channels`.
    pub entrance_sound_scope: String,
    pub show_voice_connection_id: bool,
    pub tray_icon_tone: crate::tray::TrayTone,
    /// Self-hosted update feed (`latest.json`); `None` keeps the default GitHub releases feed.
    pub update_feed_url: Option<String>,
    /// Skip background automatic update checks (`DesktopTroubleshootingSettings.disableModuleUpdates`).
    pub disable_automatic_updates: bool,
    pub font_size: u8,
    pub ui_zoom: u16,
    pub compact: bool,
    /// Official `Accessibility.showUserAvatarsInCompactMode` (inverted): true hides avatars in compact mode.
    pub hide_compact_avatars: bool,
    pub trusted_domains: Vec<String>,
    pub voice_input_device: Option<String>,
    pub voice_output_device: Option<String>,
    pub voice_input_volume: u16,
    pub voice_output_volume: u16,
    pub voice_participants: VoiceParticipantPrefs,
    pub entrance_sound_volumes: BTreeMap<String, u16>,
    pub entrance_sound_mutes: BTreeSet<String>,
    /// Advanced-tab switches without a dedicated field, keyed by row id (only values that differ from the
    /// official default are stored). The Advanced rows/modals read them through `advanced_flag`.
    pub advanced_flags: BTreeMap<String, bool>,
    /// Advanced-tab combobox picks (screen share encoder path / SVC mode / content hint), keyed by row id.
    pub advanced_choices: BTreeMap<String, String>,
    pub voice_push_to_talk: bool,
    pub voice_noise_suppression: bool,
    pub voice_processing_mode: String,
    pub voice_echo_cancellation: bool,
    pub voice_noise_suppression_backend: String,
    pub voice_auto_gain_control: bool,
    pub voice_vad_auto_threshold: bool,
    pub voice_vad_threshold: u8,
    pub voice_native_audio: bool,
    pub voice_ptt_release_delay_ms: u16,
    pub camera_device: Option<String>,
    pub camera_resolution: String,
    pub mirror_camera: bool,
    pub streaming_mode: String,
    pub share_app_audio: bool,
    pub share_desktop_audio: bool,
    pub share_device_audio: bool,
    pub video_resolution: String,
    pub video_fps: u8,
    pub video_codec: String,
    pub video_bitrate_kbps: u16,
    pub video_hardware_acceleration: bool,
    pub allow_guild_dms: bool,
    pub friend_request_access: String,
    pub spoiler_display: String,
    pub inline_media_previews: bool,
    pub render_embeds: bool,
    pub render_reactions: bool,
    pub convert_emoticons: bool,
    pub unread_badge_enabled: bool,
    pub unread_badge_customization_accounts: BTreeSet<Snowflake>,
    pub category_collapse: BTreeMap<Snowflake, BTreeMap<Snowflake, bool>>,
    /// Unsent composer text per channel (`MessagingDrafts`), restored after a restart.
    pub drafts: BTreeMap<Snowflake, DraftRecord>,
    pub time_format_24h: bool,
    /// Favorites guild mute (official: server guild settings `@favorites.muted`; stored locally until the
    /// state model can key non-snowflake guild settings).
    pub favorites_muted: bool,
    pub reduced_motion: ReducedMotionPref,
    pub sidebar_width: u16,
    pub voice_call_height: u16,
    pub emoji_picker_width: u16,
    pub emoji_picker_height: u16,
    pub custom_keybinds: Vec<CustomKeybindEntry>,
    pub disable_builtin_keybinds: bool,
    pub disabled_builtin_actions: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: ThemeKind::from_env(),
            notifications: true,
            dismiss_desktop_notification_notice: false,
            sounds: true,
            notification_volume: DEFAULT_VOICE_VOLUME,
            tts_notification_mode: Default::default(),
            disabled_sounds: BTreeSet::new(),
            locale: if cfg!(test) {
                "en-US".to_owned()
            } else {
                fluxer_client_i18n::I18n::from_system().locale().to_owned()
            },
            autostart: false,
            start_minimized: false,
            minimize_to_tray: false,
            close_to_tray: true,
            remember_window_state: true,
            window_state: None,
            show_tray_icon: true,
            colored_tray_icon: false,
            dark_taskbar_badge: false,
            hide_blocked_messages: false,
            keep_attachments_on_empty_edit: false,
            skip_mark_all_as_read_confirmation: false,
            streamer_mode: StreamerModePrefs::default(),
            pause_own_screen_share_preview_on_unfocus: true,
            disable_screen_share_pip_popout: false,
            voice_focus_members_hidden: false,
            voice_focus_members_row_height: None,
            composer_show_gifs: true,
            composer_show_media: true,
            composer_show_stickers: true,
            composer_show_emoji: true,
            composer_show_send: false,
            voice_pip_corner: 3,
            voice_pip_width: 320,
            disable_stream_previews: false,
            preupload_attachments: true,
            sequential_file_send: false,
            expression_clone_shortcuts: false,
            screen_share_av1_opt_in: false,
            screen_share_hevc_opt_in: false,
            show_connection_volume_controls: false,
            show_new_device_alerts: true,
            entrance_sound_scope: "all".to_owned(),
            show_voice_connection_id: true,
            tray_icon_tone: crate::tray::TrayTone::Auto,
            update_feed_url: None,
            disable_automatic_updates: false,
            font_size: DEFAULT_FONT_SIZE,
            ui_zoom: DEFAULT_UI_ZOOM,
            compact: false,
            hide_compact_avatars: true,
            trusted_domains: Vec::new(),
            voice_input_device: None,
            voice_output_device: None,
            voice_input_volume: DEFAULT_VOICE_VOLUME,
            voice_output_volume: DEFAULT_VOICE_VOLUME,
            voice_push_to_talk: false,
            voice_noise_suppression: true,
            voice_processing_mode: "voice".to_owned(),
            voice_echo_cancellation: true,
            voice_noise_suppression_backend: "standard".to_owned(),
            voice_auto_gain_control: true,
            voice_participants: VoiceParticipantPrefs::default(),
            entrance_sound_volumes: BTreeMap::new(),
            entrance_sound_mutes: BTreeSet::new(),
            advanced_flags: BTreeMap::new(),
            advanced_choices: BTreeMap::new(),
            voice_vad_auto_threshold: true,
            voice_vad_threshold: 50,
            voice_native_audio: true,
            voice_ptt_release_delay_ms: 250,
            camera_device: None,
            camera_resolution: "720p".to_owned(),
            mirror_camera: false,
            streaming_mode: "screenshare".to_owned(),
            share_app_audio: true,
            share_desktop_audio: true,
            share_device_audio: true,
            video_resolution: "1080p".to_owned(),
            video_fps: 60,
            video_codec: "auto".to_owned(),
            video_bitrate_kbps: 0,
            video_hardware_acceleration: true,
            allow_guild_dms: true,
            friend_request_access: "everyone".to_owned(),
            spoiler_display: "on_click".to_owned(),
            inline_media_previews: true,
            render_embeds: true,
            render_reactions: true,
            convert_emoticons: false,
            unread_badge_enabled: true,
            unread_badge_customization_accounts: BTreeSet::new(),
            category_collapse: BTreeMap::new(),
            drafts: BTreeMap::new(),
            time_format_24h: false,
            favorites_muted: false,
            reduced_motion: ReducedMotionPref::System,
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            voice_call_height: VOICE_CALL_HEIGHT_DEFAULT,
            emoji_picker_width: EMOJI_PICKER_WIDTH_DEFAULT,
            emoji_picker_height: EMOJI_PICKER_HEIGHT_DEFAULT,
            custom_keybinds: Vec::new(),
            disable_builtin_keybinds: false,
            disabled_builtin_actions: Vec::new(),
        }
    }
}

impl Prefs {
    pub fn display(&self) -> DisplayPrefs {
        DisplayPrefs {
            font_size: self.font_size,
            ui_zoom: self.ui_zoom,
            compact: self.compact,
        }
        .clamped()
    }

    fn from_value(value: &Value) -> Self {
        let default = Self::default();
        let mut trusted_domains = Vec::new();
        if let Some(items) = value.get("trusted_domains").and_then(Value::as_array) {
            for item in items.iter().filter_map(Value::as_str) {
                if trusted_domains::to_comparable_host(item) == trusted_domains::TRUST_ALL_PATTERN {
                    trusted_domains.clear();
                    trusted_domains.push(trusted_domains::TRUST_ALL_PATTERN.to_owned());
                    break;
                }
                let _ = trusted_domains::add_trusted_domain(&mut trusted_domains, item);
            }
        }
        Self {
            theme: match value.get("theme").and_then(Value::as_str) {
                Some(raw) => ThemeKind::parse(raw).unwrap_or(ThemeKind::Dark),
                None => default.theme,
            },
            notifications: value
                .get("notifications")
                .and_then(Value::as_bool)
                .unwrap_or(default.notifications),
            dismiss_desktop_notification_notice: value
                .get("dismiss_desktop_notification_notice")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            sounds: value
                .get("sounds")
                .and_then(Value::as_bool)
                .unwrap_or(default.sounds),
            notification_volume: value
                .get("notification_volume")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.notification_volume)
                .clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME),
            tts_notification_mode: match value.get("tts_notification_mode").and_then(Value::as_u64) {
                Some(0) => crate::notify::TtsNotificationMode::All,
                Some(1) => crate::notify::TtsNotificationMode::Current,
                _ => crate::notify::TtsNotificationMode::Never,
            },
            disabled_sounds: value
                .get("disabled_sounds")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
            locale: value
                .get("locale")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or(default.locale),
            autostart: value
                .get("autostart")
                .and_then(Value::as_bool)
                .unwrap_or(default.autostart),
            start_minimized: value
                .get("start_minimized")
                .and_then(Value::as_bool)
                .unwrap_or(default.start_minimized),
            minimize_to_tray: value
                .get("minimize_to_tray")
                .and_then(Value::as_bool)
                .unwrap_or(default.minimize_to_tray),
            close_to_tray: value
                .get("close_to_tray")
                .and_then(Value::as_bool)
                .unwrap_or(default.close_to_tray),
            remember_window_state: value.get("remember_window_state").and_then(Value::as_bool)
                .unwrap_or(default.remember_window_state),
            window_state: value.get("window_state").and_then(|value| serde_json::from_value(value.clone()).ok()),
            show_tray_icon: value.get("show_tray_icon").and_then(Value::as_bool)
                .unwrap_or(default.show_tray_icon),
            colored_tray_icon: value.get("colored_tray_icon").and_then(Value::as_bool)
                .unwrap_or(default.colored_tray_icon),
            dark_taskbar_badge: value.get("dark_taskbar_badge").and_then(Value::as_bool)
                .unwrap_or(default.dark_taskbar_badge),
            hide_blocked_messages: value.get("hide_blocked_messages").and_then(Value::as_bool)
                .unwrap_or(default.hide_blocked_messages),
            keep_attachments_on_empty_edit: value.get("keep_attachments_on_empty_edit")
                .and_then(Value::as_bool).unwrap_or(false),
            skip_mark_all_as_read_confirmation: value
                .get("skip_mark_all_as_read_confirmation")
                .and_then(Value::as_bool)
                .unwrap_or(default.skip_mark_all_as_read_confirmation),
            streamer_mode: value
                .get("streamer_mode")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            pause_own_screen_share_preview_on_unfocus: value
                .get("pause_own_screen_share_preview_on_unfocus")
                .and_then(Value::as_bool)
                .unwrap_or(default.pause_own_screen_share_preview_on_unfocus),
            disable_screen_share_pip_popout: value
                .get("disable_screen_share_pip_popout")
                .and_then(Value::as_bool)
                .unwrap_or(default.disable_screen_share_pip_popout),
            voice_focus_members_hidden: value
                .get("voice_focus_members_hidden")
                .and_then(Value::as_bool)
                .unwrap_or(default.voice_focus_members_hidden),
            voice_focus_members_row_height: value
                .get("voice_focus_members_row_height")
                .and_then(Value::as_u64)
                .map(|v| (v as u16).clamp(64, 800)),
            composer_show_gifs: value
                .get("composer_show_gifs")
                .and_then(Value::as_bool)
                .unwrap_or(default.composer_show_gifs),
            composer_show_media: value
                .get("composer_show_media")
                .and_then(Value::as_bool)
                .unwrap_or(default.composer_show_media),
            composer_show_stickers: value
                .get("composer_show_stickers")
                .and_then(Value::as_bool)
                .unwrap_or(default.composer_show_stickers),
            composer_show_emoji: value
                .get("composer_show_emoji")
                .and_then(Value::as_bool)
                .unwrap_or(default.composer_show_emoji),
            composer_show_send: value
                .get("composer_show_send")
                .and_then(Value::as_bool)
                .unwrap_or(default.composer_show_send),
            voice_pip_corner: value
                .get("voice_pip_corner")
                .and_then(Value::as_u64)
                .map_or(default.voice_pip_corner, |v| v.min(3) as u8),
            voice_pip_width: value
                .get("voice_pip_width")
                .and_then(Value::as_u64)
                .map_or(default.voice_pip_width, |v| (v as u32).clamp(200, 2000)),
            disable_stream_previews: value
                .get("disable_stream_previews")
                .and_then(Value::as_bool)
                .unwrap_or(default.disable_stream_previews),
            preupload_attachments: value
                .get("preupload_attachments")
                .and_then(Value::as_bool)
                .unwrap_or(default.preupload_attachments),
            sequential_file_send: value
                .get("sequential_file_send")
                .and_then(Value::as_bool)
                .unwrap_or(default.sequential_file_send),
            expression_clone_shortcuts: value
                .get("expression_clone_shortcuts")
                .and_then(Value::as_bool)
                .unwrap_or(default.expression_clone_shortcuts),
            screen_share_av1_opt_in: value
                .get("screen_share_av1_opt_in")
                .and_then(Value::as_bool)
                .unwrap_or(default.screen_share_av1_opt_in),
            screen_share_hevc_opt_in: value
                .get("screen_share_hevc_opt_in")
                .and_then(Value::as_bool)
                .unwrap_or(default.screen_share_hevc_opt_in),
            show_connection_volume_controls: value
                .get("show_connection_volume_controls")
                .and_then(Value::as_bool)
                .unwrap_or(default.show_connection_volume_controls),
            show_new_device_alerts: value
                .get("show_new_device_alerts")
                .and_then(Value::as_bool)
                .unwrap_or(default.show_new_device_alerts),
            entrance_sound_scope: value
                .get("entrance_sound_scope")
                .and_then(Value::as_str)
                .filter(|scope| ["off", "all", "servers", "channels"].contains(scope))
                .map_or_else(|| default.entrance_sound_scope.clone(), str::to_owned),
            show_voice_connection_id: value
                .get("show_voice_connection_id")
                .and_then(Value::as_bool)
                .unwrap_or(default.show_voice_connection_id),
            tray_icon_tone: value.get("tray_icon_tone")
                .and_then(|value| serde_json::from_value(value.clone()).ok())
                .unwrap_or_default(),
            update_feed_url: value
                .get("update_feed_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
            disable_automatic_updates: value
                .get("disable_automatic_updates")
                .and_then(Value::as_bool)
                .unwrap_or(default.disable_automatic_updates),
            font_size: value
                .get("font_size")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or(default.font_size)
                .clamp(MIN_FONT_SIZE, MAX_FONT_SIZE),
            ui_zoom: value
                .get("ui_zoom")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.ui_zoom)
                .clamp(MIN_UI_ZOOM, MAX_UI_ZOOM),
            compact: value
                .get("compact")
                .and_then(Value::as_bool)
                .unwrap_or(default.compact),
            hide_compact_avatars: value
                .get("hide_compact_avatars")
                .and_then(Value::as_bool)
                .unwrap_or(default.hide_compact_avatars),
            trusted_domains,
            voice_input_device: normalize_device_name(
                value.get("voice_input_device").and_then(Value::as_str),
            ),
            voice_output_device: normalize_device_name(
                value.get("voice_output_device").and_then(Value::as_str),
            ),
            voice_input_volume: value
                .get("voice_input_volume")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.voice_input_volume)
                .clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME),
            voice_output_volume: value
                .get("voice_output_volume")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.voice_output_volume)
                .clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME),
            voice_push_to_talk: value
                .get("voice_push_to_talk")
                .and_then(Value::as_bool)
                .unwrap_or(default.voice_push_to_talk),
            voice_noise_suppression: value
                .get("voice_noise_suppression")
                .and_then(Value::as_bool)
                .unwrap_or(default.voice_noise_suppression),
            voice_processing_mode: value
                .get("voice_processing_mode")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "voice" | "studio" | "custom"))
                .map(str::to_owned)
                .unwrap_or(default.voice_processing_mode),
            voice_echo_cancellation: value
                .get("voice_echo_cancellation")
                .and_then(Value::as_bool)
                .unwrap_or(default.voice_echo_cancellation),
            voice_noise_suppression_backend: value
                .get("voice_noise_suppression_backend")
                .and_then(Value::as_str)
                .and_then(normalize_noise_suppression_backend)
                .map(str::to_owned)
                .unwrap_or(default.voice_noise_suppression_backend),
            voice_auto_gain_control: value
                .get("voice_auto_gain_control")
                .and_then(Value::as_bool)
                .unwrap_or(default.voice_auto_gain_control),
            voice_participants: value.get("voice_participants")
                .and_then(|value| VoiceParticipantPrefs::deserialize(value).ok())
                .unwrap_or_default(),
            entrance_sound_volumes: value
                .get("entrance_sound_volumes")
                .and_then(Value::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| {
                            let id = k.trim();
                            if id.is_empty() {
                                return None;
                            }
                            let volume = v.as_u64()?.min(u64::from(MAX_ENTRANCE_SOUND_VOLUME)) as u16;
                            (volume != DEFAULT_ENTRANCE_SOUND_VOLUME).then_some((id.to_owned(), volume))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            advanced_flags: value
                .get("advanced_flags")
                .and_then(Value::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| {
                            let id = k.trim();
                            (!id.is_empty()).then_some((id.to_owned(), v.as_bool()?))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            advanced_choices: value
                .get("advanced_choices")
                .and_then(Value::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| {
                            let id = k.trim();
                            (!id.is_empty()).then_some((id.to_owned(), v.as_str()?.to_owned()))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            entrance_sound_mutes: value
                .get("entrance_sound_mutes")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            voice_vad_auto_threshold: value
                .get("voice_vad_auto_threshold")
                .and_then(Value::as_bool)
                .unwrap_or(default.voice_vad_auto_threshold),
            voice_vad_threshold: value
                .get("voice_vad_threshold")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or(default.voice_vad_threshold)
                .clamp(0, 100),
            voice_native_audio: value
                .get("voice_native_audio")
                .and_then(Value::as_bool)
                .unwrap_or(default.voice_native_audio),
            voice_ptt_release_delay_ms: value
                .get("voice_ptt_release_delay_ms")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.voice_ptt_release_delay_ms)
                .clamp(20, 2000),
            camera_device: normalize_device_name(
                value.get("camera_device").and_then(Value::as_str),
            ),
            camera_resolution: value
                .get("camera_resolution")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "480p" | "720p" | "1080p"))
                .map(str::to_owned)
                .unwrap_or(default.camera_resolution),
            mirror_camera: value
                .get("mirror_camera")
                .and_then(Value::as_bool)
                .unwrap_or(default.mirror_camera),
            streaming_mode: value
                .get("streaming_mode")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "screenshare" | "gaming" | "custom"))
                .map(str::to_owned)
                .unwrap_or(default.streaming_mode),
            share_app_audio: value.get("share_app_audio").and_then(Value::as_bool).unwrap_or(default.share_app_audio),
            share_desktop_audio: value.get("share_desktop_audio").and_then(Value::as_bool).unwrap_or(default.share_desktop_audio),
            share_device_audio: value.get("share_device_audio").and_then(Value::as_bool).unwrap_or(default.share_device_audio),
            video_resolution: value
                .get("video_resolution")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "480p" | "720p" | "1080p" | "1440p" | "source"))
                .map(str::to_owned)
                .unwrap_or(default.video_resolution),
            video_fps: value
                .get("video_fps")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
                .filter(|n| matches!(*n, 15 | 30 | 60 | 120))
                .unwrap_or(default.video_fps),
            video_codec: value
                .get("video_codec")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "auto" | "h265" | "h264" | "vp9" | "vp8" | "av1"))
                .map(str::to_owned)
                .unwrap_or(default.video_codec),
            video_bitrate_kbps: value
                .get("video_bitrate_kbps")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.video_bitrate_kbps)
                .min(50_000),
            video_hardware_acceleration: value
                .get("video_hardware_acceleration")
                .and_then(Value::as_bool)
                .unwrap_or(default.video_hardware_acceleration),
            allow_guild_dms: value
                .get("allow_guild_dms")
                .and_then(Value::as_bool)
                .unwrap_or(default.allow_guild_dms),
            friend_request_access: value
                .get("friend_request_access")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "everyone" | "friends_of_friends" | "no_one"))
                .map(str::to_owned)
                .unwrap_or(default.friend_request_access),
            spoiler_display: value
                .get("spoiler_display")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "on_click" | "moderator" | "always"))
                .map(str::to_owned)
                .unwrap_or(default.spoiler_display),
            inline_media_previews: value
                .get("inline_media_previews")
                .and_then(Value::as_bool)
                .unwrap_or(default.inline_media_previews),
            render_embeds: value
                .get("render_embeds")
                .and_then(Value::as_bool)
                .unwrap_or(default.render_embeds),
            render_reactions: value
                .get("render_reactions")
                .and_then(Value::as_bool)
                .unwrap_or(default.render_reactions),
            convert_emoticons: value
                .get("convert_emoticons")
                .and_then(Value::as_bool)
                .unwrap_or(default.convert_emoticons),
            unread_badge_enabled: value
                .get("unread_badge_enabled")
                .and_then(Value::as_bool)
                .unwrap_or(default.unread_badge_enabled),
            unread_badge_customization_accounts: value
                .get("unread_badge_customization_accounts")
                .and_then(|accounts| BTreeSet::deserialize(accounts).ok())
                .unwrap_or_default(),
            category_collapse: value.get("category_collapse")
                .and_then(|categories| BTreeMap::deserialize(categories).ok())
                .unwrap_or_default(),
            drafts: value
                .get("drafts")
                .and_then(|drafts| BTreeMap::<Snowflake, DraftRecord>::deserialize(drafts).ok())
                .map(|drafts| drafts.into_iter().filter(|(_, d)| d.is_valid()).collect())
                .unwrap_or_default(),
            time_format_24h: value
                .get("time_format_24h")
                .and_then(Value::as_bool)
                .unwrap_or(default.time_format_24h),
            favorites_muted: value
                .get("favorites_muted")
                .and_then(Value::as_bool)
                .unwrap_or(default.favorites_muted),
            reduced_motion: value
                .get("reduced_motion")
                .and_then(Value::as_str)
                .map(ReducedMotionPref::from_str)
                .unwrap_or(default.reduced_motion),
            sidebar_width: value
                .get("sidebar_width")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.sidebar_width)
                .clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX),
            voice_call_height: value
                .get("voice_call_height")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.voice_call_height)
                .clamp(VOICE_CALL_HEIGHT_MIN, VOICE_CALL_HEIGHT_MAX),
            emoji_picker_width: value
                .get("emoji_picker_width")
                .and_then(Value::as_u64)
                .map(|n| snap_emoji_picker_width(n as f32, EMOJI_PICKER_WIDTH_MAX as f32))
                .unwrap_or(default.emoji_picker_width),
            emoji_picker_height: value
                .get("emoji_picker_height")
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.emoji_picker_height)
                .clamp(EMOJI_PICKER_HEIGHT_MIN, EMOJI_PICKER_HEIGHT_MAX),
            custom_keybinds: value
                .get("custom_keybinds")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, item)| CustomKeybindEntry::from_value(item, idx))
                        .collect()
                })
                .unwrap_or(default.custom_keybinds),
            disable_builtin_keybinds: value
                .get("disable_builtin_keybinds")
                .and_then(Value::as_bool)
                .unwrap_or(default.disable_builtin_keybinds),
            disabled_builtin_actions: {
                let mut actions = Vec::new();
                if let Some(items) = value.get("disabled_builtin_actions").and_then(Value::as_array) {
                    for raw in items.iter().filter_map(Value::as_str) {
                        let trimmed = raw.trim();
                        if !trimmed.is_empty() && !actions.iter().any(|existing: &String| existing == trimmed) {
                            actions.push(trimmed.to_owned());
                        }
                    }
                }
                actions
            },
        }
    }

    fn to_value(&self) -> Value {
        let mut map = serde_json::Map::with_capacity(50);
        map.insert("theme".into(), json!(self.theme.as_str()));
        map.insert("notifications".into(), json!(self.notifications));
        map.insert("dismiss_desktop_notification_notice".into(), json!(self.dismiss_desktop_notification_notice));
        map.insert("sounds".into(), json!(self.sounds));
        map.insert("notification_volume".into(), json!(self.notification_volume.clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME)));
        map.insert("tts_notification_mode".into(), json!(self.tts_notification_mode as u8));
        map.insert("disabled_sounds".into(), json!(self.disabled_sounds));
        map.insert("locale".into(), json!(self.locale));
        map.insert("autostart".into(), json!(self.autostart));
        map.insert("start_minimized".into(), json!(self.start_minimized));
        map.insert("minimize_to_tray".into(), json!(self.minimize_to_tray));
        map.insert("close_to_tray".into(), json!(self.close_to_tray));
        map.insert("remember_window_state".into(), json!(self.remember_window_state));
        map.insert("window_state".into(), json!(self.window_state));
        map.insert("show_tray_icon".into(), json!(self.show_tray_icon));
        map.insert("colored_tray_icon".into(), json!(self.colored_tray_icon));
        map.insert("dark_taskbar_badge".into(), json!(self.dark_taskbar_badge));
        map.insert("hide_blocked_messages".into(), json!(self.hide_blocked_messages));
        map.insert("keep_attachments_on_empty_edit".into(), json!(self.keep_attachments_on_empty_edit));
        map.insert(
            "skip_mark_all_as_read_confirmation".into(),
            json!(self.skip_mark_all_as_read_confirmation),
        );
        map.insert("streamer_mode".into(), json!(self.streamer_mode));
        map.insert(
            "pause_own_screen_share_preview_on_unfocus".into(),
            json!(self.pause_own_screen_share_preview_on_unfocus),
        );
        map.insert(
            "disable_screen_share_pip_popout".into(),
            json!(self.disable_screen_share_pip_popout),
        );
        map.insert("voice_focus_members_hidden".into(), json!(self.voice_focus_members_hidden));
        if let Some(h) = self.voice_focus_members_row_height {
            map.insert("voice_focus_members_row_height".into(), json!(h));
        } else {
            map.remove("voice_focus_members_row_height");
        }
        map.insert("composer_show_gifs".into(), json!(self.composer_show_gifs));
        map.insert("composer_show_media".into(), json!(self.composer_show_media));
        map.insert("composer_show_stickers".into(), json!(self.composer_show_stickers));
        map.insert("composer_show_emoji".into(), json!(self.composer_show_emoji));
        map.insert("composer_show_send".into(), json!(self.composer_show_send));
        map.insert("voice_pip_corner".into(), json!(self.voice_pip_corner));
        map.insert("voice_pip_width".into(), json!(self.voice_pip_width));
        map.insert("disable_stream_previews".into(), json!(self.disable_stream_previews));
        map.insert("preupload_attachments".into(), json!(self.preupload_attachments));
        map.insert("sequential_file_send".into(), json!(self.sequential_file_send));
        map.insert("expression_clone_shortcuts".into(), json!(self.expression_clone_shortcuts));
        map.insert("screen_share_av1_opt_in".into(), json!(self.screen_share_av1_opt_in));
        map.insert("screen_share_hevc_opt_in".into(), json!(self.screen_share_hevc_opt_in));
        map.insert("show_connection_volume_controls".into(), json!(self.show_connection_volume_controls));
        map.insert("show_new_device_alerts".into(), json!(self.show_new_device_alerts));
        map.insert("entrance_sound_scope".into(), json!(self.entrance_sound_scope));
        map.insert("show_voice_connection_id".into(), json!(self.show_voice_connection_id));
        map.insert("tray_icon_tone".into(), json!(self.tray_icon_tone));
        if let Some(url) = &self.update_feed_url {
            map.insert("update_feed_url".into(), json!(url));
        }
        map.insert("disable_automatic_updates".into(), json!(self.disable_automatic_updates));
        map.insert("font_size".into(), json!(self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)));
        map.insert("ui_zoom".into(), json!(self.ui_zoom.clamp(MIN_UI_ZOOM, MAX_UI_ZOOM)));
        map.insert("compact".into(), json!(self.compact));
        map.insert("hide_compact_avatars".into(), json!(self.hide_compact_avatars));
        map.insert("trusted_domains".into(), json!(self.trusted_domains));
        map.insert("voice_input_device".into(), json!(normalize_device_name(self.voice_input_device.as_deref())));
        map.insert("voice_output_device".into(), json!(normalize_device_name(self.voice_output_device.as_deref())));
        map.insert("voice_input_volume".into(), json!(self.voice_input_volume.clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME)));
        map.insert("voice_output_volume".into(), json!(self.voice_output_volume.clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME)));
        map.insert("voice_push_to_talk".into(), json!(self.voice_push_to_talk));
        map.insert("voice_noise_suppression".into(), json!(self.voice_noise_suppression));
        map.insert("voice_processing_mode".into(), json!(self.voice_processing_mode));
        map.insert("voice_echo_cancellation".into(), json!(self.voice_echo_cancellation));
        map.insert("voice_noise_suppression_backend".into(), json!(self.voice_noise_suppression_backend));
        map.insert("voice_auto_gain_control".into(), json!(self.voice_auto_gain_control));
        map.insert("voice_vad_auto_threshold".into(), json!(self.voice_vad_auto_threshold));
        map.insert("voice_participants".into(), json!(self.voice_participants));
        map.insert("entrance_sound_volumes".into(), json!(self.entrance_sound_volumes));
        map.insert("entrance_sound_mutes".into(), json!(self.entrance_sound_mutes));
        map.insert("advanced_flags".into(), json!(self.advanced_flags));
        map.insert("advanced_choices".into(), json!(self.advanced_choices));
        map.insert("voice_vad_threshold".into(), json!(self.voice_vad_threshold.clamp(0, 100)));
        map.insert("voice_native_audio".into(), json!(self.voice_native_audio));
        map.insert("voice_ptt_release_delay_ms".into(), json!(self.voice_ptt_release_delay_ms.clamp(20, 2000)));
        map.insert("camera_device".into(), json!(normalize_device_name(self.camera_device.as_deref())));
        map.insert("camera_resolution".into(), json!(self.camera_resolution));
        map.insert("mirror_camera".into(), json!(self.mirror_camera));
        map.insert("streaming_mode".into(), json!(self.streaming_mode));
        map.insert("share_app_audio".into(), json!(self.share_app_audio));
        map.insert("share_desktop_audio".into(), json!(self.share_desktop_audio));
        map.insert("share_device_audio".into(), json!(self.share_device_audio));
        map.insert("video_resolution".into(), json!(self.video_resolution));
        map.insert("video_fps".into(), json!(self.video_fps));
        map.insert("video_codec".into(), json!(self.video_codec));
        map.insert("video_bitrate_kbps".into(), json!(self.video_bitrate_kbps));
        map.insert("video_hardware_acceleration".into(), json!(self.video_hardware_acceleration));
        map.insert("allow_guild_dms".into(), json!(self.allow_guild_dms));
        map.insert("friend_request_access".into(), json!(self.friend_request_access));
        map.insert("spoiler_display".into(), json!(self.spoiler_display));
        map.insert("inline_media_previews".into(), json!(self.inline_media_previews));
        map.insert("render_embeds".into(), json!(self.render_embeds));
        map.insert("render_reactions".into(), json!(self.render_reactions));
        map.insert("convert_emoticons".into(), json!(self.convert_emoticons));
        map.insert("unread_badge_enabled".into(), json!(self.unread_badge_enabled));
        map.insert("unread_badge_customization_accounts".into(), json!(self.unread_badge_customization_accounts));
        map.insert("category_collapse".into(), json!(self.category_collapse));
        map.insert("drafts".into(), json!(self.drafts));
        map.insert("time_format_24h".into(), json!(self.time_format_24h));
        map.insert("favorites_muted".into(), json!(self.favorites_muted));
        map.insert("reduced_motion".into(), json!(self.reduced_motion.as_str()));
        map.insert("sidebar_width".into(), json!(self.sidebar_width.clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX)));
        map.insert("voice_call_height".into(), json!(self.voice_call_height.clamp(VOICE_CALL_HEIGHT_MIN, VOICE_CALL_HEIGHT_MAX)));
        map.insert(
            "emoji_picker_width".into(),
            json!(snap_emoji_picker_width(self.emoji_picker_width as f32, EMOJI_PICKER_WIDTH_MAX as f32)),
        );
        map.insert(
            "emoji_picker_height".into(),
            json!(self.emoji_picker_height.clamp(EMOJI_PICKER_HEIGHT_MIN, EMOJI_PICKER_HEIGHT_MAX)),
        );
        map.insert(
            "custom_keybinds".into(),
            Value::Array(self.custom_keybinds.iter().map(CustomKeybindEntry::to_value).collect()),
        );
        map.insert("disable_builtin_keybinds".into(), json!(self.disable_builtin_keybinds));
        map.insert("disabled_builtin_actions".into(), json!(self.disabled_builtin_actions));
        Value::Object(map)
    }
}

/// Most drafts kept in `prefs.json` (the oldest channel id is evicted first).
pub const MAX_SAVED_DRAFTS: usize = 100;

/// One saved composer draft: the text plus its mention tokens as UTF-8 byte
/// ranges over `text` with their wire form (`<@id>`).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct DraftRecord {
    pub text: String,
    #[serde(default)]
    pub tokens: Vec<(usize, usize, String)>,
}

impl DraftRecord {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.tokens.is_empty()
    }

    /// Every token range lies on char boundaries inside `text`.
    fn is_valid(&self) -> bool {
        !self.is_empty()
            && self.tokens.iter().all(|(start, end, _)| {
                start < end && self.text.is_char_boundary(*start) && self.text.is_char_boundary(*end) && *end <= self.text.len()
            })
    }
}

#[derive(Debug, Default)]
pub struct PrefsStore {
    pub data: Prefs,
    path: Option<PathBuf>,
}

/// Normalizes a persisted or UI noise-suppression backend id to one of the 7 official values.
pub(crate) fn normalize_noise_suppression_backend(backend: &str) -> Option<&'static str> {
    match backend {
        "none" | "off" => Some("none"),
        "standard" => Some("standard"),
        "gate" => Some("gate"),
        "speex" => Some("speex"),
        "rnnoise" => Some("rnnoise"),
        "gtcrn" => Some("gtcrn"),
        "deep_filter" | "deepfilternet" => Some("deep_filter"),
        _ => None,
    }
}

impl PrefsStore {
    /// App data directory containing `prefs.json`, if file-backed.
    pub fn dir(&self) -> Option<&Path> {
        self.path.as_deref().and_then(Path::parent)
    }

    /// Loads `path` (a missing or corrupt file falls back to the defaults)
    /// and keeps saving there. The locale is normalized to a supported code.
    pub fn open(path: PathBuf) -> Self {
        let mut data = match read(&path) {
            Ok(data) => data,
            Err(err) => {
                if path.exists() {
                    tracing::warn!(%err, "preferences not loaded");
                }
                Prefs::default()
            }
        };
        data.locale = fluxer_client_i18n::resolve_locale(&data.locale).to_owned();
        Self { data, path: Some(path) }
    }

    /// Atomically writes the preferences (a temporary file then a rename).
    pub fn save(&self) -> Result<()> {
        match &self.path {
            Some(path) => write(path, &self.data),
            None => Ok(()),
        }
    }

    pub fn set_theme(&mut self, theme: ThemeKind) {
        self.data.theme = theme;
        self.persist();
    }

    pub fn set_notifications(&mut self, enabled: bool) {
        self.data.notifications = enabled;
        self.persist();
    }

    pub fn dismiss_desktop_notification_notice(&mut self) {
        self.data.dismiss_desktop_notification_notice = true;
        self.persist();
    }

    pub fn set_sounds(&mut self, enabled: bool) {
        self.data.sounds = enabled;
        self.persist();
    }

    pub fn set_notification_volume(&mut self, volume: u16) {
        self.data.notification_volume = volume.clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME);
        self.persist();
    }

    pub fn set_tts_notification_mode(&mut self, mode: crate::notify::TtsNotificationMode) {
        self.data.tts_notification_mode = mode;
        self.persist();
    }

    pub fn set_sound_enabled(&mut self, id: &str, enabled: bool) {
        let changed = if enabled { self.data.disabled_sounds.remove(id) } else { self.data.disabled_sounds.insert(id.to_owned()) };
        if changed {
            self.persist();
        }
    }

    pub fn set_locale(&mut self, locale: &str) {
        self.data.locale = fluxer_client_i18n::resolve_locale(locale).to_owned();
        self.persist();
    }

    pub fn set_autostart(&mut self, enabled: bool) {
        self.data.autostart = enabled;
        self.persist();
    }

    pub fn set_start_minimized(&mut self, enabled: bool) {
        self.data.start_minimized = enabled;
        self.persist();
    }

    pub fn set_minimize_to_tray(&mut self, enabled: bool) {
        self.data.minimize_to_tray = enabled;
        self.persist();
    }

    pub fn set_close_to_tray(&mut self, enabled: bool) {
        self.data.close_to_tray = enabled;
        self.persist();
    }

    pub fn set_hide_blocked_messages(&mut self, hide: bool) {
        self.data.hide_blocked_messages = hide;
        self.persist();
    }

    pub fn set_keep_attachments_on_empty_edit(&mut self, keep: bool) {
        self.data.keep_attachments_on_empty_edit = keep;
        self.persist();
    }

    pub fn set_skip_mark_all_as_read_confirmation(&mut self, skip: bool) {
        self.data.skip_mark_all_as_read_confirmation = skip;
        self.persist();
    }

    pub fn set_streamer_mode(&mut self, mode: StreamerModePrefs) {
        self.data.streamer_mode = mode;
        self.persist();
    }

    pub fn set_pause_own_screen_share_preview_on_unfocus(&mut self, pause: bool) {
        self.data.pause_own_screen_share_preview_on_unfocus = pause;
        self.persist();
    }

    pub fn set_disable_screen_share_pip_popout(&mut self, disable: bool) {
        self.data.disable_screen_share_pip_popout = disable;
        self.persist();
    }

    pub fn set_voice_focus_members_hidden(&mut self, hidden: bool) {
        self.data.voice_focus_members_hidden = hidden;
        self.persist();
    }

    pub fn set_voice_focus_members_row_height(&mut self, height: Option<u16>) {
        self.data.voice_focus_members_row_height = height.map(|v| v.clamp(64, 800));
        self.persist();
    }

    pub fn set_composer_show_gifs(&mut self, show: bool) {
        self.data.composer_show_gifs = show;
        self.persist();
    }

    pub fn set_composer_show_media(&mut self, show: bool) {
        self.data.composer_show_media = show;
        self.persist();
    }

    pub fn set_composer_show_stickers(&mut self, show: bool) {
        self.data.composer_show_stickers = show;
        self.persist();
    }

    pub fn set_composer_show_emoji(&mut self, show: bool) {
        self.data.composer_show_emoji = show;
        self.persist();
    }

    pub fn set_composer_show_send(&mut self, show: bool) {
        self.data.composer_show_send = show;
        self.persist();
    }

    pub fn set_voice_pip_corner(&mut self, corner: u8) {
        self.data.voice_pip_corner = corner.min(3);
        self.persist();
    }

    pub fn set_voice_pip_width(&mut self, width: u32) {
        self.data.voice_pip_width = width.clamp(200, 2000);
        self.persist();
    }

    pub fn set_disable_stream_previews(&mut self, disable: bool) {
        self.data.disable_stream_previews = disable;
        self.persist();
    }

    pub fn set_preupload_attachments(&mut self, value: bool) {
        self.data.preupload_attachments = value;
        self.persist();
    }

    pub fn set_sequential_file_send(&mut self, value: bool) {
        self.data.sequential_file_send = value;
        self.persist();
    }

    /// Advanced-tab switch `id`, `default` (the official default) while nothing is stored.
    pub fn advanced_flag(&self, id: &str, default: bool) -> bool {
        self.data.advanced_flags.get(id).copied().unwrap_or(default)
    }

    pub fn set_advanced_flag(&mut self, id: &str, value: bool, default: bool) {
        if value == default {
            self.data.advanced_flags.remove(id);
        } else {
            self.data.advanced_flags.insert(id.to_owned(), value);
        }
        self.persist();
    }

    /// Advanced-tab combobox pick for `id`, `default` while nothing is stored.
    pub fn advanced_choice<'a>(&'a self, id: &str, default: &'a str) -> &'a str {
        self.data.advanced_choices.get(id).map_or(default, String::as_str)
    }

    /// Resolves `voice-video-screen-share-codec` while enforcing the AV1 and H.265 opt-in flags.
    pub fn effective_screen_share_codec(&self) -> &str {
        match self.advanced_choice("voice-video-screen-share-codec", "auto") {
            "av1" if !self.data.screen_share_av1_opt_in => "auto",
            "h265" if !self.data.screen_share_hevc_opt_in => "auto",
            other => other,
        }
    }

    pub fn set_advanced_choice(&mut self, id: &str, value: &str, default: &str) {
        if value == default {
            self.data.advanced_choices.remove(id);
        } else {
            self.data.advanced_choices.insert(id.to_owned(), value.to_owned());
        }
        self.persist();
    }

    pub fn set_expression_clone_shortcuts(&mut self, value: bool) {
        self.data.expression_clone_shortcuts = value;
        self.persist();
    }

    pub fn set_screen_share_av1_opt_in(&mut self, value: bool) {
        self.data.screen_share_av1_opt_in = value;
        self.persist();
    }

    pub fn set_screen_share_hevc_opt_in(&mut self, value: bool) {
        self.data.screen_share_hevc_opt_in = value;
        self.persist();
    }

    pub fn set_show_connection_volume_controls(&mut self, value: bool) {
        self.data.show_connection_volume_controls = value;
        self.persist();
    }

    pub fn set_show_new_device_alerts(&mut self, value: bool) {
        self.data.show_new_device_alerts = value;
        self.persist();
    }

    pub fn set_show_voice_connection_id(&mut self, show: bool) {
        self.data.show_voice_connection_id = show;
        self.persist();
    }

    pub fn set_disable_automatic_updates(&mut self, disabled: bool) {
        self.data.disable_automatic_updates = disabled;
        self.persist();
    }

    pub fn set_window_state(&mut self, bounds: crate::window_state::SavedBounds) {
        if self.data.remember_window_state && self.data.window_state != Some(bounds) {
            self.data.window_state = Some(bounds);
            self.persist();
        }
    }

    pub fn set_font_size(&mut self, font_size: u8) {
        self.data.font_size = font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        self.persist();
    }

    pub fn set_ui_zoom(&mut self, ui_zoom: u16) {
        self.data.ui_zoom = ui_zoom.clamp(MIN_UI_ZOOM, MAX_UI_ZOOM);
        self.persist();
    }

    pub fn set_compact(&mut self, compact: bool) {
        self.data.compact = compact;
        self.persist();
    }

    pub fn set_hide_compact_avatars(&mut self, hide: bool) {
        self.data.hide_compact_avatars = hide;
        self.persist();
    }

    pub fn set_voice_input_device(&mut self, device: Option<String>) {
        self.data.voice_input_device = normalize_device_name(device.as_deref());
        self.persist();
    }

    pub fn set_voice_output_device(&mut self, device: Option<String>) {
        self.data.voice_output_device = normalize_device_name(device.as_deref());
        self.persist();
    }

    pub fn set_voice_input_volume(&mut self, volume: u16) {
        self.data.voice_input_volume = volume.clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME);
        self.persist();
    }

    pub fn set_voice_output_volume(&mut self, volume: u16) {
        self.data.voice_output_volume = volume.clamp(MIN_VOICE_VOLUME, MAX_VOICE_VOLUME);
        self.persist();
    }

    pub fn set_voice_push_to_talk(&mut self, enabled: bool) {
        self.data.voice_push_to_talk = enabled;
        self.persist();
    }

    pub fn set_voice_noise_suppression(&mut self, enabled: bool) {
        self.data.voice_noise_suppression = enabled;
        self.persist();
    }

    pub fn set_sidebar_width(&mut self, width: u16) {
        self.data.sidebar_width = width.clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX);
        self.persist();
    }

    pub fn set_voice_call_height(&mut self, height: u16) {
        self.data.voice_call_height = height.clamp(VOICE_CALL_HEIGHT_MIN, VOICE_CALL_HEIGHT_MAX);
        self.persist();
    }

    pub fn set_emoji_picker_size(&mut self, width: u16, height: u16) {
        self.data.emoji_picker_width = snap_emoji_picker_width(width as f32, EMOJI_PICKER_WIDTH_MAX as f32);
        self.data.emoji_picker_height = height.clamp(EMOJI_PICKER_HEIGHT_MIN, EMOJI_PICKER_HEIGHT_MAX);
        self.persist();
    }

    pub fn set_allow_guild_dms(&mut self, enabled: bool) {
        self.data.allow_guild_dms = enabled;
        self.persist();
    }

    pub fn set_inline_media_previews(&mut self, enabled: bool) {
        self.data.inline_media_previews = enabled;
        self.persist();
    }

    pub fn set_voice_processing_mode(&mut self, mode: &str) {
        if matches!(mode, "voice" | "studio" | "custom") {
            self.data.voice_processing_mode = mode.to_owned();
            if mode == "studio" {
                self.data.voice_noise_suppression = false;
                self.data.voice_echo_cancellation = false;
                self.data.voice_auto_gain_control = false;
            } else if mode == "voice" {
                self.data.voice_noise_suppression = true;
                self.data.voice_echo_cancellation = true;
                self.data.voice_auto_gain_control = true;
            }
            self.persist();
        }
    }

    pub fn set_voice_echo_cancellation(&mut self, enabled: bool) {
        self.data.voice_echo_cancellation = enabled;
        self.persist();
    }

    pub fn set_voice_noise_suppression_backend(&mut self, backend: &str) {
        if let Some(normalized) = normalize_noise_suppression_backend(backend) {
            self.data.voice_noise_suppression_backend = normalized.to_owned();
            self.data.voice_noise_suppression = normalized != "none";
            self.persist();
        }
    }

    pub fn set_voice_auto_gain_control(&mut self, enabled: bool) {
        self.data.voice_auto_gain_control = enabled;
        self.persist();
    }

    pub fn set_voice_vad_auto_threshold(&mut self, enabled: bool) {
        self.data.voice_vad_auto_threshold = enabled;
        self.persist();
    }

    pub fn set_voice_native_audio(&mut self, enabled: bool) {
        self.data.voice_native_audio = enabled;
        self.persist();
    }

    pub fn set_voice_user_volume(&mut self, user_id: Snowflake, volume: u16) {
        let volume = volume.min(MAX_VOICE_VOLUME);
        if volume == DEFAULT_VOICE_VOLUME {
            self.data.voice_participants.volumes.remove(&user_id);
        } else {
            self.data.voice_participants.volumes.insert(user_id, volume);
        }
        self.persist();
    }

    pub fn set_voice_user_playback_muted(&mut self, user_id: Snowflake, muted: bool) {
        if muted {
            self.data.voice_participants.local_mutes.insert(user_id);
        } else {
            self.data.voice_participants.local_mutes.remove(&user_id);
        }
        self.persist();
    }

    pub fn entrance_sound_volume(&self, user_id: Snowflake) -> u16 {
        self.data
            .entrance_sound_volumes
            .get(&user_id.to_string())
            .copied()
            .unwrap_or(DEFAULT_ENTRANCE_SOUND_VOLUME)
            .min(MAX_ENTRANCE_SOUND_VOLUME)
    }

    pub fn set_entrance_sound_volume(&mut self, user_id: Snowflake, volume: u16) {
        let volume = volume.min(MAX_ENTRANCE_SOUND_VOLUME);
        let key = user_id.to_string();
        if volume == DEFAULT_ENTRANCE_SOUND_VOLUME {
            self.data.entrance_sound_volumes.remove(&key);
        } else {
            self.data.entrance_sound_volumes.insert(key, volume);
        }
        self.persist();
    }

    pub fn is_entrance_sound_muted(&self, user_id: Snowflake) -> bool {
        self.data.entrance_sound_mutes.contains(&user_id.to_string())
    }

    pub fn set_entrance_sound_muted(&mut self, user_id: Snowflake, muted: bool) {
        let key = user_id.to_string();
        if muted {
            self.data.entrance_sound_mutes.insert(key);
        } else {
            self.data.entrance_sound_mutes.remove(&key);
        }
        self.persist();
    }

    pub fn set_voice_vad_threshold(&mut self, threshold: u8) {
        self.data.voice_vad_threshold = threshold.clamp(0, 100);
        self.persist();
    }

    pub fn set_voice_ptt_release_delay_ms(&mut self, delay_ms: u16) {
        self.data.voice_ptt_release_delay_ms = delay_ms.clamp(20, 2000);
        self.persist();
    }

    pub fn set_camera_device(&mut self, device: Option<String>) {
        self.data.camera_device = normalize_device_name(device.as_deref());
        let _ = self.save();
    }

    pub fn set_camera_resolution(&mut self, res: &str) {
        if matches!(res, "480p" | "720p" | "1080p") {
            self.data.camera_resolution = res.to_owned();
            self.persist();
        }
    }

    pub fn set_mirror_camera(&mut self, mirror: bool) {
        self.data.mirror_camera = mirror;
        self.persist();
    }

    pub fn set_streaming_mode(&mut self, mode: &str) {
        if matches!(mode, "screenshare" | "gaming" | "custom") {
            self.data.streaming_mode = mode.to_owned();
            if mode == "screenshare" {
                self.data.video_resolution = "1080p".to_owned();
                self.data.video_fps = 30;
            } else if mode == "gaming" {
                self.data.video_resolution = "1440p".to_owned();
                self.data.video_fps = 60;
            }
            self.persist();
        }
    }

    pub fn set_video_resolution(&mut self, res: &str) {
        if matches!(res, "480p" | "720p" | "1080p" | "1440p" | "source") {
            self.data.video_resolution = res.to_owned();
            self.data.streaming_mode = "custom".to_owned();
            self.persist();
        }
    }

    pub fn set_video_fps(&mut self, fps: u8) {
        if matches!(fps, 15 | 30 | 60 | 120) {
            self.data.video_fps = fps;
            self.data.streaming_mode = "custom".to_owned();
            self.persist();
        }
    }

    pub fn set_video_codec(&mut self, codec: &str) {
        if matches!(codec, "auto" | "h265" | "h264" | "vp9" | "vp8" | "av1") {
            self.data.video_codec = codec.to_owned();
            self.persist();
        }
    }

    pub fn set_video_bitrate_kbps(&mut self, kbps: u16) {
        self.data.video_bitrate_kbps = kbps.min(50_000);
        self.persist();
    }

    pub fn set_video_hardware_acceleration(&mut self, enabled: bool) {
        self.data.video_hardware_acceleration = enabled;
        self.persist();
    }

    pub fn set_friend_request_access(&mut self, access: &str) {
        if matches!(access, "everyone" | "friends_of_friends" | "no_one") {
            self.data.friend_request_access = access.to_owned();
            self.persist();
        }
    }

    pub fn set_spoiler_display(&mut self, mode: &str) {
        if matches!(mode, "on_click" | "moderator" | "always") {
            self.data.spoiler_display = mode.to_owned();
            self.persist();
        }
    }

    pub fn set_render_embeds(&mut self, enabled: bool) {
        self.data.render_embeds = enabled;
        self.persist();
    }

    pub fn set_render_reactions(&mut self, enabled: bool) {
        self.data.render_reactions = enabled;
        self.persist();
    }

    #[cfg(test)]
    pub fn set_convert_emoticons(&mut self, enabled: bool) {
        self.data.convert_emoticons = enabled;
        self.persist();
    }

    pub fn set_unread_badge_enabled(&mut self, enabled: bool) {
        self.data.unread_badge_enabled = enabled;
        self.persist();
    }

    pub fn set_unread_badge_customization(&mut self, account: Snowflake, enabled: bool) {
        if enabled {
            self.data.unread_badge_customization_accounts.insert(account);
        } else {
            self.data.unread_badge_customization_accounts.remove(&account);
        }
        self.persist();
    }

    pub fn set_category_collapse(&mut self, account: Snowflake, categories: &[Snowflake], collapsed: bool) {
        self.data.category_collapse.entry(account).or_default().extend(
            categories.iter().map(|&category| (category, collapsed))
        );
        self.persist();
    }

    /// Stores (`Some`) or deletes (`None`, or an empty record) the saved
    /// draft of `channel` in memory. Returns whether anything changed;
    /// [`Self::persist`] writes it out.
    pub fn set_draft(&mut self, channel: Snowflake, draft: Option<DraftRecord>) -> bool {
        match draft.filter(|d| !d.is_empty()) {
            Some(record) => {
                if self.data.drafts.get(&channel) == Some(&record) {
                    return false;
                }
                if !self.data.drafts.contains_key(&channel)
                    && self.data.drafts.len() >= MAX_SAVED_DRAFTS
                    && let Some(oldest) = self.data.drafts.keys().next().copied()
                {
                    self.data.drafts.remove(&oldest);
                }
                self.data.drafts.insert(channel, record);
                true
            }
            None => self.data.drafts.remove(&channel).is_some(),
        }
    }

    pub fn set_favorites_muted(&mut self, muted: bool) {
        self.data.favorites_muted = muted;
        self.persist();
    }

    pub fn set_time_format_24h(&mut self, enabled: bool) {
        self.data.time_format_24h = enabled;
        self.persist();
    }

    pub fn set_reduced_motion(&mut self, pref: ReducedMotionPref) {
        self.data.reduced_motion = pref;
        self.persist();
    }

    pub fn add_trusted_domain(&mut self, host: &str) -> bool {
        if trusted_domains::add_trusted_domain(&mut self.data.trusted_domains, host) {
            self.persist();
            true
        } else {
            false
        }
    }

    pub fn clear_trusted_domains(&mut self) {
        if !self.data.trusted_domains.is_empty() {
            self.data.trusted_domains.clear();
            self.persist();
        }
    }

    pub fn set_trusted_domains(&mut self, domains: Vec<String>) {
        if self.data.trusted_domains != domains {
            self.data.trusted_domains = domains;
            self.persist();
        }
    }

    pub fn set_disable_builtin_keybinds(&mut self, disabled: bool) {
        if self.data.disable_builtin_keybinds != disabled {
            self.data.disable_builtin_keybinds = disabled;
            self.persist();
        }
    }

    pub fn add_custom_keybind(&mut self, action: Option<String>, combo: String) -> String {
        let next_num = self
            .data
            .custom_keybinds
            .iter()
            .filter_map(|e| e.id.strip_prefix("kb-").and_then(|n| n.parse::<usize>().ok()))
            .max()
            .unwrap_or(0)
            + 1;
        let id = format!("kb-{next_num}");
        self.data.custom_keybinds.push(CustomKeybindEntry {
            id: id.clone(),
            action: action.and_then(|s| {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_owned())
            }),
            combo: combo.trim().to_owned(),
            enabled: true,
        });
        self.persist();
        id
    }

    pub fn set_custom_keybind_action(&mut self, id: &str, action: Option<String>) {
        if let Some(entry) = self.data.custom_keybinds.iter_mut().find(|e| e.id == id) {
            entry.action = action.and_then(|s| {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_owned())
            });
            self.persist();
        }
    }

    pub fn set_custom_keybind_combo(&mut self, id: &str, combo: String) {
        if let Some(entry) = self.data.custom_keybinds.iter_mut().find(|e| e.id == id) {
            entry.combo = combo.trim().to_owned();
            self.persist();
        }
    }

    pub fn set_custom_keybind_enabled(&mut self, id: &str, enabled: bool) {
        if let Some(entry) = self.data.custom_keybinds.iter_mut().find(|e| e.id == id) {
            if entry.enabled != enabled {
                entry.enabled = enabled;
                self.persist();
            }
        }
    }

    pub fn remove_custom_keybind(&mut self, id: &str) {
        let before = self.data.custom_keybinds.len();
        self.data.custom_keybinds.retain(|e| e.id != id);
        if self.data.custom_keybinds.len() != before {
            self.persist();
        }
    }

    pub fn remove_custom_keybinds_for_action(&mut self, action: &str) {
        let before = self.data.custom_keybinds.len();
        self.data.custom_keybinds.retain(|e| e.action.as_deref() != Some(action));
        if self.data.custom_keybinds.len() != before {
            self.persist();
        }
    }

    pub fn disable_builtin_action(&mut self, action: &str) {
        let trimmed = action.trim();
        if !trimmed.is_empty() && !self.data.disabled_builtin_actions.iter().any(|a| a == trimmed) {
            self.data.disabled_builtin_actions.push(trimmed.to_owned());
            self.persist();
        }
    }

    pub fn enable_builtin_action(&mut self, action: &str) {
        let before = self.data.disabled_builtin_actions.len();
        self.data.disabled_builtin_actions.retain(|a| a != action);
        if self.data.disabled_builtin_actions.len() != before {
            self.persist();
        }
    }

    pub fn is_builtin_action_disabled(&self, action: &str) -> bool {
        self.data.disabled_builtin_actions.iter().any(|a| a == action)
    }

    pub fn reset_all_keybinds(&mut self) {
        let changed = !self.data.custom_keybinds.is_empty()
            || self.data.disable_builtin_keybinds
            || !self.data.disabled_builtin_actions.is_empty();
        self.data.custom_keybinds.clear();
        self.data.disable_builtin_keybinds = false;
        self.data.disabled_builtin_actions.clear();
        if changed {
            self.persist();
        }
    }

    /// A failed save is only logged: prefs stay valid in memory.
    pub(crate) fn persist(&self) {
        if let Err(err) = self.save() {
            tracing::warn!(%err, "preferences not saved");
        }
    }
}

fn read(path: &Path) -> Result<Prefs> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let value: Value = serde_json::from_slice(&bytes)?;
    Ok(Prefs::from_value(&value))
}

/// Write to a temporary file, then rename over the old one.
fn write(path: &Path, data: &Prefs) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&data.to_value())?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fluxer-prefs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn screen_share_audio_and_quality_prefs_survive_reload_and_bad_values() {
        let dir = temp_dir("screen-share-prefs");
        let path = dir.join(FILE_NAME);
        let legacy = Prefs::from_value(&json!({
            "share_app_audio": "false", "video_fps": 999, "video_resolution": [], "streaming_mode": false
        }));
        assert!(legacy.share_app_audio && legacy.share_desktop_audio && legacy.share_device_audio);
        assert_eq!(legacy.video_fps, Prefs::default().video_fps);
        assert_eq!(legacy.video_resolution, Prefs::default().video_resolution);
        assert_eq!(legacy.streaming_mode, Prefs::default().streaming_mode);
        let mut store = PrefsStore::open(path.clone());
        store.data.share_app_audio = false;
        store.data.share_device_audio = false;
        store.set_video_resolution("1440p");
        store.set_video_fps(120);
        store.set_video_codec("h265");
        let loaded = PrefsStore::open(path);
        assert!(!loaded.data.share_app_audio && loaded.data.share_desktop_audio && !loaded.data.share_device_audio);
        assert_eq!(
            (
                loaded.data.streaming_mode.as_str(),
                loaded.data.video_resolution.as_str(),
                loaded.data.video_fps,
                loaded.data.video_codec.as_str(),
            ),
            ("custom", "1440p", 120, "h265")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn round_trips_every_field_and_theme() {
        let dir = temp_dir("round-trip");
        let path = dir.join(FILE_NAME);
        for theme in [
            ThemeKind::Light,
            ThemeKind::Dark,
            ThemeKind::Darker,
            ThemeKind::Black,
            ThemeKind::System,
        ] {
            let mut store = PrefsStore::open(path.clone());
            store.data = Prefs {
                unread_badge_customization_accounts: BTreeSet::new(),
                category_collapse: BTreeMap::new(),
                drafts: BTreeMap::new(),
                theme,
                notifications: theme != ThemeKind::Light,
                dismiss_desktop_notification_notice: theme == ThemeKind::Light,
                sounds: theme == ThemeKind::Black,
                notification_volume: if theme == ThemeKind::Dark { 35 } else { 150 },
                tts_notification_mode: crate::notify::TtsNotificationMode::All,
                disabled_sounds: if theme == ThemeKind::Dark {
                    BTreeSet::from(["direct_message".to_owned(), "mute".to_owned()])
                } else {
                    BTreeSet::new()
                },
                locale: "ko".to_owned(),
                autostart: theme == ThemeKind::Darker,
                start_minimized: theme == ThemeKind::Dark,
                minimize_to_tray: theme == ThemeKind::Light,
                close_to_tray: theme != ThemeKind::System,
                remember_window_state: theme != ThemeKind::Black,
                window_state: (theme == ThemeKind::Dark).then_some(crate::window_state::SavedBounds::new(-30, 40, 1280, 800, true)),
                show_tray_icon: theme != ThemeKind::Darker,
                colored_tray_icon: theme == ThemeKind::Light,
                dark_taskbar_badge: theme == ThemeKind::Dark,
                hide_blocked_messages: theme == ThemeKind::Dark,
                keep_attachments_on_empty_edit: theme == ThemeKind::Dark,
                skip_mark_all_as_read_confirmation: theme == ThemeKind::Darker,
                streamer_mode: StreamerModePrefs {
                    manual_enabled: theme == ThemeKind::Dark,
                    auto_enable: theme != ThemeKind::Light,
                    hide_personal_information: theme != ThemeKind::Darker,
                    hide_invite_links: theme != ThemeKind::Black,
                    disable_sounds: theme != ThemeKind::System,
                    disable_notifications: theme == ThemeKind::Dark,
                },
                pause_own_screen_share_preview_on_unfocus: theme != ThemeKind::Light,
                disable_screen_share_pip_popout: theme == ThemeKind::Dark,
                voice_focus_members_hidden: theme == ThemeKind::Black,
                voice_focus_members_row_height: (theme == ThemeKind::Dark).then_some(140),
                composer_show_gifs: theme != ThemeKind::Light,
                composer_show_media: theme != ThemeKind::Black,
                composer_show_stickers: theme != ThemeKind::Darker,
                composer_show_emoji: true,
                composer_show_send: theme == ThemeKind::Dark,
                voice_pip_corner: if theme == ThemeKind::Darker { 1 } else { 3 },
                voice_pip_width: 320,
                disable_stream_previews: theme == ThemeKind::Darker,
                preupload_attachments: theme != ThemeKind::Light,
                sequential_file_send: theme == ThemeKind::Darker,
                expression_clone_shortcuts: theme == ThemeKind::Light,
                screen_share_av1_opt_in: theme == ThemeKind::Light,
                screen_share_hevc_opt_in: theme == ThemeKind::Darker,
                show_connection_volume_controls: theme == ThemeKind::Light,
                show_new_device_alerts: true,
                entrance_sound_scope: if theme == ThemeKind::Darker { "off" } else { "servers" }.to_owned(),
                show_voice_connection_id: theme == ThemeKind::Light,
                tray_icon_tone: match theme {
                    ThemeKind::Dark => crate::tray::TrayTone::White,
                    ThemeKind::Light => crate::tray::TrayTone::Black,
                    _ => crate::tray::TrayTone::Auto,
                },
                update_feed_url: None,
            disable_automatic_updates: false,
                font_size: if theme == ThemeKind::Light { 16 } else { 14 },
                ui_zoom: if theme == ThemeKind::Black { 120 } else { 100 },
                compact: theme == ThemeKind::Darker,
                hide_compact_avatars: theme != ThemeKind::Light,
                trusted_domains: if theme == ThemeKind::System {
                    vec!["example.org".to_owned()]
                } else {
                    Vec::new()
                },
                voice_input_device: if theme == ThemeKind::Light {
                    Some("Built-in Mic".to_owned())
                } else {
                    None
                },
                voice_output_device: if theme == ThemeKind::Darker {
                    Some("Studio Headphones".to_owned())
                } else {
                    None
                },
                voice_input_volume: if theme == ThemeKind::Light { 150 } else { 80 },
                voice_output_volume: if theme == ThemeKind::Black { 200 } else { 40 },
                voice_push_to_talk: theme == ThemeKind::Light,
                voice_noise_suppression: theme != ThemeKind::Black,
                voice_processing_mode: if theme == ThemeKind::Light {
                    "custom".to_owned()
                } else {
                    "voice".to_owned()
                },
                voice_echo_cancellation: theme != ThemeKind::Darker,
                voice_noise_suppression_backend: if theme == ThemeKind::Black {
                    "deep_filter".to_owned()
                } else {
                    "standard".to_owned()
                },
                voice_auto_gain_control: theme != ThemeKind::Light,
                voice_participants: VoiceParticipantPrefs::default(),
            entrance_sound_volumes: BTreeMap::new(),
            entrance_sound_mutes: BTreeSet::new(),
            advanced_flags: BTreeMap::new(),
            advanced_choices: BTreeMap::new(),
                voice_vad_auto_threshold: theme != ThemeKind::Black,
                voice_vad_threshold: if theme == ThemeKind::Light { 35 } else { 50 },
                voice_native_audio: theme == ThemeKind::Darker,
                voice_ptt_release_delay_ms: if theme == ThemeKind::Darker { 500 } else { 250 },
                camera_device: if theme == ThemeKind::Light {
                    Some("Test Camera".to_owned())
                } else {
                    None
                },
                camera_resolution: if theme == ThemeKind::Black {
                    "1080p".to_owned()
                } else {
                    "720p".to_owned()
                },
                mirror_camera: theme == ThemeKind::Light,
                streaming_mode: if theme == ThemeKind::Black {
                    "gaming".to_owned()
                } else {
                    "screenshare".to_owned()
                },
                share_app_audio: theme == ThemeKind::Light,
                share_desktop_audio: theme == ThemeKind::Dark,
                share_device_audio: theme == ThemeKind::Black,
                video_resolution: if theme == ThemeKind::Light {
                    "1440p".to_owned()
                } else {
                    "1080p".to_owned()
                },
                video_fps: if theme == ThemeKind::Darker { 30 } else { 60 },
                video_codec: if theme == ThemeKind::Black {
                    "h265".to_owned()
                } else {
                    "auto".to_owned()
                },
                video_bitrate_kbps: if theme == ThemeKind::Light { 8000 } else { 0 },
                video_hardware_acceleration: theme != ThemeKind::Darker,
                allow_guild_dms: theme != ThemeKind::Darker,
                friend_request_access: if theme == ThemeKind::Light {
                    "friends_of_friends".to_owned()
                } else {
                    "everyone".to_owned()
                },
                spoiler_display: if theme == ThemeKind::Black {
                    "always".to_owned()
                } else {
                    "on_click".to_owned()
                },
                inline_media_previews: theme != ThemeKind::Light,
                render_embeds: theme != ThemeKind::Darker,
                render_reactions: theme != ThemeKind::Black,
                convert_emoticons: theme != ThemeKind::Light,
                unread_badge_enabled: theme != ThemeKind::Darker,
                time_format_24h: theme == ThemeKind::Black,
                favorites_muted: false,
                reduced_motion: match theme {
                    ThemeKind::Light => ReducedMotionPref::On,
                    ThemeKind::Dark => ReducedMotionPref::Off,
                    _ => ReducedMotionPref::System,
                },
                sidebar_width: if theme == ThemeKind::Light { 260 } else { 320 },
                voice_call_height: if theme == ThemeKind::Darker { 420 } else { 320 },
                emoji_picker_width: if theme == ThemeKind::Black { 640 } else { 592 },
                emoji_picker_height: if theme == ThemeKind::Light { 500 } else { 690 },
                custom_keybinds: if theme == ThemeKind::Dark {
                    vec![CustomKeybindEntry {
                        id: "kb-1".to_owned(),
                        action: Some("nav_quick_switcher".to_owned()),
                        combo: "alt-j".to_owned(),
                        enabled: true,
                    }]
                } else {
                    Vec::new()
                },
                disable_builtin_keybinds: theme == ThemeKind::Black,
                disabled_builtin_actions: if theme == ThemeKind::Light {
                    vec!["misc_search".to_owned()]
                } else {
                    Vec::new()
                },
            };
            store.save().expect("save");
            let loaded = PrefsStore::open(path.clone());
            assert_eq!(loaded.data, store.data, "{theme:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notification_volume_is_clamped_and_sound_switches_persist() {
        let dir = temp_dir("sound-prefs");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        let mut store = PrefsStore::open(path.clone());
        assert_eq!(store.data.notification_volume, DEFAULT_VOICE_VOLUME);
        store.set_notification_volume(900);
        assert_eq!(store.data.notification_volume, MAX_VOICE_VOLUME);
        store.set_notification_volume(35);
        store.set_tts_notification_mode(crate::notify::TtsNotificationMode::Current);
        store.set_sound_enabled("mute", false);
        store.set_sound_enabled("user_join", false);
        store.set_sound_enabled("user_join", true);
        let loaded = PrefsStore::open(path);
        assert_eq!(loaded.data.notification_volume, 35);
        assert_eq!(loaded.data.tts_notification_mode, crate::notify::TtsNotificationMode::Current);
        assert_eq!(loaded.data.disabled_sounds, BTreeSet::from(["mute".to_owned()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_json_falls_back_to_defaults() {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, b"not json").expect("write");
        assert_eq!(PrefsStore::open(path).data, Prefs::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_theme_falls_back_to_dark() {
        let dir = temp_dir("unknown-theme");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(
            &path,
            br#"{"theme":"pink","notifications":false,"sounds":false,"locale":"ko"}"#,
        )
        .expect("write");
        let store = PrefsStore::open(path);
        assert_eq!(store.data.theme, ThemeKind::Dark);
        assert!(!store.data.notifications);
        assert!(!store.data.dismiss_desktop_notification_notice);
        assert!(!store.data.sounds);
        assert_eq!(store.data.locale, "ko");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn creating_directories_on_save() {
        let dir = temp_dir("directories");
        let path = dir.join("nested").join("deeper").join(FILE_NAME);
        let mut store = PrefsStore::open(path.clone());
        store.set_theme(ThemeKind::System);
        assert!(path.is_file(), "save creates the parent directories");
        let loaded = PrefsStore::open(path);
        assert_eq!(loaded.data.theme, ThemeKind::System);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_and_tray_prefs_default_for_legacy_files_and_ignore_bad_values() {
        let dir = temp_dir("window-tray-legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, br#"{"locale":"ko"}"#).unwrap();
        let data = PrefsStore::open(path.clone()).data;
        assert!(data.remember_window_state && data.show_tray_icon && !data.colored_tray_icon);
        assert_eq!((data.window_state, data.tray_icon_tone), (None, crate::tray::TrayTone::Auto));
        std::fs::write(&path, br#"{"window_state":{"x":"a"},"tray_icon_tone":"pink"}"#).unwrap();
        let data = PrefsStore::open(path).data;
        assert_eq!((data.window_state, data.tray_icon_tone), (None, crate::tray::TrayTone::Auto));
    }

    #[test]
    fn voice_participants_round_trip_from_legacy_preferences() {
        let dir = temp_dir("voice-participants");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, br#"{"locale":"ko","voice_output_volume":80}"#).unwrap();
        let mut store = PrefsStore::open(path.clone());
        assert_eq!(store.data.voice_participants, VoiceParticipantPrefs::default());
        let user = Snowflake(u64::MAX);
        store.set_voice_user_volume(user, 300);
        store.set_voice_user_playback_muted(user, true);
        let mut loaded = PrefsStore::open(path.clone());
        assert_eq!(loaded.data.voice_participants.volumes.get(&user), Some(&200));
        assert!(loaded.data.voice_participants.local_mutes.contains(&user));
        assert_eq!(loaded.data.locale, "ko");
        assert_eq!(loaded.data.voice_output_volume, 80);
        loaded.set_voice_user_volume(user, DEFAULT_VOICE_VOLUME);
        loaded.set_voice_user_playback_muted(user, false);
        assert_eq!(PrefsStore::open(path).data.voice_participants, VoiceParticipantPrefs::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn voice_participants_keep_valid_entries_when_one_is_malformed() {
        let prefs = Prefs::from_value(&json!({
            "voice_participants": {
                "volumes": {"1": "invalid", "2": 150, "3": 70_000},
                "local_mutes": ["invalid", "2"]
            }
        }));
        assert_eq!(prefs.voice_participants.volumes, [(Snowflake(2), 150), (Snowflake(3), 200)].into());
        assert_eq!(prefs.voice_participants.local_mutes, [Snowflake(2)].into());
    }

    #[test]
    fn entrance_sound_prefs_round_trip_and_clamp() {
        let dir = temp_dir("entrance-sound-prefs");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let mut store = PrefsStore::open(path.clone());
        let user = Snowflake(42);
        assert_eq!(store.entrance_sound_volume(user), DEFAULT_ENTRANCE_SOUND_VOLUME);
        assert!(!store.is_entrance_sound_muted(user));
        store.set_entrance_sound_volume(user, 500);
        assert_eq!(store.entrance_sound_volume(user), MAX_ENTRANCE_SOUND_VOLUME);
        store.set_entrance_sound_volume(user, 150);
        assert_eq!(store.entrance_sound_volume(user), 150);
        store.set_entrance_sound_volume(user, 65);
        store.set_entrance_sound_muted(user, true);
        let mut loaded = PrefsStore::open(path.clone());
        assert_eq!(loaded.entrance_sound_volume(user), 65);
        assert!(loaded.is_entrance_sound_muted(user));
        loaded.set_entrance_sound_volume(user, DEFAULT_ENTRANCE_SOUND_VOLUME);
        loaded.set_entrance_sound_muted(user, false);
        let reloaded = PrefsStore::open(path);
        assert!(reloaded.data.entrance_sound_volumes.is_empty());
        assert!(reloaded.data.entrance_sound_mutes.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_four_key_json_uses_tray_and_autostart_defaults() {
        let dir = temp_dir("legacy-four-keys");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(
            &path,
            br#"{"theme":"light","notifications":false,"sounds":true,"locale":"ko"}"#,
        )
        .expect("write");
        let store = PrefsStore::open(path);
        assert_eq!(store.data.theme, ThemeKind::Light);
        assert!(!store.data.notifications);
        assert!(store.data.sounds);
        assert_eq!(store.data.locale, "ko");
        assert!(!store.data.autostart);
        assert!(!store.data.start_minimized);
        assert!(!store.data.minimize_to_tray);
        assert!(store.data.close_to_tray);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn serialized_json_has_no_token_keys() {
        let dir = temp_dir("no-tokens");
        let path = dir.join(FILE_NAME);
        let store = PrefsStore::open(path.clone());
        store.save().expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        let value: Value = serde_json::from_str(&text).expect("json");
        let keys: Vec<&str> = value
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        let expected_keys = [
            "theme",
            "notifications",
            "dismiss_desktop_notification_notice",
            "sounds",
            "notification_volume",
            "tts_notification_mode",
            "disabled_sounds",
            "locale",
            "autostart",
            "start_minimized",
            "minimize_to_tray",
            "close_to_tray",
            "font_size",
            "ui_zoom",
            "compact",
            "hide_compact_avatars",
            "trusted_domains",
            "custom_keybinds",
            "disable_builtin_keybinds",
            "disabled_builtin_actions",
            "voice_input_device",
            "voice_output_device",
            "voice_input_volume",
            "voice_output_volume",
            "voice_push_to_talk",
            "voice_noise_suppression",
            "voice_processing_mode",
            "voice_echo_cancellation",
            "voice_noise_suppression_backend",
            "voice_auto_gain_control",
            "voice_vad_auto_threshold",
            "voice_participants",
            "entrance_sound_volumes",
            "entrance_sound_mutes",
            "advanced_flags",
            "advanced_choices",
            "voice_vad_threshold",
            "voice_native_audio",
            "voice_ptt_release_delay_ms",
            "camera_device",
            "camera_resolution",
            "mirror_camera",
            "streaming_mode",
            "share_app_audio",
            "share_desktop_audio",
            "share_device_audio",
            "video_resolution",
            "video_fps",
            "video_codec",
            "video_bitrate_kbps",
            "video_hardware_acceleration",
            "allow_guild_dms",
            "friend_request_access",
            "spoiler_display",
            "inline_media_previews",
            "render_embeds",
            "render_reactions",
            "convert_emoticons",
            "unread_badge_enabled",
            "unread_badge_customization_accounts",
            "category_collapse",
            "drafts",
            "time_format_24h",
            "favorites_muted",
            "reduced_motion",
            "sidebar_width",
            "voice_call_height",
            "emoji_picker_width",
            "emoji_picker_height",
            "remember_window_state",
            "window_state",
            "show_tray_icon",
            "colored_tray_icon",
            "dark_taskbar_badge",
            "hide_blocked_messages",
            "keep_attachments_on_empty_edit",
            "skip_mark_all_as_read_confirmation",
            "streamer_mode",
            "pause_own_screen_share_preview_on_unfocus",
            "disable_screen_share_pip_popout",
            "voice_focus_members_hidden",
            "voice_pip_corner",
            "voice_pip_width",
            "composer_show_gifs",
            "composer_show_media",
            "composer_show_stickers",
            "composer_show_emoji",
            "composer_show_send",
            "disable_stream_previews",
            "preupload_attachments",
            "sequential_file_send",
            "expression_clone_shortcuts",
            "screen_share_av1_opt_in",
            "screen_share_hevc_opt_in",
            "show_connection_volume_controls",
            "entrance_sound_scope",
            "show_voice_connection_id",
            "tray_icon_tone",
            "disable_automatic_updates",
            "show_new_device_alerts",
        ];
        assert_eq!(keys.len(), expected_keys.len());
        for key in expected_keys {
            assert!(keys.contains(&key), "{key}");
        }
        for forbidden in ["token", "password", "secret"] {
            assert!(!text.to_ascii_lowercase().contains(forbidden), "{forbidden}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn advanced_flags_and_choices_store_only_non_default_values() {
        let dir = temp_dir("advanced-prefs");
        std::fs::create_dir_all(&dir).expect("dir");
        let mut store = PrefsStore::open(dir.join(FILE_NAME));
        assert!(store.advanced_flag("accessibility-smooth-scrolling", true));
        store.set_advanced_flag("accessibility-smooth-scrolling", false, true);
        store.set_advanced_flag("chat-settings-double-click-message-actions", false, false);
        store.set_advanced_choice("advanced-svc-mode", "Single layer", "Automatic");
        store.set_advanced_choice("advanced-encoder-path", "Automatic", "Automatic");
        assert!(!store.advanced_flag("accessibility-smooth-scrolling", true));
        assert_eq!(store.data.advanced_flags.len(), 1);
        let restored = Prefs::from_value(&store.data.to_value());
        assert_eq!(restored.advanced_flags.get("accessibility-smooth-scrolling"), Some(&false));
        assert_eq!(restored.advanced_choices.get("advanced-svc-mode").map(String::as_str), Some("Single layer"));
        assert_eq!(restored.advanced_choices.len(), 1);
        store.set_advanced_flag("accessibility-smooth-scrolling", true, true);
        assert!(store.data.advanced_flags.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_and_attachment_settings_round_trip_and_default_for_legacy_files() {
        let old = Prefs::from_value(&json!({}));
        assert!(old.preupload_attachments);
        assert!(!old.sequential_file_send);
        assert!(!old.screen_share_av1_opt_in && !old.screen_share_hevc_opt_in);
        assert!(!old.show_connection_volume_controls);
        assert_eq!(old.entrance_sound_scope, "all");
        let mut changed = old.clone();
        changed.preupload_attachments = false;
        changed.sequential_file_send = true;
        changed.screen_share_av1_opt_in = true;
        changed.screen_share_hevc_opt_in = true;
        changed.show_connection_volume_controls = true;
        changed.entrance_sound_scope = "channels".to_owned();
        let restored = Prefs::from_value(&changed.to_value());
        assert!(!restored.preupload_attachments && restored.sequential_file_send);
        assert!(restored.screen_share_av1_opt_in && restored.screen_share_hevc_opt_in);
        assert!(restored.show_connection_volume_controls);
        assert_eq!(restored.entrance_sound_scope, "channels");
        let bad = Prefs::from_value(&json!({ "entrance_sound_scope": "nope" }));
        assert_eq!(bad.entrance_sound_scope, "all");
    }

    #[test]
    fn favorites_mute_defaults_off_for_legacy_files_and_round_trips() {
        let old = Prefs::from_value(&json!({ "time_format_24h": true }));
        assert!(!old.favorites_muted && old.time_format_24h);
        let mut changed = old.clone();
        changed.favorites_muted = true;
        let restored = Prefs::from_value(&changed.to_value());
        assert!(restored.favorites_muted && restored.time_format_24h);
    }

    #[test]
    fn older_prefs_default_to_no_custom_unread_badges() {
        let mut old = Prefs::from_value(&json!({ "unread_badge_enabled": true }));
        assert!(old.unread_badge_customization_accounts.is_empty());
        assert!(old.category_collapse.is_empty());
        assert!(old.drafts.is_empty());
        assert_eq!(old.streamer_mode, StreamerModePrefs::default());
        assert!(old.pause_own_screen_share_preview_on_unfocus);
        assert!(!old.disable_screen_share_pip_popout);
        assert!(!old.disable_stream_previews);
        assert!(old.show_voice_connection_id);
        assert_eq!(mask_streamer_name("tester2"), "t…");
        assert_eq!(mask_streamer_name("  홍길동  "), "홍…");
        assert_eq!(mask_streamer_name("   "), "…");
        old.unread_badge_customization_accounts.insert(Snowflake(42));
        old.category_collapse.insert(Snowflake(42), BTreeMap::from([(Snowflake(12), false)]));
        let restored = Prefs::from_value(&old.to_value());
        assert_eq!(restored.unread_badge_customization_accounts, BTreeSet::from([Snowflake(42)]));
        assert!(restored.unread_badge_enabled);
        assert_eq!(restored.category_collapse[&Snowflake(42)][&Snowflake(12)], false);
    }

    #[test]
    fn drafts_round_trip_and_drop_invalid_records() {
        let mut store = PrefsStore::default();
        let record = DraftRecord { text: "hi @Ann ".into(), tokens: vec![(3, 7, "<@5>".into())] };
        assert!(store.set_draft(Snowflake(10), Some(record.clone())));
        assert!(!store.set_draft(Snowflake(10), Some(record.clone())), "same record is not a change");
        assert!(store.set_draft(Snowflake(11), Some(DraftRecord { text: "x".into(), tokens: vec![] })));
        assert!(!store.set_draft(Snowflake(12), Some(DraftRecord::default())), "empty draft is not stored");
        let restored = Prefs::from_value(&store.data.to_value());
        assert_eq!(restored.drafts.get(&Snowflake(10)), Some(&record));
        assert_eq!(restored.drafts.len(), 2);
        assert!(store.set_draft(Snowflake(11), None));
        assert!(!store.data.drafts.contains_key(&Snowflake(11)));
        let broken = Prefs::from_value(&json!({
            "drafts": { "1": { "text": "é", "tokens": [[0, 1, "<@1>"]] }, "2": { "text": "ok" } }
        }));
        assert!(!broken.drafts.contains_key(&Snowflake(1)), "token range inside a char is dropped");
        assert_eq!(broken.drafts[&Snowflake(2)].text, "ok");
    }

    #[test]
    fn clamps_display_prefs_and_round_trips_trusted_domains() {
        let dir = temp_dir("clamp-display");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(
            &path,
            br#"{"font_size":4,"ui_zoom":999,"compact":true,"trusted_domains":["Docs.RS.","bad host","docs.rs"]}"#,
        )
        .expect("write");
        let mut store = PrefsStore::open(path.clone());
        assert_eq!(store.data.font_size, MIN_FONT_SIZE);
        assert_eq!(store.data.ui_zoom, MAX_UI_ZOOM);
        assert!(store.data.compact);
        assert_eq!(store.data.trusted_domains, vec!["docs.rs"]);

        assert!(store.add_trusted_domain("example.com"));
        assert!(!store.add_trusted_domain("EXAMPLE.COM"));
        let reloaded = PrefsStore::open(path.clone());
        assert_eq!(reloaded.data.trusted_domains, vec!["docs.rs", "example.com"]);
        store.clear_trusted_domains();
        assert!(PrefsStore::open(path).data.trusted_domains.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clamps_voice_volume_and_normalizes_empty_device() {
        let dir = temp_dir("voice-clamp");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(
            &path,
            br#"{"voice_input_device":"","voice_output_device":"   ","voice_input_volume":999,"voice_output_volume":-10}"#,
        )
        .expect("write");
        let mut store = PrefsStore::open(path.clone());
        assert_eq!(store.data.voice_input_device, None);
        assert_eq!(store.data.voice_output_device, None);
        assert_eq!(store.data.voice_input_volume, MAX_VOICE_VOLUME);
        assert_eq!(store.data.voice_output_volume, DEFAULT_VOICE_VOLUME);

        store.set_voice_input_device(Some("".to_owned()));
        store.set_voice_output_device(Some("USB Headset".to_owned()));
        store.set_voice_input_volume(999);
        store.set_voice_output_volume(0);
        let reloaded = PrefsStore::open(path);
        assert_eq!(reloaded.data.voice_input_device, None);
        assert_eq!(reloaded.data.voice_output_device.as_deref(), Some("USB Headset"));
        assert_eq!(reloaded.data.voice_input_volume, MAX_VOICE_VOLUME);
        assert_eq!(reloaded.data.voice_output_volume, MIN_VOICE_VOLUME);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reduced_motion_pref_parses_and_falls_back_to_system() {
        assert_eq!(ReducedMotionPref::from_str("system"), ReducedMotionPref::System);
        assert_eq!(ReducedMotionPref::from_str("on"), ReducedMotionPref::On);
        assert_eq!(ReducedMotionPref::from_str("off"), ReducedMotionPref::Off);
        assert_eq!(ReducedMotionPref::from_str("unknown"), ReducedMotionPref::System);
        assert_eq!(ReducedMotionPref::from_str(""), ReducedMotionPref::System);

        assert_eq!(ReducedMotionPref::System.as_str(), "system");
        assert_eq!(ReducedMotionPref::On.as_str(), "on");
        assert_eq!(ReducedMotionPref::Off.as_str(), "off");

        let dir = temp_dir("reduced-motion-fallback");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, br#"{"reduced_motion":"bogus"}"#).expect("write");
        let mut store = PrefsStore::open(path.clone());
        assert_eq!(store.data.reduced_motion, ReducedMotionPref::System);
        store.set_reduced_motion(ReducedMotionPref::On);
        assert_eq!(PrefsStore::open(path).data.reduced_motion, ReducedMotionPref::On);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clamps_and_round_trips_resize_prefs() {
        assert_eq!(snap_emoji_picker_width(200.0, 994.0), 400);
        assert_eq!(snap_emoji_picker_width(592.0, 994.0), 592);
        assert_eq!(snap_emoji_picker_width(644.0, 994.0), 640);
        assert_eq!(snap_emoji_picker_width(730.0, 994.0), 736);
        assert_eq!(snap_emoji_picker_width(1200.0, 994.0), 976);

        let dir = temp_dir("resize-clamp");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(
            &path,
            br#"{"sidebar_width":50,"voice_call_height":9999,"emoji_picker_width":650,"emoji_picker_height":100}"#,
        )
        .expect("write");
        let mut store = PrefsStore::open(path.clone());
        assert_eq!(store.data.sidebar_width, SIDEBAR_WIDTH_MIN);
        assert_eq!(store.data.voice_call_height, VOICE_CALL_HEIGHT_MAX);
        assert_eq!(store.data.emoji_picker_width, 640);
        assert_eq!(store.data.emoji_picker_height, EMOJI_PICKER_HEIGHT_MIN);

        store.set_sidebar_width(480);
        store.set_voice_call_height(590);
        store.set_emoji_picker_size(736, 686);
        let reloaded = PrefsStore::open(path);
        assert_eq!(reloaded.data.sidebar_width, 480);
        assert_eq!(reloaded.data.voice_call_height, 590);
        assert_eq!(reloaded.data.emoji_picker_width, 736);
        assert_eq!(reloaded.data.emoji_picker_height, 686);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keybinds_prefs_backwards_compat_and_round_trip() {
        let dir = temp_dir("keybinds-round-trip");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        // Legacy prefs.json without any keybinds fields loads safely with defaults.
        std::fs::write(&path, br#"{"theme":"dark","notifications":true}"#).expect("write");
        let mut store = PrefsStore::open(path.clone());
        assert!(store.data.custom_keybinds.is_empty());
        assert!(!store.data.disable_builtin_keybinds);
        assert!(store.data.disabled_builtin_actions.is_empty());

        let id1 = store.add_custom_keybind(Some("nav_quick_switcher".to_owned()), "alt-j".to_owned());
        let id2 = store.add_custom_keybind(None, "".to_owned());
        store.set_custom_keybind_action(&id2, Some("misc_search".to_owned()));
        store.set_custom_keybind_combo(&id2, "ctrl-shift-f".to_owned());
        store.set_custom_keybind_enabled(&id2, false);
        store.set_disable_builtin_keybinds(true);
        store.disable_builtin_action("nav_channel_prev");
        store.disable_builtin_action("nav_channel_prev"); // deduped

        let reloaded = PrefsStore::open(path.clone());
        assert_eq!(reloaded.data.custom_keybinds.len(), 2);
        assert_eq!(reloaded.data.custom_keybinds[0].id, id1);
        assert_eq!(reloaded.data.custom_keybinds[0].action.as_deref(), Some("nav_quick_switcher"));
        assert_eq!(reloaded.data.custom_keybinds[0].combo, "alt-j");
        assert!(reloaded.data.custom_keybinds[0].enabled);
        assert_eq!(reloaded.data.custom_keybinds[1].id, id2);
        assert_eq!(reloaded.data.custom_keybinds[1].action.as_deref(), Some("misc_search"));
        assert_eq!(reloaded.data.custom_keybinds[1].combo, "ctrl-shift-f");
        assert!(!reloaded.data.custom_keybinds[1].enabled);
        assert!(reloaded.data.disable_builtin_keybinds);
        assert_eq!(reloaded.data.disabled_builtin_actions, vec!["nav_channel_prev".to_owned()]);

        store.enable_builtin_action("nav_channel_prev");
        assert!(!store.is_builtin_action_disabled("nav_channel_prev"));
        store.remove_custom_keybind(&id1);
        assert_eq!(store.data.custom_keybinds.len(), 1);
        store.reset_all_keybinds();
        let after_reset = PrefsStore::open(path);
        assert!(after_reset.data.custom_keybinds.is_empty());
        assert!(!after_reset.data.disable_builtin_keybinds);
        assert!(after_reset.data.disabled_builtin_actions.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disable_automatic_updates_defaults_false_and_round_trips() {
        let dir = temp_dir("disable-auto-updates");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, br#"{"theme":"dark"}"#).expect("write");
        let mut store = PrefsStore::open(path.clone());
        assert!(!store.data.disable_automatic_updates);

        store.set_disable_automatic_updates(true);
        let reloaded = PrefsStore::open(path.clone());
        assert!(reloaded.data.disable_automatic_updates);

        store.set_disable_automatic_updates(false);
        let reloaded = PrefsStore::open(path);
        assert!(!reloaded.data.disable_automatic_updates);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn show_new_device_alerts_defaults_true_and_round_trips() {
        let dir = temp_dir("show-new-device-alerts");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, br#"{"theme":"dark"}"#).expect("write");
        let mut store = PrefsStore::open(path.clone());
        assert!(store.data.show_new_device_alerts);

        store.set_show_new_device_alerts(false);
        let reloaded = PrefsStore::open(path.clone());
        assert!(!reloaded.data.show_new_device_alerts);

        store.set_show_new_device_alerts(true);
        let reloaded = PrefsStore::open(path);
        assert!(reloaded.data.show_new_device_alerts);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_screen_share_codec_respects_opt_ins() {
        let dir = temp_dir("screen-share-codec-opt-ins");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(FILE_NAME);
        let mut store = PrefsStore::open(path);
        assert_eq!(store.effective_screen_share_codec(), "auto");

        store.set_advanced_choice("voice-video-screen-share-codec", "vp9", "auto");
        assert_eq!(store.effective_screen_share_codec(), "vp9");

        store.set_advanced_choice("voice-video-screen-share-codec", "av1", "auto");
        assert_eq!(store.effective_screen_share_codec(), "auto");
        store.set_screen_share_av1_opt_in(true);
        assert_eq!(store.effective_screen_share_codec(), "av1");

        store.set_advanced_choice("voice-video-screen-share-codec", "h265", "auto");
        assert_eq!(store.effective_screen_share_codec(), "auto");
        store.set_screen_share_hevc_opt_in(true);
        assert_eq!(store.effective_screen_share_codec(), "h265");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
