//! Read marking from shortcuts and opening DMs from the quick switcher.

use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::AckRequest;
use fluxer_client_core::state::Snowflake;

use super::{Backend, UiEvent};

/// `ReadStateAckRequest.read_states` max length.
const ACKS_PER_REQUEST: usize = 100;

impl Backend {
    /// Marks several channels read at once (`ReadStateCommands.bulkAckChannels`):
    /// local state now, then `POST /read-states/ack` in pages of 100.
    pub fn ack_many(&self, acks: &[(Snowflake, Snowflake)]) {
        if acks.is_empty() {
            return;
        }
        let changed = {
            let mut state = self.state();
            let mut changed = false;
            for (channel_id, message_id) in acks {
                changed |= !state.local_ack(*channel_id, *message_id).is_empty();
            }
            changed
        };
        if changed {
            let _ = self.events.send(UiEvent::StateChanged);
        }
        let requests: Vec<AckRequest> = acks
            .iter()
            .map(|(c, m)| AckRequest {
                channel_id: c.to_string(),
                message_id: m.to_string(),
                mention_count: None,
                manual: false,
            })
            .collect();
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            for page in requests.chunks(ACKS_PER_REQUEST) {
                if let Err(err) = rest.ack_messages(page).await {
                    tracing::warn!(%err, "bulk read ack failed");
                }
            }
        });
    }

    /// `POST /users/@me/channels`: opens (or finds) the DM with `user_id`,
    /// adds it to the state and sends `UiEvent::DmOpened`.
    pub fn open_dm(&self, user_id: Snowflake) {
        #[cfg(test)]
        super::lock_sent(&self.opened_dms).push(user_id);
        let backend = self.clone();
        self.runtime.spawn(async move {
            let event = match backend.ensure_dm(user_id).await {
                Ok(channel_id) => UiEvent::DmOpened { channel_id },
                Err(error) => UiEvent::ActionFailed { error },
            };
            let _ = backend.events.send(event);
        });
    }

    async fn ensure_dm(&self, user_id: Snowflake) -> Result<Snowflake, String> {
        let body = self.rest.open_dm(&user_id.to_string()).await.map_err(|err| format!("Could not open the DM: {err}"))?;
        let channel_id = body.get("id").and_then(|v| v.as_str()).and_then(Snowflake::parse)
            .ok_or_else(|| "Could not open the DM: bad response".to_owned())?;
        self.state().apply(&Dispatch { t: "CHANNEL_CREATE".to_owned(), s: 0, d: body });
        Ok(channel_id)
    }

    pub fn prepare_dm_call(
        &self, user_id: Snowflake, existing: Option<Snowflake>,
    ) -> tokio::task::JoinHandle<Result<Snowflake, String>> {
        let backend = self.clone();
        self.runtime.spawn(async move {
            let channel_id = match existing {
                Some(channel_id) => channel_id,
                None => backend.ensure_dm(user_id).await?,
            };
            match backend.rest.is_call_ringable(channel_id).await {
                Ok(true) => Ok(channel_id),
                Ok(false) => Err("You can't start a call in this DM.".to_owned()),
                Err(err) => Err(format!("Could not check call eligibility: {err}")),
            }
        })
    }

    /// Sends an invite without navigating away, even if the recipient has no DM yet.
    pub fn send_invite_in_background(
        &self, recipient: Snowflake, channel_id: Option<Snowflake>, url: String,
    ) -> tokio::task::JoinHandle<Result<(), String>> {
        let url = {
            let state = self.state();
            super::normalize_outgoing_content(&state, url)
        };
        let request = super::SendMessageRequest {
            content: Some(url), nonce: self.next_nonce().to_string(), ..Default::default()
        };
        #[cfg(test)]
        if let Some(id) = channel_id {
            super::lock_sent(&self.sent).push((id, request.clone()));
        }
        let backend = self.clone();
        self.runtime.spawn(async move {
            let channel_id = match channel_id {
                Some(id) => id,
                None => backend.ensure_dm(recipient).await?,
            };
            let body = backend.rest.send_message_request(&channel_id.to_string(), &request)
                .await.map_err(|err| format!("Could not send the invite: {err}"))?;
            if let Ok(message) = serde_json::from_value(body) {
                backend.state().messages.apply_incoming(message);
            }
            let _ = backend.events.send(UiEvent::StateChanged);
            Ok(())
        })
    }

    /// Marks `message_id` (and newer messages) unread (`ReadStateCommands.markAsUnread`).
    /// Updates local read state immediately to the previous loaded message (or
    /// `at_previous_millisecond`), posts a manual ack, and returns the new ack id.
    pub fn mark_message_unread(&self, channel_id: Snowflake, message_id: Snowflake) -> Option<Snowflake> {
        let (ack_id, mention_count) = {
            let mut state = self.state();
            let ack_id = {
                let window = state.messages.window(channel_id)?;
                let idx = window.messages.iter().position(|m| m.id == message_id)?;
                if idx > 0 {
                    window.messages[idx - 1].id
                } else {
                    message_id.at_previous_millisecond()
                }
            };
            if ack_id.0 == 0 {
                return None;
            }
            let mention_count = state.manual_ack_mention_count(channel_id, ack_id);
            state.local_manual_ack(channel_id, ack_id, mention_count);
            (ack_id, mention_count)
        };
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            let ack = AckRequest {
                channel_id: channel_id.to_string(),
                message_id: ack_id.to_string(),
                mention_count: Some(mention_count),
                manual: true,
            };
            if let Err(err) = rest.ack_message(&ack).await {
                tracing::warn!(%err, %channel_id, %message_id, "manual unread ack failed");
            }
        });
        Some(ack_id)
    }
}
