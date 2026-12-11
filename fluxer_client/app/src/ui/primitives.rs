//! Shared UI primitives backed by generated upstream CSS-module style functions
//! (`fluxer_client_theme::css_generated`).
//!
//! Pilot scope: `FormSwitch` row layout and `Button` shell. Expand incrementally
//! to additional primitives (`Checkbox`, `RadioGroup`, `Slider`, `Modal`, `Tooltip`,
//! `ContextMenu`) as screens are touched.

use crate::parity_probe::FlxExt as _;
use fluxer_client_theme::css_generated::{
    button as button_css, checkbox as checkbox_css, context_menu as context_menu_css,
    form_combobox as form_combobox_css, form_switch as form_switch_css, menu_item as menu_item_css, modal as modal_css,
    slider as slider_css, tooltip as tooltip_css, tabs as tabs_css,
    live_badge as live_badge_css, mention_badge as mention_badge_css,
};
use fluxer_client_theme::{CssStyleExt as _, Theme};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, Div, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Stateful, Styled as _, div};

/// Tab strip and item styles from Tabs.module.css at the default scale.
#[allow(dead_code)]
pub fn tabs_container(theme: &Theme) -> Div {
    div().css(tabs_css::apply_container, theme)
        .border_b(theme.rem(0.0625)).border_color(theme.background_modifier_accent)
}

#[allow(dead_code)]
pub fn tab(label: impl Into<SharedString>, selected: bool, theme: &Theme) -> Div {
    div().css(tabs_css::apply_tab, theme)
        .px(theme.rem(1.0)).py(theme.rem(0.5)).text_size(theme.rem(0.875))
        .border_b(theme.rem(0.125))
        .border_color(if selected { theme.brand } else { gpui_kit::transparent_black() })
        .css_when(selected, tabs_css::apply_tab_selected, theme)
        .child(label.into())
}

#[allow(dead_code)]
pub fn live_badge(theme: &Theme, voice_tile: bool) -> Div {
    div().css(live_badge_css::apply_live_badge, theme)
        .css_when(voice_tile, live_badge_css::apply_live_badge_on_voice_tile, theme)
        .child("LIVE")
}

#[allow(dead_code)]
pub fn mention_badge(label: impl Into<SharedString>, medium: bool, theme: &Theme) -> Div {
    div().css(mention_badge_css::apply_badge, theme)
        .css_when(medium, mention_badge_css::apply_badge_medium, theme)
        .css_when(!medium, mention_badge_css::apply_badge_small, theme)
        .child(label.into())
}

/// Fullscreen modal root, with dimensions supplied by the caller.
pub fn modal_shell(theme: &Theme) -> Div {
    div().css(modal_css::apply_root, theme).css(modal_css::apply_root_fullscreen, theme)
}

/// Tooltip shell and content styles from the upstream CSS module.
pub fn tooltip_shell(theme: &Theme) -> Div {
    div().css(tooltip_css::apply_tooltip, theme)
}

pub fn tooltip_content(theme: &Theme, large: bool) -> Div {
    div().css(tooltip_css::apply_tooltip_content, theme)
        .css_when(large, tooltip_css::apply_tooltip_content_large, theme)
}

/// Slider track and mark styles shared by settings controls.
pub fn slider_track(theme: &Theme) -> Div {
    div().css(slider_css::apply_track, theme)
}

pub fn slider_mark(theme: &Theme) -> Div {
    div().css(slider_css::apply_mark, theme)
}

pub fn slider_mark_value(theme: &Theme) -> Div {
    div().css(slider_css::apply_mark_value, theme)
}

pub fn slider_mark_dash(theme: &Theme) -> Div {
    div().css(slider_css::apply_mark_dash, theme)
}

/// Compact FormCombobox elements styled from the upstream CSS module.
pub fn form_combobox_group(theme: &Theme) -> Div {
    div().css(form_combobox_css::apply_input_group, theme)
        .css(form_combobox_css::apply_input_group_compact, theme)
}

pub fn form_combobox_input(theme: &Theme) -> Div {
    div().css(form_combobox_css::apply_input, theme)
        .css(form_combobox_css::apply_input_compact, theme)
}

pub fn form_combobox_actions(theme: &Theme) -> Div {
    div().css(form_combobox_css::apply_action_buttons, theme)
}

pub fn form_combobox_trigger(theme: &Theme) -> Div {
    div().css(form_combobox_css::apply_trigger_button, theme)
}

pub fn form_combobox_popup(theme: &Theme) -> Div {
    div().css(form_combobox_css::apply_popup, theme)
        .css(form_combobox_css::apply_popup_compact, theme)
        .css(form_combobox_css::apply_list, theme)
}

pub fn form_combobox_item(theme: &Theme, selected: bool) -> Div {
    div().css(form_combobox_css::apply_item, theme)
        .css_when(selected, form_combobox_css::apply_item_selected, theme)
}

/// Visual tone matching `Button.module.css` variant classes.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FluxerButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

/// Size tier matching `Button.module.css` size modifier classes.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FluxerButtonSize {
    Default,
    Small,
    Compact,
    SuperCompact,
}

/// Builds a GPUI button container styled strictly from `Button.module.css` via `css_generated`.
///
/// Callers attach `.on_click(...)`, `.flx(...)`, icons, or custom hover polish as needed.
#[allow(dead_code)]
pub fn button_shell(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: FluxerButtonVariant,
    size: FluxerButtonSize,
    disabled: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .css(button_css::apply_button, theme)
        .css_when(size == FluxerButtonSize::Small, button_css::apply_button_small, theme)
        .css_when(size == FluxerButtonSize::Compact, button_css::apply_button_compact, theme)
        .css_when(
            size == FluxerButtonSize::SuperCompact,
            button_css::apply_button_super_compact,
            theme,
        )
        .css_when(disabled, button_css::apply_button_disabled, theme);

    let styled = match variant {
        FluxerButtonVariant::Primary => base.css(button_css::apply_button_primary, theme).text_color(theme.on_fill),
        FluxerButtonVariant::Secondary => base
            .css(button_css::apply_button_secondary, theme)
            .bg(theme.background_secondary_alt)
            .border_color(theme.background_modifier_accent)
            .text_color(theme.foreground),
        FluxerButtonVariant::Ghost => base.css(button_css::apply_button_ghost, theme).text_color(theme.foreground),
        FluxerButtonVariant::Danger => base
            .bg(theme.danger)
            .border_color(theme.danger)
            .text_color(theme.on_fill),
    };

    styled.child(label.into())
}

/// Official `FormSwitch` row layout (`FormSwitch.module.css`):
/// `.container` + `.labelContainer` (`.label` + optional `.description`) + right-hand control.
pub fn form_switch_row(
    debug_selector: &'static str,
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    disabled: bool,
    control: AnyElement,
    theme: &Theme,
) -> AnyElement {
    let mut label_col = div()
        .css(form_switch_css::apply_label_container, theme)
        .min_w_0()
        .flx("ui.form.switch.label-container")
        .child(
            div()
                .css(form_switch_css::apply_label, theme)
                .flx("ui.form.switch.label")
                .css_when(disabled, form_switch_css::apply_label_disabled, theme)
                .child(label.into()),
        );
    if let Some(desc) = description {
        label_col = label_col.child(
            div()
                .css(form_switch_css::apply_description, theme)
                .flx("ui.form.switch.description")
                .child(desc),
        );
    }

    div()
        .w_full()
        .css(form_switch_css::apply_container, theme)
        .flx("ui.form.switch.container")
        .debug_selector(move || debug_selector.to_owned())
        .child(label_col)
        .child(control)
        .into_any_element()
}

/// Official `FormSwitch` thumb circle (`FormSwitch.module.css` `.switchThumb`),
/// positioned over the track according to `checked`.
pub fn form_switch_thumb(
    checked: bool,
    bg_override: Option<gpui_kit::Hsla>,
    theme: &Theme,
    child: impl IntoElement,
) -> Div {
    let mut thumb = div()
        .css(form_switch_css::apply_switch_thumb, theme)
        .css_when(checked, form_switch_css::apply_switch_thumb_data_state_checked, theme)
        .absolute()
        .left(if checked { theme.rem(1.375) } else { theme.rem(0.125) })
        .top(theme.rem(0.125));
    if let Some(bg) = bg_override {
        thumb = thumb.bg(bg);
    }
    thumb.child(child)
}

/// Checkbox box with source-driven sizing and checked state. Callers supply the check icon.
#[allow(dead_code)]
pub fn checkbox_box(checked: bool, disabled: bool, theme: &Theme, icon: impl IntoElement) -> Div {
    div()
        .css(checkbox_css::apply_checkbox, theme)
        .css(checkbox_css::apply_box, theme)
        .css_when(checked, checkbox_css::apply_checked, theme)
        .css_when(disabled, checkbox_css::apply_disabled, theme)
        .border_color(if checked { theme.brand } else { theme.border })
        .when(checked, |d| d.child(div().css(checkbox_css::apply_checkbox_indicator, theme).css(checkbox_css::apply_check_icon, theme).child(icon)))
}

/// Checkbox and label layout; callers attach interaction to the returned element.
#[allow(dead_code)]
pub fn checkbox_row(label: impl Into<SharedString>, control: impl IntoElement, theme: &Theme) -> Div {
    div().css(checkbox_css::apply_checkbox_wrapper, theme).child(control).child(
        div().css(checkbox_css::apply_label, theme).child(div().css(checkbox_css::apply_label_text, theme).child(label.into())),
    )
}

/// Context menu surface container (`ContextMenu.module.css` `.contextMenu`).
#[allow(dead_code)]
pub fn context_menu_shell(theme: &Theme) -> Div {
    div().css(context_menu_css::apply_context_menu, theme)
}

/// Submenu popover surface container (`ContextMenu.module.css` `.submenuPopover`).
#[allow(dead_code)]
pub fn context_menu_submenu_shell(theme: &Theme) -> Div {
    div().css(context_menu_css::apply_submenu_popover, theme)
}

/// Context menu item group (`ContextMenu.module.css` `.group`).
#[allow(dead_code)]
pub fn context_menu_group(theme: &Theme) -> Div {
    div().css(context_menu_css::apply_group, theme)
}

/// Context menu group header (`ContextMenu.module.css` `.groupLabel`).
#[allow(dead_code)]
pub fn context_menu_group_label(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div().css(context_menu_css::apply_group_label, theme).child(label.into())
}

/// Horizontal divider between context menu groups (`ContextMenu.module.css` `.separator`).
#[allow(dead_code)]
pub fn context_menu_separator(theme: &Theme) -> Div {
    div().css(context_menu_css::apply_separator, theme)
}

/// Interactive context menu row (`ContextMenu.module.css` `.item`).
///
/// Callers attach `.on_click(...)`, `.flx(...)`, labels, and trailing icons or carets.
#[allow(dead_code)]
pub fn context_menu_item_shell(
    id: impl Into<ElementId>,
    danger: bool,
    disabled: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let hover_bg = theme.hover_bg;
    div()
        .id(id)
        .css(context_menu_css::apply_item, theme)
        .flex()
        .flex_row()
        .justify_between()
        .css_when(disabled, context_menu_css::apply_item_disabled, theme)
        .when(danger, |d| d.text_color(theme.danger))
        .when(!disabled, |d| d.hover(move |s| s.bg(hover_bg)))
}

/// Context menu item label column with optional secondary subtext (`MenuItem.module.css` `.subtext`).
#[allow(dead_code)]
pub fn context_menu_item_label(
    label: impl Into<SharedString>,
    subtext: Option<SharedString>,
    theme: &Theme,
) -> Div {
    div()
        .css(context_menu_css::apply_item_label_container, theme)
        .flex_1()
        .child(div().css(context_menu_css::apply_item_label_text, theme).child(label.into()))
        .when_some(subtext, |d, sub| {
            d.child(div().css(menu_item_css::apply_subtext, theme).child(sub))
        })
}

/// Trailing icon slot for a context menu item (`ContextMenu.module.css` `.itemIcon`).
#[allow(dead_code)]
pub fn context_menu_item_icon(theme: &Theme, icon: impl IntoElement) -> Div {
    div().css(context_menu_css::apply_item_icon, theme).child(icon)
}

/// Slider menu item container with header and value (`MenuItem.module.css` `.sliderItem`).
#[allow(dead_code)]
pub fn menu_slider_item(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    disabled: bool,
    control: impl IntoElement,
    theme: &Theme,
) -> Div {
    div()
        .css(menu_item_css::apply_slider_item, theme)
        .css_when(disabled, menu_item_css::apply_slider_item_disabled, theme)
        .child(
            div()
                .css(menu_item_css::apply_slider_header, theme)
                .child(div().css(menu_item_css::apply_slider_label, theme).child(label.into()))
                .child(div().css(menu_item_css::apply_slider_value, theme).child(value.into())),
        )
        .child(control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxer_client_theme::ThemeKind;

    #[test]
    fn tabs_and_badges_build_for_all_themes() {
        for kind in [ThemeKind::Dark, ThemeKind::Light, ThemeKind::Darker, ThemeKind::Black] {
            let theme = Theme::from_kind(kind);
            for state in [false, true] {
                let _tabs = tabs_container(&theme).child(tab("Tab", state, &theme));
                let _live = live_badge(&theme, state);
                let _mention = mention_badge("3", state, &theme);
            }
        }
    }

    #[test]
    fn button_and_switch_primitives_build_for_all_themes() {
        for kind in [ThemeKind::Dark, ThemeKind::Light, ThemeKind::Darker, ThemeKind::Black] {
            let theme = Theme::from_kind(kind);
            let _btn = button_shell(
                "test-btn",
                "Save",
                FluxerButtonVariant::Primary,
                FluxerButtonSize::Compact,
                false,
                &theme,
            );
            let _row = form_switch_row(
                "test-switch",
                "Enable option",
                Some(SharedString::from("Helper text")),
                false,
                div().into_any_element(),
                &theme,
            );
            let _thumb = form_switch_thumb(true, None, &theme, div());
            for checked in [false, true] {
                for disabled in [false, true] {
                    let _checkbox = checkbox_row("Option", checkbox_box(checked, disabled, &theme, div()), &theme);
                }
            }
        }
    }

    #[test]
    fn context_menu_and_menu_item_primitives_build_for_all_themes() {
        for kind in [ThemeKind::Dark, ThemeKind::Light, ThemeKind::Darker, ThemeKind::Black] {
            let theme = Theme::from_kind(kind);
            let mut group = context_menu_group(&theme)
                .child(context_menu_group_label("Actions", &theme));
            for danger in [false, true] {
                for disabled in [false, true] {
                    let subtext = if danger { Some(SharedString::from("Cannot be undone")) } else { None };
                    let item = context_menu_item_shell(
                        SharedString::from(format!("menu-item-{danger}-{disabled}")),
                        danger,
                        disabled,
                        &theme,
                    )
                    .child(context_menu_item_label("Action", subtext, &theme))
                    .child(context_menu_item_icon(&theme, div()));
                    group = group.child(item);
                }
            }
            let _menu = context_menu_shell(&theme)
                .child(group)
                .child(context_menu_separator(&theme))
                .child(menu_slider_item("User Volume", "100%", false, div(), &theme))
                .child(menu_slider_item("Muted Volume", "0%", true, div(), &theme));
            let _submenu = context_menu_submenu_shell(&theme);
        }
    }
}
