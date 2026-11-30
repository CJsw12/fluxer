use super::*;

use crate::css_generated::form_switch as form_switch_css;
use crate::tray::TrayTone;
use crate::ui::radio_group::{RadioOption, radio_group, radio_option};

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
        .child(div().flx(id).child(official_switch(id, l10n::tr(label), checked, disabled, theme, on_change, cx)))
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
        windows_switch_row(
            "settings-start-minimized",
            "settings-windows-start-minimized",
            "Start minimized",
            Some("When launched at login, start in the system tray instead of opening the window"),
            view.prefs.data.start_minimized,
            !autostart,
            theme,
            |this, checked, _, cx| {
                this.prefs.set_start_minimized(*checked);
                cx.notify();
            },
            cx,
        ),
        windows_switch_row(
            "settings-remember-window",
            "settings-windows-remember-window",
            "Remember window size and position",
            None,
            view.prefs.data.remember_window_state,
            false,
            theme,
            |this, checked, window, cx| {
                this.prefs.data.remember_window_state = *checked;
                if *checked && let Some(bounds) = crate::window_state::capture(window, cx) {
                    this.prefs.data.window_state = Some(bounds);
                }
                this.prefs.persist();
                cx.notify();
            },
            cx,
        ),
        windows_switch_row(
            "settings-show-tray",
            "settings-windows-show-tray",
            "Show system tray icon",
            None,
            view.prefs.data.show_tray_icon,
            false,
            theme,
            |this, checked, _, cx| {
                this.prefs.data.show_tray_icon = *checked;
                this.prefs.persist();
                crate::tray::apply(&this.prefs.data, cx);
                cx.notify();
            },
            cx,
        ),
        windows_switch_row(
            "settings-colored-tray",
            "settings-windows-colored-tray",
            "Use colored tray icon",
            Some(
                "Show the full-color Fluxer desktop icon instead of a monochrome one that matches your taskbar.",
            ),
            view.prefs.data.colored_tray_icon,
            false,
            theme,
            |this, checked, _, cx| {
                this.prefs.data.colored_tray_icon = *checked;
                this.prefs.persist();
                crate::tray::apply(&this.prefs.data, cx);
                cx.notify();
            },
            cx,
        ),
        windows_switch_row(
            "settings-dark-badge",
            "settings-windows-dark-badge",
            "Use dark taskbar badge",
            Some("Draw the unread badge on the Fluxer taskbar button in dark gray instead of red."),
            view.prefs.data.dark_taskbar_badge,
            false,
            theme,
            |this, checked, _, cx| {
                this.prefs.data.dark_taskbar_badge = *checked;
                this.prefs.persist();
                this.sync_app_badge(cx);
                cx.notify();
            },
            cx,
        ),
        windows_switch_row(
            "settings-minimize-to-tray",
            "settings-windows-minimize-to-tray",
            "Minimize to tray",
            None,
            view.prefs.data.minimize_to_tray,
            false,
            theme,
            |this, checked, _, cx| {
                this.prefs.set_minimize_to_tray(*checked);
                crate::tray::set_minimize_to_tray(*checked);
                cx.notify();
            },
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

    let colored_tray = view.prefs.data.colored_tray_icon;
    let tray_icon_color = radio_group([
        (TrayTone::Auto, "settings-tray-color-auto", "Match the taskbar", Some("Pick white or black from the color of your taskbar or panel.")),
        (TrayTone::White, "settings-tray-color-white", "White", None),
        (TrayTone::Black, "settings-tray-color-black", "Black", None),
    ].map(|(tone, id, title, description)| {
        radio_option(
            RadioOption {
                id,
                title,
                description,
                selected: view.prefs.data.tray_icon_tone == tone,
                disabled: colored_tray,
            },
            theme,
            move |this, _, _, cx| {
                this.prefs.data.tray_icon_tone = tone;
                this.prefs.persist();
                crate::tray::apply(&this.prefs.data, cx);
                cx.notify();
            },
            cx,
        )
    }));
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
