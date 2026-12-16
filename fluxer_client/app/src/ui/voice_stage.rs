//! Central voice/video call stage (`CompactVoiceCallViewInner.tsx` / `VoiceCallView.tsx`
//! + `VoiceParticipantAvatarList.tsx` + `VoiceControlBar.tsx`):
//! displayed in the main content pane when the user joins or clicks an active
//! voice channel. Supports:
//! 1. Split mode (top compact call surface + bottom channel text chat) vs Full-height mode
//!    (bottom-left `voice-stage-expand-btn` chat toggle) + `"Back to Chat"` header button (`voice-stage-back-btn`).
//! 2. Audio-only wrapped circular avatar list (`VoiceParticipantWrappedAvatarList`,
//!    `voice-stage-avatar-list`) when no video/screen-share stream is active, switching
//!    automatically to 16:9 participant tiles + `ui::video_viewer` stage when streaming.
//! 3. Official grouped split-button `VoiceControlBar` (`[Mic|▾]`, `[Speaker|▾]`,
//!    `[Camera|▾]`, `[ScreenShare|▾]`, `[More]`, separator, `[Disconnect]`, `[StopWatching]`).

use std::sync::Arc;

use fluxer_client_core::state::{Snowflake, bits};
use fluxer_client_theme::css_generated::{
    channel_header, compact_voice_call_view, popped_out_overlay, voice_call_view, voice_control_bar,
    voice_participant_avatar_list, voice_participant_tile as tile_css,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, ImageSource, KeyDownEvent, MouseButton, MouseDownEvent,
    ObjectFit, RenderImage, Role, SharedString, StyledImage as _, Toggled, deferred, div, img, prelude::*, px,
};

use super::avatar::{AvatarSpec, render_avatar};
use super::voice_panel::{VoiceMenuKind, open_context_menu};
use super::{l10n, primitives, video_viewer};
use crate::backend::voice::{
    TrackSubscriptionKey, VoiceConnectionState, VoiceTrackSource, parse_participant_user_id,
};
use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::{CssStyleExt as _, Theme};

/// A call stage tile that can take keyboard focus.
#[derive(Clone)]
pub(crate) enum StageTile {
    Local,
    Stream(TrackSubscriptionKey),
}

struct StageParticipant {
    user_id: Snowflake,
    display_name: SharedString,
    avatar_url: Option<SharedString>,
    muted: bool,
    moderator_muted: bool,
    speak_denied: bool,
    deafened: bool,
    moderator_deafened: bool,
    streaming: bool,
    speaking: bool,
    audio_level: u16,
    is_self: bool,
    connection_id: Option<String>,
    watch_track: Option<TrackSubscriptionKey>,
}

fn find_member_video_track(
    tracks: &[TrackSubscriptionKey],
    user_id: Snowflake,
) -> Option<TrackSubscriptionKey> {
    tracks
        .iter()
        .find(|t| {
            matches!(t.source, VoiceTrackSource::ScreenShare | VoiceTrackSource::Camera)
                && parse_participant_user_id(&t.participant_identity) == Some(user_id)
        })
        .cloned()
}

fn build_participants(view: &ClientView, channel_id: Snowflake) -> Vec<StageParticipant> {
    let mut out = Vec::new();
    let self_id = view.user.as_ref().map(|u| u.id);
    let mut saw_self = false;

    for member in view.voice.members_in_channel(channel_id) {
        let is_self = self_id == Some(member.user_id);
        if is_self {
            saw_self = true;
        }
        let display_name = view.voice_member_name(member.guild_id, member.user_id);
        let avatar_url = view.voice_member_avatar_url(member.guild_id, member.user_id);
        let muted = if is_self {
            view.voice.effective_muted() || member.self_mute || member.mute
        } else {
            member.self_mute || member.mute || member.self_deaf || member.deaf
        };
        let deafened = if is_self {
            view.voice.effective_deafened() || member.self_deaf || member.deaf
        } else {
            member.self_deaf || member.deaf
        };
        let watch_track = if is_self {
            None
        } else {
            find_member_video_track(&view.voice.published_tracks, member.user_id)
        };
        let streaming = if is_self {
            view.voice.self_stream || member.self_stream
        } else {
            member.self_stream || watch_track.is_some()
        };
        out.push(StageParticipant {
            user_id: member.user_id,
            display_name,
            avatar_url,
            muted,
            moderator_muted: if is_self {
                view.voice.server_mute || member.mute
            } else {
                member.mute
            },
            speak_denied: if is_self {
                view.voice.speak_denied || member.suppress
            } else {
                member.suppress
            },
            deafened,
            moderator_deafened: if is_self {
                view.voice.server_deaf || member.deaf
            } else {
                member.deaf
            },
            streaming,
            speaking: view.voice.is_speaking(member.user_id),
            audio_level: view.voice.audio_level_milli(member.user_id),
            is_self,
            connection_id: if is_self {
                view.voice.connection_id.clone()
            } else {
                None
            },
            watch_track,
        });
    }

    if !saw_self
        && let Some(user) = &view.user
    {
        out.insert(
            0,
            StageParticipant {
                user_id: user.id,
                display_name: user.name.clone(),
                avatar_url: user.avatar_url.clone(),
                muted: view.voice.effective_muted(),
                moderator_muted: view.voice.server_mute,
                speak_denied: view.voice.speak_denied,
                deafened: view.voice.effective_deafened(),
                moderator_deafened: view.voice.server_deaf,
                streaming: view.voice.self_stream,
                speaking: view.voice.is_speaking(user.id),
                audio_level: view.voice.audio_level_milli(user.id),
                is_self: true,
                connection_id: view.voice.connection_id.clone(),
                watch_track: None,
            },
        );
    }

    out
}

/// Official `VoiceParticipantWrappedAvatarList.tsx` circular avatar entry for audio-only calls.
#[inline(never)]
fn render_extra_streams_bar(
    view: &ClientView,
    extra_streams: Vec<TrackSubscriptionKey>,
    watched_sid: Option<&str>,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let mut bar = div()
        .px_4()
        .pt_2()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap_2();
    for track in extra_streams {
        let is_watching = watched_sid == Some(track.track_sid.as_str());
        let display = video_viewer::participant_display_name(view, &track);
        let label = if is_watching {
            format!("{} ({display})", l10n::tr("Stop Watching"))
        } else {
            format!("{} ({display})", l10n::tr("Watch Stream"))
        };
        let sel = format!("voice-stage-watch-{}", track.track_sid);
        bar = bar.child(
            div()
                .debug_selector(move || sel.clone())
                .flx("voice.voice-stage.watch-stream")
                .child(
                    Button::new(SharedString::from(format!("stage-extra-watch-{}", track.track_sid)))
                        .primary()
                        .small()
                        .icon(AppIcon::MonitorPlay)
                        .label(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_watch_video_track(track.clone(), cx);
                        })),
                ),
        );
    }
    bar.into_any_element()
}

#[inline(never)]
fn render_focus_toggles(
    view: &ClientView,
    hud_opacity: f32,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    // Official `VoiceCallLayoutPresentationStateMachine`: in the compact (split) call view
    // `fillsCallArea` is false, so no participants-grid or members toggle is rendered. In the
    // full-height view only the members toggle appears, centered above the control bar.
    let visible = view.voice_focus_members_visible;
    let label = l10n::tr(if visible { "Hide members" } else { "Show members" });
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(theme.rem(4.5))
        .flex()
        .items_center()
        .justify_center()
        .opacity(hud_opacity)
        .flx("voice.voice-call-layout-content.focus-layout-node.members-toggle-wrap")
        .child(
            voice_call_view::apply_focus_members_toggle(
                div()
                    .id("voice-focus-members-toggle")
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .aria_expanded(visible)
                    .tooltip({
                        let tip = label.clone();
                        move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .debug_selector(|| "voice-focus-members-toggle".to_owned()),
                theme,
            )
            .hover(|style| voice_call_view::apply_focus_members_toggle_hover(style, theme))
            .flx("voice.voice-call-layout-content.focus-layout-node.members-toggle-button")
            .child(Icon::new(AppIcon::Users).with_size(theme.rem(1.0)).text_color(theme.vc_control_fg))
            .child(
                Icon::new(AppIcon::CaretDown)
                    .with_size(theme.rem(1.0))
                    .text_color(theme.vc_control_fg)
                    .when(!visible, |icon| icon.rotate(gpui_kit::radians(std::f32::consts::PI))),
            )
            .on_click(cx.listener(|view, _, _, cx| {
                view.voice_focus_members_visible = !view.voice_focus_members_visible;
                view.prefs.set_voice_focus_members_hidden(!view.voice_focus_members_visible);
                cx.notify();
            })),
        )
        .into_any_element()
}

#[inline(never)]
fn wrap_focus_members_row(
    view: &ClientView,
    tiles_grid: AnyElement,
    lift_for_controls: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let row_h = view
        .voice_focus_members_height
        .unwrap_or(crate::client_view::resize::VOICE_FOCUS_MEMBERS_HEIGHT_DEFAULT);
    div()
        .relative()
        .w_full()
        .h(px(row_h))
        .when(lift_for_controls, |d| d.mb(theme.rem(4.5)))
        .flex_none()
        .flex()
        .flex_col()
        .justify_center()
        .flx("voice.voice-call-layout-content.members-row")
        .child(render_focus_members_row_divider(view, theme, cx))
        .child(tiles_grid)
        .into_any_element()
}

#[inline(never)]
fn render_focus_members_row_divider(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let dragging = matches!(
        view.active_resize,
        Some(crate::client_view::ActiveResize::VoiceFocusMembersHeight { .. })
    );
    let line_color = if dragging {
        theme.vc_control_fg.opacity(0.8)
    } else {
        theme.vc_control_fg.opacity(0.0)
    };
    let hover_color = if dragging {
        theme.vc_control_fg.opacity(0.8)
    } else {
        theme.vc_control_fg.opacity(0.5)
    };
    voice_call_view::apply_focus_members_row_divider(
        div()
            .id("voice-focus-members-divider")
            .debug_selector(|| "voice-focus-members-divider".to_owned())
            .aria_label(l10n::tr("Resize members row")),
        theme,
    )
    .top(theme.rem(-0.25))
    .flex()
    .items_center()
    .justify_center()
    .cursor_row_resize()
    .group("focus-members-divider")
    .flx("voice.focus-members-row-divider.divider")
    .on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
            this.begin_voice_focus_members_resize(ev, window, cx);
        }),
    )
    .child(
        voice_call_view::apply_focus_members_row_divider_line(div(), theme)
            .relative()
            .top(px(0.))
            .w_full()
            .opacity(1.0)
            .bg(line_color)
            .group_hover("focus-members-divider", move |s| s.bg(hover_color)),
    )
    .into_any_element()
}

#[inline(never)]
fn render_audio_avatar_slot(
    participant: &StageParticipant,
    connected: bool,
    popout_key: Option<crate::ui::call_popout::TilePopoutKey>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let uid = participant.user_id;
    let active_ring = connected && participant.speaking && !participant.muted && !participant.deafened;
    let ring_color = if active_ring {
        theme.status_online
    } else {
        theme.border
    };
    let speaking_meta = format!("{}:{}:{}", uid.0, active_ring, participant.audio_level);
    let name_label = if participant.is_self {
        format!("{} ({})", participant.display_name, l10n::tr("You"))
    } else {
        participant.display_name.to_string()
    };

    voice_participant_avatar_list::apply_wrap_avatar_slot(
        div()
            .id(("voice-stage-tile", uid.0))
            .relative()
            .aria_label(name_label)
            .debug_selector(move || format!("voice-stage-tile-{}", uid.0))
            .on_mouse_down(MouseButton::Right, open_context_menu(VoiceMenuKind::ParticipantAvatar(uid), cx))
            .flx_text("voice.voice-stage.participant-speaking", speaking_meta),
        theme,
    )
    .flx("voice.voice-participant-avatar-list.voice-participant-wrapped-avatar-list.wrap-avatar-slot")
    .child(
        voice_participant_avatar_list::apply_wrap_avatar(div().relative(), theme)
            .flex()
            .items_center()
            .justify_center()
            .p(theme.scaled_px(2.))
            .rounded_full()
            .border_2()
            .border_color(ring_color)
            .bg(theme.background_secondary)
            .flx("voice.voice-participant-avatar-list.voice-participant-wrapped-avatar-list.wrap-avatar")
            .child(render_avatar(
                AvatarSpec {
                    user_id: uid,
                    avatar_url: participant.avatar_url.clone(),
                    display_name: participant.display_name.clone(),
                    size: voice_participant_avatar_list::WRAP_AVATAR_WIDTH,
                    status: None,
                    status_border_bg: None,
                },
                theme,
            ))
                .when(participant.muted || participant.deafened, |d| {
                    d.child(
                        div()
                            .absolute()
                            .right(theme.scaled_px(-2.))
                            .bottom(theme.scaled_px(-2.))
                            .px_1()
                            .py_0p5()
                            .rounded_full()
                            .bg(theme.background_secondary)
                            .border_1()
                            .border_color(theme.border)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_0p5()
                            .when(participant.muted, |b| {
                                b.child(
                                    div()
                                        .debug_selector(move || format!("voice-tile-muted-{}", uid.0))
                                        .child(
                                            Icon::new(AppIcon::MicrophoneSlash)
                                                .with_size(theme.scaled_px(tile_css::PARTICIPANT_ICON_RED_WIDTH))
                                                .text_color(theme.danger),
                                        ),
                                )
                            })
                            .when(participant.deafened, |b| {
                                b.child(
                                    div()
                                        .debug_selector(move || format!("voice-tile-deaf-{}", uid.0))
                                        .child(
                                            Icon::new(AppIcon::SpeakerSlash)
                                                .with_size(theme.scaled_px(tile_css::PARTICIPANT_ICON_RED_WIDTH))
                                                .text_color(theme.danger),
                                        ),
                                )
                            }),
                    )
                }),
        )
        .when_some(popout_key, |d, key| {
            d.child(render_tile_popped_out_overlay(key, true, theme, cx))
        })
        .into_any_element()
}

/// The user's own screen-share tile: same size as the other tiles, click / Enter / Space focuses it
/// (`VoiceParticipantTile.tsx` own screen-share track, `useVoiceCallTracksAndLayout.ts`).
#[inline(never)]
fn render_local_screen_tile(view: &ClientView, compact: bool, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let (tile_w, tile_h) = if compact { (168., 112.) } else { (224., 164.) };
    let show_preview = view.voice_show_my_screen_share;
    voice_call_view::apply_lk_participant_tile_data_source_screen_share(
        voice_call_view::apply_lk_participant_tile(
            div()
                .id("voice-stage-local-screen")
                .debug_selector(|| "voice-stage-local-screen".to_owned()),
            theme,
        ),
        theme,
    )
    .flex_none()
    .w(theme.scaled_px(tile_w))
    .h(theme.scaled_px(tile_h))
    .cursor_pointer()
        .on_mouse_down(MouseButton::Right, open_context_menu(VoiceMenuKind::LocalScreenTile, cx))
        .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
            this.focus_stage_tile(StageTile::Local, window, cx);
            if ev.click_count() < 2 {
                this.toggle_local_screen_focus(cx);
            }
        }))
        .flx("voice.voice-stage.local-screen-preview")
        .when(show_preview, |d| {
            d.children(view.local_screen_preview.as_ref().map(|(_, frame)| {
                div()
                    .size_full()
                    .flx("voice.voice-stage.local-screen-preview.frame")
                    .child(img(ImageSource::Render(frame.clone())).object_fit(ObjectFit::Contain).size_full())
            }))
        })
        .when(!show_preview, |d| {
            d.flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .flx("voice.voice-stage.local-screen-hidden")
                .child(div().text_xs().text_color(theme.muted_foreground).child(l10n::tr("Screen share hidden")))
                .child(
                    Button::new("show-local-screen-btn")
                        .ghost()
                        .xsmall()
                        .label(l10n::tr("Show"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.voice_show_my_screen_share = true;
                            cx.notify();
                        })),
                )
        })
        .child(
            primitives::live_badge(theme, true)
                .absolute()
                .top_2()
                .right_2(),
        )
        .into_any_element()
}

/// 16:9 media tile (`VoiceParticipantTile.tsx`) used when video or screen share is active in the room.
#[inline(never)]
fn render_participant_tile(
    view: &ClientView,
    participant: &StageParticipant,
    compact: bool,
    connected: bool,
    hud_opacity: f32,
    watched_sid: Option<&str>,
    grid_frame: Option<Arc<RenderImage>>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let uid = participant.user_id;
    let stream_preview = view
        .voice
        .channel_members
        .values()
        .find(|member| member.user_id == uid && Some(member.channel_id) == view.voice.channel_id)
        .and_then(|member| video_viewer::stream_preview_tooltip(view, member, theme, cx));
    let active_ring = connected && participant.speaking && !participant.muted && !participant.deafened;
    let border_color = if active_ring {
        theme.status_online
    } else {
        theme.border
    };
    let speaking_meta = format!("{}:{}:{}", uid.0, active_ring, participant.audio_level);
    let (tile_w, tile_h, avatar_size) = if compact {
        (168., 112., 44.)
    } else {
        (224., 164., 68.)
    };

    let stream_in_tile = grid_frame.is_some();
    let stream_ended = !participant.streaming && view.stream_ended.is_some_and(|(owner, _)| owner == uid);
    let own_camera_hidden = participant.is_self && view.voice.self_video && view.voice_hide_my_camera;
    let remote_video_disabled = !participant.is_self && view.voice_locally_disabled_videos.contains(&uid);
    let local_cam_frame = if own_camera_hidden || remote_video_disabled {
        None
    } else if participant.is_self && view.voice.self_video {
        view.local_camera_preview.as_ref().map(|(_, frame)| frame.clone())
    } else {
        None
    }
    .or_else(|| (!remote_video_disabled).then_some(grid_frame).flatten());

    let mut tile = voice_call_view::apply_lk_participant_tile(
        div()
            .id(("voice-stage-tile", uid.0))
            .debug_selector(move || format!("voice-stage-tile-{}", uid.0))
            .on_mouse_down(MouseButton::Right, open_context_menu(VoiceMenuKind::ParticipantTile(uid), cx)),
        theme,
    )
    .w(theme.scaled_px(tile_w))
    .h(theme.scaled_px(tile_h))
    .border_2()
    .border_color(border_color)
    .flx_text("voice.voice-stage.participant-speaking", speaking_meta)
    .items_center()
    .justify_center()
    .gap_2()
        .when(local_cam_frame.is_none(), |d| {
            d.p_3().child(render_avatar(
                AvatarSpec {
                    user_id: uid,
                    avatar_url: participant.avatar_url.clone(),
                    display_name: participant.display_name.clone(),
                    size: avatar_size,
                    status: None,
                    status_border_bg: None,
                },
                theme,
            ))
        })
        .when_some(local_cam_frame, |d, frame| {
            d.child(
                div()
                    .size_full()
                    .flx("voice.voice-participant-tile.media-node.video-track")
                    .child(
                        img(ImageSource::Render(frame))
                            .object_fit(if stream_in_tile { ObjectFit::Contain } else { ObjectFit::Cover })
                            .size_full(),
                    ),
            )
        })
        .when(own_camera_hidden, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme.background_secondary)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .flx("voice.voice-participant-tile.camera-hidden")
                    .child(div().text_xs().text_color(theme.muted_foreground).child(l10n::tr("Camera hidden")))
                    .child(
                        Button::new("voice-show-camera-btn")
                            .ghost()
                            .xsmall()
                            .label(l10n::tr("Show camera"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.voice_hide_my_camera = false;
                                cx.notify();
                            })),
                    ),
            )
        })
        .when(remote_video_disabled, |d| {
            d.child(
                div()
                    .css(tile_css::apply_video_disabled_overlay, theme)
                    .flx("voice.voice-participant-tile.voice-participant-tile-inner.video-disabled-overlay")
                    .child(
                        Icon::new(AppIcon::CameraSlash)
                            .with_size(theme.scaled_px(tile_css::VIDEO_DISABLED_ICON_WIDTH))
                            .text_color(theme.danger),
                    ),
            )
        })
        .when(stream_ended, |d| {
            d.child(
                div()
                    .absolute()
                    .top_2()
                    .left_2()
                    .right_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .flx("voice.voice-participant-tile.stream-ended")
                    .child(l10n::tr("Stream ended")),
            )
        })
        .when(participant.streaming && !participant.is_self, |d| {
            d.child(
                primitives::live_badge(theme, true)
                    .id(("voice-stage-live", uid.0))
                    .debug_selector(move || format!("voice-stage-live-{}", uid.0))
                    .absolute()
                    .top_2()
                    .right_2()
                    .when_some(stream_preview, |badge, preview| badge.hoverable_tooltip(preview)),
            )
        })
        .child(
            voice_call_view::apply_lk_participant_metadata_item(div(), theme)
                .absolute()
                .left_2()
                .right_2()
                .bottom_2()
                .opacity(hud_opacity)
                .flex_row()
                .justify_between()
                .gap_1()
                .child(
                    div()
                        .id(("voice-tile-name", uid.0))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.on_fill)
                        .flx("voice.voice-participant-tile.voice-participant-tile-inner.tooltip--5")
                        .tooltip({
                            let tip = participant.display_name.clone();
                            move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .child(if participant.is_self {
                            format!("{} ({})", participant.display_name, l10n::tr("You"))
                        } else {
                            participant.display_name.to_string()
                        }),
                )
                .when_some(participant.connection_id.as_ref(), |d, conn_id| {
                    let conn_label = format!("({conn_id})");
                    let conn_tip: SharedString = format!("Connection: {conn_id}").into();
                    d.child(
                        voice_call_view::apply_participant_conn(
                            div()
                                .id(("voice-tile-conn", uid.0))
                                .text_xs()
                                .text_color(theme.on_fill)
                                .flx("voice.voice-participant-tile.voice-participant-tile-inner.tooltip--6")
                                .tooltip(move |window, cx| Tooltip::new(conn_tip.clone()).build(window, cx))
                                .child(conn_label),
                            theme,
                        ),
                    )
                })
                .child(
                    voice_call_view::apply_lk_participant_icons(div().flex_row(), theme)
                        .when(participant.muted, |d| {
                            let mute_tip: SharedString = if participant.moderator_muted {
                                l10n::tr("Muted by moderators").into()
                            } else if participant.speak_denied {
                                if participant.is_self {
                                    l10n::tr("You can't speak in this channel").into()
                                } else {
                                    l10n::tr("This participant can't speak in this channel").into()
                                }
                            } else {
                                l10n::tr("Muted").into()
                            };
                            d.child(
                                div()
                                    .id(("voice-tile-muted", uid.0))
                                    .debug_selector(move || format!("voice-tile-muted-{}", uid.0))
                                    .flx("voice.voice-participant-tile.voice-participant-tile-inner.tooltip--2")
                                    .tooltip(move |window, cx| Tooltip::new(mute_tip.clone()).build(window, cx))
                                    .child(
                                        Icon::new(AppIcon::MicrophoneSlash)
                                            .with_size(theme.scaled_px(tile_css::TILE_PILL_ICON_WIDTH))
                                            .text_color(theme.danger),
                                    ),
                            )
                        })
                        .when(participant.deafened, |d| {
                            let deaf_tip: SharedString = if participant.moderator_deafened {
                                if participant.is_self {
                                    l10n::tr("You were deafened by moderators").into()
                                } else {
                                    l10n::tr("This participant was deafened by moderators").into()
                                }
                            } else if participant.is_self {
                                l10n::tr("You are deafened").into()
                            } else {
                                l10n::tr("This participant is deafened").into()
                            };
                            d.child(
                                div()
                                    .id(("voice-tile-deaf", uid.0))
                                    .debug_selector(move || format!("voice-tile-deaf-{}", uid.0))
                                    .flx("voice.voice-participant-tile.voice-participant-tile-inner.tooltip--3")
                                    .tooltip(move |window, cx| Tooltip::new(deaf_tip.clone()).build(window, cx))
                                    .child(
                                        Icon::new(AppIcon::SpeakerSlash)
                                            .with_size(theme.scaled_px(tile_css::TILE_PILL_ICON_WIDTH))
                                            .text_color(theme.danger),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .id(("voice-tile-device", uid.0))
                                .flx("voice.voice-participant-tile.voice-participant-tile-inner.participant-icon--2")
                                .tooltip(move |window, cx| {
                                    Tooltip::new(l10n::tr("Desktop device")).build(window, cx)
                                })
                                .child(
                                    Icon::new(AppIcon::Monitor)
                                        .with_size(theme.scaled_px(tile_css::TILE_PILL_ICON_WIDTH))
                                        .text_color(theme.on_fill),
                                ),
                        ),
                ),
        );

    if let Some(popout) = view.tile_popout_for_user(uid) {
        return tile
            .child(render_tile_popped_out_overlay(popout.key, compact, theme, cx))
            .into_any_element();
    }

    if let Some(track) = participant.watch_track.clone() {
        let is_watching = watched_sid == Some(track.track_sid.as_str());
        let label = if is_watching {
            l10n::tr("Stop Watching")
        } else {
            l10n::tr("Watch Stream")
        };
        let track_id_sel = format!("voice-stage-watch-{}", track.track_sid);
        let tile_track = track.clone();
        tile = tile.child(
            div()
                .css(tile_css::apply_watch_stream_overlay, theme)
                .flx("voice.voice-participant-tile.watch-stream-overlay")
                .child(
                    div()
                        .css(tile_css::apply_watch_stream_buttons, theme)
                        .flx("voice.voice-participant-tile.watch-stream-buttons")
                        .child(
                            div()
                                .id(SharedString::from(format!("stage-watch-{}", track.track_sid)))
                                .role(Role::Button)
                                .aria_label(label.clone())
                                .debug_selector(move || track_id_sel.clone())
                                .css(tile_css::apply_watch_stream_button_watch_stream_button, theme)
                                .bg(theme.brand)
                                .border_1()
                                .border_color(theme.brand_button_border)
                                .text_color(theme.on_fill)
                                .hover(|s| s.opacity(0.9))
                                .flx("voice.voice-participant-tile.watch-stream-button")
                                .flx("voice.voice-stage.watch-stream")
                                .child(
                                    div()
                                        .css(tile_css::apply_watch_stream_button_label, theme)
                                        .child(label),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.focus_stream_tile(track.clone(), cx);
                                })),
                        ),
                ),
        );
        // `VoiceParticipantTile.tsx` `handleTileClick`/`handleTileKeyDown`: click, Enter and Space
        // focus the stream (starting to watch it when needed) or return to the grid. A double click
        // keeps the focus from its first click instead of toggling back.
        return tile
            .cursor_pointer()
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.focus_stage_tile(StageTile::Stream(tile_track.clone()), window, cx);
                if ev.click_count() < 2 {
                    this.focus_stream_tile(tile_track.clone(), cx);
                }
            }))
            .into_any_element();
    }

    tile.into_any_element()
}

/// `VOICE_CHANNEL_CAMERA_USER_LIMIT` (`LimitConstants.ts`).
pub(crate) const VOICE_CHANNEL_CAMERA_USER_LIMIT: usize = 25;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct VoiceMediaControlState {
    pub camera_disabled: bool,
    pub camera_label: String,
    pub screen_share_disabled: bool,
    pub screen_share_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VoiceCameraCapacity {
    pub can_stream: bool,
    pub participant_limit_reached: bool,
    pub user_cap_reached: bool,
}

/// Shared `canStream` / camera capacity signals for `VoiceControlBar.tsx` and
/// `LocalParticipantControls.tsx` (`useCameraUserCapBlocked`, `LimitConstants.ts`).
pub(crate) fn voice_camera_capacity(view: &ClientView) -> VoiceCameraCapacity {
    let can_stream = match (view.voice.guild_id, view.voice.channel_id) {
        (Some(guild_id), Some(channel_id)) => {
            let state = view.backend.state();
            let in_guild = state
                .channels
                .get(&channel_id)
                .is_some_and(|channel| channel.guild_id == Some(guild_id));
            !in_guild || (state.channel_permissions(channel_id) & bits::STREAM) != 0
        }
        _ => true,
    };
    let members = view
        .voice
        .channel_id
        .map(|channel_id| view.voice.members_in_channel(channel_id))
        .unwrap_or_default();
    let participant_limit_reached =
        !view.voice.self_video && members.len() > VOICE_CHANNEL_CAMERA_USER_LIMIT;
    let me = view.user.as_ref().map(|user| user.id);
    let own_state_shows_camera = me.is_some_and(|id| {
        members.iter().any(|member| member.user_id == id && member.self_video)
    });
    let camera_users: std::collections::BTreeSet<Snowflake> = members
        .iter()
        .filter(|member| member.self_video && member.user_id.0 != 0)
        .map(|member| member.user_id)
        .collect();
    let user_cap_reached = !view.voice.self_video
        && !own_state_shows_camera
        && camera_users.len() >= VOICE_CHANNEL_CAMERA_USER_LIMIT;
    VoiceCameraCapacity {
        can_stream,
        participant_limit_reached,
        user_cap_reached,
    }
}

/// Official `LocalParticipantControls.tsx` / `LocalParticipantControlsStateMachine.ts`
/// camera and screen share control state for the sidebar media buttons.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct VoiceLocalControlState {
    pub camera_disabled: bool,
    pub camera_label: String,
    pub screen_share_disabled: bool,
    pub screen_share_label: String,
}

pub(crate) fn voice_local_participant_control_state(
    view: &ClientView,
    is_connected: bool,
) -> VoiceLocalControlState {
    let capacity = voice_camera_capacity(view);
    let camera_no_permission = !capacity.can_stream && !view.voice.self_video;
    let camera_cap_reached = capacity.user_cap_reached && !view.voice.self_video;
    let camera_disabled = !is_connected || camera_no_permission || camera_cap_reached;
    let camera_label = if !is_connected {
        l10n::tr("Waiting for connection...")
    } else if camera_no_permission {
        l10n::tr("You can't turn on your camera in this channel")
    } else if camera_cap_reached {
        let limit = VOICE_CHANNEL_CAMERA_USER_LIMIT.to_string();
        l10n::tr_args(
            "This channel is at its camera limit. Up to {voiceChannelCameraUserLimit} people can share video in it.",
            &[("voiceChannelCameraUserLimit", &limit)],
        )
    } else if view.voice.self_video {
        l10n::tr("Turn off camera")
    } else {
        l10n::tr("Turn on camera")
    };
    let screen_share_no_permission = !capacity.can_stream && !view.voice.self_stream;
    let screen_share_disabled = !is_connected || screen_share_no_permission;
    let screen_share_label = if !is_connected {
        l10n::tr("Waiting for connection...")
    } else if screen_share_no_permission {
        l10n::tr("You can't share your screen in this channel")
    } else if view.voice.self_stream {
        l10n::tr("Configure or end screen share")
    } else {
        l10n::tr("Share your screen")
    };
    VoiceLocalControlState {
        camera_disabled,
        camera_label,
        screen_share_disabled,
        screen_share_label,
    }
}

/// Official `VoiceControlBar.tsx` camera and screen share control state
/// (`canStream`, `isCameraLimitReached`, `useCameraUserCapBlocked`, labels).
pub(crate) fn voice_media_control_state(view: &ClientView, is_connected: bool) -> VoiceMediaControlState {
    let VoiceCameraCapacity {
        can_stream,
        participant_limit_reached: camera_limit_reached,
        user_cap_reached: camera_user_cap_reached,
    } = voice_camera_capacity(view);
    let limit = VOICE_CHANNEL_CAMERA_USER_LIMIT.to_string();
    let camera_no_permission = !can_stream && !view.voice.self_video;
    let camera_disabled = !is_connected
        || camera_no_permission
        || camera_limit_reached
        || camera_user_cap_reached;
    let camera_label = if camera_no_permission {
        l10n::tr("You can't turn on your camera in this channel")
    } else if camera_limit_reached {
        l10n::tr_args(
            "Cameras are off above {voiceChannelCameraUserLimit} participants",
            &[("voiceChannelCameraUserLimit", &limit)],
        )
    } else if camera_user_cap_reached {
        l10n::tr_args(
            "This channel is at its camera limit. Up to {voiceChannelCameraUserLimit} people can share video in it.",
            &[("voiceChannelCameraUserLimit", &limit)],
        )
    } else if view.voice.self_video {
        l10n::tr("Turn off camera")
    } else {
        l10n::tr("Turn on camera")
    };
    let screen_share_no_permission = !can_stream && !view.voice.self_stream;
    let screen_share_disabled = !is_connected || screen_share_no_permission;
    let screen_share_label = if screen_share_no_permission {
        l10n::tr("You can't share your screen in this channel")
    } else if view.voice.self_stream {
        l10n::tr("End screen share")
    } else {
        l10n::tr("Share Screen")
    };
    VoiceMediaControlState {
        camera_disabled,
        camera_label,
        screen_share_disabled,
        screen_share_label,
    }
}

/// Official `VoiceControlBar.tsx` + `VoiceControlBar.module.css` button container:
/// `44x44px` (`--vc-button-size: 2.75rem`) rounded square (`--vc-button-radius: 1rem` = 16px)
/// with top-right floating `17x17px` (`rounded 7px`) `.settingsButton` (`CaretDown`) corner badge.
#[allow(clippy::too_many_arguments)]
fn split_control_group(
    main_id: &'static str,
    caret_id: &'static str,
    container_flx: &'static str,
    button_flx: &'static str,
    caret_flx: &'static str,
    icon: AppIcon,
    main_label: String,
    caret_label: String,
    active_danger: bool,
    active_online: bool,
    pressed: bool,
    disabled: bool,
    caret_disabled: bool,
    right_click_when_disabled: bool,
    theme: &Theme,
    on_main_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    on_main_right_click: impl Fn(&MouseDownEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    on_caret_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let icon_fg: Hsla = if active_danger {
        theme.vc_danger
    } else if active_online {
        theme.vc_success
    } else {
        theme.vc_control_fg
    };
    let main_tip = main_label.clone();
    let caret_tip = caret_label.clone();

    let mut main_btn = voice_control_bar::apply_button(
        div()
            .id(main_id)
            .role(Role::Button)
            .aria_label(main_label)
            .aria_toggled(if pressed { Toggled::True } else { Toggled::False })
            .tooltip(move |window, cx| Tooltip::new(main_tip.clone()).build(window, cx))
            .debug_selector(move || main_id.to_owned()),
        theme,
    );
    if active_danger {
        main_btn = voice_control_bar::apply_button_muted(main_btn, theme);
    } else if active_online {
        main_btn = voice_control_bar::apply_button_camera_on(main_btn, theme);
    }
    if disabled {
        main_btn = voice_control_bar::apply_button_disabled(main_btn, theme);
    } else {
        let hover_bg = if active_danger {
            theme.vc_danger_bg_hover
        } else if active_online {
            theme.vc_success_bg_hover
        } else {
            theme.vc_neutral_bg_hover
        };
        main_btn = main_btn.hover(move |s| s.bg(hover_bg)).on_click(on_main_click);
    }
    if !disabled || right_click_when_disabled {
        main_btn = main_btn.on_mouse_down(MouseButton::Right, on_main_right_click);
    }

    voice_control_bar::apply_button_container(div(), theme)
        .flx(container_flx)
        .child(
            main_btn
                .flx(button_flx)
                .child(Icon::new(icon).with_size(theme.scaled_px(voice_control_bar::ICON_WIDTH)).text_color(icon_fg)),
        )
        .child({
            let mut caret_btn = voice_control_bar::apply_settings_button(
                div()
                    .id(caret_id)
                    .role(Role::Button)
                    .aria_label(caret_label)
                    .tooltip(move |window, cx| Tooltip::new(caret_tip.clone()).build(window, cx))
                    .debug_selector(move || caret_id.to_owned()),
                theme,
            );
            if caret_disabled {
                caret_btn = voice_control_bar::apply_settings_button_disabled(caret_btn, theme);
            } else {
                caret_btn = caret_btn.on_click(on_caret_click);
            }
            caret_btn
                .flx(caret_flx)
                .child(
                    Icon::new(AppIcon::CaretDown)
                        .with_size(theme.scaled_px(voice_control_bar::ICON_SMALL_WIDTH))
                        .text_color(theme.vc_settings_fg),
                )
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn single_control_button(
    id: &'static str,
    flx: &'static str,
    icon: AppIcon,
    label: String,
    active_danger: bool,
    disabled: bool,
    theme: &Theme,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let icon_fg = if active_danger {
        gpui_kit::white()
    } else {
        theme.vc_control_fg
    };
    let tip = label.clone();
    let mut btn = voice_control_bar::apply_button(
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .debug_selector(move || id.to_owned()),
        theme,
    );
    if active_danger {
        btn = voice_control_bar::apply_button_disconnect(btn, theme);
    }
    if disabled {
        btn = voice_control_bar::apply_button_disabled(btn, theme);
    } else {
        // `.buttonDisconnect:hover` (`--vc-danger-solid-hover`) or `.buttonMoreOptions:hover`
        // (`--vc-neutral-bg-hover`); `filter: brightness(1.04)` is unsupported.
        let hover_bg = if active_danger { theme.vc_danger } else { theme.vc_neutral_bg_hover };
        btn = btn.hover(move |s| s.bg(hover_bg)).on_click(on_click);
    }
    btn.flx(flx)
        .child(Icon::new(icon).with_size(theme.scaled_px(voice_control_bar::ICON_WIDTH)).text_color(icon_fg))
        .into_any_element()
}

#[inline(never)]
#[inline(never)]
fn render_camera_popout(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let selected_cam = view.prefs.data.camera_device.clone();
    let mirror_cam = view.prefs.data.mirror_camera;
    let devices = view.voice.camera_devices.clone();
    div()
        .id("voice-control-popout")
        .on_mouse_up_out(MouseButton::Left, cx.listener(ClientView::dismiss_voice_popout_outside))
        .debug_selector(|| "voice-control-popout".to_owned())
        .w(theme.scaled_px(300.))
        .p_3()
        .rounded(theme.rem(0.625))
        .border_1()
        .border_color(theme.border)
        .flx("voice.voice-control-bar.render-camera-settings-menu.voice-camera-settings-menu")
        .bg(theme.background_secondary)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(div().text_xs().font_weight(FontWeight::BOLD).child(l10n::tr("Camera")))
                .child(
                    Button::new("voice-camera-popout-refresh")
                        .ghost()
                        .xsmall()
                        .label(l10n::tr("Refresh"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.backend.request_camera_devices();
                            cx.notify();
                        })),
                ),
        )
        .child(
            Button::new("voice-camera-popout-default")
                .xsmall()
                .w_full()
                .label(if selected_cam.is_none() {
                    format!("✓ {}", l10n::tr("Default camera"))
                } else {
                    l10n::tr("Default camera")
                })
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.select_camera_device(None, cx);
                })),
        )
        .children(devices.into_iter().enumerate().map(|(idx, dev)| {
            let is_sel = selected_cam.as_deref() == Some(dev.id.as_str());
            let dev_id = dev.id.clone();
            let label = if is_sel {
                format!("✓ {}", dev.name)
            } else {
                dev.name
            };
            let mut btn = Button::new(SharedString::from(format!("voice-camera-popout-dev-{idx}")))
                .xsmall()
                .w_full()
                .label(label);
            btn = if is_sel { btn.primary() } else { btn.ghost() };
            btn.on_click(cx.listener(move |this, _, _, cx| {
                this.select_camera_device(Some(dev_id.clone()), cx);
            }))
        }))
        .child(
            Button::new("voice-camera-popout-mirror")
                .ghost()
                .xsmall()
                .w_full()
                .label(if mirror_cam {
                    format!("✓ {}", l10n::tr("Mirror camera"))
                } else {
                    l10n::tr("Mirror camera")
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.apply_settings_effect(
                        crate::settings_model::SettingsEffect::MirrorCameraChanged(!mirror_cam),
                        window,
                        cx,
                    );
                })),
        )
        .child(
            Button::new("voice-camera-popout-settings")
                .ghost()
                .xsmall()
                .w_full()
                .label(l10n::tr("Video settings"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_voice_settings(window, cx);
                })),
        )
}

/// Corner controls (`VoiceCallCornerControls.tsx`): pop-out and fullscreen toggles grouped in
/// bottom-right `.fullscreenButtonWrap`, fading with the HUD.
#[inline(never)]
fn render_corner_controls(
    is_split_view: bool,
    fullscreen: bool,
    visible: f32,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let popout_label = l10n::tr("Pop out call");
    let fs_label = if fullscreen { l10n::tr("Exit fullscreen") } else { l10n::tr("Enter fullscreen") };
    let icon_size = theme.rem(1.3);
    let wrap = if is_split_view {
        compact_voice_call_view::apply_fullscreen_button_wrap(div(), theme)
            .right(theme.rem(0.75))
            .bottom(theme.rem(0.75))
    } else {
        voice_call_view::apply_fullscreen_button_wrap(div(), theme)
            .right(theme.rem(1.0))
            .bottom(theme.rem(0.75))
    };
    wrap.opacity(visible)
        .flx("voice.voice-call-corner-controls.wrap")
        .child(
            compact_voice_call_view::apply_height_toggle_pill(
                div()
                    .id("voice-stage-popout-btn")
                    .role(Role::Button)
                    .aria_label(popout_label.clone())
                    .tooltip({
                        let tip = popout_label.clone();
                        move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .debug_selector(|| "voice-stage-popout-btn".to_owned()),
                theme,
            )
            .hover(|s| compact_voice_call_view::apply_height_toggle_pill_hover(s, theme))
            .on_click(cx.listener(|this, _, _, cx| this.open_call_popout(cx)))
            .flx("voice.voice-call-corner-controls.channel-header-icon.pop-out")
            .child(Icon::new(AppIcon::ArrowSquareOut).with_size(icon_size).text_color(theme.vc_control_fg)),
        )
        .child(
            compact_voice_call_view::apply_height_toggle_pill(
                div()
                    .id("voice-stage-fullscreen-btn")
                    .role(Role::Button)
                    .aria_label(fs_label.clone())
                    .tooltip({
                        let tip = fs_label.clone();
                        move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .debug_selector(|| "voice-stage-fullscreen-btn".to_owned()),
                theme,
            )
            .hover(|s| compact_voice_call_view::apply_height_toggle_pill_hover(s, theme))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_voice_call_fullscreen(window, cx)))
            .flx("voice.voice-call-corner-controls.channel-header-icon.toggle-fullscreen")
            .child(
                Icon::new(if fullscreen { AppIcon::CornersInBold } else { AppIcon::CornersOutBold })
                    .with_size(icon_size)
                    .text_color(theme.vc_control_fg),
            ),
        )
        .into_any_element()
}

/// "Stay on top" pin of the pop-out window (`PopoutTitlebar.tsx`), top right of the call view.
#[inline(never)]
fn render_pin_button(pinned: bool, visible: f32, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let label = if pinned { l10n::tr("Remove from top") } else { l10n::tr("Stay on top") };
    compact_voice_call_view::apply_height_toggle_pill(
        div()
            .id("voice-popout-pin-btn")
            .role(Role::Button)
            .aria_label(label.clone())
            .tooltip({
                let tip = label.clone();
                move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
            })
            .debug_selector(|| "voice-popout-pin-btn".to_owned()),
        theme,
    )
    .absolute()
    .top(theme.rem(0.75))
    .right(theme.rem(0.75))
    .when(pinned, |d| d.border_color(theme.vc_corner_hover_border))
    .opacity(visible)
    .hover(|s| compact_voice_call_view::apply_height_toggle_pill_hover(s, theme))
    .on_click(cx.listener(|this, _, _, cx| this.toggle_call_popout_on_top(cx)))
    .flx("voice.popout-titlebar.always-on-top-button")
    .child(Icon::new(AppIcon::PushPin).with_size(theme.rem(1.125)).text_color(theme.vc_control_fg))
    .into_any_element()
}

/// `PoppedOutOverlay.tsx` for the call: covers the original call view while its pop-out window is open.
#[inline(never)]
fn render_popped_out_overlay(theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let back_label = l10n::tr("Pop back in");
    popped_out_overlay::apply_overlay_call(
        popped_out_overlay::apply_overlay(
            div()
                .id("voice-popped-out-overlay")
                .debug_selector(|| "voice-popped-out-overlay".to_owned()),
            theme,
        ),
        theme,
    )
    .flx("voice.popped-out-overlay.overlay")
    .child(
        popped_out_overlay::apply_content(div(), theme)
            .flx("voice.popped-out-overlay.content")
            .child(
                popped_out_overlay::apply_icon(div(), theme)
                    .child(Icon::new(AppIcon::ArrowSquareOut).with_size(theme.scaled_px(32.)).text_color(theme.vc_control_fg)),
            )
            .child(
                popped_out_overlay::apply_message(div(), theme)
                    .flx("voice.popped-out-overlay.message")
                    .child(l10n::tr("Call is popped out")),
            )
            .child(
                popped_out_overlay::apply_actions(div(), theme)
                    .flx("voice.popped-out-overlay.actions")
                    .child(
                        div()
                            .id("voice-popped-out-close")
                            .role(Role::Button)
                            .aria_label(back_label.clone())
                            .debug_selector(|| "voice-popped-out-close".to_owned())
                            .px_4()
                            .h(theme.rem(2.25))
                            .rounded(theme.rem(0.5))
                            .bg(gpui_kit::white())
                            .text_color(gpui_kit::black())
                            .text_size(theme.rem(0.875))
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(|this, _, _, cx| this.close_call_popout(cx)))
                            .flx("voice.popped-out-overlay.button.pop-back-in")
                            .child(back_label),
                    )
                    .child(
                        div()
                            .id("voice-popped-out-focus")
                            .role(Role::Button)
                            .debug_selector(|| "voice-popped-out-focus".to_owned())
                            .px_4()
                            .h(theme.rem(2.25))
                            .rounded(theme.rem(0.5))
                            .border_1()
                            .border_color(theme.vc_separator_bg)
                            .bg(theme.vc_surface_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.border_color(theme.vc_corner_hover_border))
                            .text_size(theme.rem(0.875))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.vc_control_fg)
                            .on_click(cx.listener(|this, _, _, cx| this.focus_call_popout(cx)))
                            .flx("voice.popped-out-overlay.button.focus-window")
                            .child(l10n::tr("Focus window")),
                    ),
            ),
    )
    .into_any_element()
}

/// `PoppedOutOverlay.tsx` for a single participant/stream tile.
#[inline(never)]
fn render_tile_popped_out_overlay(
    key: crate::ui::call_popout::TilePopoutKey,
    compact: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let back_label = l10n::tr("Pop back in");
    let uid = key.user_id.0;
    let content = popped_out_overlay::apply_content(div(), theme)
        .when(compact, |d| {
            d.gap(theme.scaled_px(popped_out_overlay::OVERLAY_COMPACT_CONTENT_GAP))
                .p(theme.scaled_px(popped_out_overlay::OVERLAY_COMPACT_CONTENT_PADDING))
        })
        .flx("voice.popped-out-overlay.content")
        .child(
            popped_out_overlay::apply_icon(div(), theme).child(
                Icon::new(AppIcon::ArrowSquareOut)
                    .with_size(theme.scaled_px(if compact { 18. } else { 22. }))
                    .text_color(theme.vc_control_fg),
            ),
        )
        .child(
            popped_out_overlay::apply_message(div(), theme)
                .when(compact, |d| {
                    d.text_size(theme.scaled_px(popped_out_overlay::OVERLAY_COMPACT_MESSAGE_FONT_SIZE))
                })
                .flx("voice.popped-out-overlay.message")
                .child(l10n::tr("Popped out")),
        )
        .child(
            popped_out_overlay::apply_actions(div(), theme)
                .flx("voice.popped-out-overlay.actions")
                .child(
                    div()
                        .id(("voice-tile-popped-out-close", uid))
                        .role(Role::Button)
                        .aria_label(back_label.clone())
                        .debug_selector(move || format!("voice-tile-popped-out-close-{uid}"))
                        .px(theme.scaled_px(if compact { 8. } else { 12. }))
                        .h(theme.scaled_px(if compact { 24. } else { 28. }))
                        .rounded(theme.rem(0.5))
                        .bg(gpui_kit::white())
                        .text_color(gpui_kit::black())
                        .text_size(theme.scaled_px(if compact { 11. } else { 12. }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_tile_popout(key, cx);
                        }))
                        .flx("voice.popped-out-overlay.button.pop-back-in")
                        .child(back_label),
                )
                .child(
                    div()
                        .id(("voice-tile-popped-out-focus", uid))
                        .role(Role::Button)
                        .debug_selector(move || format!("voice-tile-popped-out-focus-{uid}"))
                        .px(theme.scaled_px(if compact { 8. } else { 12. }))
                        .h(theme.scaled_px(if compact { 24. } else { 28. }))
                        .rounded(theme.rem(0.5))
                        .border_1()
                        .border_color(theme.vc_separator_bg)
                        .bg(theme.vc_surface_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.border_color(theme.vc_corner_hover_border))
                        .text_size(theme.scaled_px(if compact { 11. } else { 12. }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.vc_control_fg)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.focus_tile_popout(key, cx);
                        }))
                        .flx("voice.popped-out-overlay.button.focus-window")
                        .child(l10n::tr("Focus window")),
                ),
        );

    popped_out_overlay::apply_overlay(
        div()
            .id(("voice-tile-popped-out-overlay", uid))
            .debug_selector(move || format!("voice-tile-popped-out-overlay-{uid}"))
            .on_click(|_, _, cx| cx.stop_propagation()),
        theme,
    )
    .flx("voice.popped-out-overlay.tile-root")
    .child(content)
    .into_any_element()
}

#[inline(never)]
fn wrap_main_tile_popout(
    viewer: AnyElement,
    popout_key: crate::ui::call_popout::TilePopoutKey,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .size_full()
        .flex()
        .flex_col()
        .child(viewer)
        .child(render_tile_popped_out_overlay(popout_key, false, theme, cx))
        .into_any_element()
}

/// Renders the central Voice/Video Call Stage (`CompactVoiceCallView` / `VoiceCallView`).
pub fn render(
    view: &ClientView,
    theme: &Theme,
    split_height: f32,
    viewport_height: f32,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    render_stage(view, theme, split_height, false, viewport_height, cx)
}

/// The same call view inside the pop-out window (`inPopout`): no header, split handle, fullscreen
/// or pop-out buttons.
pub fn render_popout(view: &ClientView, theme: &Theme, viewport_height: f32, cx: &mut Context<ClientView>) -> AnyElement {
    render_stage(view, theme, 0., true, viewport_height, cx)
}

#[inline(never)]
#[inline(never)]
fn render_stage(
    view: &ClientView,
    theme: &Theme,
    split_height: f32,
    in_popout: bool,
    viewport_height: f32,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let Some(channel_id) = view.voice.channel_id else {
        return div().into_any_element();
    };
    let channel_name = view.voice_channel_name(channel_id);
    let is_connected = view.voice.state == VoiceConnectionState::Connected;
    // `VoiceCallView.tsx` `useConnectionStateText`: the header badge only exists while connecting,
    // reconnecting or disconnected; a healthy connected call shows no status pill at all.
    let connection_status: Option<(SharedString, Hsla)> = match &view.voice.state {
        VoiceConnectionState::Disconnected => Some((l10n::tr("Disconnected").into(), theme.status_offline)),
        VoiceConnectionState::Connecting if view.voice.is_reconnecting() => {
            Some((l10n::tr("Reconnecting...").into(), theme.status_connecting))
        }
        VoiceConnectionState::Connecting => Some((l10n::tr("Connecting...").into(), theme.status_connecting)),
        VoiceConnectionState::Connected => None,
        VoiceConnectionState::Reconnecting => Some((l10n::tr("Reconnecting...").into(), theme.status_connecting)),
        VoiceConnectionState::Failed(reason) => Some((reason.to_string().into(), theme.danger)),
    };
    let channel_icon_color = connection_status
        .as_ref()
        .map(|(_, color)| *color)
        .unwrap_or(theme.vc_control_fg);

    let participants = build_participants(view, channel_id);
    let watched_track = view.voice.watched_video_track.clone();
    let watched_sid = watched_track.as_ref().map(|t| t.track_sid.as_str());
    // Focus layout (`VoiceCallLayout` pin): the user's own screen share, the watched stream, or the grid.
    let local_focus = view.voice_focus_local_screen && view.voice.self_stream;
    let main_track = watched_track.clone().filter(|_| !local_focus && !view.voice_stream_grid);
    let has_main = main_track.is_some() || local_focus;
    // Official `--voice-hud-opacity` with a 220ms `cubic-bezier(.2,0,0,1)` transition (`VoiceCallView.module.css`).
    let hud_opacity = view.voice_hud_opacity(cx);
    let fullscreen = view.voice_call_fullscreen && !in_popout;
    let has_renderable_media = watched_track.is_some()
        || view.stream_ended.is_some()
        || view.voice.self_video
        || participants.iter().any(|p| p.streaming || p.watch_track.is_some())
        || !view.voice.published_tracks.is_empty();

    // Any published remote video tracks not matched to a tile still get a quick Watch pill.
    let matched_sids: Vec<&str> = participants
        .iter()
        .filter_map(|p| p.watch_track.as_ref().map(|t| t.track_sid.as_str()))
        .collect();
    let extra_streams: Vec<TrackSubscriptionKey> = if is_connected {
        view.voice
            .published_tracks
            .iter()
            .filter(|t| {
                matches!(t.source, VoiceTrackSource::ScreenShare | VoiceTrackSource::Camera)
                    && !matched_sids.contains(&t.track_sid.as_str())
            })
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    let back_label = l10n::tr("Back to Chat");
    let stats_label = l10n::tr("Connection stats");
    let stats_open = view.voice_popout == Some(crate::client_view::VoicePopoutKind::StageDetails);
    let mut header_right = channel_header::apply_header_right_section(div(), theme).gap_2();
    if let Some((status_text, status_color)) = connection_status {
        header_right = header_right.child(
            voice_call_view::apply_connection_status_container(div(), theme)
                .border_color(status_color.opacity(0.18))
                .text_color(status_color)
                .flex_none()
                .flx("voice.voice-call-view.voice-call-view-inner.connection-status-container")
                .child(
                    voice_call_view::apply_connection_status_dot(div(), theme)
                        .bg(status_color)
                        .flx("voice.voice-call-view.voice-call-view-inner.connection-status-dot"),
                )
                .child(status_text),
        );
    }
    header_right = header_right.child(
        voice_call_view::apply_voice_header_icon_button(div(), theme)
            .id("voice-stage-stats-btn")
            .role(Role::Button)
            .aria_label(stats_label.clone())
            .aria_selected(stats_open)
            .tooltip({
                let tip = stats_label.clone();
                move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
            })
            .debug_selector(|| "voice-stage-stats-btn".to_owned())
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| voice_call_view::apply_voice_header_icon_button_hover(s, theme))
            .when(stats_open, |d| {
                voice_call_view::apply_voice_header_icon_button_aria_expanded_true(d, theme)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_voice_popout(crate::client_view::VoicePopoutKind::StageDetails, cx);
            }))
            .flx("voice.voice-call-view.voice-call-view-inner.channel-header-icon.stats-desktop")
            .child(Icon::new(AppIcon::ChartBar).with_size(theme.rem(1.125)).text_color(theme.vc_control_fg)),
    );
    let header = voice_call_view::apply_voice_header(
        channel_header::apply_header_container(div(), theme),
        theme,
    )
    .h(px(theme.sizes.header_height))
    .flex_none()
    .opacity(hud_opacity)
    .flx("voice.voice-call-view.voice-call-view-inner.voice-chrome")
    .child(
        channel_header::apply_header_left_section(div(), theme)
            .gap_2()
            .child(
                voice_call_view::apply_voice_header_back_button(
                    div()
                        .id("voice-stage-back-btn")
                        .role(Role::Button)
                        .aria_label(back_label.clone())
                        .tooltip({
                            let tip = back_label.clone();
                            move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .debug_selector(|| "voice-stage-back-btn".to_owned()),
                    theme,
                )
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| voice_call_view::apply_voice_header_back_button_hover(s, theme))
                .on_click(cx.listener(|this, _, _, cx| this.close_voice_stage(cx)))
                .flx("voice.voice-call-view.voice-call-view-inner.button.back-click--2")
                .child(Icon::new(AppIcon::ArrowLeftBold).with_size(theme.rem(1.125)).text_color(theme.vc_control_fg)),
            )
            .child(
                channel_header::apply_left_content_container(div(), theme).child(
                    channel_header::apply_channel_info_container(div(), theme)
                        .child(Icon::new(AppIcon::SpeakerHigh).small().text_color(channel_icon_color))
                        .child(
                            channel_header::apply_channel_name(div(), theme)
                                .text_color(gpui_kit::white())
                                .child(channel_name),
                        ),
                ),
            ),
    )
    .child(header_right);

    let is_split_view = !in_popout && !view.voice_stage_expanded && !fullscreen && view.selected_channel.is_some();
    let overlay_controls = !in_popout;
    let focus_has_participants = has_main && !participants.is_empty();
    let focus_participants_expanded = focus_has_participants && view.voice_focus_participants_expanded;
    let compact_tiles = has_main && !focus_participants_expanded;
    let member_row_shown =
        compact_tiles && focus_has_participants && view.voice_focus_members_visible && !is_split_view;
    let stage_height_est = if is_split_view {
        split_height
    } else if in_popout {
        viewport_height
    } else {
        (viewport_height - theme.sizes.titlebar_height - theme.sizes.header_height).max(160.0)
    };
    let stage_clearance = if overlay_controls { f32::from(theme.rem(4.5)) } else { 76.0 };
    let local_available_height = if member_row_shown {
        let row_h = view
            .voice_focus_members_height
            .unwrap_or(crate::client_view::resize::VOICE_FOCUS_MEMBERS_HEIGHT_DEFAULT);
        (stage_height_est - row_h - stage_clearance).max(120.0)
    } else if overlay_controls {
        stage_height_est
    } else {
        (stage_height_est - 76.0).max(120.0)
    };
    let mut tiles_grid = div()
        .id("voice-stage-grid")
        .debug_selector(|| "voice-stage-grid".to_owned())
        .flex()
        .flex_row()
        .when(compact_tiles, |d| d.flex_none().overflow_x_scroll().py_2().px_4().gap_2())
        .when(!compact_tiles, |d| d.w_full().flex_wrap().gap_4().p_4())
        .items_center()
        .justify_center();

    // A watched stream in the grid (or any additionally watched stream / auto-played remote camera)
    // plays inside its own tile.
    let grid_frame_for = |p: &StageParticipant| -> Option<Arc<RenderImage>> {
        let watch = p.watch_track.as_ref()?;
        if let Some((_, _, img)) = view.extra_video_frames.get(&watch.track_sid) {
            return Some(img.clone());
        }
        if !view.voice_stream_grid || local_focus {
            return None;
        }
        let sid = watched_sid?;
        (watch.track_sid == sid).then(|| view.watched_video_frame.as_ref().map(|(_, _, img)| img.clone())).flatten()
    };
    if has_renderable_media {
        let main_owner = main_track
            .as_ref()
            .and_then(|t| parse_participant_user_id(&t.participant_identity));
        if view.voice.self_stream && !local_focus {
            tiles_grid = tiles_grid.child(render_local_screen_tile(view, compact_tiles, theme, cx));
        }
        for p in &participants {
            // Focus layout carousel excludes the participant currently pinned in the main viewer.
            if main_owner == Some(p.user_id) {
                continue;
            }
            if !view.voice_show_non_video_participants && !p.streaming && p.watch_track.is_none() && !(p.is_self && view.voice.self_video) {
                continue;
            }
            tiles_grid = tiles_grid.child(render_participant_tile(
                view,
                p,
                compact_tiles,
                is_connected,
                hud_opacity,
                watched_sid,
                grid_frame_for(p),
                theme,
                cx,
            ));
        }
    } else {
        // Official `VoiceCallView.tsx` `.audioAvatarFallback` + `VoiceParticipantWrappedAvatarList` when audio-only.
        let mut avatar_list = voice_call_view::apply_audio_avatar_fallback_list(
            voice_participant_avatar_list::apply_wrap_container(
                div()
                    .id("voice-stage-avatar-list")
                    .debug_selector(|| "voice-stage-avatar-list".to_owned()),
                theme,
            ),
            theme,
        )
        .w_full()
        .flex_row()
        .flx("voice.voice-participant-avatar-list.voice-participant-wrapped-avatar-list.wrap-container");
        for p in &participants {
            let popout_key = view.tile_popout_for_user(p.user_id).map(|h| h.key);
            avatar_list = avatar_list.child(render_audio_avatar_slot(p, is_connected, popout_key, theme, cx));
        }
        tiles_grid = tiles_grid.child(
            voice_call_view::apply_audio_avatar_fallback(div(), theme)
                .flx("voice.voice-call-view.voice-call-view-inner.audio-avatar-fallback")
                .child(avatar_list),
        );
    }

    let speaking_entries: Vec<String> = view
        .voice
        .active_speakers
        .iter()
        .map(|uid| format!("{}:{}", uid.0, view.voice.audio_level_milli(*uid)))
        .collect();
    let speaking_summary = format!(
        "active={};speakers={}",
        view.voice.active_speakers.len(),
        speaking_entries.join(",")
    );

    let mut stage_body = compact_voice_call_view::apply_content_area(
        div()
            .id("voice-stage-body")
            .flx_text("voice.voice-stage.speaking-state", speaking_summary),
        theme,
    )
    .flex_1()
    .when(!compact_tiles, |d| d.overflow_y_scroll().gap_3())
    .when(!compact_tiles && !focus_participants_expanded, |d| d.justify_center())
    .when(compact_tiles, |d| d.overflow_hidden().justify_between().gap_2());

    if let Some(track) = &main_track {
        let label = video_viewer::participant_display_name(view, track);
        let pause_own_preview = !view.window_active
            && view.prefs.data.pause_own_screen_share_preview_on_unfocus
            && track.source == VoiceTrackSource::ScreenShare
            && view.user.as_ref().is_some_and(|u| {
                crate::backend::voice::parse_participant_user_id(&track.participant_identity) == Some(u.id)
            });
        let frame = if pause_own_preview { None } else { view.watched_video_frame.clone() };
        let main_tile_popout = crate::backend::voice::parse_participant_user_id(&track.participant_identity)
            .and_then(|uid| {
                let src = match track.source {
                    VoiceTrackSource::ScreenShare => crate::ui::call_popout::TilePopoutSource::ScreenShare,
                    VoiceTrackSource::Camera => crate::ui::call_popout::TilePopoutSource::Camera,
                    _ => return None,
                };
                view.tile_popout(crate::ui::call_popout::TilePopoutKey { user_id: uid, source: src })
            })
            .map(|h| h.key);
        let viewer = video_viewer::render_stage(
            view,
            track,
            label,
            frame,
            Some(view.watched_video_fps),
            view.voice_screen_share_pip_enabled,
            theme,
            cx,
        );
        if let Some(popout_key) = main_tile_popout {
            stage_body = stage_body.child(wrap_main_tile_popout(viewer.into_any_element(), popout_key, theme, cx));
        } else {
            stage_body = stage_body.child(viewer);
        }
    }

    if local_focus {
        let self_participant = participants.iter().find(|p| p.is_self);
        let self_name: SharedString = self_participant
            .map(|p| p.display_name.clone())
            .unwrap_or_else(|| l10n::tr("Your screen").into());
        let self_muted = self_participant.is_some_and(|p| p.muted);
        let self_deafened = self_participant.is_some_and(|p| p.deafened);
        stage_body = stage_body.child(video_viewer::render_local_stage(
            self_name,
            self_muted,
            self_deafened,
            view.local_screen_preview.as_ref().map(|(_, frame)| frame.clone()),
            local_available_height,
            hud_opacity,
            theme,
            cx,
        ));
    }

    if !extra_streams.is_empty() {
        stage_body = stage_body.child(render_extra_streams_bar(view, extra_streams, watched_sid, cx));
    }

    if member_row_shown {
        stage_body = stage_body.child(wrap_focus_members_row(
            view,
            tiles_grid.into_any_element(),
            overlay_controls,
            theme,
            cx,
        ));
    } else if !compact_tiles
        && (!focus_has_participants || focus_participants_expanded || view.voice_focus_members_visible)
    {
        stage_body = stage_body.child(tiles_grid);
    }

    let focus_toggles = (!is_split_view && focus_has_participants && !focus_participants_expanded)
        .then(|| render_focus_toggles(view, hud_opacity, theme, cx));

    let effective_muted = view.voice.effective_muted();
    let effective_deafened = view.voice.effective_deafened();
    let mute_locked = view.voice.mute_toggle_locked();
    let mute_label = if effective_muted { l10n::tr("Unmute") } else { l10n::tr("Mute") };
    let deaf_label = if effective_deafened { l10n::tr("Undeafen") } else { l10n::tr("Deafen") };
    let media_controls = voice_media_control_state(view, is_connected);

    // Official `VoiceControlBar.tsx` + `VoiceControlBar.module.css`:
    // black floating capsule (`apply_container`: `border-radius: 1.5rem`, `padding: 0.375rem`, `gap: 0.25rem`).
    let control_pill = voice_control_bar::apply_container(div(), theme)
        .flex()
        .flex_row()
        .flex_wrap()
        .flx("voice.voice-control-bar.voice-control-bar-inner.container")
        .child(split_control_group(
            "voice-stage-mute-btn",
            "voice-stage-input-settings-btn",
            "voice.voice-control-bar.voice-control-bar-inner.button-container",
            "voice.voice-control-bar.voice-control-bar-inner.button.undefined",
            "voice.voice-control-bar.voice-control-bar-inner.settings-button.input-settings-click",
            if effective_muted {
                AppIcon::MicrophoneSlash
            } else {
                AppIcon::Microphone
            },
            mute_label,
            l10n::tr("Input settings"),
            effective_muted,
            false,
            effective_muted,
            mute_locked,
            false,
            true,
            theme,
            cx.listener(|this, _, _, cx| this.toggle_voice_mute(cx)),
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.show_voice_context_menu(VoiceMenuKind::InputSettings, ev.position, cx);
            }),
            cx.listener(|this, ev: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.show_voice_context_menu(VoiceMenuKind::InputSettings, ev.position(), cx);
            }),
        ))
        .child(split_control_group(
            "voice-stage-deaf-btn",
            "voice-stage-output-settings-btn",
            "voice.voice-control-bar.voice-control-bar-inner.button-container.output-settings",
            "voice.voice-control-bar.voice-control-bar-inner.button.undefined--2",
            "voice.voice-control-bar.voice-control-bar-inner.settings-button.output-settings-click",
            if effective_deafened {
                AppIcon::SpeakerSlash
            } else {
                AppIcon::SpeakerHigh
            },
            deaf_label,
            l10n::tr("Output settings"),
            effective_deafened,
            false,
            effective_deafened,
            view.voice.server_deaf,
            false,
            true,
            theme,
            cx.listener(|this, _, _, cx| this.toggle_voice_deaf(cx)),
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.show_voice_context_menu(VoiceMenuKind::OutputSettings, ev.position, cx);
            }),
            cx.listener(|this, ev: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.show_voice_context_menu(VoiceMenuKind::OutputSettings, ev.position(), cx);
            }),
        ))
        .child(split_control_group(
            "voice-stage-camera-btn",
            "voice-stage-camera-settings-btn",
            "voice.voice-control-bar.voice-control-bar-inner.button-container--2",
            "voice.voice-control-bar.voice-control-bar-inner.button.undefined--3",
            "voice.voice-control-bar.voice-control-bar-inner.settings-button.camera-settings-click",
            if view.voice.self_video {
                AppIcon::VideoCameraFill
            } else {
                AppIcon::CameraSlash
            },
            media_controls.camera_label.clone(),
            l10n::tr("Camera settings"),
            false,
            view.voice.self_video,
            view.voice.self_video,
            media_controls.camera_disabled,
            false,
            false,
            theme,
            cx.listener(|this, _, window, cx| {
                if this.voice.self_video {
                    this.toggle_voice_camera(cx);
                } else {
                    this.open_camera_preview_modal(window, cx);
                }
            }),
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.show_voice_context_menu(VoiceMenuKind::Camera, ev.position, cx);
            }),
            cx.listener(|this, ev: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.show_voice_context_menu(VoiceMenuKind::Camera, ev.position(), cx);
            }),
        ))
        .child(split_control_group(
            "voice-stage-share-btn",
            "voice-stage-share-settings-btn",
            "voice.voice-control-bar.voice-control-bar-inner.button-container.screen-share-settings",
            "voice.voice-control-bar.voice-control-bar-inner.button.undefined--4",
            "voice.voice-control-bar.voice-control-bar-inner.settings-button.screen-share-settings-click",
            AppIcon::MonitorPlay,
            media_controls.screen_share_label.clone(),
            l10n::tr("Screen share settings"),
            false,
            view.voice.self_stream,
            view.voice.self_stream,
            media_controls.screen_share_disabled,
            media_controls.screen_share_disabled,
            false,
            theme,
            cx.listener(|this, _, _, cx| this.handle_screen_share_button(cx)),
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.show_voice_context_menu(VoiceMenuKind::ScreenShare, ev.position, cx);
            }),
            cx.listener(|this, ev: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.show_voice_context_menu(VoiceMenuKind::ScreenShare, ev.position(), cx);
            }),
        ))
        .child(single_control_button(
            "voice-stage-more-btn",
            "voice.voice-control-bar.voice-control-bar-inner.button.more-options-click",
            AppIcon::DotsThreeBold,
            l10n::tr("More options"),
            false,
            false,
            theme,
            cx.listener(|this, ev: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.show_voice_context_menu(VoiceMenuKind::MoreOptions, ev.position(), cx);
            }),
        ))
        .child(
            voice_control_bar::apply_button_separator(
                div()
                    .id("voice-stage-control-separator")
                    .debug_selector(|| "voice-stage-control-separator".to_owned()),
                theme,
            )
            .flx("voice.voice-control-bar.voice-control-bar-inner.button-separator"),
        )
        .child(single_control_button(
            "voice-stage-disconnect-btn",
            "voice.voice-control-bar.voice-control-bar-inner.button.disconnect",
            AppIcon::PhoneX,
            l10n::tr("Disconnect"),
            true,
            false,
            theme,
            cx.listener(|this, _, _, cx| this.leave_voice_channel(cx)),
        ))
        .when_some(main_track.filter(|track| track.source == VoiceTrackSource::ScreenShare), |d, track| {
            let label = l10n::tr("Stop watching stream");
            let tip = label.clone();
            d.child(
                voice_control_bar::apply_stop_watching_button(
                    div()
                        .id("voice-stage-stop-watching-btn")
                        .role(Role::Button)
                        .aria_label(label)
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .debug_selector(|| "voice-stage-stop-watching-btn".to_owned()),
                    theme,
                )
                // `VoiceControlBar.module.css` `.stopWatchingButton:hover` `--vc-danger-bg-hover`.
                .hover(|s| s.bg(theme.vc_danger_bg_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_watch_video_track(track.clone(), cx);
                }))
                .flx("voice.voice-control-bar.voice-control-bar-inner.stop-watching-button")
                .child(
                    Icon::new(AppIcon::EyeSlash)
                        .with_size(theme.scaled_px(voice_control_bar::ICON_WIDTH))
                        .text_color(theme.vc_danger),
                ),
            )
        });

    let control_popout = match view.voice_popout {
        Some(crate::client_view::VoicePopoutKind::Input) => {
            let active_dev = view
                .prefs
                .data
                .voice_input_device
                .clone()
                .unwrap_or_else(|| l10n::tr("System default"));
            let vol = view.prefs.data.voice_input_volume;
            Some(
                div()
                    .id("voice-control-popout")
                    .on_mouse_up_out(MouseButton::Left, cx.listener(ClientView::dismiss_voice_popout_outside))
                    .debug_selector(|| "voice-control-popout".to_owned())
                    .w(theme.scaled_px(320.))
                    .p_3()
                    .rounded(theme.rem(0.625))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background_secondary)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(div().text_xs().font_weight(FontWeight::BOLD).child(l10n::tr("Input Device")))
                            .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(active_dev)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(l10n::tr("Input Volume")))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("popout-in-vol-dec")
                                            .ghost()
                                            .xsmall()
                                            .label("-10%")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.apply_settings_effect(
                                                    crate::settings_model::SettingsEffect::VoiceInputVolumeChanged(
                                                        vol.saturating_sub(10),
                                                    ),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).child(format!("{vol}%")))
                                    .child(
                                        Button::new("popout-in-vol-inc")
                                            .ghost()
                                            .xsmall()
                                            .label("+10%")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.apply_settings_effect(
                                                    crate::settings_model::SettingsEffect::VoiceInputVolumeChanged(
                                                        (vol + 10).min(crate::prefs::MAX_VOICE_VOLUME),
                                                    ),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "voice-control-popout-settings".to_owned())
                            .child(
                                Button::new("voice-control-popout-settings")
                                    .ghost()
                                    .xsmall()
                                    .w_full()
                                    .label(l10n::tr("Voice & video settings"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_voice_settings(window, cx);
                                    })),
                            ),
                    ),
            )
        }
        Some(crate::client_view::VoicePopoutKind::Output) => {
            let active_dev = view
                .prefs
                .data
                .voice_output_device
                .clone()
                .unwrap_or_else(|| l10n::tr("System default"));
            let vol = view.prefs.data.voice_output_volume;
            Some(
                div()
                    .id("voice-control-popout")
                    .on_mouse_up_out(MouseButton::Left, cx.listener(ClientView::dismiss_voice_popout_outside))
                    .debug_selector(|| "voice-control-popout".to_owned())
                    .w(theme.scaled_px(320.))
                    .p_3()
                    .rounded(theme.rem(0.625))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background_secondary)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(div().text_xs().font_weight(FontWeight::BOLD).child(l10n::tr("Output Device")))
                            .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(active_dev)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(l10n::tr("Output Volume")))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("popout-out-vol-dec")
                                            .ghost()
                                            .xsmall()
                                            .label("-10%")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.apply_settings_effect(
                                                    crate::settings_model::SettingsEffect::VoiceOutputVolumeChanged(
                                                        vol.saturating_sub(10),
                                                    ),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).child(format!("{vol}%")))
                                    .child(
                                        Button::new("popout-out-vol-inc")
                                            .ghost()
                                            .xsmall()
                                            .label("+10%")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.apply_settings_effect(
                                                    crate::settings_model::SettingsEffect::VoiceOutputVolumeChanged(
                                                        (vol + 10).min(crate::prefs::MAX_VOICE_VOLUME),
                                                    ),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "voice-control-popout-settings".to_owned())
                            .child(
                                Button::new("voice-control-popout-settings")
                                    .ghost()
                                    .xsmall()
                                    .w_full()
                                    .label(l10n::tr("Voice & video settings"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_voice_settings(window, cx);
                                    })),
                            ),
                    ),
            )
        }
        Some(crate::client_view::VoicePopoutKind::Camera) => Some(render_camera_popout(view, theme, cx)),
        Some(crate::client_view::VoicePopoutKind::Stream) => {
            let audio_lbl = if view.voice.screen_share_audio {
                l10n::tr("System Audio: On")
            } else {
                l10n::tr("System Audio: Off")
            };
            let res_label = match view.prefs.data.video_resolution.as_str() {
                "source" => l10n::tr("Source"),
                other => other.to_owned(),
            };
            let fps_val = view.prefs.data.video_fps;
            let codec_label = view.prefs.data.video_codec.to_uppercase();
            let bitrate_label = if view.prefs.data.video_bitrate_kbps == 0 {
                l10n::tr("Auto bitrate")
            } else {
                format!("{} Mbps", view.prefs.data.video_bitrate_kbps / 1000)
            };
            let summary = format!("{res_label} · {fps_val}fps · {codec_label} · {bitrate_label}");
            let active_res = view.prefs.data.video_resolution.clone();
            Some(
                div()
                    .id("voice-control-popout")
                    .on_mouse_up_out(MouseButton::Left, cx.listener(ClientView::dismiss_voice_popout_outside))
                    .debug_selector(|| "voice-control-popout".to_owned())
                    .w(theme.scaled_px(340.))
                    .p_3()
                    .rounded(theme.rem(0.625))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background_secondary)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(div().text_xs().font_weight(FontWeight::BOLD).child(l10n::tr("Screen Share")))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(summary)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .children(["720p", "1080p", "1440p", "source"].into_iter().map(|res| {
                                let selected = active_res == res;
                                let res_owned = res.to_owned();
                                let lbl = if res == "source" { "Source" } else { res };
                                let mut btn = Button::new(SharedString::from(format!("popout-res-{res}")))
                                    .xsmall()
                                    .label(lbl);
                                btn = if selected { btn.primary() } else { btn.ghost() };
                                btn.on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_settings_effect(
                                        crate::settings_model::SettingsEffect::VideoResolutionChanged(
                                            res_owned.clone(),
                                        ),
                                        window,
                                        cx,
                                    );
                                }))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .children([15u8, 30u8, 60u8].into_iter().map(|fps| {
                                let selected = fps_val == fps;
                                let mut btn = Button::new(SharedString::from(format!("popout-fps-{fps}")))
                                    .xsmall()
                                    .label(format!("{fps} FPS"));
                                btn = if selected { btn.primary() } else { btn.ghost() };
                                btn.on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_settings_effect(
                                        crate::settings_model::SettingsEffect::VideoFpsChanged(fps),
                                        window,
                                        cx,
                                    );
                                }))
                            })),
                    )
                    .when(view.voice.self_stream, |d| {
                        d.child(
                            Button::new("popout-stream-audio-toggle")
                                .ghost()
                                .xsmall()
                                .w_full()
                                .label(audio_lbl)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_screen_share_audio(cx);
                                })),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "voice-control-popout-settings".to_owned())
                            .child(
                                Button::new("voice-control-popout-settings")
                                    .ghost()
                                    .xsmall()
                                    .w_full()
                                    .label(l10n::tr("Voice & video settings"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_voice_settings(window, cx);
                                    })),
                            ),
                    ),
            )
        }
        _ => None,
    };

    let controls = voice_call_view::apply_control_bar_container(
        div()
            .id("voice-stage-controls")
            .debug_selector(|| "voice-stage-controls".to_owned()),
        theme,
    )
    .flex_none()
    .pb(theme.rem(0.75))
    .when(overlay_controls, |d| d.absolute().left_0().right_0().bottom_0())
    .when(!overlay_controls, |d| d.bg(gpui_kit::black()))
    .opacity(hud_opacity)
    .flex_col()
    .items_center()
    .gap_2()
    .flx("voice.voice-call-view.voice-call-view-inner.control-bar-container")
    .children(control_popout)
    .child(
        compact_voice_call_view::apply_control_bar_inner(div(), theme)
            .flx("voice.compact-voice-call-view.compact-voice-call-view-inner.control-bar-inner")
            .child(control_pill),
    );

    let chat_hidden = view.voice_stage_expanded;
    let chat_toggle_label = if chat_hidden { l10n::tr("Show chat") } else { l10n::tr("Hide chat") };
    let pill_opacity = if matches!(
        view.active_resize,
        Some(crate::client_view::ActiveResize::VoiceCallHeight { .. })
    ) {
        1.0
    } else if view.voice_resize_hovered {
        0.92
    } else {
        0.35
    };

    let corner_visible = hud_opacity;
    let corner_controls = (!in_popout).then(|| render_corner_controls(is_split_view, fullscreen, corner_visible, theme, cx));
    let pin_button = in_popout.then(|| {
        render_pin_button(view.call_popout.as_ref().is_some_and(|p| p.always_on_top), corner_visible, theme, cx)
    });
    let popped_out_overlay = (!in_popout && view.call_popout.is_some()).then(|| render_popped_out_overlay(theme, cx));
    let chat_toggle = (!in_popout && !fullscreen).then(|| {
        compact_voice_call_view::apply_height_toggle_button_wrap(div(), theme)
            .left(theme.rem(0.75))
            .bottom(theme.rem(0.75))
            .opacity(corner_visible)
            .child(
                compact_voice_call_view::apply_height_toggle_button_shell(div(), theme).child(
                    compact_voice_call_view::apply_height_toggle_pill(
                        div()
                            .id("voice-stage-expand-btn")
                            .role(Role::Button)
                            .aria_label(chat_toggle_label.clone())
                            .aria_expanded(!chat_hidden)
                            .tooltip({
                                let tip = chat_toggle_label.clone();
                                move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                            })
                            .debug_selector(|| "voice-stage-expand-btn".to_owned()),
                        theme,
                    )
                    .hover(|s| compact_voice_call_view::apply_height_toggle_pill_hover(s, theme))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_voice_stage_expanded(cx)))
                    .flx("voice.compact-voice-call-view.compact-call-height-toggle-button.height-toggle-pill")
                    .child(
                        Icon::new(AppIcon::ChatTeardropFill)
                            .with_size(theme.rem(1.3))
                            .text_color(theme.vc_control_fg),
                    ),
                ),
            )
    });
    let stage_details = (!in_popout
        && view.voice_popout == Some(crate::client_view::VoicePopoutKind::StageDetails))
    .then(|| {
        let available = if is_split_view {
            (split_height - 16.0).max(120.0)
        } else {
            (viewport_height - theme.sizes.header_height - 16.0).max(120.0)
        };
        deferred(
            div()
                .absolute()
                .top(px(theme.sizes.header_height + 8.))
                .right(theme.rem(1.0))
                .flx("voice.voice-call-view.voice-call-view-inner.voice-details-popout")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(super::voice_modals::render_voice_details_popout(view, available, theme, cx)),
        )
        .with_priority(5)
    });

    let stage_root = if is_split_view {
        compact_voice_call_view::apply_container(div(), theme)
            .bg(gpui_kit::black())
            .w_full()
            .h(px(split_height))
            .flex_none()
    } else {
        voice_call_view::apply_voice_root(voice_call_view::apply_root(div(), theme), theme)
            .flex()
            .flex_col()
            .flex_1()
            .mr(px(-1.))
            .min_w_0()
    };

    let stage = stage_root
        .id(if in_popout { "voice-popout-stage" } else { "voice-stage" })
        .when(!in_popout, |d| {
            d.track_focus(&view.voice_tile_focus).on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if this.voice_tile_target.is_some() && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.activate_stage_tile(cx);
                }
            }))
        })
        .on_mouse_move(cx.listener(|this, _, _, cx| this.note_voice_pointer_activity(cx)))
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.note_voice_pointer_activity(cx)))
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            if *hovered {
                this.note_voice_pointer_activity(cx);
            }
        }))
        .role(Role::Region)
        .aria_label(l10n::tr("Voice call stage"))
        .debug_selector(|| "voice-stage".to_owned())
        .flx("voice.compact-voice-call-view.compact-voice-call-view-inner.section.voice-root-pointer-activity")
        .when(!is_split_view && !in_popout, |d| d.child(header))
        .child(stage_body)
        .child(controls)
        .children(chat_toggle)
        .children(corner_controls)
        .children(pin_button)
        .children(focus_toggles)
        .children(popped_out_overlay)
        .children(stage_details)
        .when(is_split_view, |d| {
            d.child(
                compact_voice_call_view::apply_resize_handle(
                    div()
                        .id("voice-split-resize-handle")
                        .debug_selector(|| "voice-split-resize-handle".to_owned())
                        .aria_label(l10n::tr("Resize call view")),
                    theme,
                )
                .cursor_ns_resize()
                .track_focus(&view.voice_resize_focus)
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.set_voice_resize_hover(*hovered, cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.begin_voice_height_resize(ev, window, cx);
                    }),
                )
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    this.handle_voice_resize_key(ev, window, cx);
                }))
                .flx("voice.compact-voice-call-view.compact-voice-call-view-inner.resize-handle.resize-key-down")
                .child(
                    div()
                        .w(theme.rem(2.25))
                        .h(theme.rem(0.25))
                        .rounded_full()
                        .bg(theme.muted_foreground)
                        .opacity(pill_opacity)
                        .flx("voice.compact-voice-call-view.compact-voice-call-view-inner.resize-pill"),
                ),
            )
        });

    if is_split_view {
        div()
            .w_full()
            .mr(px(-1.))
            .flex_none()
            .border_b_1()
            .border_color(theme.border)
            .child(stage)
            .into_any_element()
    } else {
        stage.into_any_element()
    }
}
