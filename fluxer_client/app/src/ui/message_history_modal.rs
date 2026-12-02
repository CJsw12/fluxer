//! Message history threshold modal (`MessageHistoryThresholdModal.tsx`,
//! `MessageHistoryThresholdContent.tsx`): opened from the bottom of the Roles tab sidebar
//! (`DesktopEntitySettingsView`) for members with Manage Community. A switch turns the threshold on (the
//! cutoff starts at the community's creation time) and a date field (`ui::date_picker`, the calendar
//! popover of `DateTimePickerField`) edits it; saving sends `PATCH /guilds/{id}` with
//! `message_history_cutoff` (`null` turns it off). A "How this works" accordion explains the setting
//! (`MessageHistoryThresholdAccordion`, closed by default, shown without the height animation).

use std::time::{Duration, Instant};

use chrono::{DateTime, Local, LocalResult, NaiveDateTime, Utc};
use fluxer_client_core::rest::GuildPatch;
use fluxer_client_core::state::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, FontWeight, HighlightStyle, SharedString, StyledText,
    Subscription, Window, div, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::date_picker::{self, FieldProps, Month};
use crate::ui::l10n;
use crate::ui::overlay::{self, ModalSize, Overlay};

pub const CONTEXT: &str = "MessageHistoryModal";
/// Format of the local date the cutoff is resolved from.
const DATE_FORMAT: &str = "%Y-%m-%d %H:%M";

pub struct MessageHistoryModal {
    pub guild_id: Snowflake,
    pub seq: u64,
    pub enabled: bool,
    /// The instant the field text was derived from (stored cutoff, or the creation time after enabling):
    /// an untouched field keeps its full precision instead of the minute-rounded text.
    pub base: Option<DateTime<Utc>>,
    /// The picked local date and time (minute precision).
    pub selected: NaiveDateTime,
    /// `HH:MM` text of the popover's time row.
    pub time_input: Entity<InputState>,
    pub picker_open: bool,
    /// Month shown by the calendar.
    pub view_month: Month,
    /// When an outside click last closed the popover: the click on the calendar button that caused it must
    /// not reopen the popover.
    picker_dismissed: Option<Instant>,
    /// "How this works" accordion.
    pub accordion_open: bool,
    /// Field position for the popover's flip.
    pub anchor: date_picker::Anchor,
    pub saving: bool,
    pub error: Option<String>,
    pub _subscription: Subscription,
}

/// Why a typed cutoff is refused (`MessageHistoryThresholdContent.tsx` validation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutoffError {
    Invalid,
    BeforeCreation,
    InFuture,
}

impl CutoffError {
    pub fn message(self) -> String {
        match self {
            Self::Invalid => l10n::tr("Enter the date as YYYY-MM-DD HH:MM."),
            Self::BeforeCreation => l10n::tr("The date cannot be before the community was created."),
            Self::InFuture => l10n::tr("The date cannot be in the future."),
        }
    }
}

/// Community creation time from its snowflake (`extractTimestamp`).
pub fn guild_created_at(guild_id: Snowflake) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(i64::try_from(guild_id.timestamp_ms()).unwrap_or(0)).unwrap_or_default()
}

/// Local wall-clock time of an instant, to the minute.
fn local_naive(at: DateTime<Utc>) -> NaiveDateTime {
    at.with_timezone(&Local).naive_local()
}

/// Local `YYYY-MM-DD HH:MM` text of an instant.
pub fn format_instant(at: DateTime<Utc>) -> String {
    at.with_timezone(&chrono::Local).format(DATE_FORMAT).to_string()
}

/// Parses a typed local date into the UTC instant sent to the server, refusing dates before the
/// community existed and in the future.
pub fn parse_cutoff(text: &str, created_at: DateTime<Utc>, now: DateTime<Utc>) -> Result<DateTime<Utc>, CutoffError> {
    parse_cutoff_in(&chrono::Local, text, created_at, now)
}

fn parse_cutoff_in<Tz: chrono::TimeZone>(
    tz: &Tz,
    text: &str,
    created_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, CutoffError> {
    let naive = NaiveDateTime::parse_from_str(text.trim(), DATE_FORMAT).map_err(|_| CutoffError::Invalid)?;
    let at = match tz.from_local_datetime(&naive) {
        LocalResult::Single(at) => at.with_timezone(&Utc),
        LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        LocalResult::None => return Err(CutoffError::Invalid),
    };
    if at < created_at {
        return Err(CutoffError::BeforeCreation);
    }
    if at > now {
        return Err(CutoffError::InFuture);
    }
    Ok(at)
}

/// The field's instant: the base it was derived from while the text is untouched, else the parsed text.
pub fn resolve_cutoff(
    text: &str,
    base: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, CutoffError> {
    match base {
        Some(base) if text.trim() == format_instant(base) => Ok(base),
        _ => parse_cutoff(text, created_at, now),
    }
}

/// The patch for the modal state: dirty-only (`None` when the stored value is unchanged). `Some(None)`
/// turns the threshold off, which is only sent when it was on.
pub fn build_patch(stored: Option<&str>, enabled: bool, cutoff: Option<DateTime<Utc>>) -> Option<GuildPatch> {
    let next = if enabled { cutoff.map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)) } else { None };
    let unchanged = match (&next, stored) {
        (None, None) => true,
        (Some(next), Some(stored)) => {
            DateTime::parse_from_rfc3339(stored).ok().map(|s| s.with_timezone(&Utc)) == cutoff && !next.is_empty()
        }
        _ => false,
    };
    (!unchanged).then(|| GuildPatch { message_history_cutoff: Some(next), ..Default::default() })
}

impl ClientView {
    /// Opens the modal over the Roles tab (`overlay_parent`), for members with Manage Community.
    #[inline(never)]
    pub(crate) fn open_message_history_modal(&mut self, guild_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let stored = {
            let state = self.backend.state();
            if !state.can_manage_guild(guild_id) {
                return;
            }
            let Some(guild) = state.guilds.get(&guild_id) else { return };
            guild.message_history_cutoff.clone()
        };
        let enabled = stored.is_some();
        let base = stored
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_else(|| guild_created_at(guild_id));
        let selected = local_naive(base);
        let time_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(l10n::tr("HH:MM"));
            state.set_value(date_picker::format_time(selected), window, cx);
            state
        });
        let subscription = cx.subscribe_in(&time_input, window, |this: &mut Self, input, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => this.save_message_history(window, cx),
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                if let Overlay::MessageHistory(modal) = &mut this.overlay {
                    if let Some(time) = date_picker::parse_time(&text) {
                        modal.selected = modal.selected.date().and_time(time);
                    }
                    modal.error = None;
                    cx.notify();
                }
            }
            _ => {}
        });
        let seq = self.next_thread_seq();
        let modal = Overlay::MessageHistory(MessageHistoryModal {
            guild_id,
            seq,
            enabled,
            base: Some(base),
            selected,
            time_input,
            picker_open: false,
            view_month: date_picker::month_of(selected.date()),
            picker_dismissed: None,
            accordion_open: false,
            anchor: date_picker::Anchor::default(),
            saving: false,
            error: None,
            _subscription: subscription,
        });
        let prev = std::mem::replace(&mut self.overlay, modal);
        if !matches!(prev, Overlay::None | Overlay::MessageHistory(_)) {
            self.overlay_parent = Some(prev);
        }
        cx.notify();
    }

    /// The calendar button: opens the popover on the selected month (and focuses its time field so Escape
    /// closes only the popover), or closes it.
    #[inline(never)]
    fn toggle_message_history_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::MessageHistory(modal) = &mut self.overlay else { return };
        if modal.saving {
            return;
        }
        if modal.picker_open {
            modal.picker_open = false;
        } else if modal.picker_dismissed.is_some_and(|at| at.elapsed() < Duration::from_millis(250)) {
            // The same click just closed the popover through its outside-click handler.
        } else {
            modal.picker_open = true;
            modal.view_month = date_picker::month_of(modal.selected.date());
            let focus = modal.time_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Outside click or Escape on the popover.
    #[inline(never)]
    fn dismiss_message_history_picker(&mut self, cx: &mut Context<Self>) {
        let Overlay::MessageHistory(modal) = &mut self.overlay else { return };
        if modal.picker_open {
            modal.picker_open = false;
            modal.picker_dismissed = Some(Instant::now());
            cx.notify();
        }
    }

    /// A day of the calendar: keeps the chosen hour and minute (`handleDaySelect`).
    #[inline(never)]
    fn pick_message_history_date(&mut self, date: chrono::NaiveDate, cx: &mut Context<Self>) {
        let Overlay::MessageHistory(modal) = &mut self.overlay else { return };
        modal.selected = date_picker::keep_time(modal.selected, date);
        modal.error = None;
        cx.notify();
    }

    #[inline(never)]
    fn shift_message_history_month(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Overlay::MessageHistory(modal) = &mut self.overlay else { return };
        modal.view_month = date_picker::shift_month(modal.view_month, delta);
        cx.notify();
    }

    #[inline(never)]
    fn set_message_history_enabled(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::MessageHistory(modal) = &mut self.overlay else { return };
        modal.enabled = enabled;
        modal.error = None;
        if enabled {
            // Turning the threshold on starts at the community's creation time (`:254-262`).
            let created = guild_created_at(modal.guild_id);
            modal.base = Some(created);
            modal.selected = local_naive(created);
            modal.view_month = date_picker::month_of(modal.selected.date());
            let time = date_picker::format_time(modal.selected);
            modal.time_input.update(cx, |s, cx| s.set_value(time, window, cx));
        }
        modal.picker_open = false;
        cx.notify();
    }

    /// "Save": validates, sends the dirty-only patch and waits for `UiEvent::GuildUpdated`.
    #[inline(never)]
    pub(crate) fn save_message_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::MessageHistory(modal) = &mut self.overlay else { return };
        if modal.saving {
            return;
        }
        let (guild_id, seq) = (modal.guild_id, modal.seq);
        let stored = self.backend.state().guilds.get(&guild_id).and_then(|g| g.message_history_cutoff.clone());
        let text = modal.selected.format(DATE_FORMAT).to_string();
        let cutoff = if modal.enabled {
            match resolve_cutoff(&text, modal.base, guild_created_at(guild_id), Utc::now()) {
                Ok(at) => Some(at),
                Err(err) => {
                    modal.error = Some(err.message());
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let Some(patch) = build_patch(stored.as_deref(), modal.enabled, cutoff) else {
            self.close_overlay(window, cx);
            return;
        };
        modal.saving = true;
        modal.error = None;
        self.backend.update_guild(seq, guild_id, patch);
        cx.notify();
    }

    /// `UiEvent::GuildUpdated` for this modal: shows the error, or closes it (back to the Roles tab) with
    /// the success toast once the window is at hand.
    #[inline(never)]
    pub(crate) fn message_history_saved(&mut self, seq: u64, error: Option<String>, cx: &mut Context<Self>) {
        let Overlay::MessageHistory(modal) = &mut self.overlay else { return };
        if modal.seq != seq {
            return;
        }
        modal.saving = false;
        match error {
            None => {
                let (handle, view) = (self.window_handle, cx.weak_entity());
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = view.update(cx, |v, cx| {
                            v.close_overlay(window, cx);
                            v.show_toast(l10n::tr("Message history threshold updated"), cx);
                        });
                    });
                });
            }
            Some(err) => modal.error = Some(err),
        }
        cx.notify();
    }
}

/// `DateTimePickerField` with its label and description.
#[inline(never)]
fn date_field(modal: &MessageHistoryModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let view = cx.weak_entity();
    let created = local_naive(guild_created_at(modal.guild_id)).date();
    let props = FieldProps {
        theme,
        id: "message-history-date",
        display: date_picker::display_value(modal.selected),
        disabled: modal.saving,
        month: modal.view_month,
        selected: modal.selected.date(),
        today: Local::now().date_naive(),
        min: created,
        max: Local::now().date_naive(),
        open: modal.picker_open,
        anchor: modal.anchor.clone(),
    };
    let dismiss_view = view.clone();
    let field = date_picker::render_field::<ClientView>(
        props,
        &modal.time_input,
        {
            let view = view.clone();
            move |_, window, cx| {
                let _ = view.update(cx, |v, cx| v.toggle_message_history_picker(window, cx));
            }
        },
        move |_, _, cx| {
            let _ = dismiss_view.update(cx, |v, cx| v.dismiss_message_history_picker(cx));
        },
        |this, date, _, cx| this.pick_message_history_date(date, cx),
        |this, delta, _, cx| this.shift_message_history_month(delta, cx),
        cx,
    );
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(l10n::tr("Threshold date")),
        )
        .child(
            div().flex().flex_col().gap(px(6.)).child(field).child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(theme.muted_foreground)
                    .child(l10n::tr(
                        "Members without the Read Message History permission can view messages sent after this date.",
                    )),
            ),
        )
        .into_any_element()
}

/// Text with `<0>bold</0>` spans as a styled run.
fn rich_text(text: &str, theme: &Theme) -> StyledText {
    let style = HighlightStyle { font_weight: Some(FontWeight::BOLD), color: Some(theme.foreground), ..Default::default() };
    let (plain, ranges) = bold_ranges(text);
    StyledText::new(plain).with_highlights(ranges.into_iter().map(|r| (r, style)))
}

/// Strips the `<0>`/`</0>` markers and returns the byte ranges they enclosed.
fn bold_ranges(text: &str) -> (String, Vec<std::ops::Range<usize>>) {
    let (mut plain, mut ranges) = (String::with_capacity(text.len()), Vec::new());
    let mut rest = text;
    while let Some(open) = rest.find("<0>") {
        plain.push_str(&rest[..open]);
        let after = &rest[open + 3..];
        let Some(close) = after.find("</0>") else {
            rest = after;
            break;
        };
        ranges.push(plain.len()..plain.len() + close);
        plain.push_str(&after[..close]);
        rest = &after[close + 4..];
    }
    plain.push_str(rest);
    (plain, ranges)
}

/// "How this works" (`MessageHistoryThresholdAccordion`): a toggle row and, when open, two paragraphs and
/// three bullets.
#[inline(never)]
fn accordion(open: bool, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let toggle = div()
        .id("message-history-accordion-toggle")
        .debug_selector(|| "message-history-accordion-toggle".to_owned())
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .cursor_pointer()
        .text_color(theme.foreground)
        .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(l10n::tr("How this works")))
        .child(
            div().text_color(theme.text_tertiary).child(
                Icon::new(if open { AppIcon::CaretDown } else { AppIcon::CaretRight }).with_size(px(10.)),
            ),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            if let Overlay::MessageHistory(modal) = &mut this.overlay {
                modal.accordion_open = !modal.accordion_open;
                cx.notify();
            }
        }))
        .flx("guild.guild-tabs.guild-overview-tab.message-history-threshold-content.message-history-accordion-toggle");
    let body = open.then(|| {
        let paragraph = |text: &str| {
            div()
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(theme.text_secondary)
                .child(rich_text(text, theme))
        };
        let bullet = |text: &str| {
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(theme.text_secondary)
                .child(div().flex_none().w(px(12.)).child("•"))
                .child(div().flex_1().min_w_0().child(rich_text(text, theme)))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .debug_selector(|| "message-history-accordion-body".to_owned())
            .child(paragraph(&l10n::tr(
                "When a custom threshold date is not set, members without the <0>Read Message History</0> permission cannot view any historical messages. They'll only see messages in real time as they arrive, and they'll disappear when they restart their clients.",
            )))
            .child(paragraph(&l10n::tr(
                "If you'd like these members to access historical messages sent after a specific date, enable this feature and choose a threshold below.",
            )))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(bullet(&l10n::tr(
                        "You can remove the <0>Read Message History</0> permission from the <0>@everyone</0> role in <0>Community Settings > Roles</0> and grant it to one or more trusted roles instead.",
                    )))
                    .child(bullet(&l10n::tr(
                        "Community owners and users with the <0>Administrator</0> permission always have all permissions, including <0>Read Message History</0>, so they aren't affected by this setting.",
                    )))
                    .child(bullet(&l10n::tr(
                        "You can also create per-category or per-channel permission overrides to grant <0>@everyone</0> full access to rules or announcement channels, for example.",
                    ))),
            )
    });
    div().flex().flex_col().gap(px(8.)).child(toggle).children(body).into_any_element()
}

/// The modal (`Modal` size medium, centred): description, switch, date field and the footer buttons.
#[inline(never)]
pub fn render(modal: &MessageHistoryModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let saving = modal.saving;
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(20.))
                .line_height(px(24.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(l10n::tr("Message history threshold")),
        )
        .child(
            div()
                .id("message-history-close")
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(theme.text_tertiary)
                .hover(|s| s.text_color(theme.foreground))
                .child(Icon::new(AppIcon::X).with_size(px(20.)))
                .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
        );
    let switch_row = div()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(l10n::tr("Enable message history threshold")),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(theme.text_secondary)
                        .child(l10n::tr(
                            "Allow members without the Read Message History permission to see messages sent after a specific date.",
                        )),
                ),
        )
        .child(
            div().debug_selector(|| "message-history-switch".to_owned()).flx("user.message-history-modal.switch").child(
                Switch::new("message-history-switch")
                    .checked(modal.enabled)
                    .disabled(saving)
                    .on_change(cx.listener(|this, checked: &bool, window, cx| {
                        this.set_message_history_enabled(*checked, window, cx)
                    })),
            ),
        );
    let date_field = modal.enabled.then(|| date_field(modal, theme, cx));
    let content = div()
        .id("message-history-modal")
        .debug_selector(|| "message-history-modal".to_owned())
        .key_context(CONTEXT)
        .p(px(16.))
        .flex()
        .flex_col()
        .gap(px(16.))
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            let picker_open = matches!(&this.overlay, Overlay::MessageHistory(m) if m.picker_open);
            if picker_open {
                this.dismiss_message_history_picker(cx);
            } else {
                this.close_overlay(window, cx);
            }
        }))
        .child(header)
        .child(accordion(modal.accordion_open, theme, cx))
        .child(switch_row)
        .children(date_field)
        .when_some(modal.error.clone().map(SharedString::from), |d, err| {
            d.child(div().text_size(px(12.)).text_color(theme.danger).child(err))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("message-history-cancel")
                        .ghost()
                        .label(l10n::tr("Cancel"))
                        .disabled(saving)
                        .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                )
                .child(
                    div().debug_selector(|| "message-history-save".to_owned()).flx("user.message-history-modal.save-button").child(
                        Button::new("message-history-save")
                            .primary()
                            .label(if saving { l10n::tr("Loading…") } else { l10n::tr("Save Changes") })
                            .disabled(saving)
                            .on_click(cx.listener(|this, _, window, cx| this.save_message_history(window, cx))),
                    ),
                ),
        );
    let view = cx.weak_entity();
    overlay::modal_centered(content, ModalSize::Medium, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    #[test]
    fn bold_markers_become_ranges_over_the_plain_text() {
        let (plain, ranges) = bold_ranges("remove <0>Read</0> from <0>@everyone</0> now");
        assert_eq!(plain, "remove Read from @everyone now");
        let spans: Vec<&str> = ranges.iter().map(|r| &plain[r.clone()]).collect();
        assert_eq!(spans, ["Read", "@everyone"]);
        assert_eq!(bold_ranges("no markers"), ("no markers".to_owned(), Vec::new()));
    }

    #[test]
    fn picked_date_resolves_through_the_core77_validation() {
        let tz = FixedOffset::east_opt(9 * 3600).expect("offset");
        let (created, now) = (at("2026-11-01T00:00:00Z"), at("2026-12-02T00:00:00Z"));
        let selected = chrono::NaiveDate::from_ymd_opt(2026, 11, 20).expect("date").and_hms_opt(10, 5, 0).expect("time");
        let text = selected.format(DATE_FORMAT).to_string();
        assert_eq!(text, "2026-11-20 10:05");
        assert_eq!(parse_cutoff_in(&tz, &text, created, now), Ok(at("2026-11-20T01:05:00Z")));
    }

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).expect("rfc3339").with_timezone(&Utc)
    }

    #[test]
    fn typed_dates_are_local_time_and_bounded_by_creation_and_now() {
        let tz = FixedOffset::east_opt(9 * 3600).expect("offset");
        let (created, now) = (at("2026-11-01T00:00:00Z"), at("2026-12-02T00:00:00Z"));
        assert_eq!(parse_cutoff_in(&tz, "2026-11-15 09:30", created, now), Ok(at("2026-11-15T00:30:00Z")));
        assert_eq!(parse_cutoff_in(&tz, " 2026-11-15 09:30 ", created, now), Ok(at("2026-11-15T00:30:00Z")));
        assert_eq!(parse_cutoff_in(&tz, "2026-10-01 00:00", created, now), Err(CutoffError::BeforeCreation));
        assert_eq!(parse_cutoff_in(&tz, "2027-01-01 00:00", created, now), Err(CutoffError::InFuture));
        assert_eq!(parse_cutoff_in(&tz, "yesterday", created, now), Err(CutoffError::Invalid));
    }

    #[test]
    fn untouched_text_keeps_the_full_precision_of_its_base() {
        let created = at("2026-11-18T01:17:30.456Z");
        let now = at("2026-12-02T00:00:00Z");
        let text = format_instant(created);
        // The minute-rounded text alone would fall before the creation time.
        assert_eq!(resolve_cutoff(&text, Some(created), created, now), Ok(created));
        assert!(parse_cutoff(&text, created, now).is_err());
        let edited = resolve_cutoff("2026-11-20 10:00", Some(created), created, now).expect("edited");
        assert_ne!(edited, created);
    }

    #[test]
    fn patch_is_only_built_for_a_changed_value() {
        let stored = "2026-11-15T00:30:00.000Z";
        let same = Some(at("2026-11-15T00:30:00Z"));
        assert_eq!(build_patch(None, false, None), None, "off stays off");
        assert_eq!(build_patch(Some(stored), true, same), None, "unchanged date");
        let off = build_patch(Some(stored), false, None).expect("turned off");
        assert_eq!(off.message_history_cutoff, Some(None));
        let on = build_patch(None, true, same).expect("turned on");
        assert_eq!(on.message_history_cutoff, Some(Some(stored.to_owned())));
        let moved = build_patch(Some(stored), true, Some(at("2026-11-20T00:00:00Z"))).expect("moved");
        assert_eq!(moved.message_history_cutoff, Some(Some("2026-11-20T00:00:00.000Z".to_owned())));
    }

    #[test]
    fn creation_time_comes_from_the_snowflake() {
        let id = Snowflake::from_unix_ms(1_796_000_000_000);
        assert_eq!(guild_created_at(id).timestamp_millis(), 1_796_000_000_000);
    }
}
