//! Parity-probe commands that need the live view (`probe_app` IPC, `FLUXER_PARITY_PROBE=1` only):
//! composer text, submit, attachments, forced gateway reconnect, forced window focus and a state
//! readout. The scenario runner (`tools/parity_lab/scenario.py`) drives them.

use std::collections::VecDeque;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::*;
use crate::notify::{Notification, Outcome};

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
}

impl ProbeLog {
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
            "state" => self.probe_state(args, cx),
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
            "reconnect" => {
                let ok = self.backend.force_gateway_reconnect();
                json!({"ok": ok, "error": (!ok).then_some("no gateway")})
            }
            "focus" => {
                // `on: true/false` pins the notification focus state, `on: null` releases the pin.
                self.probe.focus_override = args.get("on").and_then(Value::as_bool);
                let active = self.probe.focus_override.unwrap_or_else(|| window.is_window_active());
                self.window_activation_changed(active, cx);
                json!({"ok": true, "window_active": self.window_active})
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
                json!({"channel_id": id.0.to_string(), "unread": unread.unread, "mentions": unread.mention_count})
            })
            .collect();
        // The newest `last` messages of the open channel as the client holds (and renders) them.
        let last = args.get("last").and_then(Value::as_u64).map_or(8, |n| n.min(50) as usize);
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
                            "reactions": m.reactions.iter().map(|r| json!({"emoji": r.emoji.name, "count": r.count, "me": r.me})).collect::<Vec<_>>(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        drop(state);
        let channel = self.selected_channel;
        let composer = self.composer.read(cx).content().text().to_owned();
        json!({
            "ok": true,
            "channel_id": channel.map(|c| c.0.to_string()),
            "connection": format!("{:?}", self.connection),
            "gateway_reconnects": self.probe.gateway_reconnects,
            "gateway_readies": self.probe.gateway_readies,
            "window_active": self.window_active,
            "notifications_enabled": self.notifier.enabled,
            "composer_text": composer,
            "attachments": channel.map_or(0, |c| self.attachments.files(c).len()),
            "mention_total": self.mention_total,
            "channels": mentions,
            "messages": messages,
            "voice": {
                "state": format!("{:?}", self.voice.state),
                "channel_id": self.voice.channel_id.map(|c| c.0.to_string()),
                "self_mute": self.voice.self_mute,
                "self_deaf": self.voice.self_deaf,
            },
            "voice_input_device": self.prefs.data.voice_input_device,
            "voice_output_device": self.prefs.data.voice_output_device,
            "notifications": self.probe.notifications.iter().cloned().collect::<Vec<_>>(),
        })
    }
}
