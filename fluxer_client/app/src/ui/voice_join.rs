//! Body of a voice channel that is selected but not joined (`VoiceChannelJoinEmptyState` in
//! `GuildChannelView.tsx`, `ChannelIndexPage.module.css` `.voiceJoinEmpty*`): a black pane with a
//! gradient icon mark, the channel name and a `Join voice channel` button.

use fluxer_client_core::state::{ChannelE2eeStatus, Snowflake, bits};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, Window, div, linear_color_stop, linear_gradient, prelude::*, px, rgba,
};

use crate::client_view::ClientView;
use crate::css_generated::voice_e2ee_indicator as e2ee_css;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::{CssStyleExt as _, Theme};
use crate::ui::l10n;

/// `clamp(3rem, 11cqh, 4.25rem)` of the pane height, in px.
pub fn mark_size(pane_height: f32) -> f32 {
    (pane_height * 0.11).clamp(48., 68.)
}

/// `clamp(1.15rem, 5.2cqh, 1.75rem)` of the pane height, in px.
pub fn title_size(pane_height: f32) -> f32 {
    (pane_height * 0.052).clamp(18.4, 28.)
}

/// Metrics for the join empty state at default zoom, including the official
/// `@container (max-height: 260px)` overrides (`ChannelIndexPage.module.css`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JoinEmptyMetrics {
    pub mark: f32,
    pub title: f32,
    pub pad: f32,
    pub gap: f32,
}

pub fn empty_state_metrics(pane_height: f32) -> JoinEmptyMetrics {
    if pane_height <= 260. {
        JoinEmptyMetrics { mark: 40., title: 16., pad: 12., gap: 12. }
    } else {
        JoinEmptyMetrics {
            mark: mark_size(pane_height),
            title: title_size(pane_height),
            pad: (pane_height * 0.05).clamp(20., 32.),
            gap: 16.,
        }
    }
}

impl ClientView {
    /// Sidebar click on a voice channel: reopen the stage when already connected there, otherwise
    /// show the join screen (the official client selects the channel; joining is the button).
    pub(crate) fn preview_voice_channel(&mut self, channel_id: Snowflake, cx: &mut Context<Self>) {
        let connected_here = self.voice.channel_id == Some(channel_id)
            && self.voice.state != crate::backend::voice::VoiceConnectionState::Disconnected;
        if connected_here {
            self.voice_join_preview = None;
            self.join_voice_channel(channel_id, cx);
            return;
        }
        self.voice_stage_open = false;
        self.voice_join_preview = Some(channel_id);
        cx.notify();
    }

    /// Sidebar click on a voice channel (official `ChannelItem.handleClick` and `handleDoubleClick`).
    /// With "Require double-click" off, a single click on a channel that is not connected joins it
    /// (behind the confirm modal when enabled); with it on, a single click shows the join screen and
    /// the double-click joins without the modal. Connected channels reopen the stage.
    #[inline(never)]
    pub(crate) fn voice_channel_row_clicked(
        &mut self,
        channel_id: Snowflake,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connected_here = self.voice.channel_id == Some(channel_id)
            && self.voice.state != crate::backend::voice::VoiceConnectionState::Disconnected;
        let raw = self.backend.state().user_settings.raw.clone();
        let double_click =
            fluxer_client_core::rest::UserSettingsPatch::voice_channel_join_requires_double_click(&raw);
        if connected_here || (double_click && click_count < 2) {
            self.preview_voice_channel(channel_id, cx);
        } else if double_click {
            self.join_voice_channel(channel_id, cx);
        } else {
            let confirm = fluxer_client_core::rest::UserSettingsPatch::confirm_before_joining_voice_channels(&raw)
                && self.backend.state().channels.get(&channel_id).is_some_and(|c| c.guild_id.is_some());
            if confirm {
                self.confirm_join_voice_channel(channel_id, window, cx);
            } else {
                self.join_voice_channel(channel_id, cx);
            }
        }
    }

    /// Official `usePendingVoiceConnection` confirm modal ("Join voice channel").
    #[inline(never)]
    fn confirm_join_voice_channel(&mut self, channel_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        let description = l10n::tr("Are you sure you want to join this voice channel?");
        window.open_alert_dialog(cx, move |alert, window, _| {
            let view = view.clone();
            alert
                .confirm()
                .margin_top(crate::ui::alert_center::alert_margin_top(window, &description, 0.0))
                .title(l10n::tr("Join voice channel"))
                .description(description.clone())
                .ok_text(l10n::tr("Join voice channel"))
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |v, cx| v.join_voice_channel(channel_id, cx));
                    true
                })
        });
    }
}

/// Official `VoiceE2EEIndicator`: a centred status line under the join button (or DM call controls),
/// green when every participant is `e2ee_capable`, red when an unsupported one is connected, absent otherwise.
/// TODO(backlog): the P2P variant is not ported.
#[inline(never)]
pub(crate) fn e2ee_indicator(status: ChannelE2eeStatus, call_variant: bool, theme: &Theme) -> Option<AnyElement> {
    let (text, flx, selector) = match (status, call_variant) {
        (ChannelE2eeStatus::None, _) => return None,
        (ChannelE2eeStatus::Encrypted, false) => (
            l10n::tr("Microphone, camera, and screen share content are end-to-end encrypted."),
            "voice.voice-e2ee-indicator.encrypted.voice_channel",
            "voice-e2ee-indicator",
        ),
        (ChannelE2eeStatus::Broken, false) => (
            l10n::tr("End-to-end encryption is unavailable because an unsupported participant is in this voice channel."),
            "voice.voice-e2ee-indicator.broken.voice_channel",
            "voice-e2ee-indicator",
        ),
        (ChannelE2eeStatus::Encrypted, true) => (
            l10n::tr("This call is end-to-end encrypted."),
            "voice.voice-e2ee-indicator.encrypted.call",
            "dm-call-e2ee-indicator",
        ),
        (ChannelE2eeStatus::Broken, true) => (
            l10n::tr("End-to-end encryption is unavailable because an unsupported participant is in this call."),
            "voice.voice-e2ee-indicator.broken.call",
            "dm-call-e2ee-indicator",
        ),
    };
    let indicator = div().debug_selector(move || selector.to_owned()).flx(flx).child(text);
    let indicator = match status {
        ChannelE2eeStatus::Encrypted => indicator.css(e2ee_css::apply_indicator_encrypted, theme),
        ChannelE2eeStatus::Broken => indicator.css(e2ee_css::apply_indicator_broken, theme),
        ChannelE2eeStatus::None => return None,
    };
    Some(indicator.into_any_element())
}

/// Header (channel glyph and name) plus the join pane.
pub fn render(
    view: &ClientView,
    channel_id: Snowflake,
    window: &Window,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let (name, locked, e2ee) = {
        let state = view.backend.state();
        let channel = state.channels.get(&channel_id);
        let name = channel.and_then(|c| c.name.clone()).unwrap_or_default();
        let locked =
            channel.is_some_and(|c| c.guild_id.is_some()) && state.channel_permissions(channel_id) & bits::CONNECT == 0;
        let e2ee = channel
            .and_then(|c| c.guild_id)
            .map_or(ChannelE2eeStatus::None, |guild_id| state.channel_e2ee_status(guild_id, channel_id));
        (name, locked, e2ee)
    };
    // The pane is the window minus the title bar and channel header.
    let pane_height = (f32::from(window.viewport_size().height) - 32. - theme.sizes.header_height).max(200.);
    let metrics = empty_state_metrics(pane_height);
    let mark = metrics.mark;
    let title = metrics.title;

    let header = div()
        .h(px(theme.sizes.header_height))
        .mr(px(-1.))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(theme.rem(0.5))
        .px(theme.rem(1.0))
        .bg(theme.background_secondary_lighter)
        .border_b(theme.rem(0.0625))
        .border_color(theme.user_area_divider)
        .child(
            Icon::new(AppIcon::SpeakerHigh)
                .with_size(theme.rem(1.25))
                .text_color(theme.muted_foreground),
        )
        .child(div().font_weight(FontWeight::BOLD).text_color(theme.foreground).truncate().child(name.clone()));

    let mut join = Button::new("voice-join-btn")
        .primary()
        .label(l10n::tr("Join voice channel"))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.voice_join_preview = None;
            this.join_voice_channel(channel_id, cx);
        }));
    if locked {
        join = join
            .disabled(true)
            .tooltip(l10n::tr("You don't have permission to join this voice channel"));
    }

    let content = div()
        .max_w(theme.rem(28.0))
        .p(theme.scaled_px(metrics.pad))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(theme.scaled_px(metrics.gap))
        .child(
            div()
                .debug_selector(|| "voice-join-mark".to_owned())
                .size(theme.scaled_px(mark))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border(theme.rem(0.0625))
                .border_color(Hsla::white().opacity(0.2))
                .bg(Hsla::white().opacity(0.06))
                .shadow(vec![
                    gpui_kit::BoxShadow {
                        color: Hsla::white().opacity(0.18),
                        offset: gpui_kit::point(px(0.), theme.rem(0.0625)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: true,
                    },
                    gpui_kit::BoxShadow {
                        color: gpui_kit::black().opacity(0.32),
                        offset: gpui_kit::point(px(0.), theme.rem(1.125)),
                        blur_radius: theme.rem(3.25),
                        spread_radius: px(0.),
                        inset: false,
                    },
                ])
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_full()
                        .bg(linear_gradient(
                            135.,
                            linear_color_stop(rgba(0x76d0ff47), 0.),
                            linear_color_stop(rgba(0x8274ff2e), 1.),
                        )),
                )
                .child(
                    Icon::new(AppIcon::SpeakerHigh)
                        .with_size(theme.scaled_px(mark * 0.62))
                        .text_color(Hsla::white().opacity(0.9)),
                ),
        )
        .child(
            div()
                .debug_selector(|| "voice-join-title".to_owned())
                .max_w_full()
                .text_size(theme.scaled_px(title))
                .line_height(theme.scaled_px(title * 1.18))
                .font_weight(FontWeight::BOLD)
                .text_color(Hsla::white().opacity(0.92))
                .truncate()
                .child(name),
        )
        .child(div().debug_selector(|| "voice-join-button".to_owned()).flx("voice.voice-join.join-button").child(join))
        .children(e2ee_indicator(e2ee, false, theme));

    div()
        .debug_selector(|| "voice-join-screen".to_owned())
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .bg(gpui_kit::black())
                .child(content),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_and_title_follow_official_clamps() {
        assert_eq!(mark_size(768.), 68.);
        assert_eq!(mark_size(300.), 48.);
        assert_eq!(title_size(768.), 28.);
        assert_eq!(title_size(100.), 18.4);
    }

    #[test]
    fn small_pane_uses_container_query_overrides() {
        let small = empty_state_metrics(260.);
        assert_eq!((small.mark, small.title, small.pad, small.gap), (40., 16., 12., 12.));
        let normal = empty_state_metrics(261.);
        assert_eq!((normal.mark, normal.title, normal.pad, normal.gap), (48., 18.4, 20., 16.));
    }
}
