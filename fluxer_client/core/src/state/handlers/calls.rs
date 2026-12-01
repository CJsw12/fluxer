//! DM / group DM call state (`CALL_CREATE`, `CALL_UPDATE`, `CALL_DELETE`).
//! Mirrors `fluxer_app/src/features/voice/state/CallState.ts` and
//! `fluxer_app/src/features/voice/events/Call{Create,Update,Delete}.ts`.

use serde::Serialize;
use serde_json::Value;

use super::{id_field, id_value};
use crate::state::client::{ClientState, StateChange};
use crate::state::ids::Snowflake;

/// Active call metadata tracked per DM / group DM channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActiveCall {
    pub channel_id: Snowflake,
    pub message_id: Option<Snowflake>,
    pub region: Option<String>,
    /// Users currently being rung for this call.
    pub ringing: Vec<Snowflake>,
}

fn parse_ringing(value: Option<&Value>) -> Vec<Snowflake> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items.iter().filter_map(id_value).collect()
}

impl ClientState {
    pub(in crate::state) fn apply_call_create(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(channel_id) = id_field(d, "channel_id") else {
            return;
        };
        let call = ActiveCall {
            channel_id,
            message_id: id_field(d, "message_id"),
            region: d.get("region").and_then(Value::as_str).map(str::to_owned),
            ringing: parse_ringing(d.get("ringing")),
        };
        self.calls.insert(channel_id, call);
        out.push(StateChange::CallUpdated { channel_id });
    }

    pub(in crate::state) fn apply_call_update(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(channel_id) = id_field(d, "channel_id") else {
            return;
        };
        let entry = self.calls.entry(channel_id).or_insert_with(|| ActiveCall {
            channel_id,
            message_id: None,
            region: None,
            ringing: Vec::new(),
        });
        if let Some(message_id) = id_field(d, "message_id") {
            entry.message_id = Some(message_id);
        }
        if let Some(region) = d.get("region").and_then(Value::as_str) {
            entry.region = Some(region.to_owned());
        }
        if d.get("ringing").is_some() {
            entry.ringing = parse_ringing(d.get("ringing"));
        }
        out.push(StateChange::CallUpdated { channel_id });
    }

    pub(in crate::state) fn apply_call_delete(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(channel_id) = id_field(d, "channel_id") else {
            return;
        };
        if self.calls.remove(&channel_id).is_some() {
            out.push(StateChange::CallUpdated { channel_id });
        }
    }

    /// DM / group DM channels currently ringing the logged-in user.
    pub fn incoming_call_channels(&self) -> Vec<Snowflake> {
        let Some(me) = self.current_user_id() else {
            return Vec::new();
        };
        self.calls
            .values()
            .filter(|call| call.ringing.contains(&me))
            .map(|call| call.channel_id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::Dispatch;
    use crate::state::{ClientState, Snowflake, StateChange};

    fn ready_for(me: &str) -> Dispatch {
        Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s1",
                "user": { "id": me, "username": "tester1", "discriminator": "0001" },
                "guilds": [],
                "private_channels": []
            }),
        }
    }

    #[test]
    fn call_create_update_delete_tracks_incoming_ringing() {
        let mut state = ClientState::default();
        state.apply(&ready_for("10"));

        let ch = Snowflake(500);
        let changes = state.apply(&Dispatch {
            t: "CALL_CREATE".to_owned(),
            s: 2,
            d: json!({
                "channel_id": "500",
                "message_id": "501",
                "region": "us-east",
                "ringing": ["10", "20"]
            }),
        });
        assert_eq!(changes, vec![StateChange::CallUpdated { channel_id: ch }]);
        assert_eq!(state.incoming_call_channels(), vec![ch]);
        assert_eq!(state.calls[&ch].region.as_deref(), Some("us-east"));

        // CALL_UPDATE removes current user from ringing (e.g. answered elsewhere or rejected)
        let changes = state.apply(&Dispatch {
            t: "CALL_UPDATE".to_owned(),
            s: 3,
            d: json!({
                "channel_id": "500",
                "ringing": ["20"]
            }),
        });
        assert_eq!(changes, vec![StateChange::CallUpdated { channel_id: ch }]);
        assert!(state.incoming_call_channels().is_empty());

        // CALL_UPDATE re-rings current user without clearing region
        state.apply(&Dispatch {
            t: "CALL_UPDATE".to_owned(),
            s: 4,
            d: json!({
                "channel_id": "500",
                "ringing": ["10"]
            }),
        });
        assert_eq!(state.incoming_call_channels(), vec![ch]);
        assert_eq!(state.calls[&ch].region.as_deref(), Some("us-east"));

        // CALL_DELETE clears the call
        let changes = state.apply(&Dispatch {
            t: "CALL_DELETE".to_owned(),
            s: 5,
            d: json!({ "channel_id": "500" }),
        });
        assert_eq!(changes, vec![StateChange::CallUpdated { channel_id: ch }]);
        assert!(state.calls.is_empty());
        assert!(state.incoming_call_channels().is_empty());
    }
}
