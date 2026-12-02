use super::*;

use crate::css_generated::{
    form_combobox as form_combobox_css, form_switch as form_switch_css, radio_group as radio_group_css,
};

pub(super) fn settings_sidebar_bg(theme: &Theme) -> Hsla {
    theme.background_tertiary
}

pub(super) fn settings_card_bg(theme: &Theme) -> Hsla {
    theme.background_secondary_lighter
}

pub(super) fn settings_border(theme: &Theme) -> Hsla {
    theme.background_modifier_accent
}

pub(super) fn settings_sub_selected_bg(theme: &Theme) -> Hsla {
    theme.accent
}

pub(super) fn settings_divider(theme: &Theme) -> AnyElement {
    div().w_full().h(px(1.)).flex_none().bg(theme.divider).into_any_element()
}

pub(super) fn sidebar_section_heading(title: String, theme: &Theme) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text_tertiary)
        .child(title)
}

pub(super) fn section_heading(title: String, theme: &Theme) -> impl IntoElement {
    section_heading_with_link(title, theme, true)
}

thread_local! {
    /// (translated section label, anchor) of the tab being rendered, so a heading can register itself as the scroll
    /// target of its sidebar tree entry (the official `#<sectionId>` anchors).
    static SECTION_ANCHORS: std::cell::RefCell<Vec<(String, ScrollAnchor)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn set_section_anchors(tab: SettingsTab, anchors: &[ScrollAnchor]) {
    SECTION_ANCHORS.with(|cell| {
        *cell.borrow_mut() = tab
            .sections()
            .iter()
            .zip(anchors)
            .map(|((_, label), anchor)| (l10n::tr(label), anchor.clone()))
            .collect();
    });
}

fn section_anchor(title: &str) -> Option<ScrollAnchor> {
    SECTION_ANCHORS.with(|cell| cell.borrow().iter().find(|(label, _)| label == title).map(|(_, a)| a.clone()))
}

fn section_heading_with_link(title: String, theme: &Theme, show_link: bool) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("settings-section-heading-{title}")))
        .anchor_scroll(section_anchor(&title))
        .flex()
        .flex_row()
        .items_center()
        .flx("app.settings-section.section-title-row")
        .child(
            div()
                .text_size(px(18.))
                .line_height(px(23.4))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .flx("app.settings-section.section-title")
                .child(title),
        )
        .when(show_link, |row| {
            row.h(px(28.))
                .gap(px(8.))
                .child(overlay::heading_link_button(None, None, theme))
        })
}

pub(super) fn info_card_row(title: String, subtitle: String, badge: Option<String>, theme: &Theme) -> AnyElement {
    div()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(settings_border(theme))
        .bg(settings_card_bg(theme))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_xs().text_color(theme.muted_foreground).child(subtitle)),
        )
        .when_some(badge, |d, b| {
            d.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(theme.background)
                    .border_1()
                    .border_color(settings_border(theme))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(b),
            )
        })
        .into_any_element()
}

pub(super) fn settings_section_block(title: String, description: Option<String>, content: AnyElement, theme: &Theme) -> AnyElement {
    settings_section_block_with_link(title, description, content, theme, true)
}

pub(super) fn settings_section_block_with_link(
    title: String,
    description: Option<String>,
    content: AnyElement,
    theme: &Theme,
    show_link: bool,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .flx("app.settings-section.section")
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flx("app.settings-section.section-header")
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .flx("app.settings-section.section-header-text")
                        .child(section_heading_with_link(title, theme, show_link))
                        .when_some(description, |d, desc| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .flx("app.settings-section.section-description")
                                    .child(desc),
                            )
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .flx("app.settings-section.section-content")
                .child(content),
        )
        .into_any_element()
}

/// A disabled `FormSwitch` fades the whole root (`opacity: 0.5`); GPUI would show the track through
/// a translucent thumb, so the faded color is composited over the page background instead.
fn faded_over(color: Hsla, background: Hsla) -> Hsla {
    let (color, background) = (color.to_rgb(), background.to_rgb());
    gpui_kit::Rgba {
        r: (color.r + background.r) / 2.,
        g: (color.g + background.g) / 2.,
        b: (color.b + background.b) / 2.,
        a: 1.,
    }
    .into()
}

/// Official `FormSwitch` control: the 44×24 track plus the 20×20 thumb with its check / cross icon.
pub(super) fn official_switch(
    id: &'static str,
    accessibility_label: String,
    checked: bool,
    disabled: bool,
    theme: &Theme,
    on_change: impl Fn(&mut ClientView, &bool, &mut Window, &mut Context<ClientView>) + 'static,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let (thumb_bg, icon_color) = {
        let icon_color = if checked { theme.brand } else { theme.switch_off };
        if disabled {
            (
                faded_over(theme.on_fill, theme.background_secondary),
                faded_over(icon_color, theme.background_secondary),
            )
        } else {
            (theme.on_fill, icon_color)
        }
    };
    div()
        .relative()
        .flex_none()
        .child(
            Switch::new(id)
                .large()
                .accessibility_label(accessibility_label)
                .checked(checked)
                .disabled(disabled)
                .on_change(cx.listener(on_change)),
        )
        .child(
            div()
                .absolute()
                .left(if checked { px(22.) } else { px(2.) })
                .top(px(2.))
                .w(px(form_switch_css::SWITCH_THUMB_WIDTH))
                .h(px(form_switch_css::SWITCH_THUMB_HEIGHT))
                .rounded(px(form_switch_css::SWITCH_THUMB_BORDER_RADIUS))
                .bg(thumb_bg)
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

/// Official `SwitchGroup` (`SwitchGroup.module.css`): bordered 68px rows with a full-width label and
/// the 44×44 form-switch container; the container's `-1rem` margins cancel the parent's row padding.
pub(super) fn switch_group(items: Vec<AnyElement>) -> AnyElement {
    div()
        .w_full()
        .mt(px(-16.))
        .mb(px(-16.))
        .flex()
        .flex_col()
        .flx("ui.switch-group.container")
        .children(items)
        .into_any_element()
}

/// One `SwitchGroupItem`; `last` drops the bottom border (`.container > .item:last-child`).
pub(super) fn switch_group_item(
    id: &'static str,
    label: String,
    checked: bool,
    last: bool,
    theme: &Theme,
    on_change: impl Fn(&mut ClientView, &bool, &mut Window, &mut Context<ClientView>) + 'static,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    switch_group_item_with(id, label, checked, false, last, theme, on_change, cx)
}

/// `switch_group_item` with the official `disabled` state (greyed thumb, no input).
#[allow(clippy::too_many_arguments)]
pub(super) fn switch_group_item_with(
    id: &'static str,
    label: String,
    checked: bool,
    disabled: bool,
    last: bool,
    theme: &Theme,
    on_change: impl Fn(&mut ClientView, &bool, &mut Window, &mut Context<ClientView>) + 'static,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    // The official label is a `<button>` that toggles the switch (SwitchGroup.tsx); share the handler.
    let on_change = std::rc::Rc::new(on_change);
    let label_change = on_change.clone();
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
                .gap(px(form_switch_css::CONTAINER_GAP))
                .flx("ui.switch-group.switch-group-item.item-content")
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .id(format!("{id}-label"))
                        .when(!disabled, |d| d.cursor_pointer())
                        .flx("ui.switch-group.switch-group-item.item-label.click")
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if !disabled {
                                label_change(view, &!checked, window, cx);
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .text_size(px(14.))
                                .line_height(px(18.9))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .flx("ui.switch-group.switch-group-item.label-text")
                                .child(label.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .min_h(px(form_switch_css::CONTAINER_MIN_HEIGHT))
                        .flex()
                        .items_center()
                        .py(px(form_switch_css::CONTAINER_PADDING_TOP))
                        .flx("ui.form.switch.container")
                        .child(
                            div()
                                .flex_none()
                                .debug_selector(move || id.to_owned())
                                .flx("ui.form.switch.switch-root")
                                .child(official_switch(id, label, checked, disabled, theme, move |view, value, window, cx| on_change(view, value, window, cx), cx)),
                        ),
                ),
        )
        .into_any_element()
}

pub(super) fn settings_section(title: String, is_first: bool, content: AnyElement, theme: &Theme) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.))
        .pb(px(24.))
        .when(!is_first, |d| d.pt(px(24.)).border_t_1().border_color(settings_border(theme)))
        .flx("app.settings-section.section")
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flx("app.settings-section.section-header")
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .flx("app.settings-section.section-header-text")
                        .child(section_heading(title, theme)),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(20.))
                .flx("app.settings-section.section-content")
                .child(content),
        )
        .into_any_element()
}

pub(super) fn settings_subsection(title: String, content: AnyElement, theme: &Theme) -> AnyElement {
    settings_tab_section(Some(title), None, content, theme)
}

/// Official `SettingsTabSection`: a 12px-gap column with a header (22px title row, optional 13px
/// description) above an 8px-gap content column.
pub(super) fn settings_tab_section(
    title: Option<String>,
    description: Option<String>,
    content: AnyElement,
    theme: &Theme,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flx("app.settings-tab-layout.settings-tab-section.subsection")
        .when(title.is_some() || description.is_some(), |d| {
            d.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .flx("app.settings-tab-layout.settings-tab-section.div")
                    .when_some(title, |d, title| {
                        d.child(
                            div()
                                .w_full()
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
                                        .child(title),
                                ),
                        )
                    })
                    .when_some(description, |d, description| {
                        d.child(
                            div()
                                .w_full()
                                .text_size(px(13.))
                                .line_height(px(18.2))
                                .text_color(theme.text_tertiary)
                                .flx("app.settings-tab-layout.settings-tab-section.p")
                                .child(description),
                        )
                    }),
            )
        })
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.))
                .flx("app.settings-tab-layout.settings-tab-section.div--2")
                .child(content),
        )
        .into_any_element()
}

pub(super) fn settings_radio_option(
    id: &'static str,
    debug_sel: Option<&'static str>,
    title: String,
    desc: String,
    selected: bool,
    theme: &Theme,
    on_click: impl Fn(&mut ClientView, &gpui_kit::ClickEvent, &mut Window, &mut Context<ClientView>) + 'static,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let hover_bg = theme.hover_bg;
    let row = div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(title.clone())
        .aria_selected(selected)
        .w_full()
        .pt(px(radio_group_css::RADIO_GROUP_OPTION_PADDING_TOP))
        .pb(px(radio_group_css::RADIO_GROUP_OPTION_PADDING_BOTTOM))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(radio_group_css::RADIO_GROUP_OPTION_GAP))
        .flx("ui.radio-group.radio-group.radio-option-item.radio-group-option")
        .on_click(cx.listener(on_click))
        .child(
            div()
                .mt(px(radio_group_css::RADIO_INDICATOR_MARGIN_TOP))
                .w(px(radio_group_css::RADIO_INDICATOR_WIDTH))
                .h(px(radio_group_css::RADIO_INDICATOR_HEIGHT))
                .flex_none()
                .flx("ui.radio-group.radio-group.radio-option-item.radio-indicator")
                .child(
                    div()
                        .w(px(radio_group_css::RADIO_INDICATOR_WIDTH))
                        .h(px(radio_group_css::RADIO_INDICATOR_HEIGHT))
                        .rounded_full()
                        .border_2()
                        .border_color(if selected { theme.brand } else { settings_border(theme) })
                        .when(selected, |d| d.bg(theme.brand))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flx("ui.radio-group.radio-group.radio-option-item.outer-radio-fill")
                        .when(selected, |d| {
                            d.child(
                                div()
                                    .size(px(7.2))
                                    .rounded_full()
                                    .bg(theme.on_fill)
                                    .flx("ui.radio-group.radio-group.radio-option-item.inner-dot-radio"),
                            )
                        }),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(radio_group_css::LABEL_GAP))
                .flx("ui.radio-group.radio-group.radio-option-item.stack")
                .child(
                    div()
                        .w_full()
                        .h(px(21.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .flx("ui.radio-group.radio-group.radio-option-item.label")
                        .child(
                            div()
                                .text_size(px(15.))
                                .line_height(px(21.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .flx("ui.radio-group.radio-group.radio-option-item.label-text")
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(19.2))
                        .text_color(theme.muted_foreground)
                        .flx("ui.radio-group.radio-group.radio-option-item.description")
                        .child(desc),
                ),
        );
    match debug_sel {
        Some(sel) => row.debug_selector(move || sel.to_owned()).into_any_element(),
        None => row.into_any_element(),
    }
}

/// Official `Switch` row (`ui.form.switch.*`): 4px padding around a 14/20 label and an optional
/// 14/20 description, with the 44×24 switch (check / cross thumb icon) on the right.
pub(super) fn settings_switch_row(
    id: &'static str,
    label: String,
    description: Option<String>,
    checked: bool,
    disabled: bool,
    theme: &Theme,
    on_change: impl Fn(&mut ClientView, &bool, &mut Window, &mut Context<ClientView>) + 'static,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    div()
        .w_full()
        .min_h(px(form_switch_css::CONTAINER_MIN_HEIGHT))
        .py(px(form_switch_css::CONTAINER_PADDING_TOP))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(form_switch_css::CONTAINER_GAP))
        .flx("ui.form.switch.container")
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(form_switch_css::LABEL_CONTAINER_GAP))
                .flx("ui.form.switch.label-container")
                .child(
                    div()
                        .text_size(px(form_switch_css::LABEL_FONT_SIZE))
                        .line_height(px(form_switch_css::LABEL_LINE_HEIGHT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        // Official `.label.disabled` only sets `cursor: not-allowed`; the label is not faded.
                        .flx("ui.form.switch.label")
                        .child(label.clone()),
                )
                .when_some(description, |d, description| {
                    d.child(
                        div()
                            .w_full()
                            .pr(px(form_switch_css::DESCRIPTION_PADDING_INLINE_END))
                            .text_size(px(form_switch_css::DESCRIPTION_FONT_SIZE))
                            .line_height(px(form_switch_css::DESCRIPTION_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .flx("ui.form.switch.description")
                            .child(description),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .debug_selector(move || id.to_owned())
                .flx("ui.form.switch.switch-root")
                .child(official_switch(id, label, checked, disabled, theme, on_change, cx)),
        )
        .into_any_element()
}

/// The `dataFlx`-derived tags of one official settings row (`<base>.row`, `.text`, `.label`, ...).
#[derive(Clone, Copy)]
pub(super) struct RowFlx {
    pub base: &'static str,
    pub row: &'static str,
    pub text: &'static str,
    pub title_row: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub select_wrap: &'static str,
    pub button: &'static str,
}

macro_rules! row_flx {
    ($base:literal) => {
        $crate::ui::settings::common::RowFlx {
            base: $base,
            row: concat!($base, ".row"),
            text: concat!($base, ".text"),
            title_row: concat!($base, ".title-row"),
            label: concat!($base, ".label"),
            description: concat!($base, ".description"),
            select_wrap: concat!($base, ".select-wrap"),
            button: concat!($base, ".button"),
        }
    };
}
pub(super) use row_flx;

/// Handler run when a combobox option or choice button is picked.
pub(super) type PickAction = std::rc::Rc<dyn Fn(&mut ClientView, &mut Window, &mut Context<ClientView>)>;

/// One entry of a compact combobox menu or a segmented choice group.
pub(super) struct PickOption {
    pub label: String,
    pub selected: bool,
    /// `debug_selector` of the option element (the combobox menu only draws it while open).
    pub selector: Option<String>,
    pub on_pick: PickAction,
}

/// Official `CompactComboboxRow` (`CompactComboboxRow.module.css` + `FormCombobox` compact density): a
/// 44px row with a nowrap label on the left and a 34px combobox sized `clamp(min, chars * 1ch + 4rem, max)`
/// on the right. The option list expands below the row while `open`.
///
/// `flx_base` is the official `dataFlx` (the row, text, label and select-wrap tags hang off it).
pub(super) fn settings_combobox_row(
    id: &'static str,
    flx_base: RowFlx,
    label: String,
    selected_label: String,
    options: Vec<PickOption>,
    open: bool,
    width_range: (f32, f32),
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    const CH: f32 = 8.625;
    let width = (selected_label.chars().count() as f32 * CH + 64.).clamp(width_range.0, width_range.1);
    let hover_bg = theme.hover_bg;
    let trigger = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .cursor_pointer()
        .flx("ui.select.trigger")
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Overlay::Settings(m) = &mut this.overlay {
                m.open_select = if m.open_select == Some(id) { None } else { Some(id) };
            }
            cx.notify();
        }))
        .child(
            div().w_full().flx("ui.form.combobox.control-wrap").child(
                div()
                    .w_full()
                    .min_h(px(form_combobox_css::INPUT_GROUP_COMPACT_MIN_HEIGHT))
                    .pl(px(form_combobox_css::INPUT_GROUP_COMPACT_PADDING_INLINE_START))
                    .rounded(px(form_combobox_css::INPUT_GROUP_BORDER_RADIUS))
                    .border(px(form_combobox_css::INPUT_GROUP_BORDER_WIDTH))
                    .border_color(settings_border(theme))
                    .bg(theme.background_textarea)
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
                            .py(px(form_combobox_css::INPUT_COMPACT_PADDING_TOP))
                            .text_size(px(form_combobox_css::INPUT_COMPACT_FONT_SIZE))
                            .line_height(px(form_combobox_css::INPUT_COMPACT_LINE_HEIGHT))
                            .text_color(theme.foreground)
                            .flx("ui.form.combobox.input")
                            .child(selected_label),
                    )
                    .child(
                        div()
                            .w(px(34.))
                            .h(px(28.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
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
                                            .child(
                                                Icon::new(AppIcon::CaretDown)
                                                    .size(px(16.))
                                                    .text_color(theme.muted_foreground),
                                            ),
                                    ),
                            ),
                    ),
            ),
        );
    let menu = open.then(|| {
        div()
            .w(px(width))
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(settings_border(theme))
            .bg(theme.background_secondary)
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(options.into_iter().enumerate().map(|(ix, option)| {
                let PickOption {
                    label,
                    selected,
                    selector,
                    on_pick,
                } = option;
                let el = div()
                    .id((id, ix))
                    .px_3()
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(theme.foreground)
                    .when(selected, |d| d.bg(theme.accent))
                    .hover(move |s| s.bg(hover_bg))
                    .flx("ui.select.option")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Overlay::Settings(m) = &mut this.overlay {
                            m.open_select = None;
                        }
                        on_pick(this, window, cx);
                        cx.notify();
                    }))
                    .child(label);
                match selector {
                    Some(selector) => el.debug_selector(move || selector.clone()).into_any_element(),
                    None => el.into_any_element(),
                }
            }))
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .min_h(px(form_switch_css::CONTAINER_MIN_HEIGHT))
                .py(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.))
                .flx(flx_base.row)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(4.))
                        .flx(flx_base.text)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .flx(flx_base.title_row)
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .whitespace_nowrap()
                                        .flx(flx_base.label)
                                        .child(label),
                                ),
                        ),
                )
                .child(
                    div()
                        .w(px(width))
                        .flex_none()
                        .flx(flx_base.select_wrap)
                        .child(div().w_full().flx(flx_base.base).child(trigger)),
                ),
        )
        .when_some(menu, |d, menu| {
            d.child(div().w_full().flex().flex_row().justify_end().child(menu))
        })
        .into_any_element()
}

/// Official `SensitiveContentChoiceRow` segmented control: a bordered 36px group of equal-width 28px
/// buttons; the selected one carries the brand-colored indicator.
pub(super) fn settings_choice_group(
    flx_base: RowFlx,
    options: Vec<PickOption>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let count = options.len();
    let hover_fg = theme.foreground;
    div()
        .h(px(36.))
        .w(px(76. * count as f32 + 8.))
        .flex_none()
        .p(px(3.))
        .rounded(px(8.))
        .border_1()
        .border_color(settings_border(theme))
        .bg(theme.background_tertiary)
        .flex()
        .flex_row()
        .flx(flx_base.base)
        .children(options.into_iter().enumerate().map(|(ix, option)| {
            let PickOption {
                label,
                selected,
                selector,
                on_pick,
            } = option;
            let el = div()
                .id((flx_base.base, ix))
                .w(px(76.))
                .h(px(28.))
                .flex_none()
                .rounded(px(6.))
                .px(px(14.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .when(selected, |d| d.bg(theme.brand).text_color(theme.on_fill))
                .when(!selected, |d| {
                    d.text_color(theme.text_secondary).hover(move |s| s.text_color(hover_fg))
                })
                .on_click(cx.listener(move |this, _, window, cx| on_pick(this, window, cx)))
                .flx(flx_base.button)
                .child(label);
            match selector {
                Some(selector) => el.debug_selector(move || selector.clone()).into_any_element(),
                None => el.into_any_element(),
            }
        }))
        .into_any_element()
}

/// Official `SensitiveContentChoiceRow` row: label and description on the left, choice group on the right.
pub(super) fn settings_choice_row(
    flx_base: RowFlx,
    label: String,
    description: String,
    group: AnyElement,
    theme: &Theme,
) -> AnyElement {
    div()
        .w_full()
        .min_h(px(44.))
        .py(px(8.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .flx(flx_base.row)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flx(flx_base.text)
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .flx(flx_base.label)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .text_color(theme.muted_foreground)
                        .flx(flx_base.description)
                        .child(description),
                ),
        )
        .child(group)
        .into_any_element()
}

/// Official `WarningAlert`: transparent block with a 4px warning-colored bar on its left edge, a filled
/// warning icon, a 13px semibold title, the body text and an optional action row.
pub(super) fn settings_warning_alert(
    flx: &'static str,
    title: String,
    body: String,
    actions: Option<AnyElement>,
    theme: &Theme,
) -> AnyElement {
    div()
        .w_full()
        .relative()
        .py(px(6.))
        .pl(px(16.))
        .pr(px(12.))
        .rounded(px(8.))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.))
        .flx(flx)
        .child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .bottom(px(0.))
                .w(px(4.))
                .rounded(px(4.))
                .bg(theme.alert_warning),
        )
        .child(
            div()
                .mt(px(2.))
                .size(px(16.))
                .flex_none()
                .child(Icon::new(AppIcon::WarningFill).with_size(px(16.)).text_color(theme.alert_warning)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.2))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.2))
                        .text_color(theme.foreground)
                        .child(body),
                )
                .when_some(actions, |d, actions| d.child(div().mt(px(4.)).flex().flex_row().gap(px(8.)).child(actions))),
        )
        .into_any_element()
}

/// Official `UserSettings.isPrivacySetupPending()`: the stored privacy setup version is older than
/// the current one (drives the Privacy review alert and the sidebar attention dot).
pub(crate) fn privacy_review_pending(view: &ClientView) -> bool {
    const PRIVACY_SETUP_VERSION: u64 = 1;
    let state = view.backend.state();
    state
        .user_settings
        .raw
        .get("privacy_setup_version")
        .and_then(|v| v.as_u64())
        .is_some_and(|version| version < PRIVACY_SETUP_VERSION)
}

/// Writes one synced-preferences flag (`UserSettings.synced_preferences` accessibility group) through the
/// backend patch path; the settings raw is updated optimistically so the switch follows immediately.
#[inline(never)]
pub(super) fn patch_synced_flag(
    view: &mut ClientView,
    checked: bool,
    make: fn(&serde_json::Value, bool) -> Option<UserSettingsPatch>,
    cx: &mut Context<ClientView>,
) {
    let patch = {
        let state = view.backend.state();
        if state.current_user_id().is_none() {
            return;
        }
        make(&state.user_settings.raw, checked)
    };
    if let Some(patch) = patch {
        view.backend.update_user_settings(patch);
        cx.notify();
    }
}
