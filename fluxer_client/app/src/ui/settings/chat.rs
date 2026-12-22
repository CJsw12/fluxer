use super::*;
use crate::ui::radio_group::{RadioOption, radio_option};

pub(super) fn render_messages_media_tab(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let prefs = &view.prefs.data;
    let inline_attachments = view.backend.state().user_settings.inline_attachment_media();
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
            inline_attachments,
            true,
            theme,
            |this, checked, _, _| {
                this.backend.update_user_settings(UserSettingsPatch {
                    inline_attachment_media: Some(*checked),
                    ..Default::default()
                });
            },
            cx,
        ),
    ]);
    let mut toggle = |id: &'static str,
                      label: &'static str,
                      checked: bool,
                      effect: fn(bool) -> SettingsEffect| {
        // Official `Switch` row (`ui.form.switch.*`): same large switch with the check thumb as the
        // `SwitchGroup` rows above.
        settings_switch_row(
            id,
            l10n::tr(label),
            None,
            checked,
            false,
            theme,
            move |this, checked, window, cx| {
                this.apply_settings_effect(effect(*checked), window, cx);
            },
            cx,
        )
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
    let convert_emoticons = fluxer_client_core::rest::UserSettingsPatch::convert_emoticons(
        &view.backend.state().user_settings.raw,
    );
    let emoticons = toggle(
        "settings-convert-emoticons",
        "Turn text smileys into emoji",
        convert_emoticons,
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
        // Official radio rows are 52.59px (GPUI rounds the 19.6px description up to 53px); 5px keeps the group at 169.78px.
        .gap(px(5.))
        .children(
            spoiler_options
                .into_iter()
                .map(|(id, value, label, description)| {
                    div().debug_selector(move || id.to_owned()).child(
                        radio_option(
                            RadioOption {
                                id,
                                title: label,
                                description: Some(description),
                                selected: prefs.spoiler_display.as_str() == value,
                                disabled: false,
                            },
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
    // `SettingsTabSection`: title row (22px, `h4` 15/600) + 12px gap + `pt 8` body.
    let subsection = |title: &'static str, body_flx: &'static str, body: AnyElement, theme: &Theme| {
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
                                    .child(l10n::tr(title)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flx("app.settings-tab-layout.settings-tab-section.div--2")
                    .child(
                        crate::css_generated::chat_display_tab::apply_section_content(div(), theme)
                            .flex().flex_col().flx(body_flx).child(body),
                    ),
            )
    };
    let display = div()
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(subsection(
            "Media display",
            "user.chat-settings-tab.display-tab.display-tab-content.section-content",
            media,
            theme,
        ))
        .child(subsection(
            "Link previews",
            "user.chat-settings-tab.display-tab.display-tab-content.section-content--2",
            embeds.into_any_element(),
            theme,
        ))
        .child(subsection(
            "Reactions",
            "user.chat-settings-tab.display-tab.display-tab-content.section-content--3",
            reactions.into_any_element(),
            theme,
        ))
        .child(subsection(
            "Spoiler content",
            "user.chat-settings-tab.display-tab.display-tab-content.radio-section",
            spoilers.into_any_element(),
            theme,
        ))
        .into_any_element();
    div()
        .debug_selector(|| "settings-chat-display".to_owned())
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(super::appearance::appearance_section(true, l10n::tr("Display"), display, theme))
        .child(super::appearance::appearance_section(false, l10n::tr("Input"), emoticons.into_any_element(), theme))
        .into_any_element()
}
