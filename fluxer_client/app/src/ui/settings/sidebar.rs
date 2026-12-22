use fluxer_client_theme::CssStyleExt as _;

use crate::css_generated::{
    desktop_settings_view as dsv_css, settings_modal_layout as layout_css, settings_search as search_css,
    user_settings_modal as user_settings_css,
};

use super::*;

pub(super) fn render_tab_body(
    tab: SettingsTab,
    view: &ClientView,
    modal: &SettingsModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    set_section_anchors(tab, &modal.section_anchors);
    match tab {
        SettingsTab::Profile => render_profile_tab(view, modal, theme, cx),
        SettingsTab::Account => render_account_tab(view, modal, theme, cx),
        SettingsTab::Devices => devices::render_devices(&modal.devices, theme, cx),
        SettingsTab::PrivacySafety => render_privacy_tab(view, modal, theme, cx),
        SettingsTab::Connections => render_connections_tab(modal, theme, cx),
        SettingsTab::Appearance => render_appearance_tab(view, theme, cx),
        SettingsTab::Themes => render_themes_tab(view, theme, cx),
        SettingsTab::Notifications => render_notifications_tab(view, theme, cx),
        SettingsTab::MessagesMedia => render_messages_media_tab(view, theme, cx),
        SettingsTab::VoiceVideo => render_voice_tab(view, modal.active_section, theme, cx),
        SettingsTab::Accessibility => render_accessibility_tab(view, theme, cx),
        SettingsTab::Language => render_language_tab(view, modal, theme, cx),
        SettingsTab::Keybinds => render_keybinds_tab(view, modal, theme, cx),
        SettingsTab::WindowsApp => render_windows_app_tab(view, theme, cx),
        SettingsTab::Advanced => render_advanced_tab(view, modal, theme, cx),
        SettingsTab::Applications => render_applications_tab(modal, theme, cx),
    }
}

pub(super) fn render_sidebar_tab(
    tab: SettingsTab,
    selected: bool,
    active_section: Option<&'static str>,
    show_sections: bool,
    collapsed: bool,
    attention: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Vec<AnyElement> {
    let sel_id = tab.debug_selector();
    let sections = tab.sections();
    let active_text = theme.foreground;
    let secondary_text = theme.text_secondary;
    let sub_idle_text = theme.text_tertiary;
    let hover_bg = theme.hover_bg;
    let has_sections = sections.len() > 1;
    let has_tree = selected && show_sections && has_sections && !collapsed;

    let item_btn = div()
        .id(sel_id)
        .group(sel_id)
        .debug_selector(move || sel_id.to_owned())
        .css(layout_css::apply_sidebar_item, theme)
        .flex_row()
        .when(selected, |d| d.css(layout_css::apply_sidebar_item_selected, theme))
        .when(!selected, |d| {
            d.hover(move |s| s.bg(hover_bg).text_color(active_text))
        })
        .flx("app.settings-modal-layout.settings-modal-sidebar-item.button")
        .on_click(cx.listener(move |this, _, _, cx| {
            this.click_settings_tab(tab, cx);
        }))
        .child(
            div()
                .css(layout_css::apply_sidebar_item_icon, theme)
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |d| d.text_color(active_text))
                .when(!selected, |d| d.group_hover(sel_id, move |s| s.text_color(active_text)))
                .flx("app.settings-modal-layout.settings-modal-sidebar-item.sidebar-item-icon")
                .child(Icon::new(tab.icon()).with_size(theme.rem(1.25))),
        )
        .child(
            div()
                .css(layout_css::apply_sidebar_item_label, theme)
                .css(dsv_css::apply_tab_label, theme)
                .flx("app.settings-modal-layout.settings-modal-sidebar-item.sidebar-item-label")
                .child(div().min_w_0().truncate().child(tab.label())),
        )
        .when(has_sections, |d| {
            d.child(
                div()
                    .css(layout_css::apply_sidebar_item_trailing, theme)
                    .flx("app.settings-modal-layout.settings-modal-sidebar-item.sidebar-item-trailing")
                    .when(attention, |d| {
                        // `NotificationDot` (`--status-danger`), hidden while the item is selected, expanded or hovered.
                        d.child(
                            div()
                                .css(layout_css::apply_sidebar_item_attention_dot, theme)
                                .size(theme.rem(0.5))
                                .rounded_full()
                                .bg(theme.danger)
                                .when(selected || has_tree, |d| d.opacity(0.))
                                .when(!selected && !has_tree, |d| d.group_hover(sel_id, |s| s.opacity(0.)))
                                .flx("app.settings-modal-layout.settings-modal-sidebar-item.attention-dot"),
                        )
                    })
                    .child(
                        div()
                            .css(layout_css::apply_sidebar_item_chevron, theme)
                            .size(theme.rem(1.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected || has_tree, |d| d.opacity(1.))
                            .when(selected, |d| d.text_color(active_text))
                            .when(!selected && !has_tree, |d| {
                                d.group_hover(sel_id, |s| s.opacity(1.))
                            })
                            .flx("app.settings-modal-layout.settings-modal-sidebar-item.sidebar-item-chevron")
                            .child(
                                Icon::new(if has_tree {
                                    AppIcon::CaretDown
                                } else {
                                    AppIcon::CaretRight
                                })
                                .with_size(theme.rem(1.0))
                                .text_color(if selected { active_text } else { sub_idle_text }),
                            ),
                    ),
            )
        });

    let mut out = vec![item_btn.into_any_element()];

    if show_sections && has_sections && tab != SettingsTab::Profile {
        // Collapsed tabs keep their rows inside zero-height wrappers like the
        // official sidebar; only the selected tab's list is visible.
        let mut sub_list = div()
            .css(layout_css::apply_sidebar_sub_items, theme)
            .when(has_tree, |d| {
                d.opacity(1.0).border_l_1().border_color(settings_border(theme))
            })
            .when(!has_tree, |d| d.h(px(0.)))
            .flx("app.settings-modal-layout.settings-modal-sidebar-sub-items.sidebar-sub-items");
        for &(sec_id, sec_label) in sections.iter() {
            let is_active_sec = active_section == Some(sec_id);
            let sub_sel = format!("settings-subitem-{sec_id}");
            let sub_id = SharedString::from(format!("settings-subitem-{}-{sec_id}", tab.debug_selector()));
            let label_el = div()
                .css(layout_css::apply_sidebar_sub_item_label, theme)
                .flx("app.settings-modal-layout.settings-modal-sidebar-sub-item.sidebar-sub-item-label")
                .child(l10n::tr(sec_label));
            // Tagged before `.id(..)` so the probe can scope the row's children.
            let row = div()
                .debug_selector(move || sub_sel.clone())
                .css(layout_css::apply_sidebar_sub_item, theme)
                .flex_none()
                .when(is_active_sec, |d| {
                    d.css(layout_css::apply_sidebar_sub_item_active, theme)
                })
                .when(!is_active_sec, |d| {
                    d.hover(move |s| s.bg(hover_bg).text_color(secondary_text))
                })
                .flx("app.settings-modal-layout.settings-modal-sidebar-sub-item.sidebar-sub-item.click.button")
                .id(sub_id)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_settings_section(tab, sec_id, window, cx);
                }))
                .child(label_el);
            sub_list = sub_list.child(row);
        }
        let mut wrap = div()
            .w_full()
            .css(layout_css::apply_sidebar_sub_items_wrap, theme)
            .when(has_tree, |d| {
                d.css(layout_css::apply_sidebar_sub_items_wrap_data_expanded_true, theme)
            })
            .when(!has_tree, |d| d.h(px(0.)).overflow_hidden())
            .relative()
            .flx("app.settings-modal-layout.settings-modal-sidebar-sub-items.sidebar-sub-items-wrap")
            .child(sub_list);
        if has_tree {
            if let Some(index) = sections
                .iter()
                .position(|(id, _)| Some(*id) == active_section)
            {
                wrap = wrap.child(
                    div()
                        .absolute()
                        .left(theme.rem(1.3125))
                        .top(theme.rem(index as f32 * 2.0))
                        .w(theme.rem(0.0625))
                        .h(theme.rem(1.875))
                        .rounded_full()
                        .bg(theme.foreground),
                );
            }
        }
        out.push(wrap.into_any_element());
    }

    out
}

fn render_sidebar_category(
    title: String,
    tabs: &[SettingsTab],
    view: &ClientView,
    modal: &SettingsModal,
    show_sections: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    div()
        .w_full()
        .css(layout_css::apply_sidebar_category, theme)
        .flx("app.settings-modal-layout.settings-modal-sidebar-category.sidebar-category")
        .child(
            div()
                .w_full()
                .css(layout_css::apply_sidebar_category_title, theme)
                .flx("app.settings-modal-layout.settings-modal-sidebar-category-title.sidebar-category-title")
                .child(title),
        )
        .children(tabs.iter().flat_map(|&tab| {
            render_sidebar_tab(
                tab,
                modal.active_tab == tab,
                modal.active_section,
                show_sections,
                modal.active_tab == tab && modal.tree_collapsed,
                tab == SettingsTab::PrivacySafety && privacy_review_pending(view),
                theme,
                cx,
            )
        }))
        .into_any_element()
}

pub(super) fn render_sidebar(
    view: &ClientView,
    modal: &SettingsModal,
    query_lower: &str,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let sidebar_bg = theme.form_surface_background;
    let hover_bg = theme.hover_bg;
    let foreground = theme.foreground;
    let danger_hover = theme.danger.opacity(0.10);
    let has_query = !query_lower.is_empty();
    let (avatar_el, user_name) = match &view.user {
        Some(user) => (
            div()
                .debug_selector(|| "settings-profile-avatar".to_owned())
                .child(render_avatar(
                    AvatarSpec {
                        user_id: user.id,
                        avatar_url: user.avatar_url.clone(),
                        display_name: user.name.clone(),
                        size: 40.,
                        status: Some(view.own_status),
                        status_border_bg: Some(sidebar_bg),
                    },
                    theme,
                ))
                .into_any_element(),
            user.name.clone(),
        ),
        None => (
            div()
                .size(theme.rem(2.5))
                .rounded_full()
                .bg(theme.muted)
                .into_any_element(),
            SharedString::new_static("…"),
        ),
    };

    let account_tabs: Vec<SettingsTab> = SettingsTab::ACCOUNT_TABS
        .iter()
        .copied()
        .filter(|t| t.matches_query(query_lower))
        .collect();
    let app_tabs: Vec<SettingsTab> = SettingsTab::APP_TABS
        .iter()
        .copied()
        .filter(|t| t.matches_query(query_lower))
        .collect();
    let developer_tabs: Vec<SettingsTab> = SettingsTab::DEVELOPER_TABS
        .iter()
        .copied()
        .filter(|t| t.matches_query(query_lower))
        .collect();
    let show_sections = !has_query;
    let profile_selected = modal.active_tab == SettingsTab::Profile;

    let footer = if modal.confirm_logout {
        div()
            .flex_none()
            .px_3()
            .py_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(settings_divider(theme))
            .child(div().pt_1().text_sm().font_weight(FontWeight::SEMIBOLD).child(l10n::tr("Sign out?")))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(l10n::tr("You can sign back in at any time.")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "settings-logout-confirm".to_owned()).child(
                            Button::new("settings-logout-confirm")
                                .danger()
                                .small()
                                .label(l10n::tr("Sign out"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.apply_settings_effect(SettingsEffect::LogOutRequested, window, cx);
                                })),
                        ),
                    )
                    .child(
                        Button::new("settings-logout-cancel")
                            .ghost()
                            .small()
                            .label(l10n::tr("Stay signed in"))
                            .flx("app.desktop-settings-view.logout-confirm.cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.settings_prompt_logout(false, cx))),
                    ),
            )
            .child(
                div()
                    .text_size(theme.rem(0.6875))
                    .text_color(theme.muted_foreground)
                    .opacity(0.65)
                    .child(format!("Fluxer Rust v{CURRENT_VERSION}")),
            )
            .into_any_element()
    } else {
        div()
            .css(dsv_css::apply_footer_content, theme)
            .flx("app.desktop-settings-view.footer-content")
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(theme.rem(0.25))
                    .when(view.accounts_enabled, |d| {
                        let switch_label = if view.saved_accounts.len() > 1 {
                            format!("{} ({})", l10n::tr("Switch accounts"), view.saved_accounts.len())
                        } else {
                            l10n::tr("Switch accounts")
                        };
                        d.child(
                            div()
                                .id("settings-switch-accounts")
                                .debug_selector(|| "settings-switch-accounts".to_owned())
                                .h(theme.rem(2.0))
                                .px_2p5()
                                .rounded(theme.rem(0.5))
                                .cursor_pointer()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2p5()
                                .text_color(theme.muted_foreground)
                                .hover(move |s| s.bg(hover_bg).text_color(foreground))
                                .flx("app.desktop-settings-view.sidebar.switch-accounts")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.apply_settings_effect(SettingsEffect::OpenAccountSwitcher, window, cx);
                                }))
                                .child(Icon::new(AppIcon::Users).with_size(theme.rem(1.0)))
                                .child(div().text_size(theme.rem(0.8125)).truncate().child(switch_label)),
                        )
                    })
                    .child(
                        div()
                            .text_size(theme.rem(0.6875))
                            .line_height(theme.rem(0.875))
                            .text_color(theme.muted_foreground)
                            .opacity(0.65)
                            .flx("app.desktop-settings-view.client-info")
                            .child(format!("Fluxer Rust v{CURRENT_VERSION}")),
                    ),
            )
            .child(
                div()
                    .css(dsv_css::apply_footer_spacer, theme)
                    .flx("app.desktop-settings-view.footer-spacer"),
            )
            .into_any_element()
    };

    let no_tabs_found = account_tabs.is_empty() && app_tabs.is_empty() && developer_tabs.is_empty();
    let sign_out_item = (!no_tabs_found).then(|| {
        div()
            .id("settings-logout")
            .debug_selector(|| "settings-logout".to_owned())
            .css(layout_css::apply_sidebar_item, theme)
            .css(layout_css::apply_sidebar_item_danger, theme)
            .flex_row()
            .hover(move |s| s.bg(danger_hover))
            .flx("app.settings-modal-layout.settings-modal-sidebar-item.button--2")
            .on_click(cx.listener(|this, _, _, cx| this.settings_prompt_logout(true, cx)))
            .child(
                div()
                    .css(layout_css::apply_sidebar_item_icon, theme)
                    .css(layout_css::apply_sidebar_item_danger, theme)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flx("app.settings-modal-layout.settings-modal-sidebar-item.sidebar-item-icon")
                    .child(
                        Icon::new(AppIcon::SignOutFill)
                            .with_size(theme.rem(1.25))
                            .text_color(theme.settings_danger_text),
                    ),
            )
            .child(
                div()
                    .css(layout_css::apply_sidebar_item_label, theme)
                    .flx("app.settings-modal-layout.settings-modal-sidebar-item.sidebar-item-label")
                    .child(l10n::tr("Sign out")),
            )
    });

    let clear_hover_bg = theme.hover_bg;
    let clear_hover_fg = theme.foreground;

    div()
        .css(layout_css::apply_desktop_sidebar_inner, theme)
        .w_full()
        .min_h_0()
        .child(
            div()
                .w_full()
                .css(layout_css::apply_sidebar_header, theme)
                .flex()
                .flex_col()
                .flx("app.settings-modal-layout.settings-modal-sidebar-nav.sidebar-header")
                .child(
                    div()
                        .w_full()
                        .css(dsv_css::apply_search_container, theme)
                        .flx("app.desktop-settings-view.search-container")
                        .child(
                            div()
                                .css(search_css::apply_container, theme)
                                .flx("app.settings-search.container")
                                .child(
                                    div()
                                        .css(search_css::apply_input_container, theme)
                                        .flx("app.settings-search.input-container")
                                        .child(
                                            div()
                                                .debug_selector(|| "settings-search".to_owned())
                                                .w_full()
                                                .min_h(theme.rem(2.125))
                                                .rounded(theme.rem(0.5))
                                                .bg(sidebar_bg)
                                                .border_1()
                                                .border_color(settings_border(theme))
                                                .pl(theme.rem(2.25))
                                                .pr(if has_query { theme.rem(2.25) } else { theme.rem(1.0) })
                                                .text_size(theme.rem(0.8125))
                                                .line_height(theme.rem(1.125))
                                                .flex()
                                                .items_center()
                                                .flx("app.settings-search.input.query-change.text")
                                                .child(Input::new(&modal.search).appearance(false).small()),
                                        )
                                        .child(
                                            div()
                                                .absolute()
                                                .left(theme.rem(0.75))
                                                .top(theme.rem(0.5625))
                                                .size(theme.rem(1.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .flx("app.settings-search.magnifying-glass-icon")
                                                .child(
                                                    Icon::new(AppIcon::MagnifyingGlass)
                                                        .with_size(theme.rem(1.0))
                                                        .text_color(theme.muted_foreground),
                                                ),
                                        )
                                        .when(has_query, |d| {
                                            d.child(
                                                div()
                                                    .id("settings-search-clear")
                                                    .debug_selector(|| "settings-search-clear".to_owned())
                                                    .absolute()
                                                    .right(theme.rem(0.1875))
                                                    .top(theme.rem(0.1875))
                                                    .css(search_css::apply_clear_button, theme)
                                                    .hover(move |s| s.bg(clear_hover_bg).text_color(clear_hover_fg))
                                                    .flx("app.settings-search.clear-button")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.settings_clear_search(window, cx);
                                                    }))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .flx("app.settings-search.x-icon")
                                                            .child(Icon::new(AppIcon::X).with_size(theme.rem(0.875))),
                                                    ),
                                            )
                                        }),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("settings-profile-card")
                        .debug_selector(|| "settings-profile-card".to_owned())
                        .css(user_settings_css::apply_user_profile, theme)
                        .when(profile_selected, |d| {
                            d.css(user_settings_css::apply_user_profile_selected, theme)
                        })
                        .when(!profile_selected, |d| {
                            d.hover(move |s| s.bg(hover_bg).text_color(foreground))
                        })
                        .flx("app.desktop-settings-view.user-profile.profile-tab-select")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.select_settings_tab(SettingsTab::Profile, cx);
                        }))
                        .child(
                            div()
                                .css(user_settings_css::apply_user_profile_info, theme)
                                .flx("app.desktop-settings-view.div--3")
                                .child(div().flex_none().child(avatar_el))
                                .child(
                                    div()
                                        .css(user_settings_css::apply_user_profile_text, theme)
                                        .flx("app.desktop-settings-view.user-profile-text")
                                        .child(
                                            div()
                                                .css(user_settings_css::apply_user_profile_name, theme)
                                                .flx("app.desktop-settings-view.div--4")
                                                .child(user_name),
                                        )
                                        .child(
                                            div()
                                                .css(user_settings_css::apply_user_profile_hint, theme)
                                                .when(profile_selected, |d| d.text_color(theme.text_secondary))
                                                .flx("app.desktop-settings-view.user-profile-hint")
                                                .child(
                                                    div()
                                                        .css(
                                                            user_settings_css::apply_user_profile_hint_icon,
                                                            theme,
                                                        )
                                                        .flx("app.desktop-settings-view.user-profile-hint-icon")
                                                        .child(Icon::new(AppIcon::PencilBold).with_size(theme.rem(0.75))),
                                                )
                                                .child(
                                                    div()
                                                        .css(
                                                            user_settings_css::apply_user_profile_hint_text,
                                                            theme,
                                                        )
                                                        .flx("app.desktop-settings-view.user-profile-hint-text")
                                                        .child(l10n::tr("Edit your profile")),
                                                ),
                                        ),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .css(layout_css::apply_sidebar_nav_wrapper, theme)
                .flx("app.settings-modal-layout.settings-modal-sidebar-nav.sidebar-nav-wrapper")
                .relative()
                .child(
                    div()
                        .css(layout_css::apply_sr_only, theme)
                        .left(theme.rem(-0.0625))
                        .top(theme.rem(-0.0625))
                        .flx("app.settings-modal-layout.settings-modal-sidebar-nav.sidebar-nav-instructions"),
                )
                .child(
                    div()
                        .css(layout_css::apply_sidebar_nav, theme)
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .flx("app.settings-modal-layout.settings-modal-sidebar-nav.sidebar-nav")
                        .when(view.prefs.advanced_flag("accessibility-smooth-scrolling", true), |d| {
                            d.child(crate::ui::message_list::smooth_wheel("settings-sidebar-wheel", false))
                        })
                        .child(
                            div()
                                .id("settings-sidebar-scroll")
                                .w_full()
                                .css(layout_css::apply_sidebar_nav_content, theme)
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&modal.sidebar_scroll)
                                .flx("app.settings-modal-layout.settings-modal-sidebar-nav.sidebar-nav-content")
                                .child(
                                    div()
                                        .w_full()
                                        .css(layout_css::apply_sidebar_nav_list, theme)
                                        .flx("app.settings-modal-layout.settings-modal-sidebar-nav.sidebar-nav-list.sidebar-nav-key-down")
                                        .children(crate::parity_probe::scroll_anchor(
                                            "app.settings-modal-layout.settings-modal-sidebar-nav.sidebar-nav-content",
                                            0,
                                        ))
                                        .when(!account_tabs.is_empty(), |d| {
                                            d.child(render_sidebar_category(
                                                l10n::tr("Your account"),
                                                &account_tabs,
                                                view,
                                                modal,
                                                show_sections,
                                                theme,
                                                cx,
                                            ))
                                        })
                                        .when(!app_tabs.is_empty(), |d| {
                                            d.child(render_sidebar_category(
                                                l10n::tr("App settings"),
                                                &app_tabs,
                                                view,
                                                modal,
                                                show_sections,
                                                theme,
                                                cx,
                                            ))
                                        })
                                        .when(!developer_tabs.is_empty(), |d| {
                                            d.child(render_sidebar_category(
                                                l10n::tr("Developer"),
                                                &developer_tabs,
                                                view,
                                                modal,
                                                show_sections,
                                                theme,
                                                cx,
                                            ))
                                        })
                                        .children(sign_out_item)
                                        .when(no_tabs_found, |d| {
                                            d.child(
                                                div()
                                                    .css(dsv_css::apply_no_results, theme)
                                                    .flx("app.desktop-settings-view.no-results")
                                                    .child(l10n::tr("No settings found")),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .css(layout_css::apply_sidebar_nav_footer, theme)
                                        .flx("app.settings-modal-layout.settings-modal-sidebar-nav.sidebar-nav-footer")
                                        .child(
                                            div()
                                                .w_full()
                                                .css(layout_css::apply_sidebar_footer, theme)
                                                .flx("app.settings-modal-layout.settings-modal-sidebar-footer.sidebar-footer")
                                                .child(footer),
                                        ),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

fn render_breadcrumb_title(
    parent_label: String,
    current_label: String,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let hover_color = theme.text_secondary;
    div()
        .css(dsv_css::apply_breadcrumb_title, theme)
        .flx("app.desktop-settings-view.breadcrumb-title")
        .child(
            div()
                .id("settings-breadcrumb-applications")
                .debug_selector(|| "settings-breadcrumb-applications".to_owned())
                .css(dsv_css::apply_breadcrumb_button, theme)
                .hover(move |s| s.text_color(hover_color))
                .flx("app.desktop-settings-view.breadcrumb-button.applications")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_back_to_applications(cx);
                }))
                .child(parent_label),
        )
        .child(
            div()
                .css(dsv_css::apply_breadcrumb_chevron, theme)
                .flex()
                .items_center()
                .justify_center()
                .flx("app.desktop-settings-view.breadcrumb-chevron")
                .child(Icon::new(AppIcon::CaretRight).with_size(theme.rem(1.0))),
        )
        .child(
            div()
                .css(dsv_css::apply_breadcrumb_current, theme)
                .flx("app.desktop-settings-view.breadcrumb-current")
                .child(current_label),
        )
        .into_any_element()
}

pub fn render(view: &ClientView, modal: &SettingsModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let query = modal.search.read(cx).value().trim().to_owned();
    let query_lower = query.to_lowercase();

    let sidebar = render_sidebar(view, modal, &query_lower, theme, cx);

    let (title_el, page_link, body): (AnyElement, Option<String>, AnyElement) = if query_lower.is_empty() {
        let is_app_detail = modal.active_tab == SettingsTab::Applications && modal.selected_application_id.is_some();
        let link = (!is_app_detail).then(|| modal.active_tab.deep_link_url().to_owned());
        let title_el = if is_app_detail {
            render_breadcrumb_title(
                modal.active_tab.label(),
                modal
                    .selected_application_name()
                    .unwrap_or_else(|| l10n::tr("Application details")),
                theme,
                cx,
            )
        } else {
            SharedString::from(modal.active_tab.label()).into_any_element()
        };
        (
            title_el,
            link,
            render_tab_body(modal.active_tab, view, modal, theme, cx),
        )
    } else {
        let matching: Vec<SettingsTab> = SettingsTab::ALL
            .iter()
            .copied()
            .filter(|t| t.matches_query(&query_lower))
            .collect();
        let search_body = if matching.is_empty() {
            div()
                .css(dsv_css::apply_no_results, theme)
                .child(l10n::tr("No settings found"))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap_6()
                .children(matching.into_iter().map(|tab| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(div().text_base().font_weight(FontWeight::BOLD).child(tab.label()))
                        .child(render_tab_body(tab, view, modal, theme, cx))
                }))
                .into_any_element()
        };
        (
            SharedString::from(l10n::tr("Search results")).into_any_element(),
            None,
            search_body,
        )
    };

    let preview = if !query_lower.is_empty() {
        None
    } else {
        match modal.active_tab {
            SettingsTab::Appearance => Some(render_appearance_preview(view, theme)),
            SettingsTab::Accessibility => Some(render_accessibility_preview(view, theme)),
            _ => None,
        }
    };

    let view_weak = cx.weak_entity();
    div()
        .id("settings-modal")
        .key_context(CONTEXT)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            if this.is_recording_keybind() {
                this.settings_cancel_record_keybind(cx);
            } else if !this.settings_dismiss_inner_layer(cx) {
                this.close_overlay(window, cx);
            }
        }))
        .child(overlay::settings_modal_with_preview(
            sidebar,
            title_el,
            page_link,
            preview,
            Some(modal.content_scroll.clone()),
            body,
            theme,
            move |window, cx| {
                let _ = view_weak.update(cx, |v, cx| v.close_overlay(window, cx));
            },
        ))
        .when_some(modal.advanced_modal, |d, kind| {
            d.child(advanced_modals::render(kind, modal.open_select, &view.prefs, theme, cx))
        })
        .when_some(modal.totp.as_ref(), |d, totp| d.child(totp::render_totp(totp, theme, cx)))
        .when_some(devices::render_devices_dialog(&modal.devices, theme, cx), |d, dialog| d.child(dialog))
        .into_any_element()
}
