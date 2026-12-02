//! Reaction pill hover tooltip (`ReactionTooltip.tsx`, `ReactionUtils.ts::getReactionTooltip`):
//! `{emoji} reacted by {first three reactors} and N others`. The reactors are loaded when the
//! tooltip opens (gpui's tooltip delay stands in for the official 500ms arm delay).
//!
//! The tooltip is hoverable and a click on it opens `MessageReactionsModal`; a click on the pill
//! itself still toggles the user's own reaction.
//!
//! Placement (`useHoverFloatingTooltip.ts`): centred above the pill with `offset(8)`, flipped below it
//! when there is no room above and shifted into the window with an 8px padding. The tooltip floats
//! in the `ClientView` root (like `ui::stream_hover`), anchored to the pill's recorded bounds; it opens
//! after the official 500 ms delay and closes 150 ms after the pointer left both the pill and itself.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use fluxer_client_core::state::{PartialEmoji, Snowflake};
use gpui_kit::{
    AnyElement, AnyView, App, Bounds, Context, FontWeight, IntoElement, ObjectFit, Pixels, Point, Render, SharedString,
    StyledImage as _, Task, Window, deferred, div, img, point, prelude::*, px, size,
};

use crate::backend::Backend;
use crate::client_view::ClientView;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;

/// Reactors shown by name before "and N others" (`limit: 3`).
const SHOWN_REACTORS: usize = 3;

/// `{a, b, c, and N others}` like `Intl.ListFormat` conjunction: two names join with "and",
/// longer lists use an Oxford comma.
pub fn reactors_text(names: &[String], total: u32) -> String {
    let shown: Vec<&str> = names.iter().take(SHOWN_REACTORS).map(String::as_str).collect();
    let others = (total as usize).saturating_sub(shown.len());
    let mut parts: Vec<String> = shown.iter().map(|n| (*n).to_owned()).collect();
    if others > 0 {
        parts.push(if others == 1 { "1 other".to_owned() } else { format!("{others} others") });
    }
    match parts.as_slice() {
        [] => String::new(),
        [only] => only.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// `getEmojiNameWithColons`: `:name:` for custom emoji, the shortcode of a Unicode emoji, or the
/// glyph itself when the table has no name for it.
pub fn emoji_name_with_colons(emoji: &PartialEmoji) -> String {
    use fluxer_client_core::search::emoji::{unicode_by_name, unicode_emojis};
    if emoji.id.is_some() {
        return format!(":{}:", emoji.name);
    }
    let strip = |s: &str| s.replace('\u{FE0F}', "");
    let glyph = strip(&emoji.name);
    let found = unicode_by_name(emoji.name.trim_matches(':')).or_else(|| {
        unicode_emojis().iter().find(|e| strip(&e.surrogates) == glyph || e.skins.iter().any(|skin| strip(skin) == glyph))
    });
    match found {
        Some(e) => format!(":{}:", e.name),
        None => emoji.name.clone(),
    }
}

/// `ReactionUtils.ts` sentence: `{emoji} reacted by {reactors}`; `reactorCount = max(users, count)`.
pub fn reaction_sentence(emoji_name: &str, names: &[String], total: u32) -> String {
    if names.is_empty() {
        return format!("{emoji_name} reacted");
    }
    let total = total.max(u32::try_from(names.len()).unwrap_or(u32::MAX));
    format!("{emoji_name} reacted by {}", reactors_text(names, total))
}

/// `ReactionTooltip.tsx` arm delay.
const OPEN_DELAY: Duration = Duration::from_millis(500);
/// Grace period to move the pointer from the pill onto the tooltip.
const CLOSE_DELAY: Duration = Duration::from_millis(150);
/// `offset(8)`.
const TOOLTIP_OFFSET: f32 = 8.;
/// `shift({padding: 8})`.
const VIEWPORT_PADDING: f32 = 8.;
/// Tooltip size before its first layout (12px padding, 56px content, border).
const FALLBACK_SIZE: (f32, f32) = (243., 82.);

pub(crate) type PillKey = (u64, usize);

thread_local! {
    /// Reaction pill rects recorded at prepaint (UI thread only), keyed by (message id, pill index).
    static PILL_BOUNDS: RefCell<HashMap<PillKey, Bounds<Pixels>>> = RefCell::new(HashMap::new());
}

/// An invisible child of a reaction pill that records the pill's window-space bounds each frame.
pub(crate) fn track_pill(key: PillKey) -> impl IntoElement {
    gpui_kit::canvas(
        move |bounds, _, _| {
            PILL_BOUNDS.with(|m| m.borrow_mut().insert(key, bounds));
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top(px(0.))
    .left(px(0.))
    .size_full()
}

/// Tooltip top-left in window space: centred above the pill (`placement: top`, `offset(8)`), flipped
/// below when it would leave the window at the top, shifted horizontally to keep an 8px margin.
pub(crate) fn tooltip_origin(pill: Bounds<Pixels>, tip: gpui_kit::Size<Pixels>, viewport: gpui_kit::Size<Pixels>) -> Point<Pixels> {
    let (offset, pad) = (px(TOOLTIP_OFFSET), px(VIEWPORT_PADDING));
    let above = pill.top() - offset - tip.height;
    let below = pill.bottom() + offset;
    let y = if above < Pixels::ZERO && below + tip.height <= viewport.height { below } else { above };
    let max_x = (viewport.width - tip.width - pad).max(pad);
    let x = (pill.center().x - tip.width / 2.).clamp(pad, max_x);
    point(x, y)
}

/// Hover state of the reaction pills' floating tooltip.
#[derive(Default)]
pub(crate) struct ReactionHover {
    /// Pill the pointer is on.
    pill: Option<PillKey>,
    /// Whether the pointer is on the open tooltip.
    over_tip: bool,
    open: Option<(PillKey, AnyView)>,
    tip_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    open_task: Option<Task<()>>,
    close_task: Option<Task<()>>,
}

impl ClientView {
    /// The pointer entered or left the reaction pill `key`. `make` builds the tooltip view (and starts
    /// loading the reactors) once the open delay has elapsed.
    #[inline(never)]
    pub(crate) fn reaction_pill_hover(
        &mut self,
        key: PillKey,
        hovered: bool,
        make: Rc<dyn Fn(&mut App) -> AnyView>,
        cx: &mut Context<Self>,
    ) {
        let hover = &mut self.reaction_hover;
        if hovered {
            hover.pill = Some(key);
            hover.close_task = None;
            if hover.open.as_ref().is_some_and(|(open, _)| *open == key) {
                return;
            }
            hover.open_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(OPEN_DELAY).await;
                if !this.read_with(cx, |view, _| view.reaction_hover.pill == Some(key)).unwrap_or(false) {
                    return;
                }
                // Built outside the `ClientView` update: the builder reads the view for its backend.
                let tip = cx.update(|cx| make(cx));
                let _ = this.update(cx, |view, cx| {
                    if view.reaction_hover.pill == Some(key) {
                        let hover = &mut view.reaction_hover;
                        hover.tip_bounds.set(None);
                        hover.over_tip = false;
                        hover.open = Some((key, tip));
                        cx.notify();
                    }
                });
            }));
            return;
        }
        if hover.pill == Some(key) {
            hover.pill = None;
        }
        hover.open_task = None;
        self.reaction_tip_maybe_close(cx);
    }

    /// The pointer entered or left the open tooltip.
    pub(crate) fn reaction_tip_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.reaction_hover.over_tip = hovered;
        if hovered {
            self.reaction_hover.close_task = None;
        } else {
            self.reaction_tip_maybe_close(cx);
        }
    }

    fn reaction_tip_maybe_close(&mut self, cx: &mut Context<Self>) {
        let hover = &mut self.reaction_hover;
        if hover.open.is_none() || hover.pill.is_some() || hover.over_tip || hover.close_task.is_some() {
            return;
        }
        hover.close_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLOSE_DELAY).await;
            let _ = this.update(cx, |view, cx| view.close_reaction_tip(cx));
        }));
    }

    pub(crate) fn close_reaction_tip(&mut self, cx: &mut Context<Self>) {
        let hover = &mut self.reaction_hover;
        hover.open_task = None;
        hover.close_task = None;
        hover.over_tip = false;
        if hover.open.take().is_some() {
            hover.tip_bounds.set(None);
            cx.notify();
        }
    }

    /// The floating tooltip anchored to its pill; `None` while closed or before the pill was laid out.
    #[inline(never)]
    pub(crate) fn render_reaction_tooltip(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let (key, tip) = self.reaction_hover.open.clone()?;
        let pill = PILL_BOUNDS.with(|m| m.borrow().get(&key).copied())?;
        let cell = self.reaction_hover.tip_bounds.clone();
        let tip_size = cell.get().map(|b| b.size).unwrap_or_else(|| size(px(FALLBACK_SIZE.0), px(FALLBACK_SIZE.1)));
        let origin = tooltip_origin(pill, tip_size, window.viewport_size());
        let root = crate::ui::stream_hover::root_origin();
        let measure = {
            let cell = cell.clone();
            gpui_kit::canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, (), _, _| {})
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
        };
        let view = cx.entity().downgrade();
        let panel = div()
            .id("reaction-tooltip-anchor")
            .absolute()
            .left(origin.x - root.x)
            .top(origin.y - root.y)
            .occlude()
            .on_hover(move |hovered, _, cx| {
                let _ = view.update(cx, |v, cx| v.reaction_tip_hovered(*hovered, cx));
            })
            .child(tip)
            .child(measure);
        Some(deferred(panel).with_priority(20).into_any_element())
    }
}

pub struct ReactionTooltip {
    theme: Theme,
    glyph: SharedString,
    image_url: Option<SharedString>,
    total: u32,
    /// `:thumbsup:` style name shown in front of the sentence.
    emoji_name: String,
    names: Option<Vec<String>>,
    /// Click on the tooltip: open the reactions modal on this pill's emoji.
    on_open: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl ReactionTooltip {
    /// Builds the tooltip view and starts loading the reactors.
    #[inline(never)]
    pub fn open(
        backend: Option<Backend>,
        channel_id: Snowflake,
        message_id: Snowflake,
        emoji: &PartialEmoji,
        glyph: SharedString,
        image_url: Option<SharedString>,
        total: u32,
        on_open: Rc<dyn Fn(&mut Window, &mut App)>,
        cx: &mut App,
    ) -> AnyView {
        let theme = Theme::current(cx);
        let emoji = emoji.clone();
        let emoji_name = emoji_name_with_colons(&emoji);
        let view = cx.new(|cx: &mut Context<Self>| {
            if let Some(backend) = backend {
                let rx = backend.fetch_reaction_users(channel_id, message_id, emoji, SHOWN_REACTORS as u8);
                cx.spawn(async move |this, cx| {
                    let names = rx.await.ok().and_then(Result::ok);
                    let _ = this.update(cx, |t, cx| {
                        t.names = Some(names.unwrap_or_default());
                        cx.notify();
                    });
                })
                .detach();
            }
            Self { theme, glyph, image_url, total, emoji_name, names: None, on_open }
        });
        view.into()
    }
}

impl Render for ReactionTooltip {
    /// `EmojiTooltipContent.module.css`: 12px padding, 32px emoji, 12px gap, 13px/1.25 text with
    /// a 12px muted "Click to view all reactions" subtext, 160px min text width, 288px max width.
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let on_open = self.on_open.clone();
        let theme = &self.theme;
        let emoji = match &self.image_url {
            Some(url) => img(url.clone()).size(px(32.)).flex_none().object_fit(ObjectFit::Contain).into_any_element(),
            None => div()
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(24.))
                .line_height(px(32.))
                .child(self.glyph.clone())
                .into_any_element(),
        };
        let body = match &self.names {
            Some(names) => reaction_sentence(&self.emoji_name, names, self.total),
            None => "Loading…".to_owned(),
        };
        let text = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .justify_center()
            .min_h(px(56.))
            .min_w(px(160.))
            .text_center()
            .text_size(px(13.))
            .line_height(px(16.25))
            .child(body)
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(theme.muted_foreground)
                    .child("Click to view all reactions"),
            );
        div()
            .id("reaction-tooltip")
            .cursor_pointer()
            .on_click(move |_, window, cx| on_open(window, cx))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .max_w(px(288.))
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background_tertiary)
            .shadow_lg()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.foreground)
            .child(emoji)
            .child(text)
            .flx("ui.tooltip.tooltip.tooltip-container.tooltip")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn tooltip_sits_8px_above_the_pill_and_flips_below_when_cramped() {
        let rect = |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let (tip, viewport) = (size(px(200.), px(80.)), size(px(1280.), px(800.)));
        let above = tooltip_origin(rect(300., 400., 50., 30.), tip, viewport);
        assert_eq!((f32::from(above.x), f32::from(above.y)), (225., 400. - 8. - 80.));
        let flipped = tooltip_origin(rect(300., 40., 50., 30.), tip, viewport);
        assert_eq!(f32::from(flipped.y), 40. + 30. + 8.);
        let shifted = tooltip_origin(rect(2., 400., 20., 30.), tip, viewport);
        assert_eq!(f32::from(shifted.x), 8.);
    }

    #[test]
    fn unicode_reaction_gets_its_shortcode_prefix() {
        let unicode = |name: &str| PartialEmoji { id: None, name: name.to_owned(), animated: false };
        assert_eq!(emoji_name_with_colons(&unicode("\u{1F44D}")), ":thumbsup:");
        assert_eq!(emoji_name_with_colons(&unicode("thumbsup")), ":thumbsup:");
        assert_eq!(emoji_name_with_colons(&unicode("not-an-emoji")), "not-an-emoji");
        let custom = PartialEmoji { id: Some(Snowflake(7)), name: "blob".to_owned(), animated: false };
        assert_eq!(emoji_name_with_colons(&custom), ":blob:");
    }

    #[test]
    fn sentence_prefixes_the_emoji_name() {
        assert_eq!(reaction_sentence(":thumbsup:", &names(&["A", "B", "C"]), 5), ":thumbsup: reacted by A, B, C, and 2 others");
        assert_eq!(reaction_sentence(":blob:", &names(&["A"]), 1), ":blob: reacted by A");
        assert_eq!(reaction_sentence(":blob:", &[], 0), ":blob: reacted");
    }

    #[test]
    fn reactors_join_like_a_conjunction_list() {
        assert_eq!(reactors_text(&names(&["A"]), 1), "A");
        assert_eq!(reactors_text(&names(&["A", "B"]), 2), "A and B");
        assert_eq!(reactors_text(&names(&["A", "B", "C"]), 3), "A, B, and C");
        assert_eq!(reactors_text(&names(&["A", "B", "C"]), 4), "A, B, C, and 1 other");
        assert_eq!(reactors_text(&names(&["A", "B", "C"]), 9), "A, B, C, and 6 others");
        assert_eq!(reactors_text(&names(&["A"]), 3), "A and 2 others");
    }
}
