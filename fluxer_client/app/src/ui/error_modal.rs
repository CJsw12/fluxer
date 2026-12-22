//! Small error modals the official client shows for failed message actions
//! (`GenericErrorModal` → `ConfirmModal size='small'`, no footer buttons on desktop; the header X
//! closes it): `MessageSendFailedModal`, `MessageEditTooQuickModal`, `PinFailedModal`.

use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Escape;
use gpui_kit::{AnyElement, Context, FocusHandle, FontWeight, div, prelude::*, px};

use crate::backend::ErrorModalKind;
use crate::client_view::ClientView;
use crate::css_generated::modal as modal_css;
use crate::icons::AppIcon;
use crate::theme::Theme;
use crate::ui::overlay::Overlay;
use crate::ui::{l10n, overlay};

pub const CONTEXT: &str = "ErrorModal";

pub struct ErrorModal {
    pub title: String,
    pub body: String,
    pub focus: FocusHandle,
    /// `MessageDebugModal`: `body` is pretty JSON shown in a large, scrollable monospace block.
    pub debug: bool,
    /// Optional lowered markdown AST dump with parse timing for `MessageDebugModal`'s "Message AST" tab.
    pub ast_body: Option<String>,
    /// True when `MessageDebugModal` is showing the "Message AST" tab.
    pub show_ast: bool,
}

/// Official `formatRateLimitDuration`: whole seconds below a minute, else minutes (and seconds).
pub fn format_rate_limit_duration(retry_after_secs: u64) -> String {
    let total = retry_after_secs.max(1);
    let unit = |n: u64, one: &str, other: &str| format!("{n} {}", if n == 1 { one } else { other });
    if total < 60 {
        return unit(total, "second", "seconds");
    }
    let (minutes, seconds) = (total / 60, total % 60);
    if seconds == 0 {
        unit(minutes, "minute", "minutes")
    } else {
        format!("{} and {}", unit(minutes, "minute", "minutes"), unit(seconds, "second", "seconds"))
    }
}

/// Official title and body of the modal for `kind`.
pub fn texts(kind: &ErrorModalKind) -> (String, String) {
    match kind {
        ErrorModalKind::SendFailed { attachments } => (
            l10n::tr("Your message didn't send"),
            if *attachments {
                l10n::tr("One or more attachments couldn't be read or uploaded. The file may have been moved or deleted. Add it again and retry.")
            } else {
                l10n::tr("Try sending your message again.")
            },
        ),
        ErrorModalKind::EditTooQuick { retry_after_secs } | ErrorModalKind::SendTooQuick { retry_after_secs } => (
            if matches!(kind, ErrorModalKind::SendTooQuick { .. }) {
                l10n::tr("You're sending messages too quickly")
            } else {
                l10n::tr("You're editing messages too quickly")
            },
            match retry_after_secs {
                Some(secs) => l10n::tr_args(
                    "You're being rate limited. Wait {duration} before trying again.",
                    &[("duration", &format_rate_limit_duration(*secs))],
                ),
                None => l10n::tr("Slow down and wait a moment before trying again."),
            },
        ),
        ErrorModalKind::PinFailed { unpin, dm_restricted } => (
            if *unpin { l10n::tr("Failed to unpin message") } else { l10n::tr("Failed to pin message") },
            if *dm_restricted {
                l10n::tr("You cannot interact with this user right now.")
            } else {
                l10n::tr("Something went wrong. Try again later.")
            },
        ),
        ErrorModalKind::EntranceSoundLibraryFull { max } => (
            l10n::tr("Entrance sound library full"),
            l10n::tr_args("Library full ({max} sounds max). Delete one before adding another.", &[("max", &max.to_string())]),
        ),
        ErrorModalKind::EntranceSoundRejected { too_large } => (
            l10n::tr("Invalid audio file"),
            if *too_large {
                l10n::tr_args(
                    "Entrance sound files must be {limit} or less.",
                    &[("limit", &crate::ui::media_viewer::format_file_size_narrow(crate::ui::entrance_sound::MAX_BYTES as u64))],
                )
            } else {
                l10n::tr("Unsupported audio file.")
            },
        ),
        ErrorModalKind::TooManyAttachments { max } => (
            l10n::tr("Whoa, this is heavy"),
            l10n::tr_args(
                "{count, plural, one {You can only upload # file at a time. Try again with fewer files.} other {You can only upload # files at a time. Try again with fewer files.}}",
                &[("count", &max.to_string())],
            ),
        ),
        ErrorModalKind::FileSizeTooLarge { limit, files } => {
            let formatted = crate::ui::media_viewer::format_file_size_narrow(*limit);
            let max = &[("maxSizeFormatted", formatted.as_str())];
            let body = match files {
                None => l10n::tr_args(
                    "One or more files you're trying to upload exceed the maximum size limit of {maxSizeFormatted} per file.",
                    max,
                ),
                Some(n) if *n > 1 => l10n::tr_args(
                    "Some files you're trying to upload exceed the maximum size limit of {maxSizeFormatted} per file.",
                    max,
                ),
                Some(_) => l10n::tr_args(
                    "The file you're trying to upload exceeds the maximum size limit of {maxSizeFormatted}.",
                    max,
                ),
            };
            // No premium upsell here: the instance-admin variant of the official modal.
            (l10n::tr("File size too large"), format!("{body} {}", l10n::tr("This limit is configured by your instance administrator.")))
        }
    }
}

impl ClientView {
    /// Opens the error modal for `kind` once the window is available. Skipped while another overlay
    /// is open (the failure then only reaches the failed row / toast), except that Settings keeps
    /// running underneath the kinds that stack over it (`overlay_parent`).
    pub(crate) fn open_error_modal(&mut self, kind: ErrorModalKind, cx: &mut Context<Self>) {
        let stack = kind.stacks_over_settings();
        if self.overlay.is_open() && !(stack && matches!(self.overlay, Overlay::Settings(_))) {
            return;
        }
        let (view, handle) = (cx.weak_entity(), self.window_handle);
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let over_settings = stack && matches!(this.overlay, Overlay::Settings(_));
                    if this.overlay.is_open() && !over_settings {
                        return;
                    }
                    let (title, body) = texts(&kind);
                    let focus = cx.focus_handle();
                    let modal = Overlay::ErrorModal(ErrorModal {
                        title,
                        body,
                        focus: focus.clone(),
                        debug: false,
                        ast_body: None,
                        show_ast: false,
                    });
                    let prev = std::mem::replace(&mut this.overlay, modal);
                    if over_settings {
                        this.overlay_parent = Some(prev);
                    }
                    window.focus(&focus, cx);
                    cx.notify();
                });
            });
        });
    }
}

impl ClientView {
    /// Developer mode "Debug message" (`MessageDebugModal.tsx`): message record JSON and lowered markdown AST with parse timing.
    #[inline(never)]
    pub(crate) fn open_message_debug_modal(
        &mut self,
        channel_id: fluxer_client_core::state::Snowflake,
        message_id: fluxer_client_core::state::Snowflake,
        cx: &mut Context<Self>,
    ) {
        let (body, ast_body) = {
            let state = self.backend.state();
            match state.messages.message(channel_id, message_id) {
                Some(message) => {
                    let json_body = serde_json::to_string_pretty(message)
                        .unwrap_or_else(|_| l10n::tr("Unable to serialize data"));
                    let time_fmt = fluxer_client_markdown::TimeFormat::local(crate::format::resolve_hour12());
                    let started = std::time::Instant::now();
                    let doc = fluxer_client_markdown::parse(
                        &message.content,
                        &fluxer_client_markdown::LowerOptions {
                            context: fluxer_client_markdown::MarkdownContext::StandardWithJumbo,
                            resolver: &fluxer_client_markdown::NoMentions,
                            media_endpoint: None,
                            time: &time_fmt,
                            disable_animated_emoji: false,
                        },
                    );
                    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let ast = format!("Parse time: {elapsed_ms:.3} ms\n\n{doc:#?}");
                    (json_body, Some(ast))
                }
                None => (l10n::tr("No data available"), None),
            }
        };
        let (view, handle) = (cx.weak_entity(), self.window_handle);
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let focus = cx.focus_handle();
                    this.overlay = Overlay::ErrorModal(ErrorModal {
                        title: l10n::tr("Message debug"),
                        body,
                        focus: focus.clone(),
                        debug: true,
                        ast_body,
                        show_ast: false,
                    });
                    window.focus(&focus, cx);
                    cx.notify();
                });
            });
        });
    }
}

pub fn render(modal: &ErrorModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let content = div()
        .id("error-modal")
        .key_context(CONTEXT)
        .track_focus(&modal.focus)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .debug_selector(|| "error-modal-title".to_owned())
                        .text_lg()
                        .font_weight(FontWeight::BOLD)
                        .child(modal.title.clone()),
                )
                .child(
                    Button::new("error-modal-close")
                        .ghost()
                        .small()
                        .icon(AppIcon::X)
                        .accessibility_label(l10n::tr("Close"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                ),
        )
        .child(if modal.debug {
            let displayed = if modal.show_ast {
                modal.ast_body.as_deref().unwrap_or(&modal.body).to_owned()
            } else {
                modal.body.clone()
            };
            let tabs = modal.ast_body.is_some().then(|| {
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "debug-modal-tab-json".to_owned()).child(
                            Button::new("debug-modal-tab-json")
                                .ghost()
                                .small()
                                .selected(!modal.show_ast)
                                .label(l10n::tr("Message JSON"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Overlay::ErrorModal(m) = &mut this.overlay {
                                        m.show_ast = false;
                                        cx.notify();
                                    }
                                })),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "debug-modal-tab-ast".to_owned()).child(
                            Button::new("debug-modal-tab-ast")
                                .ghost()
                                .small()
                                .selected(modal.show_ast)
                                .label(l10n::tr("Message AST"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Overlay::ErrorModal(m) = &mut this.overlay {
                                        m.show_ast = true;
                                        cx.notify();
                                    }
                                })),
                        ),
                    )
            });
            div()
                .flex()
                .flex_col()
                .gap_2()
                .children(tabs)
                .child(
                    div()
                        .id("error-modal-debug-body")
                        .debug_selector(|| "error-modal-debug-body".to_owned())
                        .max_h(px(480.))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(px(8.))
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border)
                        .font_family("Consolas")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(displayed),
                )
                .into_any_element()
        } else {
            div()
                .debug_selector(|| "error-modal-body".to_owned())
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(modal.body.clone())
                .into_any_element()
        });

    let view = cx.weak_entity();
    let size = if modal.debug { overlay::ModalSize::Large } else { overlay::ModalSize::Small };
    overlay::modal_centered(content, size, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_duration_matches_official_plural_forms() {
        assert_eq!(format_rate_limit_duration(0), "1 second");
        assert_eq!(format_rate_limit_duration(5), "5 seconds");
        assert_eq!(format_rate_limit_duration(60), "1 minute");
        assert_eq!(format_rate_limit_duration(125), "2 minutes and 5 seconds");
    }

    #[test]
    fn official_texts_per_kind() {
        let (title, body) = texts(&ErrorModalKind::PinFailed { unpin: true, dm_restricted: true });
        assert_eq!(title, "Failed to unpin message");
        assert_eq!(body, "You cannot interact with this user right now.");
        let (_, body) = texts(&ErrorModalKind::EditTooQuick { retry_after_secs: Some(3) });
        let (send_title, send_body) = texts(&ErrorModalKind::SendTooQuick { retry_after_secs: Some(3) });
        assert_eq!(send_title, "You're sending messages too quickly");
        assert_eq!(send_body, body);
        assert_eq!(body, "You're being rate limited. Wait 3 seconds before trying again.");
        let (_, body) = texts(&ErrorModalKind::SendFailed { attachments: false });
        assert_eq!(body, "Try sending your message again.");
        let (title, body) = texts(&ErrorModalKind::EntranceSoundLibraryFull { max: 8 });
        assert_eq!(title, "Entrance sound library full");
        assert_eq!(body, "Library full (8 sounds max). Delete one before adding another.");
        let (title, body) = texts(&ErrorModalKind::EntranceSoundRejected { too_large: true });
        assert_eq!(title, "Invalid audio file");
        assert_eq!(body, "Entrance sound files must be 1MB or less.");
        let (_, body) = texts(&ErrorModalKind::EntranceSoundRejected { too_large: false });
        assert_eq!(body, "Unsupported audio file.");
    }
}
