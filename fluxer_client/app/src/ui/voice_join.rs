//! Body of a voice channel that is selected but not joined (`VoiceChannelJoinEmptyState` in
//! `GuildChannelView.tsx`, `ChannelIndexPage.module.css` `.voiceJoinEmpty*`): a black pane with a
//! gradient icon mark, the channel name and a `Join voice channel` button.

use fluxer_client_core::state::{Snowflake, bits};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, FontWeight, Window, div, linear_color_stop, linear_gradient, prelude::*, px, rgba,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;

/// `clamp(3rem, 11cqh, 4.25rem)` of the pane height, in px.
pub fn mark_size(pane_height: f32) -> f32 {
    (pane_height * 0.11).clamp(48., 68.)
}

/// `clamp(1.15rem, 5.2cqh, 1.75rem)` of the pane height, in px.
pub fn title_size(pane_height: f32) -> f32 {
    (pane_height * 0.052).clamp(18.4, 28.)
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
}

/// Header (channel glyph and name) plus the join pane.
pub fn render(
    view: &ClientView,
    channel_id: Snowflake,
    window: &Window,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let (name, locked) = {
        let state = view.backend.state();
        let channel = state.channels.get(&channel_id);
        let name = channel.and_then(|c| c.name.clone()).unwrap_or_default();
        let locked =
            channel.is_some_and(|c| c.guild_id.is_some()) && state.channel_permissions(channel_id) & bits::CONNECT == 0;
        (name, locked)
    };
    // The pane is the window minus the title bar and channel header.
    let pane_height = (f32::from(window.viewport_size().height) - 32. - theme.sizes.header_height).max(200.);
    let mark = mark_size(pane_height);
    let title = title_size(pane_height);

    let header = div()
        .h(px(theme.sizes.header_height))
        .mr(px(-1.))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .px_4()
        .bg(theme.background_secondary_lighter)
        .border_b_1()
        .border_color(theme.user_area_divider)
        .child(Icon::new(AppIcon::SpeakerHigh).with_size(px(20.)).text_color(theme.muted_foreground))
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
        .max_w(px(448.))
        .p(px((pane_height * 0.05).clamp(20., 32.)))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(16.))
        .child(
            div()
                .debug_selector(|| "voice-join-mark".to_owned())
                .size(px(mark))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(rgba(0xffffff33))
                .bg(linear_gradient(
                    135.,
                    linear_color_stop(rgba(0x76d0ff47), 0.),
                    linear_color_stop(rgba(0x8274ff2e), 1.),
                ))
                .child(Icon::new(AppIcon::SpeakerHigh).with_size(px(mark * 0.62)).text_color(rgba(0xf8faffe6))),
        )
        .child(
            div()
                .debug_selector(|| "voice-join-title".to_owned())
                .max_w_full()
                .text_size(px(title))
                .line_height(px(title * 1.18))
                .font_weight(FontWeight::BOLD)
                .text_color(rgba(0xf8faffeb))
                .truncate()
                .child(name),
        )
        .child(div().debug_selector(|| "voice-join-button".to_owned()).flx("voice.voice-join.join-button").child(join));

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
}
