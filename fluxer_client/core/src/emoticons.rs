//! Outgoing-message emoticon conversion (`EmoticonConversionUtils.ts`).
//!
//! Port of `convertEmoticonsToEmoji` with the same protected spans (code
//! spans, markdown links/images, URLs), backslash escapes and ASCII-space
//! trailing boundary.

use crate::search::emoji::emoticon_prefix;

const TRIMMED_AUTOLINK_PUNCTUATION: [u8; 6] = [b'.', b',', b';', b':', b'!', b'?'];

/// JS `/\s/u` (WhiteSpace + LineTerminator, including U+FEFF, excluding U+0085).
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

fn is_escaped(content: &str, index: usize) -> bool {
    let bytes = content.as_bytes();
    let mut cursor = index;
    let mut backslash_count = 0usize;
    while cursor > 0 && bytes[cursor - 1] == b'\\' {
        backslash_count += 1;
        cursor -= 1;
    }
    backslash_count % 2 == 1
}

fn find_closing_bracket(content: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = start + 1;
    while index < content.len() {
        if is_escaped(content, index) {
            index += next_char_len(content, index);
            continue;
        }
        let ch = next_char(content, index);
        if ch == '[' {
            depth += 1;
        } else if ch == ']' {
            if depth == 0 {
                return Some(index);
            }
            depth -= 1;
        }
        index += ch.len_utf8();
    }
    None
}

fn find_markdown_destination_end(content: &str, open_paren_index: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = open_paren_index + 1;
    while index < content.len() {
        if is_escaped(content, index) {
            index += next_char_len(content, index);
            continue;
        }
        let ch = next_char(content, index);
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            if depth == 0 {
                return Some(index + 1);
            }
            depth -= 1;
        }
        index += ch.len_utf8();
    }
    None
}

fn find_markdown_link_end(content: &str, start: usize) -> Option<usize> {
    let bracket_start = if content[start..].starts_with("![") { start + 1 } else { start };
    if !content[bracket_start..].starts_with('[') {
        return None;
    }
    let close_bracket = find_closing_bracket(content, bracket_start)?;
    if !content[close_bracket + 1..].starts_with('(') {
        return None;
    }
    find_markdown_destination_end(content, close_bracket + 1)
}

fn read_backtick_run(content: &str, start: usize) -> usize {
    content.as_bytes()[start..].iter().take_while(|b| **b == b'`').count()
}

fn find_closing_backtick_run(content: &str, start: usize, run_len: usize) -> Option<usize> {
    let bytes = content.as_bytes();
    let mut index = start;
    while index < content.len() {
        if bytes[index] != b'`' {
            index += next_char_len(content, index);
            continue;
        }
        let length = read_backtick_run(content, index);
        if length == run_len {
            return Some(index + length);
        }
        index += length;
    }
    None
}

fn is_url_start(content: &str, index: usize) -> bool {
    let rest = &content[index..];
    if rest.starts_with("http://") || rest.starts_with("https://") {
        return true;
    }
    let Some(next) = rest.strip_prefix("fluxer:") else {
        return false;
    };
    next.chars().next().is_some_and(|c| c == '/' || c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_url_termination_char(ch: char, terminate_on_angle_brackets: bool) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | ')' | '"')
        || (terminate_on_angle_brackets && matches!(ch, '<' | '>'))
}

fn has_terminal_tld(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = bytes.len();
    let mut letter_count = 0usize;
    while index > 0 && bytes[index - 1].is_ascii_alphabetic() {
        letter_count += 1;
        index -= 1;
    }
    letter_count >= 2 && index > 0 && bytes[index - 1] == b'.'
}

fn find_url_end(content: &str, start: usize, terminate_on_angle_brackets: bool) -> usize {
    let mut end = start;
    let mut paren_depth = 0usize;
    while end < content.len() {
        let ch = next_char(content, end);
        if ch == '(' {
            paren_depth += 1;
            end += ch.len_utf8();
            continue;
        }
        if ch == ')' {
            if paren_depth > 0 {
                paren_depth -= 1;
                end += ch.len_utf8();
                continue;
            }
            break;
        }
        if is_url_termination_char(ch, terminate_on_angle_brackets) {
            break;
        }
        end += ch.len_utf8();
    }
    while end > start
        && TRIMMED_AUTOLINK_PUNCTUATION.contains(&content.as_bytes()[end - 1])
        && !has_terminal_tld(&content[start..end])
    {
        end -= 1;
    }
    end
}

fn find_protected_span_end(content: &str, index: usize) -> Option<usize> {
    let backtick_run_length = read_backtick_run(content, index);
    if backtick_run_length > 0 {
        return find_closing_backtick_run(content, index + backtick_run_length, backtick_run_length);
    }
    if let Some(end) = find_markdown_link_end(content, index) {
        return Some(end);
    }
    if !is_url_start(content, index) {
        return None;
    }
    let url_end = find_url_end(content, index, true);
    (url_end > index).then_some(url_end)
}

fn next_char(content: &str, index: usize) -> char {
    content[index..].chars().next().unwrap_or('\0')
}

fn next_char_len(content: &str, index: usize) -> usize {
    next_char(content, index).len_utf8()
}

fn has_leading_boundary(content: &str, index: usize) -> bool {
    index == 0 || content[..index].chars().next_back().is_some_and(is_js_whitespace)
}

fn has_trailing_boundary(content: &str, index: usize) -> bool {
    index >= content.len() || content.as_bytes()[index] == b' '
}

fn match_emoticon_at(content: &str, index: usize) -> Option<(&'static str, &'static str)> {
    if !has_leading_boundary(content, index) {
        return None;
    }
    let (shortcut, emoji) = emoticon_prefix(&content[index..])?;
    if !has_trailing_boundary(content, index + shortcut.len()) {
        return None;
    }
    Some((shortcut, emoji))
}

/// `convertEmoticonsToEmoji` from `EmoticonConversionUtils.ts`.
pub fn convert_emoticons_to_emoji(content: &str) -> String {
    if content.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(content.len());
    let mut index = 0;
    while index < content.len() {
        if let Some(protected_end) = find_protected_span_end(content, index)
            && protected_end > index
        {
            out.push_str(&content[index..protected_end]);
            index = protected_end;
            continue;
        }
        if let Some((shortcut, emoji)) = match_emoticon_at(content, index) {
            out.push_str(emoji);
            index += shortcut.len();
            continue;
        }
        let ch = next_char(content, index);
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emoji(name: &str) -> &'static str {
        crate::search::emoji::unicode_emojis()
            .iter()
            .find(|e| e.names.iter().any(|n| n == name))
            .map(|e| e.surrogates.as_str())
            .unwrap()
    }

    #[test]
    fn converts_with_boundaries() {
        let smile = emoji("slight_smile");
        let heart = emoji("heart");
        let cases = [
            (":)", smile.to_owned()),
            ("hi :)", format!("hi {smile}")),
            ("hi:) there", "hi:) there".to_owned()),
            (":)there", ":)there".to_owned()),
            (":)\tx", ":)\tx".to_owned()),
            (":)\nx", ":)\nx".to_owned()),
            ("a :) b :) c", format!("a {smile} b {smile} c")),
            ("가\u{00A0}:)", format!("가\u{00A0}{smile}")),
            ("가:)", "가:)".to_owned()),
            ("\\:)", "\\:)".to_owned()),
            ("<3", heart.to_owned()),
            ("hi <3", format!("hi {heart}")),
            ("♡", heart.to_owned()),
            ("", String::new()),
        ];
        for (input, expected) in cases {
            assert_eq!(convert_emoticons_to_emoji(input), expected, "input={input:?}");
        }
    }

    #[test]
    fn keeps_code_spans_and_markdown_links_protected() {
        let smile = emoji("slight_smile");
        let heart = emoji("heart");
        let cases = [
            (":)", smile.to_owned()),
            ("`: )` :)", format!("`: )` {smile}")),
            ("`: )`", "`: )`".to_owned()),
            ("``: )`` :)", format!("``: )`` {smile}")),
            ("``:)`", "``:)`".to_owned()),
            ("` :)", format!("` {smile}")),
            ("[a](u) :)", format!("[a](u) {smile}")),
            ("[a :)](u) :)", format!("[a :)](u) {smile}")),
            ("![x](u:) :)", format!("![x](u:) {smile}")),
            ("[a\\]b](u(1)) :)", format!("[a\\]b](u(1)) {smile}")),
            ("[a](u <3", format!("[a](u {heart}")),
            ("[a](u :)", "[a](u :)".to_owned()),
        ];
        for (input, expected) in cases {
            assert_eq!(convert_emoticons_to_emoji(input), expected, "input={input:?}");
        }
    }

    #[test]
    fn keeps_urls_protected() {
        let smile = emoji("slight_smile");
        let cases = [
            ("http://example.com/:)", "http://example.com/:)".to_owned()),
            ("https://example.com/a :)", format!("https://example.com/a {smile}")),
            ("https://example.com :)", format!("https://example.com {smile}")),
            ("[link](http://example.com/:) :)", format!("[link](http://example.com/:) {smile}")),
            ("fluxer://a/:)", "fluxer://a/:)".to_owned()),
            ("fluxer:x :)", format!("fluxer:x {smile}")),
        ];
        for (input, expected) in cases {
            assert_eq!(convert_emoticons_to_emoji(input), expected, "input={input:?}");
        }
    }
}
