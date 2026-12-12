//! Bottom of the message pane: the last error, the reply/edit bar, the
//! message input, the typing row and the connection status line.
//!
//! [`ComposerController`] is the composer's mode machine (Normal /
//! Replying / Editing) without any GPUI state, so the owner of the input
//! (`ClientView`) drives it from the input's events and [`key_hooks`].

use std::sync::atomic::{AtomicU8, Ordering};

use fluxer_client_core::state::{ClientState, MESSAGE_TYPE_REPLY, Message, MessageState, Snowflake};
use fluxer_client_theme::{CssStyleExt as _, css_generated::{textarea_button, textarea_input}};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Enter, Escape, IndentInline, InputContent, MoveDown, MoveUp, Textarea};
use gpui_kit::{AnyElement, App, Context, Div, MouseButton, SharedString, Window, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::emoji_picker::ExpressionTab;
use crate::ui::l10n;
use crate::ui::rail_tooltip;
use crate::ui::reply::ReplyingTo;

/// The last error, the autocomplete popup (`ui::autocomplete::render`)
/// and the mode bar above the input (from [`mode_bar`]), the input with
/// the key hooks around it, the typing row under it
/// (`ui::typing::typing_indicator`) and the connection status line.
#[inline(never)]
pub fn render_with(
    view: &ClientView,
    theme: &Theme,
    popup: Option<AnyElement>,
    top_bar: Option<AnyElement>,
    typing_row: AnyElement,
    keys: ComposerKeys<ClientView>,
    focus_ring: bool,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let blocked = view.selected_channel.and_then(|channel_id| view.backend.state().blocked_dm_recipient(channel_id));
    if let Some(user_id) = blocked {
        return div()
            .id("blocked-dm-barrier")
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .p_3()
            .border_t_1()
            .border_color(theme.border)
            .text_color(theme.muted_foreground)
            .child(l10n::tr("You blocked this user."))
            .child(
                Button::new("blocked-dm-unblock")
                    .small()
                    .label(l10n::tr("Unblock"))
                    .on_click(cx.listener(move |view, _, _, _| {
                        if view.backend.state().is_blocked(user_id) {
                            view.backend.remove_relationship(user_id);
                        }
                    })),
            )
            .into_any_element();
    }
    let paste_view = cx.weak_entity();
    let field = Textarea::new(&view.composer)
        .appearance(false)
        // The multi-line Textarea is 38px tall for one 22px line (8px inner padding); the official
        // box is 22px, so cancel the padding in layout.
        .my(px(-8.))
        // Official composer text and placeholder: 16px / 22px line (`flx-channel-textarea-composer`).
        .text_size(px(16.))
        .line_height(px(22.))
        .disabled(!view.can_send)
        .on_paste(move |item, _, cx| paste_view.update(cx, |v, cx| v.paste(item, cx)).unwrap_or(false));
    let tray = view
        .selected_channel
        .and_then(|channel_id| crate::ui::attachments::tray::render(view.attachments.files(channel_id), theme, cx));
    let can_send_online = view.can_send && view.composer_online();
    let upload = can_send_online.then(|| {
        div()
            .flex_none()
            .w(px(40.))
            .h(px(32.))
            .px(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .debug_selector(|| "composer-upload".to_owned())
            .flx("channel.lexical-channel-textarea-content.upload-button-column")
            .child(
                div()
                    .size(px(32.))
                    .flx("channel.lexical-channel-textarea-content.plus-button-above-backdrop.clear-slash-command")
                    .child(crate::ui::channel_popouts::track_trigger("composer-upload-btn"))
                    .children(composer_icon_slot())
                    .child(
                        div()
                            .flx("channel.textarea.textarea-button.tooltip")
                            .child(
                                Button::new("composer-upload-btn")
                                    .ghost()
                                    .with_size(px(textarea_button::BUTTON_HEIGHT))
                                    .css(textarea_button::apply_button, theme)
                                    .icon(composer_icon(AppIcon::Plus, theme))
                                    .tooltip(l10n::tr("Open menu"))
                                    .accessibility_label(l10n::tr("Open menu"))
                                    .on_click(cx.listener(|v, ev: &gpui_kit::ClickEvent, window, cx| {
                                        v.toggle_composer_plus_menu(ev.position(), window, cx);
                                    })),
                            ),
                    ),
            )
    });
    let gifs_btn = (can_send_online && view.backend.gif_enabled() && view.prefs.data.composer_show_gifs)
        .then(|| render_gifs_button(theme, cx));
    let gif_btn = (can_send_online && view.prefs.data.composer_show_media).then(|| {
        div()
            .id("composer-gif-wrap")
            .relative()
            .debug_selector(|| "composer-gif".to_owned())
            .flx("channel.textarea.textarea-buttons.textarea-button.expression-picker-toggle--2")
            .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
                if set_composer_tip(2, *hovered) {
                    cx.notify();
                }
            }))
            .child(crate::ui::channel_popouts::track_trigger("composer-gif-btn"))
            .child(
                Button::new("composer-gif-btn")
                    .ghost()
                    .with_size(px(textarea_button::BUTTON_HEIGHT))
                    .css(textarea_button::apply_button, theme)
                    .w(theme.rem(2.0))
                    .child(composer_glyph(AppIcon::Image, theme))
                    .accessibility_label(l10n::tr("Media"))
                    .on_click(cx.listener(|v, ev: &gpui_kit::ClickEvent, window, cx| {
                        let pos = gpui_kit::point(ev.position().x, (ev.position().y - px(24.)).max(px(120.)));
                        v.toggle_expression_tab(ExpressionTab::Media, pos, window, cx);
                    })),
            )
            .when(COMPOSER_TIP.load(Ordering::Relaxed) == 2, |d| {
                d.child(rail_tooltip::top(l10n::tr("Media"), &["CTRL", "SHIFT", "G"], theme))
            })
    });
    let sticker_btn = (view.can_send && view.prefs.data.composer_show_stickers).then(|| {
        div()
            .id("composer-sticker-wrap")
            .relative()
            .debug_selector(|| "composer-sticker".to_owned())
            .flx("channel.textarea.textarea-buttons.textarea-button.expression-picker-toggle--3")
            .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
                if set_composer_tip(3, *hovered) {
                    cx.notify();
                }
            }))
            .child(crate::ui::channel_popouts::track_trigger("composer-sticker-btn"))
            .child(
                Button::new("composer-sticker-btn")
                    .ghost()
                    .with_size(px(textarea_button::BUTTON_HEIGHT))
                    .css(textarea_button::apply_button, theme)
                    .w(theme.rem(2.0))
                    .child(composer_glyph(AppIcon::Sticker, theme))
                    .accessibility_label(l10n::tr("Stickers"))
                    .on_click(cx.listener(|v, ev: &gpui_kit::ClickEvent, window, cx| {
                        let pos = gpui_kit::point(ev.position().x, (ev.position().y - px(24.)).max(px(120.)));
                        v.toggle_expression_tab(ExpressionTab::Stickers, pos, window, cx);
                    })),
            )
            .when(COMPOSER_TIP.load(Ordering::Relaxed) == 3, |d| {
                d.child(rail_tooltip::top(l10n::tr("Stickers"), &["CTRL", "S"], theme))
            })
    });
    let emoji = (view.can_send && view.prefs.data.composer_show_emoji).then(|| {
        div()
            .id("composer-emoji-wrap")
            .relative()
            .debug_selector(|| "composer-emoji".to_owned())
            .flx("channel.textarea.textarea-buttons.textarea-button.expression-picker-toggle--4")
            .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
                if set_composer_tip(4, *hovered) {
                    cx.notify();
                }
            }))
            .child(crate::ui::channel_popouts::track_trigger("composer-emoji-btn"))
            .child(
                Button::new("composer-emoji-btn")
                    .ghost()
                    .with_size(px(textarea_button::BUTTON_HEIGHT))
                    .css(textarea_button::apply_button, theme)
                    .w(theme.rem(2.0))
                    .child(composer_glyph(AppIcon::Smiley, theme))
                    .accessibility_label(l10n::tr("Emojis"))
                    .on_click(cx.listener(|v, ev: &gpui_kit::ClickEvent, window, cx| {
                        let pos = gpui_kit::point(ev.position().x, (ev.position().y - px(24.)).max(px(120.)));
                        v.toggle_expression_tab(ExpressionTab::Emojis, pos, window, cx);
                    })),
            )
            .when(COMPOSER_TIP.load(Ordering::Relaxed) == 4, |d| {
                d.child(rail_tooltip::top(l10n::tr("Emojis"), &["CTRL", "E"], theme))
            })
    });
    let send_btn = (can_send_online && view.prefs.data.composer_show_send).then(|| render_send_button(theme, cx));
    let composer_raw = view.composer.read(cx).value().to_string();
    let slash_bar = matches!(view.composer_mode.mode(), ComposerMode::Normal)
        .then(|| crate::ui::slash_commands::active_command(&composer_raw))
        .flatten()
        .map(|cmd| crate::ui::slash_commands::render_param_bar(cmd, theme));
    let mass_mention_bar = view.pending_mass_mention.as_ref().map(|mention| {
        render_mass_mention_confirm(mention, theme, cx)
    });
    let wire_len = crate::ui::composer_text::wire_text(view.composer.read(cx)).encode_utf16().count();
    let counter = character_counter(wire_len);
    let slowmode_interval = view
        .selected_channel
        .map(|ch| view.backend.state().channel_slowmode_seconds(ch))
        .unwrap_or(0);
    let slowmode_remaining = if slowmode_interval > 0 {
        view.selected_channel.map(|ch| view.slowmode_remaining_secs(ch)).unwrap_or(0)
    } else {
        0
    };
    let input = div()
        .flex()
        .flex_col()
        .children(popup)
        .children(mass_mention_bar)
        .children(tray)
        .children(slash_bar)
        .children(top_bar)
        .child(
            div()
                .css(textarea_input::apply_textarea_outer, theme)
                .css(textarea_input::apply_textarea_outer_row, theme)
                .rounded(px(theme.sizes.composer_radius))
                .px(px(10.))
                .flx("channel.lexical-channel-textarea-content.textarea-outer")
                .child(
                    div()
                        .css(textarea_input::apply_main_wrapper_dense, theme)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.))
                        .py(px(13.))
                        .flx("channel.lexical-channel-textarea-content.render-section.flx-channel-textarea-section")
                        .flx("channel.lexical-channel-textarea-content.main-wrapper-dense")
                        .children(upload)
                        .child(
                            div()
                                .flex_1()
                                .min_h(px(32.))
                                .flex()
                                .items_center()
                                .flx("channel.lexical-channel-textarea-content.content-area-dense")
                                .child(
                                    div()
                                        .w_full()
                                        .min_h(px(22.))
                                        .flex()
                                        .items_center()
                                        .line_height(px(22.))
                                        .flx("channel.lexical-channel-textarea-content.flx-channel-textarea-composer")
                                        // Captured so the input itself never sees the right button: its own
                                        // handling of it stalled the window (no frames) on this field.
                                        .capture_any_mouse_down(cx.listener(
                                            |this, event: &gpui_kit::MouseDownEvent, window, cx| {
                                                if event.button != MouseButton::Right {
                                                    return;
                                                }
                                                cx.stop_propagation();
                                                this.close_overlay(window, cx);
                                                crate::ui::sidebar_menus::open_context_menu(
                                                    crate::ui::sidebar_menus::SidebarMenuKind::Composer,
                                                    this,
                                                    event,
                                                    cx,
                                                );
                                            },
                                        ))
                                        .child(field),
                                ),
                        )
                        .when(can_send_online, |d| {
                            d.child(
                                div()
                                    .css(textarea_input::apply_button_container_dense, theme)
                                    .flex_row()
                                    .px(px(4.))
                                    .flx("channel.textarea.textarea-buttons.button-container-dense")
                                    .children(gifs_btn)
                                    .children(gif_btn)
                                    .children(sticker_btn)
                                    .children(emoji)
                                    .children(send_btn),
                            )
                        }),
                ),
        );
    div()
        .flex()
        .flex_col()
        .children(view.error.clone().map(|e| div().px_4().text_color(theme.danger).child(e)))
        // Official: the textarea area is flush with the window bottom; the
        // typing row and connection status overlay the chat above it.
        .child(
            div().relative().h(px(0.)).w_full().child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(16.))
                    .right(px(16.))
                    .h(px(24.))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .flx("channel.lexical-channel-textarea-content.flx-channel-textarea-status-rail")
                    .child(div().absolute().left(px(-1.)).top(px(11.5)).size(px(1.)).overflow_hidden().flx("channel.typing-users.announcer"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .child(typing_row)
                            .children(render_status_right(slowmode_interval, slowmode_remaining, counter, theme)),
                    )
                    .when(!view.composer_online(), |d| {
                        let status = if matches!(view.gateway_status, crate::backend::GatewayStatus::Reconnecting { .. }) {
                            l10n::tr("Connection lost. Reconnecting…").into()
                        } else {
                            view.status.clone()
                        };
                        d.child(div().pb_1().text_xs().text_color(theme.muted_foreground).child(status))
                    }),
            ),
        )
        // The 6px frame is the outer box's margin: the official area itself has no padding.
        .child(div().flx("channel.channel-chat-layout.textarea-area").child(
            div().relative().mx(px(6.)).mb(px(6.)).child(key_hooks(input, keys, cx)).when(focus_ring, |d| d.child(focus_ring_overlay(theme))),
        ))
        .into_any_element()
}

/// Official `FocusRing` (`offset={-2}` on the textarea box): a 4px `--focus-primary` band starting 2px outside the box.
/// Drawn as a border-only overlay so it never changes the layout or catches input.
#[inline(never)]
fn focus_ring_overlay(theme: &Theme) -> impl IntoElement {
    div()
        .id("composer-focus-ring")
        .debug_selector(|| "composer-focus-ring".to_owned())
        .absolute()
        .top(px(-6.))
        .left(px(-6.))
        .right(px(-6.))
        .bottom(px(-6.))
        .rounded(px(theme.sizes.composer_radius + 6.))
        .border(px(4.))
        .border_color(theme.focus_primary)
}

/// Placeholder for the current channel and send permission.
pub fn placeholder(view: &ClientView) -> SharedString {
    if view.selected_channel.is_none() {
        l10n::tr("Select a channel").into()
    } else if view.can_send {
        let name = view.channel_title.as_ref();
        match view.channel_glyph {
            "#" | "📢" | "🧵" | "💬" => l10n::tr_args("Message #{channelName}", &[("channelName", name)]),
            "@" => l10n::tr_args("Message @{userName}", &[("userName", name)]),
            _ => l10n::tr_args("Message {groupName}", &[("groupName", name)]),
        }
        .into()
    } else {
        l10n::tr("You can't send messages in this channel.").into()
    }
}

/// Updates the input's placeholder when it changed.
pub fn sync_placeholder(view: &ClientView, window: &mut Window, cx: &mut Context<ClientView>) {
    let placeholder = placeholder(view);
    view.composer.update(cx, |s, cx| {
        if s.presentation().placeholder() != &placeholder {
            s.set_placeholder(placeholder, window, cx);
        }
    });
}

/// The message being edited in the composer.
#[derive(Debug, Clone, PartialEq)]
pub struct EditTarget {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    /// Content when editing started; the input is filled with it.
    pub original: String,
}

impl EditTarget {
    pub fn of(message: &Message) -> Self {
        Self { channel_id: message.channel_id, message_id: message.id, original: message.content.clone() }
    }
}

/// The newest sent message of the current user in `channel_id`, for Up
/// arrow editing (`MessageEditUtils.getLastEditableMessage`: own, not a
/// system message, not pending).
pub fn last_own_message(state: &ClientState, channel_id: Snowflake) -> Option<EditTarget> {
    let me = state.current_user_id()?;
    let window = state.messages.window(channel_id)?;
    window
        .messages
        .iter()
        .rev()
        .find(|m| m.author.id == me && m.state == MessageState::Sent && matches!(m.kind, 0 | MESSAGE_TYPE_REPLY))
        .map(EditTarget::of)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum ComposerMode {
    #[default]
    Normal,
    Replying(ReplyingTo),
    Editing(EditTarget),
}

/// What Enter should do with the composer text.
#[derive(Debug, Clone, PartialEq)]
pub enum Submit {
    /// Empty text outside editing: nothing to send.
    Nothing,
    Send { content: String },
    /// `Backend::send_reply`; the composer is back to Normal.
    Reply { content: String, target: ReplyingTo },
    /// `Backend::edit_message`; put `restore` (the draft from before the
    /// edit) back into the input.
    Edit { channel_id: Snowflake, message_id: Snowflake, content: String, restore: InputContent },
    /// Edit left unchanged: just leave editing and restore the draft.
    EditUnchanged { restore: InputContent },
    /// Edit emptied: ask to delete the message (`message_actions::
    /// confirm_delete`); the composer stays in Editing until
    /// the delete ([`ComposerController::message_deleted`]) or Esc.
    ConfirmDelete { channel_id: Snowflake, message_id: Snowflake },
}

/// What Esc did.
#[derive(Debug, Clone, PartialEq)]
pub enum EscapeOutcome {
    /// Normal mode: let the input handle Escape.
    Ignored,
    CancelledReply,
    /// Put `restore` back into the input.
    CancelledEdit { restore: InputContent },
}

/// Typing signal for an input change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypingSignal {
    /// Text present: `Backend::typing_started`.
    Started,
    /// Input cleared: `TypingSender::stopped`.
    Stopped,
    /// Editing: no typing indicator (the web client sends none either).
    None,
}

/// Persistable form of a draft: text plus mention tokens (byte range, wire id).
pub fn draft_record(content: &InputContent) -> crate::prefs::DraftRecord {
    crate::prefs::DraftRecord {
        text: content.text().to_string(),
        tokens: content
            .tokens()
            .iter()
            .map(|span| {
                let range = span.range();
                (range.start, range.end, span.token().id().to_string())
            })
            .collect(),
    }
}

/// Inverse of [`draft_record`]. A token that no longer fits its text is
/// dropped (the text stays).
pub fn draft_content(record: &crate::prefs::DraftRecord) -> InputContent {
    let mut content = InputContent::new(record.text.clone());
    for (start, end, wire) in &record.tokens {
        let Some(display) = record.text.get(*start..*end) else { continue };
        let token = gpui_kit::component::input::InlineToken::new(wire.clone(), display.to_owned());
        if let Ok(next) = content.clone().with_token(*start..*end, token) {
            content = next;
        }
    }
    content
}

/// The composer's mode machine.
#[derive(Debug, Clone)]
pub struct ComposerController {
    mode: ComposerMode,
    /// Input content from before editing started, restored afterwards.
    /// Kept with its tokens: a mention stashed as display text alone would
    /// be sent as `@name` and ping nobody.
    stashed_draft: InputContent,
}

impl Default for ComposerController {
    fn default() -> Self {
        Self { mode: ComposerMode::default(), stashed_draft: InputContent::new("") }
    }
}

impl ComposerController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mode(&self) -> &ComposerMode {
        &self.mode
    }

    /// Reply to a message. While editing, the edit is dropped and the
    /// returned draft goes back into the input first.
    pub fn start_reply(&mut self, target: ReplyingTo) -> Option<InputContent> {
        let restore = self.leave_edit();
        self.mode = ComposerMode::Replying(target);
        restore
    }

    /// Edit a message: returns the text to put into the input. The current
    /// input text is kept and restored when editing ends (unless already
    /// editing another message, whose draft stays stashed).
    pub fn start_edit(&mut self, target: EditTarget, current_input: impl Into<InputContent>) -> String {
        if !matches!(self.mode, ComposerMode::Editing(_)) {
            self.stashed_draft = current_input.into();
        }
        let text = target.original.clone();
        self.mode = ComposerMode::Editing(target);
        text
    }

    /// Flip the reply's `replied_user` mention.
    pub fn toggle_mention(&mut self) {
        if let ComposerMode::Replying(target) = &mut self.mode
            && target.can_mention
        {
            target.mention = !target.mention;
        }
    }

    pub fn escape(&mut self) -> EscapeOutcome {
        match std::mem::take(&mut self.mode) {
            ComposerMode::Normal => EscapeOutcome::Ignored,
            ComposerMode::Replying(_) => EscapeOutcome::CancelledReply,
            ComposerMode::Editing(_) => EscapeOutcome::CancelledEdit { restore: self.take_draft() },
        }
    }

    /// Up arrow: with an empty input and not already editing, start editing
    /// the message `last_own` finds. Returns the text for the input when
    /// editing started; `None` lets the input move its cursor as usual.
    pub fn arrow_up(&mut self, input_empty: bool, last_own: impl FnOnce() -> Option<EditTarget>) -> Option<String> {
        if !input_empty || matches!(self.mode, ComposerMode::Editing(_)) {
            return None;
        }
        let target = last_own()?;
        Some(self.start_edit(target, ""))
    }

    /// Enter with `text` in the input.
    pub fn submit(&mut self, text: &str, keep_attachments: bool) -> Submit {
        let content = text.trim();
        match &self.mode {
            ComposerMode::Editing(target) => {
                if content.is_empty() && !keep_attachments {
                    return Submit::ConfirmDelete { channel_id: target.channel_id, message_id: target.message_id };
                }
                let (channel_id, message_id) = (target.channel_id, target.message_id);
                let unchanged = content == target.original.trim();
                let restore = self.leave_edit().unwrap_or_else(|| InputContent::new(""));
                if unchanged {
                    Submit::EditUnchanged { restore }
                } else {
                    Submit::Edit { channel_id, message_id, content: content.to_owned(), restore }
                }
            }
            _ if content.is_empty() => Submit::Nothing,
            ComposerMode::Replying(target) => {
                let target = target.clone();
                self.mode = ComposerMode::Normal;
                Submit::Reply { content: content.to_owned(), target }
            }
            ComposerMode::Normal => Submit::Send { content: content.to_owned() },
        }
    }

    /// The open channel changed: replies and edits belong to the old one.
    /// Returns the draft to restore when an edit was dropped.
    pub fn channel_changed(&mut self) -> Option<InputContent> {
        let restore = self.leave_edit();
        self.mode = ComposerMode::Normal;
        restore
    }

    /// The target message was deleted: drop a reply or edit pointing at it.
    pub fn message_deleted(&mut self, message_id: Snowflake) -> Option<InputContent> {
        match &self.mode {
            ComposerMode::Replying(t) if t.message_id == message_id => {
                self.mode = ComposerMode::Normal;
                None
            }
            ComposerMode::Editing(t) if t.message_id == message_id => self.leave_edit(),
            _ => None,
        }
    }

    /// The reply or edit target a loaded message window no longer holds (deleted elsewhere).
    /// `contains(channel, message)` is `None` while that window is not loaded.
    pub fn missing_target(&self, contains: impl Fn(Snowflake, Snowflake) -> Option<bool>) -> Option<Snowflake> {
        let (channel_id, message_id) = match &self.mode {
            ComposerMode::Replying(t) => (t.channel_id, t.message_id),
            ComposerMode::Editing(t) => (t.channel_id, t.message_id),
            ComposerMode::Normal => return None,
        };
        (contains(channel_id, message_id) == Some(false)).then_some(message_id)
    }

    pub fn typing_signal(&self, text: &str) -> TypingSignal {
        if matches!(self.mode, ComposerMode::Editing(_)) {
            TypingSignal::None
        } else if text.trim().is_empty() {
            TypingSignal::Stopped
        } else {
            TypingSignal::Started
        }
    }

    fn leave_edit(&mut self) -> Option<InputContent> {
        if !matches!(self.mode, ComposerMode::Editing(_)) {
            return None;
        }
        self.mode = ComposerMode::Normal;
        Some(self.take_draft())
    }

    fn take_draft(&mut self) -> InputContent {
        std::mem::replace(&mut self.stashed_draft, InputContent::new(""))
    }
}

/// Key handlers of the composer owner. Each returns true when it handled
/// the key; the input then does not see it.
pub struct ComposerKeys<V> {
    pub on_escape: fn(&mut V, &mut Window, &mut Context<V>) -> bool,
    pub on_up: fn(&mut V, &mut Window, &mut Context<V>) -> bool,
    pub on_down: fn(&mut V, &mut Window, &mut Context<V>) -> bool,
    /// Tab and Enter (autocomplete pick).
    pub on_accept: fn(&mut V, &mut Window, &mut Context<V>) -> bool,
    /// Plain Enter when autocomplete did not consume it.
    pub on_enter: fn(&mut V, &mut Window, &mut Context<V>) -> bool,
}

/// Key context around the composer input; the layout's navigation
/// shortcuts are bound for `ClientView > Composer > Input` so they do not
/// fire in other inputs (the quick switcher's).
pub const CONTEXT: &str = "Composer";

/// Runs the handlers before the focused input inside `element` handles
/// Escape / MoveUp / MoveDown / Tab / Enter (capture phase).
pub fn key_hooks<V: 'static>(element: Div, keys: ComposerKeys<V>, cx: &mut Context<V>) -> Div {
    let ComposerKeys { on_escape, on_up, on_down, on_accept, on_enter } = keys;
    element
        .key_context(CONTEXT)
        .capture_action(cx.listener(move |view, _: &Escape, window, cx| {
            if on_escape(view, window, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |view, _: &MoveUp, window, cx| {
            if on_up(view, window, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |view, _: &MoveDown, window, cx| {
            if on_down(view, window, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |view, _: &IndentInline, window, cx| {
            if on_accept(view, window, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(move |view, action: &Enter, window, cx| {
            if !action.shift && (on_accept(view, window, cx) || on_enter(view, window, cx)) {
                cx.stop_propagation();
            }
        }))
}

/// The bar above the input for the mode: "Replying to X" or "Editing
/// message"; `None` in Normal mode.
pub fn mode_bar(
    mode: &ComposerMode,
    theme: &Theme,
    on_jump: impl Fn(Snowflake, Snowflake, &mut Window, &mut App) + 'static,
    on_toggle_mention: impl Fn(&mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    match mode {
        ComposerMode::Normal => None,
        ComposerMode::Replying(target) => {
            Some(crate::ui::reply::replying_to_bar(target, theme, on_jump, on_toggle_mention, on_cancel))
        }
        ComposerMode::Editing(_) => Some(editing_bar(theme, on_cancel)),
    }
}

/// Shows the remaining character count once within this many UTF-16 units of
/// [`crate::ui::attachments::MAX_MESSAGE_LENGTH`].
pub const CHAR_COUNTER_THRESHOLD: usize = 200;

/// Returns `Some((remaining, over_limit))` when the counter should be visible.
pub fn character_counter(wire_utf16_len: usize) -> Option<(isize, bool)> {
    let remaining = crate::ui::attachments::MAX_MESSAGE_LENGTH as isize - wire_utf16_len as isize;
    (remaining <= CHAR_COUNTER_THRESHOLD as isize).then_some((remaining, remaining < 0))
}

/// Formats slowmode remaining seconds as `MM:SS` (or `H:MM:SS` for >= 1h).
pub fn format_slowmode_remaining(secs: u32) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let s = secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{s:02}")
    } else {
        format!("{mins:02}:{s:02}")
    }
}

/// Returns `"@everyone"` or `"@here"` when the message contains a mass mention
/// outside fenced code blocks / inline code spans.
pub fn detects_mass_mention(text: &str) -> Option<&'static str> {
    let mut in_fence = false;
    let mut in_inline = false;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"```") {
            in_fence = !in_fence;
            i += 3;
            continue;
        }
        if !in_fence && bytes[i] == b'`' {
            in_inline = !in_inline;
            i += 1;
            continue;
        }
        if !in_fence && !in_inline && bytes[i] == b'@' {
            let boundary_before = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if boundary_before {
                for tag in ["@everyone", "@here"] {
                    if text[i..].starts_with(tag) {
                        let after = i + tag.len();
                        let boundary_after = after == bytes.len() || !bytes[after].is_ascii_alphanumeric();
                        if boundary_after {
                            return Some(tag);
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn render_status_right(
    slowmode_interval: u32,
    slowmode_remaining: u32,
    counter: Option<(isize, bool)>,
    theme: &Theme,
) -> Option<AnyElement> {
    if slowmode_interval == 0 && counter.is_none() {
        return None;
    }
    let mut row = div().flex().flex_row().items_center().gap(px(10.)).text_xs();
    if slowmode_interval > 0 {
        let label = if slowmode_remaining > 0 {
            format_slowmode_remaining(slowmode_remaining)
        } else {
            l10n::tr("Slowmode is enabled").to_owned()
        };
        row = row.child(
            div()
                .id("composer-slowmode-indicator")
                .debug_selector(|| "composer-slowmode-indicator".to_owned())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .text_color(if slowmode_remaining > 0 { theme.foreground } else { theme.muted_foreground })
                .child(label),
        );
    }
    if let Some((remaining, over)) = counter {
        row = row.child(
            div()
                .id("composer-char-counter")
                .debug_selector(|| "composer-char-counter".to_owned())
                .text_color(if over { theme.danger } else { theme.muted_foreground })
                .child(remaining.to_string()),
        );
    }
    Some(row.into_any_element())
}

fn render_mass_mention_confirm(mention: &str, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let prompt = format!("Notify everyone? This message mentions {mention}.");
    div()
        .id("mass-mention-confirm")
        .debug_selector(|| "mass-mention-confirm".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py(px(6.))
        .mb(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .text_sm()
        .text_color(theme.foreground)
        .child(div().flex_1().min_w_0().truncate().child(prompt))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    Button::new("mass-mention-cancel")
                        .ghost()
                        .small()
                        .label(l10n::tr("Cancel"))
                        .on_click(cx.listener(|v, _, _, cx| v.cancel_mass_mention(cx))),
                )
                .child(
                    Button::new("mass-mention-send")
                        .primary()
                        .small()
                        .label(l10n::tr("Send anyway"))
                        .on_click(cx.listener(|v, _, window, cx| v.confirm_mass_mention_send(window, cx))),
                ),
        )
        .into_any_element()
}

/// "Editing message · escape to cancel · enter to save" (`ChannelEditBar.tsx`).
pub fn editing_bar(theme: &Theme, on_cancel: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .rounded_t(px(8.))
        .bg(theme.muted)
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(div().flex_1().min_w_0().truncate().child(l10n::tr("Editing message")))
        .child(
            Button::new("edit-bar-cancel")
                .ghost()
                .compact()
                .icon(AppIcon::XCircle)
                .tooltip(l10n::tr("Cancel editing message"))
                .on_click(move |_, window, cx| on_cancel(window, cx)),
        )
        .into_any_element()
}

/// Items of the textarea right-click menu (`TextareaContextMenu.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComposerMenuAction {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl ClientView {
    /// Runs a textarea menu item on the focused composer by dispatching the
    /// input's own edit action, so paste keeps the clipboard image path of
    /// `on_paste`.
    /// Spellcheck suggestion: replaces `range` (UTF-8 bytes of the composer text) with `replacement` when the
    /// text there is still the word that was checked.
    pub(crate) fn replace_composer_word(
        &mut self,
        range: std::ops::Range<usize>,
        replacement: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::Focusable as _;
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let replacement = replacement.to_owned();
        self.composer.update(cx, |s, cx| {
            if s.value().get(range.clone()).is_some() {
                s.set_selected_range(range, cx);
                s.replace(replacement, window, cx);
            }
        });
    }

    pub(crate) fn run_composer_menu_action(
        &mut self,
        action: ComposerMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::Focusable as _;
        use gpui_kit::component::input as ops;
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let action: Box<dyn gpui_kit::Action> = match action {
            ComposerMenuAction::Undo => Box::new(ops::Undo),
            ComposerMenuAction::Redo => Box::new(ops::Redo),
            ComposerMenuAction::Cut => Box::new(ops::Cut),
            ComposerMenuAction::Copy => Box::new(ops::Copy),
            ComposerMenuAction::Paste => Box::new(ops::Paste),
            ComposerMenuAction::SelectAll => Box::new(ops::SelectAll),
        };
        window.dispatch_action(action, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::input::{Input, InputState};
    use gpui_kit::{Entity, Focusable as _, Render, TestAppContext};

    use super::*;

    fn reply_target(mention: bool) -> ReplyingTo {
        ReplyingTo {
            channel_id: Snowflake(11),
            message_id: Snowflake(5),
            author: "Ann".into(),
            mention,
            can_mention: true,
        }
    }

    fn edit_target() -> EditTarget {
        EditTarget { channel_id: Snowflake(11), message_id: Snowflake(7), original: "old text".to_owned() }
    }

    #[test]
    fn reply_mode_sends_a_reply_then_returns_to_normal() {
        let mut c = ComposerController::new();
        assert_eq!(c.submit("  hi ", false), Submit::Send { content: "hi".to_owned() });
        assert_eq!(c.start_reply(reply_target(true)), None);
        c.toggle_mention();
        assert_eq!(c.submit("   ", false), Submit::Nothing, "empty reply keeps the mode");
        assert!(matches!(c.mode(), ComposerMode::Replying(_)));
        assert_eq!(c.submit("yo", false), Submit::Reply { content: "yo".to_owned(), target: reply_target(false) });
        assert_eq!(c.mode(), &ComposerMode::Normal);
    }

    #[test]
    fn escape_cancels_reply_and_edit() {
        let mut c = ComposerController::new();
        assert_eq!(c.escape(), EscapeOutcome::Ignored);
        c.start_reply(reply_target(true));
        assert_eq!(c.escape(), EscapeOutcome::CancelledReply);
        assert_eq!(c.mode(), &ComposerMode::Normal);
        assert_eq!(c.start_edit(edit_target(), "my draft"), "old text");
        assert_eq!(c.escape(), EscapeOutcome::CancelledEdit { restore: "my draft".into() });
        assert_eq!(c.mode(), &ComposerMode::Normal);
    }

    #[test]
    fn edit_submit_outcomes() {
        let mut c = ComposerController::new();
        c.start_edit(edit_target(), "draft");
        assert_eq!(
            c.submit("", false),
            Submit::ConfirmDelete { channel_id: Snowflake(11), message_id: Snowflake(7) },
            "emptied edit asks to delete"
        );
        assert!(matches!(c.mode(), ComposerMode::Editing(_)));
        assert_eq!(c.submit("old text ", false), Submit::EditUnchanged { restore: "draft".into() });
        c.start_edit(edit_target(), "draft");
        assert_eq!(
            c.submit(" ", true),
            Submit::Edit {
                channel_id: Snowflake(11),
                message_id: Snowflake(7),
                content: String::new(),
                restore: "draft".into(),
            },
        );
        c.start_edit(edit_target(), "");
        assert_eq!(
            c.submit("new text", false),
            Submit::Edit {
                channel_id: Snowflake(11),
                message_id: Snowflake(7),
                content: "new text".to_owned(),
                restore: "".into()
            }
        );
        assert_eq!(c.mode(), &ComposerMode::Normal);
    }

    #[test]
    fn arrow_up_edits_only_from_an_empty_input() {
        let mut c = ComposerController::new();
        assert_eq!(c.arrow_up(false, || Some(edit_target())), None, "text in the input: cursor movement");
        assert_eq!(c.arrow_up(true, || None), None, "no own message");
        assert_eq!(c.arrow_up(true, || Some(edit_target())).as_deref(), Some("old text"));
        assert_eq!(c.arrow_up(true, || panic!("already editing")), None);
        assert_eq!(c.typing_signal("x"), TypingSignal::None);
        assert_eq!(c.channel_changed(), Some("".into()));
        assert_eq!(c.typing_signal("x"), TypingSignal::Started);
        assert_eq!(c.typing_signal(" "), TypingSignal::Stopped);
    }

    #[test]
    fn reply_while_editing_restores_the_draft() {
        let mut c = ComposerController::new();
        c.start_edit(edit_target(), "keep me");
        assert_eq!(c.start_reply(reply_target(true)), Some("keep me".into()));
        assert_eq!(c.message_deleted(Snowflake(5)), None);
        assert_eq!(c.mode(), &ComposerMode::Normal);
        c.start_edit(edit_target(), "again");
        assert_eq!(c.channel_changed(), Some("again".into()));
    }

    #[test]
    fn deleted_target_ends_the_edit_and_restores_the_draft() {
        let mut c = ComposerController::new();
        let target = edit_target();
        let (channel, message) = (target.channel_id, target.message_id);
        c.start_edit(target, "my draft");
        // Still there, or the window is not loaded: nothing happens.
        assert_eq!(c.missing_target(|_, _| Some(true)), None);
        assert_eq!(c.missing_target(|_, _| None), None);
        // Another user deleted it.
        let gone = c.missing_target(|ch, m| {
            assert_eq!((ch, m), (channel, message));
            Some(false)
        });
        assert_eq!(gone, Some(message));
        assert_eq!(c.message_deleted(message), Some("my draft".into()));
        assert_eq!(c.mode(), &ComposerMode::Normal);
        assert_eq!(c.missing_target(|_, _| Some(false)), None);
        // A reply to a deleted message is dropped without a draft.
        c.start_reply(reply_target(true));
        let reply = reply_target(true).message_id;
        assert_eq!(c.missing_target(|_, _| Some(false)), Some(reply));
        assert_eq!(c.message_deleted(reply), None);
        assert_eq!(c.mode(), &ComposerMode::Normal);
    }

    #[test]
    fn draft_record_round_trips_tokens() {
        use gpui_kit::component::input::InlineToken;
        let draft = InputContent::new("hi @Ann 한")
            .with_token(3..7, InlineToken::new("<@5>", "@Ann"))
            .expect("token over its text");
        let record = draft_record(&draft);
        assert_eq!(record.tokens, vec![(3, 7, "<@5>".to_owned())]);
        assert_eq!(draft_content(&record), draft);
        let plain = draft_content(&crate::prefs::DraftRecord { text: "ab".into(), tokens: vec![(0, 9, "<@1>".into())] });
        assert_eq!(plain, InputContent::new("ab"), "a token outside its text is dropped");
    }

    /// The stashed draft keeps its mention token, so restoring it after an
    /// edit still sends `<@id>` (not the display text `@Ann`).
    #[test]
    fn stashed_draft_keeps_tokens() {
        use gpui_kit::component::input::InlineToken;
        let draft = InputContent::new("hi @Ann ")
            .with_token(3..7, InlineToken::new("<@5>", "@Ann"))
            .expect("token over its text");
        let mut c = ComposerController::new();
        c.start_edit(edit_target(), draft.clone());
        let EscapeOutcome::CancelledEdit { restore } = c.escape() else { panic!("edit cancelled") };
        assert_eq!(restore, draft);
        assert_eq!(restore.tokens().len(), 1);
    }

    /// The composer owner in miniature: an input inside [`key_hooks`].
    struct Harness {
        input: Entity<InputState>,
        controller: ComposerController,
        last_own: Option<EditTarget>,
    }

    impl Harness {
        fn on_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
            match self.controller.escape() {
                EscapeOutcome::Ignored => false,
                EscapeOutcome::CancelledReply => true,
                EscapeOutcome::CancelledEdit { restore } => {
                    self.input.update(cx, |s, cx| s.set_value(restore, window, cx));
                    true
                }
            }
        }

        fn on_up(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
            let empty = self.input.read(cx).value().is_empty();
            let last_own = self.last_own.clone();
            match self.controller.arrow_up(empty, || last_own) {
                Some(text) => {
                    self.input.update(cx, |s, cx| s.set_value(text, window, cx));
                    true
                }
                None => false,
            }
        }
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let keys = ComposerKeys {
                on_escape: Harness::on_escape,
                on_up: Harness::on_up,
                on_down: |_, _, _| false,
                on_accept: |_, _, _| false,
                on_enter: |_, _, _| false,
            };
            key_hooks(div().size_full().child(Input::new(&self.input)), keys, cx)
        }
    }

    #[gpui_kit::test]
    fn up_arrow_edits_and_escape_restores_through_key_hooks(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut harness = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx));
            let view = cx.new(|_| Harness { input, controller: ComposerController::new(), last_own: Some(edit_target()) });
            harness = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let harness = harness.expect("window built its content");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let handle = harness.read(cx).input.focus_handle(cx);
            handle.focus(window, cx);
            let _ = window.draw(cx);
        });
        let value = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| harness.read(cx).input.read(cx).value().to_string())
        };

        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert_eq!(value(cx), "old text", "Up on an empty input edits the last own message");
        assert!(cx.update(|_, cx| matches!(harness.read(cx).controller.mode(), ComposerMode::Editing(_))));

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(value(cx), "", "Esc cancels the edit and restores the (empty) draft");
        assert!(cx.update(|_, cx| harness.read(cx).controller.mode() == &ComposerMode::Normal));

        // With text in the input, Up is left to the input.
        cx.simulate_input("draft");
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert_eq!(value(cx), "draft");
        assert!(cx.update(|_, cx| harness.read(cx).controller.mode() == &ComposerMode::Normal));
    }

    #[test]
    fn character_counter_and_mass_mention_helpers() {
        assert_eq!(character_counter(100), None);
        assert_eq!(character_counter(1800), Some((200, false)));
        assert_eq!(character_counter(2005), Some((-5, true)));
        assert_eq!(format_slowmode_remaining(5), "00:05");
        assert_eq!(format_slowmode_remaining(125), "02:05");
        assert_eq!(format_slowmode_remaining(3661), "1:01:01");
        assert_eq!(detects_mass_mention("hi @everyone!"), Some("@everyone"));
        assert_eq!(detects_mass_mention("ping @here"), Some("@here"));
        assert_eq!(detects_mass_mention("`@everyone`"), None);
        assert_eq!(detects_mass_mention("```\n@here\n```"), None);
        assert_eq!(detects_mass_mention("foo@everyone"), None);
    }
}

/// Which composer expression button (2 Media, 3 Stickers, 4 Emojis) shows its hover tooltip; 0 = none.
/// Window-wide singleton because the composer owns no hover state of its own.
static COMPOSER_TIP: AtomicU8 = AtomicU8::new(0);

/// Returns whether the shown tooltip changed, so callers notify only then.
fn set_composer_tip(idx: u8, hovered: bool) -> bool {
    if hovered {
        COMPOSER_TIP.swap(idx, Ordering::Relaxed) != idx
    } else {
        COMPOSER_TIP.compare_exchange(idx, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    }
}

/// Official 22x22 icon box; the official svg itself is 22x22 (CDP getBoundingClientRect, viewBox 0 0 256 256) (`channel.textarea.textarea-button.icon`).
/// Official `showGifButton` (only on instances with `services.gif_enabled`).
/// TODO(backlog): Phosphor `GifIcon` (no AppIcon yet), a text glyph stands in.
/// Kept out of line so the already large composer render frame does not grow (debug stack depth).
#[inline(never)]
#[inline(never)]
fn render_send_button(theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    div()
        .id("composer-send-wrap")
        .relative()
        .debug_selector(|| "composer-send".to_owned())
        .flx("channel.textarea.textarea-buttons.textarea-button.send-button")
        .child(
            Button::new("composer-send-btn")
                .ghost()
                .with_size(px(textarea_button::BUTTON_HEIGHT))
                .css(textarea_button::apply_button, theme)
                .w(theme.rem(2.0))
                .child(composer_glyph(AppIcon::PaperPlaneRight, theme))
                .accessibility_label(l10n::tr("Send message"))
                .on_click(cx.listener(|v, _, window, cx| {
                    v.submit(window, cx);
                })),
        )
        .into_any_element()
}

fn render_gifs_button(theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    div()
            .id("composer-gifs-wrap")
            .relative()
            .debug_selector(|| "composer-gifs".to_owned())
            .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
                if set_composer_tip(5, *hovered) {
                    cx.notify();
                }
            }))
            .child(crate::ui::channel_popouts::track_trigger("composer-gifs-btn"))
            .child(
                Button::new("composer-gifs-btn")
                    .ghost()
                    .with_size(px(textarea_button::BUTTON_HEIGHT))
                    .css(textarea_button::apply_button, theme)
                    .w(theme.rem(2.0))
                    .child(
                        div()
                            .flex_none()
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(theme.muted_foreground)
                            .child("GIF"),
                    )
                    .accessibility_label(l10n::tr("GIFs"))
                    .on_click(cx.listener(|v, ev: &gpui_kit::ClickEvent, window, cx| {
                        v.toggle_expression_tab(ExpressionTab::Gifs, ev.position(), window, cx);
                    })),
            )
            .when(COMPOSER_TIP.load(Ordering::Relaxed) == 5, |d| {
                d.child(rail_tooltip::top(l10n::tr("GIFs"), &["CTRL", "G"], theme))
            })
        .into_any_element()
}

fn composer_glyph(icon: AppIcon, theme: &Theme) -> Div {
    div()
        .css(textarea_button::apply_icon, theme)
        .flex()
        .items_center()
        .justify_center()
        .flx("channel.textarea.textarea-button.icon")
        .child(gpui_kit::component::Icon::new(icon).with_size(px(22.)).text_color(theme.muted_foreground))
}

/// Invisible box matching the 22px icon centred in the 32px button; carries the icon's flx tag
/// because gpui-component's Button owns the real icon element.
/// Probe-only (absent unless FLUXER_PARITY_PROBE=1).
fn composer_icon_slot() -> Option<gpui_kit::Div> {
    crate::parity_probe::enabled()
        .then(|| div().absolute().top(px(5.)).left(px(5.)).size(px(22.)).flx("channel.textarea.textarea-button.icon"))
}

/// Official textarea buttons draw 22px icons in `--text-primary-muted` (rgb(206,203,212) dark);
/// gpui-component's Button would otherwise recolour them with its own foreground.
fn composer_icon(icon: AppIcon, theme: &Theme) -> gpui_kit::component::Icon {
    gpui_kit::component::Icon::new(icon).with_size(px(22.)).text_color(theme.muted_foreground)
}
