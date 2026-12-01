//! Reaction pill hover tooltip (`ReactionTooltip.tsx`, `ReactionUtils.ts::getReactionTooltip`):
//! `{emoji} reacted by {first three reactors} and N others`. The reactors are loaded when the
//! tooltip opens (gpui's tooltip delay stands in for the official 500ms arm delay).
//!
//! The tooltip is hoverable (`hoverable_tooltip` on the pill) and a click on it opens
//! `MessageReactionsModal`; a click on the pill itself still toggles the user's own reaction.
//!
//! TODO(backlog): the official tooltip sits above the pill (`placement: top`, offset 8); gpui places it
//! at the cursor.

use std::rc::Rc;

use fluxer_client_core::state::{PartialEmoji, Snowflake};
use gpui_kit::{
    AnyView, App, Context, FontWeight, IntoElement, ObjectFit, Render, SharedString, StyledImage as _, Window, div, img,
    prelude::*, px,
};

use crate::backend::Backend;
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

pub struct ReactionTooltip {
    theme: Theme,
    glyph: SharedString,
    image_url: Option<SharedString>,
    total: u32,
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
            Self { theme, glyph, image_url, total, names: None, on_open }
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
            Some(names) if !names.is_empty() => format!("reacted by {}", reactors_text(names, self.total)),
            Some(_) => "reacted".to_owned(),
            None => "Loading…".to_owned(),
        };
        let text = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .justify_center()
            .min_h(px(56.))
            .min_w(px(160.))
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
    fn reactors_join_like_a_conjunction_list() {
        assert_eq!(reactors_text(&names(&["A"]), 1), "A");
        assert_eq!(reactors_text(&names(&["A", "B"]), 2), "A and B");
        assert_eq!(reactors_text(&names(&["A", "B", "C"]), 3), "A, B, and C");
        assert_eq!(reactors_text(&names(&["A", "B", "C"]), 4), "A, B, C, and 1 other");
        assert_eq!(reactors_text(&names(&["A", "B", "C"]), 9), "A, B, C, and 6 others");
        assert_eq!(reactors_text(&names(&["A"]), 3), "A and 2 others");
    }
}
