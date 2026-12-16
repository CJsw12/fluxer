//! READY: replaces everything except message windows of the same session.
//! Domain parts (read states, relationships, presences, settings) are
//! loaded by their own modules.

use std::collections::BTreeSet;

use serde_json::Value;

use super::{id_field, parse, parse_list};
use crate::state::client::{ClientState, StateChange};
use crate::state::ids::Snowflake;
use crate::state::model::{Channel, User};

impl ClientState {
    pub(in crate::state) fn apply_ready(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(user) = d.get("user").and_then(|u| parse::<User>(u, "READY.user")) else {
            tracing::warn!("READY without a valid user; ignored");
            return;
        };
        let session_id = d.get("session_id").and_then(Value::as_str).map(str::to_owned);
        let guilds = d.get("guilds").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let mut unavailable_channels = std::mem::take(&mut self.unavailable_channels);
        let same_account = self.current_user_id() == Some(user.id);
        let same_session = same_account && session_id.is_some() && session_id == self.session_id;
        if same_account {
            let unavailable: BTreeSet<_> = guilds.iter()
                .filter(|guild| guild.get("unavailable").and_then(Value::as_bool) == Some(true))
                .filter_map(|guild| id_field(guild, "id"))
                .collect();
            unavailable_channels.retain(|_, guild| unavailable.contains(guild));
            unavailable_channels.extend(self.channels.values().filter_map(|channel| {
                let guild = channel.guild_id?;
                unavailable.contains(&guild).then_some((channel.id, guild))
            }));
        } else {
            unavailable_channels.clear();
        }
        if !same_account {
            self.messages.clear();
        } else if same_session {
            self.messages.invalidate();
            for &channel_id in unavailable_channels.keys() {
                self.messages.discard_channel_history(channel_id);
            }
        } else {
            self.messages.discard_remote_history();
        }
        let messages = std::mem::take(&mut self.messages);
        let mut guild_membership_gen = if same_account {
            std::mem::take(&mut self.guild_membership_gen)
        } else {
            Default::default()
        };
        for membership_gen in guild_membership_gen.values_mut() {
            *membership_gen = membership_gen.wrapping_add(1);
        }
        *self = Self {
            ready_generation: self.ready_generation.saturating_add(1),
            session_id,
            messages,
            unavailable_channels,
            guild_membership_gen,
            ..Self::default()
        };

        for u in parse_list::<User>(d.get("users"), "READY.users") {
            self.users.insert(u.id, u);
        }
        self.users.insert(user.id, user.clone());
        self.current_user = Some(user);
        self.current_user_mfa_enabled = d
            .get("user")
            .and_then(|user| user.get("mfa_enabled"))
            .and_then(Value::as_bool);
        if let Some(types) = d.get("user").and_then(|user| user.get("authenticator_types")) {
            self.current_user_authenticator_types = serde_json::from_value(types.clone()).unwrap_or_default();
        }

        for g in guilds {
            self.insert_guild_payload(g);
        }
        for c in parse_list::<Channel>(d.get("private_channels"), "READY.private_channels") {
            for r in &c.recipients {
                self.users.entry(r.id).or_insert_with(|| r.clone());
            }
            self.channels.insert(c.id, c);
        }
        if !same_session {
            self.messages.retain_channels(|id| self.channels.contains_key(&id) || self.unavailable_channels.contains_key(&id));
        }
        self.load_ready_read_states(d);
        self.load_ready_relationships(d);
        self.pinned_dms = parse_list::<Snowflake>(d.get("pinned_dms"), "READY.pinned_dms");
        self.favorite_memes = parse_list::<crate::state::FavoriteMeme>(
            d.get("favorite_memes"),
            "READY.favorite_memes",
        );
        self.load_ready_notes(d);
        self.load_ready_presences(d);
        self.load_ready_user_settings(d);
        self.load_ready_guild_settings(d);
        out.push(StateChange::Ready);
    }
}
