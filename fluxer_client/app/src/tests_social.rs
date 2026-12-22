//! Headless UI tests for Home Friends, Relationship actions, Join Guild,
//! and Leave Guild modals.

use fluxer_client_core::Dispatch;
use fluxer_client_core::state::{RelationshipKind, Snowflake, bits};
use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, point, px};
use serde_json::json;

use crate::backend::{AcceptedInvite, Backend, InvitePreview, SocialCall, UiEvent, lock_sent};
use crate::client_view::ClientView;
use crate::tests::{draw, focus_composer, offline_rest, open_client, runtime};
use crate::ui::friends::FriendsTab;
use crate::ui::overlay::Overlay;
use crate::view_model::Place;
use gpui_kit::{Focusable as _, component::WindowExt as _};

const ME: Snowflake = Snowflake(100);
const ALICE: Snowflake = Snowflake(201);
const BOB: Snowflake = Snowflake(202);
const CAROL: Snowflake = Snowflake(203);
const DAVE: Snowflake = Snowflake(204);
const EVE: Snowflake = Snowflake(205);

const DM_ALICE: Snowflake = Snowflake(301);
const GUILD_MEMBER: Snowflake = Snowflake(1);
const GUILD_OWNER: Snowflake = Snowflake(2);
const GUILD_MEMBER_CH: Snowflake = Snowflake(11);
const GUILD_OWNER_CH: Snowflake = Snowflake(21);
const GUILD_JOINED: Snowflake = Snowflake(3);
const GUILD_JOINED_CH: Snowflake = Snowflake(31);

fn social_ready() -> Dispatch {
    let perms = bits::VIEW_CHANNEL | bits::SEND_MESSAGES | bits::READ_MESSAGE_HISTORY;
    Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "s",
            "user": { "id": ME.to_string(), "username": "me", "discriminator": "0001" },
            "relationships": [
                {
                    "id": ALICE.to_string(),
                    "type": 1,
                    "user": { "id": ALICE.to_string(), "username": "alice", "global_name": "Alice", "discriminator": "0002" }
                },
                {
                    "id": BOB.to_string(),
                    "type": 1,
                    "user": { "id": BOB.to_string(), "username": "bob", "global_name": "Bob", "discriminator": "0003" }
                },
                {
                    "id": CAROL.to_string(),
                    "type": 3,
                    "user": { "id": CAROL.to_string(), "username": "carol", "global_name": "Carol", "discriminator": "0004" }
                },
                {
                    "id": DAVE.to_string(),
                    "type": 4,
                    "user": { "id": DAVE.to_string(), "username": "dave", "global_name": "Dave", "discriminator": "0005" }
                },
                {
                    "id": EVE.to_string(),
                    "type": 2,
                    "user": { "id": EVE.to_string(), "username": "eve", "global_name": "Eve", "discriminator": "0006" }
                }
            ],
            "presences": [
                { "user": { "id": ALICE.to_string() }, "status": "online" },
                { "user": { "id": BOB.to_string() }, "status": "offline" }
            ],
            "private_channels": [
                {
                    "id": DM_ALICE.to_string(),
                    "type": 1,
                    "recipients": [{ "id": ALICE.to_string(), "username": "alice", "global_name": "Alice" }]
                }
            ],
            "guilds": [
                {
                    "id": GUILD_MEMBER.to_string(),
                    "properties": { "name": "Community", "owner_id": "999" },
                    "roles": [{ "id": GUILD_MEMBER.to_string(), "name": "@everyone", "permissions": perms.to_string() }],
                    "channels": [{ "id": GUILD_MEMBER_CH.to_string(), "type": 0, "name": "general", "position": 0 }],
                    "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }]
                },
                {
                    "id": GUILD_OWNER.to_string(),
                    "properties": { "name": "Owned Place", "owner_id": ME.to_string() },
                    "roles": [{ "id": GUILD_OWNER.to_string(), "name": "@everyone", "permissions": perms.to_string() }],
                    "channels": [{ "id": GUILD_OWNER_CH.to_string(), "type": 0, "name": "owner-chat", "position": 0 }],
                    "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }]
                }
            ],
            "read_states": []
        }),
    }
}

fn open_social_fixture(
    cx: &mut TestAppContext,
) -> (tokio::runtime::Runtime, Backend, gpui_kit::Entity<ClientView>, &mut VisualTestContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&social_ready());
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.run_until_parked();
    draw(cx);
    (rt, backend, view, cx)
}

#[gpui_kit::test]
fn friends_surface_tabs_badges_and_add_friend(cx: &mut TestAppContext) {
    let (rt, backend, view, cx) = open_social_fixture(cx);

    view.read_with(cx, |v, _| {
        assert_eq!(v.place, Place::Home);
        assert_eq!(v.selected_channel, None);
        assert_eq!(v.pending_incoming, 1);
        let ids: Vec<_> = v.friend_rows.iter().map(|r| r.user_id).collect();
        assert_eq!(ids, vec![ALICE], "Online tab excludes offline friend Bob");
    });
    assert!(cx.debug_bounds("friends-tab-online").is_some());
    assert!(cx.debug_bounds("home-friends").is_some());

    // Switch across All / Pending / Blocked / AddFriend tabs
    view.update(cx, |v, cx| v.set_friends_tab(FriendsTab::All, cx));
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.friend_rows.iter().map(|r| r.user_id).collect::<Vec<_>>()),
        vec![ALICE, BOB]
    );

    view.update(cx, |v, cx| v.set_friends_tab(FriendsTab::Pending, cx));
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.friend_rows.iter().map(|r| r.user_id).collect::<Vec<_>>()),
        vec![CAROL, DAVE]
    );

    view.update(cx, |v, cx| v.set_friends_tab(FriendsTab::Blocked, cx));
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.friend_rows.iter().map(|r| r.user_id).collect::<Vec<_>>()),
        vec![EVE]
    );

    // Clicking into DM hides Friends; clicking "home-friends" brings it back
    view.update(cx, |v, cx| v.open_or_create_dm(ALICE, cx));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(view.read_with(cx, |v, _| v.selected_channel), Some(DM_ALICE));
    assert!(cx.debug_bounds("friends-tab-online").is_none());

    let home_friends = cx.debug_bounds("home-friends").expect("home-friends item drawn").center();
    cx.simulate_click(home_friends, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(view.read_with(cx, |v, _| (v.place, v.selected_channel)), (Place::Home, None));
    assert!(cx.debug_bounds("friends-tab-online").is_some());

    // Add friend tab: send tag + handle error vs success deferred input clear
    view.update(cx, |v, cx| v.set_friends_tab(FriendsTab::AddFriend, cx));
    cx.run_until_parked();
    draw(cx);
    let add_input = view.read_with(cx, |v, _| v.add_friend_input.clone());
    add_input.update_in(cx, |s, window, cx| s.set_value("charlie#0042", window, cx));
    cx.run_until_parked();
    draw(cx);
    let send_btn = cx.debug_bounds("friends-send-request").expect("send request button drawn").center();
    cx.simulate_click(send_btn, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        *lock_sent(&backend.sent_social),
        vec![SocialCall::SendFriendByTag {
            username: "charlie".to_owned(),
            discriminator: Some("0042".to_owned()),
        }]
    );

    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::FriendRequestSent {
                input: "charlie#0042".to_owned(),
                error: Some("User not found".to_owned()),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(add_input.read_with(cx, |s, _| s.value().to_string()), "charlie#0042");
    assert_eq!(
        view.read_with(cx, |v, _| v.friends_status.clone()),
        Some(Err("User not found".to_owned()))
    );

    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::FriendRequestSent {
                input: "charlie#0042".to_owned(),
                error: None,
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(add_input.read_with(cx, |s, _| s.value().to_string()), "");
    assert!(view.read_with(cx, |v, _| matches!(v.friends_status, Some(Ok(_)))));

    // Backend ActionFailed renders visibly inside Friends view (`friends-error`)
    view.update(cx, |v, cx| {
        v.handle_events(vec![UiEvent::ActionFailed { error: "Relation blocked".to_owned() }], cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("friends-error").is_some());
    drop(rt);
}

#[gpui_kit::test]
fn profile_block_escape_does_not_send_request(cx: &mut TestAppContext) {
    let (_rt, backend, view, cx) = open_social_fixture(cx);
    view.update_in(cx, |view, window, cx| {
        view.open_profile(ALICE, None, point(px(200.), px(200.)), window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    let block = cx.debug_bounds("profile-block-btn").unwrap().center();
    cx.simulate_click(block, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(lock_sent(&backend.sent_social).is_empty());

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(lock_sent(&backend.sent_social).is_empty());
}

#[gpui_kit::test]
fn relationship_actions_and_profile_popout_sync(cx: &mut TestAppContext) {
    let (rt, backend, view, cx) = open_social_fixture(cx);

    // Direct relationship calls + DM creation fallback for friend without DM
    view.update(cx, |v, cx| {
        v.open_or_create_dm(BOB, cx);
        v.backend.send_friend_request(Snowflake(777));
        v.backend.accept_friend_request(CAROL);
        v.backend.remove_relationship(DAVE);
        v.backend.block_user(ALICE);
    });
    cx.run_until_parked();
    assert_eq!(*lock_sent(&backend.opened_dms), vec![BOB]);
    assert_eq!(
        *lock_sent(&backend.sent_social),
        vec![
            SocialCall::SendFriendById(Snowflake(777)),
            SocialCall::AcceptFriend(CAROL),
            SocialCall::RemoveRelationship(DAVE),
            SocialCall::BlockUser(ALICE),
        ]
    );

    // Profile popout tracks live relationship state via refresh_open_profile
    view.update_in(cx, |v, window, cx| {
        v.open_profile(CAROL, None, point(px(200.), px(200.)), window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let Overlay::Profile(pop) = &v.overlay else { panic!("profile did not open") };
        assert_eq!(pop.card.relationship, Some(RelationshipKind::IncomingRequest));
    });

    backend.state().apply(&Dispatch {
        t: "RELATIONSHIP_ADD".to_owned(),
        s: 2,
        d: json!({ "id": CAROL.to_string(), "type": 1 }),
    });
    view.update(cx, |v, cx| v.handle_events(vec![UiEvent::StateChanged], cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let Overlay::Profile(pop) = &v.overlay else { panic!("profile closed") };
        assert_eq!(pop.card.relationship, Some(RelationshipKind::Friend));
    });

    backend.state().apply(&Dispatch {
        t: "RELATIONSHIP_REMOVE".to_owned(),
        s: 3,
        d: json!({ "id": CAROL.to_string() }),
    });
    view.update(cx, |v, cx| v.handle_events(vec![UiEvent::StateChanged], cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let Overlay::Profile(pop) = &v.overlay else { panic!("profile closed") };
        assert_eq!(pop.card.relationship, None);
    });
    drop(rt);
}

#[gpui_kit::test]
fn join_guild_shortcut_preview_accept_and_guild_create(cx: &mut TestAppContext) {
    let (rt, backend, view, cx) = open_social_fixture(cx);

    // Ctrl+Shift+N opens JoinGuild modal even from initial Friends screen (0px mounted composer focus)
    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-shift-n");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::JoinGuild(_))));

    // Escape closes JoinGuild modal and restores focus to composer
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    let composer_focused = cx.update(|window, cx| {
        view.read_with(cx, |v, cx| v.composer.read(cx).focus_handle(cx).is_focused(window))
    });
    assert!(composer_focused, "Escape on JoinGuild restores composer focus");
    cx.simulate_keystrokes("ctrl-shift-n");
    cx.run_until_parked();
    draw(cx);

    let input = view.read_with(cx, |v, _| {
        let Overlay::JoinGuild(modal) = &v.overlay else { panic!("join modal missing") };
        modal.input.clone()
    });
    input.update_in(cx, |s, window, cx| s.set_value("https://fluxer.app/invite/first-code?x=1", window, cx));
    view.update(cx, |v, cx| v.preview_join_invite(cx));
    cx.run_until_parked();
    assert_eq!(*lock_sent(&backend.sent_social), vec![SocialCall::FetchInvite("first-code".to_owned())]);
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::JoinGuild(m) if m.loading)));

    // Typing a new code emits `InputEvent::Change`, resets loading/preview, and ignores stale responses
    input.update_in(cx, |s, window, cx| s.set_value("", window, cx));
    cx.simulate_input("fluxer.gg/new-code");
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::InvitePreviewLoaded {
                code: "first-code".to_owned(),
                result: Ok(InvitePreview {
                    code: "first-code".to_owned(),
                    guild_name: "Stale Guild".to_owned(),
                    guild_id: Some(Snowflake(999)),
                    guild_icon: None,
                    channel_id: None,
                    channel_name: None,
                    member_count: None,
                    presence_count: None,
                    invites_disabled: false,
                    is_group_dm: false,
                }),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let Overlay::JoinGuild(modal) = &v.overlay else { panic!("join modal missing") };
        assert!(!modal.loading);
        assert_eq!(modal.preview, None);
    });

    // Preview new code and verify loading guard blocks duplicate accept while in flight
    view.update(cx, |v, cx| v.preview_join_invite(cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::InvitePreviewLoaded {
                code: "new-code".to_owned(),
                result: Ok(InvitePreview {
                    code: "new-code".to_owned(),
                    guild_name: "New Guild".to_owned(),
                    guild_id: Some(GUILD_JOINED),
                    guild_icon: None,
                    channel_id: None,
                    channel_name: Some("welcome".to_owned()),
                    member_count: Some(25),
                    presence_count: Some(4),
                    invites_disabled: false,
                    is_group_dm: false,
                }),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    draw(cx);
    view.read_with(cx, |v, _| {
        let Overlay::JoinGuild(modal) = &v.overlay else { panic!("join modal missing") };
        assert_eq!(modal.preview.as_ref().map(|p| p.guild_name.as_str()), Some("New Guild"));
    });

    let submit_btn = cx.debug_bounds("join-guild-submit").expect("join submit drawn").center();
    cx.simulate_click(submit_btn, Modifiers::default());
    cx.run_until_parked();
    view.update(cx, |v, cx| v.confirm_join_invite(cx));
    cx.run_until_parked();
    assert_eq!(
        *lock_sent(&backend.sent_social),
        vec![
            SocialCall::FetchInvite("first-code".to_owned()),
            SocialCall::FetchInvite("new-code".to_owned()),
            SocialCall::AcceptInvite("new-code".to_owned()),
        ]
    );

    // Stale InviteAccepted for superseded code must be ignored
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::InviteAccepted {
                code: "first-code".to_owned(),
                result: Ok(AcceptedInvite {
                    guild_id: Some(Snowflake(999)),
                    channel_id: None,
                }),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::JoinGuild(_))));
    assert_eq!(view.read_with(cx, |v, _| v.pending_joined_guild), None);

    // Matching accept closes modal and awaits GUILD_CREATE -> auto-switches into joined guild
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::InviteAccepted {
                code: "new-code".to_owned(),
                result: Ok(AcceptedInvite {
                    guild_id: Some(GUILD_JOINED),
                    channel_id: None,
                }),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert_eq!(view.read_with(cx, |v, _| v.pending_joined_guild), Some(GUILD_JOINED));

    let perms = bits::VIEW_CHANNEL | bits::SEND_MESSAGES | bits::READ_MESSAGE_HISTORY;
    backend.state().apply(&Dispatch {
        t: "GUILD_CREATE".to_owned(),
        s: 4,
        d: json!({
            "id": GUILD_JOINED.to_string(),
            "properties": { "name": "New Guild", "owner_id": "999" },
            "roles": [{ "id": GUILD_JOINED.to_string(), "name": "@everyone", "permissions": perms.to_string() }],
            "channels": [{ "id": GUILD_JOINED_CH.to_string(), "type": 0, "name": "welcome", "position": 0 }],
            "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }]
        }),
    });
    view.update(cx, |v, cx| v.handle_events(vec![UiEvent::StateChanged], cx));
    cx.run_until_parked();
    draw(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.pending_joined_guild, None);
        assert_eq!(v.place, Place::Guild(GUILD_JOINED));
        assert_eq!(v.selected_channel, Some(GUILD_JOINED_CH));
    });

    // Rail "+" button opens AddGuild landing modal -> "Join a community" opens JoinGuild
    view.update(cx, |v, cx| v.select_place(Place::Home, cx));
    cx.run_until_parked();
    draw(cx);
    let plus_btn = cx.debug_bounds("join-guild").expect("join-guild rail button drawn").center();
    cx.simulate_click(plus_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::AddGuild(_))));
    let join_card = cx.debug_bounds("add-guild-landing-join").expect("landing join button drawn").center();
    cx.simulate_click(join_card, Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::JoinGuild(_))));
    cx.simulate_input("gdm-code");
    cx.run_until_parked();
    view.update(cx, |v, cx| v.confirm_join_invite(cx));
    cx.run_until_parked();
    let group_dm = Snowflake(888);
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::InviteAccepted {
                code: "gdm-code".to_owned(),
                result: Ok(AcceptedInvite { guild_id: None, channel_id: Some(group_dm) }),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pending_joined_channel), Some(group_dm));
    backend.state().apply(&Dispatch {
        t: "CHANNEL_CREATE".to_owned(),
        s: 5,
        d: json!({ "id": group_dm.to_string(), "type": 3, "name": "Weekend Crew" }),
    });
    view.update(cx, |v, cx| v.handle_events(vec![UiEvent::StateChanged], cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| (v.place, v.selected_channel, v.pending_joined_channel)), (Place::Home, Some(group_dm), None));
    drop(rt);
}

#[gpui_kit::test]
fn leave_guild_non_owner_vs_owner(cx: &mut TestAppContext) {
    let (rt, backend, view, cx) = open_social_fixture(cx);
    let click_guild_leave = |cx: &mut VisualTestContext| {
        let menu_btn = cx.debug_bounds("guild-header-menu-btn").expect("guild menu trigger drawn").center();
        cx.simulate_click(menu_btn, Modifiers::default());
        cx.run_until_parked();
        draw(cx);
        let leave_btn = cx.debug_bounds("guild-popout-leave").expect("leave option shown for non-owner").center();
        cx.simulate_click(leave_btn, Modifiers::default());
        cx.run_until_parked();
        draw(cx);
    };

    // Non-owner guild exposes leave option in guild menu; Escape closes modal and restores composer focus
    view.update(cx, |v, cx| v.select_place(Place::Guild(GUILD_MEMBER), cx));
    cx.run_until_parked();
    draw(cx);
    focus_composer(&view, cx);
    assert!(!view.read_with(cx, |v, _| v.current_guild_is_owner()));
    assert!(cx.debug_bounds("leave-guild-btn").is_none());
    click_guild_leave(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::LeaveGuild(_))));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    let composer_focused = cx.update(|window, cx| {
        view.read_with(cx, |v, cx| v.composer.read(cx).focus_handle(cx).is_focused(window))
    });
    assert!(composer_focused, "Escape on LeaveGuild closes modal instead of composer");

    // Reopen and verify default delete_messages=false and password input hidden.
    click_guild_leave(cx);
    assert!(cx.debug_bounds("leave-guild-delete-messages").is_some());
    assert!(cx.debug_bounds("leave-guild-password").is_none());
    let confirm_btn = cx.debug_bounds("leave-guild-confirm").expect("leave confirm drawn").center();
    cx.simulate_click(confirm_btn, Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert_eq!(
        *lock_sent(&backend.sent_social),
        vec![SocialCall::LeaveGuild {
            guild_id: GUILD_MEMBER,
            delete_messages: false,
            has_password: false,
        }]
    );

    // Reopen, enable Delete my messages, type password, and Escape closes cleanly.
    click_guild_leave(cx);
    let toggle = cx.debug_bounds("leave-guild-delete-messages").expect("delete messages switch").center();
    cx.simulate_click(toggle, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("leave-guild-password").is_some(), "password field shown when toggle is on");
    let pw_bounds = cx.debug_bounds("leave-guild-password").unwrap().center();
    cx.simulate_click(pw_bounds, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_input("hunter2");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)), "Escape closes modal from password input");

    // Reopen: toggle resets to false and previous password is NOT retained.
    click_guild_leave(cx);
    assert!(cx.debug_bounds("leave-guild-password").is_none());
    let toggle = cx.debug_bounds("leave-guild-delete-messages").unwrap().center();
    cx.simulate_click(toggle, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let pw_val = view.read_with(cx, |v, cx| match &v.overlay {
        Overlay::LeaveGuild(m) => m.password_input.read(cx).value().to_string(),
        _ => panic!("expected LeaveGuild overlay"),
    });
    assert!(pw_val.is_empty(), "reopening must start with empty password");

    // Toggling OFF clears typed password.
    let pw_bounds = cx.debug_bounds("leave-guild-password").unwrap().center();
    cx.simulate_click(pw_bounds, Modifiers::default());
    cx.simulate_input("temp-pass");
    cx.run_until_parked();
    let toggle = cx.debug_bounds("leave-guild-delete-messages").unwrap().center();
    cx.simulate_click(toggle, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("leave-guild-password").is_none());
    let cleared = view.read_with(cx, |v, cx| match &v.overlay {
        Overlay::LeaveGuild(m) => m.password_input.read(cx).value().to_string(),
        _ => panic!("expected LeaveGuild overlay"),
    });
    assert!(cleared.is_empty(), "toggling delete_messages off must clear password");

    // Toggle ON, enter password, confirm Enter and Ctrl+K do not submit or open QuickSwitcher,
    // then click confirm to send delete_messages=true + has_password=true.
    let toggle = cx.debug_bounds("leave-guild-delete-messages").unwrap().center();
    cx.simulate_click(toggle, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let pw_bounds = cx.debug_bounds("leave-guild-password").unwrap().center();
    cx.simulate_click(pw_bounds, Modifiers::default());
    cx.simulate_input("s3cr3t");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    draw(cx);
    assert!(
        view.read_with(cx, |v, _| matches!(v.overlay, Overlay::LeaveGuild(_))),
        "Enter and Ctrl+K in password input must not submit leave or replace modal"
    );
    let confirm_btn = cx.debug_bounds("leave-guild-confirm").unwrap().center();
    cx.simulate_click(confirm_btn, Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert_eq!(
        *lock_sent(&backend.sent_social),
        vec![
            SocialCall::LeaveGuild {
                guild_id: GUILD_MEMBER,
                delete_messages: false,
                has_password: false,
            },
            SocialCall::LeaveGuild {
                guild_id: GUILD_MEMBER,
                delete_messages: true,
                has_password: true,
            },
        ]
    );

    // Password echoed inside an API error message must never leak into the formatted error.
    let echoed = fluxer_client_core::rest::RestError::Api(fluxer_client_core::rest::ApiError {
        status: 400,
        code: "UNKNOWN_ERROR".to_owned(),
        message: "rejected password s3cr3t".to_owned(),
        errors: Vec::new(),
        body: json!({ "message": "rejected password s3cr3t" }),
    });
    let safe_msg = crate::backend::format_leave_guild_error(&echoed, true);
    assert!(!safe_msg.contains("s3cr3t"), "formatted error leaked password: {safe_msg}");

    // Sensitive responses strip the body to Null, so SUDO_MODE_REQUIRED has no `has_mfa`
    // flag and must give neutral guidance: account password or finish in the web client.
    let sudo_stripped = api_error(403, "SUDO_MODE_REQUIRED", serde_json::Value::Null);
    let fluxer_client_core::rest::RestError::Api(ref stripped_api) = sudo_stripped else {
        panic!("expected API error");
    };
    assert!(stripped_api.body.is_null() && stripped_api.body.get("has_mfa").is_none());
    let sudo_msg = crate::backend::format_leave_guild_error(&sudo_stripped, true);
    assert!(
        sudo_msg.contains("Enter your password")
            && sudo_msg.contains("complete leaving this community in the web client"),
        "{sudo_msg}"
    );
    assert!(
        !sudo_msg.to_lowercase().contains("two-factor"),
        "redacted SUDO_MODE_REQUIRED must not assume MFA: {sudo_msg}"
    );

    // When message deletion was requested, an outcome-unknown failure may already have deleted
    // messages or left the guild; do not unconditionally advise retrying.
    let uncertain_500 = api_error(500, "INTERNAL_SERVER_ERROR", serde_json::Value::Null);
    for uncertain in [uncertain_500, fluxer_client_core::rest::RestError::Decode("truncated".to_owned())] {
        let uncertain_msg = crate::backend::format_leave_guild_error(&uncertain, true);
        let lower = uncertain_msg.to_lowercase();
        assert!(uncertain_msg.contains("couldn't confirm"), "{uncertain_msg}");
        assert!(
            !lower.contains("try again") && !lower.contains("retry"),
            "uncertain delete outcome must not advise unconditional retry: {uncertain_msg}"
        );
    }

    // Leave succeeded but cleanup failed: say so explicitly instead of "couldn't confirm".
    let cleanup_err = api_error(500, "GUILD_LEFT_MESSAGE_CLEANUP_FAILED", serde_json::Value::Null);
    let cleanup_msg = crate::backend::format_leave_guild_error(&cleanup_err, true);
    assert!(cleanup_msg.contains("left the community") && cleanup_msg.contains("cleanup failed"), "{cleanup_msg}");
    assert!(!cleanup_msg.to_lowercase().contains("couldn't confirm"), "{cleanup_msg}");
    assert!(!cleanup_msg.to_lowercase().contains("try again"), "{cleanup_msg}");

    // Older servers answer the dedicated route with a redacted 404: advise normal leave, no retry.
    let old_server = api_error(404, "API_ERROR", serde_json::Value::Null);
    let old_msg = crate::backend::format_leave_guild_error(&old_server, true);
    assert!(old_msg.contains("out of date") && old_msg.contains("without deleting your messages"), "{old_msg}");
    assert!(!old_msg.to_lowercase().contains("try again"), "{old_msg}");

    // If ownership transfers to the user while the modal is open, confirming must be a no-op.
    click_guild_leave(cx);
    let mem_gen = backend.state().guild_membership_gen.get(&GUILD_MEMBER).copied().unwrap_or(0);
    let orig_owner = backend.state().guilds.get(&GUILD_MEMBER).unwrap().owner_id;
    backend.state().guilds.get_mut(&GUILD_MEMBER).unwrap().owner_id = Some(ME);
    let confirm_btn = cx.debug_bounds("leave-guild-confirm").unwrap().center();
    cx.simulate_click(confirm_btn, Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert_eq!(lock_sent(&backend.sent_social).len(), 2, "stale leave modal must not submit after becoming owner");
    backend.leave_guild(GUILD_MEMBER, mem_gen, true, Some("x".to_owned()));
    assert_eq!(lock_sent(&backend.sent_social).len(), 2, "backend leave_guild must enforce owner guard directly");

    // Restore non-owner, open modal, bump guild_membership_gen (simulating leave + rejoin), confirm must be a no-op.
    backend.state().guilds.get_mut(&GUILD_MEMBER).unwrap().owner_id = orig_owner;
    click_guild_leave(cx);
    backend.state().guild_membership_gen.insert(GUILD_MEMBER, mem_gen + 1);
    let confirm_btn = cx.debug_bounds("leave-guild-confirm").unwrap().center();
    cx.simulate_click(confirm_btn, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(lock_sent(&backend.sent_social).len(), 2, "stale membership_gen must not submit leave");

    // Failure event populates error without panicking
    let (user, ready, scope_gen) = leave_scope(&backend, GUILD_MEMBER);
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::GuildLeft {
                guild_id: GUILD_MEMBER,
                user_id: user,
                ready_gen: ready,
                membership_gen: scope_gen,
                left: false,
                error: Some("Could not leave community: offline".to_owned()),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.error.is_some() && v.toast.is_none()));

    // GUILD_DELETE + GuildLeft returns cleanly to Home Friends. A duplicate gateway echo
    // bump after the local delete must not drop the success UI.
    let before_delete_gen = scope_gen;
    backend.state().apply(&Dispatch {
        t: "GUILD_DELETE".to_owned(),
        s: 5,
        d: json!({ "id": GUILD_MEMBER.to_string() }),
    });
    let post_delete_gen = leave_scope(&backend, GUILD_MEMBER).2;
    assert_ne!(post_delete_gen, before_delete_gen, "synthetic GUILD_DELETE must advance the membership generation");
    backend.state().apply(&Dispatch {
        t: "GUILD_DELETE".to_owned(),
        s: 6,
        d: json!({ "id": GUILD_MEMBER.to_string() }),
    });
    assert_eq!(leave_scope(&backend, GUILD_MEMBER).2, post_delete_gen.wrapping_add(1));
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![
                UiEvent::GuildLeft {
                    guild_id: GUILD_MEMBER,
                    user_id: user,
                    ready_gen: ready,
                    membership_gen: post_delete_gen,
                    left: true,
                    error: None,
                },
                UiEvent::StateChanged,
            ],
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| (v.place, v.selected_channel, v.last_guild)), (Place::Home, None, None));
    assert_eq!(view.read_with(cx, |v, _| v.toast.clone()).as_deref(), Some("Left community"));
    draw(cx);
    assert!(cx.debug_bounds("toast").is_some(), "success toast drawn");

    // Owner guild hides leave option and ignores open_leave_guild
    view.update(cx, |v, cx| v.select_place(Place::Guild(GUILD_OWNER), cx));
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.current_guild_is_owner()));
    assert!(cx.debug_bounds("leave-guild-btn").is_none());
    let menu_btn = cx.debug_bounds("guild-header-menu-btn").expect("guild menu trigger drawn").center();
    cx.simulate_click(menu_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("guild-popout-leave").is_none());
    cx.simulate_click(menu_btn, Modifiers::default());
    cx.run_until_parked();
    view.update_in(cx, |v, window, cx| v.open_leave_guild(GUILD_OWNER, window, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    drop(rt);
}

#[gpui_kit::test]
fn create_guild_modal_submits_navigates_on_guild_create_and_shows_errors(cx: &mut TestAppContext) {
    use crate::backend::CreatedGuild;

    let (rt, backend, view, cx) = open_social_fixture(cx);
    draw(cx);
    let plus_btn = cx.debug_bounds("join-guild").expect("join-guild rail button").center();
    cx.simulate_click(plus_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::AddGuild(_))));

    let create_card = cx.debug_bounds("add-guild-landing-create").expect("landing create button").center();
    cx.simulate_click(create_card, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::CreateGuild(_))));

    // Error path (e.g. UNCLAIMED_ACCOUNT_CANNOT_CREATE_GUILDS) keeps modal open with message
    let input = view.read_with(cx, |v, _| {
        let Overlay::CreateGuild(m) = &v.overlay else { panic!("create modal missing") };
        m.name_input.clone()
    });
    input.update_in(cx, |s, window, cx| s.set_value("core32-test guild", window, cx));
    view.update(cx, |v, cx| v.submit_create_guild(cx));
    cx.run_until_parked();
    let seq1 = view.read_with(cx, |v, _| {
        let Overlay::CreateGuild(m) = &v.overlay else { panic!("create modal missing") };
        m.submitting_seq.expect("submitting seq")
    });
    assert_eq!(
        *lock_sent(&backend.sent_social),
        vec![SocialCall::CreateGuild { name: "core32-test guild".into(), icon: None }]
    );

    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::GuildCreated {
                seq: seq1,
                result: Err("Claim your account before creating a community.".into()),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let Overlay::CreateGuild(m) = &v.overlay else { panic!("modal should stay open on error") };
        assert!(m.submitting_seq.is_none());
        assert_eq!(m.error.as_deref(), Some("Claim your account before creating a community."));
    });

    // Retry succeeds and GUILD_CREATE transitions into the new community
    view.update(cx, |v, cx| v.submit_create_guild(cx));
    cx.run_until_parked();
    let seq2 = view.read_with(cx, |v, _| {
        let Overlay::CreateGuild(m) = &v.overlay else { panic!("create modal missing") };
        m.submitting_seq.expect("submitting seq 2")
    });
    let new_guild = Snowflake(9001);
    let new_channel = Snowflake(9002);
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::GuildCreated {
                seq: seq2,
                result: Ok(CreatedGuild { guild_id: new_guild, system_channel_id: Some(new_channel) }),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert_eq!(view.read_with(cx, |v, _| v.pending_joined_guild), Some(new_guild));

    backend.state().apply(&Dispatch {
        t: "GUILD_CREATE".to_owned(),
        s: 10,
        d: json!({
            "id": new_guild.to_string(),
            "name": "core32-test guild",
            "owner_id": "10",
            "channels": [{ "id": new_channel.to_string(), "type": 0, "name": "general", "guild_id": new_guild.to_string() }]
        }),
    });
    view.update(cx, |v, cx| {
        v.handle_events(vec![UiEvent::GuildAvailable { guild_id: new_guild }, UiEvent::StateChanged], cx);
    });
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.place), Place::Guild(new_guild));
    assert_eq!(view.read_with(cx, |v, _| v.pending_joined_guild), None);
    drop(rt);
}

fn api_error(status: u16, code: &str, body: serde_json::Value) -> fluxer_client_core::rest::RestError {
    fluxer_client_core::rest::RestError::Api(fluxer_client_core::rest::ApiError {
        status,
        code: code.to_owned(),
        message: String::new(),
        errors: Vec::new(),
        body,
    })
}

fn state_scope(
    state: &fluxer_client_core::state::ClientState,
    guild_id: Snowflake,
) -> (Option<Snowflake>, u64, u64) {
    (
        state.current_user_id(),
        state.ready_generation(),
        state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0),
    )
}

fn leave_scope(backend: &Backend, guild_id: Snowflake) -> (Option<Snowflake>, u64, u64) {
    state_scope(&backend.state(), guild_id)
}

fn rejoin_guild_dispatch(guild_id: Snowflake) -> Dispatch {
    let perms = bits::VIEW_CHANNEL | bits::SEND_MESSAGES | bits::READ_MESSAGE_HISTORY;
    Dispatch {
        t: "GUILD_CREATE".to_owned(),
        s: 3,
        d: json!({
            "id": guild_id.to_string(),
            "properties": { "name": "Community Rejoined", "owner_id": "999" },
            "roles": [{ "id": guild_id.to_string(), "name": "@everyone", "permissions": perms.to_string() }],
            "channels": [{ "id": GUILD_MEMBER_CH.to_string(), "type": 0, "name": "general", "position": 0 }],
            "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }]
        }),
    }
}

fn guild_delete_dispatch(guild_id: Snowflake) -> Dispatch {
    Dispatch { t: "GUILD_DELETE".to_owned(), s: 2, d: json!({ "id": guild_id.to_string() }) }
}

#[test]
fn leave_guild_result_ack_echo_rejoin_and_partial_failure() {
    use crate::backend::leave_guild_result;

    // REST ACK first: synthesize GUILD_DELETE and advance the generation.
    let mut state = fluxer_client_core::state::ClientState::new();
    state.apply(&social_ready());
    let gen0 = state_scope(&state, GUILD_MEMBER).2;
    let settled = leave_guild_result(&mut state, GUILD_MEMBER, gen0, Ok(()), false).expect("ACK accepted");
    assert!(settled.left && settled.state_changed && settled.error.is_none());
    assert_eq!(settled.membership_gen, gen0.wrapping_add(1));
    assert!(!state.guilds.contains_key(&GUILD_MEMBER));

    // Gateway echo first: reuse the echo generation instead of deleting a second time.
    let mut state = fluxer_client_core::state::ClientState::new();
    state.apply(&social_ready());
    let gen0 = state_scope(&state, GUILD_MEMBER).2;
    state.apply(&guild_delete_dispatch(GUILD_MEMBER));
    let echo_gen = state_scope(&state, GUILD_MEMBER).2;
    assert_eq!(echo_gen, gen0.wrapping_add(1));
    let settled = leave_guild_result(&mut state, GUILD_MEMBER, gen0, Ok(()), false).expect("echo-first ACK accepted");
    assert!(settled.left && settled.error.is_none());
    assert_eq!(settled.membership_gen, echo_gen);
    assert_eq!(state_scope(&state, GUILD_MEMBER).2, echo_gen, "echo-first ACK must not synthesize a duplicate delete");

    // GUILD_LEFT_MESSAGE_CLEANUP_FAILED: the leave succeeded, so reflect it locally and
    // report cleanup failure instead of treating the membership as still present.
    let cleanup_error = || api_error(500, "GUILD_LEFT_MESSAGE_CLEANUP_FAILED", serde_json::Value::Null);
    let mut state = fluxer_client_core::state::ClientState::new();
    state.apply(&social_ready());
    let gen0 = state_scope(&state, GUILD_MEMBER).2;
    let settled = leave_guild_result(&mut state, GUILD_MEMBER, gen0, Err(cleanup_error()), true)
        .expect("cleanup failure accepted");
    assert!(settled.left && settled.state_changed);
    assert_eq!(settled.membership_gen, gen0.wrapping_add(1));
    assert!(!state.guilds.contains_key(&GUILD_MEMBER));
    let msg = settled.error.expect("cleanup failure must surface an error");
    assert!(msg.contains("left the community") && msg.contains("cleanup failed"), "{msg}");

    // Cleanup failure after the same-leave echo: keep the error at the echo generation.
    let mut state = fluxer_client_core::state::ClientState::new();
    state.apply(&social_ready());
    let gen0 = state_scope(&state, GUILD_MEMBER).2;
    state.apply(&guild_delete_dispatch(GUILD_MEMBER));
    let echo_gen = state_scope(&state, GUILD_MEMBER).2;
    let settled = leave_guild_result(&mut state, GUILD_MEMBER, gen0, Err(cleanup_error()), true)
        .expect("echo-first cleanup failure accepted");
    assert!(settled.left && !settled.state_changed);
    assert_eq!(settled.membership_gen, echo_gen);
    assert!(settled.error.expect("cleanup error").contains("cleanup failed"));
    assert_eq!(state_scope(&state, GUILD_MEMBER).2, echo_gen);

    // Actual rejoin before the cleanup error: stale, must not remove the new membership.
    let mut state = fluxer_client_core::state::ClientState::new();
    state.apply(&social_ready());
    let gen0 = state_scope(&state, GUILD_MEMBER).2;
    state.apply(&guild_delete_dispatch(GUILD_MEMBER));
    state.apply(&rejoin_guild_dispatch(GUILD_MEMBER));
    let rejoin_gen = state_scope(&state, GUILD_MEMBER).2;
    assert!(state.guilds.contains_key(&GUILD_MEMBER));
    assert!(leave_guild_result(&mut state, GUILD_MEMBER, gen0, Err(cleanup_error()), true).is_none());
    assert!(state.guilds.contains_key(&GUILD_MEMBER));
    assert_eq!(state_scope(&state, GUILD_MEMBER).2, rejoin_gen);

    // Ambiguous delete failure after the same-leave echo still advises checking state.
    let mut state = fluxer_client_core::state::ClientState::new();
    state.apply(&social_ready());
    let gen0 = state_scope(&state, GUILD_MEMBER).2;
    state.apply(&guild_delete_dispatch(GUILD_MEMBER));
    let echo_gen = state_scope(&state, GUILD_MEMBER).2;
    let settled = leave_guild_result(
        &mut state,
        GUILD_MEMBER,
        gen0,
        Err(fluxer_client_core::rest::RestError::Decode("truncated".to_owned())),
        true,
    )
    .expect("ambiguous echo-first failure accepted");
    assert!(settled.left);
    assert_eq!(settled.membership_gen, echo_gen);
    let msg = settled.error.expect("uncertain error");
    assert!(msg.contains("couldn't confirm") && msg.contains("web client"), "{msg}");

    // Redacted 404 API_ERROR (older server): advise normal leave, keep membership locally.
    let mut state = fluxer_client_core::state::ClientState::new();
    state.apply(&social_ready());
    let gen0 = state_scope(&state, GUILD_MEMBER).2;
    let old_server = api_error(404, "API_ERROR", serde_json::Value::Null);
    let settled = leave_guild_result(&mut state, GUILD_MEMBER, gen0, Err(old_server), true)
        .expect("old server error accepted");
    assert!(!settled.left && !settled.state_changed);
    assert_eq!(settled.membership_gen, gen0);
    let msg = settled.error.expect("old server error");
    assert!(msg.contains("out of date") && msg.contains("without deleting your messages"), "{msg}");
    assert!(state.guilds.contains_key(&GUILD_MEMBER));
    assert_eq!(state_scope(&state, GUILD_MEMBER).2, gen0);

    // Success after an actual rejoin is stale.
    let mut state = fluxer_client_core::state::ClientState::new();
    state.apply(&social_ready());
    let gen0 = state_scope(&state, GUILD_MEMBER).2;
    state.apply(&guild_delete_dispatch(GUILD_MEMBER));
    state.apply(&rejoin_guild_dispatch(GUILD_MEMBER));
    let rejoin_gen = state_scope(&state, GUILD_MEMBER).2;
    assert!(leave_guild_result(&mut state, GUILD_MEMBER, gen0, Ok(()), false).is_none());
    assert!(state.guilds.contains_key(&GUILD_MEMBER));
    assert_eq!(state_scope(&state, GUILD_MEMBER).2, rejoin_gen);
}

#[gpui_kit::test]
fn leave_guild_guild_left_scope_rejoin_and_echo(cx: &mut TestAppContext) {
    let (rt, backend, view, cx) = open_social_fixture(cx);
    view.update(cx, |v, cx| v.select_place(Place::Guild(GUILD_MEMBER), cx));
    cx.run_until_parked();
    draw(cx);

    let (user0, ready0, gen0) = leave_scope(&backend, GUILD_MEMBER);
    // READY advances the scope; queued results from the old scope must be ignored.
    backend.state().apply(&social_ready());
    let (user1, ready1, gen1) = leave_scope(&backend, GUILD_MEMBER);
    assert_ne!(ready1, ready0);
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![
                UiEvent::GuildLeft {
                    guild_id: GUILD_MEMBER,
                    user_id: user0,
                    ready_gen: ready0,
                    membership_gen: gen0,
                    left: true,
                    error: None,
                },
                UiEvent::GuildLeft {
                    guild_id: GUILD_MEMBER,
                    user_id: user0,
                    ready_gen: ready0,
                    membership_gen: gen0,
                    left: false,
                    error: Some("stale after READY".to_owned()),
                },
            ],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.toast.is_none() && v.error.is_none()));
    assert_eq!(view.read_with(cx, |v, _| v.place.clone()), Place::Guild(GUILD_MEMBER));

    // Actual rejoin: old success/error results must not act on the new membership.
    backend.state().apply(&guild_delete_dispatch(GUILD_MEMBER));
    backend.state().apply(&rejoin_guild_dispatch(GUILD_MEMBER));
    let (user2, ready2, gen2) = leave_scope(&backend, GUILD_MEMBER);
    assert!(backend.state().guilds.contains_key(&GUILD_MEMBER));
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![
                UiEvent::GuildLeft {
                    guild_id: GUILD_MEMBER,
                    user_id: user1,
                    ready_gen: ready1,
                    membership_gen: gen1,
                    left: true,
                    error: None,
                },
                UiEvent::GuildLeft {
                    guild_id: GUILD_MEMBER,
                    user_id: user1,
                    ready_gen: ready1,
                    membership_gen: gen1,
                    left: true,
                    error: Some("stale rejoin".to_owned()),
                },
            ],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.toast.is_none() && v.error.is_none()));
    assert_eq!(view.read_with(cx, |v, _| v.place.clone()), Place::Guild(GUILD_MEMBER));

    // Another account or an old READY scope is ignored even when the generation matches.
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![
                UiEvent::GuildLeft {
                    guild_id: GUILD_MEMBER,
                    user_id: Some(Snowflake(999)),
                    ready_gen: ready2,
                    membership_gen: gen2,
                    left: true,
                    error: Some("other account".to_owned()),
                },
                UiEvent::GuildLeft {
                    guild_id: GUILD_MEMBER,
                    user_id: user2,
                    ready_gen: ready2 + 1,
                    membership_gen: gen2,
                    left: true,
                    error: Some("old READY".to_owned()),
                },
            ],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.error.is_none() && v.toast.is_none()));

    // Cleanup failure after a local leave still displays when the same-leave gateway echo
    // bumps the generation again; a stale ordinary error (left=false) stays ignored.
    backend.state().apply(&guild_delete_dispatch(GUILD_MEMBER));
    let post_delete_gen = leave_scope(&backend, GUILD_MEMBER).2;
    backend.state().apply(&guild_delete_dispatch(GUILD_MEMBER));
    assert_eq!(leave_scope(&backend, GUILD_MEMBER).2, post_delete_gen.wrapping_add(1));
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::GuildLeft {
                guild_id: GUILD_MEMBER,
                user_id: user2,
                ready_gen: ready2,
                membership_gen: post_delete_gen,
                left: false,
                error: Some("stale error".to_owned()),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.error.is_none()));
    let cleanup = crate::backend::format_leave_guild_error(
        &api_error(500, "GUILD_LEFT_MESSAGE_CLEANUP_FAILED", serde_json::Value::Null),
        true,
    );
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![
                UiEvent::GuildLeft {
                    guild_id: GUILD_MEMBER,
                    user_id: user2,
                    ready_gen: ready2,
                    membership_gen: post_delete_gen,
                    left: true,
                    error: Some(cleanup),
                },
                UiEvent::StateChanged,
            ],
            cx,
        );
    });
    cx.run_until_parked();
    let shown = view.read_with(cx, |v, _| v.error.as_ref().map(|e| e.to_string()));
    assert!(shown.as_deref().is_some_and(|m| m.contains("cleanup failed")), "{shown:?}");
    assert_eq!(view.read_with(cx, |v, _| v.place.clone()), Place::Home);
    assert_eq!(view.read_with(cx, |v, _| v.toast.clone()), None);
    drop(rt);
}
