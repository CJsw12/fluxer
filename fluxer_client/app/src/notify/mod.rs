//! Desktop notifications for incoming messages (`Notification.ts`
//! `handleMessageCreate`, `NotificationUtils.ts`, `SoundUtils.ts`).
//!
//! The decision runs on the tokio side right after a `MESSAGE_CREATE` is
//! applied ([`notification_for`], using the core's `should_notify` with the
//! window focus and viewed channel the UI keeps in [`NotifyFocus`]); the UI
//! gets a [`Notification`] and [`Notifier`] shows the toast and plays the
//! sound through the [`Toaster`] / [`SoundPlayer`] seams (tests use fakes).
//!
//! Not ported: "a modal is open", the mature-content gate,
//! per-sound toggles, clearing shown toasts on focus/select/ack (notify-rust
//! has no remove API on Windows), notification avatars.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use fluxer_client_core::rest::UserSettingsPatch;
use fluxer_client_core::state::{
    ChannelKind, ClientState, Message, NotificationKind, RelationshipKind, Snowflake, Status,
    should_notify_with_modal,
};
use serde_json::Value;

use crate::ui::l10n;
use crate::ui::reply::{excerpt, member_name};
use crate::view_model::channel_name;

/// The OS seams; never compiled into tests so none can show a toast or
/// play a sound.
#[cfg(not(test))]
pub mod os;
pub mod entrance;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DesktopNotificationStatus {
    #[default]
    Unknown,
    Enabled,
    Disabled,
    DisabledByPolicy,
}

pub(crate) fn desktop_notification_status() -> DesktopNotificationStatus {
    #[cfg(all(target_os = "windows", not(test)))]
    return os::desktop_notification_status();
    #[cfg(not(all(target_os = "windows", not(test))))]
    DesktopNotificationStatus::Unknown
}

/// Applies the master volume to the real player (tests have none).
pub fn set_master_volume(percent: u16) {
    #[cfg(not(test))]
    os::set_master_volume(percent);
    #[cfg(test)]
    let _ = percent;
}

/// Longest toast body, in characters.
const BODY_CHARS: usize = 200;
/// Message ids remembered so a replayed `MESSAGE_CREATE` does not notify twice.
const RECENT_IDS: usize = 200;

/// Window focus, viewed channel, and modal state, written by the UI thread and
/// read by the gateway task for every `MESSAGE_CREATE`.
#[derive(Debug, Default)]
pub struct NotifyFocus {
    focused: AtomicBool,
    /// Viewed channel id; 0 = none.
    viewing: AtomicU64,
    /// Whether a true modal dialog is open (`Modal.hasModalOpen()`).
    modal_open: AtomicBool,
}

impl NotifyFocus {
    pub fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Relaxed);
    }

    pub fn set_viewing(&self, channel_id: Option<Snowflake>) {
        self.viewing.store(channel_id.map_or(0, |id| id.0), Ordering::Relaxed);
    }

    pub fn set_modal_open(&self, modal_open: bool) {
        self.modal_open.store(modal_open, Ordering::Relaxed);
    }

    pub fn focused(&self) -> bool {
        self.focused.load(Ordering::Relaxed)
    }

    pub fn viewing(&self) -> Option<Snowflake> {
        match self.viewing.load(Ordering::Relaxed) {
            0 => None,
            id => Some(Snowflake(id)),
        }
    }

    pub fn modal_open(&self) -> bool {
        self.modal_open.load(Ordering::Relaxed)
    }
}

/// Incoming friend request or accepted friend notification (`Notification.ts:467-527`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationshipNotification {
    pub user_id: Snowflake,
    pub kind: RelationshipKind,
    pub title: String,
    pub body: String,
}

/// Decides on a `RELATIONSHIP_ADD` payload `d` that was just applied to `state`.
pub fn relationship_notification_for(state: &ClientState, d: &Value) -> Option<RelationshipNotification> {
    if Status::parse(state.user_settings.status.as_deref()) == Status::Dnd {
        return None;
    }
    let user_id = d
        .get("id")
        .and_then(Value::as_str)
        .and_then(Snowflake::parse)
        .or_else(|| d.get("user").and_then(|u| u.get("id")).and_then(Value::as_str).and_then(Snowflake::parse))?;
    let kind_raw = d.get("type").and_then(Value::as_u64)? as u8;
    let kind = RelationshipKind::from_raw(kind_raw);
    if !matches!(kind, RelationshipKind::IncomingRequest | RelationshipKind::Friend) {
        return None;
    }
    let display_name = state
        .users
        .get(&user_id)
        .map(|u| {
            u.global_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&u.username)
                .to_owned()
        })
        .or_else(|| {
            let user = d.get("user")?;
            let gn = user.get("global_name").and_then(Value::as_str).filter(|s| !s.is_empty());
            let un = user.get("username").and_then(Value::as_str).filter(|s| !s.is_empty());
            gn.or(un).map(str::to_owned)
        })?;
    let (title, body) = match kind {
        RelationshipKind::IncomingRequest => (
            l10n::tr("Friend request").to_owned(),
            format!("{display_name} sent you a friend request"),
        ),
        RelationshipKind::Friend => (format!("{display_name} is now your friend!"), String::new()),
        _ => return None,
    };
    Some(RelationshipNotification { user_id, kind, title, body })
}

/// What to show for one incoming message.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub kind: NotificationKind,
    pub guild_id: Option<Snowflake>,
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub title: String,
    pub body: String,
}

/// Decides on a `MESSAGE_CREATE` payload `d` that was just applied to
/// `state`. `None`: no sound and no toast.
pub fn notification_for(
    state: &ClientState,
    d: &Value,
    focus: &NotifyFocus,
    now_ms: i64,
) -> (Option<Notification>, Option<SpeechCandidate>) {
    let message: Message = match serde_json::from_value(d.clone()) {
        Ok(message) => message,
        Err(err) => {
            tracing::debug!(%err, "MESSAGE_CREATE did not parse for notifications");
            return (None, None);
        }
    };
    let guild_id = state.channels.get(&message.channel_id).and_then(|c| c.guild_id);
    let toast = should_notify_with_modal(
        state,
        &message,
        now_ms,
        focus.focused(),
        focus.viewing(),
        focus.modal_open(),
    )
    .map(|kind| Notification {
        kind,
        guild_id,
        channel_id: message.channel_id,
        message_id: message.id,
        title: toast_title(state, &message),
        body: toast_body(state, guild_id, &message),
    });
    let explicit_tts = d.get("tts").and_then(Value::as_bool) == Some(true);
    let speech = speech_for(state, message, explicit_tts, focus.viewing(), now_ms);
    (toast, speech)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TtsNotificationMode {
    All = 0,
    Current = 1,
    #[default]
    Never = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechCandidate {
    pub message_id: Snowflake,
    pub text: String,
    viewing: bool,
    explicit: bool,
}

impl SpeechCandidate {
    pub fn should_play(&self, mode: TtsNotificationMode) -> bool {
        self.explicit || mode == TtsNotificationMode::All || (self.viewing && mode == TtsNotificationMode::Current)
    }
}

fn speech_for(
    state: &ClientState,
    message: Message,
    requested_tts: bool,
    viewing: Option<Snowflake>,
    now_ms: i64,
) -> Option<SpeechCandidate> {
    let channel = state.channels.get(&message.channel_id)?;
    let viewing = viewing == Some(channel.id);
    let explicit = requested_tts && viewing && UserSettingsPatch::enable_tts_command(&state.user_settings.raw);
    if (!explicit && state.current_user_id() == Some(message.author.id))
        || state.is_blocked(message.author.id)
        || !state.can_view_channel(channel.id)
        || state.is_guild_muted(channel.guild_id, now_ms)
        || state.is_channel_muted(channel.guild_id, channel.id, now_ms)
        || channel.parent_id.is_some_and(|id| state.is_channel_muted(channel.guild_id, id, now_ms))
    {
        return None;
    }
    let text = if message.content.trim().is_empty() {
        toast_body(state, channel.guild_id, &message)
    } else {
        message.content
    };
    Some(SpeechCandidate { message_id: message.id, text, viewing, explicit })
}

/// `author #channel (guild)` in guilds, `author (group)` in group DMs and
/// the author alone in DMs. The author is the member nick when known.
pub fn toast_title(state: &ClientState, message: &Message) -> String {
    let Some(channel) = state.channels.get(&message.channel_id) else {
        return message.author.display_name().to_owned();
    };
    let author = member_name(state, channel.guild_id, &message.author);
    match (channel.kind, channel.guild_id) {
        (ChannelKind::Dm, _) => author,
        (ChannelKind::GroupDm, _) => format!("{author} ({})", channel_name(channel)),
        (_, Some(guild_id)) => {
            let name = channel.name.clone().unwrap_or_default();
            match state.guilds.get(&guild_id) {
                Some(guild) => format!("{author} #{name} ({})", guild.name),
                None => format!("{author} #{name}"),
            }
        }
        (_, None) => author,
    }
}

/// One-line plain-text excerpt: mentions, channels, roles and custom
/// emoji in readable form; "Sent an attachment" for a file-only message.
pub fn toast_body(state: &ClientState, guild_id: Option<Snowflake>, message: &Message) -> String {
    let text = plain_text(state, guild_id, message);
    let body = excerpt(&text, BODY_CHARS);
    if !body.is_empty() {
        return body;
    }
    match message.attachments.len() {
        0 if !message.embeds.is_empty() => l10n::tr_args(
            "{length, plural, one {# embed} other {# embeds}}",
            &[("length", &message.embeds.len().to_string())],
        ),
        0 => String::new(),
        1 => l10n::tr("Sent an attachment"),
        n => format!("Sent {n} attachments"),
    }
}

/// `hideSpoilers` of the plain-text renderer: every `||…||` span
/// (non-greedy, may span lines) becomes `█████`, so a spoiler never shows
/// in the OS notification centre.
pub fn hide_spoilers(content: &str) -> String {
    const HIDDEN: &str = "█████";
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(open) = rest.find("||") {
        let body = &rest[open + 2..];
        let Some(close) = body.find("||") else { break };
        out.push_str(&rest[..open]);
        if close == 0 {
            // `||||` is not a spoiler.
            out.push_str("||||");
        } else {
            out.push_str(HIDDEN);
        }
        rest = &body[close + 2..];
    }
    out.push_str(rest);
    out
}

/// `content` with spoilers hidden and `<@id>`, `<@!id>`, `<@&id>`, `<#id>`
/// and `<:name:id>` tokens replaced by `@name`, `@role`, `#channel` and
/// `:name:`.
fn plain_text(state: &ClientState, guild_id: Option<Snowflake>, message: &Message) -> String {
    let hidden = hide_spoilers(&message.content);
    let content = &hidden;
    let mut out = String::with_capacity(content.len());
    let mut rest = content.as_str();
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            out.push_str(&rest[start..]);
            return out;
        };
        match resolve_token(state, guild_id, message, &after[..end]) {
            Some(text) => out.push_str(&text),
            None => out.push_str(&rest[start..start + end + 2]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn resolve_token(state: &ClientState, guild_id: Option<Snowflake>, message: &Message, token: &str) -> Option<String> {
    let id = |s: &str| s.parse::<u64>().ok().map(Snowflake);
    if let Some(role) = token.strip_prefix("@&") {
        let role = id(role)?;
        let name = guild_id
            .and_then(|g| state.guilds.get(&g))
            .and_then(|g| g.roles.get(&role))
            .map_or_else(|| l10n::tr("deleted-role"), |r| r.name.clone());
        return Some(format!("@{name}"));
    }
    if let Some(user) = token.strip_prefix('@') {
        let user = id(user.trim_start_matches('!'))?;
        let name = message
            .mentions
            .iter()
            .find(|u| u.id == user)
            .map_or_else(|| l10n::tr("unknown user"), |u| member_name(state, guild_id, u));
        return Some(format!("@{name}"));
    }
    if let Some(channel) = token.strip_prefix('#') {
        let channel = id(channel)?;
        let name = state.channels.get(&channel).map_or_else(|| l10n::tr("deleted-channel"), channel_name);
        return Some(format!("#{name}"));
    }
    // `:name:id` / `a:name:id` custom emoji.
    let emoji = token.strip_prefix("a:").or_else(|| token.strip_prefix(':'))?;
    let (name, emoji_id) = emoji.split_once(':')?;
    id(emoji_id)?;
    Some(format!(":{name}:"))
}

/// The bundled sounds (`SoundUtils.ts`; DMs reuse the message sound).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    Message,
    DirectMessage,
    SameChannel,
    Mute,
    Unmute,
    Deaf,
    Undeaf,
    UserJoin,
    UserLeave,
    VoiceDisconnect,
    ScreenShareStart,
    ScreenShareStop,
    ViewerJoin,
    ViewerLeave,
    IncomingRing,
}

impl Sound {
    /// The id of this sound's switch in the notification settings, if it has one.
    pub fn setting_id(self) -> Option<&'static str> {
        Some(match self {
            Self::Mute => "mute",
            Self::Unmute => "unmute",
            Self::Deaf => "deaf",
            Self::Undeaf => "undeaf",
            Self::UserJoin => "user_join",
            Self::UserLeave => "user_leave",
            Self::ScreenShareStart => "stream_start",
            Self::ScreenShareStop => "stream_end",
            Self::ViewerJoin => "viewer_join",
            Self::ViewerLeave => "viewer_leave",
            Self::IncomingRing => "incoming_ring",
            Self::Message | Self::DirectMessage | Self::SameChannel | Self::VoiceDisconnect => return None,
        })
    }

    /// Stable identifier used as the filename stem in `custom_sounds/<id>.<ext>`.
    pub fn custom_sound_id(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::DirectMessage => "direct_message",
            Self::SameChannel => "same_channel_message",
            Self::Mute => "mute",
            Self::Unmute => "unmute",
            Self::Deaf => "deaf",
            Self::Undeaf => "undeaf",
            Self::UserJoin => "user_join",
            Self::UserLeave => "user_leave",
            Self::VoiceDisconnect => "voice_disconnect",
            Self::ScreenShareStart => "stream_start",
            Self::ScreenShareStop => "stream_end",
            Self::ViewerJoin => "viewer_join",
            Self::ViewerLeave => "viewer_leave",
            Self::IncomingRing => "incoming_ring",
        }
    }
}

/// The bundled sound behind a notification settings row id, if there is one.
pub fn sound_for_setting_id(id: &str) -> Option<Sound> {
    Some(match id {
        "message" => Sound::Message,
        "direct_message" => Sound::DirectMessage,
        "same_channel_message" => Sound::SameChannel,
        "mute" => Sound::Mute,
        "unmute" => Sound::Unmute,
        "deaf" => Sound::Deaf,
        "undeaf" => Sound::Undeaf,
        "user_join" => Sound::UserJoin,
        "user_leave" => Sound::UserLeave,
        "stream_start" => Sound::ScreenShareStart,
        "stream_end" => Sound::ScreenShareStop,
        "viewer_join" => Sound::ViewerJoin,
        "viewer_leave" => Sound::ViewerLeave,
        "incoming_ring" => Sound::IncomingRing,
        _ => return None,
    })
}

/// A toast to show; clicking it opens `channel_id` and jumps to `message_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub guild_id: Option<Snowflake>,
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub title: String,
    pub body: String,
}

/// Shows desktop toasts (`os::OsToaster` in the app).
pub trait Toaster {
    fn show(&self, toast: Toast);
    fn show_relationship(&self, title: String, body: String, _open_pending: bool) {
        self.show(Toast {
            guild_id: None,
            channel_id: Snowflake(0),
            message_id: Snowflake(0),
            title,
            body,
        });
    }
}

/// Plays a notification sound (`os::RodioPlayer` in the app).
pub trait SoundPlayer {
    fn play(&self, sound: Sound);
    fn play_scaled(&self, sound: Sound, volume_percent: u16) {
        if volume_percent > 0 {
            self.play(sound);
        }
    }
    fn start_loop(&self, _sound: Sound) {}
    fn stop_loop(&self) {}
}

/// Shows nothing (tests, and before the OS seams are set).
#[cfg(test)]
pub struct Silent;

#[cfg(test)]
impl Toaster for Silent {
    fn show(&self, _: Toast) {}
}

#[cfg(test)]
impl SoundPlayer for Silent {
    fn play(&self, _: Sound) {}
}

/// What [`Notifier::handle`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Disabled, or the message was already notified.
    Nothing,
    SoundOnly,
    Toast,
}

/// Shows notifications through the OS seams, with the in-memory toggle and
/// the notified-id dedupe.
pub struct Notifier {
    toaster: Box<dyn Toaster>,
    sounds: Box<dyn SoundPlayer>,
    /// The header's bell toggle and settings switch: toasts (and sounds when enabled).
    pub enabled: bool,
    pub(crate) desktop_status: DesktopNotificationStatus,
    /// Separate settings switch gating notification sounds.
    pub sounds_enabled: bool,
    /// Streamer mode gate suppressing app sound effects (`shouldDisableSounds`).
    pub streamer_disable_sounds: bool,
    /// Streamer mode gate suppressing desktop notification toasts (`shouldDisableNotifications`).
    pub streamer_disable_notifications: bool,
    /// Settings ids (`Sound::setting_id`) of sounds switched off individually.
    pub disabled_sounds: std::collections::HashSet<String>,
    /// Sound requests handed to the player and the newest one (measurement probe counter).
    pub sounds_requested: u32,
    pub last_sound: Option<Sound>,
    ringing: bool,
    voice_gate: voice_sounds::CooldownGate,
    recent: VecDeque<Snowflake>,
    recent_relationships: VecDeque<String>,
}

impl Notifier {
    pub fn new(toaster: Box<dyn Toaster>, sounds: Box<dyn SoundPlayer>) -> Self {
        Self {
            toaster,
            sounds,
            enabled: true,
            desktop_status: DesktopNotificationStatus::Unknown,
            sounds_enabled: true,
            streamer_disable_sounds: false,
            streamer_disable_notifications: false,
            disabled_sounds: std::collections::HashSet::new(),
            sounds_requested: 0,
            last_sound: None,
            ringing: false,
            voice_gate: voice_sounds::CooldownGate::default(),
            recent: VecDeque::new(),
            recent_relationships: VecDeque::new(),
        }
    }

    pub fn sync_streamer_mode(&mut self, streamer: &crate::prefs::StreamerModePrefs) {
        self.streamer_disable_sounds = streamer.should_disable_sounds();
        self.streamer_disable_notifications = streamer.should_disable_notifications();
        if self.streamer_disable_sounds {
            self.stop_incoming_ring();
        }
    }

    /// Starts looping the incoming-call ringtone unless sounds or `incoming_ring` are disabled.
    pub fn start_incoming_ring(&mut self) -> bool {
        if !self.sounds_enabled || self.streamer_disable_sounds || self.disabled_sounds.contains("incoming_ring") {
            self.stop_incoming_ring();
            return false;
        }
        if self.ringing {
            return true;
        }
        self.ringing = true;
        self.sounds_requested = self.sounds_requested.saturating_add(1);
        self.last_sound = Some(Sound::IncomingRing);
        self.sounds.start_loop(Sound::IncomingRing);
        true
    }

    /// Stops the looping incoming-call ringtone if it is currently playing.
    pub fn stop_incoming_ring(&mut self) {
        if self.ringing {
            self.ringing = false;
            self.sounds.stop_loop();
        }
    }

    pub fn is_ringing(&self) -> bool {
        self.ringing
    }

    /// Flips one sound's switch from the notification settings (`Sound::setting_id`).
    pub fn set_sound_enabled(&mut self, id: &str, enabled: bool) {
        if enabled {
            self.disabled_sounds.remove(id);
        } else {
            self.disabled_sounds.insert(id.to_owned());
        }
    }

    /// Plays `sound` for the settings "Preview sound" link: the sound switches
    /// do not apply, the master volume does.
    pub fn preview(&mut self, sound: Sound) {
        self.play(sound);
    }

    fn play(&mut self, sound: Sound) {
        self.sounds_requested = self.sounds_requested.saturating_add(1);
        self.last_sound = Some(sound);
        self.sounds.play(sound);
    }

    /// Plays a voice/screen-share sound unless sounds are off or its
    /// cooldown group played too recently (toasts and the bell toggle do not apply).
    pub fn play_voice(&mut self, sound: Sound, now: std::time::Instant) -> bool {
        self.play_voice_scaled(sound, 100, now)
    }

    /// Plays a voice/screen-share sound scaled by `volume_percent` (0 skips playback).
    pub fn play_voice_scaled(&mut self, sound: Sound, volume_percent: u16, now: std::time::Instant) -> bool {
        if volume_percent == 0
            || !self.sounds_enabled
            || self.streamer_disable_sounds
            || sound.setting_id().is_some_and(|id| self.disabled_sounds.contains(id))
            || !self.voice_gate.allow(sound, now)
        {
            return false;
        }
        self.sounds_requested = self.sounds_requested.saturating_add(1);
        self.last_sound = Some(sound);
        self.sounds.play_scaled(sound, volume_percent);
        true
    }

    /// Plays the sound and shows the toast `n` asks for.
    pub fn handle(&mut self, n: &Notification) -> Outcome {
        if !self.enabled || self.recent.contains(&n.message_id) {
            return Outcome::Nothing;
        }
        let allow_sounds = self.sounds_enabled && !self.streamer_disable_sounds;
        if n.kind == NotificationKind::SameChannelSound
            && (!allow_sounds || self.disabled_sounds.contains("same_channel_message"))
        {
            return Outcome::Nothing;
        }
        if self.recent.len() == RECENT_IDS {
            self.recent.pop_front();
        }
        self.recent.push_back(n.message_id);
        if n.kind == NotificationKind::SameChannelSound {
            self.play(Sound::SameChannel);
            return Outcome::SoundOnly;
        }
        let (message_sound, sound_kind) = if matches!(
            n.kind,
            NotificationKind::DirectMessage | NotificationKind::ObscuredDirectMessage
        ) || n.guild_id.is_none()
        {
            ("direct_message", Sound::DirectMessage)
        } else {
            ("message", Sound::Message)
        };
        let played_sound = allow_sounds && !self.disabled_sounds.contains(message_sound);
        if played_sound {
            self.play(sound_kind);
        }
        if matches!(
            n.kind,
            NotificationKind::ObscuredMessage | NotificationKind::ObscuredDirectMessage
        ) || self.streamer_disable_notifications
        {
            return if played_sound { Outcome::SoundOnly } else { Outcome::Nothing };
        }
        self.toaster.show(Toast {
            guild_id: n.guild_id,
            channel_id: n.channel_id,
            message_id: n.message_id,
            title: n.title.clone(),
            body: n.body.clone(),
        });
        Outcome::Toast
    }

    /// Plays `Sound::Message` and shows an OS toast for an incoming friend request or acceptance.
    pub fn handle_relationship(&mut self, n: &RelationshipNotification) -> Outcome {
        if !self.enabled {
            return Outcome::Nothing;
        }
        let cache_key = format!("relationship_{:?}_{}", n.kind, n.user_id.0);
        if self.recent_relationships.contains(&cache_key) {
            return Outcome::Nothing;
        }
        if self.recent_relationships.len() == RECENT_IDS {
            self.recent_relationships.pop_front();
        }
        self.recent_relationships.push_back(cache_key);
        let allow_sounds = self.sounds_enabled && !self.streamer_disable_sounds;
        let played_sound = allow_sounds && !self.disabled_sounds.contains("message");
        if played_sound {
            self.play(Sound::Message);
        }
        if self.streamer_disable_notifications {
            return if played_sound { Outcome::SoundOnly } else { Outcome::Nothing };
        }
        let open_pending = n.kind == RelationshipKind::IncomingRequest;
        self.toaster
            .show_relationship(n.title.clone(), n.body.clone(), open_pending);
        Outcome::Toast
    }
}

pub mod custom_sounds;
pub mod voice_sounds;

#[cfg(test)]
pub(crate) mod tests;
