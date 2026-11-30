//! Messages: MESSAGE_CREATE/UPDATE/DELETE/DELETE_BULK, the read-state side
//! of an incoming message, and reply lookups.

use serde_json::Value;

use super::{id_field, is_newer, parse, parse_list};
use crate::state::client::{ClientState, SavedMessageEntry, StateChange};
use crate::state::ids::Snowflake;
use crate::state::model::{Message, MessageState, overlay};

/// What a reply's header shows (`ReplyPreview` in the TS message view).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReplyPreview<'a> {
    /// Not a reply (no default-type `message_reference`).
    NotReply,
    /// The target: the loaded copy when it is in the window (fresh after
    /// edits), else the server's embedded `referenced_message`.
    Loaded(&'a Message),
    /// The server sent `referenced_message: null`, or the target was
    /// deleted while loaded.
    Deleted,
    /// A reply whose target is neither loaded nor embedded; fetch it with
    /// `GET /channels/{channel_id}/messages/{message_id}`.
    NotLoaded { channel_id: Snowflake, message_id: Snowflake },
}

impl ClientState {
    pub(in crate::state) fn apply_message_create(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(message) = parse::<Message>(d, "MESSAGE_CREATE") else { return };
        let channel_id = message.channel_id;
        // `MessageCreate.ts`: the author stops typing.
        self.stop_typing(channel_id, message.author.id, out);
        if self.record_incoming(&message) {
            out.push(StateChange::ReadStateChanged { channel_id });
        }
        if self.messages.apply_incoming(message) {
            out.push(StateChange::MessagesChanged { channel_id });
        }
    }

    /// Channel `last_message_id` + read state for an incoming message
    /// (snapshot `applyMessageCreate` + `ReadStates.handleIncomingMessage`).
    /// Own messages ack the channel; others may add a mention.
    ///
    /// A message equal to the channel's `last_message_id` is a duplicate
    /// (POST response plus gateway echo) when it is already in the window
    /// and is not counted again; otherwise, e.g. a DM reopened by
    /// CHANNEL_CREATE carrying this id, it is counted like TS
    /// `reopenedPrivateChannel`.
    fn record_incoming(&mut self, message: &Message) -> bool {
        let self_id = self.current_user_id();
        let authored_by_self = self_id == Some(message.author.id);
        let already_shown = self
            .messages
            .window(message.channel_id)
            .is_some_and(|w| w.messages.iter().any(|m| m.id == message.id));
        let Some(channel) = self.channels.get_mut(&message.channel_id) else {
            return false;
        };
        if !channel.kind.has_messages() {
            return false;
        }
        let previous_last = channel.last_message_id;
        if is_newer(message.id, previous_last) {
            channel.last_message_id = Some(message.id);
        } else if previous_last != Some(message.id) || (already_shown && !authored_by_self) {
            return false;
        }
        let is_private = channel.kind.is_private();
        let guild_id = channel.guild_id;
        let mentions_me = !authored_by_self && self.mentions_current_user(message, guild_id, is_private);
        let rs = self.read_states.entry(message.channel_id).or_default();
        if authored_by_self {
            rs.ack_message_id = Some(message.id);
            rs.mention_count = 0;
            rs.known = true;
        } else {
            if !rs.known {
                rs.ack_message_id = previous_last.filter(|p| *p < message.id);
                rs.known = true;
            }
            let covered = rs.ack_message_id.is_some_and(|ack| message.id <= ack);
            if !covered && mentions_me {
                rs.mention_count = rs.mention_count.saturating_add(1);
            }
        }
        true
    }

    /// `ReadStateEntry.shouldMentionFor` without block/mute/suppress
    /// settings: user mention, @everyone, a role of mine, or any DM message.
    pub(in crate::state) fn mentions_current_user(&self, message: &Message, guild_id: Option<Snowflake>, is_private: bool) -> bool {
        let Some(me) = self.current_user_id() else { return false };
        if message.mentions.iter().any(|u| u.id == me) || message.mention_everyone {
            return true;
        }
        let role_hit = guild_id
            .and_then(|g| self.members.get(&g)?.get(&me))
            .is_some_and(|m| message.mention_roles.iter().any(|r| m.roles.contains(r)));
        role_hit || is_private
    }

    pub(in crate::state) fn apply_message_update(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let (Some(channel_id), Some(id)) = (id_field(d, "channel_id"), id_field(d, "id")) else {
            return;
        };
        if let Some(entry) = self.saved_messages.get_mut(&id)
            && let Some(saved_msg) = entry.message.as_mut()
            && let Ok(merged) = overlay(saved_msg, d)
        {
            *saved_msg = merged;
            out.push(StateChange::SavedMessagesChanged);
        }
        if self.messages.apply_update(channel_id, id, d) {
            out.push(StateChange::MessagesChanged { channel_id });
        } else if self.can_view_channel(channel_id)
            && d.get("content").is_some_and(Value::is_string)
            && d.get("author").is_some_and(Value::is_object)
            && d.get("timestamp").is_some_and(Value::is_string)
        {
            for channel_id in self.messages.update_reply_target(channel_id, id, d) {
                out.push(StateChange::MessagesChanged { channel_id });
            }
        }
    }

    pub(in crate::state) fn apply_message_delete(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let (Some(channel_id), Some(id)) = (id_field(d, "channel_id"), id_field(d, "id")) else {
            return;
        };
        if self.saved_messages.remove(&id).is_some() {
            out.push(StateChange::SavedMessagesChanged);
        }
        let read_changed = self.forget_deleted_in_read_state(channel_id, &[id]);
        if self.messages.remove(channel_id, &[id]) {
            out.push(StateChange::MessagesChanged { channel_id });
        }
        self.rewind_last_message_id(channel_id, &[id], read_changed, out);
    }

    pub(in crate::state) fn apply_message_delete_bulk(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(channel_id) = id_field(d, "channel_id") else { return };
        let ids = parse_list::<Snowflake>(d.get("ids"), "ids");
        let mut saved_changed = false;
        for id in &ids {
            saved_changed |= self.saved_messages.remove(id).is_some();
        }
        if saved_changed {
            out.push(StateChange::SavedMessagesChanged);
        }
        let read_changed = self.forget_deleted_in_read_state(channel_id, &ids);
        if self.messages.remove(channel_id, &ids) {
            out.push(StateChange::MessagesChanged { channel_id });
        }
        self.rewind_last_message_id(channel_id, &ids, read_changed, out);
    }

    /// A deleted unread mention no longer counts (`ReadStateEntry.rebuild`
    /// recounts from the loaded messages). Must run before the messages are
    /// removed from the window. Returns whether the mention count changed.
    fn forget_deleted_in_read_state(&mut self, channel_id: Snowflake, ids: &[Snowflake]) -> bool {
        let self_id = self.current_user_id();
        let Some(channel) = self.channels.get(&channel_id) else { return false };
        let (guild_id, is_private) = (channel.guild_id, channel.kind.is_private());
        let Some(rs) = self.read_states.get(&channel_id) else { return false };
        if rs.mention_count == 0 {
            return false;
        }
        let ack = rs.ack_message_id;
        let Some(window) = self.messages.window(channel_id) else { return false };
        let dropped = window
            .messages
            .iter()
            .filter(|m| ids.contains(&m.id) && ack.is_none_or(|a| m.id > a) && self_id != Some(m.author.id))
            .filter(|m| self.mentions_current_user(m, guild_id, is_private))
            .count();
        if dropped == 0 {
            return false;
        }
        let Some(rs) = self.read_states.get_mut(&channel_id) else { return false };
        let dropped = u32::try_from(dropped).unwrap_or(u32::MAX);
        rs.mention_count = rs.mention_count.saturating_sub(dropped);
        true
    }

    /// The channel's newest message was deleted: `last_message_id` drives the
    /// unread dot, the DM order and the ack target, so it must not keep
    /// pointing at the deleted id. It falls back to the newest remaining
    /// loaded message, or `None` when nothing is loaded (the channel then
    /// reads as caught up; the server ack stays untouched). Call after the
    /// messages left the window.
    fn rewind_last_message_id(&mut self, channel_id: Snowflake, ids: &[Snowflake], read_changed: bool, out: &mut Vec<StateChange>) {
        let Some(old_last) = self.channels.get(&channel_id).and_then(|c| c.last_message_id) else {
            if read_changed {
                out.push(StateChange::ReadStateChanged { channel_id });
            }
            return;
        };
        if !ids.contains(&old_last) {
            if read_changed {
                out.push(StateChange::ReadStateChanged { channel_id });
            }
            return;
        }
        let new_last = self.messages.window(channel_id).and_then(|w| {
            w.messages
                .iter()
                .filter(|m| m.state == MessageState::Sent && m.id < old_last)
                .map(|m| m.id)
                .max()
        });
        let Some(channel) = self.channels.get_mut(&channel_id) else { return };
        channel.last_message_id = new_last;
        let guild_id = channel.guild_id;
        out.push(StateChange::ReadStateChanged { channel_id });
        if channel.kind.is_private() {
            out.push(StateChange::ChannelUpserted { channel_id, guild_id });
        }
    }

    pub(in crate::state) fn apply_saved_message_create(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(message) = parse::<Message>(d, "SAVED_MESSAGE_CREATE") else {
            return;
        };
        let entry = SavedMessageEntry {
            id: message.id,
            channel_id: message.channel_id,
            message_id: message.id,
            message: Some(message),
        };
        self.saved_messages.insert(entry.message_id, entry);
        out.push(StateChange::SavedMessagesChanged);
    }

    pub(in crate::state) fn apply_saved_message_delete(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(message_id) = id_field(d, "message_id") else {
            return;
        };
        if self.saved_messages.remove(&message_id).is_some() {
            out.push(StateChange::SavedMessagesChanged);
        }
    }

    /// Removes loaded sent messages authored by the current user across all
    /// channels in `guild_id` after `POST /users/@me/guilds/{g}/messages/bulk-delete-mine`.
    pub fn remove_own_messages_in_guild(&mut self, guild_id: Snowflake) -> bool {
        let Some(me) = self.current_user_id() else {
            return false;
        };
        let guild_channels: Vec<Snowflake> = self
            .channels
            .values()
            .filter(|c| c.guild_id == Some(guild_id))
            .map(|c| c.id)
            .collect();
        let mut per_channel: Vec<(Snowflake, Vec<Snowflake>)> = Vec::new();
        for ch_id in guild_channels {
            if let Some(win) = self.messages.window(ch_id) {
                let ids: Vec<Snowflake> = win
                    .messages
                    .iter()
                    .filter(|m| m.author.id == me && m.state == crate::state::model::MessageState::Sent)
                    .map(|m| m.id)
                    .collect();
                if !ids.is_empty() {
                    per_channel.push((ch_id, ids));
                }
            }
        }
        let mut changed = false;
        for (ch_id, ids) in &per_channel {
            changed |= self.messages.remove(*ch_id, ids);
            for id in ids {
                if self.saved_messages.remove(id).is_some() {
                    changed = true;
                }
            }
        }
        self.saved_messages.retain(|_, entry| {
            !(entry.message.as_ref().is_some_and(|m| m.author.id == me)
                && self.channels.get(&entry.channel_id).is_some_and(|c| c.guild_id == Some(guild_id)))
        });
        changed
    }

    /// Clears all loaded and outgoing messages for `channel_id` while keeping the window ready.
    pub fn clear_channel_messages(&mut self, channel_id: Snowflake) -> bool {
        let changed = self.messages.clear_channel_messages(channel_id);
        let prev_saved = self.saved_messages.len();
        self.saved_messages.retain(|_, entry| entry.channel_id != channel_id);
        changed || self.saved_messages.len() != prev_saved
    }

    /// The reply header for `message`; see [`ReplyPreview`].
    pub fn reply_preview<'a>(&'a self, message: &'a Message) -> ReplyPreview<'a> {
        let Some(target) = message.reply_to() else {
            return ReplyPreview::NotReply;
        };
        let target_channel = message
            .message_reference
            .as_ref()
            .and_then(|r| r.channel_id)
            .unwrap_or(message.channel_id);
        if let Some(loaded) = self.messages.message(target_channel, target) {
            return ReplyPreview::Loaded(loaded);
        }
        match &message.referenced_message {
            Some(Some(embedded)) => ReplyPreview::Loaded(embedded),
            Some(None) => ReplyPreview::Deleted,
            None => ReplyPreview::NotLoaded { channel_id: target_channel, message_id: target },
        }
    }
}
