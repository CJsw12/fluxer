//! The client's single modal slot and the container it renders in.

use std::rc::Rc;

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    Anchor, AnyElement, App, ClipboardItem, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollHandle, SharedString, Size, Window, anchored, div, prelude::*, px,
};

use fluxer_client_theme::CssStyleExt as _;
use crate::css_generated::{
    modal as modal_css, settings_modal_header as settings_header_css, settings_modal_layout as settings_layout_css,
};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::prefs::{
    EMOJI_PICKER_HEIGHT_MAX, EMOJI_PICKER_HEIGHT_MIN, EMOJI_PICKER_WIDTH_MAX, EMOJI_PICKER_WIDTH_MIN,
    snap_emoji_picker_width,
};
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::account_switcher::AccountSwitcherModal;
use crate::ui::access::AccessModal;
use crate::ui::channel_modal::{CreateChannelModal, EditChannelModal};
use crate::ui::channel_popouts::ChannelPopout;
use crate::ui::create_thread_modal::CreateThreadModal;
use crate::ui::emoji_picker::EmojiPicker;
use crate::ui::explore::DiscoveryPreviewModal;
use crate::ui::forward_modal::ForwardMessageModal;
use crate::ui::group_dm::{CreateGroupDmModal, LeaveGroupDmModal};
use crate::ui::guild_modal::{AddGuildModal, CreateGuildModal, JoinGuildModal, LeaveGuildModal};
use crate::ui::guild_settings_modals::{
    DeleteMyGuildMessagesModal, GuildNotificationsModal, GuildPrivacyModal, GuildProfileModal,
    PurgePersonalNotesModal,
};
use crate::ui::image_crop::ImageCropModal;
use crate::ui::invite_modal::InviteMembersModal;
use crate::ui::error_modal::ErrorModal;
use crate::ui::link_warning::LinkWarningModal;
use crate::ui::media_viewer::MediaViewerModal;
use crate::ui::moderation_modal::{GuildBansModal, MemberModerationModal};
use crate::ui::profile_popout::ProfilePopout;
use crate::ui::quick_switcher::QuickSwitcher;
use crate::ui::screen_share_modal::ScreenSharePickerModal;
use crate::ui::settings::SettingsModal;

/// What covers the client layout (at most one thing at a time).
#[derive(Default)]
pub enum Overlay {
    #[default]
    None,
    QuickSwitcher(QuickSwitcher),
    EmojiPicker(EmojiPicker),
    ChannelPopout(ChannelPopout),
    Profile(ProfilePopout),
    Settings(SettingsModal),
    AccountSwitcher(AccountSwitcherModal),
    AddGuild(AddGuildModal),
    CreateGuild(CreateGuildModal),
    JoinGuild(JoinGuildModal),
    LeaveGuild(LeaveGuildModal),
    CreateGroupDm(CreateGroupDmModal),
    LeaveGroupDm(LeaveGroupDmModal),
    MediaViewer(MediaViewerModal),
    SaveMedia(crate::ui::media_viewer::SaveMediaModal),
    LinkWarning(LinkWarningModal),
    ErrorModal(ErrorModal),
    CreateChannel(CreateChannelModal),
    EditChannel(EditChannelModal),
    MemberModeration(MemberModerationModal),
    GuildBans(GuildBansModal),
    GuildMembers(crate::ui::guild_members_modal::GuildMembersModal),
    GuildInvites(crate::ui::guild_invites_tab::GuildInvitesModal),
    GuildAuditLog(crate::ui::guild_audit_log::GuildAuditLogModal),
    GuildWebhooks(crate::ui::guild_webhooks::GuildWebhooksModal),
    GuildExpressions(crate::ui::guild_emoji::GuildExpressionsModal),
    GuildOverview(crate::ui::guild_overview_tab::GuildOverviewModal),
    Access(AccessModal),
    ForwardMessage(ForwardMessageModal),
    CreateThread(CreateThreadModal),
    CustomStatus(crate::ui::custom_status_modal::CustomStatusModal),
    MessageHistory(crate::ui::message_history_modal::MessageHistoryModal),
    EditAttachment(crate::ui::attachments::tray::EditAttachmentModal),
    InviteMembers(InviteMembersModal),
    GuildNotifications(GuildNotificationsModal),
    GuildPrivacy(GuildPrivacyModal),
    GuildProfile(GuildProfileModal),
    DeleteMyGuildMessages(DeleteMyGuildMessagesModal),
    PurgePersonalNotes(PurgePersonalNotesModal),
    DiscoveryPreview(Box<DiscoveryPreviewModal>),
    ScreenSharePicker(ScreenSharePickerModal),
    AudioProcessing(crate::ui::voice_modals::AudioProcessingModal),
    CameraPreview(crate::ui::voice_modals::CameraPreviewModal),
    ImageCrop(ImageCropModal),
    ReactionsModal(crate::ui::reactions_modal::ReactionsModal),
    ReportMessage(crate::ui::report_modal::ReportMessageModal),
    FavoriteName(crate::ui::favorites_list::FavoriteNameModal),
    AddFavoriteChannel(crate::ui::favorites_list::AddFavoriteChannelModal),
}

impl Overlay {
    pub fn is_open(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// True only for true modal dialogs (`Modal.hasModalOpen()`), excluding popouts, pickers,
    /// and the quick switcher.
    pub fn is_modal(&self) -> bool {
        !matches!(
            self,
            Self::None
                | Self::QuickSwitcher(_)
                | Self::EmojiPicker(_)
                | Self::ChannelPopout(_)
                | Self::Profile(_)
        )
    }
}

/// Official `Modal.module.css` root widths and minimum heights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModalSize {
    Small,
    Medium,
    Large,
}

impl ModalSize {
    pub fn width(self) -> f32 {
        match self {
            Self::Small => modal_css::ROOT_SMALL_WIDTH,
            Self::Medium => modal_css::ROOT_MEDIUM_WIDTH,
            Self::Large => modal_css::ROOT_LARGE_WIDTH,
        }
    }

    pub fn min_height(self) -> f32 {
        match self {
            Self::Small => modal_css::ROOT_SMALL_HAS_FOOTER_FORM_FOOTER_MIN_HEIGHT,
            Self::Medium => modal_css::ROOT_MEDIUM_MIN_HEIGHT,
            Self::Large => modal_css::ROOT_LARGE_MIN_HEIGHT,
        }
    }
}

/// A dimmed full-window backdrop with `content` centred near the top. A
/// press on the backdrop (not on the content) calls `on_dismiss`. Render it
/// as the last child of a `relative` root so it paints and hit-tests on top.
pub fn modal(
    content: impl IntoElement,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let panel = div()
        .w(px(modal_css::ROOT_SMALL_WIDTH))
        .max_w_full()
        .rounded(px(modal_css::ROOT_BORDER_RADIUS))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content);
    div()
        .id("modal-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(96.))
        .bg(theme.dialog_overlay)
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| on_dismiss(window, cx))
        .child(panel)
        .into_any_element()
}

/// [`modal`] with the official sized root (`Modal.module.css` `small`,
/// `medium`, `large`): fixed width, minimum height and the shared root box.
pub fn modal_sized(
    content: impl IntoElement,
    size: ModalSize,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let panel = div()
        .w(px(size.width()))
        .min_h(px(size.min_height()))
        .max_w_full()
        .rounded(px(modal_css::ROOT_BORDER_RADIUS))
        .border(px(modal_css::ROOT_BORDER_WIDTH))
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .shadow_lg()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content);
    div()
        .id("modal-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(96.))
        .bg(theme.dialog_overlay)
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| on_dismiss(window, cx))
        .child(panel)
        .into_any_element()
}

/// Like [`modal_sized`] but sized by its content and centered vertically in the modal layer
/// (official `ConfirmModal`/`GenericErrorModal` without footer buttons).
pub fn modal_centered(
    content: impl IntoElement,
    size: ModalSize,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    modal_centered_width(content, size.width(), theme, on_dismiss)
}

/// [`modal_centered`] with an explicit root width (modals whose CSS overrides the `Modal` size width).
pub fn modal_centered_width(
    content: impl IntoElement,
    width: f32,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let panel = div()
        .w(px(width))
        .max_w_full()
        .rounded(px(modal_css::ROOT_BORDER_RADIUS))
        .border(px(modal_css::ROOT_BORDER_WIDTH))
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .shadow_lg()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content);
    div()
        .id("modal-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .bg(theme.dialog_overlay)
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| on_dismiss(window, cx))
        .child(panel)
        .into_any_element()
}

/// [`modal_centered`] with an explicit root `width` × `height` (`MessageReactionsModal.module.css`):
/// the height shrinks to the window like the official `max-height`.
pub fn modal_centered_box(
    content: impl IntoElement,
    width: f32,
    height: f32,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let panel = div()
        .w(px(width))
        .h(px(height))
        .max_w_full()
        .max_h(px(height + 40.))
        .rounded(px(16.))
        .border(px(modal_css::ROOT_BORDER_WIDTH))
        .border_color(theme.border)
        .bg(theme.background)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content);
    div()
        .id("modal-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .bg(theme.dialog_overlay)
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| on_dismiss(window, cx))
        .child(panel)
        .into_any_element()
}

/// Shared 28×28 heading copy-link button (`SettingsHeadingLinkButton.tsx`).
/// Pass `id` and `href` for interactive copy-to-clipboard behavior on the
/// modal header; pass `(None, None)` for static section headings.
pub fn heading_link_button(id: Option<&'static str>, href: Option<String>, theme: &Theme) -> AnyElement {
    let hover_color = theme.foreground;
    let icon = div()
        .size(px(15.))
        .flex()
        .items_center()
        .justify_center()
        .flx("app.settings-heading-link-button.link-icon")
        .child(Icon::new(AppIcon::LinkBold).with_size(px(15.)));
    let base = div()
        .size(px(28.))
        .flex_none()
        .rounded(px(6.))
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.text_tertiary);
    match (id, href) {
        (Some(el_id), Some(url)) => base
            .id(el_id)
            .cursor_pointer()
            .hover(move |s| s.text_color(hover_color))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
            })
            .flx("app.settings-heading-link-button.button.copy")
            .child(icon)
            .into_any_element(),
        _ => base
            .flx("app.settings-heading-link-button.button.copy")
            .child(icon)
            .into_any_element(),
    }
}

/// Reusable 2-pane settings modal shell (sidebar + scrollable content area
/// with a fixed top header). Clicking the dimmed backdrop or close button
/// calls `on_dismiss`.
pub fn settings_modal(
    sidebar: impl IntoElement,
    title: SharedString,
    body: impl IntoElement,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    settings_modal_with_link(sidebar, title, None, body, theme, on_dismiss)
}

/// Variant of [`settings_modal`] that optionally shows the official header
/// copy-link button next to the title (`SettingsModalHeader.tsx`).
pub fn settings_modal_with_link(
    sidebar: impl IntoElement,
    title: SharedString,
    page_link: Option<String>,
    body: impl IntoElement,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    settings_modal_with_preview(sidebar, title, page_link, None, None, body, theme, on_dismiss)
}

/// Variant of [`settings_modal_with_link`] that optionally places a tab-level
/// preview element directly inside `settings-tab-container.container` above
/// `settings-tab-content.content` (used by `AppearanceTab`). `scroll` tracks the
/// content scroll position so sidebar sub-sections can scroll the page.
pub fn settings_modal_with_preview(
    sidebar: impl IntoElement,
    title: impl IntoElement,
    page_link: Option<String>,
    preview: Option<AnyElement>,
    scroll: Option<ScrollHandle>,
    body: impl IntoElement,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_dismiss = Rc::new(on_dismiss);
    let on_dismiss_bg = on_dismiss.clone();
    let on_dismiss_btn = on_dismiss;
    let modal_border = theme.background_modifier_accent;
    let inner_radius = theme.rem(0.6875);

    let close_hover_bg = theme.hover_bg;
    let close_hover_fg = theme.foreground;
    let close_button = div()
        .id("settings-close")
        .debug_selector(|| "settings-close".to_owned())
        .css(settings_layout_css::apply_close_button, theme)
        .flex_none()
        .hover(move |s| s.bg(close_hover_bg).text_color(close_hover_fg))
        .tooltip(move |window, cx| Tooltip::new(l10n::tr("Close")).build(window, cx))
        .on_click(move |_, window, cx| on_dismiss_btn(window, cx))
        .flx("app.settings-modal-header.button.close")
        .child(
            div()
                .css(settings_header_css::apply_icon, theme)
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.text_tertiary)
                .flx("app.settings-modal-header.icon")
                .child(Icon::new(AppIcon::X).with_size(theme.rem(1.0))),
        );

    // `SettingsModalHeader`: 3.75rem bar, 1rem side padding, 1.125rem/600 title + optional copy button.
    let header = div()
        .css(settings_layout_css::apply_desktop_header, theme)
        .rounded_tr(inner_radius)
        .child(
            div()
                .css(settings_header_css::apply_title_content, theme)
                .flx("app.settings-modal-header.title-content")
                .child(
                    div()
                        .css(settings_header_css::apply_title_wrapper, theme)
                        .flx("app.settings-modal-header.title-wrapper")
                        .child(
                            div()
                                .css(settings_header_css::apply_title, theme)
                                .flx("app.settings-modal-header.title")
                                .child(title),
                        )
                        .when_some(page_link, |d, href| {
                            d.child(heading_link_button(Some("settings-header-copy-link"), Some(href), theme))
                        }),
                )
                .child(close_button),
        );

    // `.desktopScroll`: top spacer, content centred at <=settings_content_max_width, bottom spacer.
    let content_scroll = div()
        .id("settings-content-scroll")
        .css(settings_layout_css::apply_desktop_scroll, theme)
        .overflow_y_scroll()
        .when_some(scroll.as_ref(), |d, handle| d.track_scroll(handle))
        .flx("app.settings-modal-layout.settings-modal-desktop-scroll.desktop-scroll")
        .children(scroll.as_ref().and_then(crate::parity_probe::scroll_handle))
        .child(
            div()
                .w_full()
                .css(settings_layout_css::apply_desktop_scroll_spacer_top, theme)
                .flx("app.settings-modal-layout.settings-modal-desktop-scroll.desktop-scroll-spacer-top"),
        )
        .child(
            div()
                .css(settings_layout_css::apply_desktop_scroll_inner, theme)
                .max_w(px(theme.sizes.settings_content_max_width))
                .mx_auto()
                .px(theme.rem(3.0))
                .flex()
                .flex_col()
                .gap(theme.rem(1.25))
                .flx("app.settings-modal-layout.settings-modal-desktop-scroll.desktop-scroll-inner")
                .children(crate::parity_probe::scroll_anchor(
                    "app.settings-modal-layout.settings-modal-desktop-scroll.desktop-scroll",
                    0,
                ))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(theme.rem(1.25))
                        .flx("app.settings-tab-layout.settings-tab-container.container")
                        .when_some(preview, |d, el| d.child(el))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(theme.rem(1.25))
                                .flx("app.settings-tab-layout.settings-tab-content.content")
                                .child(body),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .css(settings_layout_css::apply_desktop_scroll_spacer_bottom, theme)
                .flx("app.settings-modal-layout.settings-modal-desktop-scroll.desktop-scroll-spacer-bottom"),
        );

    let sidebar_pane = div()
        .css(settings_layout_css::apply_desktop_sidebar, theme)
        .flex_none()
        .min_w(px(theme.sizes.settings_sidebar_width))
        // `.desktopSidebar` flex-basis clamp(15.75rem, 24% of the modal layer, 20rem); the layer is
        // panel / 0.88 (6% padding each side), and the panel box is 1px narrower than the layer share.
        .w(gpui_kit::relative(0.2737))
        .max_w(theme.rem(20.0))
        .h_full()
        .rounded_tl(inner_radius)
        .rounded_bl(inner_radius)
        .border_r_1()
        .border_color(modal_border)
        .flex_col()
        .flx("app.settings-modal-layout.settings-modal-desktop-sidebar.desktop-sidebar")
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .flx("app.settings-modal-layout.settings-modal-desktop-sidebar.desktop-sidebar-inner")
                .child(sidebar),
        );

    let content_pane = div()
        .css(settings_layout_css::apply_desktop_content, theme)
        .h_full()
        .rounded_tr(inner_radius)
        .rounded_br(inner_radius)
        .flx("app.settings-modal-layout.settings-modal-desktop-content-component.desktop-content")
        .child(
            div()
                .css(settings_layout_css::apply_desktop_content_pad, theme)
                .w_full()
                .flx("app.settings-modal-layout.settings-modal-desktop-content-component.desktop-content-pad")
                .child(
                    div()
                        .css(settings_layout_css::apply_desktop_content_card, theme)
                        .w_full()
                        .flx("app.settings-modal-layout.settings-modal-desktop-content-component.desktop-content-card")
                        .child(header)
                        .child(content_scroll),
                ),
        );

    let panel = crate::ui::primitives::modal_shell(theme)
        .w_full()
        .max_w(px(theme.sizes.settings_modal_max_width))
        .h_full()
        .max_h(px(1248.))
        .mx(px(1.))
        .rounded(theme.rem(0.75))
        .shadow_lg()
        .flex()
        .flex_row()
        .flx("user.user-settings-modal.modal-root")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .css(settings_layout_css::apply_container, theme)
                .flex_row()
                .flx("app.settings-modal-layout.settings-modal-container.container")
                .child(sidebar_pane)
                .child(content_pane),
        );

    let top_ext = px(-theme.sizes.titlebar_height);
    let layer = // Modal.module.css `.layerFullscreen` at >=1024px: pad-x = 6% of the layer width,
        // pad-y = 2.5vh = 20px at 800px (percent padding is width-relative in GPUI); the
        // measured modal root is inset a further 1px per side.
        div()
            .size_full()
            .px(gpui_kit::relative(0.06))
            .py(px(20.))
            .flex()
            .flex_col()
            .flx("app.modal.layer")
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .flx("app.modal.focus-lock")
                    // Official screen-reader label: 1x1 clipped element (no aria API in GPUI).
                    .child(
                        div()
                            .absolute()
                            .left(px(1.))
                            .top(px(0.))
                            .w(px(1.))
                            .h(px(1.))
                            .overflow_hidden()
                            .flx("app.modal.screen-reader-label.screen-reader-label"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .flx("app.modal.surface")
                            .child(panel),
                    ),
            );

    div()
        .id("settings-modal-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(
            div()
                .absolute()
                .top(top_ext)
                .left_0()
                .right_0()
                .bottom_0()
                .bg(gpui_kit::black())
                .opacity(0.85)
                .flx("app.modal.modal-backdrop"),
        )
        .child(
            div()
                .id("settings-modal-click-layer")
                .absolute()
                .top(top_ext)
                .left_0()
                .right_0()
                .bottom_0()
                .pt(px(theme.sizes.titlebar_height))
                .occlude()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| on_dismiss_bg(window, cx))
                .flx("app.modal.modal-backdrop.backdrop-click-event")
                .child(layer),
        )
        .into_any_element()
}

/// Anchored popover at window coordinates `anchor`, clamped inside the window.
/// Clicking outside calls `on_dismiss`.
pub fn popover(
    content: impl IntoElement,
    anchor: Point<Pixels>,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let panel = div()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content);
    // PopoverPopouts.tsx `.popout` item: transparent, radius 8, same box as the panel.
    let panel = div().rounded(px(8.)).flx("ui.popover.popouts.popout-item.popout").child(panel);
    div()
        .id("popover-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| on_dismiss(window, cx))
        .flx("ui.popover.popouts.popouts")
        .flx("ui.popover.popouts.backdrop")
        .child(
            anchored()
                .position(anchor)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .into_any_element()
}

/// Anchored popout container without a forced generic frame, for surfaces that render
/// their own official CSS card frame (e.g. `UserProfilePopout` -> `ProfileCardLayout`).
pub fn anchored_popout(
    content: impl IntoElement,
    anchor: Point<Pixels>,
    corner: Anchor,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let panel = div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flx("ui.popover.popouts.popout-item.popout")
        .child(content);
    div()
        .id("popover-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| on_dismiss(window, cx))
        .flx("ui.popover.popouts.popouts")
        .flx("ui.popover.popouts.backdrop")
        .child(
            anchored()
                .position(anchor)
                .anchor(corner)
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .into_any_element()
}

/// Shared expression picker sizing and placement bounds across click, keyboard,
/// layout render, and drag/keyboard resize paths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExpressionPickerBounds {
    pub min_top: f32,
    pub max_w: f32,
    pub max_h: f32,
    pub width: f32,
    pub height: f32,
    pub left: f32,
    pub top: f32,
}

pub fn expression_picker_bounds(
    anchor_br: Point<Pixels>,
    requested_width: f32,
    requested_height: f32,
    viewport: Size<Pixels>,
) -> ExpressionPickerBounds {
    let vw = f32::from(viewport.width);
    let vh = f32::from(viewport.height);
    let min_top = if vh >= 700. { 92. } else { 16. };
    let min_w = EMOJI_PICKER_WIDTH_MIN as f32;
    let max_w_cap = EMOJI_PICKER_WIDTH_MAX as f32;
    let min_h = EMOJI_PICKER_HEIGHT_MIN as f32;
    let max_h_cap = EMOJI_PICKER_HEIGHT_MAX as f32;

    let eff_right = f32::from(anchor_br.x).clamp((min_w + 16.).min(vw - 16.), (vw - 16.).max(min_w + 16.));
    let eff_bottom = f32::from(anchor_br.y).clamp((min_top + min_h).min(vh - 16.), (vh - 16.).max(min_top + min_h));
    let max_w = (eff_right - 16.).clamp(min_w, max_w_cap);
    let max_h = (eff_bottom - min_top).clamp(min_h, max_h_cap);
    let width = snap_emoji_picker_width(requested_width, max_w) as f32;
    let height = requested_height.clamp(min_h, max_h);
    let left = (eff_right - width).clamp(16., (vw - width - 16.).max(16.));
    let top = (eff_bottom - height).clamp(min_top, (vh - height - 16.).max(min_top));

    ExpressionPickerBounds {
        min_top,
        max_w,
        max_h,
        width,
        height,
        left,
        top,
    }
}

/// Anchored bottom-right resizable popover positioned using shared `ExpressionPickerBounds`
/// within 16px viewport margins (official `ResizablePane` popout contract).
#[allow(clippy::too_many_arguments)]
pub fn resizable_popover(
    id: &'static str,
    flx: &'static str,
    content: impl IntoElement,
    bounds: ExpressionPickerBounds,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    on_drag_move: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    on_drag_end: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let bg = theme.background_tertiary;
    let border = theme.background_modifier_accent;
    let panel = div()
        .id(id)
        .w(px(bounds.width))
        .h(px(bounds.height))
        .rounded(px(8.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(move |_, window, cx| on_dismiss(window, cx))
        .on_mouse_move(on_drag_move)
        .on_mouse_up(MouseButton::Left, on_drag_end)
        .flx(flx)
        .child(content);
    let panel = div().rounded(px(8.)).flx("ui.popover.popouts.popout-item.popout").child(panel);
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        // Outside clicks dismiss through the panel's `on_mouse_down_out`. Not occluding keeps
        // expression-tab triggers and edge-resize drags working while the picker is open.
        .flx("ui.popover.popouts.popouts")
        .child(anchored().position(gpui_kit::point(px(bounds.left), px(bounds.top))).anchor(Anchor::TopLeft).child(panel))
        .into_any_element()
}
