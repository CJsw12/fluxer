//! Connection banner (official `ConnectionNagbar` + `useConnectionNotice`).
//!
//! A neutral nagbar at the top of the window: "Connection lost. Reconnecting…"
//! once the client has loaded and the gateway drops, and "Connection issues?"
//! when the first connection is stalled for 3 s or the gateway closed for good.

use std::time::Duration;

use gpui_kit::{AnyElement, FontWeight, div, prelude::*, px};

use super::l10n;
use crate::backend::GatewayStatus;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;

/// `BOOT_NOTICE_DELAY_MS` in `useConnectionNotice.ts`.
pub(crate) const BOOT_NOTICE_DELAY: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionNotice {
    /// Booting is slower than usual, or the gateway gave up.
    Issues,
    /// The gateway dropped after the app had loaded; it keeps retrying.
    Lost,
}

/// Which banner (if any) the gateway state calls for.
/// `ever_ready` is true once a READY has been seen; `boot_elapsed` is the time
/// since the first connection attempt.
pub(crate) fn notice_for(status: &GatewayStatus, ever_ready: bool, boot_elapsed: Duration) -> Option<ConnectionNotice> {
    match status {
        GatewayStatus::Ready => None,
        GatewayStatus::Closed { .. } => Some(ConnectionNotice::Issues),
        GatewayStatus::Connecting | GatewayStatus::Reconnecting { .. } if ever_ready => Some(ConnectionNotice::Lost),
        GatewayStatus::Connecting | GatewayStatus::Reconnecting { .. } => {
            (boot_elapsed >= BOOT_NOTICE_DELAY).then_some(ConnectionNotice::Issues)
        }
    }
}

impl ConnectionNotice {
    fn message(self) -> &'static str {
        match self {
            Self::Issues => "Connection issues?",
            Self::Lost => "Connection lost. Reconnecting…",
        }
    }
}

/// Neutral nagbar (`Nagbar.module.css` desktop: 36px min height, 14px/600, 4px 8px padding).
pub(crate) fn render(theme: &Theme, notice: ConnectionNotice) -> AnyElement {
    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .min_h(px(36.))
        .px(px(8.))
        .py(px(4.))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .bg(theme.nagbar_neutral)
        .text_color(theme.on_fill)
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .debug_selector(|| "connection-nagbar".to_owned())
        .flx("app.app-layout.nagbars.connection-nagbar")
        .child(l10n::tr(notice.message()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EARLY: Duration = Duration::from_millis(2_900);
    const LATE: Duration = Duration::from_secs(3);

    #[test]
    fn connected_shows_nothing() {
        assert_eq!(notice_for(&GatewayStatus::Ready, true, LATE), None);
        assert_eq!(notice_for(&GatewayStatus::Ready, false, LATE), None);
    }

    #[test]
    fn boot_notice_waits_three_seconds() {
        assert_eq!(notice_for(&GatewayStatus::Connecting, false, EARLY), None);
        assert_eq!(notice_for(&GatewayStatus::Connecting, false, LATE), Some(ConnectionNotice::Issues));
        let retrying = GatewayStatus::Reconnecting { attempt: 2 };
        assert_eq!(notice_for(&retrying, false, EARLY), None);
        assert_eq!(notice_for(&retrying, false, LATE), Some(ConnectionNotice::Issues));
    }

    #[test]
    fn loaded_client_shows_lost_immediately() {
        let retrying = GatewayStatus::Reconnecting { attempt: 1 };
        assert_eq!(notice_for(&retrying, true, Duration::ZERO), Some(ConnectionNotice::Lost));
        assert_eq!(notice_for(&GatewayStatus::Connecting, true, Duration::ZERO), Some(ConnectionNotice::Lost));
    }

    #[test]
    fn closed_gateway_shows_issues_at_once() {
        let closed = GatewayStatus::Closed { reason: "auth".into() };
        assert_eq!(notice_for(&closed, true, Duration::ZERO), Some(ConnectionNotice::Issues));
        assert_eq!(notice_for(&closed, false, Duration::ZERO), Some(ConnectionNotice::Issues));
    }
}
