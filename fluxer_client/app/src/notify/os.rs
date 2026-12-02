//! The real [`Toaster`] (notify-rust) and [`SoundPlayer`] (rodio). Neither
//! is used by tests.

use std::io::Cursor;
use std::num::NonZero;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use rodio::buffer::SamplesBuffer;
use rodio::{Decoder, DeviceSinkBuilder, Source as _};
use tokio::sync::mpsc;

use fluxer_client_core::state::Snowflake;
use super::{Sound, SoundPlayer, Toast, Toaster};
use crate::backend::UiEvent;

const MESSAGE_SOUND: &[u8] = include_bytes!("../../assets/sounds/message.mp3");
const SAME_CHANNEL_SOUND: &[u8] = include_bytes!("../../assets/sounds/in-channel-notification.ogg");
const MUTE_SOUND: &[u8] = include_bytes!("../../assets/sounds/mute.mp3");
const UNMUTE_SOUND: &[u8] = include_bytes!("../../assets/sounds/unmute.mp3");
const DEAF_SOUND: &[u8] = include_bytes!("../../assets/sounds/deaf.mp3");
const UNDEAF_SOUND: &[u8] = include_bytes!("../../assets/sounds/undeaf.mp3");
const USER_JOIN_SOUND: &[u8] = include_bytes!("../../assets/sounds/user-join.mp3");
const USER_LEAVE_SOUND: &[u8] = include_bytes!("../../assets/sounds/user-leave.mp3");
const VOICE_DISCONNECT_SOUND: &[u8] = include_bytes!("../../assets/sounds/voice-disconnect.mp3");
const STREAM_START_SOUND: &[u8] = include_bytes!("../../assets/sounds/stream-start.mp3");
const STREAM_STOP_SOUND: &[u8] = include_bytes!("../../assets/sounds/stream-stop.mp3");
const VIEWER_JOIN_SOUND: &[u8] = include_bytes!("../../assets/sounds/viewer-join.mp3");
const VIEWER_LEAVE_SOUND: &[u8] = include_bytes!("../../assets/sounds/viewer-leave.mp3");
const INCOMING_RING_SOUND: &[u8] = include_bytes!("../../assets/sounds/incoming-ring.mp3");
/// Master volume of every played sound in percent (0..=200), set from the
/// notification settings.
static MASTER_VOLUME_PERCENT: AtomicU32 = AtomicU32::new(100);

/// Sets the master volume applied to every sound played from now on.
pub fn set_master_volume(percent: u16) {
    MASTER_VOLUME_PERCENT.store(u32::from(percent.min(200)), Ordering::Relaxed);
}

/// Played sounds are cut off after this long (both are under 2 s).
const MAX_SOUND: Duration = Duration::from_secs(3);

/// Toasts shown (and their threads alive) at once; more are dropped (the
/// sound still plays). A burst, e.g. messages replayed after a reconnect,
/// then cannot start one thread per message.
const MAX_TOASTS_IN_FLIGHT: usize = 4;

/// Toasts via notify-rust. Each toast is shown from its own short-lived
/// thread, which waits for the click or dismissal (Windows reports both)
/// and turns a click into `UiEvent::NotificationClicked`.
pub struct OsToaster {
    events: mpsc::UnboundedSender<UiEvent>,
    in_flight: Arc<AtomicUsize>,
}

impl OsToaster {
    pub fn new(events: mpsc::UnboundedSender<UiEvent>) -> Self {
        Self { events, in_flight: Arc::default() }
    }
}

/// How many OS toast results the measurement mode keeps.
const TOAST_RESULT_LOG: usize = 16;

/// Outcome of one `notify_rust` `show()` call (measurement mode reads it through the probe).
#[derive(Debug, Clone)]
pub struct ToastResult {
    pub title: String,
    pub body: String,
    pub ok: bool,
    pub error: Option<String>,
}

static TOAST_RESULTS: Mutex<Vec<ToastResult>> = Mutex::new(Vec::new());

fn record_toast_result(result: ToastResult) {
    let mut log = TOAST_RESULTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if log.len() == TOAST_RESULT_LOG {
        log.remove(0);
    }
    log.push(result);
}

/// The recorded `show()` outcome for the toast with this title and body, if it ran already.
pub fn toast_result(title: &str, body: &str) -> Option<ToastResult> {
    let log = TOAST_RESULTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    log.iter().rev().find(|r| r.title == title && r.body == body).cloned()
}

#[cfg(target_os = "windows")]
pub(super) fn desktop_notification_status() -> super::DesktopNotificationStatus {
    use super::DesktopNotificationStatus as Status;
    use windows::UI::Notifications::{NotificationSetting, ToastNotificationManager};
    use windows::core::HSTRING;

    let app_id = HSTRING::from(crate::platform::APP_USER_MODEL_ID);
    match ToastNotificationManager::CreateToastNotifierWithId(&app_id).and_then(|notifier| notifier.Setting()) {
        Ok(NotificationSetting::Enabled) => Status::Enabled,
        Ok(NotificationSetting::DisabledForApplication | NotificationSetting::DisabledForUser) => Status::Disabled,
        Ok(NotificationSetting::DisabledByGroupPolicy) => Status::DisabledByPolicy,
        _ => Status::Unknown,
    }
}

/// Frees a toast slot when its thread ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

enum ToastClick {
    Message { guild_id: Option<Snowflake>, channel_id: Snowflake, message_id: Snowflake },
    Relationship { open_pending: bool },
}

impl OsToaster {
    fn show_inner(&self, title: String, body: String, click: ToastClick) {
        let taken = self
            .in_flight
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < MAX_TOASTS_IN_FLIGHT).then_some(n + 1));
        if taken.is_err() {
            tracing::debug!("too many notifications on screen; toast skipped");
            return;
        }
        let slot = Slot(self.in_flight.clone());
        let events = self.events.clone();
        let spawned = std::thread::Builder::new().name("fluxer-toast".to_owned()).spawn(move || {
            let _slot = slot;
            let mut notification = notify_rust::Notification::new();
            notification.appname("Fluxer");
            // Windows attributes the toast to this AUMID; the process AUMID and
            // the Start menu shortcut carry the same value (see platform.rs).
            #[cfg(target_os = "windows")]
            notification.app_id(crate::platform::APP_USER_MODEL_ID);
            let shown = notification.summary(&title).body(&body).show();
            let handle = match shown {
                Ok(handle) => {
                    record_toast_result(ToastResult { title: title.clone(), body: body.clone(), ok: true, error: None });
                    handle
                }
                Err(err) => {
                    record_toast_result(ToastResult {
                        title: title.clone(),
                        body: body.clone(),
                        ok: false,
                        error: Some(err.to_string()),
                    });
                    tracing::warn!(%err, "could not show the notification");
                    return;
                }
            };
            show_wait(handle, events, click);
        });
        if let Err(err) = spawned {
            tracing::warn!(%err, "could not start the notification thread");
        }
    }
}

impl Toaster for OsToaster {
    fn show(&self, toast: Toast) {
        self.show_inner(
            toast.title,
            toast.body,
            ToastClick::Message {
                guild_id: toast.guild_id,
                channel_id: toast.channel_id,
                message_id: toast.message_id,
            },
        );
    }

    fn show_relationship(&self, title: String, body: String, open_pending: bool) {
        self.show_inner(title, body, ToastClick::Relationship { open_pending });
    }
}

#[cfg(target_os = "windows")]
fn show_wait(handle: notify_rust::NotificationHandle, events: mpsc::UnboundedSender<UiEvent>, click: ToastClick) {
    use notify_rust::NotificationResponse;
    let result = handle.wait_for_response(move |response: &NotificationResponse| {
        if matches!(response, NotificationResponse::Default | NotificationResponse::Action(_)) {
            let event = match click {
                ToastClick::Message { guild_id, channel_id, message_id } => UiEvent::NotificationClicked {
                    guild_id,
                    channel_id,
                    message_id,
                },
                ToastClick::Relationship { open_pending } => {
                    UiEvent::RelationshipNotificationClicked { open_pending }
                }
            };
            let _ = events.send(event);
        }
    });
    if let Err(err) = result {
        tracing::debug!(%err, "notification response not received");
    }
}

/// Click activation is only wired on Windows.
#[cfg(not(target_os = "windows"))]
fn show_wait(_: notify_rust::NotificationHandle, _: mpsc::UnboundedSender<UiEvent>, _: ToastClick) {}

static SOUND_REQUESTS: AtomicU32 = AtomicU32::new(0);
static SOUND_PLAYED: AtomicU32 = AtomicU32::new(0);
static SOUND_FAILED: AtomicU32 = AtomicU32::new(0);
static SOUND_CUSTOM_PLAYED: AtomicU32 = AtomicU32::new(0);
static SOUND_LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);
static SOUND_LAST_SOURCE: Mutex<Option<String>> = Mutex::new(None);

/// Counters of the real player (measurement probe): requests queued, played to the end, failed to open/decode.
pub struct SoundStats {
    pub requested: u32,
    pub played: u32,
    pub failed: u32,
    pub custom_played: u32,
    pub last_source: Option<String>,
    pub last_error: Option<String>,
}

pub fn sound_stats() -> SoundStats {
    SoundStats {
        requested: SOUND_REQUESTS.load(Ordering::Relaxed),
        played: SOUND_PLAYED.load(Ordering::Relaxed),
        failed: SOUND_FAILED.load(Ordering::Relaxed),
        custom_played: SOUND_CUSTOM_PLAYED.load(Ordering::Relaxed),
        last_source: SOUND_LAST_SOURCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
        last_error: SOUND_LAST_ERROR.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
    }
}

/// Sounds on one lazily started thread. The output device is opened per
/// sound and closed when it ends, so no audio stream stays open while idle.
#[derive(Default)]
pub struct RodioPlayer {
    queue: Mutex<Option<std_mpsc::Sender<(Sound, u16)>>>,
    ring_active: Arc<AtomicBool>,
    ring_generation: Arc<AtomicU32>,
}

impl SoundPlayer for RodioPlayer {
    fn play(&self, sound: Sound) {
        self.play_scaled(sound, 100);
    }

    fn play_scaled(&self, sound: Sound, volume_percent: u16) {
        if volume_percent == 0 {
            return;
        }
        SOUND_REQUESTS.fetch_add(1, Ordering::Relaxed);
        let mut queue = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sender) = queue.as_ref()
            && sender.send((sound, volume_percent)).is_ok()
        {
            return;
        }
        let (sender, receiver) = std_mpsc::channel();
        let spawned = std::thread::Builder::new().name("fluxer-sound".to_owned()).spawn(move || sound_loop(receiver));
        match spawned {
            Ok(_) => {
                let _ = sender.send((sound, volume_percent));
                *queue = Some(sender);
            }
            Err(err) => tracing::warn!(%err, "could not start the sound thread"),
        }
    }

    fn start_loop(&self, sound: Sound) {
        SOUND_REQUESTS.fetch_add(1, Ordering::Relaxed);
        let ring_gen = self.ring_generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        self.ring_active.store(true, Ordering::Release);
        let active = self.ring_active.clone();
        let generation = self.ring_generation.clone();
        let spawned = std::thread::Builder::new().name("fluxer-ring".to_owned()).spawn(move || {
            match play_looping(sound, ring_gen, &active, &generation) {
                Ok(()) => {
                    SOUND_PLAYED.fetch_add(1, Ordering::Relaxed);
                }
                Err(err) => {
                    SOUND_FAILED.fetch_add(1, Ordering::Relaxed);
                    *SOUND_LAST_ERROR.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(format!("{err:#}"));
                    tracing::warn!(%err, ?sound, "could not play looping ringtone");
                }
            }
        });
        if let Err(err) = spawned {
            self.ring_active.store(false, Ordering::Release);
            tracing::warn!(%err, "could not start the ringtone thread");
        }
    }

    fn stop_loop(&self) {
        self.ring_active.store(false, Ordering::Release);
        self.ring_generation.fetch_add(1, Ordering::AcqRel);
    }
}

impl Drop for RodioPlayer {
    fn drop(&mut self) {
        self.stop_loop();
    }
}

/// Plays sounds until the player is dropped. Sounds queued while one is
/// playing collapse into the newest one.
fn sound_loop(receiver: std_mpsc::Receiver<(Sound, u16)>) {
    while let Ok(mut item) = receiver.recv() {
        while let Ok(newer) = receiver.try_recv() {
            item = newer;
        }
        let (sound, volume_percent) = item;
        match play_once(sound, volume_percent) {
            Ok(()) => {
                SOUND_PLAYED.fetch_add(1, Ordering::Relaxed);
            }
            Err(err) => {
                SOUND_FAILED.fetch_add(1, Ordering::Relaxed);
                *SOUND_LAST_ERROR.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(format!("{err:#}"));
                tracing::warn!(%err, ?sound, "could not play the notification sound");
            }
        }
    }
}

fn sound_bytes(sound: Sound) -> &'static [u8] {
    match sound {
        Sound::Message | Sound::DirectMessage => MESSAGE_SOUND,
        Sound::SameChannel => SAME_CHANNEL_SOUND,
        Sound::Mute => MUTE_SOUND,
        Sound::Unmute => UNMUTE_SOUND,
        Sound::Deaf => DEAF_SOUND,
        Sound::Undeaf => UNDEAF_SOUND,
        Sound::UserJoin => USER_JOIN_SOUND,
        Sound::UserLeave => USER_LEAVE_SOUND,
        Sound::VoiceDisconnect => VOICE_DISCONNECT_SOUND,
        Sound::ScreenShareStart => STREAM_START_SOUND,
        Sound::ScreenShareStop => STREAM_STOP_SOUND,
        Sound::ViewerJoin => VIEWER_JOIN_SOUND,
        Sound::ViewerLeave => VIEWER_LEAVE_SOUND,
        Sound::IncomingRing => INCOMING_RING_SOUND,
    }
}

enum DecodedSound {
    Pcm(SamplesBuffer),
    Rodio(Decoder<Cursor<Vec<u8>>>),
}

impl DecodedSound {
    fn from_bytes(bytes: Vec<u8>) -> anyhow::Result<Self> {
        if let Ok((ch, sr, samples)) = crate::tts::parse_pcm_wav(&bytes)
            && let (Some(ch), Some(sr)) = (NonZero::new(ch), NonZero::new(sr))
            && !samples.is_empty()
        {
            return Ok(Self::Pcm(SamplesBuffer::new(ch, sr, samples)));
        }
        Ok(Self::Rodio(Decoder::try_from(Cursor::new(bytes))?))
    }

    fn duration(&self) -> Option<Duration> {
        match self {
            Self::Pcm(buf) => buf.total_duration(),
            Self::Rodio(dec) => dec.total_duration(),
        }
    }
}

fn decode_sound(sound: Sound) -> anyhow::Result<(DecodedSound, bool)> {
    let custom_id = sound.custom_sound_id();
    if let Some((path, bytes)) = super::custom_sounds::load_custom_sound_bytes(custom_id) {
        match DecodedSound::from_bytes(bytes) {
            Ok(decoded) => {
                tracing::info!(?sound, custom_path = %path.display(), "playing custom notification sound");
                *SOUND_LAST_SOURCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(format!("custom:{custom_id}"));
                return Ok((decoded, true));
            }
            Err(err) => {
                tracing::warn!(%err, ?sound, custom_path = %path.display(), "custom sound decode failed; falling back to bundled");
            }
        }
    }
    let decoded = DecodedSound::from_bytes(sound_bytes(sound).to_vec())?;
    *SOUND_LAST_SOURCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(format!("bundled:{custom_id}"));
    Ok((decoded, false))
}

fn play_once(sound: Sound, volume_percent: u16) -> anyhow::Result<()> {
    let (source, is_custom) = decode_sound(sound)?;
    if is_custom {
        SOUND_CUSTOM_PLAYED.fetch_add(1, Ordering::Relaxed);
    }
    let length = source.duration().unwrap_or(MAX_SOUND).min(MAX_SOUND);
    let mut sink = DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let gain = (MASTER_VOLUME_PERCENT.load(Ordering::Relaxed) as f32 / 100.0) * (volume_percent as f32 / 100.0);
    match source {
        DecodedSound::Pcm(buf) => sink.mixer().add(buf.amplify(gain)),
        DecodedSound::Rodio(dec) => sink.mixer().add(dec.amplify(gain)),
    }
    std::thread::sleep(length + Duration::from_millis(150));
    Ok(())
}

/// Entrance sound clips are at most 5.2 s; this only bounds a clip whose length the decoder cannot report.
const MAX_CUSTOM_CLIP: Duration = Duration::from_millis(5_400);

/// Plays an uploaded entrance sound once at the master volume times `volume_percent`
/// (blocking; run it from a short-lived thread). Fails when rodio cannot decode the codec (m4a).
pub fn play_custom_bytes(bytes: Vec<u8>, volume_percent: u16) -> anyhow::Result<()> {
    let source = DecodedSound::from_bytes(bytes)?;
    let length = source.duration().unwrap_or(MAX_CUSTOM_CLIP).min(MAX_CUSTOM_CLIP);
    let mut sink = DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let gain = (MASTER_VOLUME_PERCENT.load(Ordering::Relaxed) as f32 / 100.0) * (volume_percent as f32 / 100.0);
    match source {
        DecodedSound::Pcm(buf) => sink.mixer().add(buf.amplify(gain)),
        DecodedSound::Rodio(dec) => sink.mixer().add(dec.amplify(gain)),
    }
    std::thread::sleep(length + Duration::from_millis(150));
    Ok(())
}

fn play_looping(
    sound: Sound,
    my_generation: u32,
    active: &AtomicBool,
    generation: &AtomicU32,
) -> anyhow::Result<()> {
    let (source, is_custom) = decode_sound(sound)?;
    if is_custom {
        SOUND_CUSTOM_PLAYED.fetch_add(1, Ordering::Relaxed);
    }
    let mut sink = DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let gain = MASTER_VOLUME_PERCENT.load(Ordering::Relaxed) as f32 / 100.0;
    match source {
        DecodedSound::Pcm(buf) => sink.mixer().add(buf.repeat_infinite().amplify(gain)),
        DecodedSound::Rodio(dec) => sink.mixer().add(dec.repeat_infinite().amplify(gain)),
    }
    while active.load(Ordering::Acquire) && generation.load(Ordering::Acquire) == my_generation {
        std::thread::sleep(Duration::from_millis(80));
    }
    Ok(())
}
