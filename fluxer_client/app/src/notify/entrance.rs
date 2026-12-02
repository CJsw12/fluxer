//! Custom entrance sound playback: download (cached by hash), decode and play
//! once at the listener volume. Mirrors `EntranceSoundPlaybackEngine`
//! (16-entry URL cache; playback itself is skipped by the caller for muted,
//! deafened, streamer-mode and sounds-off states).

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fluxer_client_core::state::Snowflake;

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
static EVENT_LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
const EVENT_LOG_LIMIT: usize = 24;

/// Records a received event and how it was handled, stamped with the Unix time in ms (measurement mode
/// reads the log to prove the chime -> effect order).
pub fn record_event(note: String) {
    EVENTS.fetch_add(1, Ordering::Relaxed);
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let mut log = EVENT_LOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if log.len() == EVENT_LOG_LIMIT {
        log.pop_front();
    }
    log.push_back(format!("{at} {note}"));
}

pub fn last_event() -> String {
    EVENT_LOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner).back().cloned().unwrap_or_default()
}

pub fn event_log() -> Vec<String> {
    EVENT_LOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().cloned().collect()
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

/// `VoiceSelfJoinChime.ts` `SELF_JOIN_CHIME_START_DEADLINE_MS`: an effect waits this long for the join chime.
pub const CHIME_START_DEADLINE: Duration = Duration::from_millis(1500);
/// `VOICE_JOIN_CHIME_SEQUENCE_RETENTION_MS`: a started chime keeps resolving later effects for this long.
const CHIME_RETENTION: Duration = Duration::from_secs(30);
/// `EntranceSoundPlaybackEngine.SPEAKING_RELEASE_PADDING_MS`.
pub const SPEAKING_RELEASE_PADDING: Duration = Duration::from_millis(80);

/// An `ENTRANCE_SOUND_PLAY` request that passed the listener checks and waits for the join chime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingEntrance {
    pub user_id: Snowflake,
    pub channel_id: Snowflake,
    pub hash: String,
    pub url: String,
    pub volume: u16,
    pub duration_ms: u64,
    pub received_at: Instant,
}

/// Orders the entrance effect after the participant's join chime (`waitForVoiceJoinChimeSequence`):
/// the event may arrive before or after the roster update that plays the chime.
#[derive(Debug, Default)]
pub struct ChimeGate {
    pending: Vec<PendingEntrance>,
    chimes: BTreeMap<Snowflake, Instant>,
}

impl ChimeGate {
    /// The chime already started for this user: play at once; otherwise queue until it starts.
    pub fn submit(&mut self, request: PendingEntrance, now: Instant) -> Option<PendingEntrance> {
        self.prune(now);
        if self.chimes.contains_key(&request.user_id) {
            return Some(request);
        }
        self.pending.push(request);
        None
    }

    /// The chime for `users` started: returns their queued effects in arrival order.
    pub fn chime_started(&mut self, users: &[Snowflake], now: Instant) -> Vec<PendingEntrance> {
        self.prune(now);
        for &user in users {
            self.chimes.insert(user, now);
        }
        let (ready, waiting): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.pending).into_iter().partition(|p| users.contains(&p.user_id));
        self.pending = waiting;
        ready
    }

    /// Drops effects whose chime never started within the deadline (`'expired-before-start'`).
    fn prune(&mut self, now: Instant) {
        self.pending.retain(|p| now.saturating_duration_since(p.received_at) < CHIME_START_DEADLINE);
        self.chimes.retain(|_, at| now.saturating_duration_since(*at) < CHIME_RETENTION);
    }

    /// Prunes and reports whether effects are still waiting for a chime.
    pub fn has_pending(&mut self, now: Instant) -> bool {
        self.prune(now);
        !self.pending.is_empty()
    }

    /// Forgets everything (left the channel).
    pub fn clear(&mut self) {
        self.pending.clear();
        self.chimes.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(user: u64, at: Instant) -> PendingEntrance {
        PendingEntrance {
            user_id: Snowflake(user),
            channel_id: Snowflake(9),
            hash: "h".to_owned(),
            url: "u".to_owned(),
            volume: 100,
            duration_ms: 1000,
            received_at: at,
        }
    }

    #[test]
    fn effect_before_the_chime_waits_and_plays_when_it_starts() {
        let t0 = Instant::now();
        let mut gate = ChimeGate::default();
        assert!(gate.submit(request(1, t0), t0).is_none());
        assert!(gate.submit(request(2, t0), t0).is_none());
        let ready = gate.chime_started(&[Snowflake(1)], t0 + Duration::from_millis(200));
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].user_id, Snowflake(1));
        assert!(gate.has_pending(t0 + Duration::from_millis(300)));
    }

    #[test]
    fn effect_after_the_chime_plays_immediately() {
        let t0 = Instant::now();
        let mut gate = ChimeGate::default();
        assert!(gate.chime_started(&[Snowflake(1)], t0).is_empty());
        let later = t0 + Duration::from_millis(400);
        assert!(gate.submit(request(1, later), later).is_some());
        assert!(gate.submit(request(2, later), later).is_none());
    }

    #[test]
    fn effect_expires_when_the_chime_never_starts() {
        let t0 = Instant::now();
        let mut gate = ChimeGate::default();
        assert!(gate.submit(request(1, t0), t0).is_none());
        assert!(gate.has_pending(t0 + Duration::from_millis(1499)));
        assert!(!gate.has_pending(t0 + Duration::from_millis(1500)));
        assert!(gate.chime_started(&[Snowflake(1)], t0 + Duration::from_millis(1600)).is_empty());
    }

    #[test]
    fn chime_memory_ends_after_the_retention_window() {
        let t0 = Instant::now();
        let mut gate = ChimeGate::default();
        gate.chime_started(&[Snowflake(1)], t0);
        let late = t0 + Duration::from_secs(31);
        assert!(gate.submit(request(1, late), late).is_none());
    }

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
