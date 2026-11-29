use super::*;

use crate::css_generated::form_switch as form_switch_css;
use crate::ui::radio_group::{RadioOption, radio_group, radio_option};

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

fn windows_switch_row(
    id: &'static str,
    selector: &'static str,
    label: &'static str,
    description: Option<&'static str>,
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
        .w_full()
        .min_h(px(form_switch_css::CONTAINER_MIN_HEIGHT))
        .pt(px(form_switch_css::CONTAINER_PADDING_TOP))
        .pb(px(form_switch_css::CONTAINER_PADDING_BOTTOM))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(form_switch_css::CONTAINER_GAP))
        .debug_selector(move || selector.to_owned())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(form_switch_css::LABEL_CONTAINER_GAP))
                .child(
                    div()
                        .text_size(px(form_switch_css::LABEL_FONT_SIZE))
                        .line_height(px(form_switch_css::LABEL_LINE_HEIGHT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(l10n::tr(label)),
                )
                .when_some(description, |d, text| {
                    d.child(
                        div()
                            .pr(px(form_switch_css::DESCRIPTION_PADDING_INLINE_END))
                            .text_size(px(form_switch_css::DESCRIPTION_FONT_SIZE))
                            .line_height(px(form_switch_css::DESCRIPTION_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr(text)),
                    )
                }),
        )
        .child(
            div()
                .relative()
                .flex_none()
                .child(
                    Switch::new(id)
                        .large()
                        .accessibility_label(l10n::tr(label))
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
                ),
        )
        .into_any_element()
}

pub(super) fn render_windows_app_tab(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let autostart = view.prefs.data.autostart;
    let close_to_tray = view.prefs.data.close_to_tray;
    let rows = [
        windows_switch_row(
            "settings-autostart",
            "settings-windows-autostart",
            "Launch Fluxer at login",
            None,
            autostart,
            false,
            theme,
            |this, checked, window, cx| {
                this.apply_settings_effect(SettingsEffect::AutostartChanged(*checked), window, cx)
            },
            cx,
        ),
        // TODO(backlog): Persist and apply the remaining desktop settings.
        windows_switch_row(
            "settings-start-minimized",
            "settings-windows-start-minimized",
            "Start minimized",
            Some("When launched at login, start in the system tray instead of opening the window"),
            false,
            !autostart,
            theme,
            |_, _, _, _| {},
            cx,
        ),
        windows_switch_row(
            "settings-remember-window",
            "settings-windows-remember-window",
            "Remember window size and position",
            None,
            true,
            false,
            theme,
            |_, _, _, _| {},
            cx,
        ),
        windows_switch_row(
            "settings-show-tray",
            "settings-windows-show-tray",
            "Show system tray icon",
            None,
            true,
            false,
            theme,
            |_, _, _, _| {},
            cx,
        ),
        windows_switch_row(
            "settings-colored-tray",
            "settings-windows-colored-tray",
            "Use colored tray icon",
            Some(
                "Show the full-color Fluxer desktop icon instead of a monochrome one that matches your taskbar.",
            ),
            false,
            false,
            theme,
            |_, _, _, _| {},
            cx,
        ),
        windows_switch_row(
            "settings-dark-badge",
            "settings-windows-dark-badge",
            "Use dark taskbar badge",
            Some("Draw the unread badge on the Fluxer taskbar button in dark gray instead of red."),
            false,
            false,
            theme,
            |_, _, _, _| {},
            cx,
        ),
        windows_switch_row(
            "settings-minimize-to-tray",
            "settings-windows-minimize-to-tray",
            "Minimize to tray",
            None,
            false,
            false,
            theme,
            |_, _, _, _| {},
            cx,
        ),
        windows_switch_row(
            "settings-close-to-tray",
            "settings-windows-close-to-tray",
            "Close to tray",
            None,
            close_to_tray,
            false,
            theme,
            |this, checked, window, cx| {
                this.apply_settings_effect(SettingsEffect::CloseToTrayChanged(*checked), window, cx)
            },
            cx,
        ),
    ];

    // TODO(backlog): Persist the tray icon color and the colored tray icon; the selection is display-only.
    let colored_tray = false;
    let tray_icon_color = radio_group([
        radio_option(
            RadioOption {
                id: "settings-tray-color-auto",
                title: "Match the taskbar",
                description: Some("Pick white or black from the color of your taskbar or panel."),
                selected: true,
                disabled: colored_tray,
            },
            theme,
            |_, _, _, _| {},
            cx,
        ),
        radio_option(
            RadioOption {
                id: "settings-tray-color-white",
                title: "White",
                description: None,
                selected: false,
                disabled: colored_tray,
            },
            theme,
            |_, _, _, _| {},
            cx,
        ),
        radio_option(
            RadioOption {
                id: "settings-tray-color-black",
                title: "Black",
                description: None,
                selected: false,
                disabled: colored_tray,
            },
            theme,
            |_, _, _, _| {},
            cx,
        ),
    ]);
    let tray_icon_notice = colored_tray.then_some("Turn off the colored tray icon to choose a color here.");

    div()
        .debug_selector(|| "settings-windows-app-tab".to_owned())
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(windows_section("Desktop window", None, rows, false, theme))
        .child(windows_section(
            "Tray icon color",
            tray_icon_notice,
            [tray_icon_color],
            true,
            theme,
        ))
        .into_any_element()
}

fn windows_section<E: IntoElement>(
    title: &str,
    description: Option<&str>,
    rows: impl IntoIterator<Item = E>,
    separated: bool,
    theme: &Theme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .pb(px(24.))
        .when(separated, |section| {
            section
                .pt(px(24.))
                .border_t_1()
                .border_color(settings_border(theme))
        })
        .flx("app.settings-section.section")
        .child(
            div().flx("app.settings-section.section-header").child(
                div().flx("app.settings-section.section-header-text").child(
                    div()
                        .flex()
                        .flx("app.settings-section.section-title-row")
                        .child(
                            div()
                                .text_size(px(18.))
                                .line_height(px(23.4))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .flx("app.settings-section.section-title")
                                .child(l10n::tr(title)),
                        ),
                )
                .when_some(description, |header, text| {
                    header.child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.9))
                            .text_color(theme.text_secondary)
                            .flx("app.settings-section.section-description")
                            .child(l10n::tr(text)),
                    )
                }),
            ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(20.))
                .flx("app.settings-section.section-content")
                .children(rows),
        )
}
