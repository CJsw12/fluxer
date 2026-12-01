//! Text access on the composer's `InputState` for autocomplete: the text up
//! to the cursor, replacing a byte range, and the wire text of the input.
//!
//! Mentions, channels and custom emoji are inline tokens: the input shows
//! `@name` / `#name` / `:name:` and keeps the wire form (`<@id>`, `<#id>`,
//! `<:name:id>`) as the token id, like the web composer's segments
//! (`ComposerSerialization.ts` display vs wire). [`wire_text`] produces what
//! is sent.

use std::ops::Range;

use gpui_kit::component::input::{InlineToken, InputState};
use gpui_kit::{App, Entity, Window};

/// What one autocomplete pick puts into the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Insert {
    /// Plain text (`@everyone`, unicode emoji).
    Text(String),
    /// Shown as `display`, sent as `wire`.
    Token { display: String, wire: String },
}

/// The input's text up to the cursor (empty if the cursor is not on a char
/// boundary).
pub fn text_before_cursor(state: &InputState) -> String {
    let value = state.value();
    value.get(..state.cursor()).unwrap_or_default().to_owned()
}

/// The space after a pick: one unless the text after it already starts
/// with whitespace (`trailing: charAfter === '' || !/\s/.test(charAfter)`).
pub fn trailing_space(after: &str) -> &'static str {
    if after.chars().next().is_some_and(char::is_whitespace) { "" } else { " " }
}

/// Replaces `range` (UTF-8 bytes of the current text) with `insert` and a
/// trailing space (`createComposerReplacementPlan` adds one for every
/// mention and emoji payload) unless whitespace already follows; the
/// cursor ends after the insert.
pub fn replace_range(input: &Entity<InputState>, range: Range<usize>, insert: &Insert, window: &mut Window, cx: &mut App) {
    input.update(cx, |s, cx| {
        let space = trailing_space(s.value().get(range.end..).unwrap_or_default());
        match insert {
            Insert::Text(text) => {
                s.set_selected_range(range, cx);
                s.replace(format!("{text}{space}"), window, cx);
            }
            Insert::Token { display, wire } => {
                let token = InlineToken::new(wire.clone(), display.clone());
                match s.replace_range_with_token(range.clone(), token, window, cx) {
                    Ok(()) => {
                        let after = range.start + display.len();
                        s.set_selected_range(after..after, cx);
                        if !space.is_empty() {
                            s.insert(space, window, cx);
                        }
                    }
                    Err(err) => {
                        // The text is unchanged; insert the wire form instead
                        // so the pick is not lost.
                        tracing::warn!(?err, "composer token rejected");
                        s.set_selected_range(range, cx);
                        s.replace(format!("{wire}{space}"), window, cx);
                    }
                }
            }
        }
    });
}

/// Inserts `insert` at the current selection (or cursor) with trailing space
/// handling. Used by the emoji picker.
pub fn insert_at_cursor(input: &Entity<InputState>, insert: &Insert, window: &mut Window, cx: &mut App) {
    let range = input.read(cx).selected_range();
    replace_range(input, range, insert, window, cx);
}

/// Inserts a literal newline at the current selection/cursor (Shift+Enter).
pub fn insert_newline(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |s, cx| {
        s.insert("\n", window, cx);
    });
}

/// Pure helper for Markdown formatting shortcuts (`Ctrl+B` `**`, `Ctrl+I` `*`,
/// `Ctrl+U` `__`, `Ctrl+Shift+S` `~~`). Toggles `marker` around `range` (or
/// inserts `marker` twice when `range` is empty) and returns `(new_text, new_selection)`.
pub fn toggle_markdown_wrap(text: &str, range: Range<usize>, marker: &str) -> (String, Range<usize>) {
    let start = range.start.min(text.len());
    let end = range.end.min(text.len()).max(start);
    let mlen = marker.len();
    // Case 1: markers immediately surround the selection (`**sel**`).
    if start >= mlen
        && text.get(start - mlen..start) == Some(marker)
        && text.get(end..end + mlen) == Some(marker)
    {
        let mut out = String::with_capacity(text.len().saturating_sub(mlen * 2));
        out.push_str(&text[..start - mlen]);
        out.push_str(&text[start..end]);
        out.push_str(&text[end + mlen..]);
        let new_start = start - mlen;
        let new_end = end - mlen;
        return (out, new_start..new_end);
    }
    let selected = text.get(start..end).unwrap_or_default();
    // Case 2: selection itself starts and ends with the marker.
    if selected.len() >= mlen * 2 && selected.starts_with(marker) && selected.ends_with(marker) {
        let inner = &selected[mlen..selected.len() - mlen];
        let mut out = String::with_capacity(text.len().saturating_sub(mlen * 2));
        out.push_str(&text[..start]);
        out.push_str(inner);
        out.push_str(&text[end..]);
        return (out, start..start + inner.len());
    }
    // Case 3: wrap selection (or insert empty pair at cursor).
    let mut out = String::with_capacity(text.len() + mlen * 2);
    out.push_str(&text[..start]);
    out.push_str(marker);
    out.push_str(selected);
    out.push_str(marker);
    out.push_str(&text[end..]);
    let new_start = start + mlen;
    let new_end = new_start + selected.len();
    (out, new_start..new_end)
}

/// Applies [`toggle_markdown_wrap`] to the composer's current selection.
pub fn wrap_selection(input: &Entity<InputState>, marker: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |s, cx| {
        let text = s.value().to_string();
        let range = s.selected_range();
        let (next, next_range) = toggle_markdown_wrap(&text, range, marker);
        s.set_value(next, window, cx);
        s.set_selected_range(next_range, cx);
    });
}

/// `text` with every token range replaced by its wire form. `tokens` are
/// (byte range, wire) in any order; ranges outside `text` are ignored.
pub fn to_wire(text: &str, tokens: &[(Range<usize>, &str)]) -> String {
    let mut sorted: Vec<&(Range<usize>, &str)> = tokens.iter().collect();
    sorted.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (range, wire) in sorted {
        let (Some(before), Some(_)) = (text.get(at..range.start), text.get(range.clone())) else { continue };
        out.push_str(before);
        out.push_str(wire);
        at = range.end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

/// The text to send: the input value with its tokens in wire form.
pub fn wire_text(state: &InputState) -> String {
    let content = state.content();
    let tokens: Vec<(Range<usize>, &str)> =
        content.tokens().iter().map(|span| (span.range(), span.token().id().as_ref())).collect();
    to_wire(content.text(), &tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_replaces_tokens_in_order() {
        let text = "hi @ann and #general :wave: ok";
        let ann = 3..7;
        let general = 12..20;
        let wave = 21..27;
        assert_eq!(&text[ann.clone()], "@ann");
        assert_eq!(&text[general.clone()], "#general");
        assert_eq!(&text[wave.clone()], ":wave:");
        let tokens = [(general, "<#11>"), (ann, "<@5>"), (wave, "<:wave:9>")];
        assert_eq!(to_wire(text, &tokens), "hi <@5> and <#11> <:wave:9> ok");
        assert_eq!(to_wire("plain", &[]), "plain");
        assert_eq!(to_wire("ab", &[(5..9, "x")]), "ab", "out of range ignored");
    }

    #[test]
    fn no_second_space_before_whitespace() {
        assert_eq!(trailing_space(""), " ");
        assert_eq!(trailing_space("abc"), " ");
        assert_eq!(trailing_space(" rest"), "");
        assert_eq!(trailing_space("\nnext"), "");
    }

    #[test]
    fn toggle_markdown_wrap_wraps_and_unwraps() {
        assert_eq!(toggle_markdown_wrap("hello world", 6..11, "**"), ("hello **world**".into(), 8..13));
        assert_eq!(toggle_markdown_wrap("hello **world**", 8..13, "**"), ("hello world".into(), 6..11));
        assert_eq!(toggle_markdown_wrap("hello **world**", 6..15, "**"), ("hello world".into(), 6..11));
        assert_eq!(toggle_markdown_wrap("ab", 1..1, "*"), ("a**b".into(), 2..2));
        assert_eq!(toggle_markdown_wrap("strike", 0..6, "~~"), ("~~strike~~".into(), 2..8));
    }
}
