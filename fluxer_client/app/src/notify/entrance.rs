//! Custom entrance sound playback: download (cached by hash), decode and play
//! once at the listener volume. Mirrors `EntranceSoundPlaybackEngine`
//! (16-entry URL cache; playback itself is skipped by the caller for muted,
//! deafened, streamer-mode and sounds-off states).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, bail};

/// Decoded-source cache size (`EntranceSoundPlaybackEngine` keeps 16).
const CACHE_LIMIT: usize = 16;
/// A clip is at most 1 MiB on the server; anything larger is not an entrance sound.
const MAX_DOWNLOAD_BYTES: usize = 2 * 1024 * 1024;
/// Entrance sounds playing at once (a crowded join burst must not spawn a thread per user).
const MAX_PLAYING: usize = 3;

static CACHE: Mutex<VecDeque<(String, Arc<Vec<u8>>)>> = Mutex::new(VecDeque::new());
static PLAYING: AtomicUsize = AtomicUsize::new(0);
/// Plays started (measurement mode).
pub static STARTED: AtomicUsize = AtomicUsize::new(0);
/// Plays that failed to download or decode (for example m4a, which rodio is not built for).
pub static FAILED: AtomicUsize = AtomicUsize::new(0);

/// Own-entrance-sound play requests answered 2xx / failed (measurement mode).
pub static REQUESTS_OK: AtomicUsize = AtomicUsize::new(0);
pub static REQUESTS_FAILED: AtomicUsize = AtomicUsize::new(0);
/// Error text of the last failed own-sound request (measurement mode).
pub static REQUEST_ERROR: Mutex<String> = Mutex::new(String::new());
/// `ENTRANCE_SOUND_PLAY` events received (measurement mode).
pub static EVENTS: AtomicUsize = AtomicUsize::new(0);
static LAST_EVENT: Mutex<String> = Mutex::new(String::new());

/// Records a received event and how it was handled (measurement mode reads it).
pub fn record_event(note: String) {
    EVENTS.fetch_add(1, Ordering::Relaxed);
    *LAST_EVENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = note;
}

pub fn last_event() -> String {
    LAST_EVENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

fn cached(key: &str) -> Option<Arc<Vec<u8>>> {
    let cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.iter().find(|(k, _)| k == key).map(|(_, bytes)| bytes.clone())
}

fn remember(key: String, bytes: Arc<Vec<u8>>) {
    let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.retain(|(k, _)| *k != key);
    if cache.len() >= CACHE_LIMIT {
        cache.pop_front();
    }
    cache.push_back((key, bytes));
}

/// Downloads the clip (or returns the cached copy). `hash` is the cache key when present.
pub async fn fetch_bytes(url: &str, hash: &str) -> anyhow::Result<Arc<Vec<u8>>> {
    let key = if hash.is_empty() { url.to_owned() } else { hash.to_owned() };
    if let Some(bytes) = cached(&key) {
        return Ok(bytes);
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        bail!("entrance sound URL is not http(s)");
    }
    let client = reqwest::Client::builder()
        .user_agent(concat!("FluxerRust/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .build()
        .context("could not build the entrance sound HTTP client")?;
    let response = client.get(url).send().await?.error_for_status()?;
    let bytes = response.bytes().await?;
    if bytes.len() > MAX_DOWNLOAD_BYTES {
        bail!("entrance sound is larger than {MAX_DOWNLOAD_BYTES} bytes");
    }
    let bytes = Arc::new(bytes.to_vec());
    remember(key, bytes.clone());
    Ok(bytes)
}

#[cfg(not(test))]
fn play_blocking(bytes: Vec<u8>, volume_percent: u16) -> anyhow::Result<()> {
    super::os::play_custom_bytes(bytes, volume_percent)
}

#[cfg(test)]
fn play_blocking(_bytes: Vec<u8>, _volume_percent: u16) -> anyhow::Result<()> {
    Ok(())
}

/// Plays the clip once from a short-lived thread. Decode failures (m4a/AAC) are logged and ignored.
pub fn play_in_background(bytes: Arc<Vec<u8>>, volume_percent: u16) {
    if volume_percent == 0 {
        return;
    }
    let taken = PLAYING.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < MAX_PLAYING).then_some(n + 1));
    if taken.is_err() {
        tracing::debug!("too many entrance sounds playing; skipped");
        return;
    }
    STARTED.fetch_add(1, Ordering::Relaxed);
    let spawned = std::thread::Builder::new().name("fluxer-entrance-sound".to_owned()).spawn(move || {
        if let Err(err) = play_blocking(bytes.to_vec(), volume_percent) {
            FAILED.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(%err, "entrance sound could not be played");
        }
        PLAYING.fetch_sub(1, Ordering::AcqRel);
    });
    if let Err(err) = spawned {
        PLAYING.fetch_sub(1, Ordering::AcqRel);
        tracing::warn!(%err, "could not start the entrance sound thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_keeps_the_newest_sixteen_entries() {
        for i in 0..20 {
            remember(format!("k{i}"), Arc::new(vec![i as u8]));
        }
        assert!(cached("k0").is_none());
        assert!(cached("k3").is_none());
        assert_eq!(cached("k19").as_deref().map(Vec::as_slice), Some(&[19u8][..]));
        let size = CACHE.lock().unwrap().len();
        assert_eq!(size, CACHE_LIMIT);
    }
}
