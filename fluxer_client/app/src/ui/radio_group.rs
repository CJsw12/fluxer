//! Shared radio option (`RadioGroup.tsx` / `RadioGroup.module.css`): 18x18 indicator with a
//! 7.2px dot, 15px/21px label and optional 14px/19.6px description.

use gpui_kit::{AnyElement, ClickEvent, Context, FontWeight, Window, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::css_generated::radio_group as radio_group_css;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;

/// One option of a radio group. `on_click` is only wired when the option is enabled.
pub(crate) struct RadioOption {
    pub id: &'static str,
    pub title: &'static str,
    pub description: Option<&'static str>,
    pub selected: bool,
    pub disabled: bool,
}

/// Vertical group (`.group`, gap 6) that stacks the options built by [`radio_option`].
pub(crate) fn radio_group(options: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(radio_group_css::GROUP_GAP))
        .flx("ui.radio-group.radio-group.group")
        .children(options)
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
    let indicator = div()
        .mt(px(radio_group_css::RADIO_INDICATOR_MARGIN_TOP))
        .w(px(radio_group_css::RADIO_INDICATOR_WIDTH))
        .h(px(radio_group_css::RADIO_INDICATOR_HEIGHT))
        .flex_none()
        .rounded_full()
        .border_2()
        .border_color(if selected {
            theme.brand
        } else {
            theme.background_modifier_accent
        })
        .when(selected, |d| {
            d.bg(theme.brand).flex().items_center().justify_center().child(
                div()
                    .size(px(7.2))
                    .rounded_full()
                    .bg(theme.on_fill)
                    .flx("ui.radio-group.radio-group.radio-option-item.inner-dot-radio"),
            )
        })
        .flx("ui.radio-group.radio-group.radio-option-item.radio-indicator");
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(l10n::tr(title))
        .aria_selected(selected)
        .w_full()
        .pt(px(radio_group_css::RADIO_GROUP_OPTION_PADDING_TOP))
        .pb(px(radio_group_css::RADIO_GROUP_OPTION_PADDING_BOTTOM))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(radio_group_css::RADIO_GROUP_OPTION_GAP))
        .when(disabled, |d| d.opacity(0.5).cursor_not_allowed())
        .when(!disabled, |d| d.cursor_pointer().on_click(cx.listener(on_click)))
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
