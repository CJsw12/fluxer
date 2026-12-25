//! Shared radio option (`RadioGroup.tsx` / `RadioGroup.module.css`): 18x18 indicator with a
//! 7.2px dot, 15px/21px label and optional 14px/19.6px description.

use fluxer_client_theme::CssStyleExt as _;
use gpui_kit::{AnyElement, ClickEvent, Context, FontWeight, Hsla, Rgba, Window, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::css_generated::radio_group as radio_group_css;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;

/// `color-mix(in srgb, a <weight_a>, b)` without premultiplication; this matches the measured official
/// stroke (rgb(87, 86, 90) over `--background-primary`) for the translucent `--border-color`.
fn mix(a: Hsla, weight_a: f32, b: Hsla) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let weight_b = 1.0 - weight_a;
    Rgba {
        r: a.r * weight_a + b.r * weight_b,
        g: a.g * weight_a + b.g * weight_b,
        b: a.b * weight_a + b.b * weight_b,
        a: a.a * weight_a + b.a * weight_b,
    }
    .into()
}

/// Paints `top` over the opaque `bottom`.
fn over(top: Hsla, bottom: Hsla) -> Hsla {
    let (top, bottom) = (top.to_rgb(), bottom.to_rgb());
    Rgba {
        r: top.r * top.a + bottom.r * (1.0 - top.a),
        g: top.g * top.a + bottom.g * (1.0 - top.a),
        b: top.b * top.a + bottom.b * (1.0 - top.a),
        a: 1.0,
    }
    .into()
}

/// Unselected indicator (`RadioGroup.module.css` `.outerRadioBase`), returned as `(stroke, fill)`.
/// Stroke is `--radio-indicator-border` (`--border-color` 70% + white 30%; light theme:
/// `--text-secondary` 70% + black 30%); fill is `--background-primary` 55% + the stroke 45%.
fn unselected_indicator_colors(theme: &Theme) -> (Hsla, Hsla) {
    let stroke = if theme.background.l > 0.5 {
        mix(theme.text_secondary, 0.7, Rgba { r: 0., g: 0., b: 0., a: 1. }.into())
    } else {
        mix(theme.border, 0.7, Rgba { r: 1., g: 1., b: 1., a: 1. }.into())
    };
    let stroke = over(stroke, theme.background);
    (stroke, mix(theme.background, 0.55, stroke))
}

/// One option of a radio group. `on_click` is only wired when the option is enabled.
pub(crate) struct RadioOption {
    pub id: &'static str,
    pub title: &'static str,
    pub description: Option<&'static str>,
    pub selected: bool,
    pub disabled: bool,
}

/// Vertical group (`.group`, gap 6) that stacks the options built by [`radio_option`].
pub(crate) fn radio_group(options: impl IntoIterator<Item = AnyElement>, theme: &Theme) -> AnyElement {
    div()
        .w_full()
        .css(radio_group_css::apply_group, theme)
        .flx("ui.radio-group.radio-group.group")
        .children(options)
        .into_any_element()
}

/// Shared 18x18 radio indicator (`RadioGroup.module.css`): consistent border/fill when unselected
/// and brand-filled circle with centered 7.2px dot when selected.
pub(crate) fn radio_indicator(selected: bool, theme: &Theme) -> AnyElement {
    let (unselected_stroke, unselected_fill) = unselected_indicator_colors(theme);
    div()
        .css(radio_group_css::apply_radio_indicator, theme)
        .border_2()
        .border_color(if selected { theme.brand } else { unselected_stroke })
        .when(!selected, |d| d.bg(unselected_fill))
        .when(selected, |d| {
            d.bg(theme.brand).flex().items_center().justify_center().child(
                div()
                    .size(px(7.2))
                    .rounded_full()
                    .bg(theme.on_fill)
                    .flx("ui.radio-group.radio-group.radio-option-item.inner-dot-radio"),
            )
        })
        .flx("ui.radio-group.radio-group.radio-option-item.radio-indicator")
        .into_any_element()
}

pub(crate) fn radio_option(
    option: RadioOption,
    theme: &Theme,
    on_click: impl Fn(&mut ClientView, &ClickEvent, &mut Window, &mut Context<ClientView>) + 'static,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let RadioOption {
        id,
        title,
        description,
        selected,
        disabled,
    } = option;
    let hover_bg = theme.hover_bg;
    let indicator = radio_indicator(selected, theme);
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(l10n::tr(title))
        .aria_selected(selected)
        .css(radio_group_css::apply_radio_group_option, theme)
        .px(px(8.))
        .rounded(px(6.))
        .css_when(disabled, radio_group_css::apply_radio_group_option_data_disabled, theme)
        .when(!disabled, |d| d.cursor_pointer().hover(move |s| s.bg(hover_bg)).on_click(cx.listener(on_click)))
        .flx("ui.radio-group.radio-group.radio-option-item.radio-group-option")
        .child(indicator)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(radio_group_css::STACK_GAP))
                .flx("ui.radio-group.radio-group.radio-option-item.stack")
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flx("ui.radio-group.radio-group.radio-option-item.label")
                        .child(
                            div()
                                .text_size(px(radio_group_css::LABEL_TEXT_FONT_SIZE))
                                .line_height(px(21.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .flx("ui.radio-group.radio-group.radio-option-item.label-text")
                                .child(l10n::tr(title)),
                        ),
                )
                .when_some(description, |d, text| {
                    d.child(
                        div()
                            .text_size(px(radio_group_css::DESCRIPTION_FONT_SIZE))
                            .line_height(px(19.6))
                            .text_color(theme.text_secondary)
                            .flx("ui.radio-group.radio-group.radio-option-item.description")
                            .child(l10n::tr(text)),
                    )
                }),
        )
        .into_any_element()
}
