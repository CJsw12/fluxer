use super::*;

pub(super) fn render_accessibility_tab(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let display = view.prefs.data.display();
    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(render_accessibility_preview(view, theme))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(section_heading(l10n::tr("Motion"), theme))
                .child(
                    div()
                        .p_3()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background_secondary)
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(l10n::tr("Reduced motion")))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(l10n::tr("Pause animated GIF thumbnails and reduce interface transitions.")),
                                ),
                        )
                        .child(
                            div().flex().flex_row().gap_1().children(
                                [
                                    (ReducedMotionPref::System, "System", "reduced-motion-system"),
                                    (ReducedMotionPref::On, "On", "reduced-motion-on"),
                                    (ReducedMotionPref::Off, "Off", "reduced-motion-off"),
                                ]
                                .into_iter()
                                .map(|(pref, label, sel_id)| {
                                    let selected = view.prefs.data.reduced_motion == pref;
                                    let mut btn = Button::new(sel_id).small().label(l10n::tr(label));
                                    btn = if selected { btn.primary() } else { btn.ghost() };
                                    div().debug_selector(move || sel_id.to_owned()).child(btn.on_click(
                                        cx.listener(move |this, _, window, cx| {
                                            this.apply_settings_effect(
                                                SettingsEffect::ReducedMotionChanged(pref),
                                                window,
                                                cx,
                                            );
                                        }),
                                    ))
                                }),
                            ),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(section_heading(l10n::tr("Visual & contrast"), theme))
                .child(info_card_row(
                    l10n::tr("Text scaling & interface zoom"),
                    format!("{}px · {}%", display.font_size, display.ui_zoom),
                    Some(l10n::tr("Synced")),
                    theme,
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(section_heading(l10n::tr("Keyboard & screen reader"), theme))
                .child(info_card_row(
                    l10n::tr("AccessKit assistive tree"),
                    l10n::tr("Exposes semantic roles, labels, and keyboard focus navigation to Windows Narrator and NVDA."),
                    Some(l10n::tr("Enabled")),
                    theme,
                )),
        )
        .into_any_element()
}

fn render_accessibility_preview(view: &ClientView, theme: &Theme) -> impl IntoElement {
    use crate::ui::avatar::render_avatar_tagged;
    use fluxer_client_core::state::{Snowflake, Status};

    let background = settings_card_bg(theme);
    let sample_avatar = |id, status, tags: &'static [&'static str]| {
        render_avatar_tagged(
            AvatarSpec {
                user_id: Snowflake(id),
                avatar_url: None,
                display_name: SharedString::new_static(""),
                size: 32.,
                status: Some(status),
                status_border_bg: Some(background),
            },
            theme,
            tags,
        )
    };
    let (author_id, author_url, author_name) = view.user.as_ref().map_or_else(
        || (Snowflake(0), None, SharedString::new_static("Fluxer User")),
        |user| (user.id, user.avatar_url.clone(), user.name.clone()),
    );
    let author_avatar = render_avatar(
        AvatarSpec {
            user_id: author_id,
            avatar_url: author_url,
            display_name: author_name.clone(),
            size: 40.,
            status: None,
            status_border_bg: None,
        },
        theme,
    );
    let time = if crate::parity_probe::enabled() {
        format!("{} 3:15 PM", l10n::tr("Today at"))
    } else {
        format!(
            "{} {}",
            l10n::tr("Today at"),
            crate::format::format_short_time(&chrono::Local::now())
        )
    };

    div()
        .w_full()
        .flex_none()
        .bg(background)
        .flx("user.accessibility-tab.accessibility-tab-preview.preview-wrapper")
        .child(
            div()
                .p_4()
                .rounded(px(8.))
                .border_1()
                .border_color(settings_border(theme))
                .flex()
                .flex_col()
                .flx("user.accessibility-tab.accessibility-tab-preview.preview-container")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .flx("user.accessibility-tab.accessibility-tab-preview.preview-actions-row")
                        .child(
                            div()
                                .min_w(px(112.))
                                .h(px(34.))
                                .flex_none()
                                .flx("user.accessibility-tab.accessibility-tab-preview.button")
                                .child(
                                    Button::new("settings-accessibility-preview-button")
                                        .primary()
                                        .small()
                                        .min_w(px(112.))
                                        .h(px(34.))
                                        .rounded(px(8.))
                                        .label(l10n::tr("Preview button")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .flx("user.accessibility-tab.accessibility-tab-preview.preview-avatars-row")
                                .child(sample_avatar(
                                    0,
                                    Status::Online,
                                    &["user.accessibility-tab.accessibility-tab-preview.mock-avatar"],
                                ))
                                .child(sample_avatar(
                                    6,
                                    Status::Dnd,
                                    &["user.accessibility-tab.accessibility-tab-preview.mock-avatar--2"],
                                ))
                                .child(sample_avatar(
                                    12,
                                    Status::Idle,
                                    &["user.accessibility-tab.accessibility-tab-preview.mock-avatar--3"],
                                )),
                        ),
                )
                .child(
                    div()
                        .mt_4()
                        .min_h(px(52.))
                        .pl_4()
                        .pt(px(2.))
                        .flex()
                        .items_start()
                        .gap_3()
                        .flx("user.accessibility-tab.accessibility-tab-preview.preview-message-container")
                        .child(div().flex_none().mt_1().child(author_avatar))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(16.))
                                .text_color(theme.text_chat)
                                .child(
                                    div()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(4.))
                                        .line_height(px(22.))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.danger)
                                                .child(author_name),
                                        )
                                        .child(div().text_xs().text_color(theme.muted_foreground).child(time)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_x(px(4.))
                                        .line_height(px(24.))
                                        .child(l10n::tr("This shows how links appear:"))
                                        .child(div().text_color(theme.text_link).child("https://fluxer.com/")),
                                ),
                        ),
                ),
        )
}
