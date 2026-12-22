//! Slash command autocomplete catalog, parameter bar, and client-side command expansion.
//!
//! Server application commands require the backend command registry specification
//! (`TODO(backlog): server application command execution`). Client-side text commands
//! (`/shrug`, `/tableflip`, `/unflip`, `/me`, `/spoiler`) expand locally on send.

use gpui_kit::{AnyElement, FontWeight, div, prelude::*, px};

use crate::theme::Theme;
use crate::ui::autocomplete::{Suggestion, SuggestionKind};
use crate::ui::composer_text::Insert;
use crate::ui::l10n;

/// Definition of a slash command offered in autocomplete and the parameter bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommandDef {
    pub name: &'static str,
    pub description: &'static str,
    pub param_name: &'static str,
    pub param_required: bool,
}

pub const BUILTIN_COMMANDS: &[SlashCommandDef] = &[
    SlashCommandDef {
        name: "shrug",
        description: "Append ¯\\_(ツ)_/¯ to your message",
        param_name: "message",
        param_required: false,
    },
    SlashCommandDef {
        name: "tableflip",
        description: "Append (╯°□°)╯︵ ┻━┻ to your message",
        param_name: "message",
        param_required: false,
    },
    SlashCommandDef {
        name: "unflip",
        description: "Append ┬─┬ノ( º _ ºノ) to your message",
        param_name: "message",
        param_required: false,
    },
    SlashCommandDef {
        name: "me",
        description: "Send your message in italics",
        param_name: "message",
        param_required: true,
    },
    SlashCommandDef {
        name: "spoiler",
        description: "Mark your message as a spoiler",
        param_name: "message",
        param_required: true,
    },
];

/// Returns the query after a leading `/` when typing a command name at the start
/// of the composer (before the first whitespace).
pub fn command_query(text_before_cursor: &str) -> Option<&str> {
    let rest = text_before_cursor.strip_prefix('/')?;
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

/// Matching slash command suggestions for `query` (prefix matches first, then substring).
pub fn command_suggestions(query: &str) -> Vec<Suggestion> {
    let q = query.to_lowercase();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for cmd in BUILTIN_COMMANDS {
        let name_lower = cmd.name.to_lowercase();
        let item = Suggestion {
            kind: SuggestionKind::Command,
            label: format!("/{}", cmd.name),
            detail: Some(cmd.description.to_owned()),
            icon: Some("/".to_owned()),
            insert: Insert::Text(format!("/{}", cmd.name)),
            emoji_key: None,
            sticker: None,
        };
        if name_lower.starts_with(&q) {
            prefix.push(item);
        } else if name_lower.contains(&q) {
            contains.push(item);
        }
    }
    prefix.extend(contains);
    prefix
}

/// Returns the active command definition when the composer starts with `/<name> `.
pub fn active_command(text: &str) -> Option<&'static SlashCommandDef> {
    let rest = text.strip_prefix('/')?;
    let (name, _args) = rest.split_once(' ')?;
    BUILTIN_COMMANDS.iter().find(|cmd| cmd.name.eq_ignore_ascii_case(name))
}

/// Expands a client-side slash command into outgoing message text.
/// Returns `Ok(Some(expanded))` when expanded, `Ok(None)` when not a client command,
/// or `Err(reason)` when a required argument is missing.
pub fn expand_client_command(text: &str) -> Result<Option<String>, &'static str> {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix('/') else {
        return Ok(None);
    };
    let (name, arg) = match rest.split_once(char::is_whitespace) {
        Some((n, a)) => (n, a.trim()),
        None => (rest, ""),
    };
    let Some(cmd) = BUILTIN_COMMANDS.iter().find(|c| c.name.eq_ignore_ascii_case(name)) else {
        // TODO(backlog): Server application command execution once backend spec is available.
        return Ok(None);
    };
    if cmd.param_required && arg.is_empty() {
        return Err("This command requires a message.");
    }
    let out = match cmd.name {
        "shrug" => {
            if arg.is_empty() {
                "¯\\_(ツ)_/¯".to_owned()
            } else {
                format!("{arg} ¯\\_(ツ)_/¯")
            }
        }
        "tableflip" => {
            if arg.is_empty() {
                "(╯°□°)╯︵ ┻━┻".to_owned()
            } else {
                format!("{arg} (╯°□°)╯︵ ┻━┻")
            }
        }
        "unflip" => {
            if arg.is_empty() {
                "┬─┬ノ( º _ ºノ)".to_owned()
            } else {
                format!("{arg} ┬─┬ノ( º _ ºノ)")
            }
        }
        "me" => format!("*{arg}*"),
        "spoiler" => format!("||{arg}||"),
        _ => return Ok(None),
    };
    Ok(Some(out))
}

/// Renders the parameter hint bar above the composer when a slash command is active
/// (`SlashCommandParamBar`).
pub fn render_param_bar(cmd: &SlashCommandDef, theme: &Theme) -> AnyElement {
    let req_label = if cmd.param_required { l10n::tr("required") } else { l10n::tr("optional") };
    div()
        .id("slash-command-param-bar")
        .debug_selector(|| "slash-command-param-bar".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .rounded_t(px(8.))
        .bg(theme.background_secondary)
        .border_b_1()
        .border_color(theme.border)
        .text_xs()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(format!("/{}", cmd.name)),
        )
        .child(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(theme.muted)
                .text_color(theme.foreground)
                .child(format!("{}: {req_label}", cmd.param_name)),
        )
        .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(cmd.description))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_query_only_at_start_without_space() {
        assert_eq!(command_query("/"), Some(""));
        assert_eq!(command_query("/shr"), Some("shr"));
        assert_eq!(command_query("/shrug hi"), None);
        assert_eq!(command_query("hello /shrug"), None);
    }

    #[test]
    fn command_suggestions_filters_and_ranks_prefix_first() {
        let all = command_suggestions("");
        assert_eq!(all.len(), BUILTIN_COMMANDS.len());
        let flip = command_suggestions("flip");
        assert_eq!(flip.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), vec!["/tableflip", "/unflip"]);
        let sh = command_suggestions("sh");
        assert_eq!(sh.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), vec!["/shrug"]);
    }

    #[test]
    fn expand_client_commands() {
        assert_eq!(expand_client_command("/shrug"), Ok(Some("¯\\_(ツ)_/¯".to_owned())));
        assert_eq!(expand_client_command("/shrug ok"), Ok(Some("ok ¯\\_(ツ)_/¯".to_owned())));
        assert_eq!(expand_client_command("/me waves"), Ok(Some("*waves*".to_owned())));
        assert_eq!(expand_client_command("/spoiler secret"), Ok(Some("||secret||".to_owned())));
        assert!(expand_client_command("/me").is_err());
        assert_eq!(expand_client_command("/unknown foo"), Ok(None));
        assert_eq!(expand_client_command("plain text"), Ok(None));
    }
}
