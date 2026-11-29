use super::*;

use crate::css_generated::form_switch as form_switch_css;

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

fn section_heading_with_link(title: String, theme: &Theme, show_link: bool) -> impl IntoElement {
    div()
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
                        .flx("ui.switch-group.switch-group-item.item-label.click")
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
                        .flex()
                        .items_center()
                        .py(px(form_switch_css::CONTAINER_PADDING_TOP))
                        .flx("ui.form.switch.container")
                        .child(
                            div()
                                .flex_none()
                                .debug_selector(move || id.to_owned())
                                .flx("ui.form.switch.switch-root")
                                .child(official_switch(id, label, checked, false, theme, on_change, cx)),
                        ),
                ),
        )
        .into_any_element()
}
