//! Date and time field with a calendar popover (`DateTimePickerField.tsx`, react-day-picker styling in
//! `DateTimePickerField.module.css`): a read-only value box with a calendar button, and a popover with a
//! month grid, previous/next buttons and a time row.
//!
//! The calendar math is pure ([`month_grid`], [`is_disabled`], [`keep_time`], ...) and unit tested; the
//! render functions only lay the cells out. The popover is a `deferred` absolute child of the field, so
//! it paints above the rest of the modal without a separate overlay.
//!
//! Differences from the web field: the time row is a 24-hour `HH:MM` text input (the web uses the
//! browser's `<input type="time">`), weeks start on Sunday, and the popover opens without the 150ms scale
//! animation.

use std::cell::Cell;
use std::rc::Rc;

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    App, Bounds, ClickEvent, Context, Div, Entity, FontWeight, MouseDownEvent, Pixels, SharedString, Size, Window,
    deferred, div, prelude::*, px,
};

use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;

/// `(year, month 1..=12)`.
pub type Month = (i32, u32);

/// `--rdp-day-size: 2.25rem`.
const DAY_SIZE: f32 = 36.;
/// `padding: 0.75rem` plus the 1px border on both sides of the 7-column grid.
const POPOVER_WIDTH: f32 = DAY_SIZE * 7. + 24. + 2.;
/// `inputWrapper` height (`2.75rem`).
const FIELD_HEIGHT: f32 = 44.;

pub fn month_of(date: NaiveDate) -> Month {
    (date.year(), date.month())
}

/// The month `delta` months away from `month`.
pub fn shift_month((year, month): Month, delta: i32) -> Month {
    let index = year * 12 + (month as i32 - 1) + delta;
    (index.div_euclid(12), index.rem_euclid(12) as u32 + 1)
}

/// "December 2026" (`rdpCaptionLabel`).
pub fn month_label((year, month): Month) -> String {
    NaiveDate::from_ymd_opt(year, month, 1).map(|d| d.format("%B %Y").to_string()).unwrap_or_default()
}

/// Weeks of the month starting on Sunday, with the days of the neighbouring months filling the first and
/// last week (`showOutsideDays`).
pub fn month_grid((year, month): Month) -> Vec<[NaiveDate; 7]> {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else { return Vec::new() };
    let lead = i64::from(first.weekday().num_days_from_sunday());
    let days = i64::from(days_in_month((year, month)));
    let weeks = (lead + days + 6) / 7;
    let start = first - chrono::Duration::days(lead);
    (0..weeks)
        .map(|week| std::array::from_fn(|day| start + chrono::Duration::days(week * 7 + day as i64)))
        .collect()
}

pub fn days_in_month((year, month): Month) -> u32 {
    let (next_year, next_month) = shift_month((year, month), 1);
    match (NaiveDate::from_ymd_opt(year, month, 1), NaiveDate::from_ymd_opt(next_year, next_month, 1)) {
        (Some(a), Some(b)) => u32::try_from((b - a).num_days()).unwrap_or(30),
        _ => 30,
    }
}

/// `before: minDate` / `after: maxDate` matchers.
pub fn is_disabled(date: NaiveDate, min: NaiveDate, max: NaiveDate) -> bool {
    date < min || date > max
}

/// `startMonth`/`endMonth`: whether the month `delta` away still has a selectable day.
pub fn can_navigate(month: Month, delta: i32, min: NaiveDate, max: NaiveDate) -> bool {
    let target = shift_month(month, delta);
    target >= month_of(min) && target <= month_of(max)
}

/// Picking a day keeps the hour and minute already chosen (`handleDaySelect`).
pub fn keep_time(current: NaiveDateTime, date: NaiveDate) -> NaiveDateTime {
    date.and_time(NaiveTime::from_hms_opt(current.hour(), current.minute(), 0).unwrap_or_default())
}

/// The read-only field text (`dateStyle: 'medium', timeStyle: 'short'`): "Nov 18, 2026, 1:17 AM".
pub fn display_value(at: NaiveDateTime) -> String {
    at.format("%b %-d, %Y, %-I:%M %p").to_string()
}

/// `HH:MM` of the time row.
pub fn format_time(at: NaiveDateTime) -> String {
    at.format("%H:%M").to_string()
}

/// A typed `HH:MM`; `None` while the text is not a valid time.
pub fn parse_time(text: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(text.trim(), "%H:%M").ok()
}

/// Where the field was last laid out and the window size, recorded at prepaint so the popover can flip.
pub type Anchor = Rc<Cell<Option<(Bounds<Pixels>, Size<Pixels>)>>>;

/// Height of the popover for a month with `weeks` rows (padding, border, caption, weekdays, rows, gaps and
/// the time row).
pub fn popover_height(weeks: usize) -> f32 {
    let weeks = weeks as f32;
    2. + 24. + DAY_SIZE + 28. + DAY_SIZE * weeks + 4. * (weeks + 2.) + 8. + 10. + 1. + 36.
}

/// `flip`: the popover opens below the field (`bottom start`, offset 8) unless that leaves the window and
/// there is room above it.
pub fn opens_above(field: Bounds<Pixels>, window: Size<Pixels>, popover: f32) -> bool {
    let (below_end, above_start) = (f32::from(field.bottom()) + 8. + popover, f32::from(field.top()) - 8. - popover);
    below_end + 8. > f32::from(window.height) && above_start >= 8.
}

/// What the field draws.
pub struct FieldProps<'a> {
    pub theme: &'a Theme,
    pub id: &'static str,
    pub display: String,
    pub disabled: bool,
    pub month: Month,
    pub selected: NaiveDate,
    pub today: NaiveDate,
    pub min: NaiveDate,
    pub max: NaiveDate,
    pub open: bool,
    pub anchor: Anchor,
}

/// The field: value box, divider, calendar button and (when `open`) the popover below it.
#[inline(never)]
pub fn render_field<V: 'static>(
    props: FieldProps<'_>,
    time_input: &Entity<InputState>,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    on_pick: impl Fn(&mut V, NaiveDate, &mut Window, &mut Context<V>) + Clone + 'static,
    on_shift: impl Fn(&mut V, i32, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    let theme = props.theme;
    let button = div()
        .id(SharedString::from(format!("{}-calendar-button", props.id)))
        .debug_selector({
            let id = format!("{}-calendar-button", props.id);
            move || id.clone()
        })
        .w(px(48.))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.text_tertiary)
        .when(!props.disabled, |d| {
            d.cursor_pointer().hover(|s| s.text_color(theme.foreground)).on_click(on_toggle)
        })
        .when(props.disabled, |d| d.opacity(0.5))
        .child(Icon::new(AppIcon::CalendarBlank).with_size(px(18.)))
        .flx("ui.form.date-time-picker-field.calendar-button");
    let wrapper = div()
        .h(px(FIELD_HEIGHT))
        .flex()
        .flex_row()
        .overflow_hidden()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.background_modifier_accent)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .px(px(16.))
                .text_size(px(14.))
                .line_height(px(20.))
                .text_color(theme.foreground)
                .when(props.disabled, |d| d.opacity(0.5))
                .debug_selector({
                    let id = format!("{}-value", props.id);
                    move || id.clone()
                })
                .child(props.display.clone())
                .flx("ui.form.date-time-picker-field.input.text"),
        )
        .child(div().w(px(1.)).h_full().flex_none().bg(theme.background_modifier_accent))
        .child(button)
        .child({
            let anchor = props.anchor.clone();
            gpui_kit::canvas(move |bounds, window, _| anchor.set(Some((bounds, window.viewport_size()))), |_, (), _, _| {})
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
        })
        .flx("ui.form.date-time-picker-field.input-wrapper");
    let popover = props.open.then(|| {
        let height = popover_height(month_grid(props.month).len());
        let above = props.anchor.get().is_some_and(|(field, window)| opens_above(field, window, height));
        let panel = render_calendar(&props, time_input, on_pick, on_shift, cx)
            .absolute()
            .left(px(0.))
            .when(above, |d| d.bottom(px(FIELD_HEIGHT + 8.)))
            .when(!above, |d| d.top(px(FIELD_HEIGHT + 8.)))
            .occlude()
            .on_mouse_down_out(on_dismiss);
        deferred(panel).with_priority(30).into_any_element()
    });
    div().relative().child(wrapper).children(popover)
}

/// The popover content: caption with previous/next buttons, weekday row, the day grid and the time row.
#[inline(never)]
fn render_calendar<V: 'static>(
    props: &FieldProps<'_>,
    time_input: &Entity<InputState>,
    on_pick: impl Fn(&mut V, NaiveDate, &mut Window, &mut Context<V>) + Clone + 'static,
    on_shift: impl Fn(&mut V, i32, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    let theme = props.theme;
    let nav = |delta: i32, icon: AppIcon, name: &'static str| {
        let enabled = can_navigate(props.month, delta, props.min, props.max);
        let on_shift = on_shift.clone();
        div()
            .id(SharedString::from(format!("{}-{name}", props.id)))
            .debug_selector({
                let id = format!("{}-{name}", props.id);
                move || id.clone()
            })
            .size(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .text_color(theme.text_tertiary)
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme.hover_bg).text_color(theme.foreground))
                    .on_click(cx.listener(move |this, _, window, cx| on_shift(this, delta, window, cx)))
            })
            .when(!enabled, |d| d.opacity(0.3))
            .child(Icon::new(icon).with_size(px(16.)))
    };
    let caption = div()
        .h(px(DAY_SIZE))
        .px(px(4.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(nav(-1, AppIcon::CaretLeft, "previous-month"))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(month_label(props.month)),
        )
        .child(nav(1, AppIcon::CaretRight, "next-month"));
    let weekdays = div().flex().flex_row().children(["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"].into_iter().map(|name| {
        div()
            .w(px(DAY_SIZE))
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .child(name)
    }));
    let weeks = month_grid(props.month).into_iter().map(|week| {
        div().flex().flex_row().children(week.into_iter().map(|date| {
            let disabled = is_disabled(date, props.min, props.max);
            let outside = month_of(date) != props.month;
            let selected = date == props.selected;
            let today = date == props.today;
            let on_pick = on_pick.clone();
            let id = format!("{}-day-{}", props.id, date.format("%Y-%m-%d"));
            let day = div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .size(px(DAY_SIZE - 4.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(if selected {
                    theme.on_fill
                } else if outside {
                    theme.muted_foreground.opacity(0.4)
                } else {
                    theme.foreground
                })
                .when(selected, |d| d.bg(theme.brand).font_weight(FontWeight::SEMIBOLD))
                .when(today && !selected, |d| d.font_weight(FontWeight::BOLD).underline())
                .when(disabled, |d| d.opacity(0.25))
                .when(!disabled, |d| {
                    d.cursor_pointer()
                        .when(!selected, |d| d.hover(|s| s.bg(theme.hover_bg)))
                        .on_click(cx.listener(move |this, _, window, cx| on_pick(this, date, window, cx)))
                })
                .child(date.day().to_string());
            div().w(px(DAY_SIZE)).h(px(DAY_SIZE)).flex().items_center().justify_center().child(day)
        }))
    });
    let time_row = div()
        .mt(px(8.))
        .pt(px(10.))
        .border_t_1()
        .border_color(theme.background_modifier_accent)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Time")),
        )
        .child(div().flex_1().min_w_0().child(Input::new(time_input)));
    div()
        .w(px(POPOVER_WIDTH))
        .p(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.background_modifier_accent)
        .bg(theme.background)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(caption)
        .child(weekdays)
        .children(weeks)
        .child(time_row)
        .debug_selector({
            let id = format!("{}-popover", props.id);
            move || id.clone()
        })
        .flx("ui.form.date-time-picker-field.popover")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("date")
    }

    #[test]
    fn grid_starts_on_sunday_and_pads_with_neighbouring_days() {
        // December 2026 starts on a Tuesday and has 31 days: 5 weeks.
        let grid = month_grid((2026, 12));
        assert_eq!(grid.len(), 5);
        assert_eq!(grid[0][0], d(2026, 11, 29));
        assert_eq!(grid[0][2], d(2026, 12, 1));
        assert_eq!(grid[4][6], d(2027, 1, 2));
        // February 2026 starts on a Sunday and has 28 days: exactly 4 weeks.
        let feb = month_grid((2026, 2));
        assert_eq!((feb.len(), feb[0][0], feb[3][6]), (4, d(2026, 2, 1), d(2026, 2, 28)));
        // August 2026 starts on a Saturday: 6 weeks.
        assert_eq!(month_grid((2026, 8)).len(), 6);
    }

    #[test]
    fn popover_flips_above_only_when_it_does_not_fit_below() {
        use gpui_kit::{point, size};
        let field = |y: f32| Bounds::new(point(px(100.), px(y)), size(px(500.), px(44.)));
        let window = size(px(1280.), px(800.));
        let height = popover_height(5);
        assert!(height > 300. && height < 420.);
        assert!(!opens_above(field(200.), window, height), "fits below");
        assert!(opens_above(field(454.), window, height), "no room below, room above");
        assert!(!opens_above(field(100.), window, 760.), "neither side fits: stay below");
    }

    #[test]
    fn month_arithmetic_wraps_years() {
        assert_eq!(shift_month((2026, 12), 1), (2027, 1));
        assert_eq!(shift_month((2026, 1), -1), (2025, 12));
        assert_eq!(shift_month((2026, 6), -18), (2024, 12));
        assert_eq!(days_in_month((2024, 2)), 29);
        assert_eq!(days_in_month((2026, 12)), 31);
        assert_eq!(month_label((2026, 12)), "December 2026");
    }

    #[test]
    fn days_outside_the_bounds_are_disabled() {
        let (min, max) = (d(2026, 11, 18), d(2026, 12, 2));
        assert!(is_disabled(d(2026, 11, 17), min, max));
        assert!(!is_disabled(d(2026, 11, 18), min, max));
        assert!(!is_disabled(d(2026, 12, 2), min, max));
        assert!(is_disabled(d(2026, 12, 3), min, max));
        // The month navigation stops at the months of the bounds.
        assert!(!can_navigate((2026, 11), -1, min, max));
        assert!(can_navigate((2026, 11), 1, min, max));
        assert!(!can_navigate((2026, 12), 1, min, max));
    }

    #[test]
    fn picking_a_day_keeps_hour_and_minute() {
        let current = d(2026, 11, 18).and_hms_opt(13, 17, 42).expect("time");
        let picked = keep_time(current, d(2026, 12, 1));
        assert_eq!(picked, d(2026, 12, 1).and_hms_opt(13, 17, 0).expect("time"));
    }

    #[test]
    fn field_text_matches_the_medium_short_style() {
        assert_eq!(display_value(d(2026, 11, 18).and_hms_opt(1, 17, 0).expect("time")), "Nov 18, 2026, 1:17 AM");
        assert_eq!(display_value(d(2026, 12, 2).and_hms_opt(13, 5, 0).expect("time")), "Dec 2, 2026, 1:05 PM");
        assert_eq!(format_time(d(2026, 12, 2).and_hms_opt(13, 5, 0).expect("time")), "13:05");
        assert_eq!(parse_time(" 09:30 "), NaiveTime::from_hms_opt(9, 30, 0));
        assert_eq!(parse_time("25:00"), None);
        assert_eq!(parse_time("9"), None);
    }
}
