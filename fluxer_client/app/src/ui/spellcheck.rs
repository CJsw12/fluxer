//! Spellcheck for the composer (official `Spellcheck.ts` + `TextareaContextMenu.tsx`): finds a misspelled word,
//! lists up to six suggestions and adds words to the dictionary through the Windows `ISpellChecker` API.
//!
//! All COM calls live in the private `native` module (the only `unsafe`); everything exposed here is safe.
//! The checker is bound to the UI thread (apartment), so it is cached per thread.
//! The on/off switch, engine, auto-detect and the personal dictionary live in the server `spellcheck` synced
//! preference (`UserSettingsPatch::spellcheck`); personal words are never written to the OS user dictionary.
//! TODO(backlog): inline underlines need a text-widget hook in gpui-kit.

use std::ops::Range;

use fluxer_client_core::rest::SpellcheckPrefs;

/// Suggestions shown in the context menu (`TextareaContextMenu`: `suggestions.slice(0, 6)`).
pub const MAX_SUGGESTIONS: usize = 6;

/// A misspelled word in the composer text: its UTF-8 byte range, the word and its suggestions.
#[derive(Debug, Clone, PartialEq)]
pub struct Misspelling {
    pub range: Range<usize>,
    pub word: String,
    pub suggestions: Vec<String>,
    /// The word is in the personal dictionary (the menu offers `Remove from dictionary`).
    pub in_personal: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_alphabetic() || c == '\''
}

/// Byte range of the word touching `cursor` (inside it or right after its last letter).
/// Mentions, channels, emoji codes, URLs and tokens with digits are not checked.
pub fn word_range_at(text: &str, cursor: usize) -> Option<Range<usize>> {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let start = text[..cursor]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word_char(*c))
        .last()
        .map_or(cursor, |(i, _)| i);
    let end = cursor
        + text[cursor..].char_indices().find(|(_, c)| !is_word_char(*c)).map_or(text.len() - cursor, |(i, _)| i);
    let word = text.get(start..end)?.trim_matches('\'');
    // The OS checker has no Korean/CJK dictionary (it falls back to en-US): only Latin-script words are checked.
    if word.is_empty() || word.chars().any(|c| c as u32 > 0x24F) {
        return None;
    }
    let start = start + text[start..end].find(word)?;
    let end = start + word.len();
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    let skipped = before.is_some_and(|c| matches!(c, '@' | '#' | ':' | '/' | '<' | '\\' | '.' | '-' | '_') || c.is_alphanumeric())
        || after.is_some_and(|c| matches!(c, ':' | '>' | '/' | '_') || c.is_numeric());
    (!skipped).then_some(start..end)
}

/// The misspelled word at `cursor` with its suggestions, if spellcheck is on and the OS has a dictionary.
/// A word from the personal dictionary is reported as correct, but returned (`in_personal`) so it can be removed.
pub fn misspelling_at(text: &str, cursor: usize, prefs: &SpellcheckPrefs) -> Option<Misspelling> {
    if !prefs.enabled {
        return None;
    }
    let range = word_range_at(text, cursor)?;
    let word = text.get(range.clone())?.to_owned();
    let in_personal = prefs.personal_dictionary.iter().any(|w| *w == word);
    if !in_personal && !native::is_misspelled(&word) {
        return None;
    }
    let suggestions = if in_personal { Vec::new() } else { native::suggest(&word, MAX_SUGGESTIONS) };
    Some(Misspelling { range, word, suggestions, in_personal })
}

#[cfg(windows)]
mod native {
    use std::cell::RefCell;

    use windows::Win32::Globalization::{GetUserDefaultLocaleName, ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };
    use windows::core::{PCWSTR, PWSTR};

    thread_local! {
        static CHECKER: RefCell<Option<Option<ISpellChecker>>> = const { RefCell::new(None) };
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn user_locale() -> Option<String> {
        let mut buf = [0u16; 85];
        // SAFETY: `buf` is a valid writable buffer; the call only writes at most `buf.len()` code units.
        let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
        (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]))
    }

    /// First supported language of the user locale, then `en-US`.
    #[inline(never)]
    fn create_checker() -> Option<ISpellChecker> {
        // SAFETY: plain COM activation on the calling thread; a changed-mode result only means COM is already up.
        let factory: ISpellCheckerFactory = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?
        };
        for tag in user_locale().into_iter().chain(["en-US".to_owned()]) {
            let wtag = wide(&tag);
            // SAFETY: `wtag` is NUL-terminated and outlives both calls.
            unsafe {
                if factory.IsSupported(PCWSTR(wtag.as_ptr())).is_ok_and(|b| b.as_bool())
                    && let Ok(checker) = factory.CreateSpellChecker(PCWSTR(wtag.as_ptr()))
                {
                    return Some(checker);
                }
            }
        }
        None
    }

    fn with_checker<R>(f: impl FnOnce(&ISpellChecker) -> Option<R>) -> Option<R> {
        CHECKER.with(|cell| {
            let mut slot = cell.borrow_mut();
            let checker = slot.get_or_insert_with(create_checker);
            f(checker.as_ref()?)
        })
    }

    pub fn is_misspelled(word: &str) -> bool {
        with_checker(|checker| {
            let wword = wide(word);
            // SAFETY: `wword` is NUL-terminated and outlives the call; the returned enumerator is owned COM.
            let errors = unsafe { checker.Check(PCWSTR(wword.as_ptr())) }.ok()?;
            let mut error = None;
            // SAFETY: `error` is a valid out slot; S_FALSE leaves it empty (no more errors).
            let hr = unsafe { errors.Next(&mut error) };
            Some(hr.is_ok() && error.is_some())
        })
        .unwrap_or(false)
    }

    #[inline(never)]
    pub fn suggest(word: &str, max: usize) -> Vec<String> {
        with_checker(|checker| {
            let wword = wide(word);
            // SAFETY: `wword` is NUL-terminated and outlives the call.
            let list = unsafe { checker.Suggest(PCWSTR(wword.as_ptr())) }.ok()?;
            let mut out = Vec::new();
            while out.len() < max {
                let mut item = [PWSTR::null()];
                let mut fetched = 0u32;
                // SAFETY: `item` holds one slot; every string returned by `Next` is CoTaskMem-allocated and freed below.
                unsafe {
                    let hr = list.Next(&mut item, Some(&mut fetched));
                    if hr.is_err() || fetched == 0 || item[0].is_null() {
                        break;
                    }
                    if let Ok(s) = item[0].to_string() {
                        out.push(s);
                    }
                    CoTaskMemFree(Some(item[0].0 as *const _));
                }
            }
            Some(out)
        })
        .unwrap_or_default()
    }
}

#[cfg(not(windows))]
mod native {
    pub fn is_misspelled(_word: &str) -> bool {
        false
    }

    pub fn suggest(_word: &str, _max: usize) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_range_finds_the_word_at_or_before_the_cursor() {
        assert_eq!(word_range_at("hello wrld", 10), Some(6..10));
        assert_eq!(word_range_at("hello wrld", 8), Some(6..10));
        assert_eq!(word_range_at("hello wrld", 5), Some(0..5));
        assert_eq!(word_range_at("hello ", 6), None);
        assert_eq!(word_range_at("", 0), None);
    }

    #[test]
    fn word_range_skips_mentions_urls_and_tokens_with_digits() {
        assert_eq!(word_range_at("hi @alice", 9), None);
        assert_eq!(word_range_at("see #general", 12), None);
        assert_eq!(word_range_at(":smile:", 6), None);
        assert_eq!(word_range_at("abc123", 3), None);
        assert_eq!(word_range_at("a.b", 3), None);
    }

    #[test]
    fn word_range_trims_quotes_and_handles_wide_chars() {
        assert_eq!(word_range_at("'quoted' x", 8), Some(1..7));
        assert_eq!(word_range_at("안녕 wrld", 11), Some(7..11));
        assert_eq!(word_range_at("안녕 wrld", 6), None);
    }

    /// Needs the Windows spell checker with an `en-US` dictionary; passes vacuously when none is installed.
    #[test]
    fn os_checker_flags_typos_and_suggests() {
        let prefs = SpellcheckPrefs::default();
        let Some(miss) = misspelling_at("hello wrld", 10, &prefs) else {
            eprintln!("spellcheck: no OS dictionary or word accepted");
            return;
        };
        assert_eq!(miss.word, "wrld");
        assert_eq!(miss.range, 6..10);
        assert!(miss.suggestions.len() <= MAX_SUGGESTIONS);
        assert!(misspelling_at("hello world", 11, &prefs).is_none());
        let personal = SpellcheckPrefs { personal_dictionary: vec!["wrld".to_owned()], ..SpellcheckPrefs::default() };
        let known = misspelling_at("hello wrld", 10, &personal).unwrap();
        assert!(known.in_personal && known.suggestions.is_empty());
        let off = SpellcheckPrefs { enabled: false, ..SpellcheckPrefs::default() };
        assert!(misspelling_at("hello wrld", 10, &off).is_none());
        eprintln!("spellcheck suggestions: {:?}", miss.suggestions);
    }
}
