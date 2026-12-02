//! Message history threshold modal (`MessageHistoryThresholdModal.tsx`,
//! `MessageHistoryThresholdContent.tsx`): opened from the bottom of the Roles tab sidebar
//! (`DesktopEntitySettingsView`) for members with Manage Community. A switch turns the threshold on (the
//! cutoff starts at the community's creation time) and a date field edits it; saving sends
//! `PATCH /guilds/{id}` with `message_history_cutoff` (`null` turns it off).
//!
//! TODO(backlog): the official date field is a calendar popover (`DateTimePickerField`) and the content
//! has a "How this works" accordion; here the date is typed as `YYYY-MM-DD HH:MM` (local time).

use chrono::{DateTime, LocalResult, NaiveDateTime, Utc};
use fluxer_client_core::rest::GuildPatch;
use fluxer_client_core::state::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, FontWeight, SharedString, Subscription, Window, div,
    prelude::*, px,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::overlay::{self, ModalSize, Overlay};
use crate::ui::l10n;

pub const CONTEXT: &str = "MessageHistoryModal";
/// Format of the typed local date.
const DATE_FORMAT: &str = "%Y-%m-%d %H:%M";

pub struct MessageHistoryModal {
    pub guild_id: Snowflake,
    pub seq: u64,
    pub enabled: bool,
    /// The instant the field text was derived from (stored cutoff, or the creation time after enabling):
    /// an untouched field keeps its full precision instead of the minute-rounded text.
    pub base: Option<DateTime<Utc>>,
    pub date_input: Entity<InputState>,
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
        let initial = format_instant(base);
        let date_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(l10n::tr("YYYY-MM-DD HH:MM"));
            state.set_value(initial, window, cx);
            state
        });
        let subscription = cx.subscribe_in(&date_input, window, |this: &mut Self, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => this.save_message_history(window, cx),
            InputEvent::Change => {
                if let Overlay::MessageHistory(modal) = &mut this.overlay {
                    modal.error = None;
                    cx.notify();
                }
            }
            _ => {}
        });
        let seq = self.next_thread_seq();
        let focus = date_input.read(cx).focus_handle(cx);
        let modal = Overlay::MessageHistory(MessageHistoryModal {
            guild_id,
            seq,
            enabled,
            base: Some(base),
            date_input,
            saving: false,
            error: None,
            _subscription: subscription,
        });
        let prev = std::mem::replace(&mut self.overlay, modal);
        if !matches!(prev, Overlay::None | Overlay::MessageHistory(_)) {
            self.overlay_parent = Some(prev);
        }
        window.focus(&focus, cx);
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
            modal.date_input.update(cx, |s, cx| s.set_value(format_instant(created), window, cx));
        }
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
        let text = modal.date_input.read(cx).value().to_string();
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
    let date_field = modal.enabled.then(|| {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_secondary)
                    .child(l10n::tr("Threshold date")),
            )
            .child(Input::new(&modal.date_input).disabled(saving))
    });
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
            this.close_overlay(window, cx);
        }))
        .child(header)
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
