//! Per-tile voice/video pop-out window (`VoiceTilePopoutContent.tsx`, `PopoutTitlebar.tsx`).
//!
//! Opens an 854x480 OS window (minimum 360x240) showing a single participant's screen share,
//! camera, or user avatar tile. Like `CallPopout`, this root observes the single `ClientView`
//! rather than creating a second view.

use std::sync::Arc;

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, ImageSource, IntoElement, ObjectFit, Render,
    RenderImage, Role, Subscription, Window, div, img, prelude::*, px,
};

use crate::backend::voice::{VoiceTrackSource, parse_participant_user_id};
use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::avatar::{AvatarSpec, render_avatar};
use crate::ui::call_popout::{TilePopoutKey, TilePopoutSource};
use crate::ui::l10n;

/// Root view of a per-tile pop-out window.
pub(crate) struct StreamPopout {
    client: Entity<ClientView>,
    key: TilePopoutKey,
    _observe: Subscription,
}

impl StreamPopout {
    pub(crate) fn new(client: Entity<ClientView>, key: TilePopoutKey, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&client, |_, _, cx| cx.notify());
        Self { client, key, _observe: observe }
    }
}

impl Render for StreamPopout {
    #[inline(never)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let key = self.key;
        let content = self.client.update(cx, |view, vcx| {
            view.sync_watched_video_frame();
            render_tile_popout(view, key, &theme, vcx)
        });
        div().size_full().flex().flex_col().bg(theme.vc_surface_bg).child(content)
    }
}

fn remote_frame_for_source(
    view: &ClientView,
    user_id: fluxer_client_core::state::Snowflake,
    source: VoiceTrackSource,
) -> Option<Arc<RenderImage>> {
    let track = view.voice.published_tracks.iter().find(|t| {
        t.source == source && parse_participant_user_id(&t.participant_identity) == Some(user_id)
    })?;
    if view
        .voice
        .watched_video_track
        .as_ref()
        .is_some_and(|w| w.track_sid == track.track_sid)
        && let Some((_, _, frame)) = view.watched_video_frame.as_ref()
    {
        return Some(frame.clone());
    }
    view.extra_video_frames
        .get(&track.track_sid)
        .map(|(_, _, frame)| frame.clone())
}

#[inline(never)]
fn render_tile_popout(
    view: &ClientView,
    key: TilePopoutKey,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let uid = key.user_id;
    let is_self = view.user.as_ref().is_some_and(|u| u.id == uid);
    let display_name = view.voice_member_name(view.voice.guild_id, uid);
    let avatar_url = view.voice_member_avatar_url(view.voice.guild_id, uid);
    let pinned = view
        .tile_popout(key)
        .is_some_and(|handle| handle.always_on_top);
    let speaking = view.voice.active_speakers.contains(&uid);

    let (frame, object_fit) = match key.source {
        TilePopoutSource::ScreenShare => {
            let f = if is_self {
                view.local_screen_preview.as_ref().map(|(_, img)| img.clone())
            } else {
                remote_frame_for_source(view, uid, VoiceTrackSource::ScreenShare)
            };
            (f, ObjectFit::Contain)
        }
        TilePopoutSource::Camera => {
            let f = if is_self {
                view.local_camera_preview.as_ref().map(|(_, img)| img.clone())
            } else {
                remote_frame_for_source(view, uid, VoiceTrackSource::Camera)
            };
            (f, ObjectFit::Cover)
        }
        TilePopoutSource::User => {
            // Official `VoiceTilePopoutContent.tsx`: render live camera if available, else 128px avatar.
            let f = if is_self && view.voice.self_video && !view.voice_hide_my_camera {
                view.local_camera_preview.as_ref().map(|(_, img)| img.clone())
            } else if !is_self && !view.voice_locally_disabled_videos.contains(&uid) {
                remote_frame_for_source(view, uid, VoiceTrackSource::Camera)
            } else {
                None
            };
            (f, ObjectFit::Cover)
        }
    };

    let pin_label = if pinned {
        l10n::tr("Remove from top")
    } else {
        l10n::tr("Stay on top")
    };
    let back_label = l10n::tr("Pop back in");

    let header = div()
        .id(("tile-popout-header", uid.0))
        .flex_none()
        .h(px(40.))
        .px_3()
        .border_b_1()
        .border_color(theme.vc_separator_bg)
        .bg(theme.vc_surface_bg)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .flx("voice.popout-titlebar.root")
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.vc_control_fg)
                .flx("voice.popout-titlebar.title")
                .child(display_name.clone()),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .id(("tile-popout-pin", uid.0))
                        .role(Role::Button)
                        .aria_label(pin_label.clone())
                        .tooltip({
                            let tip = pin_label.clone();
                            move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .debug_selector(|| "tile-popout-pin-btn".to_owned())
                        .size(px(28.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if pinned {
                            theme.vc_corner_hover_border
                        } else {
                            theme.vc_separator_bg
                        })
                        .bg(theme.vc_surface_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.border_color(theme.vc_corner_hover_border))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_tile_popout_on_top(key, cx);
                        }))
                        .flx("voice.popout-titlebar.always-on-top-button")
                        .child(
                            Icon::new(AppIcon::PushPin)
                                .with_size(px(15.))
                                .text_color(theme.vc_control_fg),
                        ),
                )
                .child(
                    div()
                        .id(("tile-popout-close", uid.0))
                        .role(Role::Button)
                        .aria_label(back_label.clone())
                        .tooltip({
                            let tip = back_label.clone();
                            move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .debug_selector(|| "tile-popout-close-btn".to_owned())
                        .size(px(28.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.vc_separator_bg)
                        .bg(theme.vc_surface_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.border_color(theme.vc_corner_hover_border))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_tile_popout(key, cx);
                        }))
                        .flx("voice.popout-titlebar.restore-button")
                        .child(
                            Icon::new(AppIcon::X)
                                .with_size(px(15.))
                                .text_color(theme.vc_control_fg),
                        ),
                ),
        );

    let body = if let Some(frame) = frame {
        div()
            .flex_1()
            .min_h_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.vc_surface_bg)
            .flx("voice.voice-tile-popout-content.media")
            .child(img(ImageSource::Render(frame)).object_fit(object_fit).size_full())
    } else {
        let avatar_ring = if speaking {
            theme.status_online
        } else {
            theme.vc_separator_bg
        };
        div()
            .flex_1()
            .min_h_0()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(theme.vc_surface_bg)
            .flx("voice.voice-tile-popout-content.avatar-fallback")
            .child(
                div()
                    .p(px(3.))
                    .rounded_full()
                    .border_2()
                    .border_color(avatar_ring)
                    .child(render_avatar(
                        AvatarSpec {
                            user_id: uid,
                            avatar_url,
                            display_name: display_name.clone(),
                            size: 128.,
                            status: None,
                            status_border_bg: None,
                        },
                        theme,
                    )),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.vc_control_fg)
                    .child(display_name),
            )
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.vc_surface_bg)
        .flx("voice.voice-tile-popout-content.root")
        .child(header)
        .child(body)
        .into_any_element()
}
