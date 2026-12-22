//! The action bar shown over a hovered message (`MessageActionBar.tsx`):
//! quick emoji, react, edit (own) or reply, forward, create thread, and More,
//! which opens the message menu (`MessageContextMenu.tsx`: copy, delete, id). Buttons emit [`MessageAction`]s through a callback;
//! the copy actions are done by [`copy_to_clipboard`]. React opens
//! [`quick_reactions`] in place of the bar (there is no emoji picker yet).

use crate::ui::alert_center::alert_margin_top;
use std::rc::Rc;

use fluxer_client_core::state::{ClientState, Message, MessageState, PartialEmoji, Snowflake, bits};
use fluxer_client_theme::css_generated::message_action_bar as css;
use crate::icons::AppIcon;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, BoxShadow, ClipboardItem, ElementId, Hsla, IntoElement, Pixels, Point, Role, SharedString, Window, div,
    prelude::*, px, rgb, rgba,
};

use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::channel_popouts::track_trigger;
use crate::ui::l10n;

/// What a button of the action bar or an item of its "More" menu asks for.
/// Every button/item has its own variant, so each gets its own handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageAction {
    /// Open the reaction choices ([`quick_reactions`]).
    React,
    /// Reply to the message (composer goes to `Replying`).
    Reply,
    /// Edit the message (composer goes to `Editing`); own messages only.
    Edit,
    /// Retry sending a failed local message (`MessageStates.FAILED`).
    Retry,
    /// Delete after the confirm dialog ([`confirm_delete`]).
    Delete,
    /// Shift+click on delete: delete without confirming (TS behavior).
    DeleteNow,
    CopyText,
    CopyId,
    /// Developer mode only: shows the message record in a modal (`handleDebugMessage`).
    DebugMessage,
    /// Clear every reaction after the confirm dialog (`Remove all reactions`, MANAGE_MESSAGES).
    RemoveAllReactions,
    /// Toggle SUPPRESS_EMBEDS (`MessageCommands.toggleSuppressEmbeds`).
    SuppressEmbeds,
    /// Open the "More" menu ([`menu_groups`]) of the hovered message.
    More,
    Forward,
    /// Crosspost (publish) a message in an announcement channel after confirm dialog.
    Publish,
    /// Shift+click on publish: crosspost without confirm dialog (TS behavior).
    PublishNow,
    CreateThread,
    Translate,
    Pin,
    /// Shift+click on pin/unpin: toggle without confirm dialog (TS behavior).
    PinNow,
    Bookmark,
    MarkUnread,
    CopyLink,
    Speak,
    Report,
}

/// Built-in translation URL templates (`Translation.ts:11-47`).
pub const TRANSLATION_PROVIDERS: &[(&str, &str, &str)] = &[
    (
        "google_translate",
        "Google Translate",
        "https://translate.google.com/?sl=auto&tl=auto&text={query}&op=translate",
    ),
    (
        "deepl",
        "DeepL",
        "https://www.deepl.com/translator#auto/auto/{query}",
    ),
    (
        "bing_translator",
        "Bing Translator",
        "https://www.bing.com/translator/?text={query}",
    ),
    (
        "yandex_translate",
        "Yandex Translate",
        "https://translate.yandex.com/?text={query}",
    ),
    (
        "reverso",
        "Reverso",
        "https://www.reverso.net/text-translation#sl=auto&tl=eng&text={query}",
    ),
    (
        "linguee",
        "Linguee",
        "https://www.linguee.com/english-german/search?source=auto&query={query}",
    ),
    (
        "papago",
        "Papago",
        "https://papago.naver.com/?st={query}",
    ),
];

/// Builds a translation URL for `provider_id` by percent-encoding `text`.
pub fn build_translate_url(provider_id: &str, text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (_, _, template) = TRANSLATION_PROVIDERS.iter().find(|(id, _, _)| *id == provider_id)?;
    let encoded = fluxer_client_core::rest::encode_uri_component(trimmed);
    Some(template.replace("{query}", &encoded))
}

/// Built-in reverse image search URL templates (`ReverseImageSearch.ts:12-42`).
pub const REVERSE_IMAGE_SEARCH_PROVIDERS: &[(&str, &str, &str)] = &[
    ("google_lens", "Google Lens", "https://lens.google.com/uploadbyurl?url={url}"),
    ("yandex", "Yandex", "https://yandex.com/images/search?rpt=imageview&url={url}"),
    ("bing", "Bing", "https://www.bing.com/images/searchbyimage?cbir=sbi&imgurl={url}"),
    ("tineye", "TinEye", "https://tineye.com/search?url={url}"),
    ("saucenao", "SauceNAO", "https://saucenao.com/search.php?url={url}"),
    ("iqdb", "IQDB", "https://iqdb.org/?url={url}"),
];

/// Builds a reverse image search URL for `provider_id` by percent-encoding `image_url`.
pub fn build_reverse_image_search_url(provider_id: &str, image_url: &str) -> Option<String> {
    let trimmed = image_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (_, _, template) = REVERSE_IMAGE_SEARCH_PROVIDERS.iter().find(|(id, _, _)| *id == provider_id)?;
    let encoded = fluxer_client_core::rest::encode_uri_component(trimmed);
    Some(template.replace("{url}", &encoded))
}

/// Built-in web search engine URL templates (`SearchEngine.ts:11-36`).
pub const SEARCH_ENGINE_PROVIDERS: &[(&str, &str, &str)] = &[
    ("google", "Google", "https://www.google.com/search?q={query}"),
    ("bing", "Bing", "https://www.bing.com/search?q={query}"),
    ("duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q={query}"),
    ("yahoo", "Yahoo", "https://search.yahoo.com/search?p={query}"),
    ("ecosia", "Ecosia", "https://www.ecosia.org/search?q={query}"),
    ("brave_search", "Brave Search", "https://search.brave.com/search?q={query}"),
    ("startpage", "Startpage", "https://www.startpage.com/do/dsearch?query={query}"),
    ("yandex", "Yandex", "https://yandex.com/search/?text={query}"),
    ("wikipedia", "Wikipedia", "https://en.wikipedia.org/w/index.php?search={query}"),
    ("youtube", "YouTube", "https://www.youtube.com/results?search_query={query}"),
    ("github", "GitHub", "https://github.com/search?q={query}"),
    ("reddit", "Reddit", "https://www.reddit.com/search/?q={query}"),
];

/// Builds a web search URL for `provider_id` by percent-encoding `query`.
pub fn build_text_search_url(provider_id: &str, query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (_, _, template) = SEARCH_ENGINE_PROVIDERS.iter().find(|(id, _, _)| *id == provider_id)?;
    let encoded = fluxer_client_core::rest::encode_uri_component(trimmed);
    Some(template.replace("{query}", &encoded))
}

/// The message the bar acts on.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionTarget {
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub message_id: Snowflake,
    pub author: SharedString,
    /// Authored by the current user: edit is offered.
    pub own: bool,
    /// Own message, or Manage Messages in the channel.
    pub can_delete: bool,
    /// Sent (not pending/failed): react/reply/edit need a server id.
    pub sent: bool,
    /// Failed local send (`MessageState::Failed`): retry is offered when
    /// retryable in place (plain text or reply; failed file uploads restore
    /// their files to the attachment tray instead).
    pub can_retry: bool,
    pub content: SharedString,
    /// Author, or Manage Messages outside DMs (`canSuppressEmbeds`), on a
    /// message with embeds or with them already suppressed.
    pub can_suppress_embeds: bool,
    /// SUPPRESS_EMBEDS is set: the button offers to show them again.
    pub embeds_suppressed: bool,
    /// Permission to pin/unpin messages in the channel (`canPinMessage`).
    pub can_pin: bool,
    /// Message is currently pinned.
    pub pinned: bool,
    /// Message is currently bookmarked by the user.
    pub bookmarked: bool,
    /// Guild channel (threads are not offered in DMs).
    pub can_create_thread: bool,
    /// Manage Messages in a guild channel and the message has reactions (`Remove all reactions`).
    pub can_remove_all_reactions: bool,
    /// Announcement channel message that the user is allowed to publish (`canCrosspostMessage`).
    pub can_crosspost: bool,
    /// Message already has the `CROSSPOSTED` flag set.
    pub is_crossposted: bool,
    /// Developer mode is on: the menu offers Debug message.
    pub developer_mode: bool,
    /// Advanced > Message action bar switches (set by the message list for the hovered row).
    pub bar: BarPrefs,
}

/// `Accessibility.showMessageActionBar*` switches that shape the hover bar of a sent message.
/// Official defaults: bar shown, only-more off, quick reactions shown, shift-to-expand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarPrefs {
    pub show: bool,
    pub only_more: bool,
    pub quick_reactions: bool,
    pub shift_expand: bool,
    pub shift_held: bool,
}

impl Default for BarPrefs {
    fn default() -> Self {
        Self { show: true, only_more: false, quick_reactions: true, shift_expand: true, shift_held: false }
    }
}

impl BarPrefs {
    pub fn is_default(self) -> bool {
        self == Self::default()
    }
}

impl ActionTarget {
    pub fn of(state: &ClientState, message: &Message) -> Self {
        let own = state.current_user_id() == Some(message.author.id);
        let perms = state.channel_permissions(message.channel_id);
        let manage = perms & bits::MANAGE_MESSAGES != 0;
        let channel = state.channels.get(&message.channel_id);
        let guild_id = channel.and_then(|c| c.guild_id);
        let in_dm = guild_id.is_none();
        let can_pin = in_dm || (perms & bits::PIN_MESSAGES != 0);
        let can_crosspost = !in_dm
            && channel.is_some_and(|c| c.kind == fluxer_client_core::state::ChannelKind::GuildAnnouncement)
            && message.kind == 0
            && message.state == MessageState::Sent
            && !message.is_crosspost_copy()
            && (perms & bits::SEND_MESSAGES != 0)
            && (own || manage);
        let embeds_suppressed = message.suppresses_embeds();
        let has_embeds = embeds_suppressed || !message.embeds.is_empty();
        let can_retry = message.state == MessageState::Failed
            && message.nonce.is_some()
            && message.attachments.is_empty()
            && state.can_send_messages(message.channel_id);
        let author = message
            .author
            .global_name
            .clone()
            .unwrap_or_else(|| message.author.username.clone());
        Self {
            channel_id: message.channel_id,
            guild_id,
            message_id: message.id,
            author: author.into(),
            own,
            can_delete: own || manage,
            sent: message.state == MessageState::Sent,
            can_retry,
            content: message.content.clone().into(),
            can_suppress_embeds: has_embeds && (own || (manage && !in_dm)),
            embeds_suppressed,
            can_pin,
            pinned: message.pinned,
            bookmarked: state.is_message_saved(message.id),
            can_create_thread: !in_dm,
            can_remove_all_reactions: !in_dm && manage && message.reactions.iter().any(|r| r.count > 0),
            can_crosspost,
            is_crossposted: message.is_crossposted(),
            developer_mode: state.user_settings.developer_mode(),
            bar: BarPrefs::default(),
        }
    }
}

/// The inline hover-bar buttons for `target`, in bar order (after the quick
/// emoji): Add Reaction, Edit (own) or Reply, Forward, Publish (announcement),
/// Create Thread, More. A failed local message gets Retry and Delete instead.
pub fn bar_actions(target: &ActionTarget) -> Vec<MessageAction> {
    let mut actions = Vec::new();
    if target.sent {
        actions.push(MessageAction::React);
        actions.push(if target.own { MessageAction::Edit } else { MessageAction::Reply });
        actions.push(MessageAction::Forward);
        if target.can_crosspost {
            actions.push(MessageAction::Publish);
        }
        if target.can_create_thread {
            actions.push(MessageAction::CreateThread);
        }
        actions.push(MessageAction::More);
    } else {
        if target.can_retry {
            actions.push(MessageAction::Retry);
        }
        actions.push(MessageAction::Delete);
    }
    actions
}

/// One row of the "More" menu: the quick-reaction header, or an action item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuItem {
    QuickReactions,
    Action(MessageAction),
}

/// The "More" menu of a sent message (`MessageContextMenu.tsx`): groups in
/// order, separators between them. Empty for unsent messages.
pub fn menu_groups(target: &ActionTarget) -> Vec<Vec<MenuItem>> {
    use MessageAction as A;
    if !target.sent {
        return Vec::new();
    }
    let has_text = !target.content.is_empty();
    // "Add reaction" is a submenu trigger under the quick-reaction row; Translate has its own group.
    let reactions = vec![MenuItem::QuickReactions, MenuItem::Action(A::React)];
    let translate: Vec<MessageAction> = if has_text { vec![A::Translate] } else { Vec::new() };
    let mut interact = Vec::new();
    if target.own {
        interact.push(A::Edit);
    }
    interact.extend([A::Reply, A::Forward]);
    if target.can_crosspost && !target.is_crossposted {
        interact.push(A::Publish);
    }
    if target.can_create_thread {
        interact.push(A::CreateThread);
    }
    let mut utility = Vec::new();
    if has_text {
        utility.push(A::CopyText);
    }
    if target.can_pin {
        utility.push(A::Pin);
    }
    utility.extend([A::Bookmark, A::MarkUnread, A::CopyLink]);
    if has_text {
        utility.push(A::Speak);
    }
    if target.can_suppress_embeds {
        utility.push(A::SuppressEmbeds);
    }
    let mut danger: Vec<MessageAction> = Vec::new();
    if target.can_remove_all_reactions {
        danger.push(A::RemoveAllReactions);
    }
    if target.can_delete {
        danger.push(A::Delete);
    }
    let report: Vec<MessageAction> = if !target.own { vec![A::Report] } else { Vec::new() };
    let to_items = |v: Vec<MessageAction>| v.into_iter().map(MenuItem::Action).collect::<Vec<_>>();
    let mut ids = vec![MenuItem::Action(A::CopyId)];
    if target.developer_mode {
        ids.push(MenuItem::Action(A::DebugMessage));
    }
    [reactions, to_items(translate), to_items(interact), to_items(utility), to_items(danger), to_items(report), ids]
        .into_iter()
        .filter(|g| !g.is_empty())
        .collect()
}

/// Every action offered for `target`, bar first, then the menu.
#[cfg(test)]
pub fn available_actions(target: &ActionTarget) -> Vec<MessageAction> {
    let mut actions = bar_actions(target);
    for item in menu_groups(target).into_iter().flatten() {
        if let MenuItem::Action(a) = item
            && !actions.contains(&a)
        {
            actions.push(a);
        }
    }
    actions
}

/// Copies the text or the id for the copy actions; returns false for the
/// other actions (the caller handles those).
pub fn copy_to_clipboard(action: MessageAction, target: &ActionTarget, cx: &mut App) -> bool {
    let text = match action {
        MessageAction::CopyText => target.content.to_string(),
        MessageAction::CopyId => target.message_id.to_string(),
        _ => return false,
    };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    true
}

/// Emoji of the three quick-reaction buttons of the bar (`useQuickReactionEmojis`
/// without history: :grinning:, :smiley:, :thumbsup:).
pub const BAR_QUICK_EMOJI: [&str; 3] = ["\u{1F600}", "\u{1F603}", "\u{1F44D}"];
/// Emoji of the quick-reaction row of the menu (the bar's three plus :no_mouth:).
pub const MENU_QUICK_EMOJI: [&str; 4] = ["\u{1F600}", "\u{1F603}", "\u{1F44D}", "\u{1F636}"];

/// Trigger id under which the hovered row's More button records its bounds
/// (only one bar exists at a time), so the menu anchors to it.
pub const MORE_TRIGGER: &str = "message-more-btn";

/// Expanded action bar order when holding Shift with `showMessageActionBarShiftExpand` enabled
/// (`MessageActionBar.tsx:485-690`). Falls back to [`bar_actions`] when expansion is inactive.
pub fn expanded_bar_actions(target: &ActionTarget) -> Vec<MessageAction> {
    if !target.sent || !target.bar.show || target.bar.only_more || !target.bar.shift_expand || !target.bar.shift_held {
        let mut actions = bar_actions(target);
        if target.sent && target.bar.only_more {
            actions.retain(|action| *action == MessageAction::More);
        }
        return actions;
    }
    let mut actions = Vec::new();
    if target.developer_mode {
        actions.push(MessageAction::DebugMessage);
    }
    actions.extend([MessageAction::CopyId, MessageAction::CopyLink, MessageAction::MarkUnread]);
    if target.can_pin {
        actions.push(MessageAction::Pin);
    }
    if target.own {
        actions.push(MessageAction::Reply);
    }
    for action in bar_actions(target) {
        if action != MessageAction::More {
            actions.push(action);
        }
    }
    if target.can_delete {
        actions.push(MessageAction::Delete);
    } else {
        actions.push(MessageAction::More);
    }
    actions
}

/// The floating bar of buttons (`MessageActionBar.tsx`): the quick-reaction
/// emoji, then one 28px slot per action with a 20px icon. Place it with
/// [`with_hover_actions`].
pub fn action_bar(
    target: &ActionTarget,
    theme: &Theme,
    on_react: impl Fn(PartialEmoji, &mut Window, &mut App) + 'static,
    on_action: impl Fn(MessageAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    // "Show message action bar" off hides the bar of sent messages (failed sends keep Retry/Delete).
    if target.sent && !target.bar.show {
        return div().into_any_element();
    }
    let on_action = Rc::new(on_action);
    let on_react = Rc::new(on_react);
    let key = target.message_id.0;
    let dark = theme.background.l < 0.5;
    let bar_bg: Hsla = if dark { rgb(0x2a2730).into() } else { theme.background };
    let bar_border: Hsla = if dark { rgba(0xc9c5d326).into() } else { theme.border };
    let hover_bg = theme.hover_bg;
    let icon_color = theme.muted_foreground;
    let show_full_actions =
        target.sent && target.bar.show && !target.bar.only_more && target.bar.shift_expand && target.bar.shift_held;
    let quick_names: &[&str] = if target.sent
        && target.bar.quick_reactions
        && !target.bar.only_more
        && !show_full_actions
    {
        &BAR_QUICK_EMOJI
    } else {
        &[]
    };
    let quick = quick_names.iter().map(|name| {
        let on_react = on_react.clone();
        let emoji = PartialEmoji { id: None, name: (*name).to_owned(), animated: false };
        let quick_tip = format!("React with {name}");
        div()
            .flx("channel.message-action-bar.tooltip")
            .child(
                div()
                    .id(SharedString::from(format!("msg-quick-{key}-{name}")))
                    .role(Role::Button)
                    .aria_label(quick_tip.clone())
                    .size(px(28.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .flx("channel.message-action-bar.button.click")
                    .tooltip(move |window, cx| Tooltip::new(quick_tip.clone()).build(window, cx))
                    .on_click(move |_, window, cx| on_react(emoji.clone(), window, cx))
                    .child(
                        css::apply_emoji_image(div(), theme)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(17.))
                            .line_height(px(20.))
                            .flx("channel.message-action-bar.emoji-image")
                            .child(*name),
                    ),
            )
            .into_any_element()
    });
    let shown = expanded_bar_actions(target);
    let buttons = shown.into_iter().map(|action| {
        let on_action = on_action.clone();
        let id = SharedString::from(format!("msg-action-{key}-{action:?}"));
        let dbg_id = id.clone();
        let label = tooltip(action, target);
        let disabled = action == MessageAction::Publish && target.is_crossposted;
        let btn_icon_color = if action == MessageAction::Delete {
            theme.danger
        } else if disabled {
            icon_color.opacity(0.45)
        } else {
            icon_color
        };
        div()
            .flx("channel.message-action-bar.message-action-bar-button.tooltip")
            .child(
                div()
                    .id(id)
                    .debug_selector(move || dbg_id.to_string())
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .size(px(28.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!disabled, |d| d.cursor_pointer().hover(move |s| s.bg(hover_bg)))
                    .when(disabled, |d| d.cursor_default())
                    .flx("channel.message-action-bar.message-action-bar-button.button.click")
                    .when(action == MessageAction::Publish, |d| {
                        d.flx("channel.message-action-bar.message-action-bar-core.message-action-bar-button.crosspost")
                    })
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                    .when(action == MessageAction::More, |d| d.child(track_trigger(MORE_TRIGGER)))
                    .when(!disabled, |d| {
                        d.on_click(move |event, window, cx| {
                            let action = if event.modifiers().shift {
                                match action {
                                    MessageAction::Delete => MessageAction::DeleteNow,
                                    MessageAction::Publish => MessageAction::PublishNow,
                                    other => other,
                                }
                            } else {
                                action
                            };
                            on_action(action, window, cx);
                        })
                    })
                    .child(
                        css::apply_action_bar_icon(div(), theme)
                            .flx("channel.message-action-bar.message-action-bar-button.action-bar-icon")
                            .when_some(bar_icon_flx(action), |d, id| d.flx(id))
                            .child(Icon::new(icon(action, target)).with_size(px(20.)).text_color(btn_icon_color)),
                    ),
            )
            .into_any_element()
    });
    css::apply_action_bar(div(), theme)
        .h(px(34.))
        .flex()
        .flex_row()
        .items_center()
        .p(px(2.))
        .rounded(px(8.))
        .border_1()
        .border_color(bar_border)
        .bg(bar_bg)
        .shadow(vec![BoxShadow {
            color: rgba(0x0000002e).into(),
            offset: gpui_kit::point(px(0.), px(6.)),
            blur_radius: px(14.),
            spread_radius: px(0.),
            inset: false,
        }])
        .flx("channel.message-action-bar.message-action-bar-core.action-bar")
        .children(quick)
        .children(buttons)
        .into_any_element()
}

/// Keyboard shortcut hint shown in message context menus when `show_context_menu_shortcuts` is enabled.
pub fn shortcut_hint(action: MessageAction) -> Option<&'static str> {
    match action {
        MessageAction::Edit => Some("E"),
        MessageAction::Reply => Some("R"),
        MessageAction::Pin => Some("P"),
        MessageAction::Delete => Some("Del"),
        MessageAction::CopyText => Some("C"),
        MessageAction::React => Some("+"),
        _ => None,
    }
}

/// Tooltip / accessible label of an action.
pub fn tooltip(action: MessageAction, target: &ActionTarget) -> String {
    match action {
        MessageAction::SuppressEmbeds if target.embeds_suppressed => l10n::tr("Unsuppress embeds"),
        MessageAction::SuppressEmbeds => l10n::tr("Suppress embeds"),
        MessageAction::React => l10n::tr("Add reaction"),
        MessageAction::Reply => l10n::tr("Reply"),
        MessageAction::Edit => l10n::tr("Edit message"),
        MessageAction::Retry => l10n::tr("Try again"),
        MessageAction::Delete | MessageAction::DeleteNow => l10n::tr("Delete message"),
        MessageAction::RemoveAllReactions => l10n::tr("Remove all reactions"),
        MessageAction::CopyText => l10n::tr("Copy text"),
        MessageAction::CopyId => l10n::tr("Copy message ID"),
        MessageAction::DebugMessage => l10n::tr("Debug message"),
        MessageAction::More => l10n::tr("More"),
        MessageAction::Forward => l10n::tr("Forward"),
        MessageAction::Publish | MessageAction::PublishNow if target.is_crossposted => l10n::tr("Published"),
        MessageAction::Publish | MessageAction::PublishNow => l10n::tr("Publish"),
        MessageAction::CreateThread => l10n::tr("Create thread"),
        MessageAction::Translate => l10n::tr("Translate"),
        MessageAction::Pin | MessageAction::PinNow if target.pinned => l10n::tr("Unpin message"),
        MessageAction::Pin | MessageAction::PinNow => l10n::tr("Pin message"),
        MessageAction::Bookmark if target.bookmarked => l10n::tr("Remove bookmark"),
        MessageAction::Bookmark => l10n::tr("Bookmark message"),
        MessageAction::MarkUnread => l10n::tr("Mark as unread"),
        MessageAction::CopyLink => l10n::tr("Copy message link"),
        MessageAction::Speak => l10n::tr("Speak message"),
        MessageAction::Report => l10n::tr("Report message"),
    }
}

/// The icon of each button/item (`icons::AppAssets` serves them); weights
/// follow `ContextMenuIcons.tsx`.
pub fn icon(action: MessageAction, target: &ActionTarget) -> AppIcon {
    match action {
        MessageAction::SuppressEmbeds if target.embeds_suppressed => AppIcon::Eye,
        MessageAction::SuppressEmbeds => AppIcon::EyeSlash,
        MessageAction::React => AppIcon::Smiley,
        MessageAction::Reply => AppIcon::ArrowBendUpLeft,
        MessageAction::Edit => AppIcon::PencilSimple,
        MessageAction::Retry => AppIcon::ArrowClockwise,
        MessageAction::CopyText => AppIcon::Copy,
        MessageAction::CopyId => AppIcon::Snowflake,
        // TODO(backlog): official `BugIcon` (fill) is not in the icon set yet; `Code` stands in.
        MessageAction::DebugMessage => AppIcon::Code,
        MessageAction::Delete | MessageAction::DeleteNow => AppIcon::Trash,
        MessageAction::RemoveAllReactions => AppIcon::X,
        MessageAction::More => AppIcon::DotsThreeBold,
        MessageAction::Forward => AppIcon::ArrowBendUpRight,
        MessageAction::Publish | MessageAction::PublishNow => AppIcon::AnnouncementChannel,
        MessageAction::CreateThread => AppIcon::Chats,
        MessageAction::Translate => AppIcon::Translate,
        MessageAction::Pin | MessageAction::PinNow => AppIcon::PushPin,
        MessageAction::Bookmark => AppIcon::BookmarkSimple,
        MessageAction::MarkUnread => AppIcon::EnvelopeOpen,
        MessageAction::CopyLink => AppIcon::LinkBold,
        MessageAction::Speak => AppIcon::SpeakerHigh,
        MessageAction::Report => AppIcon::WarningCircle,
    }
}

/// Official flx id carried by the 20px icon of a bar button (the bar reuses the
/// `ContextMenuIcons` components).
fn bar_icon_flx(action: MessageAction) -> Option<&'static str> {
    match action {
        MessageAction::React => Some("ui.action-menu.context-menu-icons.add-reaction-icon.smiley-icon"),
        MessageAction::Edit => Some("ui.action-menu.context-menu-icons.edit-message-icon.pencil-simple-icon"),
        MessageAction::Reply => Some("ui.action-menu.context-menu-icons.reply-icon.arrow-bend-up-left-icon"),
        MessageAction::Forward => Some("ui.action-menu.context-menu-icons.forward-icon.arrow-bend-up-right-icon"),
        MessageAction::Publish | MessageAction::PublishNow => Some("channel.message-action-bar.message-action-bar-core.crosspost-icon"),
        MessageAction::CreateThread => Some("ui.action-menu.context-menu-icons.create-thread-icon.chats-icon"),
        MessageAction::More => Some("ui.action-menu.context-menu-icons.more-icon.dots-three-icon"),
        MessageAction::Delete => Some("ui.action-menu.context-menu-icons.delete-icon.trash-icon"),
        _ => None,
    }
}

/// Official flx id of the 18px icon of a menu item (`ContextMenuIcons`).
pub fn menu_icon_flx(action: MessageAction) -> &'static str {
    match action {
        MessageAction::Translate => "ui.action-menu.context-menu-icons.translate-icon.phosphor-translate-icon",
        MessageAction::Edit => "ui.action-menu.context-menu-icons.edit-message-icon.pencil-simple-icon",
        MessageAction::Reply => "ui.action-menu.context-menu-icons.reply-icon.arrow-bend-up-left-icon",
        MessageAction::Forward => "ui.action-menu.context-menu-icons.forward-icon.arrow-bend-up-right-icon",
        MessageAction::Publish | MessageAction::PublishNow => "ui.action-menu.context-menu-icons.crosspost-icon.announcement-channel-icon",
        MessageAction::CreateThread => "ui.action-menu.context-menu-icons.create-thread-icon.chats-icon",
        MessageAction::CopyText => "ui.action-menu.context-menu-icons.copy-message-text-icon.phosphor-copy-icon",
        MessageAction::Pin | MessageAction::PinNow => "ui.action-menu.context-menu-icons.pin-icon.push-pin-icon",
        MessageAction::Bookmark => "ui.action-menu.context-menu-icons.bookmark-icon.bookmark-simple-icon",
        MessageAction::MarkUnread => "ui.action-menu.context-menu-icons.mark-as-unread-icon.envelope-open-icon",
        MessageAction::CopyLink => "ui.action-menu.context-menu-icons.copy-link-icon.link-icon",
        MessageAction::Speak => "ui.action-menu.context-menu-icons.speak-message-icon.speaker-high-icon",
        MessageAction::SuppressEmbeds => "ui.action-menu.context-menu-icons.suppress-embeds-icon.eye-slash-icon",
        MessageAction::RemoveAllReactions => "ui.action-menu.context-menu-icons.remove-all-reactions-icon.x-icon",
        MessageAction::Report => "ui.action-menu.context-menu-icons.report-message-icon.warning-circle-icon",
        MessageAction::Delete | MessageAction::DeleteNow => "ui.action-menu.context-menu-icons.delete-icon.trash-icon",
        MessageAction::CopyId => "ui.action-menu.context-menu-icons.copy-id-icon.snowflake-icon",
        MessageAction::DebugMessage => "ui.action-menu.context-menu-icons.debug-message-icon.bug-icon",
        MessageAction::React | MessageAction::Retry | MessageAction::More => "ui.action-menu.context-menu-icons.icon",
    }
}

/// Unicode emoji offered by [`quick_reactions`].
pub const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🎉"];

/// A row of emoji buttons for reacting to message `message_key`;
/// `on_pick` gets the chosen emoji (toggle it with
/// `Backend::toggle_reaction`).
pub fn quick_reactions(
    message_key: u64,
    theme: &Theme,
    on_pick: impl Fn(PartialEmoji, &mut Window, &mut App) + 'static,
    on_more: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_pick = Rc::new(on_pick);
    let dark = theme.background.l < 0.5;
    let bar_bg: Hsla = if dark { rgb(0x2a2730).into() } else { theme.background };
    let bar_border: Hsla = if dark { rgba(0xc9c5d326).into() } else { theme.border };
    let buttons = QUICK_REACTIONS.iter().map(|name| {
        let on_pick = on_pick.clone();
        let emoji = PartialEmoji { id: None, name: (*name).to_owned(), animated: false };
        div()
            .id(SharedString::from(format!("quick-reaction-{message_key}-{name}")))
            .debug_selector(|| format!("quick-reaction-{name}"))
            .px_1()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover_bg))
            .child(*name)
            .on_click(move |_, window, cx| on_pick(emoji.clone(), window, cx))
            .into_any_element()
    });
    let more = div()
        .id(SharedString::from(format!("quick-reaction-more-{message_key}")))
        .debug_selector(|| format!("quick-reaction-more-{message_key}"))
        .px_1()
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(theme.muted_foreground)
        .hover(|s| s.bg(theme.hover_bg))
        .child("+")
        .on_click(move |ev, window, cx| on_more(ev.position(), window, cx));
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(8.))
        .border_1()
        .border_color(bar_border)
        .bg(bar_bg)
        .shadow_md()
        .children(buttons)
        .child(more)
        .into_any_element()
}

/// Wraps a message row: `bar` (the action bar of the hovered row, or open
/// [`quick_reactions`]) goes at its top right, and `on_pointer` runs on
/// every mouse move over the row. The owner keeps the hovered row (set
/// from `on_pointer`, cleared when the pointer leaves the message list),
/// so only that row builds its bar.
///
/// Mouse moves rather than `on_hover`: enter/leave pairs of rows in a
/// virtual list are not reliable (a row leaving the list never reports
/// its leave), while the last row moved over is always the hovered one.
pub fn with_hover_actions(
    id: impl Into<ElementId>,
    row: impl IntoElement,
    bar: Option<AnyElement>,
    on_pointer: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let row_selector = format!("{id}");
    let bar_selector = format!("{id}-bar");
    let on_pointer = Rc::new(on_pointer);
    let on_bar = on_pointer.clone();
    div()
        .id(id)
        .debug_selector(move || row_selector)
        .relative()
        .on_mouse_move(move |_, window, cx| on_pointer(window, cx))
        .child(row)
        .children(bar.map(|bar| {
            // The bar pokes above the row, over the previous one: moves over
            // it keep this row hovered and stop there, so neither the row
            // behind nor the list's leave check takes the bar away.
            div()
                .absolute()
                .top(px(-24.))
                .right(px(0.))
                .pl(px(32.))
                .pr(px(14.))
                .pb(px(6.))
                .debug_selector(move || bar_selector)
                .flx("channel.message-action-bar.message-action-bar-core.action-bar-container")
                .on_mouse_move(move |_, window, cx| {
                    on_bar(window, cx);
                    cx.stop_propagation();
                })
                .child(bar)
        }))
        .into_any_element()
}

/// Opens the "Delete Message" confirm dialog; `on_confirm` runs when the
/// user presses Delete (or Enter). Needs the window's `Root`.
pub fn confirm_delete(
    preview: SharedString,
    window: &mut Window,
    cx: &mut App,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_confirm = Rc::new(on_confirm);
    window.open_alert_dialog(cx, move |alert, window, _| {
        let on_confirm = on_confirm.clone();
        alert
            .confirm()
            .margin_top(alert_margin_top(window, &l10n::tr("Delete this message? Can't be undone."), if preview.is_empty() { 0.0 } else { 32.0 }))
            .title(l10n::tr("Delete message"))
            .description(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(l10n::tr("Delete this message? Can't be undone."))
                    .when(!preview.is_empty(), |d| d.child(div().italic().line_clamp(3).child(preview.clone()))),
            )
            .ok_text(l10n::tr("Delete"))
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                on_confirm(window, cx);
                true
            })
    });
}

/// Opens the "Remove all reactions" confirm dialog (`requestRemoveAllReactions`).
pub fn confirm_remove_all_reactions(window: &mut Window, cx: &mut App, on_confirm: impl Fn(&mut Window, &mut App) + 'static) {
    let on_confirm = Rc::new(on_confirm);
    window.open_alert_dialog(cx, move |alert, window, _| {
        let on_confirm = on_confirm.clone();
        let body = l10n::tr("Clear every reaction from this message?");
        alert
            .confirm()
            .margin_top(alert_margin_top(window, &body, 0.0))
            .title(l10n::tr("Remove all reactions"))
            .description(body)
            .ok_text(l10n::tr("Remove all"))
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                on_confirm(window, cx);
                true
            })
    });
}

/// Opens the "Pin message" / "Unpin message" confirm dialog; `on_confirm` runs
/// when the user confirms (`MessageActionUtils.tsx::requestMessagePin`).
pub fn confirm_pin(
    pinned: bool,
    preview: SharedString,
    window: &mut Window,
    cx: &mut App,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_confirm = Rc::new(on_confirm);
    let title = if pinned { l10n::tr("Unpin message") } else { l10n::tr("Pin message") };
    let body = if pinned {
        l10n::tr("Unpin this message?")
    } else {
        l10n::tr("Pin this message to the channel for everyone to see.")
    };
    let ok_label = if pinned { l10n::tr("Unpin") } else { l10n::tr("Pin") };
    let ok_variant = if pinned { ButtonVariant::Danger } else { ButtonVariant::Primary };
    window.open_alert_dialog(cx, move |alert, window, _| {
        let on_confirm = on_confirm.clone();
        alert
            .confirm()
            .margin_top(alert_margin_top(window, &body, if preview.is_empty() { 0.0 } else { 32.0 }))
            .title(title.clone())
            .description(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(body.clone())
                    .when(!preview.is_empty(), |d| d.child(div().italic().line_clamp(3).child(preview.clone()))),
            )
            .ok_text(ok_label.clone())
            .ok_variant(ok_variant)
            .on_ok(move |_, window, cx| {
                on_confirm(window, cx);
                true
            })
    });
}

/// Opens the "Publish this message?" confirm dialog (`MessageCrosspostConfirmModal.tsx`).
#[inline(never)]
pub fn confirm_publish(
    window: &mut Window,
    cx: &mut App,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_confirm = Rc::new(on_confirm);
    let body = l10n::tr(
        "Every community that follows this channel gets a copy. If you edit or delete it later, the copies change too.",
    );
    window.open_alert_dialog(cx, move |alert, window, _| {
        let on_confirm = on_confirm.clone();
        alert
            .confirm()
            .margin_top(alert_margin_top(window, &body, 0.0))
            .title(l10n::tr("Publish this message?"))
            .description(body.clone())
            .ok_text(l10n::tr("Publish"))
            .ok_variant(ButtonVariant::Primary)
            .on_ok(move |_, window, cx| {
                on_confirm(window, cx);
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::{Render, TestAppContext, VisualTestContext};

    use super::*;

    fn target(own: bool, can_delete: bool, sent: bool, content: &str) -> ActionTarget {
        ActionTarget {
            channel_id: Snowflake(11),
            guild_id: Some(Snowflake(1)),
            message_id: Snowflake(42),
            author: "Alice".into(),
            own,
            can_delete,
            sent,
            can_retry: false,
            content: content.to_owned().into(),
            can_suppress_embeds: false,
            embeds_suppressed: false,
            can_pin: false,
            pinned: false,
            bookmarked: false,
            can_create_thread: true,
            can_remove_all_reactions: false,
            can_crosspost: false,
            is_crossposted: false,
            developer_mode: false,
            bar: BarPrefs::default(),
        }
    }

    fn menu_actions(t: &ActionTarget) -> Vec<Vec<MenuItem>> {
        menu_groups(t)
    }

    #[test]
    fn announcement_publish_menu_and_bar_rules() {
        let base = target(true, true, true, "announcement");
        assert!(!bar_actions(&base).contains(&MessageAction::Publish));
        assert!(!available_actions(&base).contains(&MessageAction::Publish));

        let unpub = ActionTarget { can_crosspost: true, is_crossposted: false, ..base.clone() };
        assert!(bar_actions(&unpub).contains(&MessageAction::Publish));
        assert!(menu_actions(&unpub).into_iter().flatten().any(|i| i == MenuItem::Action(MessageAction::Publish)));
        assert_eq!(tooltip(MessageAction::Publish, &unpub), "Publish");

        let pubd = ActionTarget { can_crosspost: true, is_crossposted: true, ..base };
        assert!(bar_actions(&pubd).contains(&MessageAction::Publish));
        assert!(!menu_actions(&pubd).into_iter().flatten().any(|i| i == MenuItem::Action(MessageAction::Publish)));
        assert_eq!(tooltip(MessageAction::Publish, &pubd), "Published");
    }

    #[test]
    fn debug_message_is_offered_only_in_developer_mode_after_copy_id() {
        use MessageAction::*;
        let plain = target(false, false, true, "hi");
        assert!(!menu_groups(&plain).into_iter().flatten().any(|i| i == MenuItem::Action(DebugMessage)));
        let dev = ActionTarget { developer_mode: true, ..plain };
        let last = menu_groups(&dev).pop().expect("id group");
        assert_eq!(last, vec![MenuItem::Action(CopyId), MenuItem::Action(DebugMessage)]);
        assert_eq!(tooltip(DebugMessage, &dev), "Debug message");
    }

    #[test]
    fn bar_holds_only_inline_buttons() {
        use MessageAction::*;
        assert_eq!(bar_actions(&target(true, true, true, "hi")), vec![React, Edit, Forward, CreateThread, More]);
        assert_eq!(bar_actions(&target(false, false, true, "hi")), vec![React, Reply, Forward, CreateThread, More]);
        let dm = ActionTarget { can_create_thread: false, ..target(false, false, true, "hi") };
        assert_eq!(bar_actions(&dm), vec![React, Reply, Forward, More]);
        // A failed local message can be retried (when retryable) or discarded.
        assert_eq!(bar_actions(&target(true, true, false, "x")), vec![Delete]);
        let retryable = ActionTarget { can_retry: true, ..target(true, true, false, "x") };
        assert_eq!(bar_actions(&retryable), vec![Retry, Delete]);
    }

    #[test]
    fn menu_follows_the_official_order() {
        use MenuItem::{Action, QuickReactions};
        use MessageAction::*;
        let own = menu_actions(&target(true, true, true, "hi"));
        assert_eq!(
            own,
            vec![
                vec![QuickReactions, Action(React)],
                vec![Action(Translate)],
                vec![Action(Edit), Action(Reply), Action(Forward), Action(CreateThread)],
                vec![Action(CopyText), Action(Bookmark), Action(MarkUnread), Action(CopyLink), Action(Speak)],
                vec![Action(Delete)],
                vec![Action(CopyId)],
            ]
        );
        // Others' messages: no Edit/Delete; pin and suppress embeds only with the right.
        let mut other = target(false, false, true, "hi");
        other.can_pin = true;
        other.can_suppress_embeds = true;
        let groups = menu_actions(&other);
        assert_eq!(groups[2], vec![Action(Reply), Action(Forward), Action(CreateThread)]);
        assert_eq!(
            groups[3],
            vec![Action(CopyText), Action(Pin), Action(Bookmark), Action(MarkUnread), Action(CopyLink), Action(Speak), Action(SuppressEmbeds)]
        );
        assert_eq!(groups[4], vec![Action(Report)], "report group for others' messages");
        assert_eq!(groups.len(), 6, "no delete group, with report group");
        assert!(menu_actions(&target(true, true, false, "hi")).is_empty(), "unsent messages have no menu");
        // No text: no Translate, Copy Text or Speak.
        let empty = menu_actions(&target(false, true, true, ""));
        assert_eq!(empty[0], vec![QuickReactions, Action(React)]);
        assert!(!empty.concat().contains(&Action(Translate)));
        assert!(!empty.concat().contains(&Action(CopyText)));
        let suppressed = ActionTarget { embeds_suppressed: true, ..target(true, true, true, "hi") };
        assert_eq!(tooltip(SuppressEmbeds, &suppressed), "Unsuppress embeds");
    }

    #[test]
    fn available_actions_cover_bar_and_menu() {
        use MessageAction::*;
        let all = available_actions(&target(true, true, true, "hi"));
        for a in [React, Edit, Forward, CreateThread, More, Translate, CopyText, Bookmark, MarkUnread, CopyLink, Speak, Delete, CopyId] {
            assert!(all.contains(&a), "{a:?}");
        }
    }

    struct Empty;

    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn open(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(gpui_kit::init);
        let (_, vcx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Empty);
            gpui_kit::base::Root::new(view, window, cx)
        });
        vcx.run_until_parked();
        vcx
    }

    fn open_confirm(cx: &mut VisualTestContext, confirmed: Rc<Cell<u32>>) {
        cx.update(|window, cx| {
            confirm_delete("hello".into(), window, cx, move |_, _| confirmed.set(confirmed.get() + 1));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    #[gpui_kit::test]
    fn delete_confirm_runs_only_on_ok(cx: &mut TestAppContext) {
        let cx = open(cx);
        let confirmed = Rc::new(Cell::new(0));
        open_confirm(cx, confirmed.clone());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(confirmed.get(), 0, "Escape cancels");
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));

        open_confirm(cx, confirmed.clone());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(confirmed.get(), 1, "Enter confirms the delete");
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    #[gpui_kit::test]
    fn copy_actions_write_the_clipboard(cx: &mut TestAppContext) {
        let t = target(true, true, true, "copy me");
        cx.update(|cx| {
            assert!(copy_to_clipboard(MessageAction::CopyText, &t, cx));
        });
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("copy me"));
        cx.update(|cx| {
            assert!(copy_to_clipboard(MessageAction::CopyId, &t, cx));
            assert!(!copy_to_clipboard(MessageAction::Reply, &t, cx));
        });
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("42"));
    }

    #[gpui_kit::test]
    fn pin_and_bookmark_labels_and_translate_urls(cx: &mut TestAppContext) {
        let mut t = target(true, true, true, "hello world & more");
        assert_eq!(tooltip(MessageAction::Pin, &t), "Pin message");
        assert_eq!(tooltip(MessageAction::Bookmark, &t), "Bookmark message");
        t.pinned = true;
        t.bookmarked = true;
        assert_eq!(tooltip(MessageAction::Pin, &t), "Unpin message");
        assert_eq!(tooltip(MessageAction::Bookmark, &t), "Remove bookmark");

        assert_eq!(TRANSLATION_PROVIDERS.len(), 7);
        assert_eq!(
            build_translate_url("google_translate", "hello & world").as_deref(),
            Some("https://translate.google.com/?sl=auto&tl=auto&text=hello%20%26%20world&op=translate")
        );
        assert_eq!(build_translate_url("google_translate", "   "), None);
        assert_eq!(build_translate_url("unknown", "hi"), None);

        let cx = open(cx);
        let confirmed = Rc::new(Cell::new(0));
        cx.update(|window, cx| {
            let confirmed = confirmed.clone();
            confirm_pin(false, "hi".into(), window, cx, move |_, _| confirmed.set(confirmed.get() + 1));
        });
        cx.run_until_parked();
        cx.update(|window, cx| { let _ = window.draw(cx); });
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(confirmed.get(), 1);
    }

    #[test]
    fn remove_all_reactions_is_a_danger_item_before_delete_only_when_allowed() {
        let mut allowed = target(false, true, true, "hi");
        allowed.can_remove_all_reactions = true;
        let danger = menu_groups(&allowed)
            .into_iter()
            .find(|g| g.contains(&MenuItem::Action(MessageAction::Delete)))
            .unwrap();
        assert_eq!(
            danger,
            vec![MenuItem::Action(MessageAction::RemoveAllReactions), MenuItem::Action(MessageAction::Delete)]
        );
        assert!(!available_actions(&target(true, true, true, "hi")).contains(&MessageAction::RemoveAllReactions));
    }

    #[test]
    fn expanded_bar_actions_follow_shift_expand_rules() {
        use MessageAction::*;
        let mut own = target(true, true, true, "hi");
        own.developer_mode = true;
        own.can_pin = true;
        // Shift not held: standard compact bar.
        assert_eq!(expanded_bar_actions(&own), vec![React, Edit, Forward, CreateThread, More]);

        // Shift held: prefix + middle (no More) + Delete replacing More.
        own.bar.shift_held = true;
        assert_eq!(
            expanded_bar_actions(&own),
            vec![DebugMessage, CopyId, CopyLink, MarkUnread, Pin, Reply, React, Edit, Forward, CreateThread, Delete]
        );

        // Shift-expand disabled: stays compact even while Shift is held.
        let mut no_expand = own.clone();
        no_expand.bar.shift_expand = false;
        assert_eq!(expanded_bar_actions(&no_expand), vec![React, Edit, Forward, CreateThread, More]);

        // Only-more overrides Shift-to-expand.
        let mut only_more = own.clone();
        only_more.bar.only_more = true;
        assert_eq!(expanded_bar_actions(&only_more), vec![More]);

        // Other user's message without delete permission keeps More at tail and omits Reply prefix.
        let mut other = target(false, false, true, "hi");
        other.bar.shift_held = true;
        assert_eq!(
            expanded_bar_actions(&other),
            vec![CopyId, CopyLink, MarkUnread, React, Reply, Forward, CreateThread, More]
        );
    }

    #[test]
    fn shortcut_hint_matches_extended_message_keys() {
        assert_eq!(shortcut_hint(MessageAction::Edit), Some("E"));
        assert_eq!(shortcut_hint(MessageAction::Reply), Some("R"));
        assert_eq!(shortcut_hint(MessageAction::Pin), Some("P"));
        assert_eq!(shortcut_hint(MessageAction::Delete), Some("Del"));
        assert_eq!(shortcut_hint(MessageAction::CopyText), Some("C"));
        assert_eq!(shortcut_hint(MessageAction::React), Some("+"));
        assert_eq!(shortcut_hint(MessageAction::Forward), None);
    }

    #[test]
    fn reverse_image_search_url_builds_all_builtins_and_rejects_empty() {
        assert_eq!(REVERSE_IMAGE_SEARCH_PROVIDERS.len(), 6);
        assert_eq!(
            build_reverse_image_search_url("google_lens", "https://cdn.example.test/a.png?size=1").as_deref(),
            Some("https://lens.google.com/uploadbyurl?url=https%3A%2F%2Fcdn.example.test%2Fa.png%3Fsize%3D1")
        );
        assert!(build_reverse_image_search_url("yandex", "https://cdn.example.test/a.png").is_some());
        assert!(build_reverse_image_search_url("bing", "https://cdn.example.test/a.png").is_some());
        assert!(build_reverse_image_search_url("tineye", "https://cdn.example.test/a.png").is_some());
        assert!(build_reverse_image_search_url("saucenao", "https://cdn.example.test/a.png").is_some());
        assert!(build_reverse_image_search_url("iqdb", "https://cdn.example.test/a.png").is_some());
        assert_eq!(build_reverse_image_search_url("google_lens", "   "), None);
        assert_eq!(build_reverse_image_search_url("unknown", "https://cdn.example.test/a.png"), None);
    }

    #[test]
    fn text_search_url_builds_all_builtins_and_rejects_empty() {
        assert_eq!(SEARCH_ENGINE_PROVIDERS.len(), 12);
        assert_eq!(
            build_text_search_url("google", "rust gpui").as_deref(),
            Some("https://www.google.com/search?q=rust%20gpui")
        );
        for (id, _, _) in SEARCH_ENGINE_PROVIDERS {
            assert!(build_text_search_url(id, "hello").is_some(), "missing url for {id}");
        }
        assert_eq!(build_text_search_url("google", "   "), None);
        assert_eq!(build_text_search_url("unknown", "hello"), None);
    }
}
