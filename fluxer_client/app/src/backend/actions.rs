//! Message interactions on top of [`Backend`]: reactions, replies, edits,
//! deletes and the typing signal. Each action updates the local state first
//! (so the UI redraws at once), then calls REST on the tokio runtime and
//! rolls the local change back when the call fails. Results reach the UI as
//! `UiEvent::StateChanged`; failures as `UiEvent::ActionFailed` with a message
//! naming the action.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::{
    EditMessageRequest, ExistingAttachment, MessageReference, ReactionEmoji, RestError, SaveMessageMemeRequest,
    SavedMessagesQuery, SendMessageRequest, TypingPlan, TypingThrottle,
};
use fluxer_client_core::state::{
    ClientState, Message, MessageState, PartialEmoji, SavedMessageEntry, Snowflake, Sticker, toggled_suppress_embeds,
};
use serde_json::{Value, json};

#[cfg(test)]
use super::lock_sent;
use super::{Backend, ErrorModalKind, UiEvent, lock};

/// `Some(retry_after_secs)` when a message action was refused by a rate limit (HTTP 429), mirroring
/// `MessageCommands.tsx` (`Math.ceil(retryAfterMs / 1000)`); the inner value is `None` when the
/// server gave no wait time.
pub(super) fn message_rate_limit(err: &RestError) -> Option<Option<u64>> {
    match err {
        RestError::RateLimited { retry_after, .. } => Some(Some(retry_after.as_secs_f64().ceil() as u64)),
        RestError::Api(api) if api.status == 429 => {
            Some(api.body.get("retry_after").and_then(Value::as_f64).map(|secs| secs.ceil().max(1.0) as u64))
        }
        _ => None,
    }
}

/// Locale sent with GIF requests (`GifCommands.localizedQuery`).
const GIF_LOCALE: &str = "en-US";

/// Paces `POST /channels/{c}/typing` for one composer
/// (`TypingSendThrottle.ts`). Clones share the same slot. The composer
/// owner keeps one and passes it to [`Backend::typing_started`].
#[derive(Debug, Clone, Default)]
pub struct TypingSender {
    throttle: Arc<Mutex<TypingThrottle>>,
}

impl TypingSender {
    pub fn new() -> Self {
        Self::default()
    }

    fn throttle(&self) -> MutexGuard<'_, TypingThrottle> {
        self.throttle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The composer was cleared: a scheduled send for `channel_id` is dropped.
    pub fn stopped(&self, channel_id: Snowflake) {
        self.throttle().stop(&channel_id.to_string());
    }

    /// Our message went out: the next keystroke starts a new slot.
    pub fn message_sent(&self) {
        self.throttle().message_sent();
    }
}

/// Whether toggling `emoji` on the message adds it (`None`: the message is
/// not loaded or not sent yet). `ReactionCommands`: a reaction the user
/// already has is removed, anything else is added.
pub fn reaction_adds(state: &ClientState, channel_id: Snowflake, message_id: Snowflake, emoji: &PartialEmoji) -> Option<bool> {
    let message = state.messages.message(channel_id, message_id)?;
    if message.state != MessageState::Sent {
        return None;
    }
    Some(!message.reactions.iter().any(|r| r.emoji == *emoji && r.me))
}

/// The REST path form of a state emoji.
pub fn reaction_emoji(emoji: &PartialEmoji) -> ReactionEmoji {
    match emoji.id {
        Some(id) => ReactionEmoji::custom(emoji.name.clone(), id.to_string()),
        None => ReactionEmoji::unicode(emoji.name.clone()),
    }
}

/// A dispatch built locally, applied through the same reducer as the
/// gateway's (`MESSAGE_UPDATE` merge, `MESSAGE_DELETE` removal).
fn local_dispatch(t: &str, d: Value) -> Dispatch {
    Dispatch { t: t.to_owned(), s: 0, d }
}

fn content_patch(channel_id: Snowflake, message_id: Snowflake, content: &str) -> Dispatch {
    local_dispatch(
        "MESSAGE_UPDATE",
        json!({ "id": message_id.to_string(), "channel_id": channel_id.to_string(), "content": content }),
    )
}

/// Removes a single attachment from a cached message via a local `MESSAGE_UPDATE` patch.
pub(crate) fn remove_message_attachment_locally(
    state: &mut ClientState,
    channel_id: Snowflake,
    message_id: Snowflake,
    attachment_id: &str,
) -> bool {
    let Some(remaining) = state.messages.message(channel_id, message_id).and_then(|message| {
        let before = message.attachments.len();
        let kept: Vec<_> = message
            .attachments
            .iter()
            .filter(|a| a.id.to_string() != attachment_id)
            .cloned()
            .collect();
        (kept.len() < before).then_some(kept)
    }) else {
        return false;
    };
    let Ok(attachments) = serde_json::to_value(&remaining) else {
        return false;
    };
    state.apply(&local_dispatch(
        "MESSAGE_UPDATE",
        json!({
            "id": message_id.to_string(),
            "channel_id": channel_id.to_string(),
            "attachments": attachments,
        }),
    ));
    true
}

impl Backend {
    /// Adds or removes the current user's `emoji` on a message: the pill
    /// changes now, then `PUT`/`DELETE .../reactions/{emoji}/@me`; a failed
    /// call reverts the pill. Returns false when the message is not loaded
    /// (or still pending), so nothing was done.
    pub fn toggle_reaction(&self, channel_id: Snowflake, message_id: Snowflake, emoji: PartialEmoji) -> bool {
        let (add, session_id) = {
            let mut state = self.state();
            let Some(add) = reaction_adds(&state, channel_id, message_id, &emoji) else { return false };
            state.apply_local_reaction(channel_id, message_id, emoji.clone(), add);
            (add, state.session_id.clone())
        };
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let wire = reaction_emoji(&emoji);
            let (channel, message) = (channel_id.to_string(), message_id.to_string());
            let session = session_id.as_deref();
            let result = if add {
                rest.add_reaction(&channel, &message, &wire, session).await
            } else {
                rest.remove_own_reaction(&channel, &message, &wire, session).await
            };
            if let Err(err) = result {
                lock(&state).apply_local_reaction(channel_id, message_id, emoji, !add);
                let verb = if add { "add" } else { "remove" };
                let _ = events.send(UiEvent::ActionFailed { error: format!("Could not {verb} the reaction: {err}") });
                let _ = events.send(UiEvent::StateChanged);
            }
        });
        true
    }

    /// Optimistic reply: a pending row now (with reply reference and
    /// mention flag preserved on the local row), then `POST .../messages`
    /// with a `message_reference` to `reply_to` and
    /// `allowed_mentions.replied_user = mention` (`useMessageSubmission.tsx`).
    /// Returns false before READY (no current user).
    pub fn send_reply(&self, channel_id: Snowflake, content: String, reply_to: Snowflake, mention: bool) -> bool {
        let nonce = self.next_nonce();
        let (guild_id, content) = {
            let mut state = self.state();
            let Some(author) = state.current_user.clone() else { return false };
            let content = super::normalize_outgoing_content(&state, content);
            state.messages.insert_pending_with_reply(
                channel_id,
                nonce,
                content.clone(),
                author,
                Some((reply_to, mention)),
            );
            (state.channels.get(&channel_id).and_then(|c| c.guild_id), content)
        };
        let request = SendMessageRequest {
            content: Some(content),
            nonce: nonce.to_string(),
            message_reference: Some(MessageReference {
                message_id: reply_to.to_string(),
                channel_id: Some(channel_id.to_string()),
                guild_id: guild_id.map(|id| id.to_string()),
                kind: Some(0),
            }),
            allowed_mentions: Some(json!({ "replied_user": mention })),
            flags: 0,
            sticker_ids: Vec::new(),
        };
        self.post_message(channel_id, nonce, request, |err| UiEvent::ActionFailed { error: format!("Reply not sent: {err}") });
        true
    }

    /// Optimistic sticker send (`useTextareaExpressionHandlers.STICKER_SELECT`): an empty-content
    /// row with the sticker now, then `POST .../messages` with `sticker_ids`. Returns false before READY.
    pub fn send_sticker(&self, channel_id: Snowflake, sticker: Sticker) -> bool {
        let nonce = self.next_nonce();
        let sticker_id = sticker.id;
        {
            let mut state = self.state();
            let Some(author) = state.current_user.clone() else { return false };
            state.messages.insert_pending_sticker(channel_id, nonce, author, sticker);
        }
        let request =
            SendMessageRequest { nonce: nonce.to_string(), sticker_ids: vec![sticker_id], ..Default::default() };
        self.post_message(channel_id, nonce, request, |error| UiEvent::SendFailed { error });
        true
    }

    /// `GET /gifs/search` (or `/gifs/trending` without a query) for the picker; the result arrives as
    /// `UiEvent::GifsLoaded { seq }`. Fails when the instance has no GIF provider configured.
    pub fn load_gifs(&self, seq: u64, query: Option<String>) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = match query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                Some(q) => rest.search_gifs(q, GIF_LOCALE).await,
                None => rest.trending_gifs(GIF_LOCALE).await,
            };
            let _ = events.send(UiEvent::GifsLoaded { seq, result: result.map_err(|err| err.to_string()) });
        });
    }

    /// `POST /gifs/register-share`; the picker ignores failures (`GifCommands.registerShare`).
    pub fn register_gif_share(&self, gif_id: String, query: String) {
        #[cfg(test)]
        super::lock_sent(&self.sent_gif_shares).push((gif_id.clone(), query.clone()));
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            if let Err(err) = rest.register_gif_share(&gif_id, &query, GIF_LOCALE).await {
                tracing::debug!(%err, "GIF share registration failed");
            }
        });
    }

    /// Retries a failed local message (`MessageRetryUtils.retryFailedMessage`):
    /// transitions `Failed -> Sending` in place under the same nonce and
    /// re-posts its content (and reply reference + `replied_user` mention
    /// setting, if any). Returns false when the row is not in `Failed` state
    /// or sending in the channel is not currently allowed.
    pub fn retry_failed_message(&self, channel_id: Snowflake, nonce: Snowflake) -> bool {
        let (request, is_reply) = {
            let mut state = self.state();
            if state.current_user_id().is_none() || !state.can_send_messages(channel_id) {
                return false;
            }
            let Some(message) = state.messages.message(channel_id, nonce).cloned() else {
                return false;
            };
            if message.state != MessageState::Failed
                || message.channel_id != channel_id
                || !message.attachments.is_empty()
            {
                return false;
            }
            let Some(nonce_str) = message.nonce.clone() else {
                return false;
            };
            if state.messages.mark_sending(nonce) != Some(channel_id) {
                return false;
            }
            let guild_id = state.channels.get(&channel_id).and_then(|c| c.guild_id);
            let reply_target = message.reply_to();
            let mention = !message.mentions.is_empty();
            let request = SendMessageRequest {
                content: (!message.content.is_empty()).then_some(message.content),
                nonce: nonce_str,
                message_reference: reply_target.map(|reply_to| MessageReference {
                    message_id: reply_to.to_string(),
                    channel_id: Some(channel_id.to_string()),
                    guild_id: guild_id.map(|id| id.to_string()),
                    kind: Some(0),
                }),
                allowed_mentions: reply_target.map(|_| json!({ "replied_user": mention })),
                flags: u32::try_from(message.flags).unwrap_or(0),
                sticker_ids: message.stickers.iter().map(|sticker| sticker.id).collect(),
            };
            (request, reply_target.is_some())
        };
        let failed: fn(String) -> UiEvent = if is_reply {
            |err| UiEvent::ActionFailed { error: format!("Reply not sent: {err}") }
        } else {
            |error| UiEvent::SendFailed { error }
        };
        self.post_message(channel_id, nonce, request, failed);
        true
    }

    /// Optimistic edit: the new content shows now, then `PATCH
    /// .../messages/{id}`; the response replaces the row, a failure restores
    /// the old content. Returns false when the message is not loaded or the
    /// content is unchanged (nothing sent).
    pub fn edit_message(&self, channel_id: Snowflake, message_id: Snowflake, content: String) -> bool {
        let (content, previous, attachments) = {
            let mut state = self.state();
            // `normalizeMessageEditContent`: outgoing emoticon conversion only (no URL sanitization on edits).
            let content = super::apply_emoticon_conversion(&state, content);
            let Some(message) = state.messages.message(channel_id, message_id) else { return false };
            if message.content == content || message.state != MessageState::Sent {
                return false;
            }
            let attachments = if content.is_empty() {
                if message.attachments.is_empty() {
                    return false;
                }
                Some(message.attachments.iter().map(|a| ExistingAttachment { id: a.id }).collect())
            } else {
                None
            };
            let previous = message.content.clone();
            state.apply(&content_patch(channel_id, message_id, &content));
            (content, previous, attachments)
        };
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let edit = EditMessageRequest { content: Some(content), attachments, ..EditMessageRequest::default() };
            let result = rest.edit_message(&channel_id.to_string(), &message_id.to_string(), &edit).await;
            match result {
                Ok(body) if body.get("id").is_some() && body.get("channel_id").is_some() => {
                    lock(&state).apply(&local_dispatch("MESSAGE_UPDATE", body));
                }
                // Edited; MESSAGE_UPDATE carries the server's copy.
                Ok(_) => {}
                Err(err) => {
                    lock(&state).apply(&content_patch(channel_id, message_id, &previous));
                    let _ = events.send(match message_rate_limit(&err) {
                        Some(retry_after_secs) => UiEvent::ErrorModal(ErrorModalKind::EditTooQuick { retry_after_secs }),
                        None => UiEvent::ActionFailed { error: format!("Could not edit the message: {err}") },
                    });
                }
            }
            let _ = events.send(UiEvent::StateChanged);
        });
        true
    }

    /// Deletes a message. A pending or failed local message is only dropped
    /// locally. A sent one is removed after `DELETE .../messages/{id}`
    /// succeeds (not before: the state has no way to put a removed message
    /// back in place without touching the window's paging flags).
    /// Flips SUPPRESS_EMBEDS on a sent message (`toggleSuppressEmbeds`):
    /// `PATCH {flags}`, then the returned message (or the gateway's
    /// MESSAGE_UPDATE) updates the state. Nothing changes locally before the
    /// server agrees. Returns false when the message is not loaded or sent.
    pub fn toggle_suppress_embeds(&self, channel_id: Snowflake, message_id: Snowflake) -> bool {
        let flags = {
            let state = self.state();
            let Some(message) = state.messages.message(channel_id, message_id) else { return false };
            if message.state != MessageState::Sent {
                return false;
            }
            toggled_suppress_embeds(message.flags)
        };
        let Ok(flags) = u32::try_from(flags) else {
            let _ = self.events.send(UiEvent::ActionFailed { error: "Message flags are out of range".to_owned() });
            return false;
        };
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.set_message_flags(&channel_id.to_string(), &message_id.to_string(), flags).await {
                Ok(body) if body.get("id").is_some() && body.get("channel_id").is_some() => {
                    lock(&state).apply(&local_dispatch("MESSAGE_UPDATE", body));
                }
                Ok(_) => {}
                Err(err) => {
                    let _ = events.send(UiEvent::ActionFailed { error: format!("Could not change the embeds: {err}") });
                }
            }
            let _ = events.send(UiEvent::StateChanged);
        });
        true
    }

    /// Publishes (crossposts) an announcement-channel message to following
    /// channels (`POST /channels/{c}/messages/{m}/crosspost`).
    pub fn crosspost_message(&self, channel_id: Snowflake, message_id: Snowflake) -> bool {
        {
            let state = self.state();
            let Some(message) = state.messages.message(channel_id, message_id) else { return false };
            if message.state != MessageState::Sent || message.is_crossposted() {
                return false;
            }
        }
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.crosspost_message(&channel_id.to_string(), &message_id.to_string()).await {
                Ok(body) => {
                    if body.get("id").is_some() && body.get("channel_id").is_some() {
                        lock(&state).apply(&local_dispatch("MESSAGE_UPDATE", body));
                    } else {
                        // Ensure CROSSPOSTED bit is set locally even if the server returns 204/empty
                        // before the gateway MESSAGE_UPDATE arrives.
                        let mut guard = lock(&state);
                        if let Some(msg) = guard.messages.message(channel_id, message_id) {
                            let new_flags = msg.flags | fluxer_client_core::state::message_flags::CROSSPOSTED;
                            let patch = serde_json::json!({
                                "id": message_id.to_string(),
                                "channel_id": channel_id.to_string(),
                                "flags": new_flags,
                            });
                            guard.apply(&local_dispatch("MESSAGE_UPDATE", patch));
                        }
                    }
                    let _ = events.send(UiEvent::MessagePublished { channel_id, message_id, error: None });
                    let _ = events.send(UiEvent::StateChanged);
                }
                Err(err) => {
                    let _ = events.send(UiEvent::MessagePublished {
                        channel_id,
                        message_id,
                        error: Some(format!("Could not publish the message: {err}")),
                    });
                }
            }
        });
        true
    }

    pub fn delete_message(&self, channel_id: Snowflake, message_id: Snowflake) {
        {
            let mut state = self.state();
            let local = state.messages.message(channel_id, message_id).is_some_and(|m| m.state != MessageState::Sent);
            if local {
                if state.messages.remove_pending(channel_id, message_id) {
                    drop(state);
                    let _ = self.events.send(UiEvent::StateChanged);
                }
                return;
            }
        }
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest.delete_message(&channel_id.to_string(), &message_id.to_string()).await {
                Ok(()) => {
                    let delete = json!({ "id": message_id.to_string(), "channel_id": channel_id.to_string() });
                    lock(&state).apply(&local_dispatch("MESSAGE_DELETE", delete));
                }
                Err(err) => {
                    let _ = events.send(UiEvent::ActionFailed { error: format!("Could not delete the message: {err}") });
                }
            }
            let _ = events.send(UiEvent::StateChanged);
        });
    }

    /// Fetches the user's saved favorite memes (`GET /users/@me/memes`) and updates `state.favorite_memes`.
    pub fn load_favorite_memes(&self, seq: u64) {
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = match rest.get_favorite_memes().await {
                Ok(list) => {
                    lock(&state).favorite_memes = list.clone();
                    let _ = events.send(UiEvent::StateChanged);
                    Ok(list)
                }
                Err(err) => Err(err.to_string()),
            };
            let _ = events.send(UiEvent::FavoriteMemesLoaded { seq, result });
        });
    }

    /// Saves a message attachment or embed as a favorite meme (`POST /channels/{c}/messages/{m}/memes`).
    pub fn save_favorite_meme(
        &self,
        channel_id: Snowflake,
        message_id: Snowflake,
        req: SaveMessageMemeRequest,
        url: String,
    ) {
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let expected_token_gen = self.rest.token_generation();
        let (expected_user, expected_ready_gen) = {
            let st = self.state();
            (st.current_user_id(), st.ready_generation())
        };
        let closed = self.closed.clone();
        let attachment_id = req.attachment_id.clone();
        self.runtime.spawn(async move {
            let result = rest
                .save_message_meme_for_generation(
                    &channel_id.to_string(),
                    &message_id.to_string(),
                    &req,
                    expected_token_gen,
                )
                .await;
            if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                return;
            }
            match result {
                Ok(body) => {
                    let mut st = lock(&state);
                    if st.current_user_id() != expected_user || st.ready_generation() != expected_ready_gen {
                        return;
                    }
                    let meme_id = body.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                    if let Ok(meme) = serde_json::from_value::<fluxer_client_core::state::FavoriteMeme>(body.clone())
                        && !meme.id.is_empty()
                    {
                        if let Some(existing) = st.favorite_memes.iter_mut().find(|m| m.id == meme.id) {
                            *existing = meme;
                        } else {
                            st.favorite_memes.push(meme);
                        }
                        let _ = events.send(UiEvent::StateChanged);
                    }
                    drop(st);
                    // The source message attachment id (not the meme's own copy), used for favorite state.
                    let saved_attachment_id = attachment_id;
                    if meme_id.is_empty() {
                        let _ = events.send(UiEvent::FavoriteMemeSaved {
                            meme_id: String::new(),
                            attachment_id: saved_attachment_id,
                            url,
                            error: Some("Saved media response did not include an id.".to_owned()),
                        });
                    } else {
                        let _ = events.send(UiEvent::FavoriteMemeSaved {
                            meme_id,
                            attachment_id: saved_attachment_id,
                            url,
                            error: None,
                        });
                    }
                }
                Err(err) => {
                    let st = lock(&state);
                    if st.current_user_id() != expected_user || st.ready_generation() != expected_ready_gen {
                        return;
                    }
                    drop(st);
                    let _ = events.send(UiEvent::FavoriteMemeSaved {
                        meme_id: String::new(),
                        attachment_id,
                        url,
                        error: Some(format!("Could not save media to favorites: {err}")),
                    });
                }
            }
        });
    }

    /// Creates a saved favorite meme from a GIF URL (`POST /users/@me/memes`,
    /// `FavoriteMemeCommands.createFavoriteMemeFromUrl`).
    pub fn save_favorite_meme_from_url(&self, req: fluxer_client_core::rest::CreateFavoriteMemeRequest, url: String) {
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let expected_token_gen = self.rest.token_generation();
        let (expected_user, expected_ready_gen) = {
            let st = self.state();
            (st.current_user_id(), st.ready_generation())
        };
        let closed = self.closed.clone();
        self.runtime.spawn(async move {
            let result = rest.create_favorite_meme_from_url_for_generation(&req, expected_token_gen).await;
            if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                return;
            }
            match result {
                Ok(body) => {
                    let mut st = lock(&state);
                    if st.current_user_id() != expected_user || st.ready_generation() != expected_ready_gen {
                        return;
                    }
                    let meme_id = body.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                    if let Ok(meme) = serde_json::from_value::<fluxer_client_core::state::FavoriteMeme>(body.clone())
                        && !meme.id.is_empty()
                    {
                        if let Some(existing) = st.favorite_memes.iter_mut().find(|m| m.id == meme.id) {
                            *existing = meme;
                        } else {
                            st.favorite_memes.push(meme);
                        }
                        let _ = events.send(UiEvent::StateChanged);
                    }
                    drop(st);
                    let error = meme_id
                        .is_empty()
                        .then(|| "Saved media response did not include an id.".to_owned());
                    let _ = events.send(UiEvent::FavoriteMemeSaved {
                        meme_id,
                        attachment_id: None,
                        url,
                        error,
                    });
                }
                Err(err) => {
                    let st = lock(&state);
                    if st.current_user_id() != expected_user || st.ready_generation() != expected_ready_gen {
                        return;
                    }
                    drop(st);
                    let _ = events.send(UiEvent::FavoriteMemeSaved {
                        meme_id: String::new(),
                        attachment_id: None,
                        url,
                        error: Some(format!("Could not save media to favorites: {err}")),
                    });
                }
            }
        });
    }

    /// Removes a saved favorite meme (`DELETE /users/@me/memes/{meme_id}`).
    pub fn delete_favorite_meme(&self, meme_id: String) {
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let expected_token_gen = self.rest.token_generation();
        let (expected_user, expected_ready_gen) = {
            let st = self.state();
            (st.current_user_id(), st.ready_generation())
        };
        let closed = self.closed.clone();
        self.runtime.spawn(async move {
            let result = rest.delete_favorite_meme_for_generation(&meme_id, expected_token_gen).await;
            if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                return;
            }
            match result {
                Ok(()) => {
                    let mut st = lock(&state);
                    if st.current_user_id() != expected_user || st.ready_generation() != expected_ready_gen {
                        return;
                    }
                    st.favorite_memes.retain(|m| m.id != meme_id);
                    drop(st);
                    let _ = events.send(UiEvent::StateChanged);
                    let _ = events.send(UiEvent::FavoriteMemeDeleted { meme_id, error: None });
                }
                Err(err) => {
                    let st = lock(&state);
                    if st.current_user_id() != expected_user || st.ready_generation() != expected_ready_gen {
                        return;
                    }
                    drop(st);
                    let _ = events.send(UiEvent::FavoriteMemeDeleted {
                        meme_id,
                        error: Some(format!("Could not remove media from favorites: {err}")),
                    });
                }
            }
        });
    }

    /// Deletes a single attachment from a sent message (`DELETE /channels/{c}/messages/{m}/attachments/{a}`).
    /// `DELETE .../reactions` (MANAGE_MESSAGES). The gateway's `MESSAGE_REACTION_REMOVE_ALL`
    /// clears the pills; a failure is reported as a toast.
    pub fn remove_all_reactions(&self, channel_id: Snowflake, message_id: Snowflake) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            if let Err(err) = rest.remove_all_reactions(&channel_id.to_string(), &message_id.to_string()).await {
                let _ = events.send(UiEvent::ActionFailed { error: format!("Could not remove all reactions: {err}") });
            }
        });
    }

    /// Loads up to `limit` users who reacted with `emoji` (`ReactionTooltip.tsx` shows 3). The
    /// receiver yields their display names (global name, else username).
    pub fn fetch_reaction_users(
        &self,
        channel_id: Snowflake,
        message_id: Snowflake,
        emoji: PartialEmoji,
        limit: u8,
    ) -> tokio::sync::oneshot::Receiver<Result<Vec<String>, String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            let wire = reaction_emoji(&emoji);
            let query = fluxer_client_core::rest::ReactionUsersQuery { limit: Some(limit), after: None };
            let result = rest
                .get_reaction_users(&channel_id.to_string(), &message_id.to_string(), &wire, &query)
                .await
                .map(|value| reaction_user_names(&value))
                .map_err(|err| err.to_string());
            let _ = tx.send(result);
        });
        rx
    }

    /// One page of reactors for `MessageReactionsModal` (`limit` 1..=100, `after` = last user id of the
    /// previous page).
    pub fn fetch_reaction_page(
        &self,
        channel_id: Snowflake,
        message_id: Snowflake,
        emoji: PartialEmoji,
        limit: u8,
        after: Option<String>,
    ) -> tokio::sync::oneshot::Receiver<Result<fluxer_client_core::rest::ReactionUsersPage, String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            let wire = reaction_emoji(&emoji);
            let query = fluxer_client_core::rest::ReactionUsersQuery { limit: Some(limit), after };
            let result = rest
                .get_reaction_users(&channel_id.to_string(), &message_id.to_string(), &wire, &query)
                .await
                .map(|value| fluxer_client_core::rest::ReactionUsersPage::from_value(&value))
                .map_err(|err| err.to_string());
            let _ = tx.send(result);
        });
        rx
    }

    /// `DELETE .../reactions/{emoji}/{user}` (MANAGE_MESSAGES): another user's reaction. The gateway's
    /// `MESSAGE_REACTION_REMOVE` updates the pill counts.
    pub fn remove_user_reaction(&self, channel_id: Snowflake, message_id: Snowflake, emoji: PartialEmoji, user_id: Snowflake) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let wire = reaction_emoji(&emoji);
            let result = rest
                .remove_user_reaction(&channel_id.to_string(), &message_id.to_string(), &wire, &user_id.to_string())
                .await;
            if let Err(err) = result {
                let _ = events.send(UiEvent::ActionFailed { error: format!("Could not remove the reaction: {err}") });
            }
        });
    }

    /// `DELETE .../reactions/{emoji}` (MANAGE_MESSAGES): every user's reaction with that emoji.
    pub fn remove_reaction_emoji(&self, channel_id: Snowflake, message_id: Snowflake, emoji: PartialEmoji) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let wire = reaction_emoji(&emoji);
            if let Err(err) = rest.remove_reaction_emoji(&channel_id.to_string(), &message_id.to_string(), &wire).await {
                let _ = events.send(UiEvent::ActionFailed { error: format!("Could not remove the reaction: {err}") });
            }
        });
    }

    /// Loads the guild's emoji (`sticker == false`) or sticker list for the Community settings tabs.
    pub fn list_guild_expressions(&self, seq: u64, guild_id: Snowflake, sticker: bool) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let gid = guild_id.to_string();
            let result = if sticker { rest.list_guild_stickers(&gid).await } else { rest.list_guild_emojis(&gid).await };
            let _ = events.send(UiEvent::GuildExpressionsLoaded {
                seq,
                guild_id,
                sticker,
                result: result.map_err(|err| err.to_string()),
            });
        });
    }

    /// Uploads prepared emoji `(name, base64 data URL)` pairs through the bulk endpoint; failed entries come back
    /// as one joined error string.
    pub fn upload_guild_emojis(&self, seq: u64, guild_id: Snowflake, emojis: Vec<(String, String)>) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let error = match rest.bulk_create_guild_emojis(&guild_id.to_string(), &emojis).await {
                Ok(body) => {
                    let failed = body
                        .get("failed")
                        .and_then(serde_json::Value::as_array)
                        .map(|list| {
                            list.iter()
                                .map(|f| {
                                    let name = f.get("name").and_then(serde_json::Value::as_str).unwrap_or("?");
                                    let why = f.get("error").and_then(serde_json::Value::as_str).unwrap_or("failed");
                                    format!("{name}: {why}")
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    (!failed.is_empty()).then(|| failed.join("; "))
                }
                Err(err) => Some(err.to_string()),
            };
            let _ = events.send(UiEvent::GuildExpressionChanged { seq, guild_id, sticker: false, error });
        });
    }

    /// Uploads prepared sticker `(name, base64 data URL)` pairs through the bulk endpoint; failed entries come back
    /// as one joined error string.
    pub fn upload_guild_stickers(&self, seq: u64, guild_id: Snowflake, stickers: Vec<(String, String)>) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let error = match rest.bulk_create_guild_stickers(&guild_id.to_string(), &stickers).await {
                Ok(body) => {
                    let failed = body
                        .get("failed")
                        .and_then(serde_json::Value::as_array)
                        .map(|list| {
                            list.iter()
                                .map(|f| {
                                    let name = f.get("name").and_then(serde_json::Value::as_str).unwrap_or("?");
                                    let why = f.get("error").and_then(serde_json::Value::as_str).unwrap_or("failed");
                                    format!("{name}: {why}")
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    (!failed.is_empty()).then(|| failed.join("; "))
                }
                Err(err) => Some(err.to_string()),
            };
            let _ = events.send(UiEvent::GuildExpressionChanged { seq, guild_id, sticker: true, error });
        });
    }

    /// Renames a guild emoji, or a sticker (keeping its description and tags).
    pub fn rename_guild_expression(&self, seq: u64, guild_id: Snowflake, id: Snowflake, sticker: bool, name: String, description: String, tags: Vec<String>) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let (gid, eid) = (guild_id.to_string(), id.to_string());
            let result = if sticker {
                rest.update_guild_sticker(&gid, &eid, &name, &description, &tags).await
            } else {
                rest.rename_guild_emoji(&gid, &eid, &name).await
            };
            let _ = events.send(UiEvent::GuildExpressionChanged {
                seq,
                guild_id,
                sticker,
                error: result.err().map(|err| err.to_string()),
            });
        });
    }

    /// Deletes a guild emoji or sticker (the caller has already shown the confirmation modal).
    pub fn delete_guild_expression(&self, seq: u64, guild_id: Snowflake, id: Snowflake, sticker: bool) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let (gid, eid) = (guild_id.to_string(), id.to_string());
            let result = if sticker { rest.delete_guild_sticker(&gid, &eid).await } else { rest.delete_guild_emoji(&gid, &eid).await };
            let _ = events.send(UiEvent::GuildExpressionChanged {
                seq,
                guild_id,
                sticker,
                error: result.err().map(|err| err.to_string()),
            });
        });
    }

    /// `POST /guilds/{guild_id}/emojis/clone`: copies `emoji_id` into `guild_id` (`GuildEmojiCommands.clone`).
    pub fn clone_guild_emoji(&self, guild_id: Snowflake, emoji_id: Snowflake, source: String, target: String) {
        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let error = rest
                .clone_guild_emoji(&guild_id.to_string(), &emoji_id.to_string())
                .await
                .err()
                .map(|err| err.to_string());
            let _ = events.send(UiEvent::EmojiCloned { source, target, error });
        });
    }

    pub fn delete_message_attachment(
        &self,
        channel_id: Snowflake,
        message_id: Snowflake,
        attachment_id: String,
    ) {
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            match rest
                .delete_message_attachment(&channel_id.to_string(), &message_id.to_string(), &attachment_id)
                .await
            {
                Ok(()) => {
                    remove_message_attachment_locally(&mut lock(&state), channel_id, message_id, &attachment_id);
                    let _ = events.send(UiEvent::AttachmentDeleted {
                        channel_id,
                        message_id,
                        attachment_id,
                        error: None,
                    });
                    let _ = events.send(UiEvent::StateChanged);
                }
                Err(err) => {
                    let _ = events.send(UiEvent::AttachmentDeleted {
                        channel_id,
                        message_id,
                        attachment_id,
                        error: Some(format!("Could not delete attachment: {err}")),
                    });
                }
            }
        });
    }

    /// The composer changed in `channel_id`: schedules `POST
    /// /channels/{c}/typing` as [`TypingThrottle`] decides (1.5 s delay,
    /// at most once per 8 s). A failed call is only logged.
    pub fn typing_started(&self, typing: &TypingSender, channel_id: Snowflake) {
        let channel = channel_id.to_string();
        let plan = typing.throttle().start(&channel, Instant::now());
        let TypingPlan::SendAfter(delay) = plan else { return };
        let rest = self.rest.clone();
        let typing = typing.clone();
        self.runtime.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            if !typing.throttle().take_due(&channel) {
                return;
            }
            if let Err(err) = rest.trigger_typing(&channel).await {
                log_typing_error(&err);
            }
        });
    }

    /// Pins or unpins a sent message optimistically (`ChannelPinsCommands`),
    /// rolling back `pinned` on REST error.
    pub fn toggle_pin(&self, channel_id: Snowflake, message_id: Snowflake, pin: bool) -> bool {
        let already = {
            let mut state = self.state();
            let Some(message) = state.messages.message(channel_id, message_id) else {
                return false;
            };
            if message.state != MessageState::Sent || message.pinned == pin {
                return false;
            }
            state.apply(&pin_patch(channel_id, message_id, pin));
            pin
        };
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let (ch, msg) = (channel_id.to_string(), message_id.to_string());
            let result = if already {
                rest.pin_message(&ch, &msg).await
            } else {
                rest.unpin_message(&ch, &msg).await
            };
            if let Err(err) = result {
                lock(&state).apply(&pin_patch(channel_id, message_id, !already));
                let dm_restricted = matches!(
                    err.code(),
                    Some("CANNOT_SEND_MESSAGES_TO_USER" | "COMMUNITY_MEMBER_DMS_DISABLED")
                );
                let _ = events.send(UiEvent::ErrorModal(ErrorModalKind::PinFailed { unpin: !already, dm_restricted }));
                let _ = events.send(UiEvent::StateChanged);
            }
        });
        true
    }

    /// Loads `GET /users/@me/saved-messages` and replaces `ClientState.saved_messages`.
    pub fn load_saved_messages(&self) {
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let query = SavedMessagesQuery { limit: Some(50), before: None };
            let error = match rest.list_saved_messages(&query).await {
                Ok(body) => {
                    let entries = parse_saved_entries(&body);
                    lock(&state).set_saved_messages(entries);
                    let _ = events.send(UiEvent::StateChanged);
                    None
                }
                Err(err) => Some(err.to_string()),
            };
            let _ = events.send(UiEvent::SavedMessagesLoaded { error });
        });
    }

    /// Optimistically bookmarks or unbookmarks a sent message (`SavedMessageCommands`),
    /// rolling back on REST failure.
    pub fn toggle_bookmark(&self, channel_id: Snowflake, message_id: Snowflake) -> bool {
        let (remove_existing, rollback) = {
            let mut state = self.state();
            if let Some(existing) = state.remove_local_saved_message(message_id) {
                (true, Some(existing))
            } else {
                let message = state.messages.message(channel_id, message_id).cloned();
                if message.as_ref().is_some_and(|m| m.state != MessageState::Sent) {
                    return false;
                }
                let entry = SavedMessageEntry {
                    id: message_id,
                    channel_id,
                    message_id,
                    message,
                };
                state.apply_local_saved_message(entry);
                (false, None)
            }
        };
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = if remove_existing {
                rest.unsave_message(&message_id.to_string()).await
            } else {
                rest.save_message(&channel_id.to_string(), &message_id.to_string()).await
            };
            if let Err(err) = result {
                let mut st = lock(&state);
                if remove_existing {
                    if let Some(entry) = rollback {
                        st.apply_local_saved_message(entry);
                    }
                } else {
                    st.remove_local_saved_message(message_id);
                }
                drop(st);
                let verb = if remove_existing { "remove bookmark for" } else { "bookmark" };
                let _ = events.send(UiEvent::ActionFailed {
                    error: format!("Could not {verb} the message: {err}"),
                });
                let _ = events.send(UiEvent::StateChanged);
            }
        });
        true
    }

    /// Forwards `message_id` from `source_channel_id` to every channel in `target_channels`
    /// (`MessageCommands.forward`), optionally followed by a comment message.
    pub fn forward_message(
        &self,
        seq: u64,
        source_channel_id: Snowflake,
        source_guild_id: Option<Snowflake>,
        message_id: Snowflake,
        target_channels: Vec<Snowflake>,
        comment: Option<String>,
    ) {
        if target_channels.is_empty() {
            return;
        }
        let trimmed_comment = comment
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(|text| {
                let state = self.state();
                super::normalize_outgoing_content(&state, text)
            });
        let mut jobs: Vec<(Snowflake, SendMessageRequest, Option<SendMessageRequest>)> =
            Vec::with_capacity(target_channels.len());
        for &target in &target_channels {
            let fwd_nonce = self.next_nonce();
            let fwd_req = SendMessageRequest {
                content: Some(String::new()),
                nonce: fwd_nonce.to_string(),
                message_reference: Some(MessageReference {
                    message_id: message_id.to_string(),
                    channel_id: Some(source_channel_id.to_string()),
                    guild_id: source_guild_id.map(|g| g.to_string()),
                    kind: Some(1),
                }),
                allowed_mentions: None,
                flags: 0,
                sticker_ids: Vec::new(),
            };
            let comment_req = trimmed_comment.as_ref().map(|text| SendMessageRequest {
                content: Some(text.clone()),
                nonce: self.next_nonce().to_string(),
                ..SendMessageRequest::default()
            });
            #[cfg(test)]
            {
                lock_sent(&self.sent).push((target, fwd_req.clone()));
                if let Some(c) = &comment_req {
                    lock_sent(&self.sent).push((target, c.clone()));
                }
            }
            jobs.push((target, fwd_req, comment_req));
        }

        let rest = self.rest.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let mut error = None;
            for (target, fwd_req, comment_req) in jobs {
                if let Err(err) = rest.send_message_request(&target.to_string(), &fwd_req).await {
                    error = Some(err.to_string());
                    break;
                }
                if let Some(c_req) = comment_req
                    && let Err(err) = rest.send_message_request(&target.to_string(), &c_req).await
                {
                    error = Some(err.to_string());
                    break;
                }
            }
            let _ = events.send(UiEvent::MessageForwarded { seq, target_channels, error });
        });
    }
}

fn pin_patch(channel_id: Snowflake, message_id: Snowflake, pinned: bool) -> Dispatch {
    local_dispatch(
        "MESSAGE_UPDATE",
        json!({ "id": message_id.to_string(), "channel_id": channel_id.to_string(), "pinned": pinned }),
    )
}

fn parse_saved_entries(body: &Value) -> Vec<SavedMessageEntry> {
    body.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let message_id = item.get("message_id").and_then(Value::as_str).and_then(Snowflake::parse)?;
                    let channel_id = item.get("channel_id").and_then(Value::as_str).and_then(Snowflake::parse)?;
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .and_then(Snowflake::parse)
                        .unwrap_or(message_id);
                    let message = item
                        .get("message")
                        .filter(|v| !v.is_null())
                        .and_then(|v| serde_json::from_value::<Message>(v.clone()).ok());
                    Some(SavedMessageEntry { id, channel_id, message_id, message })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn log_typing_error(err: &RestError) {
    tracing::debug!(%err, "typing indicator not sent");
}

/// Display names from a reaction-users response (`[user]` or `{items: [user]}`).
fn reaction_user_names(value: &Value) -> Vec<String> {
    let items = value.get("items").unwrap_or(value);
    items
        .as_array()
        .map(|users| {
            users
                .iter()
                .filter_map(|u| {
                    let global = u.get("global_name").and_then(Value::as_str).filter(|n| !n.is_empty());
                    global.or_else(|| u.get("username").and_then(Value::as_str)).map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use fluxer_client_core::rest::Endpoints;
    use fluxer_client_core::state::{LoadMode, Message};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::backend::instance_from_endpoints;

    #[test]
    fn reaction_user_names_accepts_items_and_plain_arrays() {
        let items = json!({"items": [{"username": "a", "global_name": "Alpha"}, {"username": "b", "global_name": ""}], "has_more": false});
        assert_eq!(reaction_user_names(&items), vec!["Alpha".to_owned(), "b".to_owned()]);
        assert_eq!(reaction_user_names(&json!([{"username": "c"}])), vec!["c".to_owned()]);
        assert!(reaction_user_names(&json!({})).is_empty());
    }

    const CHANNEL: Snowflake = Snowflake(11);

    fn message_id(n: u64) -> Snowflake {
        Snowflake::from_unix_ms(1_763_000_000_000 + n * 1000)
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime")
    }

    /// A backend whose REST client has no token: every call fails at once
    /// with `NotAuthenticated`, without touching the network.
    fn backend(rt: &tokio::runtime::Runtime) -> (Backend, UnboundedReceiver<UiEvent>) {
        let endpoints = Endpoints {
            api_code_version: 1,
            api: "https://fluxer.invalid/api".to_owned(),
            gateway: "wss://fluxer.invalid/gateway".to_owned(),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: "https://fluxer.invalid/.well-known/fluxer".to_owned(),
            document: json!({}),
        };
        let instance = instance_from_endpoints(endpoints, false).expect("rest client");
        let (backend, events) = Backend::new(rt.handle().clone(), instance.rest, None);
        {
            let mut state = backend.state();
            state.apply(&local_dispatch(
                "READY",
                json!({ "session_id": "session-1", "user": { "id": "100", "username": "me" },
                        "guilds": [], "private_channels": [{ "id": CHANNEL.to_string(), "type": 1 }], "read_states": [] }),
            ));
            let page: Vec<Message> = [(2, "200", "second"), (1, "100", "first")]
                .iter()
                .map(|(n, author, content)| {
                    serde_json::from_value(json!({
                        "id": message_id(*n).to_string(),
                        "channel_id": CHANNEL.to_string(),
                        "author": { "id": author, "username": format!("u{author}") },
                        "content": content,
                        "timestamp": "2026-11-18T10:20:30.000000+00:00",
                        "reactions": [{ "emoji": { "id": null, "name": "👍" }, "count": 2, "me": false }]
                    }))
                    .expect("message fixture")
                })
                .collect();
            state.messages.load(CHANNEL, page, LoadMode::Replace);
        }
        (backend, events)
    }

    fn thumbs() -> PartialEmoji {
        PartialEmoji { id: None, name: "👍".to_owned(), animated: false }
    }

    fn reaction(backend: &Backend, n: u64) -> Option<(u32, bool)> {
        let state = backend.state();
        let message = state.messages.message(CHANNEL, message_id(n))?;
        message.reactions.iter().find(|r| r.emoji == thumbs()).map(|r| (r.count, r.me))
    }

    fn content(backend: &Backend, n: u64) -> Option<String> {
        backend.state().messages.message(CHANNEL, message_id(n)).map(|m| m.content.clone())
    }

    /// Waits for the first `ActionFailed` the spawned task sends.
    fn next_failure(rt: &tokio::runtime::Runtime, events: &mut UnboundedReceiver<UiEvent>) -> String {
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(event) = events.recv().await {
                    if let UiEvent::ActionFailed { error } = event {
                        return error;
                    }
                }
                String::new()
            })
            .await
            .unwrap_or_default()
        })
    }

    #[test]
    fn reaction_toggle_is_optimistic_and_rolls_back() {
        let rt = runtime();
        let (backend, mut events) = backend(&rt);
        assert!(backend.toggle_reaction(CHANNEL, message_id(2), thumbs()));
        assert_eq!(reaction(&backend, 2), Some((3, true)), "pill updated before the REST call");
        assert_eq!(events.try_recv().ok(), Some(UiEvent::StateChanged));
        let error = next_failure(&rt, &mut events);
        assert!(error.starts_with("Could not add the reaction"), "{error}");
        assert_eq!(reaction(&backend, 2), Some((2, false)), "rolled back after the failure");
    }

    #[test]
    fn removing_own_reaction_rolls_back_too() {
        let rt = runtime();
        let (backend, mut events) = backend(&rt);
        backend.state().apply_local_reaction(CHANNEL, message_id(1), thumbs(), true);
        assert_eq!(reaction(&backend, 1), Some((3, true)));
        assert!(backend.toggle_reaction(CHANNEL, message_id(1), thumbs()));
        assert_eq!(reaction(&backend, 1), Some((2, false)));
        let error = next_failure(&rt, &mut events);
        assert!(error.starts_with("Could not remove the reaction"), "{error}");
        assert_eq!(reaction(&backend, 1), Some((3, true)));
    }

    #[test]
    fn reaction_on_unknown_message_does_nothing() {
        let rt = runtime();
        let (backend, mut events) = backend(&rt);
        assert!(!backend.toggle_reaction(CHANNEL, message_id(9), thumbs()));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn custom_emoji_uses_name_and_id() {
        let custom = PartialEmoji { id: Some(Snowflake(55)), name: "blob".to_owned(), animated: true };
        assert_eq!(reaction_emoji(&custom), ReactionEmoji::custom("blob", "55"));
        assert_eq!(reaction_emoji(&thumbs()), ReactionEmoji::unicode("👍"));
    }

    #[test]
    fn edit_is_optimistic_and_restores_on_failure() {
        let rt = runtime();
        let (backend, mut events) = backend(&rt);
        assert!(!backend.edit_message(CHANNEL, message_id(1), "first".to_owned()), "unchanged content is not sent");
        assert!(backend.edit_message(CHANNEL, message_id(1), "edited".to_owned()));
        assert_eq!(content(&backend, 1).as_deref(), Some("edited"));
        let error = next_failure(&rt, &mut events);
        assert!(error.starts_with("Could not edit"), "{error}");
        assert_eq!(content(&backend, 1).as_deref(), Some("first"));
    }

    #[test]
    fn failed_delete_keeps_the_message() {
        let rt = runtime();
        let (backend, mut events) = backend(&rt);
        backend.delete_message(CHANNEL, message_id(1));
        let error = next_failure(&rt, &mut events);
        assert!(error.starts_with("Could not delete"), "{error}");
        assert_eq!(content(&backend, 1).as_deref(), Some("first"));
    }

    #[test]
    fn failed_reply_marks_the_pending_row_and_retries_in_place() {
        let rt = runtime();
        let (backend, mut events) = backend(&rt);
        assert!(backend.send_reply(CHANNEL, "re".to_owned(), message_id(2), false));
        let error = next_failure(&rt, &mut events);
        assert!(error.starts_with("Reply not sent"), "{error}");
        let nonce = {
            let state = backend.state();
            let window = state.messages.window(CHANNEL).expect("window");
            let last = window.messages.last().expect("pending row");
            assert_eq!((last.content.as_str(), last.state), ("re", MessageState::Failed));
            assert_eq!(last.reply_to(), Some(message_id(2)));
            last.id
        };
        // Retry transitions Failed -> Sending under the same nonce and re-posts with the reply reference.
        assert!(!backend.retry_failed_message(CHANNEL, message_id(2)), "sent message cannot be retried");
        assert!(backend.retry_failed_message(CHANNEL, nonce));
        let error = next_failure(&rt, &mut events);
        assert!(error.starts_with("Reply not sent"), "{error}");
        assert_eq!(
            backend.state().messages.message(CHANNEL, nonce).map(|m| m.state),
            Some(MessageState::Failed),
        );
        // A failed local row is deleted without REST.
        backend.delete_message(CHANNEL, nonce);
        assert_eq!(backend.state().messages.window(CHANNEL).map(|w| w.messages.len()), Some(2));
    }

    #[test]
    fn typing_sender_throttles_per_channel() {
        let rt = runtime();
        let (backend, _events) = backend(&rt);
        let typing = TypingSender::new();
        backend.typing_started(&typing, CHANNEL);
        // A second keystroke while a send is scheduled is throttled.
        assert_eq!(typing.throttle().start(&CHANNEL.to_string(), Instant::now()), TypingPlan::Throttled);
        typing.stopped(CHANNEL);
        assert!(!typing.throttle().take_due(&CHANNEL.to_string()), "stopped before it fired");
    }

    #[test]
    fn remove_message_attachment_locally_drops_only_target_attachment() {
        let mut state = ClientState::new();
        let msg: Message = serde_json::from_value(json!({
            "id": "500",
            "channel_id": "10",
            "content": "photos",
            "timestamp": "2026-11-18T10:00:00+00:00",
            "author": { "id": "1", "username": "me" },
            "attachments": [
                { "id": "701", "filename": "a.png", "content_type": "image/png", "url": "https://cdn/a.png" },
                { "id": "702", "filename": "b.png", "content_type": "image/png", "url": "https://cdn/b.png" }
            ]
        }))
        .expect("message");
        state.messages.load(CHANNEL, vec![msg], fluxer_client_core::state::LoadMode::Replace);

        assert!(remove_message_attachment_locally(&mut state, CHANNEL, Snowflake(500), "701"));
        let remaining: Vec<String> = state
            .messages
            .message(CHANNEL, Snowflake(500))
            .expect("message still present")
            .attachments
            .iter()
            .map(|a| a.id.to_string())
            .collect();
        assert_eq!(remaining, vec!["702".to_owned()]);
        assert!(!remove_message_attachment_locally(&mut state, CHANNEL, Snowflake(500), "701"));
        assert!(!remove_message_attachment_locally(&mut state, CHANNEL, Snowflake(999), "702"));
    }
}
