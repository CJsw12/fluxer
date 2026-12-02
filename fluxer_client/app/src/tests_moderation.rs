//! Headless GPUI tests for Milestone 9: guild member moderation (kick, ban,
//! timeout, nickname), role hierarchy gating, ban list modal, and modal shortcut isolation.

use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::{BanMemberRequest, GuildBanEntry, GuildMemberPatch};
use fluxer_client_core::state::{Snowflake, User, bits, parse_timestamp_ms};
use gpui_kit::{Focusable as _, Modifiers, TestAppContext, point, px};
use serde_json::json;

use crate::backend::{Backend, ModerationCall, UiEvent, lock_sent};
use crate::client_view::ClientView;
use crate::tests::{draw, focus_composer, offline_rest, open_client, runtime};
use crate::ui::moderation_modal::ModerationKind;
use crate::ui::overlay::Overlay;
use crate::view_model::Place;

const ME: Snowflake = Snowflake(100);
const OWNER: Snowflake = Snowflake(999);
const PEER_MOD: Snowflake = Snowflake(201);
const LOW_USER: Snowflake = Snowflake(202);
const ADMIN_USER: Snowflake = Snowflake(203);
const GUILD: Snowflake = Snowflake(1);
const GENERAL: Snowflake = Snowflake(11);
const OTHER_CH: Snowflake = Snowflake(12);

const ROLE_MOD_TIE: Snowflake = Snowflake(1001); // pos 5, lower id -> higher than ROLE_MOD_HIGH in tie
const ROLE_MOD_HIGH: Snowflake = Snowflake(1002); // pos 5
const ROLE_LOW: Snowflake = Snowflake(1003); // pos 1
const ROLE_ADMIN: Snowflake = Snowflake(1004); // pos 10

fn guild_ready(owner_id: Snowflake, me_roles: Vec<Snowflake>) -> Dispatch {
    let base_view = bits::VIEW_CHANNEL | bits::SEND_MESSAGES | bits::READ_MESSAGE_HISTORY | bits::CHANGE_NICKNAME;
    let me_role_strs: Vec<String> = me_roles.into_iter().map(|r| r.0.to_string()).collect();
    Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "s",
            "user": { "id": ME.to_string(), "username": "me", "global_name": "Me" },
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Mod Guild", "owner_id": owner_id.to_string() },
                "roles": [
                    { "id": GUILD.to_string(), "name": "@everyone", "position": 0, "permissions": base_view.to_string() },
                    {
                        "id": ROLE_MOD_TIE.to_string(),
                        "name": "peer-mod",
                        "position": 5,
                        "permissions": (bits::KICK_MEMBERS | bits::BAN_MEMBERS).to_string()
                    },
                    {
                        "id": ROLE_MOD_HIGH.to_string(),
                        "name": "mod-high",
                        "position": 5,
                        "permissions": (bits::KICK_MEMBERS | bits::BAN_MEMBERS | bits::MODERATE_MEMBERS | bits::MANAGE_NICKNAMES).to_string()
                    },
                    {
                        "id": ROLE_LOW.to_string(),
                        "name": "member",
                        "position": 1,
                        "permissions": "0"
                    },
                    {
                        "id": ROLE_ADMIN.to_string(),
                        "name": "admin",
                        "position": 10,
                        "permissions": bits::ADMINISTRATOR.to_string()
                    }
                ],
                "channels": [
                    { "id": GENERAL.to_string(), "type": 0, "name": "general", "position": 0 },
                    { "id": OTHER_CH.to_string(), "type": 0, "name": "random", "position": 1 }
                ],
                "members": [
                    { "user": { "id": ME.to_string(), "username": "me", "global_name": "Me" }, "nick": "MeOld", "roles": me_role_strs },
                    { "user": { "id": OWNER.to_string(), "username": "owner", "global_name": "Owner" }, "roles": [] },
                    { "user": { "id": PEER_MOD.to_string(), "username": "peermod", "global_name": "Peer" }, "roles": [ROLE_MOD_TIE.to_string()] },
                    { "user": { "id": LOW_USER.to_string(), "username": "alice", "global_name": "Alice" }, "nick": "Ally", "roles": [ROLE_LOW.to_string()] },
                    { "user": { "id": ADMIN_USER.to_string(), "username": "admin", "global_name": "Admin" }, "roles": [ROLE_ADMIN.to_string()] }
                ]
            }],
            "private_channels": []
        }),
    }
}

fn open_guild(
    cx: &mut TestAppContext,
    owner_id: Snowflake,
    me_roles: Vec<Snowflake>,
) -> (tokio::runtime::Runtime, Backend, gpui_kit::Entity<ClientView>, &mut gpui_kit::VisualTestContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    assert!(!backend.state().apply(&guild_ready(owner_id, me_roles)).is_empty());
    let (view, cx) = open_client(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.select_place(Place::Guild(GUILD), cx));
    cx.run_until_parked();
    draw(cx);
    (rt, backend, view, cx)
}

fn open_popout_for(view: &gpui_kit::Entity<ClientView>, cx: &mut gpui_kit::VisualTestContext, user_id: Snowflake) {
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_profile(user_id, Some(GUILD), point(px(120.), px(120.)), window, cx);
        });
    });
    cx.run_until_parked();
    draw(cx);
}

fn open_guild_popout_for_bans(cx: &mut gpui_kit::VisualTestContext) {
    let menu_btn = cx.debug_bounds("guild-header-menu-btn").expect("guild menu trigger drawn").center();
    cx.simulate_click(menu_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
}

#[gpui_kit::test]
fn moderation_permissions_hierarchy_profile_buttons_and_bans_entry(cx: &mut TestAppContext) {
    // 1. Plain member: no Bans button; can change own nickname, cannot moderate others.
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, OWNER, vec![ROLE_LOW]);
        assert!(vcx.debug_bounds("guild-bans-btn").is_none());
        open_guild_popout_for_bans(vcx);
        assert!(vcx.debug_bounds("guild-popout-bans").is_none());
        open_guild_popout_for_bans(vcx);

        open_popout_for(&view, vcx, ME);
        assert!(vcx.debug_bounds("profile-nickname-btn").is_some());
        assert!(vcx.debug_bounds("profile-kick-btn").is_none());

        open_popout_for(&view, vcx, LOW_USER);
        assert!(vcx.debug_bounds("profile-nickname-btn").is_none());
        assert!(vcx.debug_bounds("profile-timeout-btn").is_none());
        assert!(vcx.debug_bounds("profile-kick-btn").is_none());
        assert!(vcx.debug_bounds("profile-ban-btn").is_none());

        // Direct open attempt without permission stays closed.
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.open_member_moderation(GUILD, LOW_USER, ModerationKind::Kick, window, cx);
                assert!(matches!(v.overlay, Overlay::Profile(_)));
            });
        });
    }

    // 2. Mod role: beats LOW_USER, loses tie to PEER_MOD, cannot moderate OWNER, exposes Bans in guild popout.
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, OWNER, vec![ROLE_MOD_HIGH]);
        assert!(vcx.debug_bounds("guild-bans-btn").is_none());
        open_guild_popout_for_bans(vcx);
        // Official popout has no Bans item; bans open from Community settings.
        assert!(vcx.debug_bounds("guild-popout-bans").is_none());
        open_guild_popout_for_bans(vcx);

        open_popout_for(&view, vcx, LOW_USER);
        assert!(vcx.debug_bounds("profile-nickname-btn").is_some());
        assert!(vcx.debug_bounds("profile-timeout-btn").is_some());
        assert!(vcx.debug_bounds("profile-kick-btn").is_some());
        assert!(vcx.debug_bounds("profile-ban-btn").is_some());

        open_popout_for(&view, vcx, PEER_MOD);
        assert!(vcx.debug_bounds("profile-kick-btn").is_none());
        assert!(vcx.debug_bounds("profile-ban-btn").is_none());
        assert!(vcx.debug_bounds("profile-timeout-btn").is_none());

        open_popout_for(&view, vcx, OWNER);
        assert!(vcx.debug_bounds("profile-kick-btn").is_none());
        assert!(vcx.debug_bounds("profile-ban-btn").is_none());
    }

    // 3. Owner: can kick/ban/nick ADMIN_USER, but CANNOT timeout administrator.
    let (_rt, _backend, view, cx) = open_guild(cx, ME, vec![]);
    open_popout_for(&view, cx, ADMIN_USER);
    assert!(cx.debug_bounds("profile-nickname-btn").is_some());
    assert!(cx.debug_bounds("profile-kick-btn").is_some());
    assert!(cx.debug_bounds("profile-ban-btn").is_some());
    assert!(cx.debug_bounds("profile-timeout-btn").is_none(), "administrators cannot be timed out");
}

#[gpui_kit::test]
fn kick_and_ban_validation_presets_dedup_stale_seq_error_and_success(cx: &mut TestAppContext) {
    let (_rt, backend, view, cx) = open_guild(cx, OWNER, vec![ROLE_MOD_HIGH]);
    open_popout_for(&view, cx, LOW_USER);

    let kick_btn = cx.debug_bounds("profile-kick-btn").unwrap().center();
    cx.simulate_click(kick_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(
        &v.overlay,
        Overlay::MemberModeration(m) if m.user_id == LOW_USER && m.kind == ModerationKind::Kick
    )));

    // Reason > 512 UTF-16 rejected locally.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            if let Overlay::MemberModeration(m) = &v.overlay {
                m.primary_input.update(cx, |s, cx| s.set_value(&"😀".repeat(257), window, cx));
            }
        });
    });
    cx.run_until_parked();
    draw(cx);
    let submit = cx.debug_bounds("moderation-submit").unwrap().center();
    cx.simulate_click(submit, Modifiers::default());
    cx.run_until_parked();
    assert!(lock_sent(&backend.sent_moderation).is_empty());
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::MemberModeration(m) if m.error.is_some())));

    // Valid reason + double-submit sends once.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            if let Overlay::MemberModeration(m) = &v.overlay {
                let focus = m.primary_input.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                m.primary_input.update(cx, |s, cx| s.set_value("", window, cx));
            }
        });
    });
    cx.simulate_input("  spamming  ");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::MemberModeration(m) if m.error.is_none())));
    let submit = cx.debug_bounds("moderation-submit").unwrap().center();
    cx.simulate_click(submit, Modifiers::default());
    cx.simulate_click(submit, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        *lock_sent(&backend.sent_moderation),
        vec![ModerationCall::Kick {
            guild_id: GUILD,
            user_id: LOW_USER,
            reason: Some("spamming".into()),
        }]
    );
    let first_seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::MemberModeration(m) => m.seq,
        _ => panic!("expected MemberModeration"),
    });

    // Server error keeps modal open; Escape + reopen ignores stale first_seq.
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::MemberModerated {
                seq: first_seq,
                guild_id: GUILD,
                user_id: LOW_USER,
                error: Some("Cannot kick".into()),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(
        &v.overlay,
        Overlay::MemberModeration(m) if !m.submitting && m.error.as_deref() == Some("Cannot kick")
    )));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Error arriving for closed modal with latest seq surfaces on view.error (P2-6).
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::MemberModerated {
                seq: first_seq,
                guild_id: GUILD,
                user_id: LOW_USER,
                error: Some("Bg kick fail".into()),
            }],
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| v.error.as_deref() == Some("Bg kick fail")));

    // Open Ban modal: default delete=86400 (P2-4), switch to 3600, duration=604800, verify stale seq ignored, then apply success.
    open_popout_for(&view, cx, LOW_USER);
    let ban_btn = cx.debug_bounds("profile-ban-btn").unwrap().center();
    cx.simulate_click(ban_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(
        &v.overlay,
        Overlay::MemberModeration(m) if m.kind == ModerationKind::Ban && m.ban_delete_seconds == 86_400
    )));
    let del_hour = cx.debug_bounds("mod-ban-del-3600").unwrap().center();
    cx.simulate_click(del_hour, Modifiers::default());
    let dur_week = cx.debug_bounds("mod-ban-dur-604800").unwrap().center();
    cx.simulate_click(dur_week, Modifiers::default());
    cx.simulate_input("ban reason");
    cx.run_until_parked();
    draw(cx);
    let submit = cx.debug_bounds("moderation-submit").unwrap().center();
    cx.simulate_click(submit, Modifiers::default());
    cx.run_until_parked();

    assert_eq!(
        lock_sent(&backend.sent_moderation)[1],
        ModerationCall::Ban {
            guild_id: GUILD,
            user_id: LOW_USER,
            request: BanMemberRequest {
                delete_message_seconds: Some(3600),
                reason: Some("ban reason".into()),
                ban_duration_seconds: Some(604800),
            },
        }
    );
    let ban_seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::MemberModeration(m) => m.seq,
        _ => panic!("expected MemberModeration"),
    });
    view.update(cx, |v, cx| {
        v.handle_events(vec![UiEvent::MemberModerated { seq: first_seq, guild_id: GUILD, user_id: LOW_USER, error: None }], cx);
    });
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::MemberModeration(_))));

    backend.state().apply(&Dispatch {
        t: "GUILD_MEMBER_REMOVE".to_owned(),
        s: 2,
        d: json!({ "guild_id": GUILD.to_string(), "user": { "id": LOW_USER.to_string() } }),
    });
    view.update(cx, |v, cx| {
        v.handle_events(vec![UiEvent::MemberModerated { seq: ban_seq, guild_id: GUILD, user_id: LOW_USER, error: None }], cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert!(!backend.state().members.get(&GUILD).unwrap().contains_key(&LOW_USER));
    let composer_focused = cx.update(|window, cx| view.read(cx).composer.read(cx).focus_handle(cx).is_focused(window));
    assert!(composer_focused);
}

#[gpui_kit::test]
fn timeout_and_nickname_set_clear_self_vs_other_routes(cx: &mut TestAppContext) {
    let (_rt, backend, view, cx) = open_guild(cx, OWNER, vec![ROLE_MOD_HIGH]);
    open_popout_for(&view, cx, LOW_USER);

    let timeout_btn = cx.debug_bounds("profile-timeout-btn").unwrap().center();
    cx.simulate_click(timeout_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("mod-timeout-clear").is_none());
    let dur_hour = cx.debug_bounds("mod-timeout-3600").unwrap().center();
    cx.simulate_click(dur_hour, Modifiers::default());
    cx.simulate_input("cool off");
    cx.run_until_parked();
    draw(cx);
    let submit = cx.debug_bounds("moderation-submit").unwrap().center();
    cx.simulate_click(submit, Modifiers::default());
    cx.run_until_parked();

    let sent = lock_sent(&backend.sent_moderation).clone();
    let ModerationCall::UpdateMember { guild_id, user_id, is_self, patch, reason } = &sent[0] else {
        panic!("expected UpdateMember timeout call");
    };
    assert_eq!((*guild_id, *user_id, *is_self), (GUILD, LOW_USER, false));
    assert_eq!(reason.as_deref(), Some("cool off"));
    let Some(Some(ts)) = &patch.communication_disabled_until else {
        panic!("expected timeout timestamp");
    };
    assert!(parse_timestamp_ms(ts).is_some_and(|ms| ms > crate::accounts::now_ms() as i64));

    // Close modal, mark member as timed out, verify Remove timeout clears via Some(None).
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    backend.state().apply(&Dispatch {
        t: "GUILD_MEMBER_UPDATE".to_owned(),
        s: 2,
        d: json!({
            "guild_id": GUILD.to_string(),
            "user": { "id": LOW_USER.to_string(), "username": "alice", "global_name": "Alice" },
            "roles": [ROLE_LOW.to_string()],
            "communication_disabled_until": "2999-01-01T00:00:00Z"
        }),
    });
    open_popout_for(&view, cx, LOW_USER);
    let timeout_btn = cx.debug_bounds("profile-timeout-btn").unwrap().center();
    cx.simulate_click(timeout_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let clear_btn = cx.debug_bounds("mod-timeout-clear").expect("remove timeout shown").center();
    assert!(cx.debug_bounds("mod-timeout-3600").is_none());
    cx.simulate_click(clear_btn, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        lock_sent(&backend.sent_moderation)[1],
        ModerationCall::UpdateMember {
            guild_id: GUILD,
            user_id: LOW_USER,
            is_self: false,
            patch: GuildMemberPatch {
                nick: None,
                communication_disabled_until: Some(None),
                timeout_reason: None,
                ..Default::default()
            },
            reason: None,
        }
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Nickname on self (is_self = true): unchanged noop, >32 UTF-16 rejected, clear sends Some(None).
    open_popout_for(&view, cx, ME);
    let nick_btn = cx.debug_bounds("profile-nickname-btn").unwrap().center();
    cx.simulate_click(nick_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    let submit = cx.debug_bounds("moderation-submit").unwrap().center();
    cx.simulate_click(submit, Modifiers::default());
    assert_eq!(lock_sent(&backend.sent_moderation).len(), 2, "unchanged nickname must not send");

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            if let Overlay::MemberModeration(m) = &v.overlay {
                m.primary_input.update(cx, |s, cx| s.set_value(&"😀".repeat(17), window, cx));
            }
        });
    });
    cx.run_until_parked();
    draw(cx);
    let submit = cx.debug_bounds("moderation-submit").unwrap().center();
    cx.simulate_click(submit, Modifiers::default());
    assert_eq!(lock_sent(&backend.sent_moderation).len(), 2);
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::MemberModeration(m) if m.error.is_some())));

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            if let Overlay::MemberModeration(m) = &v.overlay {
                m.primary_input.update(cx, |s, cx| s.set_value("   ", window, cx));
            }
        });
    });
    cx.run_until_parked();
    draw(cx);
    let submit = cx.debug_bounds("moderation-submit").unwrap().center();
    cx.simulate_click(submit, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        lock_sent(&backend.sent_moderation)[2],
        ModerationCall::UpdateMember {
            guild_id: GUILD,
            user_id: ME,
            is_self: true,
            patch: GuildMemberPatch { nick: Some(None), ..Default::default() },
            reason: None,
        }
    );

    // Editing another member's nickname sets is_self = false.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    open_popout_for(&view, cx, LOW_USER);
    let nick_btn = cx.debug_bounds("profile-nickname-btn").unwrap().center();
    cx.simulate_click(nick_btn, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            if let Overlay::MemberModeration(m) = &v.overlay {
                m.primary_input.update(cx, |s, cx| s.set_value("  Buddy  ", window, cx));
            }
        });
    });
    cx.run_until_parked();
    draw(cx);
    let submit = cx.debug_bounds("moderation-submit").unwrap().center();
    cx.simulate_click(submit, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        lock_sent(&backend.sent_moderation)[3],
        ModerationCall::UpdateMember {
            guild_id: GUILD,
            user_id: LOW_USER,
            is_self: false,
            patch: GuildMemberPatch { nick: Some(Some("Buddy".into())), ..Default::default() },
            reason: None,
        }
    );

    // Timed-out self hides own nickname button (P2-1).
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    backend.state().apply(&Dispatch {
        t: "GUILD_MEMBER_UPDATE".to_owned(),
        s: 3,
        d: json!({
            "guild_id": GUILD.to_string(),
            "user": { "id": ME.to_string(), "username": "me", "global_name": "Me" },
            "nick": "MeOld",
            "roles": [ROLE_MOD_HIGH.to_string()],
            "communication_disabled_until": "2999-01-01T00:00:00Z"
        }),
    });
    open_popout_for(&view, cx, ME);
    assert!(cx.debug_bounds("profile-nickname-btn").is_none());
}

fn ban_entry(id: u64, username: &str, reason: &str) -> GuildBanEntry {
    GuildBanEntry {
        user: User {
            traits: Vec::new(),
            mention_flags: None,
            id: Snowflake(id),
            username: username.into(),
            discriminator: None,
            global_name: Some(format!("Global {username}")),
            avatar: None,
            banner: None,
            avatar_color: None,
            bot: false,
        },
        reason: Some(reason.into()),
        moderator_id: Some(OWNER.0.to_string()),
        banned_at: Some("2026-11-19T00:00:00Z".into()),
        expires_at: None,
    }
}

#[gpui_kit::test]
fn guild_bans_list_filter_stale_seq_unban_and_error(cx: &mut TestAppContext) {
    let (_rt, backend, view, cx) = open_guild(cx, OWNER, vec![ROLE_MOD_HIGH]);
    cx.update(|window, app| view.update(app, |v, cx| v.open_guild_bans(window, cx)));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(*lock_sent(&backend.sent_moderation), vec![ModerationCall::ListBans { guild_id: GUILD }]);
    let first_seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::GuildBans(m) => m.seq,
        _ => panic!("expected GuildBans"),
    });

    // Resolve first_seq with an error so Refresh unlocks, then verify Refresh bumps seq and ignores stale first_seq.
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::GuildBansLoaded { seq: first_seq, guild_id: GUILD, result: Err("Temporary error".into()) }],
            cx,
        );
    });
    cx.run_until_parked();
    draw(cx);
    let refresh_btn = cx.debug_bounds("guild-bans-refresh").unwrap().center();
    cx.simulate_click(refresh_btn, Modifiers::default());
    cx.run_until_parked();
    let seq2 = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::GuildBans(m) => m.seq,
        _ => panic!("expected GuildBans"),
    });
    assert_ne!(seq2, first_seq);
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::GuildBansLoaded { seq: first_seq, guild_id: GUILD, result: Ok(vec![ban_entry(901, "stale", "x")]) }],
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::GuildBans(m) if m.bans.is_empty() && m.loading)));

    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::GuildBansLoaded {
                seq: seq2,
                guild_id: GUILD,
                result: Ok(vec![ban_entry(201, "alice", "spam"), ban_entry(202, "bob", "troll")]),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("unban-user-201").is_some());
    assert!(cx.debug_bounds("unban-user-202").is_some());

    // Filter hides bob, keeps alice.
    cx.simulate_input("alice");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("unban-user-201").is_some());
    assert!(cx.debug_bounds("unban-user-202").is_none());

    // Two-step unban confirmation (P2-5), double-click guard, failure retry, and Refresh/Unban race (P2-7).
    let unban_btn = cx.debug_bounds("unban-user-201").unwrap().center();
    cx.simulate_click(unban_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(lock_sent(&backend.sent_moderation).len(), 2, "first click only reveals confirm buttons");
    let cancel_btn = cx.debug_bounds("unban-cancel-201").unwrap().center();
    cx.simulate_click(cancel_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("unban-user-201").is_some());

    let unban_btn = cx.debug_bounds("unban-user-201").unwrap().center();
    cx.simulate_click(unban_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let confirm_btn = cx.debug_bounds("unban-confirm-201").unwrap().center();
    cx.simulate_click(confirm_btn, Modifiers::default());
    cx.simulate_click(confirm_btn, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        lock_sent(&backend.sent_moderation)[2],
        ModerationCall::Unban { guild_id: GUILD, user_id: Snowflake(201), reason: None }
    );
    assert_eq!(lock_sent(&backend.sent_moderation).len(), 3);
    let fail_seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::GuildBans(m) => m.unban_seqs[&Snowflake(201)],
        _ => panic!("expected GuildBans"),
    });
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![UiEvent::MemberUnbanned { seq: fail_seq, guild_id: GUILD, user_id: Snowflake(201), error: Some("Unban failed".into()) }],
            cx,
        );
    });
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(
        &v.overlay,
        Overlay::GuildBans(m) if m.bans.len() == 2 && m.error.as_deref() == Some("Unban failed")
    )));

    // Refresh started BEFORE unban completes must not resurrect user 201 when it returns later.
    let refresh_btn = cx.debug_bounds("guild-bans-refresh").unwrap().center();
    cx.simulate_click(refresh_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let stale_list_seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::GuildBans(m) => m.seq,
        _ => panic!("expected GuildBans"),
    });

    let unban_btn = cx.debug_bounds("unban-user-201").unwrap().center();
    cx.simulate_click(unban_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let confirm_btn = cx.debug_bounds("unban-confirm-201").unwrap().center();
    cx.simulate_click(confirm_btn, Modifiers::default());
    cx.run_until_parked();
    let ok_seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::GuildBans(m) => m.unban_seqs[&Snowflake(201)],
        _ => panic!("expected GuildBans"),
    });
    assert!(ok_seq > stale_list_seq);
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![
                UiEvent::MemberUnbanned { seq: ok_seq, guild_id: GUILD, user_id: Snowflake(201), error: None },
                UiEvent::GuildBansLoaded {
                    seq: stale_list_seq,
                    guild_id: GUILD,
                    result: Ok(vec![ban_entry(201, "alice", "spam"), ban_entry(202, "bob", "troll")]),
                },
            ],
            cx,
        );
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(
        &v.overlay,
        Overlay::GuildBans(m) if m.bans.len() == 1 && m.bans[0].user.id == Snowflake(202)
    )));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    let composer_focused = cx.update(|window, cx| view.read(cx).composer.read(cx).focus_handle(cx).is_focused(window));
    assert!(composer_focused);

    // Switching place away from guild dismisses GuildBans modal.
    draw(cx);
    cx.update(|window, app| view.update(app, |v, cx| v.open_guild_bans(window, cx)));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::GuildBans(_))));
    view.update(cx, |v, cx| v.select_place(Place::Home, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
}

#[gpui_kit::test]
fn moderation_and_bans_modals_isolate_global_shortcuts(cx: &mut TestAppContext) {
    let (_rt, _backend, view, cx) = open_guild(cx, ME, vec![]);
    focus_composer(&view, cx);

    open_popout_for(&view, cx, LOW_USER);
    let kick_btn = cx.debug_bounds("profile-kick-btn").unwrap().center();
    cx.simulate_click(kick_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    cx.simulate_keystrokes("ctrl-k alt-up alt-down ctrl-shift-n");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| {
        matches!(v.overlay, Overlay::MemberModeration(_)) && v.selected_channel == Some(GENERAL)
    }));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);

    cx.update(|window, app| view.update(app, |v, cx| v.open_guild_bans(window, cx)));
    cx.run_until_parked();
    draw(cx);

    cx.simulate_keystrokes("ctrl-k alt-up alt-down ctrl-shift-n");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| {
        matches!(v.overlay, Overlay::GuildBans(_)) && v.selected_channel == Some(GENERAL)
    }));
}

#[gpui_kit::test]
fn member_menu_roles_submenu_follows_role_management_permission(cx: &mut TestAppContext) {
    let open_menu = |view: &gpui_kit::Entity<ClientView>, vcx: &mut gpui_kit::VisualTestContext, user| {
        view.update(vcx, |v, cx| v.open_member_context_menu(user, point(px(300.), px(200.)), cx));
        vcx.run_until_parked();
        draw(vcx);
    };
    // The guild owner manages every role: the submenu lists them and marks the member's own.
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, ME, vec![]);
        open_menu(&view, vcx, LOW_USER);
        assert!(vcx.debug_bounds("member-menu-roles").is_some());
        assert!(vcx.debug_bounds("member-role-1003").is_none());
        view.update(vcx, |v, cx| v.set_member_roles_submenu(true, cx));
        vcx.run_until_parked();
        draw(vcx);
        assert!(vcx.debug_bounds("member-roles-submenu").is_some());
        for selector in ["member-role-1004", "member-role-1002", "member-role-1001", "member-role-1003"] {
            assert!(vcx.debug_bounds(selector).is_some(), "{selector}");
        }
    }
    // A plain member only sees a read-only list, and nothing for a member without roles.
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, OWNER, vec![ROLE_LOW]);
        open_menu(&view, vcx, LOW_USER);
        assert!(vcx.debug_bounds("member-menu-roles").is_some());
        view.update(vcx, |v, cx| v.set_member_roles_submenu(true, cx));
        vcx.run_until_parked();
        draw(vcx);
        assert!(vcx.debug_bounds("member-role-1003").is_some());
        assert!(vcx.debug_bounds("member-role-1004").is_none());
        open_menu(&view, vcx, OWNER);
        assert!(vcx.debug_bounds("member-menu-roles").is_none());
    }
}

#[gpui_kit::test]
fn profile_popout_add_role_button_needs_a_toggleable_role(cx: &mut TestAppContext) {
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, ME, vec![]);
        open_popout_for(&view, vcx, LOW_USER);
        assert!(vcx.debug_bounds("profile-add-role-btn").is_some());
        assert!(vcx.debug_bounds("profile-roles-checklist").is_none());
        let button = vcx.debug_bounds("profile-add-role-btn").unwrap().center();
        vcx.simulate_click(button, Modifiers::default());
        vcx.run_until_parked();
        draw(vcx);
        assert!(vcx.debug_bounds("profile-roles-checklist").is_some());
        assert!(vcx.debug_bounds("profile-role-1003").is_some());
    }
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, OWNER, vec![ROLE_LOW]);
        open_popout_for(&view, vcx, LOW_USER);
        assert!(vcx.debug_bounds("profile-add-role-btn").is_none());
    }
}

fn search_hit(id: u64, username: &str, nick: Option<&str>) -> fluxer_client_core::rest::GuildMemberSearchHit {
    fluxer_client_core::rest::GuildMemberSearchHit {
        user_id: id.to_string(),
        username: username.into(),
        discriminator: None,
        global_name: None,
        nickname: nick.map(str::to_owned),
        role_ids: vec![ROLE_LOW.0.to_string()],
        joined_at: Some(1_700_000_000.0),
        is_bot: false,
    }
}

#[gpui_kit::test]
fn guild_members_search_sends_query_role_filter_pages_and_drops_stale_results(cx: &mut TestAppContext) {
    use fluxer_client_core::rest::{GuildMemberSearchRequest, GuildMemberSearchResponse};
    let (_rt, backend, view, cx) = open_guild(cx, OWNER, vec![ROLE_MOD_HIGH]);
    cx.update(|window, app| view.update(app, |v, cx| v.open_guild_members(window, cx)));
    cx.run_until_parked();
    draw(cx);
    let request = |query: Option<&str>, offset: u32, roles: &[Snowflake]| ModerationCall::SearchMembers {
        guild_id: GUILD,
        request: GuildMemberSearchRequest {
            query: query.map(str::to_owned),
            limit: 25,
            offset,
            role_ids: roles.iter().map(ToString::to_string).collect(),
            sort_by: Some("joinedAt"),
            sort_order: Some("desc"),
        },
    };
    assert_eq!(*lock_sent(&backend.sent_moderation), vec![request(None, 0, &[])]);
    let first_seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::GuildMembers(m) => m.seq,
        _ => panic!("expected GuildMembers"),
    });

    // A query plus a role filter produce one new request; the earlier response is now stale.
    cx.update(|window, app| {
        view.update(app, |v, cx| {
            if let Overlay::GuildMembers(m) = &v.overlay {
                m.search_input.update(cx, |s, cx| s.set_value("  ann  ", window, cx));
            }
            v.toggle_member_role_filter(ROLE_LOW, cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(
        lock_sent(&backend.sent_moderation).last().cloned(),
        Some(request(Some("ann"), 0, &[ROLE_LOW]))
    );
    view.update(cx, |v, cx| {
        v.finish_member_search(
            first_seq,
            GUILD,
            Ok(GuildMemberSearchResponse { members: vec![search_hit(7, "stale", None)], total_result_count: 1, indexing: false }),
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::GuildMembers(m) if m.members.is_empty() && m.loading)));

    let seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::GuildMembers(m) => m.seq,
        _ => panic!("expected GuildMembers"),
    });
    view.update(cx, |v, cx| {
        v.finish_member_search(
            seq,
            GUILD,
            Ok(GuildMemberSearchResponse {
                members: vec![search_hit(8, "ann", Some("Annie")), search_hit(9, "anna", None)],
                total_result_count: 60,
                indexing: false,
            }),
            cx,
        );
    });
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(
        &v.overlay,
        Overlay::GuildMembers(m) if m.members.len() == 2 && m.total == 60 && !m.loading
    )));
    assert!(cx.debug_bounds("guild-member-row-8").is_some());

    // A row click opens the profile on top of the Members modal; dismissing it returns to the list.
    let row = cx.debug_bounds("guild-member-row-8").unwrap();
    cx.simulate_click(row.center(), Modifiers::default());
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::Profile(_))
        && matches!(&v.overlay_parent, Some(Overlay::GuildMembers(_)))));
    cx.update(|window, app| view.update(app, |v, cx| v.dismiss_profile(window, cx)));
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::GuildMembers(m) if m.members.len() == 2)
        && v.overlay_parent.is_none()));

    // Right-clicking a row opens the member menu over the modal; dismissing restores the modal.
    let row = cx.debug_bounds("guild-member-row-8").unwrap();
    cx.simulate_mouse_down(row.center(), gpui_kit::MouseButton::Right, Modifiers::default());
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(
        &v.overlay,
        Overlay::ChannelPopout(p) if matches!(p.kind, crate::ui::channel_popouts::ChannelPopoutKind::MemberContextMenu { .. })
    ) && matches!(&v.overlay_parent, Some(Overlay::GuildMembers(_)))));
    assert!(cx.debug_bounds("member-menu-profile").is_some());
    assert!(cx.debug_bounds("member-menu-mention").is_none());
    cx.update(|window, app| view.update(app, |v, cx| v.dismiss_profile(window, cx)));
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::GuildMembers(m) if m.members.len() == 2)
        && v.overlay_parent.is_none()));
    // The menu's Profile item swaps the menu for the profile, still over the modal.
    cx.simulate_mouse_down(row.center(), gpui_kit::MouseButton::Right, Modifiers::default());
    draw(cx);
    let item = cx.debug_bounds("member-menu-profile").unwrap();
    cx.simulate_click(item.center(), Modifiers::default());
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::Profile(_))
        && matches!(&v.overlay_parent, Some(Overlay::GuildMembers(_)))));
    cx.update(|window, app| view.update(app, |v, cx| v.dismiss_profile(window, cx)));

    // Next page keeps the query and role filter and advances the offset by one page.
    view.update(cx, |v, cx| v.member_search_page(true, cx));
    assert_eq!(
        lock_sent(&backend.sent_moderation).last().cloned(),
        Some(request(Some("ann"), 25, &[ROLE_LOW]))
    );
    // Removing the role filter returns to the first page without the role.
    view.update(cx, |v, cx| v.toggle_member_role_filter(ROLE_LOW, cx));
    assert_eq!(lock_sent(&backend.sent_moderation).last().cloned(), Some(request(Some("ann"), 0, &[])));
}

#[gpui_kit::test]
fn guild_members_search_requires_a_member_management_permission(cx: &mut TestAppContext) {
    let (_rt, backend, view, cx) = open_guild(cx, OWNER, vec![ROLE_LOW]);
    cx.update(|window, app| view.update(app, |v, cx| v.open_guild_members(window, cx)));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert!(lock_sent(&backend.sent_moderation).is_empty());
}

fn open_member_menu(view: &gpui_kit::Entity<ClientView>, cx: &mut gpui_kit::VisualTestContext, user: Snowflake) {
    view.update(cx, |v, cx| v.open_member_context_menu(user, point(px(300.), px(200.)), cx));
    cx.run_until_parked();
    draw(cx);
}

const MENU_ADMIN_ITEMS: [&str; 4] = ["member-menu-change-nickname", "member-menu-timeout", "member-menu-kick", "member-menu-ban"];

#[gpui_kit::test]
fn member_menu_management_items_follow_permissions_and_hierarchy(cx: &mut TestAppContext) {
    let shown = |cx: &mut gpui_kit::VisualTestContext| MENU_ADMIN_ITEMS.map(|id| cx.debug_bounds(id).is_some());
    // A moderator with kick/ban/timeout/nickname permissions sees all four on a lower-ranked member.
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, OWNER, vec![ROLE_MOD_HIGH]);
        open_member_menu(&view, vcx, LOW_USER);
        assert_eq!(shown(vcx), [true, true, true, true]);
        // Equal/higher rank, administrators and the owner are off limits; only the own nickname is editable.
        for target in [PEER_MOD, ADMIN_USER, OWNER] {
            open_member_menu(&view, vcx, target);
            assert_eq!(shown(vcx), [false; 4], "{target:?}");
        }
        open_member_menu(&view, vcx, ME);
        assert_eq!(shown(vcx), [true, false, false, false]);
    }
    // Without any moderation permission the menu has no management entries.
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, OWNER, vec![ROLE_LOW]);
        open_member_menu(&view, vcx, LOW_USER);
        assert_eq!(shown(vcx), [false; 4]);
    }
    // Only kick and ban permissions: no nickname/timeout entries.
    {
        let mut sub_cx = cx.clone();
        let (_rt, _backend, view, vcx) = open_guild(&mut sub_cx, OWNER, vec![ROLE_MOD_TIE]);
        open_member_menu(&view, vcx, LOW_USER);
        assert_eq!(shown(vcx), [false, false, true, true]);
    }
}

#[gpui_kit::test]
fn member_menu_items_open_their_own_modals_and_timeout_toggles_to_remove(cx: &mut TestAppContext) {
    let (_rt, backend, view, cx) = open_guild(cx, OWNER, vec![ROLE_MOD_HIGH]);
    let click_item = |cx: &mut gpui_kit::VisualTestContext, id: &'static str| {
        let center = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} drawn")).center();
        cx.simulate_click(center, Modifiers::default());
        cx.run_until_parked();
        draw(cx);
    };
    let kind_of = |view: &gpui_kit::Entity<ClientView>, cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| match &v.overlay {
            Overlay::MemberModeration(m) if m.user_id == LOW_USER => Some(m.kind.clone()),
            _ => None,
        })
    };
    let expected = [
        ("member-menu-kick", ModerationKind::Kick),
        ("member-menu-ban", ModerationKind::Ban),
        ("member-menu-timeout", ModerationKind::Timeout),
        ("member-menu-change-nickname", ModerationKind::Nickname { is_self: false, original_nick: "Ally".to_owned() }),
    ];
    for (id, kind) in expected {
        open_member_menu(&view, cx, LOW_USER);
        click_item(cx, id);
        assert_eq!(kind_of(&view, cx), Some(kind), "{id}");
        // Opening the modal never sends anything: it waits for the confirm button.
        assert!(lock_sent(&backend.sent_moderation).is_empty(), "{id}");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }

    backend.state().apply(&Dispatch {
        t: "GUILD_MEMBER_UPDATE".to_owned(),
        s: 2,
        d: json!({
            "guild_id": GUILD.to_string(),
            "user": { "id": LOW_USER.to_string(), "username": "alice", "global_name": "Alice" },
            "roles": [ROLE_LOW.to_string()],
            "communication_disabled_until": "2999-01-01T00:00:00Z"
        }),
    });
    open_member_menu(&view, cx, LOW_USER);
    click_item(cx, "member-menu-timeout");
    assert_eq!(kind_of(&view, cx), Some(ModerationKind::RemoveTimeout));
    assert!(cx.debug_bounds("mod-timeout-clear").is_some());
    assert!(lock_sent(&backend.sent_moderation).is_empty());
}

#[gpui_kit::test]
fn member_menu_over_members_modal_returns_to_the_modal_after_the_moderation_modal(cx: &mut TestAppContext) {
    use fluxer_client_core::rest::GuildMemberSearchResponse;
    let (_rt, _backend, view, cx) = open_guild(cx, OWNER, vec![ROLE_MOD_HIGH]);
    cx.update(|window, app| view.update(app, |v, cx| v.open_guild_members(window, cx)));
    cx.run_until_parked();
    let seq = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::GuildMembers(m) => m.seq,
        _ => panic!("expected GuildMembers"),
    });
    view.update(cx, |v, cx| {
        v.finish_member_search(
            seq,
            GUILD,
            Ok(GuildMemberSearchResponse { members: vec![search_hit(LOW_USER.0, "alice", None)], total_result_count: 1, indexing: false }),
            cx,
        );
    });
    draw(cx);
    let in_members_modal = |view: &gpui_kit::Entity<ClientView>, cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::GuildMembers(_)) && v.overlay_parent.is_none())
    };
    let row = cx.debug_bounds("guild-member-row-202").unwrap();
    for (item, cancel_with_button) in [("member-menu-kick", true), ("member-menu-ban", false)] {
        cx.simulate_mouse_down(row.center(), gpui_kit::MouseButton::Right, Modifiers::default());
        draw(cx);
        let center = cx.debug_bounds(item).unwrap().center();
        cx.simulate_click(center, Modifiers::default());
        cx.run_until_parked();
        draw(cx);
        assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::MemberModeration(_))
            && matches!(&v.overlay_parent, Some(Overlay::GuildMembers(_)))));
        if cancel_with_button {
            let cancel = cx.debug_bounds("moderation-cancel").unwrap().center();
            cx.simulate_click(cancel, Modifiers::default());
        } else {
            cx.simulate_keystrokes("escape");
        }
        cx.run_until_parked();
        draw(cx);
        assert!(in_members_modal(&view, cx), "{item}");
    }
}

#[gpui_kit::test]
fn community_report_modal_waits_for_the_server_flow_and_stops_at_the_summary(cx: &mut TestAppContext) {
    use fluxer_client_core::rest::{ReportFlowOption, ReportFlowResponse, ReportFlowScreen};
    let (_rt, _backend, view, cx) = open_guild(cx, OWNER, vec![ROLE_LOW]);
    view.update_in(cx, |v, window, cx| v.open_report_guild_modal(GUILD, "Test Guild".to_owned(), window, cx));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("report-guild-preview").is_some(), "the reported community is previewed");
    assert!(cx.debug_bounds("report-opt-0").is_none(), "no options before the server flow arrives");

    let (seq, guild_id) = view.read_with(cx, |v, _| match &v.overlay {
        Overlay::ReportMessage(m) => (m.seq, m.guild.as_ref().map(|(id, _)| *id)),
        _ => panic!("report modal open"),
    });
    assert_eq!(guild_id, Some(GUILD));
    let flow = ReportFlowResponse {
        revision_hash: "rev1".to_owned(),
        start_screen_id: "root_guild".to_owned(),
        screens: vec![ReportFlowScreen {
            id: "root_guild".to_owned(),
            kind: "select".to_owned(),
            title: Some("Report community".to_owned()),
            subtitle: None,
            options: vec![ReportFlowOption {
                id: "spam".to_owned(),
                label: "Spam".to_owned(),
                reason: Some("spam".to_owned()),
                ..Default::default()
            }],
            ..Default::default()
        }],
        notices: Vec::new(),
    };
    view.update(cx, |v, _| v.apply_report_flow_loaded(seq, Ok(flow)));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("report-opt-0").is_some());
    view.update(cx, |v, _| {
        let Overlay::ReportMessage(m) = &mut v.overlay else { panic!("report modal open") };
        m.choose_option("spam");
        let req = m.build_submission();
        assert_eq!(m.target_type(), "guild");
        assert_eq!(req.guild_id.as_deref(), Some(GUILD.to_string().as_str()));
        assert!(req.channel_id.is_none() && req.message_id.is_none());
        assert!(matches!(m.step, crate::ui::report_modal::ReportStep::Summary { .. }));
    });
}
