//! Local playback of video attachments (core58, scenarios 132/139).
//!
//! A background thread opens the downloaded file with a Media Foundation source reader, converts
//! video samples to RGB32 and feeds float PCM to a rodio `Player`. The UI thread only polls
//! [`VideoPlayer::snapshot`] and paints the newest frame, so decoding never blocks rendering.
//! The playback clock is the wall clock started when audio is queued; frames whose timestamp has
//! passed are skipped and only the newest due frame is published.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use gpui_kit::RenderImage;

/// Largest video attachment that is downloaded for in-app playback; bigger files keep the download card.
pub(crate) const MAX_VIDEO_BYTES: u64 = 96 * 1024 * 1024;

/// File extensions Media Foundation can open without extra codec packs.
pub(crate) fn is_playable_video(content_type: Option<&str>, filename: &str) -> bool {
    let ext = filename.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let by_ext = matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "wmv" | "avi");
    let by_type = content_type.is_some_and(|t| matches!(t, "video/mp4" | "video/x-m4v" | "video/quicktime" | "video/x-ms-wmv" | "video/x-msvideo"));
    by_ext || (by_type && ext.is_empty())
}

/// Playback position bookkeeping shared by the decoder thread (pure, unit tested).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlaybackClock {
    base_ms: u64,
    started: Option<Instant>,
    duration_ms: u64,
}

impl PlaybackClock {
    pub(crate) fn new(duration_ms: u64) -> Self {
        Self { base_ms: 0, started: None, duration_ms }
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.started.is_some()
    }

    pub(crate) fn play(&mut self, now: Instant) {
        if self.started.is_none() {
            self.started = Some(now);
        }
    }

    pub(crate) fn pause(&mut self, now: Instant) {
        if self.started.is_some() {
            self.base_ms = self.position_ms(now);
            self.started = None;
        }
    }

    /// Moves the clock to `ms` (clamped to the duration) keeping the play/pause state.
    pub(crate) fn seek(&mut self, ms: u64, now: Instant) {
        self.base_ms = if self.duration_ms > 0 { ms.min(self.duration_ms) } else { ms };
        if self.started.is_some() {
            self.started = Some(now);
        }
    }

    pub(crate) fn position_ms(&self, now: Instant) -> u64 {
        let elapsed = self.started.map_or(0, |s| now.saturating_duration_since(s).as_millis() as u64);
        let pos = self.base_ms.saturating_add(elapsed);
        if self.duration_ms > 0 { pos.min(self.duration_ms) } else { pos }
    }
}

/// Converts an MF RGB32 (BGRX) buffer into tightly packed BGRA with opaque alpha, flipping
/// bottom-up buffers. Returns `None` when the buffer is smaller than the described image.
#[allow(dead_code)]
pub(crate) fn bgrx_to_bgra(data: &[u8], stride: usize, width: usize, height: usize, bottom_up: bool) -> Option<Vec<u8>> {
    bgrx_to_bgra_rotated(data, stride, width, height, bottom_up, 0).map(|(buf, _, _)| buf)
}

/// Converts an MF RGB32 (BGRX) buffer into tightly packed BGRA with opaque alpha in a single
/// allocation, handling bottom-up orientation and `MF_MT_VIDEO_ROTATION` (`0 | 90 | 180 | 270` CW).
pub(crate) fn bgrx_to_bgra_rotated(
    data: &[u8],
    stride: usize,
    width: usize,
    height: usize,
    bottom_up: bool,
    rotation_deg: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    let row_bytes = width.checked_mul(4)?;
    if width == 0 || height == 0 || stride < row_bytes {
        return None;
    }
    let needed = stride.checked_mul(height - 1)?.checked_add(row_bytes)?;
    if data.len() < needed {
        return None;
    }
    let rot = match rotation_deg % 360 {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    };
    if rot == 0 {
        let mut out = Vec::with_capacity(row_bytes * height);
        for y in 0..height {
            let src_y = if bottom_up { height - 1 - y } else { y };
            let start = src_y * stride;
            out.extend_from_slice(&data[start..start + row_bytes]);
        }
        for px in out.chunks_exact_mut(4) {
            px[3] = 255;
        }
        return Some((out, width as u32, height as u32));
    }
    let (out_w, out_h) = if rot == 90 || rot == 270 {
        (height, width)
    } else {
        (width, height)
    };
    let mut out = vec![0u8; out_w.checked_mul(out_h)?.checked_mul(4)?];
    for y in 0..height {
        let src_y = if bottom_up { height - 1 - y } else { y };
        let row = &data[src_y * stride..src_y * stride + row_bytes];
        for x in 0..width {
            let (dx, dy) = match rot {
                90 => (height - 1 - y, x),
                180 => (width - 1 - x, height - 1 - y),
                270 => (y, width - 1 - x),
                _ => (x, y),
            };
            let s = x * 4;
            let d = (dy * out_w + dx) * 4;
            out[d] = row[s];
            out[d + 1] = row[s + 1];
            out[d + 2] = row[s + 2];
            out[d + 3] = 255;
        }
    }
    Some((out, out_w as u32, out_h as u32))
}

#[derive(Default)]
struct State {
    ready: bool,
    error: Option<String>,
    width: u32,
    height: u32,
    duration_ms: u64,
    pos_ms: u64,
    playing: bool,
    ended: bool,
    frame: Option<Arc<RenderImage>>,
}

/// Point-in-time view of a [`VideoPlayer`] for rendering.
#[derive(Clone, Default)]
pub(crate) struct VideoSnapshot {
    pub ready: bool,
    pub error: Option<String>,
    pub width: u32,
    pub height: u32,
    pub duration_secs: f32,
    pub position_secs: f32,
    pub playing: bool,
    pub ended: bool,
    pub frame: Option<Arc<RenderImage>>,
}

enum Cmd {
    Play,
    Pause,
    Seek(u64),
    Volume(f32),
    Stop,
}

/// Handle to the decoder thread; dropping it stops playback and deletes the temp file.
pub(crate) struct VideoPlayer {
    tx: mpsc::Sender<Cmd>,
    state: Arc<Mutex<State>>,
}

impl VideoPlayer {
    /// Opens `path` on a background thread; the file is removed when the player is dropped.
    pub(crate) fn open(path: PathBuf, volume: f32) -> Self {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(State::default()));
        let thread_state = state.clone();
        let spawned = std::thread::Builder::new()
            .name("fluxer-video-player".to_owned())
            .spawn(move || {
                if let Some(url) = path.to_str() {
                    run_url(url, &rx, &thread_state, volume);
                } else if let Ok(mut s) = thread_state.lock() {
                    s.error = Some("invalid temp path".to_owned());
                }
                let _ = std::fs::remove_file(&path);
            });
        if let Err(err) = spawned && let Ok(mut s) = state.lock() {
            s.error = Some(format!("Could not start the video player: {err}"));
        }
        Self { tx, state }
    }

    /// Streams `url` directly via Media Foundation without pre-downloading the entire file.
    pub(crate) fn open_url(url: String, volume: f32) -> Self {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(State::default()));
        let thread_state = state.clone();
        let spawned = std::thread::Builder::new()
            .name("fluxer-video-player".to_owned())
            .spawn(move || {
                run_url(&url, &rx, &thread_state, volume);
            });
        if let Err(err) = spawned && let Ok(mut s) = state.lock() {
            s.error = Some(format!("Could not start the video player: {err}"));
        }
        Self { tx, state }
    }

    pub(crate) fn play(&self) {
        let _ = self.tx.send(Cmd::Play);
    }

    pub(crate) fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }

    pub(crate) fn seek_secs(&self, secs: f32) {
        let _ = self.tx.send(Cmd::Seek((secs.max(0.0) * 1000.0) as u64));
    }

    /// Sets the effective output volume (`0.0..=1.0`, already muted → 0).
    pub(crate) fn set_volume(&self, volume: f32) {
        let _ = self.tx.send(Cmd::Volume(volume.clamp(0.0, 1.0)));
    }

    pub(crate) fn snapshot(&self) -> VideoSnapshot {
        let Ok(s) = self.state.lock() else { return VideoSnapshot::default() };
        VideoSnapshot {
            ready: s.ready,
            error: s.error.clone(),
            width: s.width,
            height: s.height,
            duration_secs: s.duration_ms as f32 / 1000.0,
            position_secs: s.pos_ms as f32 / 1000.0,
            playing: s.playing,
            ended: s.ended,
            frame: s.frame.clone(),
        }
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
    }
}

#[cfg(not(windows))]
fn run_url(_url: &str, _rx: &mpsc::Receiver<Cmd>, state: &Mutex<State>, _volume: f32) {
    if let Ok(mut s) = state.lock() {
        s.error = Some("Video playback is only available on Windows.".to_owned());
    }
}

#[cfg(windows)]
fn run_url(url: &str, rx: &mpsc::Receiver<Cmd>, state: &Mutex<State>, volume: f32) {
    mf::run_url(url, rx, state, volume);
}

#[cfg(windows)]
mod mf {
    use super::{Cmd, PlaybackClock, State, bgrx_to_bgra_rotated};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    use gpui_kit::RenderImage;
    use rodio::buffer::SamplesBuffer;
    use rodio::{DeviceSinkBuilder, Player};
    use windows::Win32::Media::MediaFoundation::{
        IMFMediaType, IMFSourceReader, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_DEFAULT_STRIDE,
        MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_PD_DURATION,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_ENDOFSTREAM,
        MF_SOURCE_READERF_ERROR, MF_VERSION, MFAudioFormat_Float, MFCreateAttributes, MFCreateMediaType,
        MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFShutdown, MFStartup, MFSTARTUP_LITE,
        MFVideoFormat_RGB32,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::core::{GUID, HSTRING};

    const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    /// Audio chunks (≈20 ms each) queued ahead of the clock.
    const AUDIO_QUEUE_CHUNKS: usize = 12;
    const MAX_FRAMES_PER_STEP: usize = 90;

    struct ComMfGuard {
        com: bool,
    }

    impl ComMfGuard {
        fn init() -> Result<Self, String> {
            // SAFETY: standard COM MTA + Media Foundation startup on the player thread, paired in Drop.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map_err(|e| format!("MFStartup failed: {e}"))?;
            Ok(Self { com: hr.is_ok() })
        }
    }

    impl Drop for ComMfGuard {
        fn drop(&mut self) {
            // SAFETY: paired with the successful startup calls in `init`.
            unsafe {
                let _ = MFShutdown();
                if self.com {
                    CoUninitialize();
                }
            }
        }
    }

    struct Raw {
        pts_ms: u64,
        data: Vec<u8>,
    }

    enum Read<T> {
        Sample(T),
        Eof,
        Skip,
    }

    struct Decoder {
        reader: IMFSourceReader,
        width: u32,
        height: u32,
        stride: usize,
        bottom_up: bool,
        rotation_deg: u32,
        audio: Option<(u16, u32)>,
        duration_ms: u64,
    }

    fn set_type(reader: &IMFSourceReader, stream: u32, major: &GUID, subtype: &GUID) -> Result<IMFMediaType, String> {
        // SAFETY: plain COM calls on a reader owned by this thread.
        unsafe {
            let ty = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType failed: {e}"))?;
            ty.SetGUID(&MF_MT_MAJOR_TYPE, major).map_err(|e| e.to_string())?;
            ty.SetGUID(&MF_MT_SUBTYPE, subtype).map_err(|e| e.to_string())?;
            reader.SetCurrentMediaType(stream, None, &ty).map_err(|e| e.to_string())?;
            reader.GetCurrentMediaType(stream).map_err(|e| e.to_string())
        }
    }

    fn open(source_url: &str) -> Result<Decoder, String> {
        let url = HSTRING::from(source_url);
        // SAFETY: COM calls creating and configuring a source reader owned by the player thread.
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1).map_err(|e| e.to_string())?;
            let attrs = attrs.ok_or("MFCreateAttributes returned null")?;
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).map_err(|e| e.to_string())?;
            let reader = MFCreateSourceReaderFromURL(&url, &attrs).map_err(|e| format!("Unsupported video: {e}"))?;

            let rotation_deg = reader
                .GetNativeMediaType(VIDEO, 0)
                .ok()
                .and_then(|nt| nt.GetUINT32(&MF_MT_VIDEO_ROTATION).ok())
                .unwrap_or(0);
            let vt = set_type(&reader, VIDEO, &MFMediaType_Video, &MFVideoFormat_RGB32)
                .map_err(|e| format!("No playable video stream: {e}"))?;
            let rotation_deg = if rotation_deg != 0 {
                rotation_deg
            } else {
                vt.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0)
            };
            let packed = vt.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|e| e.to_string())?;
            let (width, height) = ((packed >> 32) as u32, (packed & 0xffff_ffff) as u32);
            if width < 2 || height < 2 {
                return Err("Video reported invalid dimensions".to_owned());
            }
            let raw_stride = vt.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or((width * 4) as i32);
            let stride = raw_stride.unsigned_abs().max(width * 4) as usize;
            let bottom_up = raw_stride < 0;

            let audio = match set_type(&reader, AUDIO, &MFMediaType_Audio, &MFAudioFormat_Float) {
                Ok(at) => {
                    let channels = at.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2) as u16;
                    let rate = at.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(48_000);
                    (channels > 0 && rate > 0).then_some((channels, rate))
                }
                Err(_) => {
                    let _ = reader.SetStreamSelection(AUDIO, false);
                    None
                }
            };
            let duration_ms = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|pv| u64::try_from(&pv).ok())
                .map_or(0, |ticks| ticks / 10_000);
            Ok(Decoder { reader, width, height, stride, bottom_up, rotation_deg, audio, duration_ms })
        }
    }

    impl Decoder {
        fn read(&self, stream: u32) -> Result<Read<(u64, Vec<u8>)>, String> {
            // SAFETY: synchronous sample read and contiguous buffer lock on the reader owned by this thread.
            unsafe {
                let mut flags = 0_u32;
                let mut ts = 0_i64;
                let mut sample = None;
                self.reader
                    .ReadSample(stream, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
                    .map_err(|e| format!("Read failed: {e}"))?;
                if flags & (MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
                    return Err("Media read error".to_owned());
                }
                if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    return Ok(Read::Eof);
                }
                let Some(sample) = sample else { return Ok(Read::Skip) };
                let buffer = sample.ConvertToContiguousBuffer().map_err(|e| e.to_string())?;
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut len = 0_u32;
                buffer.Lock(&mut ptr, None, Some(&mut len)).map_err(|e| e.to_string())?;
                let data = if ptr.is_null() { Vec::new() } else { std::slice::from_raw_parts(ptr, len as usize).to_vec() };
                let _ = buffer.Unlock();
                Ok(Read::Sample((ts.max(0) as u64 / 10_000, data)))
            }
        }

        fn seek(&self, ms: u64) -> Result<(), String> {
            let ticks = (ms as i64).saturating_mul(10_000);
            // SAFETY: seeking the reader owned by this thread; GUID_NULL selects 100 ns time format.
            unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(ticks)) }
                .map_err(|e| format!("Seek failed: {e}"))
        }
    }

    fn set_state(state: &Mutex<State>, f: impl FnOnce(&mut State)) {
        if let Ok(mut s) = state.lock() {
            f(&mut s);
        }
    }

    fn make_image(dec: &Decoder, data: &[u8]) -> Option<Arc<RenderImage>> {
        let (bgra, w, h) = bgrx_to_bgra_rotated(
            data,
            dec.stride,
            dec.width as usize,
            dec.height as usize,
            dec.bottom_up,
            dec.rotation_deg,
        )?;
        let buf = image::RgbaImage::from_raw(w, h, bgra)?;
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
    }

    struct Engine<'a> {
        dec: Decoder,
        state: &'a Mutex<State>,
        mixer: Option<rodio::mixer::Mixer>,
        player: Option<Player>,
        clock: PlaybackClock,
        pending: Option<Raw>,
        video_eof: bool,
        audio_eof: bool,
        volume: f32,
    }

    impl Engine<'_> {
        fn ensure_player(&mut self) {
            if self.player.is_none()
                && let Some(mixer) = &self.mixer
            {
                let p = Player::connect_new(mixer);
                p.set_volume(self.volume);
                self.player = Some(p);
            }
        }

        fn fail(&self, message: String) {
            set_state(self.state, |s| {
                s.error = Some(message);
                s.playing = false;
            });
        }

        /// Publishes the newest frame whose timestamp is not after `pos`.
        fn update_video(&mut self, pos: u64) -> Result<(), String> {
            let mut latest: Option<Raw> = None;
            for _ in 0..MAX_FRAMES_PER_STEP {
                if self.pending.is_none() && !self.video_eof {
                    match self.dec.read(VIDEO)? {
                        Read::Sample((pts_ms, data)) => self.pending = Some(Raw { pts_ms, data }),
                        Read::Eof => self.video_eof = true,
                        Read::Skip => continue,
                    }
                }
                match self.pending.take() {
                    Some(raw) if raw.pts_ms <= pos => latest = Some(raw),
                    other => {
                        self.pending = other;
                        break;
                    }
                }
            }
            if let Some(raw) = latest
                && let Some(image) = make_image(&self.dec, &raw.data)
            {
                set_state(self.state, |s| s.frame = Some(image));
            }
            Ok(())
        }

        fn fill_audio(&mut self) -> Result<(), String> {
            let Some((channels, rate)) = self.dec.audio else { return Ok(()) };
            if self.audio_eof || self.mixer.is_none() {
                return Ok(());
            }
            self.ensure_player();
            for _ in 0..AUDIO_QUEUE_CHUNKS * 2 {
                let Some(player) = &self.player else { return Ok(()) };
                if player.len() >= AUDIO_QUEUE_CHUNKS {
                    break;
                }
                match self.dec.read(AUDIO)? {
                    Read::Sample((_, bytes)) => {
                        let samples: Vec<f32> =
                            bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                        if let (Some(ch), Some(sr)) = (std::num::NonZero::new(channels), std::num::NonZero::new(rate)) {
                            player.append(SamplesBuffer::new(ch, sr, samples));
                        }
                    }
                    Read::Eof => {
                        self.audio_eof = true;
                        break;
                    }
                    Read::Skip => {}
                }
            }
            Ok(())
        }

        fn audio_done(&self) -> bool {
            self.dec.audio.is_none()
                || self.mixer.is_none()
                || (self.audio_eof && self.player.as_ref().is_none_or(|p| p.empty()))
        }

        fn step(&mut self) -> Result<(), String> {
            self.fill_audio()?;
            let now = Instant::now();
            let pos = self.clock.position_ms(now);
            self.update_video(pos)?;
            let ended = self.video_eof && self.pending.is_none() && self.audio_done();
            if ended {
                self.clock.pause(now);
                if let Some(p) = self.player.take() {
                    p.stop();
                }
                let end = self.clock.position_ms(now);
                set_state(self.state, |s| {
                    s.pos_ms = end;
                    s.playing = false;
                    s.ended = true;
                });
            } else {
                set_state(self.state, |s| s.pos_ms = pos);
            }
            Ok(())
        }

        fn reset_streams(&mut self, ms: u64) -> Result<(), String> {
            self.dec.seek(ms)?;
            self.pending = None;
            self.video_eof = false;
            self.audio_eof = false;
            if let Some(p) = self.player.take() {
                p.stop();
            }
            Ok(())
        }

        fn handle(&mut self, cmd: Cmd) -> Result<bool, String> {
            let now = Instant::now();
            match cmd {
                Cmd::Stop => return Ok(false),
                Cmd::Volume(v) => {
                    self.volume = v;
                    if let Some(p) = &self.player {
                        p.set_volume(v);
                    }
                }
                Cmd::Pause => {
                    self.clock.pause(now);
                    if let Some(p) = &self.player {
                        p.pause();
                    }
                    let pos = self.clock.position_ms(now);
                    set_state(self.state, |s| {
                        s.playing = false;
                        s.pos_ms = pos;
                    });
                }
                Cmd::Play => {
                    let at_end = self.video_eof && self.pending.is_none() && self.audio_done()
                        || self.state.lock().is_ok_and(|s| s.ended);
                    if at_end {
                        self.reset_streams(0)?;
                        self.clock.seek(0, now);
                        self.update_video(0)?;
                    }
                    self.clock.play(now);
                    if let Some(p) = &self.player {
                        p.play();
                    }
                    set_state(self.state, |s| {
                        s.playing = true;
                        s.ended = false;
                    });
                }
                Cmd::Seek(ms) => {
                    let ms = if self.dec.duration_ms > 0 { ms.min(self.dec.duration_ms) } else { ms };
                    self.reset_streams(ms)?;
                    self.clock.seek(ms, now);
                    self.update_video(ms)?;
                    set_state(self.state, |s| {
                        s.pos_ms = ms;
                        s.ended = false;
                    });
                }
            }
            Ok(true)
        }
    }

    pub(super) fn run_url(source_url: &str, rx: &mpsc::Receiver<Cmd>, state: &Mutex<State>, volume: f32) {
        let Ok(_guard) = ComMfGuard::init().map_err(|e| set_state(state, |s| s.error = Some(e))) else { return };
        let dec = match open(source_url) {
            Ok(d) => d,
            Err(e) => {
                set_state(state, |s| s.error = Some(e));
                return;
            }
        };
        let sink = if dec.audio.is_some() {
            DeviceSinkBuilder::open_default_sink().ok().map(|mut s| {
                s.log_on_drop(false);
                s
            })
        } else {
            None
        };
        let mut engine = Engine {
            clock: PlaybackClock::new(dec.duration_ms),
            dec,
            state,
            mixer: sink.as_ref().map(|s| s.mixer().clone()),
            player: None,
            pending: None,
            video_eof: false,
            audio_eof: false,
            volume,
        };
        let (w, h) = if engine.dec.rotation_deg % 180 == 90 {
            (engine.dec.height, engine.dec.width)
        } else {
            (engine.dec.width, engine.dec.height)
        };
        let d = engine.dec.duration_ms;
        set_state(state, |s| {
            s.width = w;
            s.height = h;
            s.duration_ms = d;
        });
        // Poster: the first frame is shown (paused) before the user starts playback.
        if let Err(e) = engine.update_video(0) {
            engine.fail(e);
            return;
        }
        set_state(state, |s| s.ready = true);
        loop {
            let timeout = if engine.clock.is_playing() { Duration::from_millis(4) } else { Duration::from_millis(50) };
            match rx.recv_timeout(timeout) {
                Ok(cmd) => match engine.handle(cmd) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        engine.fail(e);
                        break;
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if engine.clock.is_playing()
                && let Err(e) = engine.step()
            {
                engine.fail(e);
                break;
            }
        }
        if let Some(p) = engine.player.take() {
            p.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn clock_advances_only_while_playing() {
        let t0 = Instant::now();
        let mut c = PlaybackClock::new(10_000);
        assert_eq!(c.position_ms(t0 + Duration::from_secs(3)), 0);
        c.play(t0);
        assert!(c.is_playing());
        assert_eq!(c.position_ms(t0 + Duration::from_millis(1500)), 1500);
        c.pause(t0 + Duration::from_millis(2000));
        assert!(!c.is_playing());
        assert_eq!(c.position_ms(t0 + Duration::from_secs(9)), 2000);
    }

    #[test]
    fn clock_seek_clamps_and_keeps_state() {
        let t0 = Instant::now();
        let mut c = PlaybackClock::new(5_000);
        c.seek(9_000, t0);
        assert_eq!(c.position_ms(t0), 5_000);
        c.seek(1_000, t0);
        c.play(t0);
        assert_eq!(c.position_ms(t0 + Duration::from_millis(500)), 1_500);
        c.seek(2_000, t0 + Duration::from_millis(500));
        assert!(c.is_playing());
        assert_eq!(c.position_ms(t0 + Duration::from_millis(700)), 2_200);
        assert_eq!(c.position_ms(t0 + Duration::from_secs(60)), 5_000);
    }

    #[test]
    fn clock_without_known_duration_is_unclamped() {
        let t0 = Instant::now();
        let mut c = PlaybackClock::new(0);
        c.seek(42_000, t0);
        assert_eq!(c.position_ms(t0), 42_000);
    }

    #[test]
    fn bgrx_conversion_sets_alpha_and_flips_bottom_up() {
        // 2x2 image, stride 12 (4 bytes padding per row); rows are [A B] and [C D].
        let px = |v: u8| [v, v, v, 0];
        let mut data = Vec::new();
        for row in [[1u8, 2], [3, 4]] {
            for v in row {
                data.extend_from_slice(&px(v));
            }
            data.extend_from_slice(&[9, 9, 9, 9]);
        }
        let top_down = bgrx_to_bgra(&data, 12, 2, 2, false).expect("converted");
        assert_eq!(top_down.len(), 16);
        assert_eq!(top_down[0], 1);
        assert_eq!(top_down[3], 255);
        assert_eq!(top_down[8], 3);
        let flipped = bgrx_to_bgra(&data, 12, 2, 2, true).expect("converted");
        assert_eq!(flipped[0], 3);
        assert_eq!(flipped[8], 1);
        assert!(bgrx_to_bgra(&data[..10], 12, 2, 2, false).is_none());
        assert!(bgrx_to_bgra(&data, 4, 2, 2, false).is_none());
    }

    #[test]
    fn playable_video_detection_uses_extension_or_type() {
        assert!(is_playable_video(Some("video/mp4"), "clip.mp4"));
        assert!(is_playable_video(None, "CLIP.MOV"));
        assert!(!is_playable_video(Some("video/webm"), "clip.webm"));
        assert!(!is_playable_video(Some("audio/mpeg"), "song.mp3"));
    }

    #[test]
    fn bgrx_rotation_handles_all_angles() {
        // 2x1 image: [1, 2]
        let data = [1u8, 1, 1, 0, 2, 2, 2, 0];
        let (r0, w0, h0) = bgrx_to_bgra_rotated(&data, 8, 2, 1, false, 0).unwrap();
        assert_eq!((w0, h0, r0[0], r0[4], r0[3]), (2, 1, 1, 2, 255));
        let (r90, w90, h90) = bgrx_to_bgra_rotated(&data, 8, 2, 1, false, 90).unwrap();
        assert_eq!((w90, h90, r90[0], r90[4]), (1, 2, 1, 2));
        let (r180, w180, h180) = bgrx_to_bgra_rotated(&data, 8, 2, 1, false, 180).unwrap();
        assert_eq!((w180, h180, r180[0], r180[4]), (2, 1, 2, 1));
        let (r270, w270, h270) = bgrx_to_bgra_rotated(&data, 8, 2, 1, false, 270).unwrap();
        assert_eq!((w270, h270, r270[0], r270[4]), (1, 2, 2, 1));
    }
}
