use std::path::Path;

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
                        size: 64.,
                        status: Some(view.own_status),
                        status_border_bg: Some(theme.background_secondary),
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
            div().size(px(64.)).rounded_full().bg(theme.muted).into_any_element(),
            SharedString::new_static("Fluxer User"),
            String::from("—"),
            None,
            None,
        ),
    };

    let banner = match banner_rgb {
        Some(color) => div().bg(gpui_kit::rgb(color)),
        None => div().bg(theme.brand),
    }
    .relative()
    .w_full()
    .h(px(90.))
    .overflow_hidden()
    .children(banner_url.map(|url| {
        gpui_kit::img(url)
            .id("settings-profile-banner")
            .size_full()
            .object_fit(gpui_kit::ObjectFit::Cover)
    }));

    let header_block = div()
        .relative()
        .w_full()
        .pb(px(42.))
        .child(banner)
        .child(
            div()
                .absolute()
                .left(px(16.))
                .top(px(54.))
                .p(px(6.))
                .rounded_full()
                .bg(theme.background_secondary)
                .child(avatar_el),
        );

    let status_options = [
        (Status::Online, "online"),
        (Status::Idle, "idle"),
        (Status::Dnd, "dnd"),
        (Status::Invisible, "invisible"),
    ];

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(
            div()
                .debug_selector(|| "settings-profile-customization".to_owned())
                .flex()
                .flex_col()
                .gap_2()
                .child(section_heading(l10n::tr("Profile customization"), theme))
                .child(
                    div()
                        .overflow_hidden()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background_secondary)
                        .flex()
                        .flex_col()
                        .child(header_block)
                        .child(
                            div()
                                .px_4()
                                .pb_4()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_base()
                                                        .font_weight(FontWeight::BOLD)
                                                        .truncate()
                                                        .child(display_name),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!("ID: {user_id_str}")),
                                                ),
                                        )
                                        .when(view.user.is_some(), |el| el.child(
                                            div()
                                                .id("settings-profile-preview-message-tooltip")
                                                .flex_none()
                                                .flx("user.profile.profile-preview.tooltip")
                                                .tooltip(|window, cx| {
                                                    Tooltip::new(l10n::tr("You can't message yourself")).build(window, cx)
                                                })
                                                .child(
                                                    Button::new("settings-profile-preview-message")
                                                        .primary()
                                                        .small()
                                                        .label(l10n::tr("Message"))
                                                        .disabled(true),
                                                ),
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .flx("user.my-profile-tab.avatar-uploader.div--2")
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.muted_foreground)
                                                .flx("user.my-profile-tab.avatar-uploader.label--2")
                                                .child(l10n::tr("Avatar")),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_2()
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
                                                    .text_xs()
                                                    .text_color(theme.danger)
                                                    .flx("user.my-profile-tab.avatar-uploader.error-message--2")
                                                    .child(err),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.muted_foreground)
                                                .child(l10n::tr("Online presence")),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .gap_2()
                                                .children(status_options.into_iter().map(|(st, key)| {
                                            let selected = view.own_status == st;
                                            let dot_col = status_color(st, theme);
                                            let label = status_label(st);
                                            let sel_id = format!("settings-profile-status-{key}");
                                            div()
                                                .id(SharedString::from(sel_id.clone()))
                                                .debug_selector(move || sel_id.clone())
                                                .px_3()
                                                .py_1p5()
                                                .rounded(px(6.))
                                                .border_1()
                                                .border_color(if selected { theme.brand } else { theme.border })
                                                .bg(if selected { theme.accent } else { theme.background })
                                                .cursor_pointer()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_1p5()
                                                .flx("app.settings.profile.status-option")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.own_status = st;
                                                    this.backend.set_presence(st);
                                                    cx.notify();
                                                }))
                                                .child(div().size(px(8.)).rounded_full().bg(dot_col))
                                                .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(label))
                                        })),
                                        ),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(section_heading(l10n::tr("Profile & status"), theme))
                .child(info_card_row(
                    l10n::tr("Custom status & avatar"),
                    l10n::tr("Synced with your Fluxer account across all signed-in devices."),
                    Some(l10n::tr("Active")),
                    theme,
                )),
        )
        .into_any_element()
}
