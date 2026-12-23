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

struct DmCallUser {
    user_id: Snowflake,
    display_name: SharedString,
    avatar_url: Option<SharedString>,
    muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallControlsVariant {
    Incoming,
    Join,
    Connecting,
    InCall,
}

/// Renders the in-channel DM / group DM call header surface (participants/ringing row + call controls).
pub fn render_dm_call_surface(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Option<AnyElement> {
    use std::collections::BTreeSet;
    use fluxer_client_core::state::ChannelKind;
    use gpui_kit::MouseButton;
    use crate::backend::voice::VoiceConnectionState;
    use crate::ui::avatar::{AvatarSpec, render_avatar};
    use crate::ui::voice_panel::{VoiceMenuKind, open_context_menu};
    use crate::view_model::Place;

    if view.place != Place::Home {
        return None;
    }
    let channel_id = view.selected_channel?;
    let members = view.voice.members_in_channel(channel_id);
    let is_this_channel = view.voice.channel_id == Some(channel_id);
    let is_connected = is_this_channel && view.voice.state == VoiceConnectionState::Connected;
    let is_connecting = is_this_channel
        && matches!(
            view.voice.state,
            VoiceConnectionState::Connecting | VoiceConnectionState::Reconnecting
        );
    let is_active_voice = is_connected || is_connecting;

    let (me, connected_users, ringing_users, unrung_recipients, me_is_ringing) = {
        let state = view.backend.state();
        let ch = state.channels.get(&channel_id)?;
        if !matches!(ch.kind, ChannelKind::Dm | ChannelKind::GroupDm) {
            return None;
        }
        let call = state.calls.get(&channel_id);
        if call.is_none() && members.is_empty() && !is_active_voice {
            return None;
        }

        let me = state.current_user_id();
        let media = view.backend.media();
        let resolve = |uid: Snowflake, muted: bool| {
            let user = state
                .users
                .get(&uid)
                .or_else(|| ch.recipients.iter().find(|u| u.id == uid))
                .or_else(|| state.current_user.as_ref().filter(|u| u.id == uid));
            let display_name: SharedString = user
                .map(|u| u.display_name().to_owned())
                .unwrap_or_else(|| uid.to_string())
                .into();
            let avatar_url = media
                .and_then(|m| user.and_then(|u| crate::view_model::avatar_url(m, u)))
                .map(Into::into);
            DmCallUser {
                user_id: uid,
                display_name,
                avatar_url,
                muted,
            }
        };

        let mut connected_ids = BTreeSet::new();
        let mut connected_users = Vec::new();
        for m in &members {
            if connected_ids.insert(m.user_id) {
                connected_users.push(resolve(m.user_id, m.self_mute || m.mute));
            }
        }

        let ringing_ids = call.map(|c| c.ringing.as_slice()).unwrap_or(&[]);
        let mut ringing_set = BTreeSet::new();
        let mut ringing_users = Vec::new();
        for &uid in ringing_ids {
            if !connected_ids.contains(&uid) && ringing_set.insert(uid) {
                ringing_users.push(resolve(uid, false));
            }
        }

        let mut unrung_recipients = Vec::new();
        if is_connected {
            for recipient in &ch.recipients {
                let uid = recipient.id;
                if Some(uid) != me && !connected_ids.contains(&uid) && !ringing_set.contains(&uid) {
                    unrung_recipients.push(resolve(uid, false));
                }
            }
        }

        let me_is_ringing = me.is_some_and(|uid| ringing_ids.contains(&uid))
            && !view.ignored_incoming_calls.contains(&channel_id);

        (me, connected_users, ringing_users, unrung_recipients, me_is_ringing)
    };

    let variant = if is_connected {
        CallControlsVariant::InCall
    } else if is_connecting {
        CallControlsVariant::Connecting
    } else if me_is_ringing {
        CallControlsVariant::Incoming
    } else {
        CallControlsVariant::Join
    };

    let has_participants_row =
        !connected_users.is_empty() || !ringing_users.is_empty() || !unrung_recipients.is_empty();
    let self_mute = view.voice.self_mute;

    let mut root = div()
        .id("dm-call-surface")
        .debug_selector(|| "dm-call-surface".to_owned())
        .w_full()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .flex()
        .flex_col()
        .items_center()
        .gap_3()
        .flx("channel.dm-channel-view.call-surface");

    if has_participants_row {
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .justify_center()
            .gap_4()
            .flx("channel.dm-channel-view.call-participants-row");

        for user in connected_users {
            let uid = user.user_id;
            let avatar = render_avatar(
                AvatarSpec {
                    user_id: uid,
                    avatar_url: user.avatar_url,
                    display_name: user.display_name.clone(),
                    size: 40.,
                    status: None,
                    status_border_bg: None,
                },
                theme,
            );
            row = row.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(SharedString::from(format!("dm-call-participant-{uid}")))
                            .debug_selector(move || format!("dm-call-participant-{uid}"))
                            .rounded_full()
                            .p(px(2.))
                            .border_2()
                            .border_color(theme.status_online)
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Right,
                                open_context_menu(VoiceMenuKind::ParticipantAvatar(uid), cx),
                            )
                            .flx("channel.dm-channel-view.call-participant.connected")
                            .child(avatar),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(user.display_name),
                            )
                            .when(user.muted, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.danger)
                                        .child(l10n::tr("Muted")),
                                )
                            }),
                    ),
            );
        }

        for user in ringing_users {
            let uid = user.user_id;
            let avatar = render_avatar(
                AvatarSpec {
                    user_id: uid,
                    avatar_url: user.avatar_url,
                    display_name: user.display_name.clone(),
                    size: 40.,
                    status: None,
                    status_border_bg: None,
                },
                theme,
            );
            let show_stop_ring = is_connected && Some(uid) != me;
            row = row.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(SharedString::from(format!("dm-call-ringing-{uid}")))
                            .debug_selector(move || format!("dm-call-ringing-{uid}"))
                            .rounded_full()
                            .p(px(2.))
                            .border_2()
                            .border_color(theme.accent)
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Right,
                                open_context_menu(VoiceMenuKind::ParticipantAvatar(uid), cx),
                            )
                            .flx("channel.dm-channel-view.call-participant.ringing")
                            .child(avatar),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(user.display_name),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.accent)
                            .child(l10n::tr("Ringing...")),
                    )
                    .when(show_stop_ring, |d| {
                        d.child(
                            div()
                                .debug_selector(move || format!("dm-call-ring-toggle-{uid}"))
                                .flx("channel.dm-channel-view.call-participant.ring-toggle")
                                .child(
                                    Button::new(SharedString::from(format!("dm-call-ring-toggle-{uid}")))
                                        .ghost()
                                        .small()
                                        .label(l10n::tr("Stop ringing"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.stop_ringing_dm_user(channel_id, uid, cx);
                                        })),
                                ),
                        )
                    }),
            );
        }

        for user in unrung_recipients {
            let uid = user.user_id;
            let avatar = render_avatar(
                AvatarSpec {
                    user_id: uid,
                    avatar_url: user.avatar_url,
                    display_name: user.display_name.clone(),
                    size: 40.,
                    status: None,
                    status_border_bg: None,
                },
                theme,
            );
            row = row.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(SharedString::from(format!("dm-call-recipient-{uid}")))
                            .debug_selector(move || format!("dm-call-recipient-{uid}"))
                            .rounded_full()
                            .p(px(2.))
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Right,
                                open_context_menu(VoiceMenuKind::ParticipantAvatar(uid), cx),
                            )
                            .child(avatar),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(user.display_name),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("dm-call-ring-toggle-{uid}"))
                            .flx("channel.dm-channel-view.call-participant.ring-toggle")
                            .child(
                                Button::new(SharedString::from(format!("dm-call-ring-toggle-{uid}")))
                                    .ghost()
                                    .small()
                                    .label(l10n::tr("Ring"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.ring_dm_user(channel_id, uid, cx);
                                    })),
                            ),
                    ),
            );
        }

        root = root.child(row);
    }

    let controls = match variant {
        CallControlsVariant::Incoming => div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_2()
            .flx("channel.dm-channel-view.call-controls")
            .child(
                div()
                    .debug_selector(|| "dm-call-accept".to_owned())
                    .flx("channel.dm-channel-view.call-controls.accept")
                    .child(
                        Button::new("dm-call-accept")
                            .primary()
                            .small()
                            .label(l10n::tr("Accept"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.accept_incoming_call(channel_id, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "dm-call-reject".to_owned())
                    .flx("channel.dm-channel-view.call-controls.reject")
                    .child(
                        Button::new("dm-call-reject")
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
                    .debug_selector(|| "dm-call-ignore".to_owned())
                    .flx("channel.dm-channel-view.call-controls.ignore")
                    .child(
                        Button::new("dm-call-ignore")
                            .ghost()
                            .small()
                            .label(l10n::tr("Ignore"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ignore_incoming_call(channel_id, cx);
                            })),
                    ),
            ),
        CallControlsVariant::Join => div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_2()
            .flx("channel.dm-channel-view.call-controls")
            .child(
                div()
                    .debug_selector(|| "dm-call-join".to_owned())
                    .flx("channel.dm-channel-view.call-controls.join")
                    .child(
                        Button::new("dm-call-join")
                            .primary()
                            .small()
                            .label(l10n::tr("Join call"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.join_voice_channel(channel_id, cx);
                            })),
                    ),
            ),
        CallControlsVariant::Connecting => div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_3()
            .flx("channel.dm-channel-view.call-controls")
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(l10n::tr("Connecting...")),
            )
            .child(
                div()
                    .debug_selector(|| "dm-call-leave".to_owned())
                    .flx("channel.dm-channel-view.call-controls.leave")
                    .child(
                        Button::new("dm-call-leave")
                            .danger()
                            .small()
                            .label(l10n::tr("Leave"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.leave_voice_channel(cx);
                            })),
                    ),
            ),
        CallControlsVariant::InCall => div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_2()
            .flx("channel.dm-channel-view.call-controls")
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.status_online)
                    .child(l10n::tr("In call")),
            )
            .child(
                div()
                    .debug_selector(|| "dm-call-mute".to_owned())
                    .flx("channel.dm-channel-view.call-controls.mute")
                    .child(
                        Button::new("dm-call-mute")
                            .ghost()
                            .small()
                            .label(if self_mute {
                                l10n::tr("Unmute")
                            } else {
                                l10n::tr("Mute")
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_voice_mute(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "dm-call-leave".to_owned())
                    .flx("channel.dm-channel-view.call-controls.leave")
                    .child(
                        Button::new("dm-call-leave")
                            .danger()
                            .small()
                            .label(l10n::tr("Leave"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.leave_voice_channel(cx);
                            })),
                    ),
            ),
    };

    let dm_e2ee_banner = (variant != CallControlsVariant::InCall)
        .then(|| view.backend.state().dm_call_e2ee_status(channel_id))
        .and_then(|status| crate::ui::voice_join::e2ee_indicator(status, true, theme));

    Some(root.child(controls).children(dm_e2ee_banner).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Backend;
    use crate::tests::{draw, offline_rest, open_client, runtime};
    use crate::view_model::Place;
    use fluxer_client_core::Dispatch;
    use serde_json::json;

    #[gpui_kit::test]
    fn dm_call_e2ee_indicator_tracks_participants(cx: &mut gpui_kit::TestAppContext) {
        let rt = runtime();
        let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "dm-e2ee",
                "user": { "id": "1", "username": "me" },
                "private_channels": [{
                    "id": "50",
                    "type": 1,
                    "recipients": [{ "id": "2", "username": "peer" }]
                }],
            }),
        });
        let (view, vcx) = open_client(cx, backend, events);
        view.update(vcx, |v, cx| {
            v.place = Place::Home;
            v.selected_channel = Some(Snowflake(50));
            cx.notify();
        });
        draw(vcx);
        assert!(vcx.debug_bounds("dm-call-e2ee-indicator").is_none());

        view.update(vcx, |v, cx| {
            v.backend.state().apply(&Dispatch {
                t: "CALL_CREATE".to_owned(),
                s: 2,
                d: json!({ "channel_id": "50", "ringing": ["1"] }),
            });
            v.backend.state().apply(&Dispatch {
                t: "VOICE_STATE_UPDATE".to_owned(),
                s: 3,
                d: json!({ "user_id": "2", "connection_id": "p", "channel_id": "50", "e2ee_capable": true }),
            });
            cx.notify();
        });
        draw(vcx);
        assert!(vcx.debug_bounds("dm-call-e2ee-indicator").is_some());

        view.update(vcx, |v, cx| {
            v.backend.state().apply(&Dispatch {
                t: "VOICE_STATE_UPDATE".to_owned(),
                s: 4,
                d: json!({ "user_id": "3", "connection_id": "u", "channel_id": "50", "e2ee_capable": false }),
            });
            cx.notify();
        });
        draw(vcx);
        assert!(vcx.debug_bounds("dm-call-e2ee-indicator").is_some());
    }
}
