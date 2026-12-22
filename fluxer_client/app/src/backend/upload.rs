//! Messages with attachments: `POST /channels/{c}/messages` as multipart
//! (`RestClient::send_message_with_files`) with an optimistic pending row
//! and progress events.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::collections::BTreeMap;

use fluxer_client_core::rest::{
    MessageReference, RestError, SendMessageRequest, UploadFile, UploadOptions, UploadProgress,
};
use fluxer_client_core::state::{Message, Snowflake};
use serde_json::json;

use super::{Backend, UiEvent, UploadFailure, lock};

/// One multipart send as the test log records it.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct SentUpload {
    pub channel_id: Snowflake,
    pub request: SendMessageRequest,
    pub files: Vec<UploadFile>,
    pub max_file_size: u64,
}

/// `accessibility.sequentialFileSend`: file messages start uploading only after the previous one ended.
static SEQUENTIAL_FILE_SEND: AtomicBool = AtomicBool::new(false);
/// Completion signal of the most recently queued sequential upload (dropped when that upload ends).
static UPLOAD_CHAIN: Mutex<Option<tokio::sync::oneshot::Receiver<()>>> = Mutex::new(None);
static UPLOAD_CANCEL: Mutex<Option<BTreeMap<(usize, Snowflake), tokio::sync::oneshot::Sender<()>>>> = Mutex::new(None);

/// Turns ordered (one at a time) file-message uploads on or off.
pub(crate) fn set_sequential_file_send(enabled: bool) {
    SEQUENTIAL_FILE_SEND.store(enabled, Ordering::Relaxed);
}

/// Reply target of a message with files: (message, ping the author).
pub type ReplyTo = (Snowflake, bool);

impl Backend {
    pub(crate) fn cancel_upload(&self, nonce: Snowflake) {
        let key = (Arc::as_ptr(&self.state) as usize, nonce);
        if let Some(cancel) = UPLOAD_CANCEL.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.remove(&key)) {
            let _ = cancel.send(());
        }
    }
    /// Optimistic send of `content` plus `files` (1..=10): a pending row
    /// now ("Uploading… N%" while `UiEvent::UploadProgress` arrives), then
    /// the multipart POST. Returns the pending row's nonce; `None` before
    /// READY (no current user). `UiEvent::UploadEnded` reports the end
    /// either way, including failure after the message window was reset.
    pub fn send_with_files(
        &self,
        channel_id: Snowflake,
        content: String,
        files: Vec<UploadFile>,
        reply: Option<ReplyTo>,
        max_file_size: u64,
    ) -> Option<Snowflake> {
        self.send_with_files_flagged(channel_id, content, files, reply, max_file_size, 0)
    }

    /// Like [`Self::send_with_files`] but also sets `SendMessageRequest.flags`
    /// (e.g. `message_flags::VOICE_MESSAGE as u32`).
    pub fn send_with_files_flagged(
        &self,
        channel_id: Snowflake,
        content: String,
        files: Vec<UploadFile>,
        reply: Option<ReplyTo>,
        max_file_size: u64,
        flags: u32,
    ) -> Option<Snowflake> {
        let nonce = self.next_nonce();
        let (guild_id, author_id, content) = {
            let mut state = self.state();
            if !state.can_attach_files(channel_id) {
                return None;
            }
            let author = state.current_user.clone()?;
            let author_id = author.id;
            let content = super::normalize_outgoing_content(&state, content);
            let placeholders = files
                .iter()
                .enumerate()
                .map(|(i, f)| fluxer_client_core::state::Attachment {
                    id: Snowflake(i as u64),
                    filename: f.filename.clone(),
                    title: None,
                    description: None,
                    content_type: f.content_type.clone(),
                    size: upload_source_len(&f.source),
                    url: None,
                    proxy_url: None,
                    width: None,
                    height: None,
                    placeholder: None,
                    flags: f.flags,
                    duration: f.duration,
                    waveform: f.waveform.clone(),
                    expires_at: None,
                    expired: false,
                })
                .collect();
            state.messages.insert_pending_full(
                channel_id,
                nonce,
                content.clone(),
                author,
                reply,
                placeholders,
            );
            (state.channels.get(&channel_id).and_then(|c| c.guild_id), author_id, content)
        };
        let request = SendMessageRequest {
            content: (!content.is_empty()).then_some(content),
            nonce: nonce.to_string(),
            message_reference: reply.map(|(message_id, _)| MessageReference {
                message_id: message_id.to_string(),
                channel_id: Some(channel_id.to_string()),
                guild_id: guild_id.map(|id| id.to_string()),
                kind: Some(0),
            }),
            allowed_mentions: reply.map(|(_, mention)| json!({ "replied_user": mention })),
            flags,
            sticker_ids: Vec::new(),
        };
        #[cfg(test)]
        super::lock_sent(&self.sent_uploads).push(SentUpload {
            channel_id,
            request: request.clone(),
            files: files.clone(),
            max_file_size,
        });
        let _ = self.events.send(UiEvent::UploadProgress { nonce, percent: 0 });
        let _ = self.events.send(UiEvent::StateChanged);
        let (rest, state, events) = (self.rest.clone(), self.state.clone(), self.events.clone());
        let options = UploadOptions { max_file_size, progress: Some(progress_events(nonce, events.clone())) };
        let key = (Arc::as_ptr(&self.state) as usize, nonce);
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        UPLOAD_CANCEL.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(BTreeMap::new).insert(key, cancel);
        // Sequential mode chains this upload behind the previous one in call order.
        let (previous, done) = if SEQUENTIAL_FILE_SEND.load(Ordering::Relaxed) {
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            let previous = UPLOAD_CHAIN.lock().unwrap_or_else(|e| e.into_inner()).replace(rx);
            (previous, Some(tx))
        } else {
            (None, None)
        };
        self.runtime.spawn(async move {
            let _done = done;
            if let Some(previous) = previous { let _ = previous.await; }
            let channel = channel_id.to_string();
            let result = tokio::select! {
                biased;
                _ = cancelled => None,
                result = rest.send_message_with_files(&channel, &request, &files, &options) => Some(result),
            };
            if let Some(map) = UPLOAD_CANCEL.lock().unwrap_or_else(|e| e.into_inner()).as_mut() { map.remove(&key); }
            let failure = match result {
                None => {
                    // Official cancel (`MessageUploadProgress`): the optimistic message is deleted.
                    lock(&state).messages.remove_pending(channel_id, nonce);
                    Some(UploadFailure { message: "Upload cancelled.".to_owned(), uncertain: true, cancelled: true, ..UploadFailure::default() })
                }
                Some(Ok(body)) => {
                    match serde_json::from_value::<Message>(body) {
                        Ok(message) => {
                            lock(&state).messages.apply_incoming(message);
                        }
                        Err(err) => tracing::warn!(%err, "upload response did not parse"),
                    }
                    None
                }
                Some(Err(err)) => {
                    let mut state = lock(&state);
                    if state.messages.has_confirmed_nonce(channel_id, author_id, nonce) {
                        None
                    } else {
                        state.messages.mark_failed(nonce);
                        let uncertain = matches!(
                            &err,
                            RestError::Transport(_) | RestError::Decode(_) | RestError::ResponseTooLarge { .. }
                        ) || err.status().is_some_and(|status| status >= 500);
                        let too_large = matches!(&err, RestError::AttachmentTooLarge { .. })
                            || err.status() == Some(413)
                            || err.code() == Some("FILE_SIZE_TOO_LARGE");
                        Some(UploadFailure {
                            message: upload_error(&err, &files),
                            uncertain,
                            cancelled: false,
                            too_large_limit: too_large.then_some(max_file_size),
                            rate_limit: super::actions::message_rate_limit(&err),
                        })
                    }
                }
            };
            let _ = events.send(UiEvent::UploadEnded { nonce, error: failure });
        });
        Some(nonce)
    }
}

/// Byte length of an upload's source for the pending card's size line (0 when the file cannot be stat'ed).
fn upload_source_len(source: &fluxer_client_core::rest::UploadSource) -> u64 {
    use fluxer_client_core::rest::UploadSource;
    match source {
        UploadSource::Bytes(bytes) => bytes.len() as u64,
        UploadSource::Path(path) => std::fs::metadata(path).map_or(0, |m| m.len()),
    }
}

/// The pending row's text: the message, then a `📎 name` line per file.
#[allow(dead_code)]
fn pending_text(content: &str, files: &[UploadFile]) -> String {
    let mut text = content.to_owned();
    for file in files {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("📎 ");
        text.push_str(&file.filename);
    }
    text
}

/// Sends `UploadProgress` when the whole percent changes.
fn progress_events(nonce: Snowflake, events: tokio::sync::mpsc::UnboundedSender<UiEvent>) -> UploadProgress {
    let last = AtomicU8::new(0);
    Arc::new(move |sent: u64, total: u64| {
        let percent = if total == 0 { 100 } else { u8::try_from(sent.saturating_mul(100) / total).unwrap_or(100) };
        if last.swap(percent, Ordering::Relaxed) != percent {
            let _ = events.send(UiEvent::UploadProgress { nonce, percent });
        }
    })
}

/// "file.png is too large (30.0 MB; the limit is 25.0 MB)" for the size
/// error, the REST error text otherwise.
fn upload_error(err: &RestError, files: &[UploadFile]) -> String {
    match err {
        RestError::AttachmentTooLarge { index, size, limit } => {
            let name = files.get(*index).map_or("A file", |f| f.filename.as_str());
            format!(
                "{name} is too large ({}; the limit is {})",
                crate::ui::attachments::format_size(*size),
                crate::ui::attachments::format_size(*limit)
            )
        }
        other => other.to_string(),
    }
}
