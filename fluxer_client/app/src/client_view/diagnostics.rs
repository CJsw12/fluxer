//! "Report issue": copies a scrubbed diagnostics text to the clipboard. Nothing is sent anywhere.

use super::*;
use crate::diagnostics::{ReportContext, build_problem_report};

impl ClientView {
    /// Build facts and connection state for the report; plain English so pasted reports read the same
    /// regardless of the UI language, and without channel or user ids.
    pub(crate) fn problem_report_context(&self) -> ReportContext {
        let gateway = match &self.gateway_status {
            GatewayStatus::Connecting => "Connecting".to_owned(),
            GatewayStatus::Ready => "Ready".to_owned(),
            GatewayStatus::Reconnecting { attempt } => format!("Reconnecting (attempt {attempt})"),
            GatewayStatus::Closed { reason } => format!("Closed: {reason}"),
        };
        ReportContext {
            version: crate::updater::CURRENT_VERSION.to_owned(),
            commit: option_env!("FLUXER_BUILD_COMMIT").map(str::to_owned),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            gateway,
            voice: format!("{:?}", self.voice.state),
            voice_worker: crate::backend::voice_ipc::lookup_voice_worker().report_text(),
        }
    }

    /// Copies the problem report (build info, connection state, recent log tails, latest crash log) and
    /// confirms with the official `Copied` toast.
    pub(crate) fn copy_problem_report(&mut self, cx: &mut Context<Self>) {
        let report = build_problem_report(&self.problem_report_context(), &crate::platform::log_dir());
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(report));
        self.show_toast(l10n::tr("Copied"), cx);
    }
}
