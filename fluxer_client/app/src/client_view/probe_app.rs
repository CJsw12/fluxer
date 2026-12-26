//! Parity-probe commands that need the live view (`probe_app` IPC, `FLUXER_PARITY_PROBE=1` only):
//! composer text, submit, attachments, forced gateway reconnect, forced window focus and a state
//! readout. The scenario runner (`tools/parity_lab/scenario.py`) drives them.

use std::collections::VecDeque;
use std::path::PathBuf;

use fluxer_client_core::state::ChannelKind;
use serde_json::{Value, json};

use gpui_kit::component::WindowExt as _;

use super::*;
use crate::notify::{Notification, Outcome};
use crate::ui::overlay::Overlay;

/// How many notification records the probe keeps.
const NOTIFICATION_LOG: usize = 16;

/// Probe-only bookkeeping on the view.
#[derive(Default)]
pub(crate) struct ProbeLog {
    /// `Some(false)` keeps the window "unfocused" for notification decisions regardless of the OS.
    pub(crate) focus_override: Option<bool>,
    pub(crate) gateway_reconnects: u32,
    pub(crate) gateway_readies: u32,
    pub(crate) notifications: VecDeque<Value>,
    tts_notifications: u64,
    last_tts_message_id: Option<Snowflake>,
    danger_rest: Option<tokio::sync::oneshot::Receiver<Result<Value, fluxer_client_core::rest::RestError>>>,
    notification_rest: Option<tokio::sync::oneshot::Receiver<Result<Value, fluxer_client_core::rest::RestError>>>,
}

impl ProbeLog {
    pub(crate) fn record_narration(&mut self, id: Snowflake) {
        if crate::parity_probe::enabled() {
            self.tts_notifications += 1;
            self.last_tts_message_id = Some(id);
        }
    }

    pub(crate) fn record_gateway(&mut self, status: &GatewayStatus) {
        match status {
            GatewayStatus::Ready => self.gateway_readies += 1,
            GatewayStatus::Reconnecting { .. } => self.gateway_reconnects += 1,
            _ => {}
        }
    }

    pub(crate) fn record_notification(&mut self, n: &Notification, outcome: Outcome, window_active: bool) {
        if self.notifications.len() == NOTIFICATION_LOG {
            self.notifications.pop_front();
        }
        self.notifications.push_back(json!({
            "channel_id": n.channel_id.0.to_string(),
            "message_id": n.message_id.0.to_string(),
            "title": n.title,
            "body": n.body,
            "kind": format!("{:?}", n.kind),
            "outcome": format!("{outcome:?}"),
            "window_active": window_active,
        }));
    }
}

impl ClientView {
    /// Runs one probe command and returns its JSON reply (`ok` plus fields).
    pub(crate) fn probe_app(&mut self, cmd: &str, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Value {
        match cmd {
            "danger_rest" => {
                if self.probe.danger_rest.is_some() {
                    return json!({"ok": false, "error": "danger REST result pending"});
                }
                let (Some(guild), Some(action)) = (
                    args.get("guild").and_then(Value::as_str).and_then(Snowflake::parse),
                    args.get("action").and_then(Value::as_str),
                ) else {
                    return json!({"ok": false, "error": "guild and action required"});
                };
                let original = args.get("original").and_then(Value::as_str).and_then(|value| value.parse().ok());
                self.probe.danger_rest = self.backend.start_danger_probe(guild, action, original);
                json!({"ok": self.probe.danger_rest.is_some()})
            }
            "notification_rest" => {
                if self.probe.notification_rest.is_some() {
                    return json!({"ok": false, "error": "notification REST result pending"});
                }
                let (Some(guild), Some(action)) = (
                    args.get("guild").and_then(Value::as_str).and_then(Snowflake::parse),
                    args.get("action").and_then(Value::as_str),
                ) else {
                    return json!({"ok": false, "error": "guild and action required"});
                };
                self.probe.notification_rest =
                    self.backend.start_notification_probe(guild, action, args.get("overrides").cloned());
                json!({"ok": self.probe.notification_rest.is_some()})
            }
            "notification_write_pending" => {
                let guild = args.get("guild").and_then(Value::as_str).and_then(Snowflake::parse);
                json!({"ok": true, "pending": self.backend.channel_override_write_pending(guild)})
            }
            "danger_rest_result" | "notification_rest_result" => {
                use tokio::sync::oneshot::error::TryRecvError;
                let slot = if cmd == "danger_rest_result" {
                    &mut self.probe.danger_rest
                } else {
                    &mut self.probe.notification_rest
                };
                let Some(rx) = slot else {
                    return json!({"ok": false, "error": "no REST request"});
                };
                let result = match rx.try_recv() {
                    Ok(Ok(value)) => json!({"ok": true, "value": value}),
                    Ok(Err(err)) => json!({"ok": false, "error": err.to_string()}),
                    Err(TryRecvError::Empty) => return json!({"ok": true, "pending": true}),
                    Err(TryRecvError::Closed) => json!({"ok": false, "error": "REST request failed"}),
                };
                *slot = None;
                result
            }
            "state" => {
                let mut state = self.probe_state(args, cx);
                // Alert dialogs (delete / pin confirm) live in the gpui-kit Root, outside `Overlay`.
                state["dialog_open"] = json!(window.has_active_dialog(cx));
                state["user_avatar_url"] = json!(self.user.as_ref().and_then(|u| u.avatar_url.as_ref().map(|s| s.to_string())));
                state
            }
            "caches" => {
                let (windows, outgoing, parked) = self.backend.state().messages.cache_stats();
                let images = crate::ui::embed::image_cache(cx).read(cx);
                let (image_pixels, image_bytes) = images.pixel_stats();
                json!({
                    "ok": true,
                    "windows": windows,
                    "outgoing": outgoing,
                    "parked": parked,
                    "profile_cache": self.profile_cache.len(),
                    "image_entries": images.len(),
                    "image_pixels": image_pixels,
                    "image_bytes": image_bytes,
                    "renders": crate::parity_probe::render_count(),
                })
            }
            "mute_dm_15m" => {
                let Some(channel) = args.get("channel_id").and_then(Value::as_str).and_then(Snowflake::parse) else {
                    return json!({"ok": false, "error": "DM channel_id required"});
                };
                let is_dm = self.backend.state().channels.get(&channel).is_some_and(|c| c.kind == ChannelKind::Dm);
                if self.selected_channel != Some(channel) || !is_dm {
                    return json!({"ok": false, "error": "requested DM is not open"});
                }
                self.backend.set_channel_muted_until(None, channel, Some(900_000));
                json!({"ok": true})
            }
            "inject_error_modal" => {
                // Opens one of the official small error modals without a server failure.
                use crate::backend::ErrorModalKind;
                let kind = match args.get("kind").and_then(Value::as_str) {
                    Some("send") => ErrorModalKind::SendFailed { attachments: false },
                    Some("send_attachments") => ErrorModalKind::SendFailed { attachments: true },
                    Some("edit") => ErrorModalKind::EditTooQuick {
                        retry_after_secs: args.get("retry_after").and_then(Value::as_u64),
                    },
                    Some("pin") => ErrorModalKind::PinFailed { unpin: false, dm_restricted: false },
                    Some("unpin_dm") => ErrorModalKind::PinFailed { unpin: true, dm_restricted: true },
                    Some("entrance_full") => ErrorModalKind::EntranceSoundLibraryFull { max: 8 },
                    Some("entrance_large") => ErrorModalKind::EntranceSoundRejected { too_large: true },
                    Some("entrance_type") => ErrorModalKind::EntranceSoundRejected { too_large: false },
                    _ => {
                        return json!({"ok": false, "error": "kind: send|send_attachments|edit|pin|unpin_dm|entrance_full|entrance_large|entrance_type"});
                    }
                };
                self.handle_events(vec![UiEvent::ErrorModal(kind)], cx);
                json!({"ok": true})
            }
            "picker_set" => {
                // Fills the open expression picker's search input (the key IPC sends no text input).
                let Some(text) = args.get("text").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "text missing"});
                };
                let Overlay::EmojiPicker(picker) = &self.overlay else {
                    return json!({"ok": false, "error": "expression picker not open"});
                };
                let input = picker.input.clone();
                input.update(cx, |s, cx| s.set_value(text, window, cx));
                self.emoji_picker_query_changed(cx);
                json!({"ok": true})
            }
            "type" => {
                // Puts text into the input the user would be typing in: the open expression picker, then the
                // open search panel, else the composer (no real keyboard, same `set_value` path as the others).
                let Some(text) = args.get("text").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "text missing"});
                };
                if let Overlay::EmojiPicker(picker) = &self.overlay {
                    let input = picker.input.clone();
                    input.update(cx, |s, cx| s.set_value(text, window, cx));
                    self.emoji_picker_query_changed(cx);
                    cx.notify();
                    return json!({"ok": true, "target": "picker"});
                }
                if let Overlay::CreateThread(modal) = &self.overlay {
                    let input = modal.name_input.clone();
                    input.update(cx, |s, cx| s.set_value(text, window, cx));
                    cx.notify();
                    return json!({"ok": true, "target": "create_thread"});
                }
                if let Some(input) = self.thread_panel.as_ref().map(|p| p.composer.clone()) {
                    input.update(cx, |s, cx| s.set_value(text, window, cx));
                    cx.notify();
                    return json!({"ok": true, "target": "thread_composer"});
                }
                if let Some(input) = self.search.as_ref().map(|p| p.input.clone()) {
                    input.update(cx, |s, cx| s.set_value(text, window, cx));
                    cx.notify();
                    return json!({"ok": true, "target": "search"});
                }
                self.set_composer(text.to_owned(), window, cx);
                cx.notify();
                json!({"ok": true, "target": "composer"})
            }
            "set_text" => {
                let Some(text) = args.get("text").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "text missing"});
                };
                self.set_composer(text.to_owned(), window, cx);
                cx.notify();
                json!({"ok": true})
            }
            "submit" => {
                self.submit(window, cx);
                json!({"ok": true})
            }
            "search_set" => {
                // Fills the open search panel's input (the key IPC sends no text input, like `set_text` for the composer).
                let Some(text) = args.get("text").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "text missing"});
                };
                let Some(input) = self.search.as_ref().map(|p| p.input.clone()) else {
                    return json!({"ok": false, "error": "search panel not open"});
                };
                input.update(cx, |s, cx| s.set_value(text, window, cx));
                cx.notify();
                json!({"ok": true})
            }
            "emoji_search" => {
                // Fills the open emoji picker's search input (the key IPC sends no text input).
                let Some(text) = args.get("text").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "text missing"});
                };
                let Overlay::EmojiPicker(picker) = &self.overlay else {
                    return json!({"ok": false, "error": "emoji picker not open"});
                };
                let input = picker.input.clone();
                input.update(cx, |s, cx| s.set_value(text, window, cx));
                // `set_value` may not emit the Change event the picker listens to: run the same query handler directly.
                self.emoji_picker_query_changed(cx);
                cx.notify();
                json!({"ok": true})
            }
            "jump_to_present" => {
                // Same call as the "Jump to present" bar (`render_jump_to_present`).
                self.jump_to_present(cx);
                json!({"ok": true})
            }
            "toggle_pin" => {
                // Same call as the message menu's Pin/Unpin (`MessageAction::PinNow`): the owner account is the Rust client.
                let (Some(channel), Some(message), Some(pin)) = (
                    self.selected_channel,
                    args.get("message_id").and_then(Value::as_str).and_then(Snowflake::parse),
                    args.get("pin").and_then(Value::as_bool),
                ) else {
                    return json!({"ok": false, "error": "need an open channel, message_id and pin"});
                };
                let changed = self.backend.toggle_pin(channel, message, pin);
                json!({"ok": true, "changed": changed})
            }
            "search_jump" => {
                // Same call as clicking a search result card (`search_panel.rs`): jump to hit `index`.
                let index = args.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let hit = self.search.as_ref().and_then(|p| p.hits.get(index)).map(|h| (h.guild_id, h.channel_id, h.message_id, h.jumpable));
                match hit {
                    Some((guild, channel, message, true)) => {
                        self.jump_to_channel_message(guild, channel, message, cx);
                        json!({"ok": true, "message_id": message.0.to_string()})
                    }
                    Some(_) => json!({"ok": false, "error": "hit is not jumpable"}),
                    None => json!({"ok": false, "error": "no such search hit"}),
                }
            }
            "attach" => {
                let paths: Vec<PathBuf> = args
                    .get("paths")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(PathBuf::from).collect())
                    .unwrap_or_default();
                if paths.is_empty() {
                    return json!({"ok": false, "error": "paths missing"});
                }
                self.add_paths(&paths, cx);
                let queued = self.selected_channel.map_or(0, |c| self.attachments.files(c).len());
                json!({"ok": true, "queued": queued, "error": self.error.as_ref().map(ToString::to_string)})
            }
            "modal_set" => {
                // Fills a text field of the open channel modal (`field`: `name` | `topic`; the roles/permissions modal has `name`).
                let field = args.get("field").and_then(Value::as_str).unwrap_or("name");
                let Some(text) = args.get("text").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "text missing"});
                };
                if matches!(field, "user_limit" | "bitrate") && matches!(self.overlay, Overlay::EditChannel(_)) {
                    // Same handlers as the voice-settings chips of the edit-channel modal (kbps for `bitrate`).
                    let Ok(n) = text.trim().parse::<u32>() else {
                        return json!({"ok": false, "error": "number expected"});
                    };
                    if field == "user_limit" {
                        self.set_edit_channel_user_limit(n, cx);
                    } else {
                        self.set_edit_channel_bitrate(n, cx);
                    }
                    return json!({"ok": true});
                }
                let input = match (&self.overlay, field) {
                    (Overlay::CreateGuild(m), "name") => Some(m.name_input.clone()),
                    (Overlay::CreateChannel(m), "name") => Some(m.name_input.clone()),
                    (Overlay::EditChannel(m), "name") => Some(m.name_input.clone()),
                    (Overlay::EditChannel(m), "topic") => m.topic_input.clone(),
                    (Overlay::Access(m), "name") => Some(m.name_input()),
                    (Overlay::Access(m), "color") => Some(m.color_input()),
                    (Overlay::GuildMembers(m), "search") => Some(m.search_input.clone()),
                    (Overlay::GuildOverview(m), "name") => Some(m.name_input.clone()),
                    (Overlay::GuildOverview(m), "owner_search") => Some(m.owner_search_input.clone()),
                    (Overlay::InviteMembers(m), "age") => Some(m.age_input.clone()),
                    (Overlay::InviteMembers(m), "uses") => Some(m.uses_input.clone()),
                    _ => None,
                };
                let Some(input) = input else {
                    return json!({"ok": false, "error": "no such field in the open modal"});
                };
                input.update(cx, |s, cx| s.set_value(text, window, cx));
                cx.notify();
                json!({"ok": true})
            }
            "add_friend_set" => {
                // Fills the Friends -> Add friend input (and submits when `submit` is true).
                let Some(text) = args.get("text").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "text missing"});
                };
                self.add_friend_input.update(cx, |s, cx| s.set_value(text, window, cx));
                if args.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    self.submit_add_friend(cx);
                }
                cx.notify();
                json!({"ok": true})
            }
            "gdm_pick" => {
                // Create-group-DM modal: picks `user_id` (same handler as a row click); `submit` presses Create.
                let Some(uid) = args.get("user_id").and_then(Value::as_str).and_then(Snowflake::parse) else {
                    return json!({"ok": false, "error": "user_id missing"});
                };
                if !matches!(self.overlay, Overlay::CreateGroupDm(_)) {
                    return json!({"ok": false, "error": "create group DM modal is not open"});
                }
                self.toggle_group_dm_pick(uid, cx);
                if args.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    self.submit_create_group_dm(cx);
                }
                json!({"ok": true})
            }
            "modal_submit" => {
                match self.overlay {
                    Overlay::CreateGuild(_) => self.submit_create_guild(cx),
                    Overlay::CreateChannel(_) => self.submit_create_channel(window, cx),
                    Overlay::EditChannel(_) => self.submit_edit_channel(cx),
                    Overlay::ImageCrop(_) => self.finish_image_crop(false, window, cx),
                    Overlay::GuildOverview(_) => self.submit_guild_overview(cx),
                    _ => return json!({"ok": false, "error": "no submittable modal open"}),
                }
                json!({"ok": true})
            }
            "modal_set_icon" => {
                let Some(path_str) = args.get("path").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "path missing"});
                };
                let path = PathBuf::from(path_str);
                let result = match self.overlay {
                    Overlay::CreateGuild(_) => self.open_create_guild_icon_from_path(&path, window, cx),
                    Overlay::Settings(_) => self.open_user_avatar_from_path(&path, window, cx),
                    Overlay::GuildOverview(_) => {
                        let target = match args.get("target").and_then(Value::as_str) {
                            Some("banner") => crate::ui::image_crop::CropTarget::GuildBanner,
                            Some("splash") => crate::ui::image_crop::CropTarget::GuildSplash,
                            Some("embed_splash") => crate::ui::image_crop::CropTarget::GuildEmbedSplash,
                            _ => crate::ui::image_crop::CropTarget::CreateGuildIcon,
                        };
                        self.open_image_crop_from_path(&path, target, window, cx)
                    }
                    _ => Err("neither CreateGuild, Settings nor GuildOverview modal is open".to_owned()),
                };
                match result {
                    Ok(()) => json!({"ok": true}),
                    Err(err) => json!({"ok": false, "error": err}),
                }
            }
            "overview_asset_remove" => {
                let target = match args.get("target").and_then(Value::as_str) {
                    Some("banner") => crate::ui::image_crop::CropTarget::GuildBanner,
                    Some("splash") => crate::ui::image_crop::CropTarget::GuildSplash,
                    Some("embed_splash") => crate::ui::image_crop::CropTarget::GuildEmbedSplash,
                    _ => return json!({"ok": false, "error": "target must be banner|splash|embed_splash"}),
                };
                if !matches!(self.overlay, Overlay::GuildOverview(_)) {
                    return json!({"ok": false, "error": "guild overview not open"});
                }
                self.remove_guild_overview_asset(target, cx);
                json!({"ok": true})
            }
            "crop_adjust" => {
                if !matches!(self.overlay, Overlay::ImageCrop(_)) {
                    return json!({"ok": false, "error": "image crop modal not open"});
                }
                if let Some(z) = args.get("zoom").and_then(Value::as_f64) {
                    self.set_crop_zoom(z as f32, cx);
                }
                if let Overlay::ImageCrop(m) = &mut self.overlay {
                    if let Some(dx) = args.get("offset_x").and_then(Value::as_f64) {
                        m.params.offset_x = dx as f32;
                    }
                    if let Some(dy) = args.get("offset_y").and_then(Value::as_f64) {
                        m.params.offset_y = dy as f32;
                    }
                    m.clamp_offsets();
                }
                if args.get("rotate").and_then(Value::as_bool).unwrap_or(false) {
                    self.rotate_crop_clockwise(cx);
                }
                cx.notify();
                json!({"ok": true})
            }
            "window_minimize" => {
                // Same path as the close button with the tray active (`main.rs` close handler).
                window.minimize_window();
                json!({"ok": true})
            }
            "window_show" => {
                // Same call as `TrayAction::ShowWindow` in `tray.rs`.
                window.activate_window();
                json!({"ok": true, "window_active": window.is_window_active()})
            }
            "window_tray_state" => {
                let prefs = &self.prefs.data;
                json!({
                    "ok": true,
                    "shown": crate::tray::window_shown(window),
                    "minimize_to_tray": prefs.minimize_to_tray,
                    "start_minimized": prefs.start_minimized,
                    "hide_on_login": crate::tray::should_start_hidden(true, prefs.start_minimized),
                    "hide_on_manual_launch": crate::tray::should_start_hidden(false, prefs.start_minimized),
                })
            }
            "autostart" => {
                // The settings switch path (`AutostartChanged`) with OS integration forced on for this call only:
                // the measured client runs with `--no-os-integration`, which turns the registry write into a no-op.
                let Some(on) = args.get("on").and_then(Value::as_bool) else {
                    return json!({"ok": false, "error": "on missing"});
                };
                crate::platform::set_os_integration_enabled(true);
                self.apply_settings_effect(crate::settings_model::SettingsEffect::AutostartChanged(on), window, cx);
                crate::platform::set_os_integration_enabled(false);
                json!({"ok": true, "pref": self.prefs.data.autostart, "error": self.error.as_ref().map(ToString::to_string)})
            }
            "reconnect" => {
                // `hold_ms` keeps the gateway offline that long (capped at 60 s) to simulate an outage.
                let hold = args.get("hold_ms").and_then(Value::as_u64).unwrap_or(0).min(60_000);
                let ok = self.backend.force_gateway_reconnect(std::time::Duration::from_millis(hold));
                json!({"ok": ok, "error": (!ok).then_some("no gateway")})
            }
            "mic_test" => {
                // The Settings "Test Microphone" button path (`ToggleMicTest`); `on` sets the wanted state.
                let on = args.get("on").and_then(Value::as_bool).unwrap_or(!self.mic_test_active);
                if on != self.mic_test_active {
                    self.apply_settings_effect(crate::settings_model::SettingsEffect::ToggleMicTest, window, cx);
                }
                json!({"ok": true, "active": self.mic_test_active})
            }
            "voice_volume" => {
                // Settings volume sliders (`VoiceInputVolumeChanged` / `VoiceOutputVolumeChanged`), 0..=200 percent.
                for (key, make) in [
                    ("input", crate::settings_model::SettingsEffect::VoiceInputVolumeChanged as fn(u16) -> _),
                    ("output", crate::settings_model::SettingsEffect::VoiceOutputVolumeChanged as fn(u16) -> _),
                ] {
                    if let Some(volume) = args.get(key).and_then(Value::as_u64) {
                        self.apply_settings_effect(make(u16::try_from(volume).unwrap_or(200)), window, cx);
                    }
                }
                json!({"ok": true, "input": self.prefs.data.voice_input_volume, "output": self.prefs.data.voice_output_volume})
            }
            "notification_volume" => {
                // Notification master volume (0..=200) as the settings slider sets it; `preview` plays a sound row.
                if let Some(volume) = args.get("volume").and_then(Value::as_u64) {
                    self.settings_set_notification_volume(u16::try_from(volume).unwrap_or(200), cx);
                }
                if let Some(id) = args.get("preview").and_then(Value::as_str) {
                    self.settings_preview_sound(id);
                }
                json!({"ok": true, "volume": self.prefs.data.notification_volume, "disabled_sounds": self.prefs.data.disabled_sounds})
            }
            "voice_user_volume" => {
                // Participant menu "User volume" for `user_id` (0..=200); needs the native audio engine to be audible.
                let Some(user_id) = args.get("user_id").and_then(Value::as_str).and_then(Snowflake::parse) else {
                    return json!({"ok": false, "error": "user_id required"});
                };
                let volume = args.get("volume").and_then(Value::as_u64).map_or(100, |v| u16::try_from(v).unwrap_or(200));
                self.set_voice_user_volume(user_id, volume);
                json!({"ok": true, "volume": self.voice.user_volumes.get(&user_id).copied().unwrap_or(100)})
            }
            "voice_vad" => {
                // Settings "Auto-set activity threshold" (`auto`) and sensitivity slider (`threshold`, 0..=100).
                if let Some(auto) = args.get("auto").and_then(Value::as_bool) {
                    self.apply_settings_effect(crate::settings_model::SettingsEffect::VoiceVadAutoThresholdChanged(auto), window, cx);
                }
                if let Some(threshold) = args.get("threshold").and_then(Value::as_u64) {
                    let threshold = u8::try_from(threshold.min(100)).unwrap_or(100);
                    self.apply_settings_effect(crate::settings_model::SettingsEffect::VoiceVadThresholdChanged(threshold), window, cx);
                }
                json!({
                    "ok": true,
                    "auto": self.prefs.data.voice_vad_auto_threshold,
                    "threshold": self.prefs.data.voice_vad_threshold,
                    "profile": self.prefs.data.voice_processing_mode,
                })
            }
            "voice_devices" => {
                // Switch input/output device preference (empty string or null -> system default).
                if let Some(v) = args.get("input") {
                    let dev = v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                    self.apply_settings_effect(
                        crate::settings_model::SettingsEffect::VoiceInputDeviceChanged(dev),
                        window,
                        cx,
                    );
                }
                if let Some(v) = args.get("output") {
                    let dev = v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                    self.apply_settings_effect(
                        crate::settings_model::SettingsEffect::VoiceOutputDeviceChanged(dev),
                        window,
                        cx,
                    );
                }
                json!({
                    "ok": true,
                    "input": self.prefs.data.voice_input_device,
                    "output": self.prefs.data.voice_output_device,
                })
            }
            "voice_native_audio" => {
                if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
                    self.prefs.set_voice_native_audio(enabled);
                    crate::backend::voice_ipc::write_native_audio_flag(enabled);
                    cx.notify();
                }
                json!({"ok": true, "enabled": self.prefs.data.voice_native_audio})
            }
            "voice_user_mute" => {
                // Participant menu "Mute playback" for `user_id`; `on` sets the wanted state.
                let Some(user_id) = args.get("user_id").and_then(Value::as_str).and_then(Snowflake::parse) else {
                    return json!({"ok": false, "error": "user_id required"});
                };
                let on = args.get("on").and_then(Value::as_bool).unwrap_or(!self.voice.playback_muted_users.contains(&user_id));
                if on != self.voice.playback_muted_users.contains(&user_id) {
                    self.toggle_user_playback_mute(user_id, cx);
                }
                json!({"ok": true, "muted": self.voice.playback_muted_users.contains(&user_id)})
            }
            "voice_ptm" => {
                if let Some(held) = args.get("held").and_then(Value::as_bool) {
                    if held {
                        self.trigger_voice_push_to_mute(cx);
                    } else {
                        self.release_push_to_mute();
                    }
                }
                json!({"ok": true, "held": self.ptm_held, "mic_gated_off": self.backend.voice_microphone_gated_off()})
            }
            "voice_ptt" => {
                // `mode` switches push-to-talk on/off (Settings input mode); `held` simulates the key hold.
                if let Some(mode) = args.get("mode").and_then(Value::as_bool) {
                    self.apply_settings_effect(crate::settings_model::SettingsEffect::VoicePushToTalkChanged(mode), window, cx);
                }
                if let Some(combo) = args.get("combo").and_then(Value::as_str) {
                    // Test aid: replaces the push-to-talk keybind (`""` removes it) so the global hook gets a binding.
                    self.prefs.remove_custom_keybinds_for_action("voice_push_to_talk");
                    if !combo.is_empty() {
                        self.prefs.add_custom_keybind(Some("voice_push_to_talk".to_owned()), combo.to_owned());
                    }
                    self.sync_ptt_gate();
                }
                if let Some(held) = args.get("held").and_then(Value::as_bool) {
                    if held {
                        self.trigger_voice_push_to_talk(cx);
                    } else if self.prefs.data.voice_push_to_talk {
                        self.ptt_held = false;
                        self.sync_ptt_gate();
                    }
                }
                json!({"ok": true, "mode": self.prefs.data.voice_push_to_talk, "held": self.ptt_held, "global_hook": crate::global_ptt::is_installed()})
            }
            "focus" => {
                // `on: true/false` pins the notification focus state, `on: null` releases the pin.
                self.probe.focus_override = args.get("on").and_then(Value::as_bool);
                let active = self.probe.focus_override.unwrap_or_else(|| window.is_window_active());
                self.window_activation_changed(active, cx);
                json!({"ok": true, "window_active": self.window_active})
            }
            "entrance_trim_open" => {
                let Some(path) = args.get("path").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "path required"});
                };
                self.open_entrance_trimmer(std::path::Path::new(path), cx);
                self.probe_entrance_state()
            }
            "entrance_trim_set" => {
                let get = |key: &str| args.get(key).and_then(Value::as_u64).map(|v| v as u32);
                self.probe_entrance_trim_set(get("start_ms"), get("end_ms"), cx);
                self.probe_entrance_state()
            }
            "entrance_state" => self.probe_entrance_state(),
            "set_custom_sound" => {
                let (Some(sound_id), Some(path)) = (
                    args.get("sound_id").and_then(Value::as_str),
                    args.get("path").and_then(Value::as_str),
                ) else {
                    return json!({"ok": false, "error": "sound_id and path required"});
                };
                match self.settings_upload_custom_sound(sound_id, std::path::Path::new(path), cx) {
                    Ok(()) => {
                        let mut list: Vec<&String> = self.custom_sounds.iter().collect();
                        list.sort();
                        json!({"ok": true, "custom_sounds": list})
                    }
                    Err(err) => json!({"ok": false, "error": err}),
                }
            }
            "reset_custom_sound" => {
                let Some(sound_id) = args.get("sound_id").and_then(Value::as_str) else {
                    return json!({"ok": false, "error": "sound_id required"});
                };
                self.settings_delete_custom_sound(sound_id, cx);
                let mut list: Vec<&String> = self.custom_sounds.iter().collect();
                list.sort();
                json!({"ok": true, "custom_sounds": list})
            }
            "voice_message_open" => {
                self.open_voice_message_modal(cx);
                json!({"ok": self.voice_message_modal.is_some()})
            }
            "voice_message_stop" => {
                self.stop_voice_message_recording(cx);
                json!({"ok": true, "open": self.voice_message_modal.is_some()})
            }
            "voice_message_trim" => {
                let (Some(start), Some(end)) = (
                    args.get("start").and_then(Value::as_f64).map(|v| v as f32),
                    args.get("end").and_then(Value::as_f64).map(|v| v as f32),
                ) else {
                    return json!({"ok": false, "error": "start and end required"});
                };
                let ok = self.set_voice_message_trim(start, end, cx);
                let info = match self.voice_message_modal.as_ref().map(|m| &m.phase) {
                    Some(crate::client_view::voice_message::VoiceModalPhase::Review {
                        trim_start,
                        trim_end,
                        exact_duration,
                        ..
                    }) => json!({"ok": ok, "trim_start": trim_start, "trim_end": trim_end, "exact_duration": exact_duration}),
                    _ => json!({"ok": false, "error": "not in review phase"}),
                };
                info
            }
            "voice_message_send" => {
                self.send_voice_message_recording(window, cx);
                json!({"ok": true})
            }
            "voice_message_volume" => {
                if let Some(vol) = args.get("volume").and_then(Value::as_f64) {
                    self.set_voice_message_volume(vol as f32, cx);
                }
                if let Some(muted) = args.get("muted").and_then(Value::as_bool)
                    && self.voice_message_player.is_muted() != muted
                {
                    self.toggle_voice_message_mute(cx);
                }
                json!({
                    "ok": true,
                    "volume": self.voice_message_player.volume(),
                    "muted": self.voice_message_player.is_muted(),
                    "effective": self.voice_message_player.effective_volume(),
                })
            }
            _ => json!({"ok": false, "error": "unknown probe_app command"}),
        }
    }

    fn probe_state(&mut self, args: &Value, cx: &mut Context<Self>) -> Value {
        let state = self.backend.state();
        let mentions: Vec<Value> = args
            .get("channels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(Snowflake::parse)
            .map(|id| {
                let unread = state.channel_unread(id);
                let guild_id = state.channels.get(&id).and_then(|c| c.guild_id);
                let now_ms = i64::try_from(crate::accounts::now_ms()).unwrap_or(i64::MAX);
                let muted = state.is_channel_muted(guild_id, id, now_ms);
                json!({"channel_id": id.0.to_string(), "unread": unread.unread, "mentions": unread.mention_count, "muted": muted})
            })
            .collect();
        // The newest `last` messages of the open channel as the client holds (and renders) them.
        let last = args.get("last").and_then(Value::as_u64).map_or(8, |n| n.min(400) as usize);
        let messages: Vec<Value> = self
            .selected_channel
            .and_then(|c| state.messages.window(c))
            .map(|w| {
                let from = w.messages.len().saturating_sub(last);
                w.messages[from..]
                    .iter()
                    .map(|m| {
                        json!({
                            "id": m.id.0.to_string(),
                            "author": m.author.username,
                            "content": m.content,
                            "attachments": m.attachments.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>(),
                            "voice_attachments": m.attachments.iter().filter(|a| a.duration.is_some() || a.waveform.is_some()).map(|a| json!({
                                "filename": a.filename,
                                "duration": a.duration,
                                "waveform_len": a.waveform.as_ref().map(String::len),
                            })).collect::<Vec<_>>(),
                            "reactions": m.reactions.iter().map(|r| json!({"emoji": r.emoji.name, "count": r.count, "me": r.me})).collect::<Vec<_>>(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Measurement-mode social/structure readout (core2 scenarios): every guild's channels and roles,
        // the DM list, the relationship set, the selected channel's kind/name and the open overlay.
        let guilds: serde_json::Map<String, Value> = state
            .guilds
            .values()
            .map(|g| {
                let channels: Vec<Value> = state
                    .channels
                    .values()
                    .filter(|c| c.guild_id == Some(g.id))
                    .map(|c| {
                        json!({
                            "id": c.id.0.to_string(),
                            "name": c.name,
                            "type": format!("{:?}", c.kind),
                            "parent_id": c.parent_id.map(|p| p.0.to_string()),
                            "topic": c.topic,
                            "overwrites": c.permission_overwrites.len(),
                        })
                    })
                    .collect();
                let roles: Vec<Value> = g
                    .roles
                    .values()
                    .map(|r| json!({"id": r.id.0.to_string(), "name": r.name, "permissions": r.permissions.to_string(), "position": r.position}))
                    .collect();
                (g.id.0.to_string(), json!({"name": g.name, "channels": channels, "roles": roles}))
            })
            .collect();
        let dms: Vec<Value> = state
            .dm_channels()
            .into_iter()
            .map(|c| {
                json!({
                    "channel_id": c.id.0.to_string(),
                    "type": format!("{:?}", c.kind),
                    "name": c.name,
                    "recipients": c.recipients.iter().map(|u| json!({"id": u.id.0.to_string(), "username": u.username})).collect::<Vec<_>>(),
                })
            })
            .collect();
        // Presence readout (presence scenario): the own status and every other user with a known presence.
        let presence: Value = json!({
            "own": state.user_settings.status.clone().unwrap_or_else(|| "online".to_owned()),
            "others": state
                .presences
                .iter()
                .filter_map(|(id, p)| {
                    let name = state.users.get(id).map(|u| u.username.clone())?;
                    Some((name, json!(format!("{:?}", p.status).to_lowercase())))
                })
                .collect::<serde_json::Map<_, _>>(),
        });
        // Server-confirmed user settings (READY / PATCH response / gateway merge) for the settings persistence scenarios.
        let server_settings: Value = {
            let raw = &state.user_settings.raw;
            let pick = |key: &str| raw.get(key).cloned().unwrap_or(Value::Null);
            json!({
                "theme": state.user_settings.theme,
                "locale": state.user_settings.locale,
                "afk_timeout": pick("afk_timeout"),
                "mention_flags": state.current_user.as_ref().and_then(|user| user.mention_flags),
                "scroll_on_send": fluxer_client_core::rest::UserSettingsPatch::scroll_on_send(raw),
                "channel_typing_indicator_mode": fluxer_client_core::rest::UserSettingsPatch::channel_typing_indicator_mode(raw).as_str(),
                "show_faded_unread_on_muted_channels": fluxer_client_core::rest::UserSettingsPatch::show_faded_unread_on_muted_channels(raw),
                "inline_dms_collapsed": fluxer_client_core::rest::UserSettingsPatch::inline_dms_collapsed(raw),
                "dm_message_preview_mode": fluxer_client_core::rest::UserSettingsPatch::dm_message_preview_mode(raw).as_str(),
                "always_underline_links": fluxer_client_core::rest::UserSettingsPatch::always_underline_links(raw),
                "dim_strikethrough_text": fluxer_client_core::rest::UserSettingsPatch::dim_strikethrough_text(raw),
                "enable_tts_command": fluxer_client_core::rest::UserSettingsPatch::enable_tts_command(raw),
                "show_favorites": fluxer_client_core::rest::UserSettingsPatch::show_favorites(raw),
                "hide_blocked_messages": self.prefs.data.hide_blocked_messages,
                "unread_badge_customization": state.current_user_id()
                    .is_some_and(|id| self.prefs.data.unread_badge_customization_accounts.contains(&id)),
                "message_display_compact": pick("message_display_compact"),
                "default_guilds_restricted": pick("default_guilds_restricted"),
                "bot_default_guilds_restricted": pick("bot_default_guilds_restricted"),
                "friend_source_flags": pick("friend_source_flags"),
                "profile_privacy": pick("profile_privacy"),
            })
        };
        let friends: Vec<Value> = state
            .relationships
            .values()
            .map(|r| {
                let username = state.users.get(&r.id).map(|u| u.username.clone());
                json!({"id": r.id.0.to_string(), "username": username, "type": r.kind_raw})
            })
            .collect();
        let (channel_kind, channel_name) = self
            .selected_channel
            .and_then(|c| state.channels.get(&c))
            .map_or((None, None), |c| (Some(format!("{:?}", c.kind)), c.name.clone()));
        drop(state);
        let channel = self.selected_channel;
        // Message ids of the group at the top of the list viewport (jump checks) and whether the list follows the tail.
        let (top_ids, at_tail, scroll_pos) = {
            let scroller = self.scroller.read(cx);
            let top_offset = scroller.logical_scroll_top();
            let top = top_offset.item_ix;
            let scroll_pos = (top, f32::from(top_offset.offset_in_item), self.row_groups.borrow().len());
            let rows = self.rows.borrow();
            let groups = self.row_groups.borrow();
            let ids: Vec<String> = groups
                .get(top)
                .and_then(|range| rows.get(range.clone()))
                .map(|rs| rs.iter().map(|r| r.id.0.to_string()).collect())
                .unwrap_or_default();
            (ids, scroller.is_following_tail(), scroll_pos)
        };
        let composer = self.composer.read(cx).content().text().to_owned();
        // Loaded message window of the open channel (scroll-bulk scenario: page loads, trimming, history flags).
        let window_info = {
            let state = self.backend.state();
            self.selected_channel.and_then(|c| state.messages.window(c)).map(|w| {
                json!({
                    "len": w.messages.len(),
                    "oldest": w.messages.first().map(|m| m.id.0.to_string()),
                    "newest": w.messages.last().map(|m| m.id.0.to_string()),
                    "has_more_before": w.has_more_before,
                    "has_more_after": w.has_more_after,
                    "pinned_to_end": w.pinned_to_end,
                })
            })
        };
        // Search panel readout (search / jump-to-message scenarios).
        let search_info = self.search.as_ref().map(|p| {
            json!({
                "query": p.input.read(cx).value().to_string(),
                "loading": p.loading,
                "indexing": p.indexing,
                "has_searched": p.has_searched,
                "error": p.error.as_ref().map(ToString::to_string),
                "total": p.total,
                "hits": p.hits.iter().take(20).map(|h| json!({
                    "message_id": h.message_id.0.to_string(),
                    "channel_id": h.channel_id.0.to_string(),
                    "author": h.author.to_string(),
                    "excerpt": h.excerpt.to_string(),
                    "channel_label": h.channel_label.to_string(),
                    "jumpable": h.jumpable,
                })).collect::<Vec<_>>(),
            })
        });
        // Built apart so the big `json!` below stays under the macro recursion limit.
        let voice_stream_info = json!({
            "guild_id": self.voice.guild_id.map(|g| g.0.to_string()),
            "connection_id": self.voice.connection_id,
            "self_video": self.voice.self_video,
            "self_stream": self.voice.self_stream,
            "screen_share_audio": self.voice.screen_share_audio,
            "reconnect_attempt": self.voice.reconnect_attempt,
        });
        let tts_info = json!({
            "notifications": self.probe.tts_notifications,
            "last_message_id": self.probe.last_tts_message_id.map(|id| id.to_string()),
            "speaking": self.tts.is_speaking(),
            "mode": self.prefs.data.tts_notification_mode as u8,
        });
        let voice_info = json!({
            "state": format!("{:?}", self.voice.state),
            "channel_id": self.voice.channel_id.map(|c| c.0.to_string()),
            "stream": voice_stream_info,
            "self_mute": self.voice.self_mute,
            "self_deaf": self.voice.self_deaf,
            "self_video": self.voice.self_video,
            "camera_devices": self.voice.camera_devices,
            "playback_muted_users": self.voice.playback_muted_users.iter().map(|u| u.0.to_string()).collect::<Vec<_>>(),
            "user_volumes": self.voice.user_volumes.iter().map(|(u, v)| (u.0.to_string(), json!(v))).collect::<serde_json::Map<_, _>>(),
            "ptt": json!({"mode": self.prefs.data.voice_push_to_talk, "held": self.ptt_held}),
            "active_speakers": self.voice.active_speakers.iter().map(|u| u.0.to_string()).collect::<Vec<_>>(),
            "entrance_speaking": self.voice.entrance_speaking_until.iter().filter(|(_, until)| **until > std::time::Instant::now()).map(|(u, _)| u.0.to_string()).collect::<Vec<_>>(),
            "audio_levels": self.voice.audio_levels.iter().map(|(u, l)| (u.0.to_string(), json!(l))).collect::<serde_json::Map<_, _>>(),
            "published": self.voice.published_tracks.iter().map(track_json).collect::<Vec<_>>(),
            "subscribed": self.voice.subscribed_tracks.iter().map(track_json).collect::<Vec<_>>(),
        });
        let incoming_call_info = self.active_incoming_call.as_ref().map(|c| {
            json!({
                "channel_id": c.channel_id.0.to_string(),
                "caller_name": c.caller_name,
                "ringing": self.notifier.is_ringing(),
            })
        });
        let mut out = json!({
            "ok": true,
            "renders": crate::parity_probe::render_count(),
            "search": search_info,
            "window": window_info,
            "presence": presence,
            "user_settings": server_settings,
            "loading_history": self.loading_history,
            "channel_id": channel.map(|c| c.0.to_string()),
            "connection": format!("{:?}", self.connection),
            "gateway_reconnects": self.probe.gateway_reconnects,
            "gateway_readies": self.probe.gateway_readies,
            "window_active": self.window_active,
            "notifications_enabled": self.notifier.enabled,
            "composer_text": composer,
            "attachments": channel.map_or(0, |c| self.attachments.files(c).len()),
            "mention_total": self.mention_total,
            "app_badge": self.applied_badge,
            "friends_tab": format!("{:?}", self.friends_tab),
            "friend_rows": self.friend_rows.len(),
            "unread_bar": self.unread_anchor.is_some() && self.selected_channel.is_some() && !self.guild_unavailable,
            "scroll_top_ids": top_ids,
            "following_tail": at_tail,
            "scroll_top": {"item": scroll_pos.0, "offset": scroll_pos.1, "groups": scroll_pos.2},
            "highlighted_message": self.highlighted_message.map(|(c, m)| json!({"channel_id": c.0.to_string(), "message_id": m.0.to_string()})),
            "channels": mentions,
            "messages": messages,
            "voice": voice_info,
            "voice_input_device": self.prefs.data.voice_input_device,
            "voice_output_device": self.prefs.data.voice_output_device,
            "sounds": sound_json(&self.notifier, &self.custom_sounds),
            "mic_test": json!({
                "active": self.mic_test_active,
                "level": self.mic_meter_level(),
                "callbacks": self.mic_meter.as_ref().map_or(0, crate::mic_meter::MicMeter::callbacks),
                "error": self.mic_meter_error(),
            }),
            "notifications": self.probe.notifications.iter().cloned().map(with_os_result).collect::<Vec<_>>(),
            "audio_devices": {
                "input": self.audio_devices.input_devices,
                "output": self.audio_devices.output_devices,
            },
            "tray": {
                "active": crate::tray::is_active(),
                "appearance": crate::tray::current_appearance(cx),
                "close_to_tray": crate::tray::close_to_tray(),
                "quitting": crate::tray::is_quitting(),
                "intercepts_close": crate::tray::should_intercept_close(),
                "menu_items": crate::tray::current_menu_labels(),
            },
            "guilds": guilds,
            "dms": dms,
            "friends": friends,
            "channel_kind": channel_kind,
            "channel_name": channel_name,
            "overlay": overlay_name(&self.overlay),
            "overlay_info": overlay_info(&self.overlay, cx),
        });
        out["tts"] = tts_info;
        out["reduced_motion"] = json!(self.prefs.data.reduced_motion.as_str());
        out["incoming_call"] = json!(incoming_call_info);
        out["voice_message"] = json!({
            "modal": match self.voice_message_modal.as_ref().map(|m| &m.phase) {
                Some(crate::client_view::voice_message::VoiceModalPhase::Recording { .. }) => json!({"phase": "recording"}),
                Some(crate::client_view::voice_message::VoiceModalPhase::Review { trim_start, trim_end, exact_duration, .. }) => json!({
                    "phase": "review",
                    "trim_start": trim_start,
                    "trim_end": trim_end,
                    "exact_duration": exact_duration,
                }),
                Some(crate::client_view::voice_message::VoiceModalPhase::Error(e)) => json!({"phase": "error", "error": e}),
                None => Value::Null,
            },
            "player": {
                "rate": self.voice_message_player.rate(),
                "volume": self.voice_message_player.volume(),
                "muted": self.voice_message_player.is_muted(),
                "effective_volume": self.voice_message_player.effective_volume(),
            }
        });
        out
    }
}

/// A notification record plus the OS `show()` outcome (`os_ok`: `null` until the toast thread ran).
fn with_os_result(mut record: Value) -> Value {
    #[cfg(not(test))]
    let title = record.get("title").and_then(Value::as_str).unwrap_or_default().to_owned();
    #[cfg(not(test))]
    let body = record.get("body").and_then(Value::as_str).unwrap_or_default().to_owned();
    #[cfg(not(test))]
    let result = crate::notify::os::toast_result(&title, &body);
    // The OS toaster is not compiled into tests.
    #[cfg(test)]
    let result: Option<(bool, Option<String>)> = None;
    if let Some(map) = record.as_object_mut() {
        #[cfg(not(test))]
        let (ok, error) = (result.as_ref().map(|r| r.ok), result.and_then(|r| r.error));
        #[cfg(test)]
        let (ok, error) = (result.as_ref().map(|r| r.0), result.and_then(|r| r.1));
        map.insert("os_ok".to_owned(), ok.map_or(Value::Null, |ok| json!(ok)));
        map.insert("os_error".to_owned(), error.map_or(Value::Null, Value::from));
    }
    record
}

/// Notification sound counters: the notifier's requests plus the real player's outcome (not in tests).
fn sound_json(notifier: &crate::notify::Notifier, custom_sounds: &std::collections::HashSet<String>) -> Value {
    #[cfg(not(test))]
    let os = {
        let s = crate::notify::os::sound_stats();
        json!({
            "requested": s.requested,
            "played": s.played,
            "failed": s.failed,
            "custom_played": s.custom_played,
            "last_source": s.last_source,
            "last_error": s.last_error,
        })
    };
    #[cfg(test)]
    let os = Value::Null;
    let mut custom_list: Vec<&String> = custom_sounds.iter().collect();
    custom_list.sort();
    json!({
        "enabled": notifier.sounds_enabled,
        "requested": notifier.sounds_requested,
        "last": notifier.last_sound.map(|s| format!("{s:?}")),
        "custom_sounds": custom_list,
        "os": os,
    })
}

fn track_json(key: &crate::backend::voice::TrackSubscriptionKey) -> Value {
    json!({"identity": key.participant_identity, "track_sid": key.track_sid, "source": format!("{:?}", key.source)})
}

/// Per-modal facts the scenarios judge (invite code, submit progress and errors).
fn overlay_info(overlay: &Overlay, cx: &Context<ClientView>) -> Value {
    match overlay {
        Overlay::InviteMembers(m) => json!({
            "code": m.invite.as_ref().map(|i| i.code.clone()),
            "channel_id": m.channel_id.map(|id| id.to_string()),
            "guild_id": m.guild_id.0.to_string(),
            "loading": m.loading,
            "error": m.error,
        }),
        Overlay::CreateGuild(m) => json!({
            "submitting": m.submitting_seq.is_some(),
            "error": m.error,
            "name": m.name_input.read(cx).value().to_string(),
            "icon_preview": m.icon_preview.is_some(),
            "has_icon_data": m.icon_data_url.is_some(),
        }),
        Overlay::Settings(m) => json!({
            "active_tab": format!("{:?}", m.active_tab),
            "avatar_saving": m.avatar_saving,
            "avatar_error": m.avatar_error.as_ref().map(|s| s.to_string()),
        }),
        Overlay::GuildOverview(m) => json!({
            "saving": m.saving_seq.is_some(),
            "saved_notice": m.saved_notice,
            "error": m.error,
            "pending_banner": m.pending_banner.as_ref().map(|v| v.is_some()),
            "pending_splash": m.pending_splash.as_ref().map(|v| v.is_some()),
            "pending_embed_splash": m.pending_embed_splash.as_ref().map(|v| v.is_some()),
            "detached_banner": m.detached_banner,
        }),
        Overlay::ImageCrop(m) => json!({
            "target": format!("{:?}", m.target),
            "data_flx": m.data_flx,
            "zoom": m.params.zoom,
            "offset_x": m.params.offset_x,
            "offset_y": m.params.offset_y,
            "rotation_quarters": m.params.rotation_quarters,
            "error": m.error,
        }),
        Overlay::JoinGuild(m) => json!({
            "loading": m.loading,
            "error": m.error,
            "code": m.input.read(cx).value().to_string(),
            "preview_guild": m.preview.as_ref().map(|p| p.guild_name.clone()),
            "preview_guild_id": m.preview.as_ref().and_then(|p| p.guild_id).map(|g| g.0.to_string()),
        }),
        Overlay::CreateChannel(m) => json!({"submitting": m.submitting, "error": m.error, "name": m.name_input.read(cx).value().to_string()}),
        Overlay::EditChannel(m) => json!({
            "submitting": m.submitting,
            "error": m.error,
            "name": m.name_input.read(cx).value().to_string(),
            "topic": m.topic_input.as_ref().map(|t| t.read(cx).value().to_string()),
        }),
        Overlay::Profile(m) => json!({
            "user_id": m.user_id.0.to_string(),
            "display_name": m.card.display_name,
            "username_tag": m.card.username_tag,
            "badges": m.card.profile_badges.len(),
            "connected_accounts": m.card.connected_accounts.len(),
            "roles": m.card.roles.len(),
            "mutual_guilds": m.card.mutual_guilds.len(),
            "is_self": m.card.is_self,
            "error": m.error,
        }),
        Overlay::EmojiPicker(m) => json!({
            "target": format!("{:?}", m.target),
            "query": m.input.read(cx).value().to_string(),
            "searching": m.search_results.is_some(),
            "choices": m.active_choices().len(),
            "selected": m.selected_index,
            "first": m.active_choices().iter().take(5).map(|c| c.shortcode.clone()).collect::<Vec<_>>(),
        }),
        _ => Value::Null,
    }
}

/// Variant name of the open modal (`"None"` when nothing covers the layout).
fn overlay_name(overlay: &Overlay) -> &'static str {
    use Overlay as O;
    match overlay {
        O::None => "None",
        O::QuickSwitcher(_) => "QuickSwitcher",
        O::EmojiPicker(_) => "EmojiPicker",
        O::ChannelPopout(_) => "ChannelPopout",
        O::Profile(_) => "Profile",
        O::Settings(_) => "Settings",
        O::AccountSwitcher(_) => "AccountSwitcher",
        O::AddGuild(_) => "AddGuild",
        O::CreateGuild(_) => "CreateGuild",
        O::JoinGuild(_) => "JoinGuild",
        O::LeaveGuild(_) => "LeaveGuild",
        O::CreateGroupDm(_) => "CreateGroupDm",
        O::LeaveGroupDm(_) => "LeaveGroupDm",
        O::MediaViewer(_) => "MediaViewer",
        O::SaveMedia(_) => "SaveMedia",
        O::LinkWarning(_) => "LinkWarning",
        O::ErrorModal(_) => "ErrorModal",
        O::CreateChannel(_) => "CreateChannel",
        O::EditChannel(_) => "EditChannel",
        O::MemberModeration(_) => "MemberModeration",
        O::GuildBans(_) => "GuildBans",
        O::GuildMembers(_) => "GuildMembers",
        O::ReactionsModal(_) => "ReactionsModal",
        O::ReportMessage(_) => "ReportMessage",
        O::GuildInvites(_) => "GuildInvites",
        O::GuildAuditLog(_) => "GuildAuditLog",
        O::GuildWebhooks(_) => "GuildWebhooks",
        O::GuildExpressions(_) => "GuildExpressions",
        O::GuildOverview(_) => "GuildOverview",
        O::Access(_) => "Access",
        O::ForwardMessage(_) => "ForwardMessage",
        O::CreateThread(_) => "CreateThread",
        O::CustomStatus(_) => "CustomStatus",
        O::MessageHistory(_) => "MessageHistory",
        O::EditAttachment(_) => "EditAttachment",
        O::InviteMembers(_) => "InviteMembers",
        O::GuildNotifications(_) => "GuildNotifications",
        O::GuildPrivacy(_) => "GuildPrivacy",
        O::GuildProfile(_) => "GuildProfile",
        O::DeleteMyGuildMessages(_) => "DeleteMyGuildMessages",
        O::PurgePersonalNotes(_) => "PurgePersonalNotes",
        O::DiscoveryPreview(_) => "DiscoveryPreview",
        O::AudioProcessing(_) => "AudioProcessing",
        O::CameraPreview(_) => "CameraPreview",
        O::ScreenSharePicker(_) => "ScreenSharePicker",
        O::ImageCrop(_) => "ImageCrop",
        O::FavoriteName(_) => "FavoriteName",
        O::AddFavoriteChannel(_) => "AddFavoriteChannel",
    }
}
