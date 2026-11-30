//! App-level unread badge shown on the taskbar button and the tray icon
//! (`AppBadgeCount.ts` `computeAppBadge`, `UnreadBadge.ts`,
//! `WindowsBadge.ts` `getOverlayIconData`).
//!
//! A badge is `0` (none), [`UNREAD_DOT`] (unread messages without mentions) or
//! a positive count (mentions plus pending friend requests).

use crate::ui::l10n;

/// The "unread, no mentions" badge (`UNREAD_BADGE_DOT`).
pub const UNREAD_DOT: i32 = -1;

/// `computeAppBadge`: mentions and friend requests count; otherwise a dot
/// while something is unread and the unread-message badge is enabled.
pub fn compute(mentions: u32, pending_friend_requests: u32, has_unread: bool, unread_enabled: bool) -> i32 {
    let total = mentions.saturating_add(pending_friend_requests);
    if total > 0 {
        return i32::try_from(total).unwrap_or(i32::MAX);
    }
    if has_unread && unread_enabled { UNREAD_DOT } else { 0 }
}

/// Which of the 11 bundled overlay icons (`badge-1` .. `badge-11`, zero based)
/// a badge uses: counts 1..=9 their own digit, 10 and up the "9+" icon, the dot
/// the last one; `None` clears the overlay.
pub fn overlay_index(badge: i32) -> Option<usize> {
    match badge {
        UNREAD_DOT => Some(10),
        n if n <= 0 => None,
        n => Some(usize::try_from(n.min(10) - 1).unwrap_or(0)),
    }
}

/// `describeUnreadBadge`: the accessible text of a badge; `None` for no badge.
pub fn describe(badge: i32) -> Option<String> {
    match badge {
        UNREAD_DOT => Some(l10n::tr("Unread messages")),
        n if n <= 0 => None,
        n => Some(l10n::tr_args("Unread messages: {count}", &[("count", &n.to_string())])),
    }
}

/// The tray tooltip: the app name, then the badge description.
pub fn tooltip(app_name: &str, badge: i32) -> String {
    match describe(badge) {
        Some(description) => format!("{app_name} - {description}"),
        None => app_name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_and_friend_requests_win_over_the_dot() {
        assert_eq!(compute(2, 1, true, true), 3);
        assert_eq!(compute(0, 4, false, false), 4);
        assert_eq!(compute(0, 0, true, true), UNREAD_DOT);
        assert_eq!(compute(0, 0, true, false), 0);
        assert_eq!(compute(0, 0, false, true), 0);
    }

    #[test]
    fn overlay_icon_per_count() {
        assert_eq!(overlay_index(0), None);
        assert_eq!(overlay_index(1), Some(0));
        assert_eq!(overlay_index(9), Some(8));
        assert_eq!(overlay_index(10), Some(9));
        assert_eq!(overlay_index(250), Some(9));
        assert_eq!(overlay_index(UNREAD_DOT), Some(10));
    }

    #[test]
    fn descriptions_and_tooltip() {
        assert_eq!(describe(0), None);
        assert_eq!(tooltip("Fluxer", 0), "Fluxer");
        assert_eq!(tooltip("Fluxer", 3), "Fluxer - Unread messages: 3");
        assert_eq!(tooltip("Fluxer", UNREAD_DOT), "Fluxer - Unread messages");
    }
}
