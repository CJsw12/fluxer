//! Headless tests for the core29 menus: textarea right-click, user-area
//! microphone/speaker menus, channel list and category menus, DM close.

use fluxer_client_core::Dispatch;
use fluxer_client_core::state::Snowflake;
use gpui_kit::component::input::InputContent;
use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, point, px};
use serde_json::json;

use crate::backend::{Backend, GroupDmCall, lock_sent};
use crate::client_view::ClientView;
use crate::tests::{draw, offline_rest, open_client, runtime};
use crate::ui::overlay::Overlay;
use crate::ui::sidebar_menus::{SidebarContextMenu, SidebarMenuKind};
use crate::view_model::Place;

const GUILD: Snowflake = Snowflake(1);

fn ready() -> Dispatch {
    Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "core29",
            "user": {"id":"100","username":"me"},
            "guilds": [{
                "id":"1", "properties":{"name":"Community","owner_id":"100"},
                "roles":[{"id":"1","name":"@everyone","permissions":"0"}],
                "channels":[
                    {"id":"15","type":4,"name":"Text","position":0},
                    {"id":"11","type":0,"name":"markdown","parent_id":"15","position":1}
                ],
                "members":[{"user":{"id":"100","username":"me"},"roles":[]}]
            }],
            "private_channels": [
                {"id":"31","type":1,"last_message_id":"231"},
                {"id":"32","type":3,"last_message_id":"232"}
            ]
        }),
    }
}

fn open_guild(
    cx: &mut TestAppContext,
) -> (tokio::runtime::Runtime, Backend, gpui_kit::Entity<ClientView>, &mut VisualTestContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    assert!(!backend.state().apply(&ready()).is_empty());
    let (view, cx) = open_client(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.select_place(Place::Guild(GUILD), cx));
    cx.run_until_parked();
    draw(cx);
    (rt, backend, view, cx)
}

fn show_menu(view: &gpui_kit::Entity<ClientView>, kind: SidebarMenuKind, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        v.sidebar_context_menu = Some(SidebarContextMenu { kind, anchor: point(px(300.), px(200.)), category_id: None });
        cx.notify();
    });
    draw(cx);
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let target = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn")).center();
    cx.simulate_click(target, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
}

#[gpui_kit::test]
fn composer_menu_selects_all_and_copies_the_text(cx: &mut TestAppContext) {
    let mut sub = cx.clone();
    let (_rt, _backend, view, cx) = open_guild(&mut sub);
    view.update_in(cx, |v, window, cx| {
        v.composer.update(cx, |s, cx| s.set_value(InputContent::new("hello menu"), window, cx));
    });
    cx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".to_owned())));
    show_menu(&view, SidebarMenuKind::Composer, cx);
    assert!(cx.debug_bounds("composer-menu-paste").is_some());
    click("composer-menu-select-all", cx);
    assert!(view.read_with(cx, |v, _| v.sidebar_context_menu.is_none()), "an item closes the menu");
    show_menu(&view, SidebarMenuKind::Composer, cx);
    click("composer-menu-copy", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("hello menu"));
}

#[gpui_kit::test]
fn voice_menus_pick_devices_and_volume(cx: &mut TestAppContext) {
    let mut sub = cx.clone();
    let (_rt, _backend, view, cx) = open_guild(&mut sub);
    view.update(cx, |v, _| {
        v.audio_devices.input_devices = vec!["Mic A".to_owned(), "Mic B".to_owned()];
        v.audio_devices.output_devices = vec!["Speakers".to_owned()];
    });
    show_menu(&view, SidebarMenuKind::VoiceInput, cx);
    click("voice-menu-input-device-2", cx);
    assert_eq!(view.read_with(cx, |v, _| v.prefs.data.voice_input_device.clone()).as_deref(), Some("Mic B"));
    show_menu(&view, SidebarMenuKind::VoiceInput, cx);
    click("voice-menu-input-device-0", cx);
    assert_eq!(view.read_with(cx, |v, _| v.prefs.data.voice_input_device.clone()), None, "Default clears the device");
    show_menu(&view, SidebarMenuKind::VoiceOutput, cx);
    click("voice-menu-volume-150", cx);
    assert_eq!(view.read_with(cx, |v, _| v.prefs.data.voice_output_volume), 150);
    assert!(view.read_with(cx, |v, _| v.sidebar_context_menu.is_some()), "volume keeps the menu open");
    click("voice-menu-output-device-1", cx);
    assert_eq!(view.read_with(cx, |v, _| v.prefs.data.voice_output_device.clone()).as_deref(), Some("Speakers"));
}

#[gpui_kit::test]
fn channel_list_and_category_menus_open_the_existing_modals(cx: &mut TestAppContext) {
    let mut sub = cx.clone();
    let (_rt, _backend, view, cx) = open_guild(&mut sub);
    show_menu(&view, SidebarMenuKind::ChannelList(GUILD), cx);
    click("channel-list-menu-create-category", cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::CreateChannel(_))));
    view.update_in(cx, |v, window, cx| v.close_overlay(window, cx));
    show_menu(&view, SidebarMenuKind::ChannelList(GUILD), cx);
    click("channel-list-menu-create-channel", cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::CreateChannel(_))));
    view.update_in(cx, |v, window, cx| v.close_overlay(window, cx));
    show_menu(&view, SidebarMenuKind::ChannelList(GUILD), cx);
    click("channel-list-menu-hide-muted", cx);
    assert!(view.read_with(cx, |v, _| v.backend.state().guild_hides_muted_channels(GUILD)));
    show_menu(&view, SidebarMenuKind::Category(Snowflake(15)), cx);
    click("category-menu-edit", cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::EditChannel(_))));
}

#[gpui_kit::test]
fn dm_close_leaves_a_dm_and_asks_before_leaving_a_group(cx: &mut TestAppContext) {
    let mut sub = cx.clone();
    let (_rt, backend, view, cx) = open_guild(&mut sub);
    view.update_in(cx, |v, window, cx| v.close_dm_channel(Snowflake(31), false, window, cx));
    assert_eq!(*lock_sent(&backend.sent_group_dm), vec![GroupDmCall::Leave { channel_id: Snowflake(31), silent: false }]);
    view.update_in(cx, |v, window, cx| v.close_dm_channel(Snowflake(32), true, window, cx));
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::LeaveGroupDm(_))));
    assert_eq!(lock_sent(&backend.sent_group_dm).len(), 1, "a group only leaves after the confirmation");
}

#[gpui_kit::test]
fn escape_closes_the_composer_menu_while_the_composer_is_focused(cx: &mut TestAppContext) {
    let mut sub = cx.clone();
    let (_rt, _backend, view, cx) = open_guild(&mut sub);
    crate::tests::focus_composer(&view, cx);
    show_menu(&view, SidebarMenuKind::Composer, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.sidebar_context_menu.is_none()));
}

#[gpui_kit::test]
fn guild_context_menu_hides_without_unread_and_marks_read_when_unread(cx: &mut TestAppContext) {
    let mut sub = cx.clone();
    let (_rt, backend, view, cx) = open_guild(&mut sub);
    // Mark guild read first so there is no unread.
    view.update(cx, |v, cx| v.mark_guild_read_by_id(GUILD, cx));
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.guild_has_unread(GUILD)));
    show_menu(&view, SidebarMenuKind::Guild(GUILD), cx);
    assert!(
        cx.debug_bounds("guild-menu-mark-read").is_none(),
        "official GuildMenuData hides Mark as read when guild has no unread"
    );

    // Inject an unread message into a channel of GUILD (with an older read_state so it's unread).
    {
        let mut st = backend.state();
        st.apply(&Dispatch {
            t: "MESSAGE_CREATE".to_owned(),
            s: 2,
            d: json!({
                "id": "1450000000000000001",
                "channel_id": "11",
                "guild_id": "1",
                "author": {"id": "200", "username": "other"},
                "content": "unread ping",
                "timestamp": "2026-12-01T10:00:00.000Z"
            }),
        });
    }
    view.update(cx, |v, cx| v.refresh(cx));
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.guild_has_unread(GUILD)));
    show_menu(&view, SidebarMenuKind::Guild(GUILD), cx);
    assert!(cx.debug_bounds("guild-menu-mark-read").is_some(), "Mark as read should appear when guild has unread");
    click("guild-menu-mark-read", cx);
    assert!(view.read_with(cx, |v, _| v.sidebar_context_menu.is_none()));
    assert!(!view.read_with(cx, |v, _| v.guild_has_unread(GUILD)));
}

#[gpui_kit::test]
fn guild_context_menu_always_opens_with_official_rows_and_timed_mute(cx: &mut TestAppContext) {
    let mut sub = cx.clone();
    let (_rt, backend, view, cx) = open_guild(&mut sub);
    view.update(cx, |v, cx| v.mark_guild_read_by_id(GUILD, cx));
    draw(cx);
    show_menu(&view, SidebarMenuKind::Guild(GUILD), cx);
    for id in [
        "guild-menu-notifications",
        "guild-menu-privacy",
        "guild-menu-edit-profile",
        "guild-menu-hide-muted",
        "guild-menu-copy-id",
        "guild-menu-mute",
    ] {
        assert!(cx.debug_bounds(id).is_some(), "{id} is shown even without unread");
    }
    assert!(cx.debug_bounds("guild-menu-mark-read").is_none());

    click("guild-menu-mute", cx);
    assert!(cx.debug_bounds("mute-duration-1h").is_some(), "the mute row opens the duration list");
    click("mute-duration-1h", cx);
    assert!(view.read_with(cx, |v, _| v.sidebar_context_menu.is_none()));
    let now = chrono::Utc::now().timestamp_millis();
    assert!(backend.state().is_guild_muted(Some(GUILD), now), "the guild is muted for a duration");
    assert!(!backend.state().is_guild_muted(Some(GUILD), now + 2 * 60 * 60 * 1000), "the mute expires after the chosen window");

    show_menu(&view, SidebarMenuKind::Guild(GUILD), cx);
    click("guild-menu-mute", cx);
    assert!(view.read_with(cx, |v, _| v.sidebar_context_menu.is_none()), "an active mute is cleared in one click");
}
