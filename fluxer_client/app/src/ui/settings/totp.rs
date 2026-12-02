use super::*;
use crate::backend::{AccountSecurityError, TotpAction, TotpKind};
use fluxer_client_core::rest::{BackupCode, Secret, SecurityVerification, encode_uri_component};
use gpui_kit::{ClipboardItem, Focusable as _};
use qrcodegen::{QrCode, QrCodeEcc};
use std::time::{Duration, Instant};

const TOTP_CODE_HELP: &str = "Enter the 6-digit code from your authenticator app.";
const MFA_CODE_HELP: &str = "Enter the 6-digit code from your authenticator app or one of your backup codes.";

pub(super) struct VerificationInput {
    input: Entity<InputState>,
    totp: bool,
}

impl VerificationInput {
    pub(super) fn new(totp: bool, window: &mut Window, cx: &mut Context<ClientView>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self { input, totp }
    }

    #[inline(never)]
    pub(super) fn render(&self, busy: bool) -> gpui_kit::Div {
        security_input(
            if self.totp {
                "Authenticator or backup code"
            } else {
                "Current password"
            },
            &self.input,
            busy,
        )
    }

    pub(super) fn take(
        &self,
        window: &mut Window,
        cx: &mut Context<ClientView>,
    ) -> Result<Option<SecurityVerification>, String> {
        let value = self.input.read(cx).value();
        if self.totp && !is_mfa_code(value.trim()) {
            return Err(l10n::tr(MFA_CODE_HELP));
        }
        let verification = if self.totp {
            Some(SecurityVerification::Totp(Secret::new(value.trim())))
        } else {
            (!value.is_empty()).then(|| SecurityVerification::Password(Secret::new(value.as_ref())))
        };
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        Ok(verification)
    }
}

pub(super) enum TotpStep {
    Enable {
        key: Secret,
        qr: Option<QrCode>,
        shown: bool,
    },
    Disable,
    View,
    Regenerate,
    Codes(Vec<BackupCode>),
}

pub(super) struct TotpModal {
    step: TotpStep,
    code: Option<Entity<InputState>>,
    verification: Option<VerificationInput>,
    request: Option<u64>,
    error: Option<String>,
}

fn is_totp_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_mfa_code(code: &str) -> bool {
    let is_alphanumeric = |text: &str| text.bytes().all(|byte| byte.is_ascii_alphanumeric());
    is_totp_code(code)
        || (code.len() == 8 && is_alphanumeric(code))
        || code.split_once('-').is_some_and(|(start, end)| {
            start.len() == 4 && end.len() == 4 && is_alphanumeric(start) && is_alphanumeric(end)
        })
}

fn encode_setup_key(bytes: [u8; 20]) -> Secret {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut key = String::with_capacity(32);
    let mut value = 0u16;
    let mut bits = 0;
    for byte in bytes {
        value = (value << 8) | u16::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            key.push(char::from(ALPHABET[usize::from((value >> bits) & 31)]));
        }
    }
    Secret::new(key)
}

fn setup_uri(account: &str, key: &Secret) -> Secret {
    let account = encode_uri_component(account);
    Secret::new(format!(
        "otpauth://totp/Fluxer:{account}?secret={}&issuer=Fluxer",
        key.expose()
    ))
}

const QR_QUIET_MODULES: i32 = 4;

#[inline(never)]
fn render_setup_qr(qr: &QrCode, theme: &Theme, cx: &Context<ClientView>) -> gpui_kit::Div {
    let size = qr.size();
    let module = px((160 / (size + 2 * QR_QUIET_MODULES)).max(1) as f32);
    let ink = Theme::light(cx).foreground;
    div()
        .self_start()
        .bg(theme.on_fill)
        .p(module * QR_QUIET_MODULES as f32)
        .children((0..size).map(|y| {
            div()
                .flex()
                .children((0..size).map(|x| div().size(module).when(qr.get_module(x, y), |cell| cell.bg(ink))))
        }))
}

impl ClientView {
    pub(super) fn settings_open_totp(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        let step = if enabled {
            TotpStep::Disable
        } else {
            let account = self.backend.state().current_user.as_ref().map_or_else(
                || "Fluxer".to_owned(),
                |user| match user.discriminator.as_deref() {
                    Some(tag) if !tag.is_empty() && tag != "0" => format!("{}#{tag}", user.username),
                    _ => user.username.clone(),
                },
            );
            let key = encode_setup_key(rand::random());
            let uri = setup_uri(&account, &key);
            let qr = QrCode::encode_text(uri.expose(), QrCodeEcc::Medium).ok();
            TotpStep::Enable { key, qr, shown: false }
        };
        self.settings_open_totp_step(step, window, cx);
    }

    pub(super) fn settings_open_totp_step(&mut self, step: TotpStep, window: &mut Window, cx: &mut Context<Self>) {
        let has_mfa = self.backend.state().has_mfa_authenticator();
        let Overlay::Settings(modal) = &mut self.overlay else {
            return;
        };
        let code = matches!(step, TotpStep::Enable { .. } | TotpStep::Disable)
            .then(|| cx.new(|cx| InputState::new(window, cx).masked(true)));
        let verification = matches!(step, TotpStep::Enable { .. } | TotpStep::View | TotpStep::Regenerate)
            .then(|| VerificationInput::new(has_mfa, window, cx));
        let input = code
            .as_ref()
            .or_else(|| verification.as_ref().map(|verification| &verification.input));
        if let Some(input) = input {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        modal.totp = Some(TotpModal {
            step,
            code,
            verification,
            request: None,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn settings_dismiss_totp(&mut self, cx: &mut Context<Self>) -> bool {
        let Overlay::Settings(modal) = &mut self.overlay else {
            return false;
        };
        let Some(totp) = &modal.totp else { return false };
        if totp.request.is_none() {
            modal.totp = None;
            cx.notify();
        }
        true
    }

    fn settings_submit_totp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::Settings(modal) = &mut self.overlay else {
            return;
        };
        let Some(totp) = &mut modal.totp else { return };
        if totp.request.is_some() {
            return;
        }
        let code = if let Some(input) = &totp.code {
            let value = input.read(cx).value();
            let (valid, help) = if matches!(totp.step, TotpStep::Disable) {
                (is_mfa_code(value.trim()), MFA_CODE_HELP)
            } else {
                (is_totp_code(value.trim()), TOTP_CODE_HELP)
            };
            if !valid {
                totp.error = Some(l10n::tr(help));
                cx.notify();
                return;
            }
            Some(Secret::new(value.trim()))
        } else {
            None
        };
        let action = match (&totp.step, code) {
            (TotpStep::Enable { key, .. }, Some(code)) => TotpAction::Enable { key: key.clone(), code },
            (TotpStep::Disable, Some(code)) => TotpAction::Disable(code),
            (TotpStep::View, _) => TotpAction::BackupCodes { regenerate: false },
            (TotpStep::Regenerate, _) => TotpAction::BackupCodes { regenerate: true },
            _ => return,
        };
        let verification = match totp
            .verification
            .as_ref()
            .map(|input| input.take(window, cx))
            .transpose()
        {
            Ok(verification) => verification.flatten(),
            Err(error) => {
                totp.error = Some(error);
                cx.notify();
                return;
            }
        };
        if let Some(input) = &totp.code {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        if let TotpStep::Enable { shown, .. } = &mut totp.step {
            *shown = false;
        }
        let request = rand::random();
        totp.request = Some(request);
        totp.error = None;
        self.backend.run_totp_action(request, action, verification);
        cx.notify();
    }

    pub(crate) fn settings_totp_finished(
        &mut self,
        request: u64,
        kind: TotpKind,
        result: Result<Vec<BackupCode>, AccountSecurityError>,
        cx: &mut Context<Self>,
    ) {
        // The dialog is gone when Settings closed or was replaced (`events.rs`) while the request ran.
        let live = matches!(
            &self.overlay,
            Overlay::Settings(modal) if modal.totp.as_ref().is_some_and(|totp| totp.request == Some(request))
        );
        let plan = plan_totp_result(kind, live, result);
        if let Some(enabled) = plan.authenticator {
            self.backend.state().set_totp_authenticator(enabled);
        }
        match plan.ui {
            TotpUi::Ignore => {}
            TotpUi::Toast { text, error } => {
                if error {
                    self.show_error_toast(text, cx);
                } else {
                    self.show_toast(text, cx);
                }
            }
            TotpUi::Pending(codes) => {
                self.hold_backup_codes(codes, cx);
                self.show_backup_codes_toast(l10n::tr("Your backup codes are ready"), cx);
            }
            TotpUi::Notice(message) => {
                if let Overlay::Settings(modal) = &mut self.overlay {
                    modal.totp = None;
                    modal.account_notice = Some(message.into());
                }
            }
            TotpUi::Codes(codes) => {
                if let Overlay::Settings(modal) = &mut self.overlay
                    && let Some(totp) = &mut modal.totp
                {
                    *totp = TotpModal {
                        step: TotpStep::Codes(codes),
                        code: None,
                        verification: None,
                        request: None,
                        error: None,
                    };
                }
            }
            TotpUi::Error(message) => {
                if let Overlay::Settings(modal) = &mut self.overlay
                    && let Some(totp) = &mut modal.totp
                {
                    totp.request = None;
                    totp.error = Some(message);
                }
            }
        }
        cx.notify();
    }

    /// Keeps the codes of a finished enable/regenerate whose dialog is gone, for `PENDING_BACKUP_CODES_TTL`.
    fn hold_backup_codes(&mut self, codes: Vec<BackupCode>, cx: &mut Context<Self>) {
        self.pending_backup_codes = Some(PendingBackupCodes::new(codes, Instant::now()));
        self._pending_codes_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PENDING_BACKUP_CODES_TTL).await;
            let _ = this.update(cx, |view, cx| {
                view.clear_pending_backup_codes();
                cx.notify();
            });
        }));
    }

    /// Whether unexpired codes are waiting for "View backup codes".
    pub(crate) fn has_pending_backup_codes(&self) -> bool {
        self.pending_backup_codes.as_ref().is_some_and(|held| !held.is_expired(Instant::now()))
    }

    /// Drops held codes (expiry, log out, account switch) and withdraws the toast that offered them.
    pub(crate) fn clear_pending_backup_codes(&mut self) {
        self.pending_backup_codes = None;
        self._pending_codes_timer = None;
        if std::mem::take(&mut self.toast_codes) {
            self.toast = None;
        }
    }

    /// Opens the backup codes held after an enable/regenerate finished without its dialog.
    pub(crate) fn settings_show_pending_backup_codes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Expired codes are gone already; "View codes" then takes the normal re-authentication path.
        let codes = PendingBackupCodes::take_fresh(&mut self.pending_backup_codes, Instant::now());
        if !matches!(self.overlay, Overlay::Settings(_)) {
            self.open_settings(window, cx);
        }
        let step = codes.map_or(TotpStep::View, TotpStep::Codes);
        self.settings_open_totp_step(step, window, cx);
    }
}

/// How long codes from a finished enable/regenerate stay in memory without their dialog.
pub(crate) const PENDING_BACKUP_CODES_TTL: Duration = Duration::from_secs(5 * 60);

/// Backup codes held after their dialog was gone, with the time they were received.
pub(crate) struct PendingBackupCodes {
    codes: Vec<BackupCode>,
    held_since: Instant,
}

impl PendingBackupCodes {
    pub(crate) fn new(codes: Vec<BackupCode>, now: Instant) -> Self {
        Self { codes, held_since: now }
    }

    pub(crate) fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.held_since) >= PENDING_BACKUP_CODES_TTL
    }

    /// Takes the codes out of `slot`; an expired entry is dropped and yields `None`.
    pub(crate) fn take_fresh(slot: &mut Option<Self>, now: Instant) -> Option<Vec<BackupCode>> {
        slot.take().filter(|held| !held.is_expired(now)).map(|held| held.codes)
    }
}

/// What the UI does with a finished two-factor request.
#[derive(Debug, PartialEq)]
pub(super) enum TotpUi {
    /// The dialog closes and the Account card shows this text.
    Notice(String),
    /// The dialog switches to the codes.
    Codes(Vec<BackupCode>),
    /// The dialog stays open with an error line.
    Error(String),
    /// The dialog is gone: keep the codes and offer a toast to view them.
    Pending(Vec<BackupCode>),
    /// The dialog is gone: plain toast.
    Toast { text: String, error: bool },
    Ignore,
}

#[derive(Debug, PartialEq)]
pub(super) struct TotpPlan {
    /// New cached "authenticator app is set up" flag, when the request proved it.
    authenticator: Option<bool>,
    ui: TotpUi,
}

/// Pure decision for [`ClientView::settings_totp_finished`]. A write is never retried here: when
/// its outcome is unknown the dialog closes with a "check your settings" notice (the backend
/// re-reads `authenticator_types`), and a result that arrives after the dialog was replaced is
/// not dropped (new backup codes are held, errors become toasts).
pub(super) fn plan_totp_result(
    kind: TotpKind,
    live: bool,
    result: Result<Vec<BackupCode>, AccountSecurityError>,
) -> TotpPlan {
    match result {
        Ok(_) if kind == TotpKind::Disable => {
            let text = l10n::tr("Two-factor authentication disabled");
            TotpPlan {
                authenticator: Some(false),
                ui: if live { TotpUi::Notice(text) } else { TotpUi::Toast { text, error: false } },
            }
        }
        Ok(codes) => TotpPlan {
            authenticator: (kind == TotpKind::Enable).then_some(true),
            ui: if live {
                TotpUi::Codes(codes)
            } else if kind == TotpKind::View {
                TotpUi::Ignore
            } else {
                TotpUi::Pending(codes)
            },
        },
        Err(error) => {
            let write = kind != TotpKind::View;
            let mut text = error.message;
            if error.outcome_unknown && kind == TotpKind::Regenerate {
                text = format!("{text} {}", l10n::tr("Use View codes to see your current backup codes."));
            }
            let ui = match (live, error.outcome_unknown && write) {
                (false, _) => TotpUi::Toast { text, error: true },
                (true, true) => TotpUi::Notice(text),
                (true, false) => TotpUi::Error(text),
            };
            TotpPlan { authenticator: None, ui }
        }
    }
}

#[inline(never)]
pub(super) fn security_input(label: &str, input: &Entity<InputState>, busy: bool) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(l10n::tr(label))
        .child(Input::new(input).disabled(busy))
}

#[inline(never)]
pub(super) fn security_dialog(
    title: &str,
    body: gpui_kit::Div,
    footer: gpui_kit::Div,
    theme: &Theme,
    on_dismiss: fn(&mut ClientView, &mut Context<ClientView>) -> bool,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let panel = div()
        .flex()
        .flex_col()
        .text_color(theme.foreground)
        .text_size(px(14.))
        .flx("settings-security-dialog")
        .child(
            div()
                .px_4()
                .py_3()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .flx("settings-security-dialog-title")
                .child(l10n::tr(title)),
        )
        .child(body.px_4().pb_4())
        .child(
            footer
                .flex()
                .justify_end()
                .gap_2()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(theme.background_modifier_accent),
        );
    let view = cx.weak_entity();
    overlay::modal_centered(panel, overlay::ModalSize::Small, theme, move |_, cx| {
        let _ = view.update(cx, |view, cx| on_dismiss(view, cx));
    })
}

#[inline(never)]
pub(super) fn render_totp(totp: &TotpModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let busy = totp.request.is_some();
    let close = Button::new("settings-totp-close")
        .ghost()
        .disabled(busy)
        .label(l10n::tr(if matches!(totp.step, TotpStep::Codes(_)) {
            "Done"
        } else {
            "Cancel"
        }))
        .on_click(cx.listener(|view, _, _, cx| {
            view.settings_dismiss_totp(cx);
        }));
    let mut body = div().flex().flex_col().gap_3();
    let mut footer = div().child(close);
    let title = match &totp.step {
        TotpStep::Enable { key, qr, shown } => {
            let toggle = Button::new("settings-totp-show-key")
                .ghost()
                .disabled(busy)
                .label(l10n::tr(if *shown {
                    "Hide setup key and QR code"
                } else {
                    "Show setup key and QR code"
                }))
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Overlay::Settings(modal) = &mut view.overlay
                        && let Some(TotpModal {
                            step: TotpStep::Enable { shown, .. },
                            request: None,
                            ..
                        }) = &mut modal.totp
                    {
                        *shown = !*shown;
                        cx.notify();
                    }
                }));
            body = body
                .child(l10n::tr(if qr.is_some() {
                    "Scan the QR code or copy the setup key into your authenticator app."
                } else {
                    "Copy the setup key into your authenticator app."
                }))
                .child(toggle);
            if *shown {
                if let Some(qr) = qr {
                    body = body.child(render_setup_qr(qr, theme, cx));
                }
                let copy = key.clone();
                body = body
                    .child(
                        div()
                            .rounded(px(6.))
                            .bg(theme.background_textarea)
                            .p_2()
                            .child(key.expose().to_owned()),
                    )
                    .child(
                        Button::new("settings-totp-copy-key")
                            .ghost()
                            .label(l10n::tr("Copy setup key"))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.expose().to_owned()))
                            })),
                    );
            }
            "Set up authenticator app"
        }
        TotpStep::Disable => "Remove authenticator app",
        TotpStep::View => {
            body = body.child(l10n::tr("Confirm it's you before you view your backup codes."));
            "View backup codes"
        }
        TotpStep::Regenerate => {
            body = body.child(l10n::tr(
                "This will invalidate your existing backup codes and generate new ones.",
            ));
            "Regenerate backup codes"
        }
        TotpStep::Codes(codes) => {
            body = body
                .child(l10n::tr(
                    "Use these codes to sign in if you lose your authenticator app or passkey.",
                ))
                .child(l10n::tr(
                    "We recommend saving these codes now so that you don't get locked out of your account.",
                ))
                .child(div().flex().flex_wrap().gap_2().children(codes.iter().map(|entry| {
                    div()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme.background_modifier_accent)
                        .px_3()
                        .py_2()
                        .when(entry.consumed, |row| {
                            row.text_color(theme.muted_foreground).line_through()
                        })
                        .child(entry.code.expose().to_owned())
                })));
            let unused_codes = codes
                .iter()
                .filter(|entry| !entry.consumed)
                .map(|entry| entry.code.clone())
                .collect::<Vec<_>>();
            footer = footer
                .child(
                    Button::new("settings-totp-copy-codes")
                        .ghost()
                        .disabled(unused_codes.is_empty())
                        .label(l10n::tr("Copy"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let text = unused_codes.iter().map(Secret::expose).collect::<Vec<_>>().join("\n");
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        })),
                )
                .child(
                    Button::new("settings-totp-regenerate")
                        .danger()
                        .label(l10n::tr("Regenerate"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.settings_open_totp_step(TotpStep::Regenerate, window, cx)
                        })),
                );
            "Backup codes"
        }
    };
    if let Some(code) = &totp.code {
        body = body
            .child(l10n::tr(if matches!(totp.step, TotpStep::Disable) {
                MFA_CODE_HELP
            } else {
                TOTP_CODE_HELP
            }))
            .child(security_input("Code", code, busy));
    }
    if let Some(verification) = &totp.verification {
        body = body.child(verification.render(busy));
    }
    if let Some(error) = &totp.error {
        body = body.child(div().text_color(theme.danger).child(error.clone()));
    }
    if !matches!(totp.step, TotpStep::Codes(_)) {
        footer = footer.child(
            Button::new("settings-totp-submit")
                .primary()
                .loading(busy)
                .disabled(busy)
                .when(
                    matches!(totp.step, TotpStep::Disable | TotpStep::Regenerate),
                    |button| button.danger(),
                )
                .label(l10n::tr("Continue"))
                .on_click(cx.listener(|view, _, window, cx| view.settings_submit_totp(window, cx))),
        );
    }
    security_dialog(title, body, footer, theme, ClientView::settings_dismiss_totp, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_key_is_standard_unpadded_base32_and_codes_are_six_ascii_digits() {
        assert_eq!(
            encode_setup_key(*b"12345678901234567890").expose(),
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
        );
        for invalid in ["12345", "1234567", "１２３４５６", "123a56"] {
            assert!(!is_totp_code(invalid));
        }
        assert!(is_totp_code("012345"));
        assert!(is_mfa_code("012345") && is_mfa_code("abc1-def2") && is_mfa_code("abc1def2"));
        assert!(!is_mfa_code("abc1-def") && !is_mfa_code("!!ab-1234"));
    }

    #[test]
    fn qr_encodes_the_official_totp_uri() {
        let key = encode_setup_key([0; 20]);
        let uri = setup_uri("test user#1234", &key);
        assert_eq!(
            uri.expose(),
            "otpauth://totp/Fluxer:test%20user%231234?secret=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&issuer=Fluxer"
        );
        let qr = QrCode::encode_text(uri.expose(), QrCodeEcc::Medium).unwrap();
        assert!(qr.size() >= 21);
        assert!(qr.get_module(0, 0) && qr.get_module(qr.size() - 1, 0));
        assert!(!qr.get_module(-QR_QUIET_MODULES, 0));
    }

    fn code(value: &str) -> BackupCode {
        BackupCode { code: Secret::new(value), consumed: false }
    }

    #[test]
    fn held_backup_codes_expire_after_five_minutes() {
        let start = Instant::now();
        let mut slot = Some(PendingBackupCodes::new(vec![code("abcd-1234")], start));
        assert!(!slot.as_ref().unwrap().is_expired(start + Duration::from_secs(299)));
        assert!(slot.as_ref().unwrap().is_expired(start + Duration::from_secs(300)));
        let codes = PendingBackupCodes::take_fresh(&mut slot, start + Duration::from_secs(10)).expect("fresh codes");
        assert_eq!(codes.len(), 1);
        assert!(slot.is_none(), "taking the codes empties the slot");
    }

    #[test]
    fn expired_backup_codes_are_dropped_not_returned() {
        let start = Instant::now();
        let mut slot = Some(PendingBackupCodes::new(vec![code("abcd-1234")], start));
        assert!(PendingBackupCodes::take_fresh(&mut slot, start + PENDING_BACKUP_CODES_TTL).is_none());
        assert!(slot.is_none(), "expired codes are cleared from memory");
        assert!(PendingBackupCodes::take_fresh(&mut None, start).is_none());
    }

    fn failure(message: &str, outcome_unknown: bool) -> AccountSecurityError {
        AccountSecurityError { message: message.to_owned(), outcome_unknown }
    }

    #[test]
    fn unknown_write_outcome_closes_the_dialog_with_a_notice_and_never_claims_success() {
        for kind in [TotpKind::Enable, TotpKind::Disable, TotpKind::Regenerate] {
            let plan = plan_totp_result(kind, true, Err(failure("timed out", true)));
            assert_eq!(plan.authenticator, None, "{kind:?}: the cached flag is left to the re-read");
            let TotpUi::Notice(text) = plan.ui else { panic!("{kind:?}: {:?}", plan.ui) };
            assert!(text.starts_with("timed out"));
            assert_eq!(text.contains("View codes"), kind == TotpKind::Regenerate);
        }
        // Viewing is read-only, so a failure stays in the dialog where the user can retry.
        let plan = plan_totp_result(TotpKind::View, true, Err(failure("timed out", true)));
        assert_eq!(plan.ui, TotpUi::Error("timed out".to_owned()));
        let plan = plan_totp_result(TotpKind::Enable, true, Err(failure("invalid code", false)));
        assert_eq!(plan.ui, TotpUi::Error("invalid code".to_owned()));
    }

    #[test]
    fn backup_codes_arriving_after_the_dialog_was_replaced_are_held_not_dropped() {
        for kind in [TotpKind::Enable, TotpKind::Regenerate] {
            let plan = plan_totp_result(kind, false, Ok(vec![code("abcd-1234")]));
            assert_eq!(plan.authenticator, (kind == TotpKind::Enable).then_some(true));
            assert_eq!(plan.ui, TotpUi::Pending(vec![code("abcd-1234")]));
        }
        assert_eq!(plan_totp_result(TotpKind::View, false, Ok(vec![code("x")])).ui, TotpUi::Ignore);
        let plan = plan_totp_result(TotpKind::Disable, false, Ok(Vec::new()));
        assert_eq!(plan.authenticator, Some(false));
        assert!(matches!(plan.ui, TotpUi::Toast { error: false, .. }));
        let plan = plan_totp_result(TotpKind::Enable, false, Err(failure("boom", true)));
        assert_eq!(plan.ui, TotpUi::Toast { text: "boom".to_owned(), error: true });
    }

    #[test]
    fn live_success_shows_codes_or_the_disabled_notice() {
        let plan = plan_totp_result(TotpKind::Enable, true, Ok(vec![code("abcd-1234")]));
        assert_eq!((plan.authenticator, plan.ui), (Some(true), TotpUi::Codes(vec![code("abcd-1234")])));
        let plan = plan_totp_result(TotpKind::Disable, true, Ok(Vec::new()));
        assert_eq!(plan.authenticator, Some(false));
        assert!(matches!(plan.ui, TotpUi::Notice(_)));
    }
}
