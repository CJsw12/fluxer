//! Jump to the first sent message after a channel's read cursor.

use fluxer_client_core::state::{MessageState, Snowflake};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{Context, div, point, prelude::*, px};

use super::ClientView;
use crate::theme::Theme;
use crate::ui::l10n;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum UnreadSeverity {
    Unread = 1,
    Mention = 2,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FloatingUnreadRow {
    pub top: f32,
    pub bottom: f32,
    pub severity: UnreadSeverity,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FloatingUnreadTarget {
    pub index: usize,
    pub top: f32,
    pub bottom: f32,
    pub severity: UnreadSeverity,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct FloatingUnreadEdges {
    pub top: Option<FloatingUnreadTarget>,
    pub bottom: Option<FloatingUnreadTarget>,
}

/// Official `ScrollIndicatorStateMachine.ts`: `VISIBILITY_EPSILON = 0.5` px.
pub(crate) const FLOATING_UNREAD_EPSILON: f32 = 0.5;
/// Official `ScrollIndicatorOverlay.tsx`: 12 px breathing room when jumping to a channel.
pub(crate) const FLOATING_UNREAD_SCROLL_PADDING: f32 = 12.0;

/// Selects the highest-priority off-screen unread/mention row above and below the viewport.
/// Tie-break order matches `ScrollIndicatorStateMachine.ts::isBetterEdgeCandidate`:
/// severity (mention > unread), then shortest distance to the viewport edge, then list order.
pub(crate) fn compute_floating_unread_edges(
    rows: &[FloatingUnreadRow],
    scroll_top: f32,
    viewport_height: f32,
) -> FloatingUnreadEdges {
    if viewport_height <= 0.0 || rows.is_empty() {
        return FloatingUnreadEdges::default();
    }
    let viewport_bottom = scroll_top + viewport_height;
    let mut top_best: Option<(FloatingUnreadTarget, f32)> = None;
    let mut bottom_best: Option<(FloatingUnreadTarget, f32)> = None;

    for (index, row) in rows.iter().enumerate() {
        if row.bottom <= scroll_top + FLOATING_UNREAD_EPSILON {
            let distance = (scroll_top - row.bottom).max(0.0);
            let candidate = FloatingUnreadTarget {
                index,
                top: row.top,
                bottom: row.bottom,
                severity: row.severity,
            };
            let better = match top_best {
                None => true,
                Some((best, best_dist)) => {
                    candidate.severity > best.severity
                        || (candidate.severity == best.severity
                            && (distance < best_dist - 0.01
                                || ((distance - best_dist).abs() <= 0.01 && index < best.index)))
                }
            };
            if better {
                top_best = Some((candidate, distance));
            }
        } else if row.top >= viewport_bottom - FLOATING_UNREAD_EPSILON {
            let distance = (row.top - viewport_bottom).max(0.0);
            let candidate = FloatingUnreadTarget {
                index,
                top: row.top,
                bottom: row.bottom,
                severity: row.severity,
            };
            let better = match bottom_best {
                None => true,
                Some((best, best_dist)) => {
                    candidate.severity > best.severity
                        || (candidate.severity == best.severity
                            && (distance < best_dist - 0.01
                                || ((distance - best_dist).abs() <= 0.01 && index < best.index)))
                }
            };
            if better {
                bottom_best = Some((candidate, distance));
            }
        }
    }

    FloatingUnreadEdges {
        top: top_best.map(|(t, _)| t),
        bottom: bottom_best.map(|(t, _)| t),
    }
}

pub(crate) fn floating_unread_scroll_offset(
    target: FloatingUnreadTarget,
    is_top: bool,
    viewport_height: f32,
    max_scroll: f32,
) -> f32 {
    let raw = if is_top {
        target.top - FLOATING_UNREAD_SCROLL_PADDING
    } else {
        target.bottom + FLOATING_UNREAD_SCROLL_PADDING - viewport_height
    };
    raw.clamp(0.0, max_scroll.max(0.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JumpTarget {
    Message(Snowflake),
    FirstUnreadAfter(Snowflake),
}

impl JumpTarget {
    pub(super) fn anchor(self) -> Snowflake {
        match self {
            Self::Message(id) | Self::FirstUnreadAfter(id) => id,
        }
    }

    pub(super) fn missing_label(self) -> &'static str {
        match self {
            Self::Message(_) => "Message not found",
            Self::FirstUnreadAfter(_) => "No unread messages",
        }
    }
}

impl ClientView {
    pub(super) fn reveal_jump(&mut self, channel: Snowflake, target: JumpTarget, cx: &mut Context<Self>) -> bool {
        let found = {
            let rows = self.rows.borrow();
            let groups = self.row_groups.borrow();
            groups.iter().enumerate().find_map(|(group_index, range)| {
                rows.get(range.clone())?.iter().find_map(|row| {
                    let matches = match target {
                        JumpTarget::Message(id) => row.id == id,
                        JumpTarget::FirstUnreadAfter(read) => row.id > read && row.state == MessageState::Sent,
                    };
                    matches.then_some((group_index, row.id))
                })
            })
        };
        let Some((index, id)) = found else { return false };
        self.cancel_ack();
        self.suppress_jump_scroll = true;
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_item(index, cx));
        self.highlighted_message = Some((channel, id));
        true
    }

    pub(crate) fn jump_to_unread(&mut self, cx: &mut Context<Self>) {
        if self.loading_history || self.guild_unavailable {
            return;
        }
        let (Some(channel), Some(read)) = (self.selected_channel, self.unread_anchor) else {
            return;
        };
        let target = JumpTarget::FirstUnreadAfter(read);
        let covers_cursor = self.backend.state().messages.window(channel).is_some_and(|window| {
            window.ready
                && (!window.has_more_before || window.messages.first().is_some_and(|message| message.id <= read))
        });
        self.error = None;
        self.cancel_ack();
        if !covers_cursor || !self.reveal_jump(channel, target, cx) {
            self.pending_jump = Some((channel, target));
            self.highlighted_message = None;
            self.loading_history = true;
            self.backend.load_around(channel, read);
        }
        cx.notify();
    }

    pub(super) fn render_unread_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let label = match self.unread_count {
            0 => l10n::tr("Jump to first unread message").to_owned(),
            1 => format!("1 {} — {}", l10n::tr("new message"), l10n::tr("Jump to unread")),
            n => format!("{n} {} — {}", l10n::tr("new messages"), l10n::tr("Jump to unread")),
        };
        div()
            .id("unread-bar")
            .debug_selector(|| "unread-bar".to_owned())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_4()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.background_secondary)
            .child(
                div().debug_selector(|| "jump-to-unread-btn".to_owned()).child(
                    Button::new("jump-to-unread-btn")
                        .small()
                        .ghost()
                        .label(label)
                        .disabled(self.loading_history)
                        .on_click(cx.listener(|view, _, _, cx| view.jump_to_unread(cx))),
                ),
            )
            .child(
                div().debug_selector(|| "mark-unread-bar-read-btn".to_owned()).child(
                    Button::new("mark-unread-bar-read-btn")
                        .small()
                        .ghost()
                        .label(l10n::tr("Mark as read"))
                        .disabled(self.loading_history)
                        .on_click(cx.listener(|view, _, _, cx| view.mark_channel_read(cx))),
                ),
            )
    }

    pub(crate) fn scroll_channel_list_to_unread(
        &mut self,
        target: FloatingUnreadTarget,
        is_top: bool,
        cx: &mut Context<Self>,
    ) {
        let viewport = f32::from(self.channel_list_scroll.bounds().size.height);
        let max_scroll = f32::from(self.channel_list_scroll.max_offset().y).max(0.0);
        let next = floating_unread_scroll_offset(target, is_top, viewport, max_scroll);
        self.channel_list_scroll.set_offset(point(px(0.), px(-next)));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(top: f32, bottom: f32, severity: UnreadSeverity) -> FloatingUnreadRow {
        FloatingUnreadRow { top, bottom, severity }
    }

    #[test]
    fn floating_unread_selects_top_and_bottom_with_severity_and_distance() {
        let rows = vec![
            row(10.0, 42.0, UnreadSeverity::Mention),
            row(60.0, 92.0, UnreadSeverity::Unread),
            row(150.0, 182.0, UnreadSeverity::Unread),
            row(410.0, 442.0, UnreadSeverity::Unread),
            row(520.0, 552.0, UnreadSeverity::Mention),
        ];
        let edges = compute_floating_unread_edges(&rows, 100.0, 300.0);
        assert_eq!(edges.top.map(|t| (t.index, t.severity)), Some((0, UnreadSeverity::Mention)));
        assert_eq!(edges.bottom.map(|t| (t.index, t.severity)), Some((4, UnreadSeverity::Mention)));
    }

    #[test]
    fn floating_unread_prefers_closer_row_for_same_severity_and_respects_epsilon() {
        let rows = vec![
            row(10.0, 42.0, UnreadSeverity::Unread),
            row(68.0, 100.4, UnreadSeverity::Unread), // bottom <= 100.0 + 0.5 -> offscreen top, closer
            row(399.6, 432.0, UnreadSeverity::Unread), // top >= 400.0 - 0.5 -> offscreen bottom, closer
            row(480.0, 512.0, UnreadSeverity::Unread),
        ];
        let edges = compute_floating_unread_edges(&rows, 100.0, 300.0);
        assert_eq!(edges.top.map(|t| t.index), Some(1));
        assert_eq!(edges.bottom.map(|t| t.index), Some(2));
    }

    #[test]
    fn floating_unread_scroll_offset_applies_12px_padding_and_clamps() {
        let top_target = FloatingUnreadTarget {
            index: 0,
            top: 40.0,
            bottom: 72.0,
            severity: UnreadSeverity::Unread,
        };
        assert_eq!(floating_unread_scroll_offset(top_target, true, 300.0, 500.0), 28.0);
        let bottom_target = FloatingUnreadTarget {
            index: 3,
            top: 450.0,
            bottom: 482.0,
            severity: UnreadSeverity::Mention,
        };
        assert_eq!(floating_unread_scroll_offset(bottom_target, false, 300.0, 500.0), 194.0);
    }
}
