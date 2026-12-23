//! Custom status editor (`CustomStatusModal.tsx`, `useCustomStatusDraft.tsx`, `CustomStatus.ts`,
//! `TimeWindowPresets.ts`): a "Set your status" modal with an emoji button, a 128 character text field,
//! a clear button, the "Clear after" expiry list and "Update my status". Saving goes through
//! `PATCH /users/@me/settings` (`custom_status`); an empty draft clears the status.
//!
//! The emoji button opens the shared emoji picker (`PickerTarget::CustomStatus`). The picker replaces the
//! single overlay slot, so the draft is parked in `ClientView::custom_status_draft` and the modal is
//! rebuilt from it once the picker closes (picked or dismissed).
//!
//! The profile preview card above the field (`ProfilePreview`) shows the avatar, name, tag, cached/fetched
//! bio & pronouns (`GET /users/{id}/profile`), and the draft status line.

use chrono::{DateTime, Duration, Local, Utc};
use fluxer_client_core::rest::{CustomStatus as CustomStatusPatch, UserSettingsPatch};
use fluxer_client_core::state::{CustomStatus, PartialEmoji};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, FontWeight, ObjectFit, Point, Role, SharedString,
    StyledImage as _, Subscription, Window, div, img, point, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::emoji_picker::sections::PickerTarget;
use crate::ui::overlay::{self, Overlay};
use crate::ui::{l10n, reactions};

pub const CONTEXT: &str = "CustomStatusModal";
/// `CUSTOM_STATUS_TEXT_LIMIT`.
pub const TEXT_LIMIT: usize = 128;

/// "Clear after" presets in menu order (`TimeWindowPresets.ts`, `never` first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expiry {
    Never,
    Minutes15,
    Minutes30,
    Hour1,
    Hours3,
    Hours4,
    Hours8,
    Hours24,
    Days3,
}

impl Expiry {
    pub const ALL: [Expiry; 9] = [
        Self::Never,
        Self::Minutes15,
        Self::Minutes30,
        Self::Hour1,
        Self::Hours3,
        Self::Hours4,
        Self::Hours8,
        Self::Hours24,
        Self::Days3,
    ];
    /// `DEFAULT_TIME_WINDOW_KEY`.
    pub const DEFAULT: Expiry = Self::Hours24;

    pub fn minutes(self) -> Option<i64> {
        match self {
            Self::Never => None,
            Self::Minutes15 => Some(15),
            Self::Minutes30 => Some(30),
            Self::Hour1 => Some(60),
            Self::Hours3 => Some(3 * 60),
            Self::Hours4 => Some(4 * 60),
            Self::Hours8 => Some(8 * 60),
            Self::Hours24 => Some(24 * 60),
            Self::Days3 => Some(3 * 24 * 60),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Never => l10n::tr("Don't clear"),
            Self::Minutes15 => l10n::tr("15 minutes"),
            Self::Minutes30 => l10n::tr("30 minutes"),
            Self::Hour1 => l10n::tr("1 hour"),
            Self::Hours3 => l10n::tr("3 hours"),
            Self::Hours4 => l10n::tr("4 hours"),
            Self::Hours8 => l10n::tr("8 hours"),
            Self::Hours24 => l10n::tr("24 hours"),
            Self::Days3 => l10n::tr("3 days"),
        }
    }

    /// `getTimeWindowKeyForExpiresAt`: no expiry is `Never`; otherwise the first finite preset whose
    /// duration plus the 60 s tolerance covers the remaining time (the last preset when none does, the
    /// default for an unparsable or past value).
    pub fn for_expires_at(expires_at: Option<&str>, now: DateTime<Utc>) -> Expiry {
        let Some(raw) = expires_at else { return Self::Never };
        let Ok(at) = DateTime::parse_from_rfc3339(raw) else { return Self::DEFAULT };
        let remaining = (at.with_timezone(&Utc) - now).num_seconds();
        if remaining <= 0 {
            return Self::DEFAULT;
        }
        Self::ALL
            .iter()
            .copied()
            .filter(|e| e.minutes().is_some())
            .find(|e| remaining <= e.minutes().unwrap_or(0) * 60 + 60)
            .unwrap_or(Self::Days3)
    }
}

/// Parked edit state while the emoji picker is open.
pub struct CustomStatusDraft {
    pub text: String,
    pub emoji: Option<PartialEmoji>,
    pub expiry: Expiry,
}

pub struct CustomStatusModal {
    pub input: Entity<InputState>,
    pub emoji: Option<PartialEmoji>,
    pub expiry: Expiry,
    pub menu_open: bool,
    /// Mount time: the "(today at 3:20 PM)" hints are computed from it (`mountedAt`).
    pub opened_at: DateTime<Utc>,
    pub _subscription: Subscription,
}

/// The own status as shown to others: `None` when empty or expired (`normalizeCustomStatus`).
/// Returns the text, the emoji label (unicode glyph or `emoji`) and the custom emoji image URL.
pub fn display_parts(
    status: &CustomStatus,
    media: Option<&str>,
    now: DateTime<Utc>,
) -> Option<(SharedString, Option<SharedString>, Option<SharedString>)> {
    if status
        .expires_at
        .as_deref()
        .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        .is_some_and(|at| at.with_timezone(&Utc) <= now)
    {
        return None;
    }
    let text = status.text.as_deref().unwrap_or("").replace(['\r', '\n'], " ").trim().to_owned();
    let emoji = status.emoji_name.as_deref().filter(|s| !s.is_empty());
    let url = media.and_then(|media| {
        reactions::emoji_url(
            media,
            &PartialEmoji { id: status.emoji_id, name: emoji.unwrap_or("").to_owned(), animated: false },
        )
    });
    (!text.is_empty() || emoji.is_some() || url.is_some())
        .then(|| (text.into(), emoji.or(status.emoji_id.map(|_| "emoji")).map(Into::into), url.map(Into::into)))
}

/// `{dayLabel} at {timeString}` hint of the "Clear after" list (`formatRelativeDayTimeLabel`).
fn relative_label(opened_at: DateTime<Utc>, target: DateTime<Utc>) -> String {
    let (reference, target) = (opened_at.with_timezone(&Local), target.with_timezone(&Local));
    let days = (target.date_naive() - reference.date_naive()).num_days();
    let day = match days {
        0 => l10n::tr("today"),
        1 => l10n::tr("tomorrow"),
        _ => target.format("%b %-d").to_string(),
    };
    let time = target.format("%-I:%M %p").to_string();
    l10n::tr_args("{dayLabel} at {timeString}", &[("dayLabel", &day), ("timeString", &time)])
}

/// Option label with its clear-time hint: `15 minutes (today at 3:20 PM)`.
fn expiry_text(expiry: Expiry, opened_at: DateTime<Utc>) -> String {
    match expiry.minutes() {
        None => expiry.label(),
        Some(minutes) => {
            format!("{} ({})", expiry.label(), relative_label(opened_at, opened_at + Duration::minutes(minutes)))
        }
    }
}

/// The wire payload for `draft` (`buildDraftStatus` + `toApiPayload`); `None` clears the status.
pub fn build_patch(text: &str, emoji: Option<&PartialEmoji>, expiry: Expiry, now: DateTime<Utc>) -> Option<CustomStatusPatch> {
    let text: String = text.trim().chars().take(TEXT_LIMIT).collect();
    if text.is_empty() && emoji.is_none() {
        return None;
    }
    Some(CustomStatusPatch {
        text: (!text.is_empty()).then_some(text),
        expires_at: expiry
            .minutes()
            .map(|m| (now + Duration::minutes(m)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        emoji_id: emoji.and_then(|e| e.id).map(|id| id.to_string()),
        emoji_name: emoji.map(|e| e.name.clone()),
    })
}

impl ClientView {
    /// Opens the editor on the saved status (or the parked draft after the emoji picker).
    #[inline(never)]
    pub(crate) fn open_custom_status_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Utc::now();
        let draft = self.custom_status_draft.take().unwrap_or_else(|| {
            let current = self.backend.state().user_settings.custom_status.clone();
            let active = current.filter(|s| display_parts(s, None, now).is_some());
            CustomStatusDraft {
                text: active.as_ref().and_then(|s| s.text.clone()).unwrap_or_default(),
                emoji: active.as_ref().and_then(|s| {
                    let name = s.emoji_name.clone().filter(|n| !n.is_empty())?;
                    Some(PartialEmoji { id: s.emoji_id, name, animated: s.emoji_animated.unwrap_or(false) })
                }),
                expiry: match &active {
                    Some(s) => Expiry::for_expires_at(s.expires_at.as_deref(), now),
                    None => Expiry::DEFAULT,
                },
            }
        });
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        self.user_area_popout_open = false;
        let initial = draft.text.clone();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(l10n::tr("What's happening?"));
            state.set_value(initial, window, cx);
            state
        });
        let subscription = cx.subscribe_in(&input, window, |this: &mut Self, input, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => this.save_custom_status(window, cx),
            InputEvent::Change => {
                let value = input.read(cx).value().to_string();
                if value.chars().count() > TEXT_LIMIT {
                    let cut: String = value.chars().take(TEXT_LIMIT).collect();
                    input.update(cx, |s, cx| s.set_value(cut, window, cx));
                }
                cx.notify();
            }
            _ => {}
        });
        let focus = input.read(cx).focus_handle(cx);
        self.overlay = Overlay::CustomStatus(CustomStatusModal {
            input,
            emoji: draft.emoji,
            expiry: draft.expiry,
            menu_open: false,
            opened_at: now,
            _subscription: subscription,
        });
        if let Some(me) = self.backend.state().current_user_id()
            && self.profile_cache.get(&(me, None)).is_none()
            && self.profile_in_flight.insert((me, None))
        {
            self.backend.request_profile(me, None);
        }
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Emoji button: parks the draft and opens the emoji picker for it.
    #[inline(never)]
    fn custom_status_pick_emoji(&mut self, anchor: Point<gpui_kit::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::CustomStatus(modal) = &self.overlay else { return };
        self.custom_status_draft = Some(CustomStatusDraft {
            text: modal.input.read(cx).value().to_string(),
            emoji: modal.emoji.clone(),
            expiry: modal.expiry,
        });
        self.open_emoji_picker(PickerTarget::CustomStatus, anchor, window, cx);
    }

    /// An emoji was picked (or the picker was dismissed): back to the editor.
    #[inline(never)]
    pub(crate) fn custom_status_emoji_picked(&mut self, emoji: Option<PartialEmoji>, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(emoji), Some(draft)) = (emoji, self.custom_status_draft.as_mut()) {
            draft.emoji = Some(emoji);
        }
        self.open_custom_status_modal(window, cx);
    }

    /// Clear button inside the field: resets the draft (the saved status changes on "Update my status").
    #[inline(never)]
    fn clear_custom_status_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::CustomStatus(modal) = &mut self.overlay else { return };
        modal.emoji = None;
        modal.input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    #[inline(never)]
    fn set_custom_status_expiry(&mut self, expiry: Expiry, cx: &mut Context<Self>) {
        let Overlay::CustomStatus(modal) = &mut self.overlay else { return };
        modal.expiry = expiry;
        modal.menu_open = false;
        cx.notify();
    }

    /// "Update my status": sends the draft (or clears the status when it is empty) and closes.
    #[inline(never)]
    pub(crate) fn save_custom_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::CustomStatus(modal) = &self.overlay else { return };
        let text = modal.input.read(cx).value().to_string();
        let custom_status = build_patch(&text, modal.emoji.as_ref(), modal.expiry, Utc::now());
        self.backend.update_user_settings(UserSettingsPatch { custom_status: Some(custom_status), ..Default::default() });
        self.close_overlay(window, cx);
    }
}

/// Emoji shown inside the field's button (`CustomStatusEmojiPreview`).
fn emoji_preview(emoji: &PartialEmoji, media: Option<&str>) -> AnyElement {
    match media.and_then(|m| reactions::emoji_url(m, emoji)) {
        Some(url) => img(SharedString::from(url)).size(px(22.)).object_fit(ObjectFit::Contain).into_any_element(),
        None => div().text_size(px(20.)).line_height(px(22.)).child(emoji.name.clone()).into_any_element(),
    }
}

/// Official modal root width (`CustomStatusModal.module.css`, measured 457px in the official app).
const MODAL_WIDTH: f32 = 457.;

/// Profile preview card (`ProfilePreview` with membership info, message button and label hidden): banner, avatar,
/// display name, tag and the draft status line, 305px wide and centered. Measured in the official app:
/// 2px border, header 140px (banner 105px, avatar box 86px at 10/55), 4px gap, content padding 8/16 with 8px gaps.
#[inline(never)]
fn profile_preview(view: &ClientView, modal: &CustomStatusModal, text: &str, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let media = view.backend.media();
    let card = {
        let state = view.backend.state();
        state.current_user_id().map(|me| {
            crate::profile::build_profile_card(&state, media, me, None, view.profile_cache.get(&(me, None)))
        })
    };
    let Some(card) = card else { return div().into_any_element() };
    let draft = CustomStatus {
        text: Some(text.to_owned()),
        emoji_id: modal.emoji.as_ref().and_then(|e| e.id),
        emoji_name: modal.emoji.as_ref().map(|e| e.name.clone()),
        ..Default::default()
    };
    let status = display_parts(&draft, media, Utc::now())
        .map(|(text, emoji, url)| (text.to_string(), emoji.map(|e| e.to_string()), url.map(|u| u.to_string())));
    let banner = div()
        .relative()
        .w_full()
        .h(px(105.3))
        .rounded_t(px(3.5))
        .overflow_hidden()
        .bg(gpui_kit::rgb(card.banner_color))
        .children(card.banner_url.clone().map(|url| {
            img(SharedString::from(url)).size_full().object_fit(ObjectFit::Cover)
        }))
        .flx("user.profile.profile-card.profile-card-banner.banner-wrapper.banner-context-menu");
    let avatar = div()
        .absolute()
        .left(px(10.))
        .top(px(55.))
        .size(px(86.))
        .p(px(3.))
        .rounded_full()
        .bg(theme.background)
        .flx("user.profile.profile-card.profile-card-banner.avatar-button.avatar-click")
        .child(crate::ui::avatar::render_avatar(
            crate::ui::avatar::AvatarSpec {
                user_id: card.user_id,
                avatar_url: card.avatar_url.clone().map(SharedString::from),
                display_name: card.display_name.clone().into(),
                size: 80.,
                status: None,
                status_border_bg: Some(theme.background),
            },
            theme,
        ));
    let info = div()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(24.))
                .min_w_0()
                .truncate()
                .text_size(px(20.))
                .line_height(px(24.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .flx("user.profile.profile-card.profile-card-user-info.name-row")
                .child(card.display_name.clone()),
        )
        .child(
            div()
                .h(px(18.))
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .text_size(px(14.))
                .line_height(px(18.))
                .text_color(theme.muted_foreground)
                .flx("user.profile.profile-card.profile-card-user-info.username-row")
                .child(div().truncate().child(card.username_tag.clone()))
                .when_some(
                    card.pronouns.as_deref().filter(|s| !s.is_empty()).map(str::to_owned),
                    |d, pronouns| {
                        d.child(div().flex_none().child("·")).child(
                            div()
                                .min_w_0()
                                .truncate()
                                .debug_selector(|| "custom-status-preview-pronouns".to_owned())
                                .child(pronouns),
                        )
                    },
                ),
        );
    let content = div()
        .mt(px(4.))
        .pt(px(8.))
        .px(px(16.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .flx("user.profile.profile-card.profile-card-content.content-section")
        .child(info)
        .children(status.map(|status| {
            div()
                .h(px(18.))
                .flex()
                .items_center()
                .flx("user.profile.profile-preview.profile-custom-status")
                .child(crate::ui::profile_popout::profile_custom_status(status, theme))
        }))
        .when_some(
            card.bio.as_deref().filter(|s| !s.is_empty()).map(str::to_owned),
            |d, bio| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .debug_selector(|| "custom-status-preview-bio".to_owned())
                        .child(bio),
                )
            },
        );
    let _ = cx;
    div()
        .w_full()
        .flex()
        .justify_center()
        .flx("user.custom-status-modal.preview-section")
        .child(
            div()
                .w(px(305.))
                .pb(px(12.))
                .border(px(2.))
                .border_color(theme.border)
                .rounded(px(6.))
                .bg(theme.background)
                .flex()
                .flex_col()
                .flx("user.profile.profile-card.profile-card-layout.profile-card")
                .child(div().relative().w_full().h(px(140.)).child(banner).child(avatar))
                .child(content),
        )
        .into_any_element()
}

/// The modal (`Modal` size medium): field row, expiry list and the update button.
#[inline(never)]
pub fn render(view: &ClientView, modal: &CustomStatusModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let media = view.backend.media();
    let text = modal.input.read(cx).value().to_string();
    let count = text.chars().count();
    let has_draft = modal.emoji.is_some() || !text.trim().is_empty();

    let emoji_button = div()
        .id("custom-status-emoji")
        .debug_selector(|| "custom-status-emoji".to_owned())
        .role(Role::Button)
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(theme.text_tertiary)
        .hover(|s| s.bg(theme.hover_bg))
        .child(match &modal.emoji {
            Some(emoji) => emoji_preview(emoji, media),
            None => Icon::new(AppIcon::SmileyRegular).with_size(px(22.)).text_color(theme.text_tertiary).into_any_element(),
        })
        .flx("user.custom-status-modal.emoji-button")
        .on_click(cx.listener(|this, ev: &gpui_kit::ClickEvent, window, cx| {
            let pos = ev.position();
            // The picker anchors by its bottom-right corner: open it below the button, start-aligned
            // (`position="bottom-start"`, `offsetMainAxis={8}`).
            let anchor = point(pos.x - px(16.) + px(this.emoji_picker_width), pos.y + px(16. + 8.) + px(this.emoji_picker_height));
            this.custom_status_pick_emoji(anchor, window, cx);
        }));
    let clear_button = has_draft.then(|| {
        div()
            .id("custom-status-clear")
            .debug_selector(|| "custom-status-clear".to_owned())
            .role(Role::Button)
            .size(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .text_color(theme.text_tertiary)
            .hover(|s| s.text_color(theme.foreground))
            .child(Icon::new(AppIcon::X).with_size(px(16.)))
            .flx("user.custom-status-modal.clear-button")
            .on_click(cx.listener(|this, _, window, cx| this.clear_custom_status_draft(window, cx)))
    });
    let field = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .w_full()
        .h(px(44.))
        .px(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_tertiary)
        .child(emoji_button)
        .child(div().flex_1().min_w_0().child(Input::new(&modal.input).appearance(false)))
        .children(clear_button)
        .flx("user.custom-status-modal.field");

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
                .child(l10n::tr("Set your status")),
        )
        .child(
            div()
                .id("custom-status-close")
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

    let counter = div()
        .flex()
        .justify_end()
        .text_size(px(12.))
        .text_color(theme.text_tertiary)
        .child(format!("{count}/{TEXT_LIMIT}"));

    let expiry_value = div()
        .id("custom-status-expiry")
        .debug_selector(|| "custom-status-expiry".to_owned())
        .role(Role::ComboBox)
        .flex_1()
        .min_w_0()
        .h(px(44.))
        .px(px(12.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_tertiary)
        .cursor_pointer()
        .text_size(px(14.))
        .text_color(theme.foreground)
        .child(div().truncate().child(expiry_text(modal.expiry, modal.opened_at)))
        .child(Icon::new(AppIcon::CaretDown).with_size(px(16.)).text_color(theme.text_tertiary))
        .flx("user.custom-status-modal.expiry-select")
        .on_click(cx.listener(|this, _, _, cx| {
            if let Overlay::CustomStatus(modal) = &mut this.overlay {
                modal.menu_open = !modal.menu_open;
                cx.notify();
            }
        }));
    let menu = modal.menu_open.then(|| {
        let hover_bg = theme.hover_bg;
        let mut list = div()
            .id("custom-status-expiry-menu")
            .debug_selector(|| "custom-status-expiry-menu".to_owned())
            .absolute()
            .bottom(px(52.))
            .left_0()
            .right_0()
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background_secondary)
            .shadow_lg()
            .occlude();
        for expiry in Expiry::ALL {
            let active = expiry == modal.expiry;
            let id = format!("custom-status-expiry-{expiry:?}");
            let selector = id.clone();
            list = list.child(
                div()
                    .id(SharedString::from(id))
                    .debug_selector(move || selector.clone())
                    .role(Role::Button)
                    .h(px(32.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(14.))
                    .text_color(theme.foreground)
                    .when(active, |d| d.bg(hover_bg))
                    .hover(move |s| s.bg(hover_bg))
                    .child(div().truncate().child(expiry_text(expiry, modal.opened_at)))
                    .flx("user.custom-status-modal.expiry-option")
                    .on_click(cx.listener(move |this, _, _, cx| this.set_custom_status_expiry(expiry, cx))),
            );
        }
        list
    });
    let footer = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .child(l10n::tr("Clear after")),
                )
                .child(expiry_value)
                .children(menu),
        )
        .child(
            div().debug_selector(|| "custom-status-save".to_owned()).flx("user.custom-status-modal.save-button").child(
                Button::new("custom-status-save")
                    .primary()
                    .label(l10n::tr("Update my status"))
                    .on_click(cx.listener(|this, _, window, cx| this.save_custom_status(window, cx))),
            ),
        );

    let content = div()
        .id("custom-status-modal")
        .debug_selector(|| "custom-status-modal".to_owned())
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
        .child(profile_preview(view, modal, &text, theme, cx))
        .child(div().flex().flex_col().gap(px(4.)).child(counter).child(field))
        .child(footer)
        .flx("user.custom-status-modal");

    let view = cx.weak_entity();
    overlay::modal_centered_width(content, MODAL_WIDTH, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

#[cfg(test)]
mod tests {
    use fluxer_client_core::state::Snowflake;

    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).expect("rfc3339").with_timezone(&Utc)
    }

    #[test]
    fn presets_match_the_official_list_and_order() {
        let minutes: Vec<_> = Expiry::ALL.iter().map(|e| e.minutes()).collect();
        assert_eq!(
            minutes,
            vec![None, Some(15), Some(30), Some(60), Some(180), Some(240), Some(480), Some(1440), Some(4320)]
        );
        assert_eq!(Expiry::DEFAULT, Expiry::Hours24);
    }

    #[test]
    fn expiry_is_recovered_from_the_saved_time_with_a_minute_of_tolerance() {
        let now = at("2026-12-02T10:00:00Z");
        assert_eq!(Expiry::for_expires_at(None, now), Expiry::Never);
        assert_eq!(Expiry::for_expires_at(Some("2026-12-02T10:15:30Z"), now), Expiry::Minutes15);
        assert_eq!(Expiry::for_expires_at(Some("2026-12-02T10:16:30Z"), now), Expiry::Minutes30);
        assert_eq!(Expiry::for_expires_at(Some("2026-12-02T13:00:00Z"), now), Expiry::Hours3);
        assert_eq!(Expiry::for_expires_at(Some("2026-12-02T09:00:00Z"), now), Expiry::DEFAULT);
        assert_eq!(Expiry::for_expires_at(Some("2027-01-01T00:00:00Z"), now), Expiry::Days3);
        assert_eq!(Expiry::for_expires_at(Some("not a date"), now), Expiry::DEFAULT);
    }

    #[test]
    fn patch_follows_the_official_payload_rules() {
        let now = at("2026-12-02T10:00:00Z");
        assert_eq!(build_patch("  ", None, Expiry::Hour1, now), None, "empty draft clears the status");
        let unicode = PartialEmoji { id: None, name: "🎮".to_owned(), animated: false };
        let patch = build_patch(" playing ", Some(&unicode), Expiry::Hour1, now).expect("patch");
        assert_eq!(patch.text.as_deref(), Some("playing"));
        assert_eq!(patch.expires_at.as_deref(), Some("2026-12-02T11:00:00.000Z"));
        assert_eq!((patch.emoji_id, patch.emoji_name.as_deref()), (None, Some("🎮")));
        let custom = PartialEmoji { id: Some(Snowflake(77)), name: "blob".to_owned(), animated: false };
        let patch = build_patch("", Some(&custom), Expiry::Never, now).expect("emoji only");
        assert_eq!((patch.text, patch.expires_at), (None, None));
        assert_eq!((patch.emoji_id.as_deref(), patch.emoji_name.as_deref()), (Some("77"), Some("blob")));
        let long = "a".repeat(300);
        assert_eq!(build_patch(&long, None, Expiry::Never, now).and_then(|p| p.text).map(|t| t.len()), Some(TEXT_LIMIT));
    }

    #[test]
    fn display_hides_expired_and_empty_statuses() {
        let now = at("2026-12-02T10:00:00Z");
        let status = |text: &str, expires: Option<&str>| CustomStatus {
            text: Some(text.to_owned()),
            expires_at: expires.map(str::to_owned),
            ..Default::default()
        };
        assert!(display_parts(&status("hi", None), None, now).is_some());
        assert!(display_parts(&status("hi", Some("2026-12-02T09:00:00Z")), None, now).is_none());
        assert!(display_parts(&status("hi", Some("2026-12-02T11:00:00Z")), None, now).is_some());
        assert!(display_parts(&status("  ", None), None, now).is_none());
    }
}
