//! Sidebar `StreamWatchHoverPopout` (official `StreamWatchHoverPopout.tsx`).
//!
//! The LIVE participant row opens a preview card after 200 ms. The card sits
//! 16 px to the right of the row, vertically centred and shifted into the
//! window (floating-ui `right` + `offset(16)` + `flip()` + `shift({padding: 8})`),
//! and closes 150 ms after the pointer leaves the "safe polygon" (row, card and
//! the triangle between the leave point and the card's near edge, buffer 4), so
//! the Watch button can be reached.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use fluxer_client_core::state::Snowflake;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Bounds, Context, Entity, FocusHandle, Pixels, Point, Size, Subscription, Task, Window, deferred, div,
    point, prelude::*, px, size,
};

use super::video_viewer::{StreamPreviewCard, new_stream_preview_card, stream_preview_target};
use crate::backend::voice::ChannelVoiceMember;
use crate::client_view::ClientView;
use crate::theme::Theme;

pub(crate) const OPEN_DELAY: Duration = Duration::from_millis(200);
pub(crate) const CLOSE_DELAY: Duration = Duration::from_millis(150);
/// `FLOATING_TRANSITION.opacity.duration`.
const FADE_DURATION: Duration = Duration::from_millis(100);
/// `offset(16)`.
pub(crate) const CARD_OFFSET: f32 = 16.;
/// `shift({padding: 8})`.
pub(crate) const VIEWPORT_PADDING: f32 = 8.;
/// `safePolygon({buffer: 4})`.
pub(crate) const SAFE_POLYGON_BUFFER: f32 = 4.;
pub(crate) const CARD_WIDTH: f32 = 240.;
/// Card height before its first layout (preview 120 + action row + border).
const FALLBACK_CARD_HEIGHT: f32 = 162.;

thread_local! {
    /// Participant row rects recorded at prepaint (UI thread only), keyed by user id.
    static ROW_BOUNDS: RefCell<HashMap<u64, Bounds<Pixels>>> = RefCell::new(HashMap::new());
}

/// An invisible child for a participant row that records the row's bounds each frame.
pub(crate) fn track_row(user_id: Snowflake) -> impl IntoElement {
    gpui_kit::canvas(
        move |bounds, _, _| {
            ROW_BOUNDS.with(|m| m.borrow_mut().insert(user_id.0, bounds));
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top(px(0.))
    .left(px(0.))
    .size_full()
}

thread_local! {
    /// Window-space origin of the `ClientView` root (below the title bar), recorded at prepaint.
    static ROOT_ORIGIN: Cell<Point<Pixels>> = const { Cell::new(Point { x: Pixels::ZERO, y: Pixels::ZERO }) };
}

/// An invisible child of the `ClientView` root that records its window-space origin, so the
/// card (positioned inside the root) can be placed from window-space row bounds.
pub(crate) fn track_root() -> impl IntoElement {
    gpui_kit::canvas(
        move |bounds, _, _| ROOT_ORIGIN.with(|o| o.set(bounds.origin)),
        |_, (), _, _| {},
    )
    .absolute()
    .top(px(0.))
    .left(px(0.))
    .size_full()
}

/// Window-space origin of the `ClientView` root, recorded by [`track_root`].
pub(crate) fn root_origin() -> Point<Pixels> {
    ROOT_ORIGIN.with(Cell::get)
}

fn row_bounds(user_id: Snowflake) -> Option<Bounds<Pixels>> {
    ROW_BOUNDS.with(|m| m.borrow().get(&user_id.0).copied())
}

/// Card top-left: right of the row (+16), centred on it, flipped to the left when it would
/// overflow the viewport and shifted to keep an 8 px margin.
pub(crate) fn card_origin(row: Bounds<Pixels>, card: Size<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    let (offset, pad) = (px(CARD_OFFSET), px(VIEWPORT_PADDING));
    let mut x = row.right() + offset;
    if x + card.width > viewport.width - pad && row.left() - offset - card.width >= pad {
        x = row.left() - offset - card.width;
    }
    let max_x = (viewport.width - card.width - pad).max(pad);
    let max_y = (viewport.height - card.height - pad).max(pad);
    let y = row.center().y - card.height / 2.;
    point(x.clamp(pad, max_x), y.clamp(pad, max_y))
}

fn sign(p: Point<Pixels>, a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    f32::from(p.x - b.x) * f32::from(a.y - b.y) - f32::from(a.x - b.x) * f32::from(p.y - b.y)
}

fn in_triangle(p: Point<Pixels>, a: Point<Pixels>, b: Point<Pixels>, c: Point<Pixels>) -> bool {
    let (d1, d2, d3) = (sign(p, a, b), sign(p, b, c), sign(p, c, a));
    let has_neg = d1 < 0. || d2 < 0. || d3 < 0.;
    let has_pos = d1 > 0. || d2 > 0. || d3 > 0.;
    !(has_neg && has_pos)
}

/// Whether the pointer keeps the card open: inside the row, inside the card (grown by the
/// buffer), or inside the triangle from the last pointer position within the row to the
/// card's near edge (`safePolygon`, `requireIntent: false`).
pub(crate) fn pointer_is_safe(
    pos: Point<Pixels>,
    row: Bounds<Pixels>,
    card: Bounds<Pixels>,
    leave: Option<Point<Pixels>>,
) -> bool {
    let buffer = px(SAFE_POLYGON_BUFFER);
    if row.contains(&pos) || card.dilate(buffer).contains(&pos) {
        return true;
    }
    let Some(leave) = leave else {
        return false;
    };
    let near_x = if card.center().x >= row.center().x { card.left() } else { card.right() };
    in_triangle(
        pos,
        leave,
        point(near_x, card.top() - buffer),
        point(near_x, card.bottom() + buffer),
    )
}

/// Hover-card state of the sidebar participant rows.
#[derive(Default)]
pub(crate) struct StreamHover {
    open_member: Option<ChannelVoiceMember>,
    /// The row the pointer is currently on.
    row_user: Option<Snowflake>,
    /// Last pointer position inside the open row (start of the safe polygon).
    leave_point: Option<Point<Pixels>>,
    card: Option<Entity<StreamPreviewCard>>,
    card_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    open_task: Option<Task<()>>,
    close_task: Option<Task<()>>,
    /// The row that has keyboard focus (`useFocus`): it keeps the card open.
    focused_user: Option<Snowflake>,
    /// Per-row focus handle, focus/blur subscriptions and the latest member snapshot, created on
    /// first render (UI thread only).
    row_focus: RefCell<HashMap<u64, RowFocus>>,
    /// Bumped on every open so the fade-in restarts for a new card.
    open_seq: u64,
}

struct RowFocus {
    handle: FocusHandle,
    member: ChannelVoiceMember,
    _subscriptions: [Subscription; 2],
}

impl StreamHover {
    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        self.open_member.is_some()
    }

    #[cfg(test)]
    pub(crate) fn open_user(&self) -> Option<Snowflake> {
        self.open_member.as_ref().map(|m| m.user_id)
    }
}

impl ClientView {
    /// Focus handle of a LIVE participant row (official `useFocus` reference). The first call creates
    /// the handle and its focus/blur subscriptions; every call refreshes the member snapshot.
    pub(crate) fn stream_row_focus_handle(
        &self,
        member: &ChannelVoiceMember,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        let user_id = member.user_id;
        let mut rows = self.stream_hover.row_focus.borrow_mut();
        if let Some(row) = rows.get_mut(&user_id.0) {
            row.member = member.clone();
            return row.handle.clone();
        }
        let handle = cx.focus_handle().tab_stop(true);
        let on_focus = cx.on_focus(&handle, window, move |this, _, cx| this.stream_row_focus_changed(user_id, true, cx));
        let on_blur = cx.on_blur(&handle, window, move |this, _, cx| this.stream_row_focus_changed(user_id, false, cx));
        rows.insert(
            user_id.0,
            RowFocus { handle: handle.clone(), member: member.clone(), _subscriptions: [on_focus, on_blur] },
        );
        handle
    }

    fn stream_row_focus_changed(&mut self, user_id: Snowflake, focused: bool, cx: &mut Context<Self>) {
        let member = self.stream_hover.row_focus.borrow().get(&user_id.0).map(|row| row.member.clone());
        if let Some(member) = member {
            self.stream_row_focus(member, focused, cx);
        }
    }

    /// The LIVE participant row of `member` gained or lost keyboard focus: focus opens the card
    /// immediately (no delay), blur closes it unless the pointer keeps it open.
    pub(crate) fn stream_row_focus(&mut self, member: ChannelVoiceMember, focused: bool, cx: &mut Context<Self>) {
        let user_id = member.user_id;
        if focused {
            self.stream_hover.focused_user = Some(user_id);
            self.stream_hover.close_task = None;
            if self.stream_hover.open_member.as_ref().is_none_or(|open| open.user_id != user_id) {
                self.stream_hover.open_task = None;
                self.open_stream_hover(member, cx);
            }
            return;
        }
        if self.stream_hover.focused_user == Some(user_id) {
            self.stream_hover.focused_user = None;
        }
        if self.stream_hover.open_member.as_ref().is_some_and(|open| open.user_id == user_id)
            && self.stream_hover.row_user != Some(user_id)
        {
            self.close_stream_hover(cx);
        }
    }

    /// The pointer entered or left the LIVE participant row of `member`.
    pub(crate) fn stream_row_hover(
        &mut self,
        member: ChannelVoiceMember,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let user_id = member.user_id;
        if hovered {
            self.stream_hover.row_user = Some(user_id);
            let other_open = self.stream_hover.open_member.as_ref().is_some_and(|open| open.user_id != user_id);
            if other_open {
                // Moving to another row: the old card closes 150 ms after the pointer left its
                // safe polygon instead of lingering through this row's 200 ms open delay.
                self.stream_hover_pointer_moved(window.mouse_position(), cx);
            } else {
                self.stream_hover.close_task = None;
            }
            if self.stream_hover.open_member.as_ref().is_some_and(|open| open.user_id == user_id) {
                return;
            }
            self.stream_hover.open_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(OPEN_DELAY).await;
                let _ = this.update(cx, |view, cx| {
                    if view.stream_hover.row_user == Some(user_id) {
                        view.open_stream_hover(member, cx);
                    }
                });
            }));
            return;
        }
        if self.stream_hover.row_user == Some(user_id) {
            self.stream_hover.row_user = None;
        }
        self.stream_hover.open_task = None;
        if self.stream_hover.open_member.as_ref().is_some_and(|open| open.user_id == user_id) {
            self.stream_hover_pointer_moved(window.mouse_position(), cx);
        }
    }

    fn open_stream_hover(&mut self, member: ChannelVoiceMember, cx: &mut Context<Self>) {
        let Some(target) = stream_preview_target(self, &member) else {
            return;
        };
        let theme = Theme::current(cx);
        let hover = &mut self.stream_hover;
        hover.card_bounds.set(None);
        hover.leave_point = None;
        hover.close_task = None;
        hover.card = Some(new_stream_preview_card(
            target,
            &theme,
            cx.entity().downgrade(),
            Some(hover.card_bounds.clone()),
            true,
            cx,
        ));
        hover.open_member = Some(member);
        hover.open_seq = hover.open_seq.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn close_stream_hover(&mut self, cx: &mut Context<Self>) {
        let hover = &mut self.stream_hover;
        hover.open_task = None;
        hover.close_task = None;
        if hover.open_member.take().is_some() {
            hover.card = None;
            hover.card_bounds.set(None);
            cx.notify();
        }
    }

    /// Re-evaluates an open card against the pointer: inside the safe polygon keeps it open,
    /// outside starts the 150 ms close timer.
    pub(crate) fn stream_hover_pointer_moved(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(member) = self.stream_hover.open_member.clone() else {
            return;
        };
        // The stream ended (or became unpreviewable) while the card was open.
        if stream_preview_target(self, &member).is_none() {
            self.close_stream_hover(cx);
            return;
        }
        let user_id = member.user_id;
        let row = row_bounds(user_id);
        let card = self.stream_hover.card_bounds.get();
        let inside_row = row.is_some_and(|row| row.contains(&pos));
        if inside_row {
            self.stream_hover.leave_point = Some(pos);
        }
        let safe = inside_row
            || self.stream_hover.row_user == Some(user_id)
            || self.stream_hover.focused_user == Some(user_id)
            || match (row, card) {
                (Some(row), Some(card)) => pointer_is_safe(pos, row, card, self.stream_hover.leave_point),
                // The card has not been laid out yet: keep it until it is measured.
                _ => true,
            };
        if safe {
            self.stream_hover.close_task = None;
        } else if self.stream_hover.close_task.is_none() {
            self.stream_hover.close_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(CLOSE_DELAY).await;
                let _ = this.update(cx, |view, cx| view.close_stream_hover(cx));
            }));
        }
    }

    /// The floating card, anchored to its row; `None` while closed or when the stream ended.
    pub(crate) fn render_stream_hover_card(&self, window: &Window, cx: &gpui_kit::App) -> Option<AnyElement> {
        let member = self.stream_hover.open_member.as_ref()?;
        let card = self.stream_hover.card.clone()?;
        stream_preview_target(self, member)?;
        let row = row_bounds(member.user_id)?;
        let measured = self.stream_hover.card_bounds.get().map(|b| b.size);
        let card_size = measured.unwrap_or_else(|| size(px(CARD_WIDTH), px(FALLBACK_CARD_HEIGHT)));
        let origin = card_origin(row, card_size, window.viewport_size());
        let root = ROOT_ORIGIN.with(Cell::get);
        let origin = point(origin.x - root.x, origin.y - root.y);
        let panel = div().absolute().left(origin.x).top(origin.y).w(px(CARD_WIDTH)).occlude().child(card);
        // Official motion: opacity 0 to 1 in 0.1 s (plus a 0.98 to 1 spring scale that GPUI cannot
        // apply to a div); reduced motion shows the card at once.
        let panel = if cx.reduce_motion() {
            panel.into_any_element()
        } else {
            panel
                .with_animation(
                    ("stream-hover-card-fade", self.stream_hover.open_seq),
                    Animation::new(FADE_DURATION),
                    |panel, delta| panel.opacity(delta),
                )
                .into_any_element()
        };
        Some(deferred(panel).with_priority(20).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn card_sits_16px_right_of_the_row_and_centred() {
        let row = rect(80., 300., 220., 32.);
        let origin = card_origin(row, size(px(240.), px(160.)), size(px(1280.), px(800.)));
        assert_eq!(f32::from(origin.x), 316.);
        assert_eq!(f32::from(origin.y), 300. + 16. - 80.);
    }

    #[test]
    fn card_is_shifted_into_the_viewport_and_flips_when_it_would_overflow() {
        let viewport = size(px(1280.), px(800.));
        let near_top = card_origin(rect(80., 4., 220., 32.), size(px(240.), px(160.)), viewport);
        assert_eq!(f32::from(near_top.y), 8., "shift padding at the top");
        let near_bottom = card_origin(rect(80., 790., 220., 32.), size(px(240.), px(160.)), viewport);
        assert_eq!(f32::from(near_bottom.y), 800. - 160. - 8.);
        let narrow = size(px(600.), px(800.));
        let flipped = card_origin(rect(300., 300., 100., 32.), size(px(240.), px(160.)), narrow);
        assert_eq!(f32::from(flipped.x), 300. - 16. - 240.);
    }

    #[test]
    fn safe_polygon_keeps_the_card_open_on_the_way_to_it() {
        let row = rect(80., 300., 220., 32.);
        let card = rect(316., 236., 240., 160.);
        let leave = Some(point(px(290.), px(316.)));
        // Inside the row or the card.
        assert!(pointer_is_safe(point(px(100.), px(310.)), row, card, None));
        assert!(pointer_is_safe(point(px(400.), px(300.)), row, card, None));
        // In the 16px gap, on the straight line towards the card.
        assert!(pointer_is_safe(point(px(305.), px(318.)), row, card, leave));
        // Within the buffer around the card.
        assert!(pointer_is_safe(point(px(313.), px(234.)), row, card, None));
        // Diagonal across the gap towards the card's top corner stays inside the triangle.
        assert!(pointer_is_safe(point(px(310.), px(262.)), row, card, leave));
    }

    #[test]
    fn safe_polygon_closes_when_the_pointer_goes_elsewhere() {
        let row = rect(80., 300., 220., 32.);
        let card = rect(316., 236., 240., 160.);
        let leave = Some(point(px(290.), px(316.)));
        // Left of the row, below it, far above the card and beyond the card's right edge.
        assert!(!pointer_is_safe(point(px(40.), px(316.)), row, card, leave));
        assert!(!pointer_is_safe(point(px(150.), px(400.)), row, card, leave));
        assert!(!pointer_is_safe(point(px(305.), px(150.)), row, card, leave));
        assert!(!pointer_is_safe(point(px(700.), px(316.)), row, card, leave));
        // Without a recorded leave point only the row and card count.
        assert!(!pointer_is_safe(point(px(305.), px(318.)), row, card, None));
    }

    #[gpui_kit::test]
    fn own_stream_row_opens_the_card_on_focus_and_closes_on_blur(cx: &mut gpui_kit::TestAppContext) {
        let rt = crate::tests::runtime();
        let (backend, events) = crate::tests::backend_with_fixture(&rt);
        let (view, cx) = crate::tests::open_client(cx, backend, events);
        let me = view.read_with(cx, |v, _| v.user.as_ref().expect("READY user").id);
        let member = |user_id: Snowflake| ChannelVoiceMember {
            user_id,
            guild_id: None,
            channel_id: Snowflake(77),
            session_id: String::new(),
            connection_id: Some("conn".to_owned()),
            self_mute: false,
            self_deaf: false,
            self_video: false,
            self_stream: true,
            mute: false,
            deaf: false,
            suppress: false,
        };
        // The own stream is previewable and flagged as own; another user's is not own.
        view.read_with(cx, |v, _| {
            assert!(stream_preview_target(v, &member(me)).is_some_and(|target| target.is_own()));
            assert!(stream_preview_target(v, &member(Snowflake(me.0 + 1))).is_some_and(|target| !target.is_own()));
        });
        // Keyboard focus opens the card at once; blur closes it.
        view.update(cx, |v, cx| v.stream_row_focus(member(me), true, cx));
        view.read_with(cx, |v, _| assert_eq!(v.stream_hover.open_user(), Some(me)));
        view.update(cx, |v, cx| v.stream_row_focus(member(me), false, cx));
        view.read_with(cx, |v, _| assert!(!v.stream_hover.is_open()));
        // The pointer keeps a focused row's card open: leaving the row does not start the close timer.
        view.update(cx, |v, cx| {
            v.stream_row_focus(member(me), true, cx);
            v.stream_hover_pointer_moved(point(px(900.), px(700.)), cx);
        });
        view.read_with(cx, |v, _| assert!(v.stream_hover.close_task.is_none()));
    }

    #[test]
    fn timings_match_the_official_popout() {
        assert_eq!(OPEN_DELAY, Duration::from_millis(200));
        assert_eq!(CLOSE_DELAY, Duration::from_millis(150));
        assert_eq!((CARD_OFFSET, SAFE_POLYGON_BUFFER, VIEWPORT_PADDING), (16., 4., 8.));
    }
}
