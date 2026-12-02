use super::advanced_modals::{PopupOption, combobox_trigger, combobox_with_popup};
use super::advanced_rows::{AdvControl, AdvRow, AdvSection, GroupItem, SelectOption, advanced_sections};
use super::*;

/// `SettingsStatusBadge` ("Experimental") next to a row title.
fn status_badge(label: String, theme: &Theme) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .flex_none()
        .flx("user.settings-status-badge.badges")
        .child(
            div()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(7.))
                .bg(theme.brand)
                .text_size(px(10.))
                .line_height(px(10.))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.on_fill)
                .flx("user.settings-status-badge.badge")
                .child(label.to_uppercase()),
        )
        .into_any_element()
}

/// Compact secondary button (`Button variant="secondary" compact` with the gear icon).
fn configure_button(
    id: &'static str,
    flx: &'static str,
    kind: AdvancedModalKind,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let hover_bg = theme.hover_bg;
    let text_color = if theme.background.l < 0.5 { theme.on_fill } else { theme.foreground };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(32.))
        .flex_none()
        .px(px(10.))
        .py(px(5.))
        .rounded(px(8.))
        .border_1()
        .border_color(settings_border(theme))
        .bg(theme.form_surface_background)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .line_height(px(18.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(text_color)
        .hover(move |s| s.bg(hover_bg))
        .on_click(cx.listener(move |this, _, _, cx| this.settings_open_advanced_modal(kind, cx)))
        .flx(flx)
        .child(
            div()
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .flx(kind.gear_flx())
                .child(Icon::new(AppIcon::Gear).with_size(px(16.)).text_color(text_color)),
        )
        .child(l10n::tr("Configure"))
        .into_any_element()
}

/// One `AdvancedSettingRow`: a `minmax(0, 1fr) auto` grid (title + description, then the control);
/// full-width controls (`SwitchGroup`) drop below the text instead.
fn setting_row(
    row: AdvRow,
    open_select: Option<&'static str>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let AdvRow {
        id,
        label,
        description,
        experimental,
        control,
        ..
    } = row;
    let full_width = matches!(control, AdvControl::SwitchGroup(_));
    let main_toggle = match &control {
        AdvControl::Switch { checked, on_toggle } => Some((*checked, *on_toggle)),
        _ => None,
    };
    let title_row = div()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .flx("user.advanced-settings-tab.setting-title-row")
        .child(
            div()
                .h(px(18.9))
                .text_size(px(14.))
                .line_height(px(18.9))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .flx("user.advanced-settings-tab.setting-title")
                .child(l10n::tr(label)),
        )
        .when(experimental, |d| d.child(status_badge(l10n::tr("Experimental"), theme)));
    let main = div()
        .id(SharedString::from(format!("advanced-main-{id}")))
        .min_w_0()
        // GPUI rounds every px length (and text line heights) to whole pixels, so the official 18.9px title +
        // 18.2px description rows (78.08px) would shrink to 78px and drift by 3.5px over the page. A percent
        // margin is not pixel-snapped: 0.08px at the 644px row width restores the official sub-pixel pitch.
        .mb(gpui_kit::relative(0.08 / 644.))
        .when(full_width, |d| d.w_full())
        .when(!full_width, |d| d.flex_1())
        .flex()
        .flex_col()
        .gap(px(8.))
        .when_some(main_toggle, |d, (checked, on_toggle)| {
            // The compact switch rows are buttons: clicking the text flips the switch.
            d.cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_toggle(this, !checked, window, cx)))
        })
        .flx("user.advanced-settings-tab.setting-main")
        .child(title_row)
        .child(
            div()
                // GPUI rounds line heights to whole pixels; the explicit box keeps the official 18.2px / 18.9px rows.
                .min_h(px(18.2))
                .text_size(px(13.))
                .line_height(px(18.2))
                .text_color(theme.text_secondary)
                .flx("user.advanced-settings-tab.setting-description")
                .child(l10n::tr(description)),
        );
    let action = match control {
        AdvControl::Switch { checked, on_toggle } => div()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .debug_selector(move || id.to_owned())
            .flx("user.advanced-settings-tab.setting-action")
            .child(official_switch(
                id,
                l10n::tr(label),
                checked,
                false,
                theme,
                move |this, checked, window, cx| on_toggle(this, *checked, window, cx),
                cx,
            )),
        AdvControl::SwitchGroup(items) => {
            let last = items.len().saturating_sub(1);
            let items = items
                .into_iter()
                .enumerate()
                .map(|(ix, GroupItem { id, label, checked, disabled, on_toggle })| {
                    switch_group_item_with(
                        id,
                        l10n::tr(label),
                        checked,
                        disabled,
                        ix == last,
                        theme,
                        move |this, checked, window, cx| on_toggle(this, *checked, window, cx),
                        cx,
                    )
                })
                .collect();
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .items_stretch()
                .gap(px(12.))
                .debug_selector(move || id.to_owned())
                .flx("user.advanced-settings-tab.setting-action")
                .child(switch_group(items))
        }
        AdvControl::Configure { flx, kind } => div()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .flx("user.advanced-settings-tab.setting-action")
            .child(configure_button(id, flx, kind, theme, cx)),
        AdvControl::Select { flx, options } => {
            // The closed trigger shows the label of the selected option (the popup list and the trigger agree).
            let value = options
                .iter()
                .find(|option| option.selected)
                .map(|option| option.label.clone())
                .unwrap_or_default();
            const WIDTH: f32 = 182.;
            let open = open_select == Some(id);
            let options = options
                .into_iter()
                .map(|SelectOption { label, selected, disabled }| PopupOption { label, selected, disabled })
                .collect();
            div()
                .min_w_0()
                .flex()
                .items_center()
                .justify_end()
                .flx("user.advanced-settings-tab.setting-action")
                .child(
                    div()
                        .w(px(WIDTH))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .flx(flx)
                        .child(combobox_with_popup(
                            id,
                            combobox_trigger(id, value, Some(WIDTH), true, false, theme),
                            WIDTH,
                            options,
                            open,
                            theme,
                            cx,
                        )),
                )
        }
    };
    div()
        .w_full()
        .py(px(16.))
        .flex()
        .when(full_width, |d| d.flex_col().items_start().gap(px(16.)))
        .when(!full_width, |d| d.flex_row().items_center().gap(px(12.)))
        .border_b_1()
        .border_color(theme.border)
        .flx("user.advanced-settings-tab.setting-row")
        .child(main)
        .child(action)
        .into_any_element()
}

/// One category (`<section id=...>`): title row with the deep-link copy button, then the bordered row list.
fn section_block(
    ix: usize,
    section: AdvSection,
    show_link: bool,
    anchor: Option<ScrollAnchor>,
    open_select: Option<&'static str>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let AdvSection { id, title, rows } = section;
    let link_id = match id {
        "advanced-settings-privacy" => "settings-advanced-link-privacy",
        "advanced-settings-appearance" => "settings-advanced-link-appearance",
        "advanced-settings-accessibility" => "settings-advanced-link-accessibility",
        "advanced-settings-chat" => "settings-advanced-link-chat",
        "advanced-settings-media" => "settings-advanced-link-media",
        "advanced-settings-voice" => "settings-advanced-link-voice",
        "advanced-settings-notifications" => "settings-advanced-link-notifications",
        "advanced-settings-desktop" => "settings-advanced-link-desktop",
        _ => "settings-advanced-link-developer",
    };
    let href = format!("fluxer://settings/user?tab=advanced_settings#{id}");
    let rows: Vec<AnyElement> = rows.into_iter().map(|row| setting_row(row, open_select, theme, cx)).collect();
    div()
        .id(("advanced-section", ix))
        .anchor_scroll(anchor)
        .w_full()
        .pt(px(4.))
        .flex()
        .flex_col()
        .gap(px(16.))
        .flx("user.advanced-settings-tab.section")
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flx("user.advanced-settings-tab.section-header--2")
                .child(
                    div()
                        .h(px(28.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .flx("user.advanced-settings-tab.section-title-row--2")
                        .child(
                            div()
                                .text_size(px(18.))
                                .line_height(px(25.2))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.foreground)
                                .flx("user.advanced-settings-tab.section-title--2")
                                .child(l10n::tr(title)),
                        )
                        .when(show_link, |d| {
                            d.child(overlay::heading_link_button(Some(link_id), Some(href), theme))
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(theme.border)
                .flx("user.advanced-settings-tab.item-list")
                .children(rows),
        )
        .into_any_element()
}

/// Toolbar search (`SettingsSearch`, 644×34) reusing the sidebar search chrome.
fn search_toolbar(modal: &SettingsModal, theme: &Theme) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .flx("user.advanced-settings-tab.toolbar")
        .child(
            div()
                .w_full()
                .h(px(34.))
                .flex_none()
                .flx("app.settings-search.container")
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(34.))
                        .flx("app.settings-search.input-container")
                        .child(
                            div()
                                .debug_selector(|| "settings-advanced-search".to_owned())
                                .w_full()
                                .h(px(34.))
                                .rounded(px(8.))
                                .bg(theme.form_surface_background)
                                .border_1()
                                .border_color(settings_border(theme))
                                .pl(px(36.))
                                .pr(px(16.))
                                .flex()
                                .items_center()
                                .flx("app.settings-search.input.query-change.text")
                                // `Input` adds 8px of its own start padding; the official field text starts at the 36px padding.
                                .child(div().w_full().ml(px(-8.)).child(Input::new(&modal.advanced_search).appearance(false).small())),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(px(12.))
                                .top(px(9.))
                                .size(px(16.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flx("app.settings-search.magnifying-glass-icon")
                                .child(
                                    Icon::new(AppIcon::MagnifyingGlass)
                                        .with_size(px(16.))
                                        .text_color(theme.muted_foreground),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

pub(super) fn render_advanced_tab(
    view: &ClientView,
    modal: &SettingsModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let query = modal.advanced_search.read(cx).value().trim().to_lowercase();
    let sections: Vec<(usize, AdvSection)> = advanced_sections(view)
        .into_iter()
        .enumerate()
        .map(|(ix, mut section)| {
            section.rows.retain(|row| {
                row.visible
                    && (query.is_empty()
                        || row.label.to_lowercase().contains(&query)
                        || row.description.to_lowercase().contains(&query))
            });
            (ix, section)
        })
        .filter(|(_, section)| !section.rows.is_empty())
        .collect();
    // Official `showGroupLinks`: the per-category copy-link button only exists with more than one category.
    let show_links = sections.len() > 1;
    let empty = sections.is_empty();
    // TODO(backlog): "New settings" section for items added in the last 30 days (`isSettingsItemNew`); the
    // official page has none at the moment.
    let blocks: Vec<AnyElement> = sections
        .into_iter()
        .map(|(ix, section)| {
            let anchor = modal.advanced_anchors.get(ix).cloned();
            section_block(ix, section, show_links, anchor, modal.open_select, theme, cx)
        })
        .collect();
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(search_toolbar(modal, theme))
        .when(empty, |d| {
            d.child(
                div()
                    .py(px(12.))
                    .text_center()
                    .text_size(px(14.))
                    .text_color(theme.text_secondary)
                    .flx("user.advanced-settings-tab.empty-state")
                    .child(l10n::tr("No advanced settings found")),
            )
        })
        .children(blocks)
        // TODO(backlog): The official Advanced tab has no "About & Updates" section; the Rust-only updater
        // controls stay here (below the nine official categories) until the desktop shell tab (F3-3) hosts them.
        .when(query.is_empty(), |d| d.child(render_updates_section(view, theme, cx)))
        .when(query.is_empty(), |d| d.child(render_troubleshooting_section(view, theme, cx)))
        .into_any_element()
}

/// Rust-only entry point of the local problem report (the official app has only external feedback links):
/// copies the build info, connection state and scrubbed recent logs to the clipboard; nothing is sent.
#[inline(never)]
fn render_troubleshooting_section(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let build_info = crate::diagnostics::build_info_line(&view.problem_report_context());
    settings_section_block(
        l10n::tr("Troubleshooting"),
        None,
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
            .gap_2()
            .child(div().text_sm().text_color(theme.muted_foreground).child(build_info))
            .child(
                div().debug_selector(|| "settings-report-problem".to_owned()).flx("report-problem").child(
                    Button::new("settings-report-problem")
                        .ghost()
                        .small()
                        .label(l10n::tr("Report issue"))
                        .accessibility_label(l10n::tr("Report issue"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copy_problem_report(cx);
                        })),
                ),
            )
            .into_any_element(),
        theme,
    )
}

fn render_updates_section(view: &ClientView, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    settings_section_block(
        l10n::tr("About & Updates"),
        None,
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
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
                    .gap_2()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(format!("v{CURRENT_VERSION}")))
                    .child(
                        div().debug_selector(|| "settings-check-updates".to_owned()).child(
                            Button::new("settings-check-updates")
                                .ghost()
                                .small()
                                .label(l10n::tr("Check for updates"))
                                .accessibility_label(l10n::tr("Check for updates"))
                                .disabled(matches!(
                                    view.update_status,
                                    UpdateStatus::Checking | UpdateStatus::Downloading { .. }
                                ))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.check_for_updates(cx);
                                })),
                        ),
                    ),
            )
            .map(|d| match &view.update_status {
                UpdateStatus::Idle => d,
                UpdateStatus::Checking => d.child(
                    div()
                        .debug_selector(|| "settings-update-checking".to_owned())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("Checking for updates…")),
                ),
                UpdateStatus::UpToDate { .. } => d.child(
                    div()
                        .debug_selector(|| "settings-update-uptodate".to_owned())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("Up to date")),
                ),
                UpdateStatus::Available {
                    latest,
                    release_url,
                    asset_name,
                    asset_url,
                    ..
                } => {
                    let release_url = release_url.clone();
                    let has_asset = asset_name.is_some() && asset_url.is_some();
                    d.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .debug_selector(|| "settings-update-available".to_owned())
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child(format!("{}: v{latest}", l10n::tr("Update available"))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .when(has_asset, |row| {
                                        row.child(
                                            div()
                                                .debug_selector(|| "settings-download-update".to_owned())
                                                .child(
                                                    Button::new("settings-download-update")
                                                        .primary()
                                                        .small()
                                                        .label(l10n::tr("Download update"))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.download_available_update(cx);
                                                        })),
                                                ),
                                        )
                                    })
                                    .child(
                                        div().debug_selector(|| "settings-open-release".to_owned()).child(
                                            Button::new("settings-open-release")
                                                .ghost()
                                                .small()
                                                .label(l10n::tr("Open release page"))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    #[cfg(test)]
                                                    this.launch_external_url(&release_url, cx);
                                                    #[cfg(not(test))]
                                                    {
                                                        let _ = this;
                                                        cx.open_url(&release_url);
                                                    }
                                                })),
                                        ),
                                    ),
                            ),
                    )
                }
                UpdateStatus::Downloading { latest } => d.child(
                    div()
                        .debug_selector(|| "settings-update-downloading".to_owned())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} v{latest}…", l10n::tr("Downloading"))),
                ),
                UpdateStatus::Downloaded {
                    latest,
                    path,
                    sha256,
                    verified,
                    manifest,
                } => {
                    // Only a publisher-signed archive can be installed (the apply helper re-verifies it).
                    let can_install = cfg!(windows) && manifest.is_some();
                    let short_hash = &sha256[..sha256.len().min(16)];
                    let verify_label = if *verified {
                        l10n::tr("SHA-256 verified")
                    } else {
                        l10n::tr("Unverified")
                    };
                    d.child(
                        div()
                            .debug_selector(|| "settings-update-downloaded".to_owned())
                            .flex()
                            .flex_col()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(format!(
                                "{} v{latest} ({verify_label} · {short_hash})",
                                l10n::tr("Downloaded")
                            ))
                            .child(div().text_color(theme.muted_foreground).child(path.clone()))
                            .when(can_install, |col| {
                                col.child(
                                    div().debug_selector(|| "settings-restart-to-update".to_owned()).mt_1().child(
                                        Button::new("settings-restart-to-update")
                                            .primary()
                                            .small()
                                            .label(l10n::tr("Restart to update"))
                                            .on_click(cx.listener(|this, _, _window, _cx| {
                                                #[cfg(windows)]
                                                this.confirm_apply_update(_window, _cx);
                                                #[cfg(not(windows))]
                                                let _ = this;
                                            })),
                                    ),
                                )
                            })
                            .when(!can_install, |col| {
                                col.child(
                                    div()
                                        .debug_selector(|| "settings-update-unsigned".to_owned())
                                        .text_color(theme.muted_foreground)
                                        .child(l10n::tr(
                                            "This download has no publisher signature, so it cannot be installed automatically. Get the signed release from the release page.",
                                        )),
                                )
                            }),
                    )
                }
                UpdateStatus::Error(err) => d.child(
                    div()
                        .debug_selector(|| "settings-update-error".to_owned())
                        .text_xs()
                        .text_color(theme.danger)
                        .child(err.clone()),
                ),
            })
            .into_any_element(),
        theme,
    )
}
