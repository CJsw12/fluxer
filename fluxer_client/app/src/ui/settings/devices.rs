use super::totp::{VerificationInput, security_dialog};
use super::*;
use crate::backend::AccountSecurityError;
use fluxer_client_core::rest::{AuthSession, Secret};

#[derive(Default)]
pub(super) struct DevicesState {
    sessions: Vec<AuthSession>,
    load: Option<u64>,
    error: Option<String>,
    notice: Option<String>,
    show_network: bool,
    dialog: Option<DevicesDialog>,
}

enum DevicesDialog {
    Details(AuthSession),
    Confirm {
        targets: Vec<Secret>,
        input: VerificationInput,
        request: Option<u64>,
        error: Option<String>,
    },
}

fn other_sessions(sessions: &[AuthSession]) -> Vec<Secret> {
    let mut current = sessions.iter().filter(|session| session.current);
    let Some(active) = current.next() else {
        return Vec::new();
    };
    if active.id_hash.expose().is_empty() || current.next().is_some() {
        return Vec::new();
    }
    sessions
        .iter()
        .filter(|session| session.id_hash != active.id_hash && !session.id_hash.expose().is_empty())
        .map(|session| session.id_hash.clone())
        .collect()
}

impl ClientView {
    pub(super) fn settings_load_devices(&mut self) {
        let Overlay::Settings(modal) = &mut self.overlay else {
            return;
        };
        if modal.devices.load.is_some() {
            return;
        }
        let request = rand::random();
        modal.devices.load = Some(request);
        modal.devices.error = None;
        modal.devices.notice = None;
        self.backend.load_auth_sessions(request);
    }

    pub(crate) fn settings_devices_loaded(&mut self, request: u64, result: Result<Vec<AuthSession>, String>) {
        let Overlay::Settings(modal) = &mut self.overlay else {
            return;
        };
        if modal.devices.load != Some(request) {
            return;
        }
        modal.devices.load = None;
        match result {
            Ok(sessions) => {
                // "Signed out other devices" only stands while the fresh list has no other device.
                if !other_sessions(&sessions).is_empty() {
                    modal.devices.notice = None;
                }
                modal.devices.sessions = sessions;
            }
            Err(error) => {
                modal.devices.notice = None;
                modal.devices.error = Some(error);
            }
        }
    }

    fn settings_confirm_devices_logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_mfa = self.backend.state().has_mfa_authenticator();
        let Overlay::Settings(modal) = &mut self.overlay else {
            return;
        };
        if modal.devices.load.is_some() || modal.devices.error.is_some() {
            return;
        }
        let targets = other_sessions(&modal.devices.sessions);
        if !targets.is_empty() {
            modal.devices.dialog = Some(DevicesDialog::Confirm {
                targets,
                input: VerificationInput::new(has_mfa, window, cx),
                request: None,
                error: None,
            });
            cx.notify();
        }
    }

    fn settings_submit_devices_logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::Settings(modal) = &mut self.overlay else {
            return;
        };
        let Some(DevicesDialog::Confirm {
            targets,
            input,
            request,
            error,
        }) = &mut modal.devices.dialog
        else {
            return;
        };
        if request.is_some() {
            return;
        }
        match input.take(window, cx) {
            Ok(verification) => {
                let id = rand::random();
                *request = Some(id);
                *error = None;
                self.backend.logout_other_devices(id, targets.clone(), verification);
            }
            Err(message) => *error = Some(message),
        }
        cx.notify();
    }

    pub(crate) fn settings_devices_logout_finished(&mut self, id: u64, result: Result<(), AccountSecurityError>) {
        let Overlay::Settings(modal) = &mut self.overlay else {
            return;
        };
        let Some(DevicesDialog::Confirm { request, error, .. }) = &mut modal.devices.dialog else {
            return;
        };
        if *request != Some(id) {
            return;
        }
        *request = None;
        match result {
            Ok(()) => {
                modal.devices.dialog = None;
                self.settings_load_devices();
                if let Overlay::Settings(modal) = &mut self.overlay {
                    modal.devices.notice = Some(l10n::tr("Signed out other devices"));
                }
            }
            Err(failure) => {
                *error = Some(failure.message);
                // The logout may have gone through; the list shows what is actually left. The
                // request is not repeated automatically.
                if failure.outcome_unknown {
                    self.settings_load_devices();
                }
            }
        }
    }

    pub(super) fn settings_dismiss_devices(&mut self, cx: &mut Context<Self>) -> bool {
        let Overlay::Settings(modal) = &mut self.overlay else {
            return false;
        };
        match modal.devices.dialog {
            None => return false,
            Some(DevicesDialog::Confirm { request: Some(_), .. }) => return true,
            _ => modal.devices.dialog = None,
        }
        cx.notify();
        true
    }
}

fn location(session: &AuthSession) -> Option<String> {
    let location = session.client_info.as_ref()?.location.as_ref()?;
    let parts = [&location.city, &location.region, &location.country]
        .into_iter()
        .filter_map(Option::as_deref)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn last_used(session: &AuthSession) -> String {
    session
        .approx_last_used_at
        .as_deref()
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .map(|time| time.with_timezone(&chrono::Local).format("%x %H:%M").to_string())
        .unwrap_or_else(|| l10n::tr("Unknown"))
}

fn client_name(session: &AuthSession) -> String {
    let Some(info) = &session.client_info else {
        return l10n::tr("Unknown device");
    };
    let parts = [&info.os, &info.platform, &info.browser]
        .into_iter()
        .filter_map(Option::as_deref)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if parts.is_empty() {
        l10n::tr("Unknown device")
    } else {
        parts.join(" · ")
    }
}

#[inline(never)]
fn device_row(
    index: usize,
    session: &AuthSession,
    show_network: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let detail = session.clone();
    let network = show_network
        .then(|| {
            [
                location(session),
                session.masked_ip.as_ref().map(|ip| ip.expose().to_owned()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
        })
        .filter(|network| !network.is_empty());
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.background_modifier_accent)
        .bg(theme.background_secondary)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(client_name(session)))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(last_used(session)),
                )
                .when_some(network, |row, network| {
                    row.child(div().text_xs().text_color(theme.muted_foreground).child(network))
                }),
        )
        .child(
            div().flx("settings-device-details").child(
                Button::new(("settings-device-details", index))
                    .ghost()
                    .small()
                    .label(l10n::tr("View details"))
                    .debug_selector(|| "settings-device-details".to_owned())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Overlay::Settings(modal) = &mut view.overlay {
                            modal.devices.dialog = Some(DevicesDialog::Details(detail.clone()));
                            cx.notify();
                        }
                    })),
            ),
        )
        .into_any_element()
}

#[inline(never)]
pub(super) fn render_devices(devices: &DevicesState, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let mut page = div()
        .flex()
        .flex_col()
        .gap_3()
        .text_color(theme.foreground)
        .flx("settings-devices-list");
    if devices.load.is_some() {
        return page.child(l10n::tr("Loading…")).into_any_element();
    }
    if let Some(error) = &devices.error {
        return page
            .child(div().text_color(theme.danger).child(error.clone()))
            .child(
                Button::new("settings-devices-retry")
                    .primary()
                    .label(l10n::tr("Try again"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.settings_load_devices();
                        cx.notify();
                    })),
            )
            .into_any_element();
    }
    if let Some(notice) = &devices.notice {
        page = page.child(div().text_color(theme.status_online).child(notice.clone()));
    }
    if devices.sessions.is_empty() {
        return page.child(l10n::tr("No devices found")).into_any_element();
    }
    let mut actions = div().flex().gap_2().child(
        Button::new("settings-devices-toggle-network")
            .ghost()
            .label(l10n::tr(if devices.show_network {
                "Hide network details"
            } else {
                "Show network details"
            }))
            .on_click(cx.listener(|view, _, _, cx| {
                if let Overlay::Settings(modal) = &mut view.overlay {
                    modal.devices.show_network = !modal.devices.show_network;
                    cx.notify();
                }
            })),
    );
    if !other_sessions(&devices.sessions).is_empty() {
        actions = actions.child(
            div().flx("settings-devices-logout-all").child(
                Button::new("settings-devices-logout-all")
                    .danger()
                    .label(l10n::tr("Sign out all other devices"))
                    .debug_selector(|| "settings-devices-logout-all".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.settings_confirm_devices_logout(window, cx))),
            ),
        );
    }
    for (current, label) in [(true, "Current device"), (false, "Other devices")] {
        let rows: Vec<_> = devices
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, session)| session.current == current)
            .map(|(index, session)| device_row(index, session, devices.show_network, theme, cx))
            .collect();
        if !rows.is_empty() {
            page = page
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .flx(if current {
                            "settings-devices-current"
                        } else {
                            "settings-devices-other"
                        })
                        .child(l10n::tr(label)),
                )
                .children(rows);
        }
    }
    page.child(actions).into_any_element()
}

#[inline(never)]
pub(super) fn render_devices_dialog(
    devices: &DevicesState,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Option<AnyElement> {
    let mut body = div().flex().flex_col().gap_3();
    let mut footer = div();
    let (title, busy, close_label) = match devices.dialog.as_ref()? {
        DevicesDialog::Details(session) => {
            if session.current {
                body = body.child(l10n::tr("Current session"));
            }
            let device = session.client_info.as_ref().and_then(|info| info.device.as_deref());
            for (label, value) in [
                (
                    "Device",
                    device.map(|class| l10n::tr(if class == "mobile" { "Mobile" } else { "Desktop" })),
                ),
                ("Client", Some(client_name(session))),
                ("Location", devices.show_network.then(|| location(session)).flatten()),
                (
                    "IP address",
                    session
                        .masked_ip
                        .as_ref()
                        .filter(|_| devices.show_network)
                        .map(|ip| ip.expose().to_owned()),
                ),
                ("Last used", Some(last_used(session))),
            ] {
                if let Some(value) = value {
                    body = body.child(
                        div()
                            .flex()
                            .justify_between()
                            .gap_3()
                            .child(div().text_color(theme.muted_foreground).child(l10n::tr(label)))
                            .child(value),
                    );
                }
            }
            ("Device details", false, "Close")
        }
        DevicesDialog::Confirm {
            input, request, error, ..
        } => {
            let busy = request.is_some();
            body = body.child(l10n::tr("This will sign out the selected devices from your account. You will need to sign in again on each device."))
                .child(input.render(busy))
                .when_some(error.clone(), |body, error| body.child(div().text_color(theme.danger).child(error)));
            ("Sign out all other devices", busy, "Cancel")
        }
    };
    footer = footer.child(
        Button::new("settings-devices-dialog-close")
            .ghost()
            .disabled(busy)
            .label(l10n::tr(close_label))
            .on_click(cx.listener(|view, _, _, cx| {
                view.settings_dismiss_devices(cx);
            })),
    );
    if matches!(devices.dialog, Some(DevicesDialog::Confirm { .. })) {
        footer = footer.child(
            Button::new("settings-devices-dialog-continue")
                .danger()
                .loading(busy)
                .disabled(busy)
                .label(l10n::tr("Continue"))
                .on_click(cx.listener(|view, _, window, cx| view.settings_submit_devices_logout(window, cx))),
        );
    }
    Some(security_dialog(
        title,
        body,
        footer,
        theme,
        ClientView::settings_dismiss_devices,
        cx,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_devices_requires_one_current_session_and_never_targets_its_id() {
        let fixture = |current| AuthSession {
            id_hash: Secret::new(if current { "current" } else { "other" }),
            client_info: None,
            masked_ip: None,
            approx_last_used_at: None,
            current,
        };
        let mut duplicate = fixture(true);
        duplicate.current = false;
        assert_eq!(
            other_sessions(&[fixture(true), fixture(false), duplicate]),
            [Secret::new("other")]
        );
        assert!(other_sessions(&[fixture(false)]).is_empty());
        assert!(other_sessions(&[fixture(true), fixture(true), fixture(false)]).is_empty());
    }
}
