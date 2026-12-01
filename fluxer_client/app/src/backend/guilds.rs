//! Community settings REST calls (`PATCH /guilds/{guild_id}`, owner transfer member search).

use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::{GuildMemberSearchRequest, GuildPatch};
use fluxer_client_core::state::Snowflake;

use super::{Backend, UiEvent, lock};

impl Backend {
    /// Applies a partial community settings update (`PATCH /guilds/{guild_id}`).
    pub fn update_guild(&self, seq: u64, guild_id: Snowflake, patch: GuildPatch) {
        #[cfg(test)]
        super::lock_sent(&self.sent_guild_patches).push((guild_id, patch.clone()));
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.update_guild(&guild_id.to_string(), &patch).await {
                Ok(val) => {
                    lock(&state).apply(&Dispatch { t: "GUILD_UPDATE".to_owned(), s: 0, d: val });
                    let _ = events.send(UiEvent::StateChanged);
                    let _ = events.send(UiEvent::GuildUpdated { seq, guild_id, error: None });
                }
                Err(err) => {
                    let _ = events.send(UiEvent::GuildUpdated {
                        seq,
                        guild_id,
                        error: Some(err.to_string()),
                    });
                }
            }
        });
    }

    /// Searches non-bot, non-self guild members for ownership transfer (`OwnerTransferSection.tsx:44-70`).
    pub fn search_owner_transfer_candidates(&self, seq: u64, guild_id: Snowflake, query: String) {
        let me = lock(&self.state).current_user_id().map(|id| id.to_string());
        let rest = self.rest.clone();
        let events = self.events.clone();
        let trimmed = query.trim().to_owned();
        let req = GuildMemberSearchRequest {
            query: (!trimmed.is_empty()).then_some(trimmed),
            limit: 10,
            offset: 0,
            ..Default::default()
        };
        self.runtime.spawn(async move {
            let result = rest
                .search_guild_members(&guild_id.to_string(), &req)
                .await
                .map(|resp| {
                    resp.members
                        .into_iter()
                        .filter(|m| !m.is_bot && me.as_deref() != Some(m.user_id.as_str()))
                        .take(10)
                        .collect()
                })
                .map_err(|err| err.to_string());
            let _ = events.send(UiEvent::OwnerTransferCandidatesLoaded { seq, guild_id, result });
        });
    }
}
