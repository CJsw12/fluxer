use super::*;

pub(super) fn render_messages_media_tab(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let prefs = &view.prefs.data;
    // `DisplayTab` "Media display": a two-row `SwitchGroup` (`inlineEmbedMedia` / `inlineAttachmentMedia`).
    // The stored `inline_media_previews` preference is the links row; the uploads row has no stored
    // preference yet.
    // TODO(backlog): Persist `inline_attachment_media` (F3-2, user settings PATCH) instead of the display-only row.
    let media = switch_group(vec![
        switch_group_item(
            "settings-inline-media",
            l10n::tr("When posted as links in chat"),
            prefs.inline_media_previews,
            false,
            theme,
            |this, checked, window, cx| {
                this.apply_settings_effect(SettingsEffect::InlineMediaPreviewsChanged(*checked), window, cx);
            },
            cx,
        ),
        switch_group_item(
            "settings-inline-attachment-media",
            l10n::tr("When uploaded directly to Fluxer"),
            true,
            true,
            theme,
            |_, _, _, _| {},
            cx,
        ),
    ]);
    let toggle = |id: &'static str,
                      label: &'static str,
                      checked: bool,
                      effect: fn(bool) -> SettingsEffect| {
        div()
            .min_h(px(44.))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(l10n::tr(label)),
            )
            .child(div().debug_selector(move || id.to_owned()).child(
                Switch::new(id).checked(checked).on_change(cx.listener(
                    move |this, checked: &bool, window, cx| {
                        this.apply_settings_effect(effect(*checked), window, cx);
                    },
                )),
            ))
    };
    let embeds = toggle(
        "settings-render-embeds",
        "Show embeds and preview website links",
        prefs.render_embeds,
        SettingsEffect::RenderEmbedsChanged,
    );
    let reactions = toggle(
        "settings-render-reactions",
        "Show emoji reactions on messages",
        prefs.render_reactions,
        SettingsEffect::RenderReactionsChanged,
    );
    let emoticons = toggle(
        "settings-convert-emoticons",
        "Convert emoticons & autocomplete suggestions",
        prefs.convert_emoticons,
        SettingsEffect::ConvertEmoticonsChanged,
    );
    let spoiler_options = [
        (
            "settings-spoiler-mode-on_click",
            "on_click",
            "On click",
            "Show spoiler content when clicked",
        ),
        (
            "settings-spoiler-mode-moderator",
            "moderator",
            "In channels I moderate",
            "Always show spoiler content in channels where you have the \"Manage messages\" permission",
        ),
        (
            "settings-spoiler-mode-always",
            "always",
            "Always",
            "Always show spoiler content",
        ),
    ];
    let spoilers = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(
            spoiler_options
                .into_iter()
                .map(|(id, value, label, description)| {
                    div().debug_selector(move || id.to_owned()).child(
                        super::appearance::appearance_radio_option(
                            id,
                            label,
                            description,
                            prefs.spoiler_display.as_str() == value,
                            theme,
                            move |this, _, window, cx| {
                                this.apply_settings_effect(
                                    SettingsEffect::SpoilerDisplayChanged(value.to_owned()),
                                    window,
                                    cx,
                                );
                            },
                            cx,
                        ),
                    )
                }),
        );
    let group = |title: &'static str, body: AnyElement| {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(l10n::tr(title)),
            )
            .child(body)
    };
    let media_display_group = |body: AnyElement, theme: &Theme| {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .flx("app.settings-tab-layout.settings-tab-section.subsection")
            .child(
                div()
                    .h(px(22.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .flx("app.settings-tab-layout.settings-tab-section.div")
                    .child(
                        div()
                            .w_full()
                            .h(px(22.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .flx("app.settings-tab-layout.settings-tab-section.title-row")
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .line_height(px(19.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .flx("app.settings-tab-layout.settings-tab-section.h4")
                                    .child(l10n::tr("Media display")),
                            ),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .flex_col()
                    .flx("app.settings-tab-layout.settings-tab-section.div--2")
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flx("user.chat-settings-tab.display-tab.display-tab-content.section-content")
                            .child(body),
                    ),
            )
    };
    div()
        .debug_selector(|| "settings-chat-display".to_owned())
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(section_heading(l10n::tr("Display"), theme))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(20.))
                .child(media_display_group(media, theme))
                .child(group("Link previews", embeds.into_any_element()))
                .child(group("Reactions", reactions.into_any_element()))
                .child(group("Spoiler content", spoilers.into_any_element()))
                .child(
                    div()
                        .border_t_1()
                        .border_color(theme.border)
                        .pt_6()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .child(section_heading(l10n::tr("Input"), theme))
                        .child(emoticons),
                ),
        )
        .into_any_element()
}
