//! Small error modals the official client shows for failed message actions
//! (`GenericErrorModal` → `ConfirmModal size='small'`, no footer buttons on desktop; the header X
//! closes it): `MessageSendFailedModal`, `MessageEditTooQuickModal`, `PinFailedModal`.

use gpui_kit::component::Sizable as _;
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
        ErrorModalKind::EditTooQuick { retry_after_secs } => (
            l10n::tr("You're editing messages too quickly"),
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
    }
}

impl ClientView {
    /// Opens the error modal for `kind` once the window is available. Skipped while another overlay
    /// is open (the failure then only reaches the failed row / toast).
    pub(crate) fn open_error_modal(&mut self, kind: ErrorModalKind, cx: &mut Context<Self>) {
        if self.overlay.is_open() {
            return;
        }
        let (view, handle) = (cx.weak_entity(), self.window_handle);
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.overlay.is_open() {
                        return;
                    }
                    let (title, body) = texts(&kind);
                    let focus = cx.focus_handle();
                    this.overlay = Overlay::ErrorModal(ErrorModal { title, body, focus: focus.clone(), debug: false });
                    window.focus(&focus, cx);
                    cx.notify();
                });
            });
        });
    }
}

impl ClientView {
    /// Developer mode "Debug message" (`MessageDebugModal.tsx`): the message record as JSON.
    /// TODO(backlog): the official modal also has a "Message AST" tab with parse timings.
    #[inline(never)]
    pub(crate) fn open_message_debug_modal(
        &mut self,
        channel_id: fluxer_client_core::state::Snowflake,
        message_id: fluxer_client_core::state::Snowflake,
        cx: &mut Context<Self>,
    ) {
        let body = {
            let state = self.backend.state();
            match state.messages.message(channel_id, message_id) {
                Some(message) => serde_json::to_string_pretty(message)
                    .unwrap_or_else(|_| l10n::tr("Unable to serialize data")),
                None => l10n::tr("No data available"),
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
                .child(modal.body.clone())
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
        assert_eq!(body, "You're being rate limited. Wait 3 seconds before trying again.");
        let (_, body) = texts(&ErrorModalKind::SendFailed { attachments: false });
        assert_eq!(body, "Try sending your message again.");
    }
}
