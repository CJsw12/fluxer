//! Video attachment playback controller (core58): one active video at a time, shared by the
//! inline message card and the media viewer (`media_playback::VideoPlayer` does the decoding).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::RenderImage;
use gpui_kit::{Context, SharedString, Task};

use super::ClientView;
use crate::media_playback::{MAX_VIDEO_BYTES, VideoPlayer};
use crate::ui::l10n;

/// Deletes leftovers of earlier sessions (files untouched for six hours) from the playback temp dir.
fn remove_stale_files(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let limit = Duration::from_secs(6 * 3600);
    for entry in entries.flatten() {
        let stale = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > limit);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Key used by the UI for an attachment's video (`video-<attachment id>`).
pub(crate) fn video_key(attachment_id: &str) -> String {
    format!("video-{attachment_id}")
}

pub(crate) struct VideoPlayback {
    key: Option<String>,
    loading: bool,
    error: Option<SharedString>,
    player: Option<VideoPlayer>,
    /// Pending fallback download info when direct URL streaming fails before becoming ready.
    stream_fallback: Option<(String, String, String, u64)>,
    /// Frame currently handed to the UI (kept so superseded frames can be released from the atlas).
    shown: Option<Arc<RenderImage>>,
    last_pos_ms: u64,
    last_playing: bool,
    volume: f32,
    muted: bool,
    _download_task: Option<Task<()>>,
    _tick_task: Option<Task<()>>,
}

/// Render-time view of the playback state for one attachment.
#[derive(Clone)]
pub(crate) struct VideoView {
    pub active: bool,
    pub loading: bool,
    pub error: Option<SharedString>,
    pub playing: bool,
    pub ended: bool,
    pub position_secs: f32,
    pub duration_secs: f32,
    pub width: u32,
    pub height: u32,
    pub frame: Option<Arc<RenderImage>>,
    pub volume: f32,
    pub muted: bool,
}

impl Default for VideoPlayback {
    fn default() -> Self {
        Self {
            key: None,
            loading: false,
            error: None,
            player: None,
            stream_fallback: None,
            shown: None,
            last_pos_ms: 0,
            last_playing: false,
            volume: 1.0,
            muted: false,
            _download_task: None,
            _tick_task: None,
        }
    }
}

impl VideoPlayback {
    pub(crate) fn is_active(&self) -> bool {
        self.key.is_some()
    }

    fn effective_volume(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume.clamp(0.0, 1.0) }
    }

    pub(crate) fn view(&self, key: &str, fallback_duration: f32) -> VideoView {
        let mut view = VideoView {
            active: false,
            loading: false,
            error: None,
            playing: false,
            ended: false,
            position_secs: 0.0,
            duration_secs: fallback_duration,
            width: 0,
            height: 0,
            frame: None,
            volume: self.volume,
            muted: self.muted,
        };
        if self.key.as_deref() != Some(key) {
            return view;
        }
        view.active = true;
        view.loading = self.loading;
        view.error = self.error.clone();
        view.frame = self.shown.clone();
        if let Some(player) = &self.player {
            let snap = player.snapshot();
            view.loading = self.loading || !snap.ready && snap.error.is_none();
            view.playing = snap.playing;
            view.ended = snap.ended;
            view.position_secs = snap.position_secs;
            if snap.duration_secs > 0.0 {
                view.duration_secs = snap.duration_secs;
            }
            view.width = snap.width;
            view.height = snap.height;
            if let Some(error) = &snap.error {
                tracing::debug!(%error, "video playback failed");
                view.loading = false;
                view.error = Some(l10n::tr("Could not play this video. Download it instead.").into());
            }
        }
        view
    }

    /// Releases the player and the last frame; the temp file is removed by the decoder thread.
    fn reset(&mut self) -> Option<Arc<RenderImage>> {
        self.key = None;
        self.loading = false;
        self.error = None;
        self.player = None;
        self.stream_fallback = None;
        self.last_pos_ms = 0;
        self.last_playing = false;
        self._download_task = None;
        self._tick_task = None;
        self.shown.take()
    }
}

impl ClientView {
    pub(crate) fn video_view(&self, key: &str, fallback_duration: f32) -> VideoView {
        self.video_playback.view(key, fallback_duration)
    }

    /// Starts (or keeps) playback of the media viewer's current item so a viewer opens playing,
    /// and stops a video that belongs to a previous item.
    pub(crate) fn sync_viewer_media(&mut self, file: Option<&crate::view_model::FileAttachmentRow>, cx: &mut Context<Self>) {
        let wanted = file
            .filter(|f| {
                !f.url.is_empty()
                    && crate::media_playback::is_playable_video(f.content_type.as_deref(), &f.filename)
                    && f.content_type.as_deref().is_none_or(|t| t.starts_with("video/"))
            })
            .map(|f| (video_key(&f.id), f));
        match wanted {
            Some((key, f)) if self.video_playback.key.as_deref() != Some(&key) => {
                self.toggle_video_play(key, f.url.clone(), f.filename.clone(), f.size_bytes, cx);
            }
            None if self.video_playback.is_active() => self.stop_video_playback(cx),
            _ => {}
        }
        if let Some(f) = file
            && f.content_type.as_deref().is_some_and(|t| t.starts_with("audio/"))
            && !f.url.is_empty()
        {
            let id = format!("audio-attachment-{}", f.id);
            if !self.voice_message_snapshot(&id, 0.0).is_active {
                self.toggle_voice_message_play(id, f.url.clone(), f.duration.unwrap_or(0) as f32, cx);
            }
        }
    }

    pub(crate) fn stop_video_playback(&mut self, cx: &mut Context<Self>) {
        if let Some(image) = self.video_playback.reset() {
            cx.drop_image(image, None);
        }
        cx.notify();
    }

    /// Play/pause toggle; the first press downloads the file and starts playback.
    pub(crate) fn toggle_video_play(
        &mut self,
        key: String,
        url: String,
        filename: String,
        size_bytes: u64,
        cx: &mut Context<Self>,
    ) {
        if self.video_playback.key.as_deref() == Some(&key)
            && let Some(player) = &self.video_playback.player
            && self.video_playback.error.is_none()
        {
            let snap = player.snapshot();
            if snap.error.is_some() {
                return;
            }
            if snap.playing {
                player.pause();
            } else {
                if snap.ended {
                    player.seek_secs(0.0);
                }
                player.play();
            }
            self.arm_video_tick(cx);
            cx.notify();
            return;
        }
        self.start_video(key, url, filename, size_bytes, cx);
    }

    fn start_video(&mut self, key: String, url: String, filename: String, size_bytes: u64, cx: &mut Context<Self>) {
        self.voice_message_player.stop();
        self.stop_video_playback(cx);
        self.video_playback.key = Some(key.clone());
        if url.is_empty() {
            return;
        }
        if size_bytes > MAX_VIDEO_BYTES {
            self.video_playback.error = Some(l10n::tr("Video is too large to play here. Download it instead.").into());
            cx.notify();
            return;
        }
        // Try instant progressive streaming for HTTP(S) URLs first; fall back to local download on error.
        if url.starts_with("https://") || url.starts_with("http://") {
            let player = VideoPlayer::open_url(url.clone(), self.video_playback.effective_volume());
            player.play();
            self.video_playback.player = Some(player);
            self.video_playback.stream_fallback = Some((key, url, filename, size_bytes));
            self.video_playback.loading = false;
            self.arm_video_tick(cx);
            cx.notify();
            return;
        }
        self.start_video_download(key, url, filename, cx);
    }

    fn start_video_download(&mut self, key: String, url: String, filename: String, cx: &mut Context<Self>) {
        self.video_playback.player = None;
        self.video_playback.stream_fallback = None;
        self.video_playback.error = None;
        self.video_playback.loading = true;
        let ext = filename.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or_else(|| "mp4".to_owned());
        let key_bg = key.clone();
        self.video_playback._download_task = Some(cx.spawn(async move |this, cx| {
            let result = crate::http::download_to_file(url, move || {
                static SEQ: AtomicU64 = AtomicU64::new(0);
                let dir = std::env::temp_dir().join("fluxer-video");
                std::fs::create_dir_all(&dir)?;
                remove_stale_files(&dir);
                let path = dir.join(format!("{}-{}.{ext}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
                Ok((std::fs::File::create(&path)?, path))
            })
            .await;
            let _ = this.update(cx, |v, cx| {
                let current = v.video_playback.key.as_deref() == Some(&key_bg) && v.video_playback.loading;
                match result {
                    Ok(path) if current => {
                        let player = VideoPlayer::open(path, v.video_playback.effective_volume());
                        player.play();
                        v.video_playback.player = Some(player);
                        v.video_playback.loading = false;
                        v.arm_video_tick(cx);
                    }
                    Ok(path) => {
                        let _ = std::fs::remove_file(path);
                    }
                    Err(error) if current => {
                        tracing::debug!(%error, "could not download video attachment");
                        v.video_playback.loading = false;
                        v.video_playback.error = Some(l10n::tr("Could not load video.").into());
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn seek_video(&mut self, fraction: f32, cx: &mut Context<Self>) {
        if let Some(player) = &self.video_playback.player {
            let duration = player.snapshot().duration_secs;
            player.seek_secs(fraction.clamp(0.0, 1.0) * duration);
            self.arm_video_tick(cx);
            cx.notify();
        }
    }

    pub(crate) fn set_video_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.video_playback.volume = volume.clamp(0.0, 1.0);
        if volume > 0.0 {
            self.video_playback.muted = false;
        }
        self.apply_video_volume(cx);
    }

    pub(crate) fn toggle_video_mute(&mut self, cx: &mut Context<Self>) {
        self.video_playback.muted = !self.video_playback.muted;
        self.apply_video_volume(cx);
    }

    fn apply_video_volume(&mut self, cx: &mut Context<Self>) {
        let eff = self.video_playback.effective_volume();
        if let Some(player) = &self.video_playback.player {
            player.set_volume(eff);
        }
        cx.notify();
    }

    /// Polls the decoder thread, hands the newest frame to the UI and repaints on change.
    fn arm_video_tick(&mut self, cx: &mut Context<Self>) {
        if self.video_playback._tick_task.is_some() {
            return;
        }
        self.video_playback._tick_task = Some(cx.spawn(async move |this, cx| {
            let mut delay = Duration::from_millis(33);
            loop {
                cx.background_executor().timer(delay).await;
                let keep = this
                    .update(cx, |v, cx| {
                        let Some(player) = &v.video_playback.player else { return false };
                        let snap = player.snapshot();
                        if snap.ready {
                            v.video_playback.stream_fallback = None;
                        } else if snap.error.is_some()
                            && let Some((key, url, filename, _)) = v.video_playback.stream_fallback.take()
                        {
                            v.start_video_download(key, url, filename, cx);
                            return true;
                        }
                        let mut changed = false;
                        if let Some(frame) = snap.frame
                            && !v.video_playback.shown.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &frame))
                        {
                            if let Some(old) = v.video_playback.shown.replace(frame) {
                                cx.drop_image(old, None);
                            }
                            changed = true;
                        }
                        let pos = (snap.position_secs * 1000.0) as u64;
                        if pos != v.video_playback.last_pos_ms || snap.playing != v.video_playback.last_playing {
                            v.video_playback.last_pos_ms = pos;
                            v.video_playback.last_playing = snap.playing;
                            changed = true;
                        }
                        if changed {
                            cx.notify();
                        }
                        let busy = snap.playing || !snap.ready && snap.error.is_none() || changed;
                        delay = Duration::from_millis(if busy { 33 } else { 100 });
                        true
                    })
                    .unwrap_or(false);
                // The task is dropped with the player (`reset`), so it only ends when the view is gone.
                if !keep {
                    break;
                }
            }
        }));
    }
}
