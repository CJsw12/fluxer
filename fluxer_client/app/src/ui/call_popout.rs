//! Voice call & per-tile pop-out windows (`voice/state/PopoutWindowManager.ts`, `voice/components/popout/*`).
//!
//! - "Pop out call" opens a 960x600 OS window (minimum 360x240) showing the call stage.
//! - "Pop out stream" / "Pop out video" / "Pop out user" opens an 854x480 OS window (minimum 360x240)
//!   showing a single participant tile (`ui/stream_popout.rs`).
//!
//! Every pop-out root observes the single `ClientView` (no second `ClientView` or split event receiver),
//! supports "Stay on top" via Win32 `HWND_TOPMOST`, and obeys the `VOICE_POPOUTS_MAX = 8` cap.
//! Connection-bound pop-outs (call, camera, screen share) close on disconnect; user-tile pop-outs
//! stay open (`PopoutWindowManager.ts` `closeConnectionBoundPopouts`).

use fluxer_client_core::state::Snowflake;
use gpui_kit::{
    AnyWindowHandle, Bounds, Context, Entity, IntoElement, Render, SharedString, Subscription, Window, div,
    prelude::*, px, size,
};

use crate::backend::voice::{VoiceConnectionState, VoiceTrackSource, parse_participant_user_id};
use crate::client_view::ClientView;
use crate::theme::{self, Theme};
use crate::ui::stream_popout::StreamPopout;
use crate::ui::voice_stage;

/// Default call pop-out size (`PopoutWindowManager.ts` `CALL_POPOUT_WIDTH/HEIGHT`).
pub(crate) const CALL_POPOUT_SIZE: (f32, f32) = (960., 600.);
/// Default per-tile pop-out size (`PopoutWindowManager.ts` `VOICE_TILE_POPOUT_DEFAULT_WIDTH/HEIGHT`).
pub(crate) const TILE_POPOUT_SIZE: (f32, f32) = (854., 480.);
/// Minimum pop-out size (`Window.ts` `POPOUT_MIN_WIDTH/HEIGHT`).
pub(crate) const POPOUT_MIN_SIZE: (f32, f32) = (360., 240.);
/// Maximum simultaneous pop-out windows (`PopoutWindowManager.ts` `VOICE_POPOUTS_MAX`).
pub(crate) const VOICE_POPOUTS_MAX: usize = 8;

/// Which media source a per-tile pop-out displays (`PopoutWindowManager.ts` `source`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TilePopoutSource {
    User,
    Camera,
    ScreenShare,
}

/// Unique key identifying a per-tile pop-out (`getVoiceTilePopoutKey`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TilePopoutKey {
    pub(crate) user_id: Snowflake,
    pub(crate) source: TilePopoutSource,
}

/// An open per-tile pop-out window, kept on `ClientView`.
pub(crate) struct TilePopoutHandle {
    /// `None` while the window is still being opened.
    pub(crate) window: Option<AnyWindowHandle>,
    pub(crate) key: TilePopoutKey,
    pub(crate) channel_id: Snowflake,
    pub(crate) always_on_top: bool,
}

/// The open call pop-out, kept on `ClientView`.
pub(crate) struct CallPopoutHandle {
    /// `None` while the window is still being opened.
    pub(crate) window: Option<AnyWindowHandle>,
    pub(crate) channel_id: Snowflake,
    /// "Stay on top" pin (`PopoutTitlebar.tsx`); in memory only, like the official `alwaysOnTopKeys`.
    pub(crate) always_on_top: bool,
}

/// Root view of the pop-out window; it only renders the shared call stage.
pub(crate) struct CallPopout {
    client: Entity<ClientView>,
    _observe: Subscription,
}

impl CallPopout {
    fn new(client: Entity<ClientView>, cx: &mut Context<Self>) -> Self {
        // Redraw whenever the shared view changes (voice snapshot, new video frame, HUD fade).
        let observe = cx.observe(&client, |_, _, cx| cx.notify());
        Self { client, _observe: observe }
    }
}

impl Render for CallPopout {
    #[inline(never)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let viewport_height = f32::from(window.viewport_size().height);
        let stage = self.client.update(cx, |view, vcx| {
            // The main window pulls new frames while it renders; keep them flowing when it is minimized.
            view.sync_watched_video_frame();
            voice_stage::render_popout(view, &theme, viewport_height, vcx)
        });
        div().size_full().flex().flex_col().bg(theme.vc_surface_bg).child(stage)
    }
}

/// Stay-on-top toggle of a pop-out window (`popout:set-always-on-top`).
#[cfg(windows)]
fn set_topmost(window: &Window, on: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: `hwnd` is the live native window of this GPUI window, used on its own thread.
    let _ = unsafe { SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

#[cfg(not(windows))]
fn set_topmost(_window: &Window, _on: bool) {}

/// Whether the main window should show the call view's pop-out transitions at all: pop-outs only
/// make sense while connected to a call channel.
fn call_channel(view: &ClientView) -> Option<Snowflake> {
    view.voice.channel_id.filter(|_| view.voice.state != VoiceConnectionState::Disconnected)
}

impl ClientView {
    /// "Pop out call": opens the pop-out window, or focuses it when it already exists.
    #[inline(never)]
    pub(crate) fn open_call_popout(&mut self, cx: &mut Context<Self>) {
        let Some(channel_id) = call_channel(self) else {
            return;
        };
        if let Some(existing) = &self.call_popout {
            if existing.channel_id == channel_id {
                self.focus_call_popout(cx);
                return;
            }
            self.close_call_popout(cx);
        }
        if self.total_popout_count() >= VOICE_POPOUTS_MAX {
            return;
        }
        let title = SharedString::from(self.voice_channel_name(channel_id));
        let client = cx.entity();
        // The window draws once while it opens and the popout view updates `ClientView`, which is
        // leased by this click handler: open it from a deferred effect instead.
        self.call_popout = Some(CallPopoutHandle { window: None, channel_id, always_on_top: false });
        cx.notify();
        cx.defer(move |cx| {
            let still_wanted = client.read(cx).call_popout.as_ref().is_some_and(|p| p.window.is_none());
            if !still_wanted {
                return;
            }
            let bounds = Bounds::centered(None, size(px(CALL_POPOUT_SIZE.0), px(CALL_POPOUT_SIZE.1)), cx);
            let mut options = gpui_kit::WindowOptions {
                window_bounds: Some(gpui_kit::WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(POPOUT_MIN_SIZE.0), px(POPOUT_MIN_SIZE.1))),
                ..Default::default()
            };
            if let Some(titlebar) = options.titlebar.as_mut() {
                titlebar.title = Some(title);
            }
            let kind = theme::kind(cx);
            let root_client = client.clone();
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                theme::apply(kind, window, cx);
                let close_client = root_client.clone();
                window.on_window_should_close(cx, move |_, cx| {
                    close_client.update(cx, |view, cx| view.call_popout_closed(cx));
                    true
                });
                cx.new(|cx| CallPopout::new(root_client, cx))
            });
            client.update(cx, |view, cx| match opened {
                Ok((handle, _)) => {
                    if let Some(popout) = view.call_popout.as_mut() {
                        popout.window = Some(handle.into());
                    }
                    cx.notify();
                }
                Err(err) => {
                    tracing::warn!("could not open the call pop-out window: {err:#}");
                    view.call_popout = None;
                    cx.notify();
                }
            });
        });
    }

    /// "Focus window" on the overlay: brings the pop-out window forward.
    pub(crate) fn focus_call_popout(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.call_popout.as_ref().and_then(|p| p.window) {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        }
    }

    /// Pin button of the pop-out window: toggles "always on top".
    pub(crate) fn toggle_call_popout_on_top(&mut self, cx: &mut Context<Self>) {
        let Some(popout) = self.call_popout.as_mut() else { return };
        let Some(window) = popout.window else { return };
        let on = !popout.always_on_top;
        popout.always_on_top = on;
        let _ = window.update(cx, |_, window, _| set_topmost(window, on));
        cx.notify();
    }

    /// "Pop back in", disconnect and sidebar stream watching: closes the pop-out window.
    pub(crate) fn close_call_popout(&mut self, cx: &mut Context<Self>) {
        if let Some(popout) = self.call_popout.take() {
            if let Some(window) = popout.window {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            cx.notify();
        }
    }

    /// The pop-out window was closed from its own title bar.
    pub(crate) fn call_popout_closed(&mut self, cx: &mut Context<Self>) {
        if self.call_popout.take().is_some() {
            cx.notify();
        }
    }

    /// Connection-bound pop-outs close once the call ends or moves to another channel,
    /// and media tile pop-outs close when their target track stops being live.
    pub(crate) fn sync_call_popout(&mut self, cx: &mut Context<Self>) {
        let channel = call_channel(self);
        if self.call_popout.as_ref().is_some_and(|p| Some(p.channel_id) != channel) {
            self.close_call_popout(cx);
        }
        let to_close: Vec<TilePopoutKey> = self
            .tile_popouts
            .iter()
            .filter(|p| {
                if p.key.source == TilePopoutSource::User {
                    // Official `PopoutWindowManager.ts`: user-tile pop-outs stay open on disconnect.
                    return false;
                }
                if Some(p.channel_id) != channel {
                    return true;
                }
                !self.tile_popout_source_is_live(p.key)
            })
            .map(|p| p.key)
            .collect();
        for key in to_close {
            self.close_tile_popout(key, cx);
        }
    }

    pub(crate) fn total_popout_count(&self) -> usize {
        usize::from(self.call_popout.is_some()) + self.tile_popouts.len()
    }

    pub(crate) fn tile_popout(&self, key: TilePopoutKey) -> Option<&TilePopoutHandle> {
        self.tile_popouts.iter().find(|p| p.key == key)
    }

    pub(crate) fn tile_popout_for_user(&self, user_id: Snowflake) -> Option<&TilePopoutHandle> {
        // Prefer screen share, then camera, then user tile when a participant has multiple pop-outs.
        self.tile_popouts
            .iter()
            .find(|p| p.key.user_id == user_id && p.key.source == TilePopoutSource::ScreenShare)
            .or_else(|| {
                self.tile_popouts
                    .iter()
                    .find(|p| p.key.user_id == user_id && p.key.source == TilePopoutSource::Camera)
            })
            .or_else(|| self.tile_popouts.iter().find(|p| p.key.user_id == user_id))
    }

    fn tile_popout_source_is_live(&self, key: TilePopoutKey) -> bool {
        let is_self = self.user.as_ref().is_some_and(|u| u.id == key.user_id);
        match key.source {
            TilePopoutSource::User => true,
            TilePopoutSource::Camera => {
                if is_self {
                    self.voice.self_video
                } else {
                    self.voice.published_tracks.iter().any(|t| {
                        t.source == VoiceTrackSource::Camera
                            && parse_participant_user_id(&t.participant_identity) == Some(key.user_id)
                    })
                }
            }
            TilePopoutSource::ScreenShare => {
                if is_self {
                    self.voice.self_stream
                } else {
                    self.voice.published_tracks.iter().any(|t| {
                        t.source == VoiceTrackSource::ScreenShare
                            && parse_participant_user_id(&t.participant_identity) == Some(key.user_id)
                    }) || self
                        .voice
                        .channel_members
                        .values()
                        .any(|m| m.user_id == key.user_id && m.self_stream)
                }
            }
        }
    }

    /// "Pop out stream" / "Pop out video" / "Pop out user": opens an 854x480 window for one tile,
    /// or focuses it if already open.
    #[inline(never)]
    pub(crate) fn open_tile_popout(
        &mut self,
        user_id: Snowflake,
        source: TilePopoutSource,
        cx: &mut Context<Self>,
    ) {
        let Some(channel_id) = call_channel(self) else {
            return;
        };
        let key = TilePopoutKey { user_id, source };
        if self.tile_popout(key).is_some() {
            self.focus_tile_popout(key, cx);
            return;
        }
        if self.total_popout_count() >= VOICE_POPOUTS_MAX {
            return;
        }
        // If popping out a remote screen share or camera, ensure its track is subscribed so frames arrive.
        let is_self = self.user.as_ref().is_some_and(|u| u.id == user_id);
        if !is_self {
            let wanted_track_source = match source {
                TilePopoutSource::ScreenShare => Some(VoiceTrackSource::ScreenShare),
                TilePopoutSource::Camera => Some(VoiceTrackSource::Camera),
                TilePopoutSource::User => None,
            };
            if let Some(track_source) = wanted_track_source
                && let Some(track) = self
                    .voice
                    .published_tracks
                    .iter()
                    .find(|t| {
                        t.source == track_source
                            && parse_participant_user_id(&t.participant_identity) == Some(user_id)
                    })
                    .cloned()
            {
                let already_watched = self.voice.watched_video_track.as_ref() == Some(&track)
                    || self.voice.watched_video_tracks.iter().any(|w| w.track_sid == track.track_sid);
                if !already_watched {
                    self.add_watch_video_track(track, cx);
                }
            }
        }

        let title = self.voice_member_name(self.voice.guild_id, user_id);
        let client = cx.entity();
        self.tile_popouts.push(TilePopoutHandle {
            window: None,
            key,
            channel_id,
            always_on_top: false,
        });
        cx.notify();
        cx.defer(move |cx| {
            let still_wanted = client
                .read(cx)
                .tile_popouts
                .iter()
                .any(|p| p.key == key && p.window.is_none());
            if !still_wanted {
                return;
            }
            let bounds = Bounds::centered(None, size(px(TILE_POPOUT_SIZE.0), px(TILE_POPOUT_SIZE.1)), cx);
            let mut options = gpui_kit::WindowOptions {
                window_bounds: Some(gpui_kit::WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(POPOUT_MIN_SIZE.0), px(POPOUT_MIN_SIZE.1))),
                ..Default::default()
            };
            if let Some(titlebar) = options.titlebar.as_mut() {
                titlebar.title = Some(title);
            }
            let kind = theme::kind(cx);
            let root_client = client.clone();
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                theme::apply(kind, window, cx);
                let close_client = root_client.clone();
                window.on_window_should_close(cx, move |_, cx| {
                    close_client.update(cx, |view, cx| view.tile_popout_closed(key, cx));
                    true
                });
                cx.new(|cx| StreamPopout::new(root_client, key, cx))
            });
            client.update(cx, |view, cx| match opened {
                Ok((handle, _)) => {
                    if let Some(popout) = view.tile_popouts.iter_mut().find(|p| p.key == key) {
                        popout.window = Some(handle.into());
                    }
                    cx.notify();
                }
                Err(err) => {
                    tracing::warn!("could not open the tile pop-out window: {err:#}");
                    view.tile_popouts.retain(|p| p.key != key);
                    cx.notify();
                }
            });
        });
    }

    pub(crate) fn focus_tile_popout(&mut self, key: TilePopoutKey, cx: &mut Context<Self>) {
        if let Some(window) = self.tile_popout(key).and_then(|p| p.window) {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        }
    }

    pub(crate) fn toggle_tile_popout_on_top(&mut self, key: TilePopoutKey, cx: &mut Context<Self>) {
        let Some(popout) = self.tile_popouts.iter_mut().find(|p| p.key == key) else {
            return;
        };
        let Some(window) = popout.window else { return };
        let on = !popout.always_on_top;
        popout.always_on_top = on;
        let _ = window.update(cx, |_, window, _| set_topmost(window, on));
        cx.notify();
    }

    pub(crate) fn close_tile_popout(&mut self, key: TilePopoutKey, cx: &mut Context<Self>) {
        if let Some(idx) = self.tile_popouts.iter().position(|p| p.key == key) {
            let popout = self.tile_popouts.remove(idx);
            if let Some(window) = popout.window {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            cx.notify();
        }
    }

    pub(crate) fn tile_popout_closed(&mut self, key: TilePopoutKey, cx: &mut Context<Self>) {
        let before = self.tile_popouts.len();
        self.tile_popouts.retain(|p| p.key != key);
        if self.tile_popouts.len() != before {
            cx.notify();
        }
    }

    /// Closes call, camera and screen-share pop-outs; user-tile pop-outs remain open
    /// (`PopoutWindowManager.ts` `closeConnectionBoundPopouts`).
    pub(crate) fn close_connection_bound_popouts(&mut self, cx: &mut Context<Self>) {
        self.close_call_popout(cx);
        let to_close: Vec<TilePopoutKey> = self
            .tile_popouts
            .iter()
            .filter(|p| p.key.source != TilePopoutSource::User)
            .map(|p| p.key)
            .collect();
        for key in to_close {
            self.close_tile_popout(key, cx);
        }
    }
}
