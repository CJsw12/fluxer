//! Floating incoming DM / group DM call prompt (`IncomingCallUI.tsx`).

use fluxer_client_core::state::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{AnyElement, Context, FontWeight, SharedString, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;

/// Snapshot of the active incoming DM/group DM call shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingCallBanner {
    pub channel_id: Snowflake,
    pub caller_name: SharedString,
}

pub fn render(call: &IncomingCallBanner, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let channel_id = call.channel_id;
    div()
        .absolute()
        .top(px(48.))
        .left(px(0.))
        .right(px(0.))
        .flex()
        .flex_row()
        .justify_center()
        .child(
            div()
                .id("incoming-call-ui")
                .debug_selector(|| "incoming-call-ui".to_owned())
                .w(px(320.))
                .p_4()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background_secondary)
                .shadow_lg()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .flx("voice.incoming-call-ui")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(AppIcon::PhoneFill)
                                .with_size(px(16.))
                                .text_color(theme.status_online),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Incoming call")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.foreground)
                                .child(call.caller_name.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Voice call")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .child(
                            div()
                                .debug_selector(|| "incoming-call-reject".to_owned())
                                .flx("voice.incoming-call-ui.action-button.reject")
                                .child(
                                    Button::new("incoming-call-reject")
                                        .danger()
                                        .small()
                                        .label(l10n::tr("Reject"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.reject_incoming_call(channel_id, cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "incoming-call-accept".to_owned())
                                .flx("voice.incoming-call-ui.action-button.accept")
                                .child(
                                    Button::new("incoming-call-accept")
                                        .primary()
                                        .small()
                                        .label(l10n::tr("Accept"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.accept_incoming_call(channel_id, cx);
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "incoming-call-ignore".to_owned())
                        .flx("voice.incoming-call-ui.action-button.ignore")
                        .child(
                            Button::new("incoming-call-ignore")
                                .ghost()
                                .small()
                                .label(l10n::tr("Ignore"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ignore_incoming_call(channel_id, cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
}
