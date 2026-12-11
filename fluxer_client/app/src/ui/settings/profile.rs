use std::path::Path;

use fluxer_client_theme::CssStyleExt as _;
use fluxer_client_theme::css_generated::{
    avatar_uploader as avatar_uploader_css, my_profile_tab as profile_tab_css,
    profile_card_banner as card_banner_css, profile_card_content as card_content_css,
    profile_card_footer as card_footer_css, profile_card_layout as card_layout_css,
    profile_card_user_info as card_user_info_css, profile_preview as profile_preview_css,
    settings_section as section_css, settings_tab_layout as tab_layout_css,
};
use gpui_kit::PathPromptOptions;
use gpui_kit::component::tooltip::Tooltip;

use super::*;
use crate::ui::image_crop::CropTarget;

impl ClientView {
    pub(crate) fn pick_user_avatar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Overlay::Settings(_)) {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(l10n::tr("Change avatar").into()),
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    tracing::warn!(%err, "avatar file picker failed");
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |view, cx| {
                    let _ = view.open_user_avatar_from_path(&path, window, cx);
                });
            });
        })
        .detach();
    }

    pub(crate) fn open_user_avatar_from_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let res = self.open_image_crop_from_path(path, CropTarget::UserAvatar, window, cx);
        if let Err(err) = &res {
            if let Overlay::Settings(modal) = &mut self.overlay {
                modal.avatar_error = Some(err.clone().into());
                cx.notify();
            }
        }
        res
    }

    pub(crate) fn remove_user_avatar(&mut self, cx: &mut Context<Self>) {
        if let Overlay::Settings(modal) = &mut self.overlay {
            if modal.avatar_saving {
                return;
            }
            modal.avatar_saving = true;
            modal.avatar_error = None;
        }
        self.backend.update_avatar(None);
        cx.notify();
    }
}

pub(super) fn render_profile_tab(
    view: &ClientView,
    modal: &SettingsModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let has_avatar = view.user.as_ref().is_some_and(|u| u.avatar_url.is_some());
    let avatar_busy = modal.avatar_saving;
    let (avatar_el, display_name, user_id_str, banner_rgb, banner_url) = match &view.user {
        Some(user) => {
            let card = crate::profile::build_profile_card(&view.backend.state(), view.backend.media(), user.id, None, None);
            (
                render_avatar(
                    AvatarSpec {
                        user_id: user.id,
                        avatar_url: user.avatar_url.clone(),
                        display_name: user.name.clone(),
                        size: 80.,
                        status: Some(view.own_status),
                        status_border_bg: Some(theme.background),
                    },
                    theme,
                ),
                user.name.clone(),
                user.id.to_string(),
                Some(card.banner_color),
                card.banner_url,
            )
        }
        None => (
            div().size(theme.rem(5.0)).rounded_full().bg(theme.muted).into_any_element(),
            SharedString::new_static("Fluxer User"),
            String::from("—"),
            None,
            None,
        ),
    };

    let accent_color: Hsla = match banner_rgb {
        Some(color) => gpui_kit::rgb(color).into(),
        None => theme.brand,
    };

    let banner = div()
        .css(card_banner_css::apply_banner_wrapper, theme)
        .w_full()
        .h(theme.rem(6.5625))
        .rounded_t(theme.rem(0.21875))
        .bg(accent_color)
        .children(banner_url.map(|url| {
            gpui_kit::img(url)
                .id("settings-profile-banner")
                .size_full()
                .object_fit(gpui_kit::ObjectFit::Cover)
        }));

    let header_block = div()
        .w_full()
        .css(card_banner_css::apply_header_section, theme)
        .flx("user.profile.profile-preview.profile-card-banner")
        .child(banner)
        .child(
            div()
                .css(card_banner_css::apply_avatar_button, theme)
                .child(avatar_el),
        );

    let status_options = [
        (Status::Online, "online"),
        (Status::Idle, "idle"),
        (Status::Dnd, "dnd"),
        (Status::Invisible, "invisible"),
    ];

    let avatar_uploader = div()
        .flex()
        .flex_col()
        .flx("user.my-profile-tab.avatar-uploader.div--2")
        .child(
            div()
                .css(avatar_uploader_css::apply_label, theme)
                .flx("user.my-profile-tab.avatar-uploader.label--2")
                .child(l10n::tr("Avatar")),
        )
        .child(
            div()
                .css(avatar_uploader_css::apply_button_group, theme)
                // Desktop @media (min-width: 640px) row layout from AvatarUploader.module.css
                .flex_row()
                .items_center()
                .flx("user.my-profile-tab.avatar-uploader.button-group--2")
                .child(
                    div()
                        .flx("user.my-profile-tab.avatar-uploader.button.avatar-upload--2")
                        .child(
                            Button::new("settings-profile-avatar-change")
                                .primary()
                                .small()
                                .disabled(avatar_busy || view.user.is_none())
                                .label(l10n::tr("Change avatar"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.pick_user_avatar(window, cx);
                                })),
                        ),
                )
                .when(has_avatar, |d| {
                    d.child(
                        div()
                            .flx("user.my-profile-tab.avatar-uploader.button.avatar-clear")
                            .child(
                                Button::new("settings-profile-avatar-remove")
                                    .ghost()
                                    .small()
                                    .disabled(avatar_busy)
                                    .label(l10n::tr("Remove avatar"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.remove_user_avatar(cx);
                                    })),
                            ),
                    )
                }),
        )
        .when_some(modal.avatar_error.clone(), |d, err| {
            d.child(
                div()
                    .css(avatar_uploader_css::apply_error_message, theme)
                    .flx("user.my-profile-tab.avatar-uploader.error-message--2")
                    .child(err),
            )
        });

    let presence_picker = div()
        .flex()
        .flex_col()
        .child(
            div()
                .css(avatar_uploader_css::apply_label, theme)
                .child(l10n::tr("Online presence")),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(theme.rem(0.5))
                .children(status_options.into_iter().map(|(st, key)| {
                    let selected = view.own_status == st;
                    let dot_col = status_color(st, theme);
                    let label = status_label(st);
                    let sel_id = format!("settings-profile-status-{key}");
                    div()
                        .id(SharedString::from(sel_id.clone()))
                        .debug_selector(move || sel_id.clone())
                        .px(theme.rem(0.75))
                        .py(theme.rem(0.375))
                        .rounded(theme.rem(0.375))
                        .border_1()
                        .border_color(if selected { theme.brand } else { theme.border })
                        .bg(if selected { theme.accent } else { theme.background })
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(theme.rem(0.375))
                        .flx("app.settings.profile.status-option")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.own_status = st;
                            this.backend.set_presence(st);
                            cx.notify();
                        }))
                        .child(div().size(theme.rem(0.5)).rounded_full().bg(dot_col))
                        .child(div().text_size(theme.rem(0.75)).font_weight(FontWeight::MEDIUM).child(label))
                })),
        );

    let profile_preview = div()
        .css(profile_preview_css::apply_preview_interactive, theme)
        .flx("user.profile.profile-preview.preview-interactive.preview-key-down")
        .child(
            div()
                .flx("user.profile.profile-card.profile-card-layout.div")
                .child(
                    div()
                        .css(card_layout_css::apply_preview_label, theme)
                        .flx("user.profile.profile-card.profile-card-layout.preview-label")
                        .child(l10n::tr("Profile preview")),
                )
                .child(
                    div()
                        .css(card_layout_css::apply_profile_card, theme)
                        .border(theme.rem(0.15625))
                        .border_color(accent_color)
                        .flx("user.profile.profile-card.profile-card-layout.profile-card")
                        .child(header_block)
                        .child(
                            div()
                                .css(card_content_css::apply_content_section, theme)
                                .flx("user.profile.profile-preview.profile-card-content")
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .min_w_0()
                                        .flx("user.profile.profile-preview.profile-card-user-info")
                                        .child(
                                            div()
                                                .css(card_user_info_css::apply_name_row, theme)
                                                .child(
                                                    div()
                                                        .css(card_user_info_css::apply_name_button, theme)
                                                        .child(display_name),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .css(card_user_info_css::apply_username_row, theme)
                                                .child(format!("ID: {user_id_str}")),
                                        ),
                                ),
                        )
                        .when(view.user.is_some(), |el| {
                            el.child(
                                div()
                                    .css(card_footer_css::apply_footer_section, theme)
                                    .flx("user.profile.profile-preview.profile-card-footer")
                                    .child(
                                        div()
                                            .id("settings-profile-preview-message-tooltip")
                                            .css(profile_preview_css::apply_message_button_wrapper, theme)
                                            .flx("user.profile.profile-preview.tooltip")
                                            .tooltip(|window, cx| {
                                                Tooltip::new(l10n::tr("You can't message yourself")).build(window, cx)
                                            })
                                            .child(
                                                Button::new("settings-profile-preview-message")
                                                    .primary()
                                                    .small()
                                                    .w_full()
                                                    .label(l10n::tr("Message"))
                                                    .disabled(true),
                                            ),
                                    ),
                            )
                        }),
                ),
        );

    // Match MyProfileTab.tsx: SettingsTabContainer > SettingsSection > .contentLayout(.formColumn + .previewColumn)
    div()
        .w_full()
        .css(tab_layout_css::apply_container, theme)
        .child(
            div()
                .w_full()
                .css(section_css::apply_section, theme)
                .css(section_css::apply_section_first_child, theme)
                .debug_selector(|| "settings-profile-customization".to_owned())
                .flx("app.settings-section.section")
                .child(
                    div()
                        .w_full()
                        .css(section_css::apply_section_header, theme)
                        .flx("app.settings-section.section-header")
                        .child(
                            div()
                                .w_full()
                                .css(section_css::apply_section_header_text, theme)
                                .flx("app.settings-section.section-header-text")
                                .child(section_heading(l10n::tr("Profile customization"), theme))
                                .child(
                                    div()
                                        .css(section_css::apply_section_description, theme)
                                        .flx("app.settings-section.section-description")
                                        .child(l10n::tr("Customize how your profile appears to others.")),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .css(section_css::apply_section_content, theme)
                        .flx("app.settings-section.section-content")
                        .child(
                            div()
                                .w_full()
                                .css(profile_tab_css::apply_content_layout, theme)
                                // Desktop @media (min-width: 1024px) two-column layout from MyProfileTab.module.css
                                .flex_row()
                                .flex_wrap()
                                .items_start()
                                .gap(theme.rem(2.0))
                                .flx("user.my-profile-tab.my-profile-tab-component.content-layout")
                                .child(
                                    div()
                                        .css(profile_tab_css::apply_form_column, theme)
                                        .flex_1()
                                        .min_w(theme.rem(15.0))
                                        .flx("user.my-profile-tab.my-profile-tab-component.form-column")
                                        .child(avatar_uploader)
                                        .child(presence_picker),
                                )
                                .child(
                                    div()
                                        .css(profile_tab_css::apply_preview_column, theme)
                                        .flex_none()
                                        .justify_end()
                                        .flx("user.my-profile-tab.my-profile-tab-component.preview-column")
                                        .child(profile_preview),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .css(section_css::apply_section, theme)
                .flx("app.settings-section.section")
                .child(
                    div()
                        .w_full()
                        .css(section_css::apply_section_header, theme)
                        .flx("app.settings-section.section-header")
                        .child(
                            div()
                                .w_full()
                                .css(section_css::apply_section_header_text, theme)
                                .flx("app.settings-section.section-header-text")
                                .child(section_heading(l10n::tr("Profile & status"), theme)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .css(section_css::apply_section_content, theme)
                        .flx("app.settings-section.section-content")
                        .child(info_card_row(
                            l10n::tr("Custom status & avatar"),
                            l10n::tr("Synced with your Fluxer account across all signed-in devices."),
                            Some(l10n::tr("Active")),
                            theme,
                        )),
                ),
        )
        .into_any_element()
}
