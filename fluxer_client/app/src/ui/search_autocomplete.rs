//! Search filter autocomplete popup (`useMessageSearchAutocomplete.ts`,
//! `MessageSearchBar.module.css`, `FilterOption.tsx`).

use chrono::Local;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, SharedString, div, px};

use crate::client_view::ClientView;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::parity_probe::FlxExt as _;
use crate::ui::search_panel::SearchPanelState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSuggestion {
    pub label: SharedString,
    pub description: SharedString,
    /// Full replacement for the active trailing token (with trailing space if complete).
    pub insert: String,
    /// Keeps popup open after inserting (true for filter key prefixes like `from:`).
    pub keep_open: bool,
}

const FILTER_KEYS: &[(&str, &str)] = &[
    ("from:", "from a specific user"),
    ("mentions:", "mentions a specific user"),
    ("in:", "in a specific channel"),
    ("has:", "link, embed, file, image, video, sound"),
    ("before:", "before a specific date (YYYY-MM-DD)"),
    ("after:", "after a specific date (YYYY-MM-DD)"),
    ("during:", "during a specific date (YYYY-MM-DD)"),
    ("pinned:", "true or false"),
];

const HAS_VALUES: &[&str] = &["image", "video", "file", "link", "embed", "sound", "sticker", "poll", "snapshot"];

/// Computes autocomplete suggestions for the trailing token of `raw`.
pub fn suggestions_for(view: &ClientView, raw: &str) -> Vec<SearchSuggestion> {
    let trailing_space = raw.ends_with(char::is_whitespace);
    let token = if trailing_space {
        ""
    } else {
        raw.split_whitespace().last().unwrap_or("")
    };
    let lower = token.to_ascii_lowercase();
    let guild_id = view.current_guild_id();
    let in_guild = guild_id.is_some();

    // Value suggestions when the user typed a known filter prefix.
    for prefix in ["from:", "-from:", "mentions:", "-mentions:"] {
        if let Some(query) = lower.strip_prefix(prefix) {
            let q = query.trim_start_matches('@');
            let state = view.backend.state();
            let mut out = Vec::new();
            if prefix.contains("mentions:") {
                for special in ["everyone", "here"] {
                    if q.is_empty() || special.starts_with(q) {
                        out.push(SearchSuggestion {
                            label: format!("@{special}").into(),
                            description: l10n::tr("Mention").into(),
                            insert: format!("{prefix}{special} "),
                            keep_open: false,
                        });
                    }
                }
            }
            let mut seen = std::collections::BTreeSet::new();
            if let Some(members) = guild_id.and_then(|g| state.members.get(&g)) {
                for m in members.values() {
                    let uname = &m.user.username;
                    let nick = m.nick.as_deref().unwrap_or("");
                    if !q.is_empty()
                        && !uname.to_ascii_lowercase().contains(q)
                        && !nick.to_ascii_lowercase().contains(q)
                    {
                        continue;
                    }
                    if seen.insert(m.user.id) {
                        let desc = if !nick.is_empty() && nick != uname {
                            format!("{nick} ({uname})")
                        } else {
                            uname.clone()
                        };
                        out.push(SearchSuggestion {
                            label: uname.clone().into(),
                            description: desc.into(),
                            insert: format!("{prefix}{uname} "),
                            keep_open: false,
                        });
                        if out.len() >= 8 {
                            break;
                        }
                    }
                }
            } else {
                for ch in state.channels.values() {
                    for u in &ch.recipients {
                        if !q.is_empty() && !u.username.to_ascii_lowercase().contains(q) {
                            continue;
                        }
                        if seen.insert(u.id) {
                            out.push(SearchSuggestion {
                                label: u.username.clone().into(),
                                description: u.display_name().to_owned().into(),
                                insert: format!("{prefix}{} ", u.username),
                                keep_open: false,
                            });
                            if out.len() >= 8 {
                                break;
                            }
                        }
                    }
                }
            }
            return out;
        }
    }

    for prefix in ["in:", "-in:"] {
        if let Some(query) = lower.strip_prefix(prefix) {
            let q = query.trim_start_matches('#');
            let state = view.backend.state();
            let mut out = Vec::new();
            for ch in state.channels.values() {
                if ch.guild_id != guild_id || !ch.kind.is_text_based() || ch.kind.is_thread() {
                    continue;
                }
                let Some(name) = ch.name.as_deref() else { continue };
                if !q.is_empty() && !name.to_ascii_lowercase().contains(q) {
                    continue;
                }
                out.push(SearchSuggestion {
                    label: format!("#{name}").into(),
                    description: l10n::tr("Channel").into(),
                    insert: format!("{prefix}{name} "),
                    keep_open: false,
                });
                if out.len() >= 8 {
                    break;
                }
            }
            return out;
        }
    }

    for prefix in ["has:", "-has:"] {
        if let Some(query) = lower.strip_prefix(prefix) {
            return HAS_VALUES
                .iter()
                .filter(|v| query.is_empty() || v.starts_with(query))
                .map(|v| SearchSuggestion {
                    label: (*v).into(),
                    description: format!("{prefix}{v}").into(),
                    insert: format!("{prefix}{v} "),
                    keep_open: false,
                })
                .collect();
        }
    }

    if let Some(query) = lower.strip_prefix("pinned:") {
        return ["true", "false"]
            .into_iter()
            .filter(|v| query.is_empty() || v.starts_with(query))
            .map(|v| SearchSuggestion {
                label: v.into(),
                description: format!("pinned:{v}").into(),
                insert: format!("pinned:{v} "),
                keep_open: false,
            })
            .collect();
    }

    for prefix in ["before:", "after:", "during:", "on:"] {
        if let Some(query) = lower.strip_prefix(prefix) {
            let today = Local::now().format("%Y-%m-%d").to_string();
            let month = Local::now().format("%Y-%m").to_string();
            let year = Local::now().format("%Y").to_string();
            return [
                (today, "Specific day (YYYY-MM-DD)"),
                (month, "Specific month (YYYY-MM)"),
                (year, "Specific year (YYYY)"),
            ]
            .into_iter()
            .filter(|(val, _)| query.is_empty() || val.starts_with(query))
            .map(|(val, desc)| SearchSuggestion {
                label: val.clone().into(),
                description: l10n::tr(desc).into(),
                insert: format!("{prefix}{val} "),
                keep_open: false,
            })
            .collect();
        }
    }

    // Default: suggest filter keys matching the current partial token.
    FILTER_KEYS
        .iter()
        .filter(|(key, _)| *key != "in:" || in_guild)
        .filter(|(key, _)| lower.is_empty() || key.starts_with(&lower))
        .map(|(key, desc)| SearchSuggestion {
            label: (*key).into(),
            description: l10n::tr(desc).into(),
            insert: (*key).to_owned(),
            keep_open: true,
        })
        .collect()
}

/// Replaces the trailing token of `raw` with `replacement`.
pub fn apply_token_replacement(raw: &str, replacement: &str) -> String {
    if raw.is_empty() || raw.ends_with(char::is_whitespace) {
        format!("{raw}{replacement}")
    } else if let Some(idx) = raw.rfind(char::is_whitespace) {
        format!("{}{replacement}", &raw[..=idx])
    } else {
        replacement.to_owned()
    }
}

/// Renders the filter autocomplete popup (`MessageSearchBar.module.css:143-179`).
#[inline(never)]
pub fn render(
    view: &ClientView,
    panel: &SearchPanelState,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Option<AnyElement> {
    if !panel.show_autocomplete {
        return None;
    }
    let raw = panel.input.read(cx).value().to_string();
    let items = suggestions_for(view, &raw);
    if items.is_empty() {
        return None;
    }

    let mut list = div()
        .id("search-autocomplete-popup")
        .debug_selector(|| "search-autocomplete-popup".to_owned())
        .w_full()
        .mt(px(4.))
        .p(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(2.))
        .flx("search.message-search-bar.autocomplete-popover")
        .child(
            div()
                .px(px(8.))
                .py(px(3.))
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Search Options")),
        );

    for (idx, item) in items.into_iter().enumerate() {
        let insert = item.insert.clone();
        let keep_open = item.keep_open;
        list = list.child(
            div()
                .id(("search-filter-opt", idx))
                .debug_selector(move || format!("search-filter-opt-{idx}"))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(5.))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .hover(|s| s.bg(theme.hover_bg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(panel) = this.search.as_mut() {
                        let current = panel.input.read(cx).value().to_string();
                        let next = apply_token_replacement(&current, &insert);
                        panel.show_autocomplete = keep_open;
                        panel.input.update(cx, |input, cx| input.set_value(next, window, cx));
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(item.label),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(item.description),
                ),
        );
    }

    Some(list.into_any_element())
}
