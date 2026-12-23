//! Modals opened by the "Configure" buttons of the Advanced tab (`AdvancedChatControls.tsx`,
//! `AdvancedVideoControls.tsx`) and the compact combobox shared by the Media codec select and the
//! encoder-controls modal (`FormCombobox` compact density + `CompactComboboxRow`).
//!
//! The modals are drawn at the settings modal root (not inside the scrolling tab) and show the official
//! defaults. Nothing persists yet: the official stores (`Accessibility` display flags, `VoiceSettings`
//! screen share keys, `SearchEngine` / `Translation` / `ReverseImageSearch` provider lists) have no Rust
//! counterpart, and adding them is a storage-format change that needs a separate reviewed batch. Every
//! control is therefore display-only with a `TODO(backlog)`.

use super::*;
use crate::css_generated::{form_combobox as form_combobox_css, modal as modal_css};
use gpui_kit::{MouseButton, deferred};

/// Which Configure modal is open (one kind per Configure button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvancedModalKind {
    ExpressionAutocomplete,
    MediaButtons,
    MessageActionBar,
    InputButtons,
    ReverseSearch,
    SearchEngines,
    Translators,
    EncoderControls,
}

/// The four `data-flx` tags every official `Modal.Root` + header + content + content layout carries.
struct ModalFlx {
    root: &'static str,
    header: &'static str,
    content: &'static str,
    layout: &'static str,
}

macro_rules! modal_flx {
    ($base:literal) => {
        ModalFlx {
            root: concat!($base, ".modal-root"),
            header: concat!($base, ".modal-header"),
            content: concat!($base, ".modal-content"),
            layout: concat!($base, ".modal-content-layout"),
        }
    };
}

impl AdvancedModalKind {
    /// Scene deep link segment (`fluxer://scene/settings/advanced/<slug>`).
    pub fn from_slug(slug: &str) -> Option<Self> {
        Some(match slug {
            "expression-autocomplete" => Self::ExpressionAutocomplete,
            "media-buttons" => Self::MediaButtons,
            "message-action-bar" => Self::MessageActionBar,
            "input-buttons" => Self::InputButtons,
            "reverse-image-search" => Self::ReverseSearch,
            "search-engines" => Self::SearchEngines,
            "translators" => Self::Translators,
            "encoder-controls" => Self::EncoderControls,
            _ => return None,
        })
    }

    /// The modal title is the label of the row that opened it.
    fn title(self) -> &'static str {
        match self {
            Self::ExpressionAutocomplete => "Expression autocomplete",
            Self::MediaButtons => "Media buttons",
            Self::MessageActionBar => "Message action bar",
            Self::InputButtons => "Message input buttons",
            Self::ReverseSearch => "Reverse image search",
            Self::SearchEngines => "Search engines",
            Self::Translators => "Translators",
            Self::EncoderControls => "Screen share encoder controls",
        }
    }

    fn modal_flx(self) -> ModalFlx {
        match self {
            Self::ExpressionAutocomplete | Self::MediaButtons | Self::MessageActionBar | Self::InputButtons => {
                modal_flx!("user.advanced-settings-tab.switch-group-settings-modal")
            }
            Self::ReverseSearch | Self::SearchEngines | Self::Translators => {
                modal_flx!("user.advanced-settings-tab.provider-settings-modal")
            }
            Self::EncoderControls => modal_flx!("user.advanced-settings-tab.screen-share-encoder-controls-modal"),
        }
    }

    /// `data-flx` of the gear icon inside the Configure button (it differs per control family).
    pub(super) fn gear_flx(self) -> &'static str {
        match self {
            Self::ExpressionAutocomplete | Self::MediaButtons | Self::MessageActionBar | Self::InputButtons => {
                "user.advanced-settings-tab.switch-group-settings-button.gear-icon"
            }
            Self::ReverseSearch | Self::SearchEngines | Self::Translators => {
                "user.advanced-settings-tab.provider-settings-button.gear-icon"
            }
            Self::EncoderControls => "user.advanced-settings-tab.screen-share-encoder-controls.gear-icon",
        }
    }
}

impl ClientView {
    pub(crate) fn settings_open_advanced_modal(&mut self, kind: AdvancedModalKind, cx: &mut Context<Self>) {
        if let Overlay::Settings(modal) = &mut self.overlay {
            modal.advanced_modal = Some(kind);
            modal.open_select = None;
        }
        cx.notify();
    }

    /// Escape inside the settings modal: closes an open combobox popup first, then the Configure modal.
    /// Returns false when neither is open, so the caller closes the settings modal.
    pub(crate) fn settings_dismiss_inner_layer(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings_dismiss_totp(cx) || self.settings_dismiss_devices(cx) {
            return true;
        }
        let Overlay::Settings(modal) = &mut self.overlay else {
            return false;
        };
        if modal.open_select.take().is_none() && modal.advanced_modal.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn settings_close_advanced_modal(&mut self, cx: &mut Context<Self>) {
        if let Overlay::Settings(modal) = &mut self.overlay {
            modal.advanced_modal = None;
            modal.open_select = None;
        }
        cx.notify();
    }
}

// ---------------------------------------------------------------------------------------------------
// Compact combobox (trigger + floating popup)
// ---------------------------------------------------------------------------------------------------

/// Closed combobox trigger (`FormCombobox` input group): 34px compact or 44px default density.
pub(super) fn combobox_trigger(
    id: &'static str,
    value: String,
    width: Option<f32>,
    compact: bool,
    placeholder: bool,
    theme: &Theme,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (min_h, pad_l, font, line, pad_y) = if compact {
        (
            form_combobox_css::INPUT_GROUP_COMPACT_MIN_HEIGHT,
            form_combobox_css::INPUT_GROUP_COMPACT_PADDING_INLINE_START,
            form_combobox_css::INPUT_COMPACT_FONT_SIZE,
            form_combobox_css::INPUT_COMPACT_LINE_HEIGHT,
            form_combobox_css::INPUT_COMPACT_PADDING_TOP,
        )
    } else {
        (
            form_combobox_css::INPUT_GROUP_DEFAULT_MIN_HEIGHT,
            form_combobox_css::INPUT_GROUP_DEFAULT_PADDING_INLINE_START,
            form_combobox_css::INPUT_DEFAULT_FONT_SIZE,
            form_combobox_css::INPUT_DEFAULT_LINE_HEIGHT,
            form_combobox_css::INPUT_DEFAULT_PADDING_TOP,
        )
    };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .when_some(width, |d, w| d.w(px(w)))
        .when(width.is_none(), |d| d.w_full())
        .min_h(px(min_h))
        .flex_none()
        .pl(px(pad_l))
        .rounded(px(form_combobox_css::INPUT_GROUP_BORDER_RADIUS))
        .border(px(form_combobox_css::INPUT_GROUP_BORDER_WIDTH))
        .border_color(settings_border(theme))
        .bg(theme.background_textarea)
        .cursor_pointer()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .flx("ui.form.combobox.input-group")
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .py(px(pad_y))
                .text_size(px(font))
                .line_height(px(line))
                .text_color(if placeholder { theme.text_tertiary } else { theme.foreground })
                .flx("ui.form.combobox.input")
                .child(value),
        )
        .child(
            div()
                .w(px(34.))
                .h(px(28.))
                .flex_none()
                .pr(px(form_combobox_css::ACTION_BUTTONS_PADDING_INLINE_END))
                .flex()
                .items_center()
                .flx("ui.form.combobox.action-buttons")
                .child(
                    div()
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flx("ui.form.combobox.trigger-button")
                        .child(
                            div()
                                .size(px(16.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flx("ui.form.combobox.trigger-icon")
                                .child(Icon::new(AppIcon::CaretDown).size(px(16.)).text_color(theme.muted_foreground)),
                        ),
                ),
        )
}

pub(super) struct PopupOption {
    pub label: String,
    pub selected: bool,
    pub disabled: bool,
}

/// A combobox whose popup floats under the trigger (`FormCombobox.module.css` `.popup` + compact items).
/// The trigger toggles `open_select == Some(id)`; a press outside or a pick closes it.
///
/// Callers without a store (`combobox_with_popup`) only close the popup on pick; the caret does not flip
/// because the icon set has no caret-up glyph.
#[allow(dead_code)]
pub(super) fn combobox_with_popup(
    id: &'static str,
    trigger: gpui_kit::Stateful<gpui_kit::Div>,
    trigger_width: f32,
    options: Vec<PopupOption>,
    open: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    combobox_with_choice(id, trigger, trigger_width, options, open, None, theme, cx)
}

/// Where a picked option is stored: `Prefs::advanced_choices[id]`, one stored value per option (the
/// untranslated label) and the official default, which is not stored.
pub(super) struct ChoiceStore {
    pub values: Vec<&'static str>,
    pub default: &'static str,
}

/// `combobox_with_popup` whose pick is written to `Prefs::advanced_choices[id]` when `store` is set.
#[allow(clippy::too_many_arguments)]
pub(super) fn combobox_with_choice(
    id: &'static str,
    trigger: gpui_kit::Stateful<gpui_kit::Div>,
    trigger_width: f32,
    options: Vec<PopupOption>,
    open: bool,
    store: Option<ChoiceStore>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let store = store.map(std::rc::Rc::new);
    let trigger = trigger.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, _, _, cx| {
            if let Overlay::Settings(m) = &mut this.overlay {
                m.open_select = if m.open_select == Some(id) { None } else { Some(id) };
            }
            cx.notify();
        }),
    );
    let popup = open.then(|| {
        let hover_bg = theme.hover_bg;
        let items = options.into_iter().enumerate().map(|(ix, option)| {
            let PopupOption { label, selected, disabled } = option;
            let fg = if selected { theme.on_fill } else { theme.foreground };
            div()
                .id((id, ix))
                .debug_selector(move || format!("{id}-opt-{ix}"))
                .w_full()
                .min_h(px(form_combobox_css::POPUP_COMPACT_ITEM_MIN_HEIGHT))
                .px(px(form_combobox_css::POPUP_COMPACT_ITEM_PADDING_LEFT))
                .py(px(form_combobox_css::POPUP_COMPACT_ITEM_PADDING_TOP))
                .rounded(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .whitespace_nowrap()
                .text_size(px(form_combobox_css::POPUP_COMPACT_ITEM_FONT_SIZE))
                .line_height(px(form_combobox_css::POPUP_COMPACT_ITEM_LINE_HEIGHT))
                .text_color(fg)
                .when(selected, |d| d.bg(theme.brand))
                .when(!selected && !disabled, |d| d.hover(move |s| s.bg(hover_bg)))
                .when(disabled, |d| d.opacity(0.5))
                .when(!disabled, |d| {
                    let store = store.clone();
                    d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(store) = &store
                            && let Some(value) = store.values.get(ix)
                        {
                            this.prefs.set_advanced_choice(id, value, store.default);
                        }
                        if let Overlay::Settings(m) = &mut this.overlay {
                            m.open_select = None;
                        }
                        cx.notify();
                    }))
                })
                .when(selected, |d| {
                    d.child(Icon::new(AppIcon::Check).size(px(16.)).text_color(fg))
                })
                .child(label)
        });
        let list = div()
            .id(SharedString::from(format!("{id}-list")))
            .min_w(px(trigger_width))
            .pt(px(form_combobox_css::LIST_PADDING_TOP))
            .pb(px(form_combobox_css::LIST_PADDING_TOP))
            .px(px(form_combobox_css::LIST_PADDING_LEFT))
            .rounded(px(form_combobox_css::POPUP_BORDER_RADIUS))
            .border(px(form_combobox_css::POPUP_BORDER_WIDTH))
            .border_color(settings_border(theme))
            .bg(theme.form_surface_background)
            .shadow_lg()
            .occlude()
            .flex()
            .flex_col()
            .gap(px(form_combobox_css::LIST_GAP))
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                if let Overlay::Settings(m) = &mut this.overlay {
                    if m.open_select == Some(id) {
                        m.open_select = None;
                    }
                }
                cx.notify();
            }))
            .children(items);
        // `FormCombobox` positioner: the popup opens right under the control and grows to its content.
        deferred(div().absolute().top_full().mt(px(2.)).left_0().child(list)).with_priority(10)
    });
    div()
        .relative()
        .w_full()
        .flx("ui.form.combobox.control-wrap")
        .child(trigger)
        .children(popup)
        .into_any_element()
}

// ---------------------------------------------------------------------------------------------------
// Modal shell (`Modal.Root size="medium"` + `Modal.Header` + `Modal.Content` + `Modal.ContentLayout`)
// ---------------------------------------------------------------------------------------------------

/// The modal layer for `kind`, rendered above the settings modal. It is centred in the area below the title
/// bar with the 8px inset that gives `max-height: calc(100svh - 3rem)` (`Modal.module.css` `.layer` / `.root`).
pub(super) fn render(
    kind: AdvancedModalKind,
    open_select: Option<&'static str>,
    prefs: &crate::prefs::PrefsStore,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let flx = kind.modal_flx();
    let close_color = theme.muted_foreground;
    let content = match kind {
        AdvancedModalKind::ExpressionAutocomplete => switch_rows(
            prefs,
            &[
                ("advanced-modal-expression-default-emojis", "Show default emojis in expression autocomplete", true),
                ("advanced-modal-expression-custom-emojis", "Show custom emojis in expression autocomplete", true),
                ("advanced-modal-expression-stickers", "Show stickers in expression autocomplete", true),
                ("advanced-modal-expression-saved-media", "Show saved media in expression autocomplete", true),
            ],
            theme,
            cx,
        ),
        AdvancedModalKind::MediaButtons => switch_rows(
            prefs,
            &[
                ("advanced-modal-media-gif-indicator", "Show GIF indicator", true),
                ("advanced-modal-media-attachment-expiry", "Show attachment expiration indicator", true),
                ("advanced-modal-media-delete", "Show delete button", true),
                ("advanced-modal-media-download", "Show download button", true),
                ("advanced-modal-media-favorite", "Show favorite button", true),
                ("advanced-modal-media-suppress-embeds", "Show suppress embeds button", true),
            ],
            theme,
            cx,
        ),
        AdvancedModalKind::MessageActionBar => switch_rows(
            prefs,
            &[
                ("advanced-modal-action-bar", "Show message action bar", true),
                ("advanced-modal-action-bar-more", "Show only the more button", false),
                ("advanced-modal-action-bar-reactions", "Show quick reactions", true),
                ("advanced-modal-action-bar-shift", "Enable Shift to expand", true),
            ],
            theme,
            cx,
        ),
        AdvancedModalKind::InputButtons => input_button_rows(prefs, theme, cx),
        AdvancedModalKind::ReverseSearch => provider_content(&REVERSE_IMAGE_SEARCH, open_select, prefs, theme, cx),
        AdvancedModalKind::SearchEngines => provider_content(&SEARCH_ENGINES, open_select, prefs, theme, cx),
        AdvancedModalKind::Translators => provider_content(&TRANSLATORS, open_select, prefs, theme, cx),
        AdvancedModalKind::EncoderControls => encoder_controls(open_select, prefs, theme, cx),
    };

    let header = div()
        .flex_none()
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap(px(14.))
        .flx(flx.header)
        .child(
            div()
                .h(px(32.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .flx("app.modal.header.header-inner")
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .flx("app.modal.header.header-text")
                        .child(
                            div()
                                .text_size(px(modal_css::HEADER_TEXT_H3_FONT_SIZE))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .flx("app.modal.header.h3")
                                .child(l10n::tr(kind.title())),
                        ),
                )
                .child(
                    div()
                        .id("advanced-modal-close")
                        .debug_selector(|| "advanced-modal-close".to_owned())
                        .size(px(32.))
                        .flex_none()
                        .p(px(4.))
                        .rounded(px(4.))
                        .opacity(0.5)
                        .hover(|s| s.opacity(1.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(close_color)
                        .on_click(cx.listener(|this, _, _, cx| this.settings_close_advanced_modal(cx)))
                        .flx("app.modal.header.button.close")
                        .child(
                            div()
                                .size(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flx("app.modal.header.x-icon")
                                .child(Icon::new(AppIcon::X).size(px(24.)).text_color(close_color)),
                        ),
                ),
        );

    let body = div()
        .id("advanced-modal-content")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(modal_css::CONTENT_PADDING_LEFT))
        .pb(px(modal_css::CONTENT_PADDING_BOTTOM))
        .flx(flx.content)
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(modal_css::CONTENT_LAYOUT_GAP))
                .flx(flx.layout)
                .child(content),
        );

    let panel = div()
        .w(px(modal_css::ROOT_MEDIUM_WIDTH))
        .min_h(px(modal_css::ROOT_MEDIUM_MIN_HEIGHT))
        .max_w_full()
        .rounded(px(modal_css::ROOT_BORDER_RADIUS))
        .border(px(modal_css::ROOT_BORDER_WIDTH))
        .border_color(theme.background_header_secondary)
        .bg(theme.background_secondary)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flx(flx.root)
        .child(header)
        .child(body);

    // The official stack draws a second `.layer` (no padding, content centred) with its own 0.85 black backdrop;
    // `focus-lock` and `surface` wrap the root at exactly its size. The inner 8px inset gives the root its
    // `max-height: calc(100svh - 3rem)` without padding the tagged layer.
    let titlebar = px(-theme.sizes.titlebar_height);
    let layer = div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .flx("app.modal.layer")
        .child(
            div()
                .size_full()
                .p(px(8.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .flx("app.modal.focus-lock")
                        .child(
                            div()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .flx("app.modal.surface")
                                .child(panel),
                        ),
                ),
        );
    div()
        .id("advanced-modal-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(
            div()
                .absolute()
                .top(titlebar)
                .left_0()
                .right_0()
                .bottom_0()
                .bg(gpui_kit::black())
                .opacity(0.85)
                .flx("app.modal.modal-backdrop"),
        )
        .child(
            div()
                .id("advanced-modal-click-layer")
                .absolute()
                .top(titlebar)
                .left_0()
                .right_0()
                .bottom_0()
                .pt(px(theme.sizes.titlebar_height))
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.settings_close_advanced_modal(cx)))
                .flx("app.modal.modal-backdrop.backdrop-click-event")
                .child(layer),
        )
        .into_any_element()
}

/// `SwitchGroup` of switches stored in `Prefs::advanced_flags` (official defaults while unset).
/// All switches are wired: `ui/autocomplete.rs` (expression autocomplete), `ui/message_row.rs` /
/// `ui/attachments/hover_toolbar.rs` / `ui/embed.rs` (media buttons), and `ui/message_list.rs` /
/// `ui/message_actions.rs` (message action bar).
fn switch_rows(
    prefs: &crate::prefs::PrefsStore,
    rows: &[(&'static str, &'static str, bool)],
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let last = rows.len().saturating_sub(1);
    let items = rows
        .iter()
        .enumerate()
        .map(|(ix, &(id, label, default))| {
            switch_group_item(
                id,
                l10n::tr(label),
                prefs.advanced_flag(id, default),
                ix == last,
                theme,
                move |view, checked, _, cx| {
                    view.prefs.set_advanced_flag(id, *checked, default);
                    cx.notify();
                },
                cx,
            )
        })
        .collect();
    switch_group(items)
}

/// Input buttons modal: the same `composer_show_*` preferences as the composer "Customize" popout, so the
/// composer buttons follow the switches immediately.
#[inline(never)]
fn input_button_rows(prefs: &crate::prefs::PrefsStore, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    type Setter = fn(&mut crate::prefs::PrefsStore, bool);
    let p = &prefs.data;
    let rows: [(&'static str, &'static str, bool, Setter); 5] = [
        ("advanced-modal-input-gif", "Show GIFs button", p.composer_show_gifs, |p, on| p.set_composer_show_gifs(on)),
        ("advanced-modal-input-media", "Show media button", p.composer_show_media, |p, on| p.set_composer_show_media(on)),
        ("advanced-modal-input-stickers", "Show stickers button", p.composer_show_stickers, |p, on| {
            p.set_composer_show_stickers(on)
        }),
        ("advanced-modal-input-emoji", "Show emoji button", p.composer_show_emoji, |p, on| p.set_composer_show_emoji(on)),
        ("advanced-modal-input-send", "Show send button", p.composer_show_send, |p, on| p.set_composer_show_send(on)),
    ];
    let last = rows.len() - 1;
    let items = rows
        .into_iter()
        .enumerate()
        .map(|(ix, (id, label, checked, set))| {
            switch_group_item(
                id,
                l10n::tr(label),
                checked,
                ix == last,
                theme,
                move |view, on, _, cx| {
                    set(&mut view.prefs, *on);
                    cx.notify();
                },
                cx,
            )
        })
        .collect();
    switch_group(items)
}

// ---------------------------------------------------------------------------------------------------
// Provider modals (`SearchEnginesTab.tsx` `EngineSection`)
// ---------------------------------------------------------------------------------------------------

struct ProviderSpec {
    default_choice_id: &'static str,
    default_title: &'static str,
    default_description: &'static str,
    built_in_title: &'static str,
    built_in_description: &'static str,
    custom_title: &'static str,
    custom_description: &'static str,
    add_label: &'static str,
    /// When true, all built-in engines start enabled; otherwise only index 0 starts enabled.
    default_all_enabled: bool,
    /// `(provider_id, advanced_flag_key, display_name)` in store order.
    engines: &'static [(&'static str, &'static str, &'static str)],
}

const SEARCH_ENGINES: ProviderSpec = ProviderSpec {
    default_choice_id: "advanced-provider-default-search",
    default_title: "Default search engine",
    default_description: "Choose which search engine is used by default when searching selected text.",
    built_in_title: "Built-in search engines",
    built_in_description: "Enable or disable built-in search engines. Enabled engines appear in the message context menu when text is selected.",
    custom_title: "Custom search engines",
    custom_description: "Add your own search engines with a custom URL pattern. Use {query} as a placeholder for the search text.",
    add_label: "Add search engine",
    default_all_enabled: false,
    engines: &[
        ("google", "advanced-provider-search-google", "Google"),
        ("bing", "advanced-provider-search-bing", "Bing"),
        ("duckduckgo", "advanced-provider-search-duckduckgo", "DuckDuckGo"),
        ("yahoo", "advanced-provider-search-yahoo", "Yahoo"),
        ("ecosia", "advanced-provider-search-ecosia", "Ecosia"),
        ("brave_search", "advanced-provider-search-brave_search", "Brave Search"),
        ("startpage", "advanced-provider-search-startpage", "Startpage"),
        ("yandex", "advanced-provider-search-yandex", "Yandex"),
        ("wikipedia", "advanced-provider-search-wikipedia", "Wikipedia"),
        ("youtube", "advanced-provider-search-youtube", "YouTube"),
        ("github", "advanced-provider-search-github", "GitHub"),
        ("reddit", "advanced-provider-search-reddit", "Reddit"),
    ],
};

const TRANSLATORS: ProviderSpec = ProviderSpec {
    default_choice_id: "advanced-provider-default-translate",
    default_title: "Default translator",
    default_description: "Choose which translator is used by default when translating selected text.",
    built_in_title: "Built-in translators",
    built_in_description: "Enable or disable built-in translators. Enabled translators appear in the message context menu when text is selected.",
    custom_title: "Custom translators",
    custom_description: "Add your own translators with a custom URL pattern. Use {query} as a placeholder for the text to translate.",
    add_label: "Add translator",
    default_all_enabled: true,
    engines: &[
        ("google_translate", "advanced-provider-translate-google_translate", "Google Translate"),
        ("deepl", "advanced-provider-translate-deepl", "DeepL"),
        ("bing_translator", "advanced-provider-translate-bing_translator", "Bing Translator"),
        ("yandex_translate", "advanced-provider-translate-yandex_translate", "Yandex Translate"),
        ("reverso", "advanced-provider-translate-reverso", "Reverso"),
        ("linguee", "advanced-provider-translate-linguee", "Linguee"),
        ("papago", "advanced-provider-translate-papago", "Papago"),
    ],
};

const REVERSE_IMAGE_SEARCH: ProviderSpec = ProviderSpec {
    default_choice_id: "advanced-provider-default-reverse",
    default_title: "Default reverse image search",
    default_description: "Choose which reverse image search service is used by default when searching an image.",
    built_in_title: "Built-in reverse image search",
    built_in_description: "Enable or disable built-in reverse image search providers. Enabled providers appear in the context menu of images, avatars, banners, stickers, and emoji.",
    custom_title: "Custom reverse image search",
    custom_description: "Add your own reverse image search providers with a custom URL pattern. Use {url} as a placeholder for the image URL.",
    add_label: "Add reverse image search",
    default_all_enabled: false,
    engines: &[
        ("google_lens", "advanced-provider-reverse-google_lens", "Google Lens"),
        ("yandex", "advanced-provider-reverse-yandex", "Yandex"),
        ("bing", "advanced-provider-reverse-bing", "Bing"),
        ("tineye", "advanced-provider-reverse-tineye", "TinEye"),
        ("saucenao", "advanced-provider-reverse-saucenao", "SauceNAO"),
        ("iqdb", "advanced-provider-reverse-iqdb", "IQDB"),
    ],
};

pub(crate) fn translator_enabled(prefs: &crate::prefs::PrefsStore, id: &str) -> bool {
    let Some((_, flag_key, _)) = TRANSLATORS.engines.iter().find(|(eid, _, _)| *eid == id) else {
        return true;
    };
    prefs.advanced_flag(flag_key, TRANSLATORS.default_all_enabled)
}

pub(crate) fn default_translator_id(prefs: &crate::prefs::PrefsStore) -> &'static str {
    let picked = prefs.advanced_choice(TRANSLATORS.default_choice_id, TRANSLATORS.engines[0].2);
    TRANSLATORS
        .engines
        .iter()
        .find(|(_, _, label)| *label == picked)
        .map(|(id, _, _)| *id)
        .unwrap_or("google_translate")
}

pub(crate) fn active_reverse_image_provider_id(prefs: &crate::prefs::PrefsStore) -> &'static str {
    let picked = prefs.advanced_choice(REVERSE_IMAGE_SEARCH.default_choice_id, REVERSE_IMAGE_SEARCH.engines[0].2);
    REVERSE_IMAGE_SEARCH
        .engines
        .iter()
        .find(|(_, _, label)| *label == picked)
        .map(|(id, _, _)| *id)
        .unwrap_or("google_lens")
}

pub(crate) fn active_search_engine(prefs: &crate::prefs::PrefsStore) -> (&'static str, &'static str) {
    let picked = prefs.advanced_choice(SEARCH_ENGINES.default_choice_id, SEARCH_ENGINES.engines[0].2);
    SEARCH_ENGINES
        .engines
        .iter()
        .find(|(_, _, label)| *label == picked)
        .map(|(id, _, label)| (*id, *label))
        .unwrap_or(("google", "Google"))
}

pub(crate) fn active_translator(prefs: &crate::prefs::PrefsStore) -> (&'static str, &'static str) {
    let picked = prefs.advanced_choice(TRANSLATORS.default_choice_id, TRANSLATORS.engines[0].2);
    TRANSLATORS
        .engines
        .iter()
        .find(|(_, _, label)| *label == picked)
        .map(|(id, _, label)| (*id, *label))
        .unwrap_or(("google_translate", "Google Translate"))
}

/// `SettingsTabSection`: 15px/600 title, 13px description, then the control 12px below.
fn provider_section(
    title: &'static str,
    description: &'static str,
    description_min_h: f32,
    control: AnyElement,
    theme: &Theme,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flx("app.settings-tab-layout.settings-tab-section.subsection")
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flx("app.settings-tab-layout.settings-tab-section.div")
                .child(
                    div()
                        .h(px(22.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .flx("app.settings-tab-layout.settings-tab-section.title-row")
                        .child(
                            div()
                                .text_size(px(15.))
                                .line_height(px(19.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .flx("app.settings-tab-layout.settings-tab-section.h4")
                                .child(l10n::tr(title)),
                        ),
                )
                .child(
                    div()
                        .min_h(px(description_min_h))
                        .text_size(px(13.))
                        .line_height(px(18.2))
                        .text_color(theme.text_tertiary)
                        .flx("app.settings-tab-layout.settings-tab-section.p")
                        .child(l10n::tr(description)),
                ),
        )
        .child(div().w_full().flx("app.settings-tab-layout.settings-tab-section.div--2").child(control))
        .into_any_element()
}

/// Default provider combobox and interactive built-in provider switches stored in `Prefs`.
/// Custom URL-pattern provider creation remains TODO(backlog).
fn provider_content(
    spec: &'static ProviderSpec,
    open_select: Option<&'static str>,
    prefs: &crate::prefs::PrefsStore,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let default_label = spec.engines[0].2;
    let selected_label = prefs.advanced_choice(spec.default_choice_id, default_label);
    let values: Vec<&'static str> = spec.engines.iter().map(|(_, _, name)| *name).collect();
    let options: Vec<PopupOption> = spec
        .engines
        .iter()
        .map(|(_, _, name)| PopupOption {
            label: (*name).to_owned(),
            selected: *name == selected_label,
            disabled: false,
        })
        .collect();
    let trigger = combobox_trigger(spec.default_choice_id, selected_label.to_owned(), None, false, false, theme);
    let last = spec.engines.len().saturating_sub(1);
    let rows: Vec<AnyElement> = spec
        .engines
        .iter()
        .enumerate()
        .map(|(ix, (_, flag_key, name))| {
            let default_on = spec.default_all_enabled || ix == 0;
            let checked = prefs.advanced_flag(flag_key, default_on);
            switch_group_item(
                flag_key,
                (*name).to_owned(),
                checked,
                ix == last,
                theme,
                move |view, next, _, cx| {
                    view.prefs.set_advanced_flag(flag_key, *next, default_on);
                    cx.notify();
                },
                cx,
            )
        })
        .collect();
    let add_button = div()
        .id("advanced-provider-add")
        .h(px(34.))
        .flex_none()
        .px(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(settings_border(theme))
        .bg(theme.form_surface_background)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(13.))
        .line_height(px(18.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if theme.background.l < 0.5 { theme.on_fill } else { theme.foreground })
        .flx("user.chat-settings-tab.search-engines-tab.engine-section.button.add-custom-engine")
        .child(l10n::tr(spec.add_label));
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(provider_section(
            spec.default_title,
            spec.default_description,
            18.2,
            div()
                .w_full()
                .flx("user.chat-settings-tab.search-engines-tab.engine-section.select.set-default-engine")
                .child(combobox_with_choice(
                    spec.default_choice_id,
                    trigger,
                    280.,
                    options,
                    open_select == Some(spec.default_choice_id),
                    Some(ChoiceStore { values, default: default_label }),
                    theme,
                    cx,
                ))
                .into_any_element(),
            theme,
        ))
        .child(provider_section(
            spec.built_in_title,
            spec.built_in_description,
            18.2,
            switch_group(rows),
            theme,
        ))
        .child(provider_section(
            spec.custom_title,
            spec.custom_description,
            // The inline `<code>` placeholder makes the official second line 1.3px taller.
            37.69,
            div()
                .w_full()
                .mt(px(12.))
                .flex()
                .flex_row()
                .flx("user.chat-settings-tab.search-engines-tab.engine-section.add-button-container")
                .child(add_button)
                .into_any_element(),
            theme,
        ))
        .into_any_element()
}

#[allow(dead_code)]
fn provider_switch_row(name: &'static str, enabled: bool, last: bool, theme: &Theme) -> AnyElement {
    // Same 68px bordered row as `SwitchGroupItem`, drawn without an interactive switch: the control would
    // need the (missing) provider store to do anything.
    div()
        .w_full()
        .h(px(68.))
        .flex_none()
        .flex()
        .items_center()
        .when(!last, |d| d.border_b_1().border_color(settings_border(theme)))
        .flx("ui.switch-group.switch-group-item.item")
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .flx("ui.switch-group.switch-group-item.item-content")
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14.))
                        .line_height(px(18.9))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .flx("ui.switch-group.switch-group-item.label-text")
                        .child(name),
                )
                .child(
                    div()
                        .flex_none()
                        .child(official_switch_static(enabled, theme)),
                ),
        )
        .into_any_element()
}

/// Non-interactive twin of `official_switch` (same 44×24 track and 20×20 thumb).
#[allow(dead_code)]
fn official_switch_static(checked: bool, theme: &Theme) -> AnyElement {
    let track = if checked { theme.brand } else { theme.switch_off };
    let icon_color = track;
    div()
        .relative()
        .w(px(44.))
        .h(px(24.))
        .rounded(px(12.))
        .bg(track)
        .child(
            div()
                .absolute()
                .left(if checked { px(22.) } else { px(2.) })
                .top(px(2.))
                .size(px(20.))
                .rounded(px(10.))
                .bg(theme.on_fill)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(if checked { AppIcon::Check } else { AppIcon::X })
                        .size(if checked { px(12.) } else { px(10.) })
                        .text_color(icon_color),
                ),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------------------------------
// Screen share encoder controls (`ScreenShareEncoderControlsContent`)
// ---------------------------------------------------------------------------------------------------

struct EncoderRow {
    id: &'static str,
    flx: RowFlx,
    label: &'static str,
    description: &'static str,
    value: &'static str,
    options: &'static [&'static str],
    /// `CompactComboboxRow` `controlWidth` clamp in px (`small` 8..12rem, `large` 14..22rem).
    width: (f32, f32),
}

const ENCODER_ROWS: [EncoderRow; 3] = [
    EncoderRow {
        id: "advanced-encoder-path",
        flx: row_flx!("user.advanced-settings-tab.select.screen-share-encoder-path"),
        label: "Encoder path",
        description: "Encoder preference for new screen shares.",
        value: "Automatic",
        options: &["Automatic", "Prefer hardware", "Prefer software"],
        width: (128., 192.),
    },
    EncoderRow {
        id: "advanced-svc-mode",
        flx: row_flx!("user.advanced-settings-tab.select.screen-share-svc-mode"),
        label: "SVC mode",
        description: "Layering for AV1 and VP9 when available.",
        value: "Automatic",
        options: &["Automatic", "Single layer", "Temporal layers"],
        width: (224., 352.),
    },
    EncoderRow {
        id: "advanced-content-hint",
        flx: row_flx!("user.advanced-settings-tab.select.screen-share-content-hint"),
        label: "Content hint",
        description: "Used in Custom mode. The Gaming and Screen share presets set their own hint.",
        value: "Text",
        options: &["Automatic", "Motion", "Detail", "Text"],
        width: (128., 192.),
    },
];

/// Picks are stored in `Prefs::advanced_choices` (`VoiceSettings.screenShareEncoderMode` /
/// `screenShareScalabilityMode` / `screenShareContentHint` equivalents).
// TODO(backlog): the voice worker does not read the encoder path / SVC mode / content hint yet.
fn encoder_controls(
    open_select: Option<&'static str>,
    prefs: &crate::prefs::PrefsStore,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    const CH: f32 = 8.625;
    let rows: Vec<AnyElement> = ENCODER_ROWS
        .iter()
        .map(|row| {
            let value = prefs.advanced_choice(row.id, row.value);
            let width = (value.chars().count() as f32 * CH + 64.).clamp(row.width.0, row.width.1);
            let options = row
                .options
                .iter()
                .map(|&label| PopupOption {
                    label: l10n::tr(label),
                    selected: label == value,
                    disabled: false,
                })
                .collect();
            let trigger = combobox_trigger(row.id, l10n::tr(value), Some(width), true, false, theme);
            div()
                .w_full()
                .min_h(px(44.))
                .py(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.))
                .flx(row.flx.row)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(4.))
                        .flx(row.flx.text)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .flx(row.flx.title_row)
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .whitespace_nowrap()
                                        .flx(row.flx.label)
                                        .child(l10n::tr(row.label)),
                                ),
                        )
                        .child(
                            div()
                                .pr(px(16.))
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(theme.muted_foreground)
                                .flx(row.flx.description)
                                .child(l10n::tr(row.description)),
                        ),
                )
                .child(
                    div().w(px(width)).flex_none().flx(row.flx.select_wrap).child(
                        div().w_full().flx(row.flx.base).child(combobox_with_choice(
                            row.id,
                            trigger,
                            width,
                            options,
                            open_select == Some(row.id),
                            Some(ChoiceStore { values: row.options.to_vec(), default: row.value }),
                            theme,
                            cx,
                        )),
                    ),
                )
                .into_any_element()
        })
        .collect();
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flx("user.advanced-settings-tab.screen-share-encoder-controls")
        .children(rows)
        .into_any_element()
}
