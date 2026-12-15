//! `Backend` screen share and watched video track API.

use super::*;
use std::time::{Duration, Instant};

impl Backend {
    /// Requests an updated list of capturable screens and windows from the active voice worker.
    pub fn request_screen_sources(&self) {
        let mgr = lock(&self.voice);
        if mgr.state == VoiceConnectionState::Connected
            && let Some(media) = &mgr.media
        {
            media.room.request_screen_sources();
        }
    }

    /// Starts or updates screen sharing for the active connected voice session.
    pub fn start_screen_share(&self, include_audio: bool) -> Result<(), &'static str> {
        let mut opts = {
            let mgr = lock(&self.voice);
            if mgr.self_stream {
                mgr.last_screen_share_options.clone()
            } else {
                ScreenShareOptions::default()
            }
        };
        opts.with_audio = include_audio;
        self.start_screen_share_with_options(opts)
    }

    /// Starts or updates screen sharing with explicit source and encoding options.
    pub fn start_screen_share_with_options(&self, mut opts: ScreenShareOptions) -> Result<(), &'static str> {
        let (guild_id, channel_id) = {
            let mgr = lock(&self.voice);
            if mgr.state != VoiceConnectionState::Connected {
                return Err("voice session is not connected");
            }
            (mgr.guild_id, mgr.channel_id)
        };

        if let (Some(guild_id), Some(channel_id)) = (guild_id, channel_id) {
            let has_stream = {
                let st = lock(&self.state);
                if st.guilds.contains_key(&guild_id) && st.channels.contains_key(&channel_id) {
                    (st.channel_permissions(channel_id) & bits::STREAM) != 0
                } else {
                    true
                }
            };
            if !has_stream {
                return Err("missing STREAM permission");
            }
        }

        let payload = {
            let mut mgr = lock(&self.voice);
            if mgr.state != VoiceConnectionState::Connected {
                return Err("voice session is not connected");
            }
            if mgr.self_stream && mgr.last_screen_share_options.with_preview && !opts.with_preview {
                self.clear_stream_preview(&mut mgr);
            }
            if !mgr.self_stream || mgr.last_screen_share_options.with_preview != opts.with_preview {
                mgr.last_screen_preview_upload = None;
            }
            mgr.self_stream = true;
            mgr.screen_share_audio = opts.with_audio;
            let encoder = mgr.screen_share_encoder.clone();
            opts.video_encoder = encoder.video_encoder;
            opts.scalability_mode = encoder.scalability_mode;
            opts.content_hint = encoder.content_hint;
            mgr.last_screen_share_options = opts.clone();
            if let Some(media) = &mut mgr.media {
                if !opts.with_audio {
                    let _ = media.stop_screen_share_audio();
                }
                media.room.set_screen_share_with_options(true, &opts);
            }
            mgr.current_state_update_payload()
        };

        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
        Ok(())
    }

    /// Restarts the active screen share capture with new encoding quality while keeping its
    /// current source, audio and preview settings.
    pub fn update_active_screen_share_quality(
        &self,
        width: Option<u32>,
        height: Option<u32>,
        fps: Option<u32>,
        max_bitrate: Option<u64>,
    ) -> Result<(), &'static str> {
        let mut opts = {
            let mgr = lock(&self.voice);
            if mgr.state != VoiceConnectionState::Connected || !mgr.self_stream {
                return Err("voice session is not streaming");
            }
            mgr.last_screen_share_options.clone()
        };
        opts.width = width;
        opts.height = height;
        opts.fps = fps;
        opts.max_bitrate = max_bitrate;
        self.start_screen_share_with_options(opts)
    }

    /// Stores the Advanced-tab encoder picks used by the next screen share start (a running share keeps its encoder).
    pub fn set_screen_share_encoder(&self, prefs: ScreenShareEncoderPrefs) {
        lock(&self.voice).screen_share_encoder = prefs;
    }

    /// Stops screen sharing (video and audio tasks) while keeping the voice session active.
    pub fn stop_screen_share(&self) {
        let (was_streaming, payload) = {
            let mut mgr = lock(&self.voice);
            let was_streaming = mgr.self_stream || mgr.screen_share_audio;
            self.clear_stream_preview(&mut mgr);
            let _handles = mgr.stop_screen_share_media();
            let payload = if was_streaming {
                mgr.current_state_update_payload()
            } else {
                None
            };
            (was_streaming, payload)
        };
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        if was_streaming {
            let _ = self.events.send(UiEvent::VoiceChanged);
        }
    }

    /// Records the user-requested video codec for the current screen-share session.
    #[allow(dead_code)]
    pub fn set_screen_share_requested_codec(&self, codec: VideoCodec) {
        lock(&self.voice).screen_share_codec.set_requested(codec);
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Applies the negotiated screen-share video codec, returning `Ok(true)` if
    /// republishing is required, `Ok(false)` if unchanged, or `Err` when capped.
    #[allow(dead_code)]
    pub fn apply_negotiated_screen_share_codec(
        &self,
        codec: VideoCodec,
    ) -> Result<bool, &'static str> {
        let res = lock(&self.voice).screen_share_codec.apply_negotiated(codec);
        if res == Ok(true) {
            let _ = self.events.send(UiEvent::VoiceChanged);
        }
        res
    }

    /// Records the video codec actually observed/rendered on the screen-share stream.
    #[allow(dead_code)]
    pub fn record_rendered_screen_share_codec(&self, codec: VideoCodec) {
        lock(&self.voice).screen_share_codec.record_rendered(codec);
        let _ = self.events.send(UiEvent::VoiceChanged);
    }

    /// Begins watching a remote video track (`ScreenShare` or `Camera`), replacing any
    /// previously watched track and returning a fresh capacity-1 latest-frame queue.
    pub fn watch_video_track(
        &self,
        key: TrackSubscriptionKey,
    ) -> Result<LatestVideoFrameQueue, &'static str> {
        let queue = lock(&self.voice).watch_video_track(key)?;
        let _ = self.events.send(UiEvent::VoiceChanged);
        Ok(queue)
    }

    /// Adds an additional remote video track to the watched set (multi-stream or camera auto-play).
    pub fn add_watched_video_track(&self, key: TrackSubscriptionKey) -> Result<(), &'static str> {
        lock(&self.voice).add_watched_video_track(key)?;
        let _ = self.events.send(UiEvent::VoiceChanged);
        Ok(())
    }

    /// Removes one remote video track from the watched set.
    pub fn remove_watched_video_track(&self, track_sid: &str) {
        if lock(&self.voice).remove_watched_video_track(track_sid) {
            let _ = self.events.send(UiEvent::VoiceChanged);
        }
    }

    /// Drains latest decoded frames for additional watched video tracks (multi-stream / remote cameras).
    pub fn take_extra_video_frames(&self) -> Vec<(String, DecodedVideoFrame)> {
        std::mem::take(&mut lock(&self.voice).extra_video_frames).into_iter().collect()
    }

    /// Stops watching the currently watched remote video track and closes its frame queue.
    pub fn stop_watching_video(&self) {
        if lock(&self.voice).stop_watching_video() {
            let _ = self.events.send(UiEvent::VoiceChanged);
        }
    }

    /// Takes the latest decoded video frame if its generation is newer than `last_generation`.
    pub fn latest_video_frame(&self, last_generation: u64) -> Option<(u64, DecodedVideoFrame)> {
        let queue = lock(&self.voice).video_frame_queue.clone();
        queue.take_if_newer(last_generation)
    }

    pub(crate) fn take_local_screen_preview(&self) -> Option<(u64, Option<DecodedVideoFrame>)> {
        let mut mgr = lock(&self.voice);
        let frame = mgr.local_screen_preview.take();
        if !mgr.self_stream {
            return None;
        }
        let request = mgr.media.as_ref()?.room.screen_share_request_id()?;
        let frame = frame
            .filter(|(id, _)| *id == request)
            .map(|(_, frame)| frame);
        let now = Instant::now();
        if mgr.last_screen_share_options.with_preview
            && mgr
                .last_screen_preview_upload
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(240))
            && mgr
                .screen_preview_request_task
                .as_ref()
                .is_none_or(|task| task.is_finished())
            && let (Some(frame), Some(channel), Some(connection)) =
                (&frame, mgr.channel_id, mgr.connection_id.clone())
        {
            let guild = mgr.guild_id;
            let attempt_id = mgr.attempt_id;
            mgr.last_screen_preview_upload = Some(now);
            let voice = self.voice.clone();
            let rest = self.rest.clone();
            let (width, height, rgba) = (frame.width, frame.height, frame.data.clone());
            mgr.screen_preview_request_task = Some(self.runtime.spawn(async move {
                let jpeg = tokio::task::spawn_blocking(move || {
                    encode_stream_preview_jpeg(width, height, rgba)
                })
                .await
                .ok()
                .flatten();
                let still_sharing = |mgr: &VoiceManager| {
                    mgr.attempt_id == attempt_id
                        && mgr.self_stream
                        && mgr.last_screen_share_options.with_preview
                        && mgr.last_screen_preview_upload == Some(now)
                };
                let Some(jpeg) = jpeg else { return };
                if !still_sharing(&lock(&voice)) {
                    return;
                }
                if rest
                    .upload_stream_preview(guild, channel, &connection, &jpeg)
                    .await
                    .is_err()
                {
                    let mut mgr = lock(&voice);
                    if still_sharing(&mgr) {
                        mgr.last_screen_preview_upload = now.checked_sub(Duration::from_secs(235));
                    }
                }
            }));
        }
        Some((request, frame))
    }

    fn clear_stream_preview(&self, mgr: &mut VoiceManager) {
        if mgr.last_screen_preview_upload.take().is_none() {
            return;
        }
        let (Some(channel), Some(connection)) = (mgr.channel_id, mgr.connection_id.clone()) else {
            return;
        };
        let guild = mgr.guild_id;
        let previous = mgr.screen_preview_request_task.take();
        let rest = self.rest.clone();
        mgr.screen_preview_request_task = Some(self.runtime.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let _ = rest
                .delete_stream_preview(guild, channel, &connection)
                .await;
        }));
    }

    pub(crate) fn fetch_stream_preview(
        &self,
        guild: Option<Snowflake>,
        channel: Snowflake,
        connection: String,
    ) -> JoinHandle<Option<Arc<gpui_kit::RenderImage>>> {
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            let jpeg = rest
                .stream_preview(guild, channel, &connection)
                .await
                .ok()??;
            tokio::task::spawn_blocking(move || {
                let mut reader = image::ImageReader::with_format(
                    std::io::Cursor::new(jpeg),
                    image::ImageFormat::Jpeg,
                );
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(960);
                limits.max_image_height = Some(960);
                limits.max_alloc = Some(4 * 1024 * 1024);
                reader.limits(limits);
                let rgba = reader.decode().ok()?.into_rgba8();
                crate::ui::video_viewer::decoded_frame_to_render_image(&DecodedVideoFrame {
                    width: rgba.width(),
                    height: rgba.height(),
                    data: rgba.into_raw(),
                    timestamp_us: 0,
                    codec: None,
                })
            })
            .await
            .ok()
            .flatten()
        })
    }
}


/// Longest-edge bound for uploaded stream previews (`STREAM_PREVIEW_MAX_DIMENSION_PX` = 640).
const STREAM_PREVIEW_MAX_DIMENSION_PX: u32 = 640;
const STREAM_PREVIEW_MIN_DIMENSION_PX: u32 = 160;
const STREAM_PREVIEW_MAX_BYTES: usize = 1_000_000;

fn preview_dimensions(width: u32, height: u32, max_dimension: u32) -> (u32, u32) {
    if width <= max_dimension && height <= max_dimension {
        return (width.max(1), height.max(1));
    }
    let scale = f64::from(max_dimension) / f64::from(width.max(height));
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

/// Encodes the self screen-share preview as JPEG matching the official limits: 640px longest edge,
/// starting quality 70 and stepping down quality (to 40) then dimensions when the payload exceeds
/// 1 MB. The source frame is the 720p local preview, which is downscaled with a bicubic filter so
/// text stays legible in the hover/voice-activity thumbnail.
fn encode_stream_preview_jpeg(width: u32, height: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
    let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return None;
    }
    let mut max_dimension = width.max(height).min(STREAM_PREVIEW_MAX_DIMENSION_PX);
    let mut quality = 70_u8;
    for _ in 0..6 {
        let (dst_w, dst_h) = preview_dimensions(width, height, max_dimension);
        let rgb: Vec<u8> = if (dst_w, dst_h) == (width, height) {
            rgba.chunks_exact(4)
                .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
                .collect()
        } else {
            let source = image::RgbaImage::from_raw(width, height, rgba.clone())?;
            let resized = image::imageops::resize(
                &source,
                dst_w,
                dst_h,
                image::imageops::FilterType::CatmullRom,
            );
            let mut rgb = Vec::with_capacity((dst_w as usize) * (dst_h as usize) * 3);
            for pixel in resized.pixels() {
                rgb.extend_from_slice(&pixel.0[..3]);
            }
            rgb
        };
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode(&rgb, dst_w, dst_h, image::ExtendedColorType::Rgb8)
            .ok()?;
        if jpeg.len() <= STREAM_PREVIEW_MAX_BYTES {
            return Some(jpeg);
        }
        if quality > 40 {
            quality = quality.saturating_sub(15).max(40);
        } else if max_dimension > STREAM_PREVIEW_MIN_DIMENSION_PX {
            max_dimension = ((max_dimension * 4) / 5).max(STREAM_PREVIEW_MIN_DIMENSION_PX);
        } else {
            break;
        }
    }
    None
}

#[cfg(test)]
mod preview_encoding_tests {
    use super::*;

    #[test]
    fn preview_dimensions_bound_the_longest_edge() {
        assert_eq!(preview_dimensions(1920, 1080, 640), (640, 360));
        assert_eq!(preview_dimensions(1280, 720, 640), (640, 360));
        assert_eq!(preview_dimensions(600, 400, 640), (600, 400));
        assert_eq!(preview_dimensions(300, 1200, 640), (160, 640));
    }

    #[test]
    fn preview_jpeg_is_bounded_to_640px_long_edge() {
        let rgba = vec![128_u8; 1280 * 720 * 4];
        let jpeg = encode_stream_preview_jpeg(1280, 720, rgba).expect("jpeg");
        assert!(!jpeg.is_empty());
        assert!(jpeg.len() <= STREAM_PREVIEW_MAX_BYTES);
        let decoded = image::load_from_memory(&jpeg).expect("decode");
        assert_eq!((decoded.width(), decoded.height()), (640, 360));
    }
}
