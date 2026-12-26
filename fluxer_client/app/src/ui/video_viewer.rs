//! Live remote video stream viewer panel (`ScreenShare` / `Camera`).
//! Converts decoded RGBA video frames into GPUI `RenderImage`s (BGRA) and
//! renders either the active frame or a waiting placeholder with a Stop Watching
//! control.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use fluxer_client_core::voice::DecodedVideoFrame;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{
    AnyView, App, Bounds, ClickEvent, Context, Entity, FontWeight, Pixels, ImageSource, MouseButton, ObjectFit, Render, RenderImage,
    Role, SharedString, StyledImage as _, Task, Window, div, img, prelude::*, px,
};

use super::l10n;
use super::voice_panel::{VoiceMenuKind, open_context_menu};
use crate::backend::voice::{
    ChannelVoiceMember, TrackSubscriptionKey, VoiceTrackSource, parse_participant_user_id,
};
use crate::client_view::ClientView;
use crate::css_generated::{
    stream_info_pill as pill_css, stream_watch_hover_card as hover_css,
};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::{CssStyleExt as _, Theme};

/// Converts a decoded RGBA `DecodedVideoFrame` into a GPUI `RenderImage` (BGRA)
/// by swapping R/B in-place and taking ownership of `frame.data` (zero extra clone).
pub(crate) fn decoded_frame_into_render_image(mut frame: DecodedVideoFrame) -> Option<Arc<RenderImage>> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let expected_len = (frame.width as usize)
        .checked_mul(frame.height as usize)?
        .checked_mul(4)?;
    if frame.data.len() != expected_len {
        return None;
    }

    for pixel in frame.data.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    let buf = image::RgbaImage::from_raw(frame.width, frame.height, frame.data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

/// Converts a borrowed decoded RGBA `DecodedVideoFrame` into a GPUI `RenderImage` (BGRA).
/// Returns `None` without panicking if dimensions are zero or the buffer length
/// does not match `width * height * 4`.
pub(crate) fn decoded_frame_to_render_image(frame: &DecodedVideoFrame) -> Option<Arc<RenderImage>> {
    decoded_frame_into_render_image(frame.clone())
}

/// Everything needed to fetch and show a member's stream preview.
#[derive(Clone)]
pub(crate) struct StreamPreviewTarget {
    guild: Option<fluxer_client_core::state::Snowflake>,
    channel: fluxer_client_core::state::Snowflake,
    user_id: fluxer_client_core::state::Snowflake,
    connection: String,
    track: Option<TrackSubscriptionKey>,
    watching: bool,
    /// The current user's own stream: the card shows a disabled "You're streaming!" button
    /// (`StreamWatchHoverPopout.tsx` `isOwnLocalStream`).
    own: bool,
    backend: crate::backend::Backend,
}

impl StreamPreviewTarget {
    #[cfg(test)]
    pub(crate) fn is_own(&self) -> bool {
        self.own
    }
}

/// The preview target of `member`, or `None` when the stream is not previewable
/// (not streaming or no CONNECT permission). The own stream is included, as in the official card.
pub(crate) fn stream_preview_target(view: &ClientView, member: &ChannelVoiceMember) -> Option<StreamPreviewTarget> {
    let connection = member.connection_id.clone()?;
    let own = view.user.as_ref().is_some_and(|user| user.id == member.user_id);
    if !member.self_stream
        || member.guild_id.is_some_and(|_| {
            view.backend.state().channel_permissions(member.channel_id)
                & fluxer_client_core::state::bits::CONNECT
                == 0
        })
    {
        return None;
    }
    let track = view
        .voice
        .published_tracks
        .iter()
        .find(|track| {
            track.source == VoiceTrackSource::ScreenShare
                && parse_participant_user_id(&track.participant_identity) == Some(member.user_id)
        })
        .cloned();
    let watching = track
        .as_ref()
        .is_some_and(|track| view.voice.watched_video_track.as_ref() == Some(track));
    Some(StreamPreviewTarget {
        guild: member.guild_id,
        channel: member.channel_id,
        user_id: member.user_id,
        connection,
        track,
        watching,
        own,
        backend: view.backend.clone(),
    })
}

/// Creates the preview card entity and starts fetching its JPEG. `bounds` receives the card's
/// laid-out rect each frame; `close_on_watch` closes the sidebar hover card when Watch is pressed.
pub(crate) fn new_stream_preview_card(
    target: StreamPreviewTarget,
    theme: &Theme,
    view: gpui_kit::WeakEntity<ClientView>,
    bounds: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
    close_on_watch: bool,
    app: &mut App,
) -> Entity<StreamPreviewCard> {
    let StreamPreviewTarget { guild, channel, user_id, connection, track, watching, own, backend } = target;
    // A preview younger than 60 s is reused instead of another REST fetch and JPEG decode.
    let cached = super::stream_preview_cache::cached_preview(&connection);
    let result = cached.is_none().then(|| backend.fetch_stream_preview(guild, channel, connection.clone()));
    let theme = *theme;
    app.new(|cx: &mut Context<StreamPreviewCard>| {
        cx.on_release(|this, cx| {
            if let Some(image) = this.image.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        let loading = result.is_some();
        let task = cx.spawn(async move |this, cx| {
            let Some(result) = result else { return };
            let image = result.await.ok().flatten();
            if let Some(image) = &image {
                super::stream_preview_cache::store_preview(&connection, image.clone());
            }
            let _ = this.update(cx, |card, cx| {
                card.image = image;
                card.loading = false;
                cx.notify();
            });
        });
        StreamPreviewCard {
            theme,
            view,
            channel,
            user_id,
            track,
            watching,
            own,
            image: cached,
            loading,
            bounds,
            close_on_watch,
            _task: task,
        }
    })
}

pub(crate) fn stream_preview_tooltip(
    view: &ClientView,
    member: &ChannelVoiceMember,
    theme: &Theme,
    cx: &Context<ClientView>,
) -> Option<impl Fn(&mut Window, &mut App) -> AnyView + 'static> {
    // The stage tile tooltip keeps hiding the own stream; only the sidebar hover card shows it.
    let target = stream_preview_target(view, member).filter(|target| !target.own)?;
    let view = cx.entity().downgrade();
    let theme = *theme;
    Some(move |_: &mut Window, app: &mut App| {
        new_stream_preview_card(target.clone(), &theme, view.clone(), None, false, app).into()
    })
}

/// Button label: own stream, already watching, or the default (`StreamWatchHoverPopout.tsx` `watchLabel`).
pub(crate) fn watch_label(own: bool, watching: bool) -> &'static str {
    if own {
        "You're streaming!"
    } else if watching {
        "Watching stream"
    } else {
        "Watch stream"
    }
}

/// `watchDisabled`: own stream, already watching, or no subscribable track.
pub(crate) fn watch_disabled(own: bool, watching: bool, has_track: bool) -> bool {
    own || watching || !has_track
}

pub(crate) struct StreamPreviewCard {
    theme: Theme,
    view: gpui_kit::WeakEntity<ClientView>,
    channel: fluxer_client_core::state::Snowflake,
    user_id: fluxer_client_core::state::Snowflake,
    track: Option<TrackSubscriptionKey>,
    watching: bool,
    own: bool,
    image: Option<Arc<RenderImage>>,
    loading: bool,
    bounds: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
    close_on_watch: bool,
    _task: Task<()>,
}

impl Render for StreamPreviewCard {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let disabled = watch_disabled(self.own, self.watching, true);
        let label = l10n::tr(watch_label(self.own, self.watching));
        let watch_text = label.clone();
        let view = self.view.clone();
        let preview_view = self.view.clone();
        let channel = self.channel;
        let user_id = self.user_id;
        let track = self.track.clone();
        let preview_track = self.track.clone();
        let close_on_watch = self.close_on_watch;
        let bounds = self.bounds.clone();
        let group = SharedString::from(format!("stream-hover-card-{}-{}", channel.0, user_id.0));
        let preview_id = SharedString::from(format!("stream-hover-preview-{}-{}", channel.0, user_id.0));
        let activate = move |view: gpui_kit::WeakEntity<ClientView>,
                             track: Option<TrackSubscriptionKey>,
                             cx: &mut App| {
            let _ = view.update(cx, |view, cx| {
                if close_on_watch {
                    view.close_stream_hover(cx);
                }
                if let Some(track) = track {
                    view.focus_stream_tile(track, cx);
                } else {
                    view.watch_and_focus_member_stream(channel, user_id, cx);
                }
            });
        };
        div()
            .css(hover_css::apply_card, theme)
            .css(hover_css::apply_variant_list, theme)
            .shadow_lg()
            .flx("voice.stream-watch-hover-card.card")
            .when_some(bounds, |card, bounds| {
                card.child(
                    gpui_kit::canvas(move |rect, _, _| bounds.set(Some(rect)), |_, (), _, _| {})
                        .absolute()
                        .size_full(),
                )
            })
            .child(
                div()
                    .css(hover_css::apply_preview, theme)
                    .css(hover_css::apply_preview_list, theme)
                    .css_when(!disabled, hover_css::apply_preview_clickable, theme)
                    .id(preview_id)
                    .group(group.clone())
                    .flx("voice.stream-watch-hover-card.preview")
                    .when(!disabled, |preview| {
                        preview.on_click(move |_, _, cx| activate(preview_view.clone(), preview_track.clone(), cx))
                    })
                    .child(match self.image.clone() {
                        Some(image) => div()
                            .css(hover_css::apply_preview_image, theme)
                            .flx("voice.stream-watch-hover-card.preview-image")
                            .child(img(ImageSource::Render(image)).object_fit(ObjectFit::Contain).size_full())
                            .into_any_element(),
                        None => div()
                            .css(hover_css::apply_preview_fallback, theme)
                            .flx("voice.stream-watch-hover-card.preview-fallback")
                            .child(l10n::tr(if self.loading {
                                "Loading preview…"
                            } else {
                                "Preview unavailable"
                            }))
                            .into_any_element(),
                    })
                    .when(!disabled, |preview| {
                        preview.child(
                            div()
                                .css(hover_css::apply_preview_hover_overlay, theme)
                                .group_hover(group.clone(), move |s| {
                                    s.opacity(1.).bg(gpui_kit::black().opacity(0.62))
                                })
                                .flx("voice.stream-watch-hover-card.preview-hover-overlay")
                                .child(
                                    div()
                                        .css(hover_css::apply_preview_hover_text, theme)
                                        .flx("voice.stream-watch-hover-card.preview-hover-text")
                                        .child(watch_text.clone()),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .css(hover_css::apply_action_row, theme)
                    .flex()
                    .justify_center()
                    .flx("voice.stream-watch-hover-card.action-row")
                    .child(
                        Button::new("watch-stream-preview")
                            .small()
                            .primary()
                            .label(label)
                            .disabled(disabled)
                            .flx("voice.stream-watch-hover-card.list-button")
                            .on_click(move |_, _, cx| activate(view.clone(), track.clone(), cx)),
                    ),
            )
    }
}

/// Formats the quality pill label (`StreamInfoPill.tsx`), e.g. `"1080p 60 FPS"`.
fn format_quality_pill(dims: Option<(u32, u32)>, fps: Option<u32>) -> Option<String> {
    let (_, height) = dims?;
    // Keep the upstream order for ties (e.g. 360p maps to 480p).
    let (_, label) = [(480, "480p"), (240, "240p"), (720, "720p"), (1080, "1080p"), (1440, "1440p"), (2160, "4K")]
        .into_iter()
        .min_by_key(|(candidate, _)| height.abs_diff(*candidate))?;
    Some(match fps.filter(|&fps| fps > 0) {
        Some(fps) => format!("{label} {fps} FPS"),
        None => label.to_owned(),
    })
}

/// Expanded video viewer embedded inside `ui::voice_stage`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_stage(
    view: &ClientView,
    track: &TrackSubscriptionKey,
    participant_label: SharedString,
    frame_image: Option<(u32, u32, Arc<RenderImage>)>,
    fps: Option<u32>,
    popouts_enabled: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> impl IntoElement {
    let owner_uid = parse_participant_user_id(&track.participant_identity);
    let stream_muted = owner_uid.is_some_and(|u| view.voice.playback_muted_users.contains(&u));
    let stream_volume = owner_uid
        .and_then(|u| view.voice.user_volumes.get(&u).copied())
        .unwrap_or(100);
    let watch_error = view
        .voice_watch_error
        .as_ref()
        .filter(|(sid, _)| sid == &track.track_sid)
        .map(|(_, msg)| msg.clone());
    let spectator_names: Vec<String> = owner_uid
        .map(|uid| {
            view.voice
                .stream_spectators(uid)
                .into_iter()
                .map(|s| view.voice_member_name(view.voice.guild_id, s).to_string())
                .collect()
        })
        .unwrap_or_default();
    render_inner(
        track,
        owner_uid,
        participant_label,
        frame_image,
        fps,
        stream_muted,
        stream_volume,
        watch_error,
        spectator_names,
        true,
        popouts_enabled,
        theme,
        cx,
    )
}

/// Focused view of the user's own screen share inside `ui::voice_stage`; click returns to the grid.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_local_stage(
    display_name: SharedString,
    muted: bool,
    deafened: bool,
    frame: Option<Arc<RenderImage>>,
    available_height: f32,
    hud_opacity: f32,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> impl IntoElement {
    let header = l10n::tr("Your screen");
    // Official `VoiceCallView.module.css`: compact focus main keeps a 16:9 tile centered in the
    // content area (`max-height: min(90dvh, 100cqh - 0.5rem)`); the control bar floats over it.
    let tile_h = (available_height - 8.0).max(120.0);
    let tile_w = tile_h * (16.0 / 9.0);
    div()
        .id("video-viewer")
        .role(Role::Region)
        .aria_label(header)
        .debug_selector(|| "video-viewer".to_owned())
        .flex()
        .flex_1()
        .min_h(theme.scaled_px(120.))
        .w_full()
        .items_center()
        .justify_center()
        .flx("voice.video-viewer.stage")
        .child(
            div()
                .id("video-viewer-body")
                .debug_selector(|| "video-viewer-local-body".to_owned())
                .relative()
                .w_full()
                .max_w(px(tile_w))
                .aspect_ratio(16.0 / 9.0)
                .overflow_hidden()
                .bg(gpui_kit::black())
                .cursor_pointer()
                .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                    if ev.click_count() < 2 {
                        this.toggle_local_screen_focus(cx);
                    }
                }))
                .map(|d| match frame {
                    Some(image) => d.child(
                        div().absolute().top_0().left_0().size_full().child(
                            img(ImageSource::Render(image))
                                .object_fit(ObjectFit::Contain)
                                .size_full(),
                        ),
                    ),
                    None => d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr("Waiting for video frames...")),
                            ),
                    ),
                })
                .child(
                    div()
                        .debug_selector(|| "voice-stage-local-metadata".to_owned())
                        .absolute()
                        .left(theme.rem(0.375))
                        .right(theme.rem(0.375))
                        .bottom(theme.rem(0.375))
                        .opacity(hud_opacity)
                        .flex()
                        .items_center()
                        .gap(theme.rem(0.25))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(theme.rem(0.75))
                                .text_color(theme.on_fill)
                                .child(display_name),
                        )
                        .when(muted, |d| {
                            d.child(
                                Icon::new(AppIcon::MicrophoneSlash)
                                    .with_size(theme.scaled_px(12.))
                                    .text_color(theme.danger),
                            )
                        })
                        .when(deafened, |d| {
                            d.child(
                                Icon::new(AppIcon::SpeakerSlash)
                                    .with_size(theme.scaled_px(12.))
                                    .text_color(theme.danger),
                            )
                        })
                        .child(
                            Icon::new(AppIcon::Monitor)
                                .with_size(theme.scaled_px(12.))
                                .text_color(theme.on_fill),
                        ),
                ),
        )
}

/// Resolves a LiveKit participant identity (e.g. `"user_201_sess"` or `"201:session"`)
/// to the member's display name when it maps to a known Fluxer `Snowflake`.
/// Never exposes raw `"user_..."` internal LiveKit identities in the UI.
pub(crate) fn participant_display_name(view: &ClientView, track: &TrackSubscriptionKey) -> SharedString {
    if let Some(uid) = parse_participant_user_id(&track.participant_identity) {
        return view.voice_member_name(view.voice.guild_id, uid);
    }
    if track.participant_identity.starts_with("user_") {
        return l10n::tr("Participant").into();
    }
    track.participant_identity.clone().into()
}

/// StreamFocusHeaderInfo shows the participant label separately from the quality pill.
pub(crate) fn format_stage_header(track: &TrackSubscriptionKey, participant_label: &str) -> String {
    match track.source {
        VoiceTrackSource::ScreenShare => format!("{participant_label}'s screen"),
        VoiceTrackSource::Camera => format!("{participant_label} · {}", l10n::tr("Camera")),
        VoiceTrackSource::Microphone
        | VoiceTrackSource::ScreenShareAudio
        | VoiceTrackSource::Unknown => format!("{participant_label} · {}", l10n::tr("Video Stream")),
    }
}

/// Viewer body state: a frame is shown once dimensions are known, otherwise waiting.
pub(crate) fn viewer_is_waiting(frame_dims: Option<(u32, u32)>) -> bool {
    frame_dims.is_none()
}

fn screen_share_context_menu(source: VoiceTrackSource, expanded: bool, popouts_enabled: bool) -> Option<VoiceMenuKind> {
    match (source, expanded, popouts_enabled) {
        (VoiceTrackSource::ScreenShare, false, true) => Some(VoiceMenuKind::DisableScreenSharePopouts),
        (VoiceTrackSource::ScreenShare, true, false) => Some(VoiceMenuKind::EnableScreenSharePopouts),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_inner(
    track: &TrackSubscriptionKey,
    owner_uid: Option<fluxer_client_core::state::Snowflake>,
    participant_label: SharedString,
    frame_image: Option<(u32, u32, Arc<RenderImage>)>,
    fps: Option<u32>,
    stream_muted: bool,
    stream_volume: u16,
    watch_error: Option<String>,
    spectator_names: Vec<String>,
    expanded: bool,
    popouts_enabled: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> impl IntoElement {
    let dims = frame_image.as_ref().map(|(w, h, _)| (*w, *h));
    let header_text = format_stage_header(track, participant_label.as_ref());
    let quality_pill = format_quality_pill(dims, fps);
    let track_for_stop = track.clone();

    let screen_share_menu = owner_uid
        .map(VoiceMenuKind::ParticipantTile)
        .or_else(|| screen_share_context_menu(track.source, expanded, popouts_enabled));

    div()
        .id("video-viewer")
        .role(Role::Region)
        .aria_label(l10n::tr("Watched video stream"))
        .debug_selector(|| "video-viewer".to_owned())
        .when_some(screen_share_menu, |d, kind| {
            d.on_mouse_down(MouseButton::Right, open_context_menu(kind, cx))
        })
        .flex()
        .flex_col()
        .when(expanded, |d| d.flex_1().min_h(theme.scaled_px(120.)))
        .when(!expanded, |d| d.flex_none())
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .flx("voice.video-viewer.stage")
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .id("video-viewer-header")
                        .debug_selector(|| "video-viewer-header".to_owned())
                        .flx_text("voice.video-viewer.header", header_text.clone())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(header_text),
                )
                .when(!spectator_names.is_empty(), |row| {
                    let count = spectator_names.len();
                    let label = format!("Spectators - {count}");
                    let tip = spectator_names.join(", ");
                    row.child(
                        div()
                            .id("video-viewer-spectators")
                            .css(pill_css::apply_container_on_tile, theme)
                            .flx("voice.stream-spectators.container")
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                            })
                            .child(
                                div()
                                    .css(pill_css::apply_pill_on_tile, theme)
                                    .flx_text("voice.stream-spectators.pill", label.clone())
                                    .child(label),
                            ),
                    )
                })
                .when_some(quality_pill, |row, pill| {
                    row.child(
                        div()
                            .css(pill_css::apply_container_on_tile, theme)
                            .flx("voice.stream-info-pill.container")
                            .child(
                                div()
                                    .css(pill_css::apply_pill_on_tile, theme)
                                    .flx("voice.stream-info-pill.pill")
                                    .child(pill),
                            ),
                    )
                })
                .when_some(owner_uid, |row, uid| {
                    let vol_label = if stream_muted || stream_volume == 0 {
                        l10n::tr("Muted")
                    } else {
                        format!("{stream_volume}%")
                    };
                    row.child(
                        div()
                            .id("video-viewer-audio-mute")
                            .debug_selector(|| "video-viewer-audio-mute".to_owned())
                            .px(theme.scaled_px(6.))
                            .py(theme.scaled_px(2.))
                            .rounded(theme.rem(0.25))
                            .bg(theme.background)
                            .border(theme.rem(0.0625))
                            .border_color(theme.border)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.rem(0.25))
                            .cursor_pointer()
                            .text_size(theme.rem(0.6875))
                            .text_color(if stream_muted { theme.danger } else { theme.foreground })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_user_playback_mute(uid, cx);
                            }))
                            .flx_text("voice.focused-stream-volume-control.audio-toggle", vol_label.clone())
                            .child(
                                Icon::new(if stream_muted { AppIcon::SpeakerSlash } else { AppIcon::SpeakerHigh })
                                    .with_size(theme.scaled_px(12.)),
                            )
                            .child(vol_label),
                    )
                })
                .child(
                    div()
                        .debug_selector(|| "video-viewer-stop-btn".to_owned())
                        .child(
                            Button::new("video-viewer-stop-btn")
                                .ghost()
                                .xsmall()
                                .label(l10n::tr("Stop Watching"))
                                .accessibility_label(l10n::tr("Stop watching stream"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_watch_video_track(track_for_stop.clone(), cx);
                                })),
                        ),
                ),
        )
        .child(
            div()
                .id("video-viewer-body")
                .when(expanded, |d| d.flex_1().min_h(theme.scaled_px(80.0)).cursor_pointer().on_click({
                    let track = track.clone();
                    cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        // Clicking the focused stream returns to the grid (`handleTileClick`).
                        if ev.click_count() < 2 {
                            this.focus_stream_tile(track.clone(), cx);
                        }
                    })
                }))
                .when(!expanded, |d| d.h(theme.scaled_px(260.0)))
                .when(viewer_is_waiting(dims), |d| d.debug_selector(|| "video-viewer-waiting-body".to_owned()))
                .w_full()
                .rounded(theme.rem(0.375))
                .overflow_hidden()
                .bg(theme.background)
                .flex()
                .items_center()
                .justify_center()
                .map(|d| match (frame_image, watch_error) {
                    (Some((_, _, img_arc)), _) => d.child(
                        img(ImageSource::Render(img_arc))
                            .object_fit(ObjectFit::Contain)
                            .size_full(),
                    ),
                    (None, Some(err)) => d.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1()
                            .flx("voice.video-viewer.watching-failed")
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.danger)
                                    .child(l10n::tr("Watching failed :(")),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(err)),
                    ),
                    (None, None) => d.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .flx("video-viewer-waiting")
                            .child(l10n::tr("Waiting for video frames...")),
                    ),
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxer_client_core::voice::VideoCodec;

    #[test]
    fn quality_pill_uses_the_original_resolution_labels_and_tie_order() {
        assert_eq!(format_quality_pill(Some((3840, 2160)), Some(60)).as_deref(), Some("4K 60 FPS"));
        assert_eq!(format_quality_pill(Some((2560, 1366)), None).as_deref(), Some("1440p"));
        assert_eq!(format_quality_pill(Some((640, 360)), Some(0)).as_deref(), Some("480p"));
        assert_eq!(format_quality_pill(None, Some(30)), None);
    }

    #[test]
    fn own_stream_card_shows_a_disabled_youre_streaming_button() {
        assert_eq!(watch_label(true, false), "You're streaming!");
        assert_eq!(watch_label(true, true), "You're streaming!");
        assert_eq!(watch_label(false, true), "Watching stream");
        assert_eq!(watch_label(false, false), "Watch stream");
        assert!(watch_disabled(true, false, true));
        assert!(watch_disabled(false, true, true));
        assert!(watch_disabled(false, false, false));
        assert!(!watch_disabled(false, false, true));
    }

    #[test]
    fn popout_menu_can_reverse_a_disable_from_the_stage() {
        assert!(matches!(
            screen_share_context_menu(VoiceTrackSource::ScreenShare, false, true),
            Some(VoiceMenuKind::DisableScreenSharePopouts)
        ));
        assert!(matches!(
            screen_share_context_menu(VoiceTrackSource::ScreenShare, true, false),
            Some(VoiceMenuKind::EnableScreenSharePopouts)
        ));
        assert!(screen_share_context_menu(VoiceTrackSource::Camera, false, true).is_none());
    }

    #[test]
    fn decoded_frame_to_render_image_swaps_rgba_to_bgra() {
        let frame = DecodedVideoFrame {
            width: 2,
            height: 2,
            timestamp_us: 100,
            codec: Some(VideoCodec::H264),
            // 4 RGBA pixels: (R, G, B, A)
            data: vec![
                10, 20, 30, 255, //
                40, 50, 60, 200, //
                70, 80, 90, 150, //
                100, 110, 120, 100, //
            ],
        };
        let render_img = decoded_frame_to_render_image(&frame).expect("valid 2x2 frame");
        assert_eq!(render_img.frame_count(), 1);
        let bytes = render_img.as_bytes(0).expect("frame 0 bytes");
        assert_eq!(
            bytes,
            &[
                30, 20, 10, 255, //
                60, 50, 40, 200, //
                90, 80, 70, 150, //
                120, 110, 100, 100, //
            ]
        );
    }

    #[test]
    fn decoded_frame_to_render_image_rejects_invalid_dimensions_or_length() {
        let zero_w = DecodedVideoFrame {
            width: 0,
            height: 2,
            timestamp_us: 0,
            codec: None,
            data: vec![],
        };
        assert!(decoded_frame_to_render_image(&zero_w).is_none());

        let zero_h = DecodedVideoFrame {
            width: 2,
            height: 0,
            timestamp_us: 0,
            codec: None,
            data: vec![],
        };
        assert!(decoded_frame_to_render_image(&zero_h).is_none());

        let bad_len = DecodedVideoFrame {
            width: 2,
            height: 2,
            timestamp_us: 0,
            codec: None,
            data: vec![0; 15],
        };
        assert!(decoded_frame_to_render_image(&bad_len).is_none());

        let overflow = DecodedVideoFrame {
            width: u32::MAX,
            height: u32::MAX,
            timestamp_us: 0,
            codec: None,
            data: vec![],
        };
        assert!(decoded_frame_to_render_image(&overflow).is_none());
    }
}
