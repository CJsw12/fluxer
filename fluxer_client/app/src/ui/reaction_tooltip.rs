//! Reaction pill hover tooltip (`ReactionTooltip.tsx`, `ReactionUtils.ts::getReactionTooltip`):
//! `{emoji} reacted by {first three reactors} and N others`. The reactors are loaded when the
//! tooltip opens (gpui's tooltip delay stands in for the official 500ms arm delay).
//!
//! TODO(backlog): official second line "Click to view all reactions" and the
//! `MessageReactionsModal` it opens; a click still toggles the user's own reaction.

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
            Self { theme, glyph, image_url, total, names: None }
        });
        view.into()
    }
}

impl Render for ReactionTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let emoji = match &self.image_url {
            Some(url) => img(url.clone()).size(px(20.)).object_fit(ObjectFit::Contain).into_any_element(),
            None => div().size(px(20.)).text_size(px(16.)).line_height(px(20.)).child(self.glyph.clone()).into_any_element(),
        };
        let body = match &self.names {
            Some(names) if !names.is_empty() => format!("reacted by {}", reactors_text(names, self.total)),
            Some(_) => "reacted".to_owned(),
            None => "Loading…".to_owned(),
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .max_w(px(320.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background_tertiary)
            .shadow_lg()
            .text_size(px(14.))
            .line_height(px(20.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.foreground)
            .child(emoji)
            .child(body)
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
