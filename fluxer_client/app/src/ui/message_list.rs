//! Message list: the virtual scroller (or a placeholder), and per row the
//! channel-start header, the date / "NEW" dividers and system messages.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, DispatchPhase, ElementId, FontWeight, HighlightStyle, Hitbox, HitboxBehavior, Hsla,
    MouseButton, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, SharedString, StyleRefinement,
    StyledText, WeakEntity, Window, canvas, div, point, prelude::*, px,
};

use super::avatar::{AvatarSpec, render_avatar};
use super::message_actions;
use super::message_row::{self, RowBar};
use crate::client_view::ClientView;
use crate::parity_probe::FlxExt as _;
use crate::format::SystemIcon;
use crate::icons::AppIcon;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::view_model::{MessageRow, SystemRow};

/// Groups consecutive flat [`MessageRow`]s into scroller items matching the
/// official `channel.message-group.group` structure. Dividers, channel-start
/// banners, and system messages always start their own group.
pub(crate) fn compute_row_groups(rows: &[MessageRow]) -> Vec<Range<usize>> {
    let mut groups: Vec<Range<usize>> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let starts_group = i == 0
            || row.group_start
            || row.channel_start.is_some()
            || row.day_divider.is_some()
            || row.new_divider
            || row.system.is_some()
            || rows[i - 1].system.is_some()
            || row.blocked != rows[i - 1].blocked
            || row.spam != rows[i - 1].spam;
        let split_long_run = !starts_group && groups.last().is_some_and(|g| splits_long_run(g.len(), row));
        if starts_group || split_long_run {
            groups.push(i..i + 1);
        } else if let Some(last) = groups.last_mut() {
            last.end = i + 1;
        }
    }
    groups
}

/// Rows a group keeps before a long same-author run may be cut into several scroller items.
const RUN_CHUNK_MIN_ROWS: usize = 24;
/// A run is always cut once its item holds this many rows.
const RUN_CHUNK_MAX_ROWS: usize = 64;

/// Advanced > Message action bar switches (`advanced_flags` ids of the modal rows).
fn bar_prefs(prefs: &crate::prefs::PrefsStore, shift_held: bool) -> message_actions::BarPrefs {
    message_actions::BarPrefs {
        show: prefs.advanced_flag("advanced-modal-action-bar", true),
        only_more: prefs.advanced_flag("advanced-modal-action-bar-more", false),
        quick_reactions: prefs.advanced_flag("advanced-modal-action-bar-reactions", true),
        shift_expand: prefs.advanced_flag("advanced-modal-action-bar-shift", true),
        shift_held,
    }
}

/// A same-author run of hundreds of messages would be one scroller item: every frame lays out all of its
/// rows and a page splice replaces the whole item (the reading position is lost). Cut such runs into
/// items of 24..=64 rows at message-id based boundaries, so a loaded page does not move the cuts of the
/// rows already shown. Ordinary groups (under 24 rows) are never split.
fn splits_long_run(group_len: usize, row: &MessageRow) -> bool {
    group_len >= RUN_CHUNK_MAX_ROWS
        || (group_len >= RUN_CHUNK_MIN_ROWS && (row.id.0 >> 22).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 60 == 0)
}

/// True when the item after `groups[ix]` only continues the same run (a cut from [`splits_long_run`]):
/// no spacer between the two items then.
fn continues_run(rows: &[MessageRow], groups: &[Range<usize>], ix: usize) -> bool {
    groups.get(ix + 1).and_then(|g| rows.get(g.start)).is_some_and(|r| {
        !r.group_start && r.channel_start.is_none() && r.day_divider.is_none() && !r.new_divider && r.system.is_none()
    })
}

/// `handle` is `view`'s own entity: row clicks (reactions, reply jumps,
/// the action bar) go to it.
pub fn render(view: &ClientView, handle: WeakEntity<ClientView>, theme: &Theme) -> AnyElement {
    let placeholder = if view.guild_unavailable {
        Some(l10n::tr("Community temporarily unavailable"))
    } else if view.selected_channel.is_none() {
        Some(l10n::tr("Select a channel"))
    } else if view.loading_history && view.rows.borrow().is_empty() {
        Some(l10n::tr("Loading…"))
    } else {
        None
    };
    if let Some(text) = placeholder {
        return div().flex_1().p_4().text_color(theme.muted_foreground).child(text).into_any_element();
    }
    let load_error_bar = view.history_load_error.clone().map(|err| {
        let retry_handle = handle.clone();
        let loading = view.loading_history;
        div()
            .id("load-error-bar")
            .debug_selector(|| "load-error-bar".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_4()
            .py(px(6.))
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.background_secondary)
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.danger).child(err))
            .child(
                Button::new("load-error-retry-btn")
                    .primary()
                    .small()
                    .disabled(loading)
                    .label(l10n::tr("Retry"))
                    .on_click(move |_, _, cx| {
                        let _ = retry_handle.update(cx, |v, cx| v.retry_load_history(cx));
                    }),
            )
            .into_any_element()
    });
    if view.rows.borrow().is_empty()
        && view.selected_channel.is_some()
        && !view.channel_title.is_empty()
    {
        let banner = if view.place == crate::view_model::Place::Home {
            let dm_item = view
                .selected_channel
                .and_then(|id| view.channels.iter().find(|c| c.id == id));
            let dm_user_id = dm_item
                .and_then(|c| c.dm_user_id.or(Some(c.id)))
                .or(view.selected_channel)
                .unwrap_or(fluxer_client_core::state::Snowflake(0));
            let dm_avatar_url = dm_item.and_then(|c| c.dm_avatar_url.clone());
            dm_start(&view.channel_title, dm_user_id, dm_avatar_url, theme)
        } else {
            let display: SharedString = format!("{}{}", view.channel_glyph, view.channel_title).into();
            channel_start(&display, theme)
        };
        return div()
            .id("message-pane")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(load_error_bar)
            .child(div().flex_1().flex().flex_col().justify_end().child(banner))
            .into_any_element();
    }
    // Prefetch uncached message invite embeds outside the scroller's layout callback.
    {
        let rows_ref = view.rows.borrow();
        for row in rows_ref.iter() {
            for invite in &row.invite_embeds {
                if matches!(invite.status, crate::view_model::InviteEmbedStatus::Pending) {
                    view.backend.ensure_invite_embed_fetched(invite.code.to_string());
                }
            }
        }
    }
    let rows = view.rows.clone();
    let row_groups = view.row_groups.clone();
    let leave = handle.clone();
    let (picker, hovered) = (view.reaction_picker, view.hovered_message);
    let bar_prefs = bar_prefs(&view.prefs, view.shift_held);
    let highlighted_id = view
        .highlighted_message
        .filter(|(ch, _)| Some(*ch) == view.selected_channel)
        .map(|(_, id)| id)
        .or(view.keyboard_message);
    let theme = *theme;
    // Only reads the rows and groups: the scroller calls this during layout.
    let list = MessageScroller::new("messages", view.scroller.clone(), move |ix, window, cx| {
        let rows = rows.borrow();
        let groups = row_groups.borrow();
        let is_first_group = ix == 0;
        let has_next_group = ix + 1 < groups.len() && !continues_run(&rows, &groups, ix);
        let Some(range) = groups.get(ix).cloned() else {
            return div().into_any_element();
        };
        let Some(group_rows) = rows.get(range) else {
            return div().into_any_element();
        };
        render_group(
            group_rows,
            ix,
            is_first_group,
            has_next_group,
            &theme,
            &handle,
            picker,
            hovered,
            highlighted_id,
            bar_prefs,
            window,
            cx,
        )
    })
    // The scroller's default row wrapper adds 32px below and 12px beside
    // every row; rows carry their own spacing.
    .with_row_style(StyleRefinement::default().pb(px(0.)).px(px(0.)));
    // Rows set the hovered message on mouse moves; leaving the list clears it.
    let smooth_scrolling = view.prefs.advanced_flag("accessibility-smooth-scrolling", true);
    let (wheel, drag) = (leave.clone(), leave.clone());
    div()
        .id("message-pane")
        .flex_1()
        .min_h_0()
        // Official stream bottom space: last message ends 25px above the composer (2px row padding + 23px).
        .pb(px(16.))
        .flx("channel.messages.messages-wrapper")
        .flx("channel.messages.scroller-container")
        .flx("channel.messages.scroller")
        .when(smooth_scrolling, |d| {
            d.child(smooth_wheel(
                ("message-wheel", view.selected_channel.map_or(0, |id| id.0)),
                true,
            ))
        })
        .on_hover(move |hovered, _, cx| {
            if !*hovered {
                let _ = leave.update(cx, |v, cx| v.hover_message(None, cx));
            }
        })
        .on_scroll(move |_, _, cx| {
            let _ = wheel.update(cx, |v, _| v.suppress_jump_scroll = false);
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let _ = drag.update(cx, |v, _| v.suppress_jump_scroll = false);
        })
        .children(load_error_bar)
        .child(list)
        .into_any_element()
}

const WHEEL_MS: f32 = 190.0;
const WHEEL_PX_PER_LINE: f32 = 100.0 / 3.0;

thread_local! {
    static REPLAYING_WHEEL: Cell<bool> = const { Cell::new(false) };
}

struct WheelStep {
    started: Instant,
    pixels: f32,
    applied: f32,
}

#[derive(Default)]
struct WheelAnimation {
    hitbox: Option<Hitbox>,
    pending: Vec<WheelStep>,
    scheduled: bool,
}

/// Capture line-based wheel impulses and feed their animation through the
/// existing scroller so its scroll limits, tail following and handlers stay active.
pub(super) fn smooth_wheel(id: impl Into<ElementId>, retain_lines: bool) -> impl IntoElement {
    let id = id.into();
    canvas(
        move |bounds, window, cx| {
            let state = window.use_keyed_state(id, cx, |_, _| Rc::new(RefCell::new(WheelAnimation::default())));
            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            (hitbox, state.read(cx).clone())
        },
        move |_, (hitbox, state), window, _| {
            state.borrow_mut().hitbox = Some(hitbox.clone());
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || REPLAYING_WHEEL.get()
                    || !hitbox.should_handle_scroll(window)
                {
                    return;
                }
                let ScrollDelta::Lines(delta) = event.delta else {
                    state.borrow_mut().pending.clear();
                    return;
                };
                if event.source != ScrollSource::Pointer || event.modifiers.modified()
                    || delta.x != 0.0 || delta.y == 0.0 || !delta.y.is_finite()
                {
                    return;
                }
                let mut animation = state.borrow_mut();
                if animation.pending.last().is_some_and(|step| step.pixels.signum() != delta.y.signum()) {
                    animation.pending.clear();
                }
                let pixels = delta.y * WHEEL_PX_PER_LINE;
                let reduced = crate::platform::wheel_smoothing_disabled();
                let initial = if reduced { pixels } else { wheel_position(pixels, 0.0, retain_lines) };
                if !reduced {
                    animation.pending.push(WheelStep {
                        started: Instant::now(),
                        pixels,
                        applied: initial,
                    });
                    if !animation.scheduled {
                        animation.scheduled = true;
                        next_wheel_frame(window, Rc::downgrade(&state), retain_lines);
                    }
                }
                cx.stop_propagation();
                window.defer(cx, move |window, cx| replay_wheel(initial, retain_lines, window, cx));
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn next_wheel_frame(window: &Window, state: Weak<RefCell<WheelAnimation>>, retain_lines: bool) {
    window.on_next_frame(move |window, cx| {
        let Some(animation) = state.upgrade() else { return };
        let mut animation = animation.borrow_mut();
        if !animation.hitbox.as_ref().is_some_and(|hitbox| hitbox.should_handle_scroll(window)) {
            animation.pending.clear();
        }
        let now = Instant::now();
        let mut delta = 0.0;
        animation.pending.retain_mut(|step| {
            let t = (now.duration_since(step.started).as_secs_f32() * 1000.0 / WHEEL_MS).min(1.0);
            let position = wheel_position(step.pixels, t, retain_lines);
            delta += position - step.applied;
            step.applied = position;
            t < 1.0
        });
        animation.scheduled = !animation.pending.is_empty();
        if animation.scheduled {
            next_wheel_frame(window, state, retain_lines);
        }
        drop(animation);
        if delta != 0.0 {
            replay_wheel(delta, retain_lines, window, cx);
        }
    });
}

fn wheel_progress(t: f32) -> f32 {
    // Preserve a small immediate movement, then follow the sampled CDP curve.
    0.02 + 0.98 * (t * t * (3.0 - 2.0 * t))
}

fn wheel_position(distance: f32, t: f32, retain_lines: bool) -> f32 {
    // Round cumulative positions so virtual-list layout cannot accumulate
    // a rounding error from every subpixel step.
    let position = (distance * wheel_progress(t)).round();
    if retain_lines {
        // ListState resumes tail following within one pixel of the bottom.
        position.abs().max(2.0).min(distance.round().abs()).copysign(distance)
    } else {
        position
    }
}

fn replay_wheel(pixels: f32, retain_lines: bool, window: &mut Window, cx: &mut App) {
    let delta = if retain_lines {
        // MessageScroller's ScrollBounce converts lines using the window text style.
        ScrollDelta::Lines(point(0.0, pixels / window.line_height().as_f32()))
    } else {
        ScrollDelta::Pixels(point(px(0.0), px(pixels)))
    };
    REPLAYING_WHEEL.set(true);
    window.dispatch_event(PlatformInput::Scroll(ScrollEvent {
        position: window.mouse_position(),
        modifiers: window.modifiers(),
        delta,
        ..Default::default()
    }), cx);
    REPLAYING_WHEEL.set(false);
}

#[cfg(test)]
#[test]
fn wheel_curve_starts_immediately_and_settles_at_full_distance() {
    assert_eq!(wheel_progress(0.0), 0.02);
    assert_eq!(wheel_progress(1.0), 1.0);
    assert!(wheel_progress(0.75) - wheel_progress(0.5) > 1.0 - wheel_progress(0.75));
    assert_eq!(wheel_position(-100.0, 0.0, true), -2.0);
    assert_eq!(wheel_position(100.0 / 3.0, 0.0, true), 2.0);
    assert_eq!(wheel_position(-100.0, 1.0, true), -100.0);
}

/// One scroller item: a group of consecutive user messages (or a single system
/// message) with the channel-start header, the date separator and the "NEW"
/// divider above it when they apply.
#[allow(clippy::too_many_arguments)]
fn render_group(
    group_rows: &[MessageRow],
    index: usize,
    is_first_group: bool,
    has_next_group: bool,
    theme: &Theme,
    handle: &WeakEntity<ClientView>,
    picker: Option<fluxer_client_core::state::Snowflake>,
    hovered: Option<fluxer_client_core::state::Snowflake>,
    highlighted_id: Option<fluxer_client_core::state::Snowflake>,
    bar_prefs: message_actions::BarPrefs,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let scale = window.scale_factor();
    let Some(first) = group_rows.first() else {
        return div().into_any_element();
    };
    // The parts above a message, and system messages, have no action bar:
    // the pointer over them hovers no message.
    let no_message = |part: AnyElement| {
        let handle = handle.clone();
        div()
            .w_full()
            .on_mouse_move(move |_, _, cx| {
                let _ = handle.update(cx, |v, cx| v.hover_message(None, cx));
            })
            .child(part)
    };
    let mut column = div().flex().flex_col().w_full()
        .children(crate::parity_probe::scroll_anchor("channel.messages.scroller", index));
    if let Some(name) = &first.channel_start {
        column = column.child(no_message(channel_start(name, theme)));
    }
    if first.day_divider.is_some() || first.new_divider {
        column = column.child(no_message(divider(first.day_divider.clone(), first.new_divider, theme)));
    }
    if let Some(system) = &first.system {
        let mut message = no_message(render_system(first, system, theme)).into_any_element();
        if highlighted_id == Some(first.id) {
            message = highlight_wrapper(message, theme);
        }
        return column.child(message).into_any_element();
    }
    if first.blocked || first.spam {
        let is_spam = first.spam && !first.blocked;
        let count = group_rows.len();
        let revealed = window.use_keyed_state(("blocked-group-revealed", first.id.0), cx, |_, _| false);
        let is_revealed = *revealed.read(cx);
        let label = if is_spam {
            if count == 1 {
                l10n::tr("1 potential spammer message").to_owned()
            } else {
                format!("{count} {}", l10n::tr("potential spammer messages"))
            }
        } else if count == 1 {
            l10n::tr("1 blocked message").to_owned()
        } else {
            format!("{count} {}", l10n::tr("blocked messages"))
        };
        let toggle_label = if is_revealed {
            l10n::tr("Hide message")
        } else {
            l10n::tr("Show message")
        };
        let toggle_state = revealed.clone();
        let notice = div()
            .id(("blocked-group-header", first.id.0))
            .mx(px(16.))
            .my(px(4.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(theme.background_secondary)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .text_sm()
            .text_color(theme.muted_foreground)
            .flx("channel.blocked-messages-group.header")
            .child(Icon::new(AppIcon::Prohibit).xsmall().text_color(theme.muted_foreground))
            .child(label)
            .child(
                div()
                    .id(("blocked-group-toggle", first.id.0))
                    .cursor_pointer()
                    .text_color(theme.foreground)
                    .hover(|s| s.underline())
                    .on_click(move |_, window, cx| {
                        toggle_state.update(cx, |open, cx| {
                            *open = !*open;
                            cx.notify();
                        });
                        window.refresh();
                    })
                    .child(toggle_label),
            );
        column = column.child(no_message(notice.into_any_element()));
        if !is_revealed {
            return column.into_any_element();
        }
    }
    if is_first_group && first.group_start {
        let leave_view = handle.clone();
        column = column.child(
            div()
                .mx(px(16.))
                .h(px(theme.sizes.group_gap))
                .on_mouse_move(move |_, _, cx| {
                    let _ = leave_view.update(cx, |v, cx| v.hover_message(None, cx));
                }),
        );
    }
    // Official `channel.message-group.group`: normal-flow container inset 16px on
    // each side; each child article bleeds -16px to full chat width.
    let mut group_el = div()
        .flex()
        .flex_col()
        .mx(px(16.))
        .flx("channel.message-group.group");
    for row in group_rows {
        let bar = if picker == Some(row.id) {
            RowBar::QuickReactions
        } else if hovered == Some(row.id) {
            RowBar::Actions
        } else {
            RowBar::None
        };
        let mut message = if bar == RowBar::Actions && !bar_prefs.is_default() {
            // Only the hovered row carries the Advanced > Message action bar switches.
            let mut shaped = row.clone();
            shaped.actions.bar = bar_prefs;
            message_row::render(&shaped, theme, handle, bar, scale, cx)
        } else {
            message_row::render(row, theme, handle, bar, scale, cx)
        };
        if highlighted_id == Some(row.id) {
            message = highlight_wrapper(message, theme);
        }
        group_el = group_el.child(div().mx(px(-16.)).child(message));
    }
    column = column.child(group_el);
    if has_next_group {
        let leave_view = handle.clone();
        column = column.child(
            div()
                .mx(px(16.))
                .h(px(theme.sizes.group_gap))
                .flx("channel.channel-message-stream.push-spacer-if-needed.div")
                .on_mouse_move(move |_, _, cx| {
                    let _ = leave_view.update(cx, |v, cx| v.hover_message(None, cx));
                }),
        );
    }
    column.into_any_element()
}

fn highlight_wrapper(message: AnyElement, theme: &Theme) -> AnyElement {
    div()
        .relative()
        .w_full()
        .bg(theme.mention_bg)
        .debug_selector(|| "highlighted-message".to_owned())
        .child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(theme.brand))
        .child(message)
        .into_any_element()
}

/// `SystemMessage`: icon in the avatar column, text with names in bold,
/// then the time.
fn render_system(row: &MessageRow, system: &SystemRow, theme: &Theme) -> AnyElement {
    let (fg, muted_fg, sizes) = (theme.foreground, theme.muted_foreground, theme.sizes);
    let icon_color: Hsla = match system.icon {
        SystemIcon::Join => theme.join_icon,
        SystemIcon::Leave => theme.leave_icon,
        _ => muted_fg,
    };
    let bold = HighlightStyle { color: Some(fg), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
    let text = StyledText::new(system.text.clone()).with_highlights(system.bold.iter().map(|r| (r.clone(), bold)));
    let (icon_w, icon_pr) = if sizes.compact {
        (20., 6.)
    } else {
        (sizes.gutter, sizes.gutter - sizes.avatar)
    };
    div()
        .flex()
        .flex_row()
        .w_full()
        .px_4()
        .when(row.group_start, |d| d.pt(px(sizes.group_gap)))
        .pb(px(if sizes.compact { 1. } else { 2. }))
        .child(
            div()
                .w(px(icon_w))
                .flex_none()
                .flex()
                .justify_center()
                .pr(px(icon_pr))
                .text_color(icon_color)
                .font_weight(FontWeight::BOLD)
                .child(system.icon.glyph()),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(div().text_color(muted_fg).child(text))
                .child(div().text_color(muted_fg).text_xs().child(row.time.clone())),
        )
        .into_any_element()
}

/// `ChannelWelcomeSection`: "Welcome to #name" / "This is the start of #name."
fn channel_start(name: &SharedString, theme: &Theme) -> AnyElement {
    // `ChannelWelcomeSection.module.css`: container margin 1rem inside the 1rem list gutter,
    // 5rem icon box (`--guild-list-foreground`), heading margin-top 0.75rem, gap 0.25rem.
    div()
        .flex()
        .flex_col()
        .gap_1()
        .px(px(32.))
        .pt_4()
        // Measured against the official layout: the description ends 32px above the divider.
        .pb(px(47.))
        .child(
            div()
                .size(px(80.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.channel_welcome_icon_bg)
                .text_color(theme.foreground)
                .text_size(px(20.))
                .flx("channel.channel-welcome-section.pointer-events-none")
                .child(
                    div()
                        .size(px(48.))
                        .flex_none()
                        .flx("channel.channel-utils.get-icon.text-channel-icon")
                        .child(Icon::new(AppIcon::TextChannel).with_size(px(48.)).text_color(theme.foreground)),
                ),
        )
        .child(
            div()
                .mt(px(12.))
                .text_color(theme.foreground)
                .text_size(px(30.))
                .line_height(px(45.))
                .font_weight(FontWeight::SEMIBOLD)
                .flx("channel.channel-welcome-section.heading")
                .child(l10n::tr_args("Welcome to {channelDisplayName}", &[("channelDisplayName", name.as_ref())])),
        )
        .child(
            div()
                .text_color(theme.muted_foreground)
                .text_size(px(18.))
                .line_height(px(27.))
                .flx("channel.channel-welcome-section.description")
                .child(l10n::tr_args("This is the start of {channelDisplayName}.", &[("channelDisplayName", name.as_ref())])),
        )
        .into_any_element()
}

/// DM empty-state welcome banner: circular avatar + bold title +
/// `Say hi to {channel_title}. Your DM starts here.`
fn dm_start(
    name: &SharedString,
    user_id: fluxer_client_core::state::Snowflake,
    avatar_url: Option<SharedString>,
    theme: &Theme,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_4()
        .pt_4()
        .pb_4()
        .child(
            div()
                .debug_selector(|| "dm-banner-avatar".to_owned())
                .child(render_avatar(
                    AvatarSpec {
                        user_id,
                        avatar_url,
                        display_name: name.clone(),
                        size: theme.sizes.channel_start_icon,
                        status: None,
                        status_border_bg: None,
                    },
                    theme,
                )),
        )
        .child(
            div()
                .text_color(theme.foreground)
                .text_size(px(28.))
                .font_weight(FontWeight::BOLD)
                .child(name.clone()),
        )
        .child(
            div()
                .text_color(theme.muted_foreground)
                .child(format!("Say hi to {name}. Your DM starts here.")),
        )
        .into_any_element()
}

/// Date separator (`ChannelDivider`) and/or the red "NEW" divider.
fn divider(label: Option<SharedString>, new: bool, theme: &Theme) -> AnyElement {
    let line_color = if new { theme.danger } else { theme.background_modifier_accent };
    let line = move |id: &'static str| div().flex_1().h(px(2.)).bg(line_color).flx(id);
    // `ChannelDivider.container`: 20px tall, 0 1.25rem padding, text padding 0 0.75rem.
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .mx(px(16.))
        .px(px(20.))
        .h(px(20.))
        .flx("channel.channel-message-stream.render-channel-stream.divider")
        .child(line("channel.divider.line"));
    if let Some(label) = label {
        row = row
            .child(
                div()
                    .px(px(12.))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_tertiary)
                    .flx_text("channel.divider.text", label.to_string())
                    .child(label),
            )
            .child(line("channel.divider.line--2"));
    }
    if new {
        row = row.child(
            div()
                .px_1()
                .rounded(px(4.))
                .bg(theme.danger)
                .text_color(theme.on_fill)
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .child(l10n::tr("New")),
        );
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, FixedOffset};
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::state::{ClientState, LoadMode, Message, Snowflake};
    use serde_json::json;

    use super::compute_row_groups;
    use crate::view_model::message_pane_at;

    #[test]
    fn compute_row_groups_merges_consecutive_same_group_messages() {
        let mut state = ClientState::new();
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s",
                "user": { "id": "100", "username": "me" },
                "guilds": [{
                    "id": "1",
                    "properties": { "name": "G", "owner_id": "100" },
                    "roles": [{ "id": "1", "name": "@everyone", "permissions": "0" }],
                    "channels": [{ "id": "11", "type": 0, "name": "general", "position": 0 }],
                    "members": []
                }],
                "private_channels": [],
                "read_states": []
            }),
        });
        let msgs: Vec<Message> = vec![
            serde_json::from_value(json!({
                "id": "1003", "channel_id": "11", "content": "third",
                "timestamp": "2026-11-18T10:02:00+00:00",
                "author": { "id": "201", "username": "bob" }
            })).expect("msg3"),
            serde_json::from_value(json!({
                "id": "1002", "channel_id": "11", "content": "second",
                "timestamp": "2026-11-18T10:01:00+00:00",
                "author": { "id": "200", "username": "alice" }
            })).expect("msg2"),
            serde_json::from_value(json!({
                "id": "1001", "channel_id": "11", "content": "first",
                "timestamp": "2026-11-18T10:00:00+00:00",
                "author": { "id": "200", "username": "alice" }
            })).expect("msg1"),
        ];
        state.messages.load(Snowflake(11), msgs, LoadMode::Replace);
        let utc = FixedOffset::east_opt(0).expect("offset");
        let now = DateTime::parse_from_rfc3339("2026-11-18T12:00:00+00:00").expect("now").with_timezone(&utc);
        let rows = message_pane_at(&state, Snowflake(11), None, None, &now).rows;
        assert_eq!(rows.len(), 3);
        assert_eq!(compute_row_groups(&rows), vec![0..2, 2..3]);
    }

    fn single_author_rows(count: usize) -> Vec<crate::view_model::MessageRow> {
        let mut state = ClientState::new();
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s",
                "user": { "id": "100", "username": "me" },
                "guilds": [{
                    "id": "1",
                    "properties": { "name": "G", "owner_id": "100" },
                    "roles": [{ "id": "1", "name": "@everyone", "permissions": "0" }],
                    "channels": [{ "id": "11", "type": 0, "name": "general", "position": 0 }],
                    "members": []
                }],
                "private_channels": [],
                "read_states": []
            }),
        });
        // Newest first, one second apart, real snowflake layout (timestamp in the high bits).
        let msgs: Vec<Message> = (0..count)
            .rev()
            .map(|i| {
                let id = (1_700_000_000_000u64 + i as u64 * 1000) << 22;
                serde_json::from_value(json!({
                    "id": id.to_string(), "channel_id": "11", "content": format!("m{i}"),
                    "timestamp": format!("2026-11-18T10:{:02}:{:02}+00:00", i / 60, i % 60),
                    "author": { "id": "200", "username": "alice" }
                }))
                .expect("msg")
            })
            .collect();
        state.messages.load(Snowflake(11), msgs, LoadMode::Replace);
        let utc = FixedOffset::east_opt(0).expect("offset");
        let now = DateTime::parse_from_rfc3339("2026-11-18T12:00:00+00:00").expect("now").with_timezone(&utc);
        message_pane_at(&state, Snowflake(11), None, None, &now).rows
    }

    #[test]
    fn compute_row_groups_cuts_a_long_single_author_run_into_bounded_items() {
        let rows = single_author_rows(150);
        assert_eq!(rows.len(), 150);
        let groups = compute_row_groups(&rows);
        assert!(groups.len() >= 3, "150 rows must become several items: {groups:?}");
        assert_eq!(groups.first().map(|g| g.start), Some(0));
        assert_eq!(groups.last().map(|g| g.end), Some(150));
        for pair in groups.windows(2) {
            assert_eq!(pair[0].end, pair[1].start, "items must be contiguous");
        }
        for g in &groups[..groups.len() - 1] {
            assert!((24..=64).contains(&g.len()), "item size out of bounds: {g:?}");
        }
        // Only the first item starts a visible group (header); the cuts are continuations.
        assert!(rows.iter().enumerate().all(|(i, r)| r.group_start == (i == 0)));
    }

    #[test]
    fn compute_row_groups_keeps_ordinary_runs_whole() {
        let rows = single_author_rows(23);
        assert_eq!(compute_row_groups(&rows), vec![0..23]);
    }

    #[test]
    fn long_run_cuts_do_not_move_when_older_rows_are_prepended() {
        let rows = single_author_rows(200);
        let full = compute_row_groups(&rows);
        let tail = &rows[60..];
        let shifted: Vec<_> = compute_row_groups(tail).into_iter().map(|g| (g.start + 60)..(g.end + 60)).collect();
        // After the first cut the content-defined boundaries of the shorter list match the full list.
        let common: Vec<_> = full.iter().filter(|g| g.start > 60 + 64 && shifted.contains(g)).collect();
        let later: Vec<_> = full.iter().filter(|g| g.start > 60 + 64).collect();
        assert!(!later.is_empty());
        assert_eq!(common.len(), later.len(), "later cuts moved: full={full:?} shifted={shifted:?}");
    }
}
