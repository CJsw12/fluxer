//! Inline and viewer players for video and audio attachments (core58, scenarios 132/139).
//!
//! Sizes follow the official `Attachment.tsx` / `VideoDimensionUtils.ts`: inline video fits
//! 400×400 keeping the aspect ratio (minimum height 112, 16:9 when unknown) and the audio card is
//! 400 px wide. Playback state lives in `ClientView::video_playback` / `voice_message_player`.

use std::rc::Rc;

use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, App, Corners, FontWeight, ObjectFit, SharedString, WeakEntity, canvas, div, img, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::client_view::video_playback::{VideoView, video_key};
use crate::client_view::voice_message::{PlaybackSnapshot, format_duration};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::media_viewer;
use crate::view_model::FileAttachmentRow;

const INLINE_MAX: f32 = 400.0;
const INLINE_MIN_HEIGHT: f32 = 112.0;
const SEEK_SEGMENTS: usize = 40;
const VOLUME_STEPS: usize = 10;

/// Inline video box size: original ratio within 400×400, at least 112 px high, 16:9 when unknown.
pub(crate) fn inline_video_size(width: Option<u32>, height: Option<u32>) -> (f32, f32) {
    let (w, h) = match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w as f32, h as f32),
        _ => (16.0, 9.0),
    };
    let scale = (INLINE_MAX / w).min(INLINE_MAX / h).min(if width.is_some() && height.is_some() { 1.0 } else { f32::MAX });
    ((w * scale).round(), (h * scale).round().max(INLINE_MIN_HEIGHT))
}

/// Video box inside the viewer: as large as `max_w`×`max_h` allows keeping the ratio.
pub(crate) fn viewer_video_size(width: Option<u32>, height: Option<u32>, max_w: f32, max_h: f32) -> (f32, f32) {
    let (w, h) = match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w as f32, h as f32),
        _ => (16.0, 9.0),
    };
    let scale = (max_w / w).min(max_h / h);
    ((w * scale).round().max(240.0), (h * scale).round().max(135.0))
}

type SeekFn = Rc<dyn Fn(f32, &mut App)>;

/// Builds a still proxy poster URL for a video attachment (`proxy_url` preferred, else `url`).
pub(crate) fn video_poster_url(file: &FileAttachmentRow, width: f32, height: f32) -> Option<String> {
    let src = file
        .proxy_url
        .as_deref()
        .filter(|u| !u.is_empty())
        .or_else(|| (!file.url.is_empty()).then_some(file.url.as_str()))?;
    let w = width.round().max(1.0) as u32;
    let h = height.round().max(1.0) as u32;
    Some(fluxer_client_core::state::static_proxy_url(src, w, h))
}

fn play_glyph(playing: bool, loading: bool, ended: bool, theme: &Theme, size: f32) -> AnyElement {
    if loading {
        div().text_xs().font_weight(FontWeight::BOLD).text_color(theme.on_fill).child("…").into_any_element()
    } else if ended && !playing {
        Icon::new(AppIcon::ArrowCounterClockwiseBold)
            .size(px(size))
            .text_color(theme.on_fill)
            .into_any_element()
    } else if playing {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(3.))
            .child(div().w(px(3.)).h(px(size)).rounded(px(1.)).bg(theme.on_fill))
            .child(div().w(px(3.)).h(px(size)).rounded(px(1.)).bg(theme.on_fill))
            .into_any_element()
    } else {
        div().pl(px(2.)).text_sm().font_weight(FontWeight::BOLD).text_color(theme.on_fill).child("▶").into_any_element()
    }
}

/// Progress bar with a filled track and an overlay of click targets that seek.
fn progress_bar(id: &str, tag: &'static str, fraction: f32, theme: &Theme, on_seek: SeekFn) -> AnyElement {
    let fraction = fraction.clamp(0.0, 1.0);
    div()
        .relative()
        .flex_1()
        .h(px(14.))
        .flex()
        .items_center()
        .child(
            div()
                .relative()
                .w_full()
                .h(px(4.))
                .rounded(px(2.))
                .bg(theme.text_tertiary)
                .child(div().h_full().rounded(px(2.)).bg(theme.brand).w(gpui_kit::relative(fraction)))
                .child(
                    div()
                        .absolute()
                        .top(px(-3.))
                        .left(gpui_kit::relative(fraction))
                        .ml(px(-5.))
                        .size(px(10.))
                        .rounded_full()
                        .bg(theme.on_fill),
                ),
        )
        .child(
            div().absolute().top_0().left_0().size_full().flex().flex_row().children((0..SEEK_SEGMENTS).map(|i| {
                let on_seek = on_seek.clone();
                let target = (i as f32 + 0.5) / SEEK_SEGMENTS as f32;
                div()
                    .id(SharedString::from(format!("{id}-seek-{i}")))
                    .flex_1()
                    .h_full()
                    .cursor_pointer()
                    .flx(tag)
                    .on_click(move |_, _, cx| on_seek(target, cx))
            })),
        )
        .into_any_element()
}

fn volume_control(
    id: &str,
    volume: f32,
    muted: bool,
    theme: &Theme,
    on_mute: Rc<dyn Fn(&mut App)>,
    on_volume: Rc<dyn Fn(f32, &mut App)>,
) -> AnyElement {
    let shown = if muted { 0.0 } else { volume.clamp(0.0, 1.0) };
    let icon = if shown <= 0.001 { AppIcon::SpeakerSlash } else { AppIcon::SpeakerHigh };
    let icon_color = if shown <= 0.001 { theme.danger } else { theme.foreground };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(
            div()
                .id(SharedString::from(format!("{id}-mute")))
                .size(px(24.))
                .rounded(px(4.))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(theme.hover_bg))
                .on_click(move |_, _, cx| on_mute(cx))
                .child(Icon::new(icon).size(px(16.)).text_color(icon_color)),
        )
        .child(div().w(px(56.)).h(px(16.)).flex().flex_row().items_center().gap(px(1.)).children((1..=VOLUME_STEPS).map(
            |step| {
                let level = step as f32 / VOLUME_STEPS as f32;
                let on_volume = on_volume.clone();
                div()
                    .id(SharedString::from(format!("{id}-vol-{step}")))
                    .flex_1()
                    .h(px(14.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .on_click(move |_, _, cx| on_volume(level, cx))
                    .child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(if shown >= level - 0.05 { theme.brand } else { theme.text_tertiary }),
                    )
            },
        )))
        .into_any_element()
}

fn time_label(position: f32, duration: f32) -> String {
    format!("{} / {}", format_duration(position), format_duration(duration))
}

/// Official-style audio card (`EmbedAudio`): file name, play/pause, progress, time and volume.
pub(crate) fn audio_card(
    file: &FileAttachmentRow,
    view: &WeakEntity<ClientView>,
    theme: &Theme,
    snap: PlaybackSnapshot,
    width: f32,
) -> AnyElement {
    let player_id = format!("audio-attachment-{}", file.id);
    let fallback = file.duration.unwrap_or(0) as f32;
    let duration = if snap.duration_secs > 0.0 { snap.duration_secs } else { fallback };
    let fraction = if duration > 0.0 { snap.position_secs / duration } else { 0.0 };
    let (url, loading, playing) = (file.url.clone(), snap.is_loading, snap.is_playing);

    let play = {
        let (view, id, url) = (view.clone(), player_id.clone(), url.clone());
        div()
            .id(SharedString::from(format!("{player_id}-play")))
            .debug_selector({
                let sel = format!("audio-attachment-play-{}", file.id);
                move || sel.clone()
            })
            .size(px(36.))
            .flex_none()
            .rounded(px(18.))
            .bg(theme.brand)
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .flx("channel.embeds.media.audio-player.play-button")
            .on_click(move |_, _, cx| {
                let (id, url) = (id.clone(), url.clone());
                let _ = view.update(cx, |v, cx| v.toggle_voice_message_play(id, url, fallback, cx));
            })
            .child(play_glyph(playing, loading, false, theme, 12.0))
    };
    let seek: SeekFn = {
        let (view, id, url) = (view.clone(), player_id.clone(), url.clone());
        Rc::new(move |frac, cx| {
            let (id, url) = (id.clone(), url.clone());
            let _ = view.update(cx, |v, cx| v.seek_voice_message(id, url, duration, frac, cx));
        })
    };
    let on_mute: Rc<dyn Fn(&mut App)> = {
        let view = view.clone();
        Rc::new(move |cx| {
            let _ = view.update(cx, |v, cx| v.toggle_voice_message_mute(cx));
        })
    };
    let on_volume: Rc<dyn Fn(f32, &mut App)> = {
        let view = view.clone();
        Rc::new(move |level, cx| {
            let _ = view.update(cx, |v, cx| v.set_voice_message_volume(level, cx));
        })
    };

    div()
        .flex()
        .flex_col()
        .gap_2()
        .w(px(width))
        .px_3()
        .py_2()
        .rounded(px(12.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .child(
            div()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(file.filename.clone()),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(play)
                .child(progress_bar(&player_id, "channel.embeds.media.audio-player.seek-segment", fraction, theme, seek))
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(time_label(snap.position_secs, duration)),
                )
                .child(volume_control(&player_id, snap.volume, snap.muted, theme, on_mute, on_volume)),
        )
        .when_some(snap.error, |d, err| d.child(div().text_xs().text_color(theme.danger).child(err)))
        .into_any_element()
}

/// Video player box with poster/frame, centre play button and a bottom control bar.
/// `expand` shows the "open in viewer" button (inline use only).
pub(crate) fn video_card(
    file: &FileAttachmentRow,
    view: &WeakEntity<ClientView>,
    theme: &Theme,
    state: &VideoView,
    (width, height): (f32, f32),
    expand: bool,
    cx: &mut App,
) -> AnyElement {
    let key = video_key(&file.id);
    let duration = state.duration_secs;
    let fraction = if duration > 0.0 { state.position_secs / duration } else { 0.0 };
    let controls = state.active && !state.loading && state.error.is_none();
    let toggle = {
        let (view, key, url, name, size) = (view.clone(), key.clone(), file.url.clone(), file.filename.clone(), file.size_bytes);
        Rc::new(move |cx: &mut App| {
            let (key, url, name) = (key.clone(), url.clone(), name.clone());
            let _ = view.update(cx, |v, cx| v.toggle_video_play(key, url, name, size, cx));
        })
    };

    let mut stage = div()
        .id(SharedString::from(format!("{key}-stage")))
        .debug_selector({
            let sel = format!("video-attachment-{}", file.id);
            move || sel.clone()
        })
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(theme.image_placeholder)
        .cursor_pointer()
        .flx("channel.embeds.media.video-player.stage")
        .on_click({
            let toggle = toggle.clone();
            move |_, _, cx| toggle(cx)
        });
    if let Some(image) = state.frame.clone() {
        stage = stage.child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let image_bounds = ObjectFit::Contain.get_bounds(bounds, image.size(0));
                    if let Err(error) = window.paint_image(bounds, image_bounds, Corners::default(), image, 0, false) {
                        tracing::debug!(%error, "could not paint video frame");
                    }
                },
            )
            .size_full(),
        );
    } else if let Some(poster) = video_poster_url(file, width, height) {
        let cache = super::embed::image_cache(cx);
        stage = stage.child(
            div()
                .debug_selector(|| "video-poster".to_owned())
                .absolute()
                .inset_0()
                .child(
                    img(SharedString::from(poster))
                        .image_cache(&cache)
                        .id(SharedString::from(format!("{key}-poster")))
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
        );
    }
    let centre = |child: AnyElement| {
        div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(child)
    };
    if state.loading {
        stage = stage.child(centre(
            div()
                .px_3()
                .py_1()
                .rounded(px(16.))
                .bg(theme.modal_backdrop)
                .text_sm()
                .text_color(theme.on_fill)
                .child(l10n::tr("Loading…"))
                .into_any_element(),
        ));
    } else if let Some(error) = state.error.clone() {
        stage = stage.child(centre(div().p_3().text_sm().text_color(theme.danger).child(error).into_any_element()));
    } else if !state.playing {
        stage = stage.child(centre(
            div()
                .size(px(56.))
                .rounded(px(28.))
                .bg(theme.modal_backdrop)
                .flex()
                .items_center()
                .justify_center()
                .when(state.ended, |d| d.debug_selector(|| "video-replay-button".to_owned()))
                .child(play_glyph(false, false, state.ended, theme, if state.ended { 24.0 } else { 18.0 }))
                .into_any_element(),
        ));
    }
    if controls {
        let seek: SeekFn = {
            let view = view.clone();
            Rc::new(move |frac, cx| {
                let _ = view.update(cx, |v, cx| v.seek_video(frac, cx));
            })
        };
        let on_mute: Rc<dyn Fn(&mut App)> = {
            let view = view.clone();
            Rc::new(move |cx| {
                let _ = view.update(cx, |v, cx| v.toggle_video_mute(cx));
            })
        };
        let on_volume: Rc<dyn Fn(f32, &mut App)> = {
            let view = view.clone();
            Rc::new(move |level, cx| {
                let _ = view.update(cx, |v, cx| v.set_video_volume(level, cx));
            })
        };
        let expand_btn = expand.then(|| {
            let (view, item) = (view.clone(), media_viewer::from_file(file));
            div()
                .id(SharedString::from(format!("{key}-expand")))
                .size(px(24.))
                .flex_none()
                .rounded(px(4.))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(theme.hover_bg))
                .flx("channel.embeds.media.video-player.expand-button")
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let item = item.clone();
                    let _ = view.update(cx, |v, cx| v.open_media_viewer(vec![item], 0, window, cx));
                })
                .child(Icon::new(AppIcon::CornersOutBold).size(px(16.)).text_color(theme.on_fill))
        });
        let play_btn = {
            let toggle = toggle.clone();
            div()
                .id(SharedString::from(format!("{key}-play")))
                .size(px(24.))
                .flex_none()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .flx("channel.embeds.media.video-player.play-button")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    toggle(cx)
                })
                .child(play_glyph(state.playing, false, state.ended, theme, 12.0))
        };
        stage = stage.child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .px_2p5()
                .py_1p5()
                .rounded_b(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .bg(theme.modal_backdrop)
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(play_btn)
                .child(div().flex_none().text_xs().text_color(theme.on_fill).child(time_label(state.position_secs, duration)))
                .child(progress_bar(&key, "channel.embeds.media.video-player.seek-segment", fraction, theme, seek))
                .child(volume_control(&key, state.volume, state.muted, theme, on_mute, on_volume))
                .children(expand_btn),
        );
    }
    stage.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_video_size_follows_official_limits() {
        assert_eq!(inline_video_size(None, None), (400.0, 225.0));
        assert_eq!(inline_video_size(Some(1920), Some(1080)), (400.0, 225.0));
        assert_eq!(inline_video_size(Some(640), Some(360)), (400.0, 225.0));
        assert_eq!(inline_video_size(Some(200), Some(100)), (200.0, 112.0));
        assert_eq!(inline_video_size(Some(1080), Some(1920)), (225.0, 400.0));
    }

    #[test]
    fn viewer_video_size_keeps_ratio_inside_bounds() {
        let (w, h) = viewer_video_size(Some(1280), Some(720), 800.0, 400.0);
        assert!(w <= 800.0 && h <= 400.0);
        assert!(((w / h) - 16.0 / 9.0).abs() < 0.02);
    }

    #[test]
    fn video_poster_url_prefers_proxy_url_and_handles_missing() {
        let mut row = FileAttachmentRow {
            id: "1".into(),
            filename: "clip.mp4".into(),
            size_label: "1 MB".into(),
            size_bytes: 1024,
            content_type: Some("video/mp4".into()),
            url: "https://cdn.example/clip.mp4".into(),
            proxy_url: Some("https://media.example/clip.mp4".into()),
            width: Some(640),
            height: Some(360),
            duration: Some(10),
            spoiler: false,
            expiry: None,
        };
        let url = video_poster_url(&row, 400.0, 225.0).expect("poster url");
        assert!(url.starts_with("https://media.example/clip.mp4"), "{url}");
        row.proxy_url = None;
        let fallback = video_poster_url(&row, 400.0, 225.0).expect("fallback poster url");
        assert!(fallback.starts_with("https://cdn.example/clip.mp4"), "{fallback}");
        row.url.clear();
        assert!(video_poster_url(&row, 400.0, 225.0).is_none());
    }
}
