//! Message report modal (`ReportFlowModal.tsx`, `ReportFlowScreens.ts`, `ReportFlowCopy.ts`).

use fluxer_client_core::rest::{
    ReportFlowOption, ReportFlowResponse, ReportFlowScreen, ReportFlowSubmissionRequest,
};
use fluxer_client_core::state::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FocusHandle, FontWeight, SharedString, Window, div, px};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;
use crate::ui::overlay::{self, ModalSize, Overlay};

pub const CONTEXT: &str = "ReportMessageModal";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportStep {
    Screen(String),
    Summary { reason: String, label: String },
    InAppNotice { title: String, body: String },
    Done,
}

pub struct ReportMessageModal {
    pub seq: u64,
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    /// Set for a community report (`ReportFlowContext` type `guild`): id and name of the reported guild.
    pub guild: Option<(Snowflake, String)>,
    pub flow: ReportFlowResponse,
    pub step: ReportStep,
    pub history: Vec<ReportStep>,
    pub selected_steps: Vec<String>,
    pub loading: bool,
    pub submitting: bool,
    pub error: Option<String>,
    pub focus: FocusHandle,
}

/// Built-in default message report flow (`ReportFlowScreens.ts:88-118`) used immediately
/// before/if `GET /reports/flows/message` resolves.
pub fn default_message_report_flow() -> ReportFlowResponse {
    ReportFlowResponse {
        revision_hash: "local-default-v1".to_owned(),
        start_screen_id: "root_message".to_owned(),
        screens: vec![
            ReportFlowScreen {
                id: "root_message".to_owned(),
                kind: "select".to_owned(),
                title: Some("Report message".to_owned()),
                subtitle: Some(
                    "Pick the closest match. You can check everything before it is sent.".to_owned(),
                ),
                options: vec![
                    ReportFlowOption {
                        id: "abuse".to_owned(),
                        label: "Abusive or harmful content".to_owned(),
                        description: None,
                        next_screen_id: Some("abuse_details".to_owned()),
                        reason: None,
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "private_info".to_owned(),
                        label: "Sharing someone's private details".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("private_info".to_owned()),
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "violence_misinfo".to_owned(),
                        label: "Violence, extremism or harmful false information".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("violence_misinfo".to_owned()),
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "spam".to_owned(),
                        label: "Spam or unwanted ads".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("spam".to_owned()),
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "something_else".to_owned(),
                        label: "Something else".to_owned(),
                        description: None,
                        next_screen_id: Some("something_else_details".to_owned()),
                        reason: None,
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "dislike".to_owned(),
                        label: "It's just not for me".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: None,
                        in_app_only: true,
                    },
                ],
                next_screen_id: None,
                reason: None,
                in_app_only: false,
            },
            ReportFlowScreen {
                id: "abuse_details".to_owned(),
                kind: "select".to_owned(),
                title: Some("Abusive or harmful content".to_owned()),
                subtitle: Some("Choose the option that best describes the issue.".to_owned()),
                options: vec![
                    ReportFlowOption {
                        id: "harassment".to_owned(),
                        label: "Harassment or bullying".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("harassment".to_owned()),
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "hate_speech".to_owned(),
                        label: "Hate speech or discrimination".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("hate_speech".to_owned()),
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "self_harm".to_owned(),
                        label: "Suicide or self-harm".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("self_harm".to_owned()),
                        in_app_only: false,
                    },
                ],
                next_screen_id: None,
                reason: None,
                in_app_only: false,
            },
            ReportFlowScreen {
                id: "something_else_details".to_owned(),
                kind: "select".to_owned(),
                title: Some("Something else".to_owned()),
                subtitle: Some("Choose the closest reason for your report.".to_owned()),
                options: vec![
                    ReportFlowOption {
                        id: "impersonation".to_owned(),
                        label: "Impersonation".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("impersonation".to_owned()),
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "illegal_content".to_owned(),
                        label: "Illegal or regulated content".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("illegal_content".to_owned()),
                        in_app_only: false,
                    },
                    ReportFlowOption {
                        id: "other".to_owned(),
                        label: "Other rule violation".to_owned(),
                        description: None,
                        next_screen_id: None,
                        reason: Some("other".to_owned()),
                        in_app_only: false,
                    },
                ],
                next_screen_id: None,
                reason: None,
                in_app_only: false,
            },
        ],
        notices: Vec::new(),
    }
}

impl ReportMessageModal {
    pub fn current_screen(&self) -> Option<&ReportFlowScreen> {
        let ReportStep::Screen(id) = &self.step else { return None };
        self.flow.screens.iter().find(|s| s.id == *id)
    }

    pub fn choose_option(&mut self, option_id: &str) {
        let Some(screen) = self.current_screen().cloned() else { return };
        let Some(opt) = screen.options.iter().find(|o| o.id == option_id).cloned() else { return };
        self.error = None;
        self.history.push(self.step.clone());
        self.selected_steps.push(opt.id.clone());
        if opt.in_app_only {
            self.step = ReportStep::InAppNotice {
                title: opt.label,
                body: l10n::tr(
                    "You don't need to send a report for this. You can mute or block this user instead.",
                )
                .to_owned(),
            };
        } else if let Some(next_id) = opt.next_screen_id {
            self.step = ReportStep::Screen(next_id);
        } else {
            let reason = opt.reason.unwrap_or_else(|| opt.id.clone());
            self.step = ReportStep::Summary { reason, label: opt.label };
        }
    }

    pub fn go_back(&mut self) {
        if let Some(prev) = self.history.pop() {
            let _ = self.selected_steps.pop();
            self.error = None;
            self.step = prev;
        }
    }

    pub fn build_submission(&self) -> ReportFlowSubmissionRequest {
        let mut steps = vec![self.flow.start_screen_id.clone()];
        steps.extend(self.selected_steps.iter().cloned());
        ReportFlowSubmissionRequest {
            revision_hash: self.flow.revision_hash.clone(),
            steps,
            locale: Some("en-US".to_owned()),
            channel_id: self.guild.is_none().then(|| self.channel_id.to_string()),
            message_id: self.guild.is_none().then(|| self.message_id.to_string()),
            guild_id: self.guild.as_ref().map(|(id, _)| id.to_string()),
        }
    }

    /// Report-flow target type of `/reports/flows/{target_type}`.
    pub fn target_type(&self) -> &'static str {
        if self.guild.is_some() { "guild" } else { "message" }
    }
}

impl ClientView {
    #[inline(never)]
    pub(crate) fn open_report_modal(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seq = self.next_moderation_seq();
        let flow = default_message_report_flow();
        let start = flow.start_screen_id.clone();
        let focus = cx.focus_handle();
        self.overlay = Overlay::ReportMessage(ReportMessageModal {
            seq,
            channel_id,
            message_id,
            guild: None,
            flow,
            step: ReportStep::Screen(start),
            history: Vec::new(),
            selected_steps: Vec::new(),
            loading: true,
            submitting: false,
            error: None,
            focus: focus.clone(),
        });
        window.focus(&focus, cx);
        self.backend.load_report_flow(seq, "message");
        cx.notify();
    }

    /// Right-click "Report community" of a guild (`openReportGuildModal`). The flow comes from
    /// `GET /reports/flows/guild`; there is no local fallback, so the modal waits for the server.
    #[inline(never)]
    pub(crate) fn open_report_guild_modal(
        &mut self,
        guild_id: Snowflake,
        guild_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let seq = self.next_moderation_seq();
        let focus = cx.focus_handle();
        self.overlay = Overlay::ReportMessage(ReportMessageModal {
            seq,
            channel_id: guild_id,
            message_id: guild_id,
            guild: Some((guild_id, guild_name)),
            flow: ReportFlowResponse {
                revision_hash: String::new(),
                start_screen_id: String::new(),
                screens: Vec::new(),
                notices: Vec::new(),
            },
            step: ReportStep::Screen(String::new()),
            history: Vec::new(),
            selected_steps: Vec::new(),
            loading: true,
            submitting: false,
            error: None,
            focus: focus.clone(),
        });
        window.focus(&focus, cx);
        self.backend.load_report_flow(seq, "guild");
        cx.notify();
    }

    pub(crate) fn apply_report_flow_loaded(&mut self, seq: u64, result: Result<ReportFlowResponse, String>) {
        let Overlay::ReportMessage(modal) = &mut self.overlay else { return };
        if modal.seq != seq {
            return;
        }
        modal.loading = false;
        match result {
            Ok(flow) if !flow.screens.is_empty() && !flow.start_screen_id.is_empty() && modal.history.is_empty() => {
                modal.step = ReportStep::Screen(flow.start_screen_id.clone());
                modal.flow = flow;
            }
            Ok(_) | Err(_) if modal.guild.is_some() && modal.flow.screens.is_empty() => {
                modal.error = Some(
                    result
                        .err()
                        .unwrap_or_else(|| l10n::tr("Something went wrong. Please try again.").to_owned()),
                );
            }
            _ => {}
        }
    }

    pub(crate) fn submit_report_modal(&mut self, cx: &mut Context<Self>) {
        let Overlay::ReportMessage(modal) = &mut self.overlay else { return };
        if modal.submitting {
            return;
        }
        modal.submitting = true;
        modal.error = None;
        let seq = modal.seq;
        let req = modal.build_submission();
        let target_type = modal.target_type();
        self.backend.submit_report(seq, target_type, req);
        cx.notify();
    }

    pub(crate) fn apply_report_submitted(&mut self, seq: u64, error: Option<String>, cx: &mut Context<Self>) {
        let Overlay::ReportMessage(modal) = &mut self.overlay else { return };
        if modal.seq != seq {
            return;
        }
        modal.submitting = false;
        match error {
            None => {
                modal.step = ReportStep::Done;
                modal.error = None;
            }
            Some(err) => {
                modal.error = Some(err);
            }
        }
        cx.notify();
    }
}

/// Renders the small centered `ReportFlowModal` (`ReportFlowModal.tsx`).
#[inline(never)]
pub fn render(
    _view: &ClientView,
    modal: &ReportMessageModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let (title, subtitle): (SharedString, SharedString) = match &modal.step {
        ReportStep::Screen(_) => {
            let sc = modal.current_screen();
            (
                sc.and_then(|s| s.title.clone())
                    .unwrap_or_else(|| {
                        l10n::tr(if modal.guild.is_some() { "Report community" } else { "Report message" }).to_owned()
                    })
                    .into(),
                sc.and_then(|s| s.subtitle.clone())
                    .unwrap_or_default()
                    .into(),
            )
        }
        ReportStep::Summary { .. } => (
            l10n::tr("Check your report").into(),
            l10n::tr("Make sure this looks right before you send it.").into(),
        ),
        ReportStep::InAppNotice { title, body } => (title.clone().into(), body.clone().into()),
        ReportStep::Done => (
            l10n::tr("Report sent").into(),
            l10n::tr("Thanks for flagging this. The administrators of this instance will review your report. We won't reveal that it came from you.").into(),
        ),
    };

    let header = div()
        .px(px(20.))
        .pt(px(20.))
        .pb(px(12.))
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .when(!subtitle.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(theme.muted_foreground)
                            .child(subtitle),
                    )
                }),
        )
        .child(
            Button::new("report-modal-close")
                .ghost()
                .small()
                .icon(AppIcon::X)
                .tooltip(l10n::tr("Close"))
                .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
        );

    let body = render_body(modal, theme, cx);
    let footer = render_footer(modal, theme, cx);

    let content = div()
        .id("report-message-modal")
        .debug_selector(|| "report-message-modal".to_owned())
        .key_context(CONTEXT)
        .track_focus(&modal.focus)
        .flex()
        .flex_col()
        .w_full()
        .flx("moderation.report-flow-modal.root")
        .child(header)
        .child(body)
        .child(footer);

    let weak = cx.weak_entity();
    overlay::modal_centered(content, ModalSize::Small, theme, move |window, cx| {
        let _ = weak.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

#[inline(never)]
fn render_body(modal: &ReportMessageModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let mut box_el = div().px(px(20.)).py(px(8.)).flex().flex_col().gap(px(8.));

    if let Some(err) = &modal.error {
        box_el = box_el.child(
            div()
                .p(px(10.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme.danger)
                .text_size(px(12.))
                .text_color(theme.danger)
                .child(err.clone()),
        );
    }

    if let Some((_, name)) = &modal.guild {
        box_el = box_el.child(guild_preview(name, theme));
    }
    match &modal.step {
        ReportStep::Screen(_) => {
            if modal.loading && modal.current_screen().is_none() {
                box_el = box_el.child(
                    div().py(px(12.)).text_size(px(13.)).text_color(theme.muted_foreground).child(l10n::tr("Loading…")),
                );
            }
            if let Some(screen) = modal.current_screen() {
                for (idx, opt) in screen.options.iter().enumerate() {
                    let opt_id = opt.id.clone();
                    box_el = box_el.child(
                        div()
                            .id(("report-opt", idx))
                            .debug_selector(move || format!("report-opt-{idx}"))
                            .w_full()
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .hover(|s| s.bg(theme.hover_bg))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Overlay::ReportMessage(m) = &mut this.overlay {
                                    m.choose_option(&opt_id);
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(opt.label.clone()),
                            )
                            .child(Icon::new(AppIcon::CaretRight).size(px(14.)).text_color(theme.muted_foreground)),
                    );
                }
            }
        }
        ReportStep::Summary { reason, label } => {
            box_el = box_el.child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Selected reason")),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(label.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(format!("Code: {reason}")),
                    ),
            );
        }
        ReportStep::InAppNotice { .. } | ReportStep::Done => {}
    }

    box_el.into_any_element()
}

/// `ReportFlowGuildPreview`: the reported community above the flow options.
#[inline(never)]
fn guild_preview(name: &str, theme: &Theme) -> AnyElement {
    div()
        .id("report-guild-preview")
        .debug_selector(|| "report-guild-preview".to_owned())
        .p(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Selected community")),
        )
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(name.to_owned()),
        )
        .into_any_element()
}

#[inline(never)]
fn render_footer(modal: &ReportMessageModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let mut row = div()
        .px(px(20.))
        .py(px(14.))
        .mt(px(8.))
        .border_t_1()
        .border_color(theme.user_area_divider)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.));

    if !modal.history.is_empty() && !matches!(modal.step, ReportStep::Done) {
        row = row.child(
            Button::new("report-modal-back")
                .ghost()
                .label(l10n::tr("Back"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Overlay::ReportMessage(m) = &mut this.overlay {
                        m.go_back();
                        cx.notify();
                    }
                })),
        );
    } else {
        row = row.child(div());
    }

    let right = match &modal.step {
        ReportStep::Summary { .. } => Button::new("report-modal-send")
            .danger()
            .disabled(modal.submitting)
            .label(if modal.submitting {
                l10n::tr("Sending…")
            } else {
                l10n::tr("Send report")
            })
            .on_click(cx.listener(|this, _, _, cx| this.submit_report_modal(cx)))
            .into_any_element(),
        ReportStep::InAppNotice { .. } | ReportStep::Done => Button::new("report-modal-done")
            .primary()
            .label(l10n::tr("Close"))
            .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx)))
            .into_any_element(),
        ReportStep::Screen(_) => Button::new("report-modal-cancel")
            .ghost()
            .label(l10n::tr("Cancel"))
            .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx)))
            .into_any_element(),
    };

    row.child(right).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxer_client_core::rest::validate_report_submission;

    #[test]
    fn default_report_flow_transitions_and_builds_valid_submission() {
        let flow = default_message_report_flow();
        assert_eq!(flow.start_screen_id, "root_message");
        assert_eq!(flow.screens[0].options.len(), 6);

        let mut step = ReportStep::Screen(flow.start_screen_id.clone());
        let mut history = Vec::new();
        let mut selected = Vec::new();

        // Pick "abuse" -> moves to abuse_details sub-screen
        let opt = flow.screens[0].options.iter().find(|o| o.id == "abuse").unwrap();
        assert_eq!(opt.next_screen_id.as_deref(), Some("abuse_details"));
        history.push(step);
        selected.push(opt.id.clone());
        step = ReportStep::Screen(opt.next_screen_id.clone().unwrap());
        assert_eq!(step, ReportStep::Screen("abuse_details".to_owned()));

        // Pick "harassment" -> reaches summary with valid submission payload
        let sub = flow.screens.iter().find(|s| s.id == "abuse_details").unwrap();
        let sub_opt = sub.options.iter().find(|o| o.id == "harassment").unwrap();
        selected.push(sub_opt.id.clone());
        let mut steps = vec![flow.start_screen_id.clone()];
        steps.extend(selected);
        let req = ReportFlowSubmissionRequest {
            revision_hash: flow.revision_hash,
            steps,
            locale: Some("en-US".to_owned()),
            channel_id: Some("1001".to_owned()),
            message_id: Some("2002".to_owned()),
            ..Default::default()
        };
        assert!(validate_report_submission(&req).is_ok());
        assert_eq!(history.len(), 1);
    }
}
