use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;

use fluxer_client_core::Dispatch;
use fluxer_client_core::state::{ClientState, NotificationKind, Snowflake};
use serde_json::{Value, json};

use super::*;
use crate::backend::apply_dispatch as apply_with_speech;

pub(crate) const GUILD: u64 = 1;
pub(crate) const GENERAL: u64 = 11;
pub(crate) const DM: u64 = 21;
pub(crate) const GROUP: u64 = 22;
pub(crate) const ME: u64 = 100;
pub(crate) const ALICE: u64 = 201;
const NOW: i64 = 1_763_000_100_000;

fn dispatch(t: &str, d: Value) -> Dispatch {
    Dispatch { t: t.to_owned(), s: 1, d }
}

fn ready() -> Dispatch {
    dispatch(
        "READY",
        json!({
            "session_id": "s",
            "user": { "id": ME.to_string(), "username": "me" },
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Rust Port", "owner_id": "999" },
                "roles": [
                    { "id": GUILD.to_string(), "name": "@everyone", "permissions": "3072" },
                    { "id": "5", "name": "helpers", "permissions": "0" }
                ],
                "channels": [{ "id": GENERAL.to_string(), "type": 0, "name": "general", "position": 0 }],
                "members": [
                    { "user": { "id": ME.to_string(), "username": "me" }, "roles": [] },
                    { "user": { "id": ALICE.to_string(), "username": "alice" }, "nick": "Ali", "roles": [] }
                ]
            }],
            "private_channels": [
                { "id": DM.to_string(), "type": 1, "recipients": [{ "id": ALICE.to_string(), "username": "alice", "global_name": "Alice" }] },
                { "id": GROUP.to_string(), "type": 3, "name": "Weekend", "recipients": [{ "id": ALICE.to_string(), "username": "alice" }] }
            ],
            "read_states": []
        }),
    )
}

fn state() -> Mutex<ClientState> {
    let mut state = ClientState::new();
    state.apply(&ready());
    Mutex::new(state)
}

pub(crate) fn message_create(id: u64, channel: u64, author: u64, content: &str) -> Dispatch {
    dispatch(
        "MESSAGE_CREATE",
        json!({
            "id": id.to_string(),
            "channel_id": channel.to_string(),
            "author": { "id": author.to_string(), "username": "alice", "global_name": "Alice" },
            "content": content,
            "timestamp": "2026-11-18T10:00:00+00:00",
            "mentions": [{ "id": ME.to_string(), "username": "me" }]
        }),
    )
}

fn focus(focused: bool, viewing: Option<u64>) -> NotifyFocus {
    let f = NotifyFocus::default();
    f.set_focused(focused);
    f.set_viewing(viewing.map(Snowflake));
    f
}

fn apply_dispatch(state: &Mutex<ClientState>, d: &Dispatch, focus: &NotifyFocus, now: i64) -> (bool, Option<Notification>) {
    let (changed, toast, _, _) = apply_with_speech(state, d, focus, now);
    (changed, toast)
}

#[test]
fn incoming_speech_obeys_mode_and_explicit_command_setting() {
    use TtsNotificationMode::{All, Current, Never};
    let state = state();
    let mut message = message_create(5100, GENERAL, ALICE, "hello");
    let (_, _, speech, _) = apply_with_speech(&state, &message, &focus(false, Some(DM)), NOW);
    let speech = speech.expect("other channel");
    assert!(speech.should_play(All));
    assert!(!speech.should_play(Current) && !speech.should_play(Never));

    let (_, _, speech, _) = apply_with_speech(&state, &message, &focus(true, Some(GENERAL)), NOW);
    assert!(speech.expect("viewed channel").should_play(Current));
    message.d["tts"] = json!(true);
    let (_, _, speech, _) = apply_with_speech(&state, &message, &focus(true, Some(GENERAL)), NOW);
    assert!(speech.expect("explicit command").should_play(Never));

    let mut locked = state.lock().expect("lock");
    let patch = UserSettingsPatch::with_enable_tts_command(&locked.user_settings.raw, false).expect("patch");
    locked.apply(&dispatch("USER_SETTINGS_UPDATE", serde_json::to_value(patch).expect("serialize")));
    drop(locked);
    let (_, _, speech, _) = apply_with_speech(&state, &message, &focus(true, Some(GENERAL)), NOW);
    assert!(!speech.expect("plain message with command disabled").should_play(Never));
}

#[test]
fn guild_message_builds_title_and_resolved_body() {
    let state = state();
    let d = message_create(5000, GENERAL, ALICE, "hey <@100> see <#11> <@&5> <:blob:77> <t:1>");
    let (changed, n) = apply_dispatch(&state, &d, &focus(false, None), NOW);
    let _ = changed;
    let n = n.expect("notifies");
    assert_eq!(n.kind, NotificationKind::Message);
    assert_eq!(n.title, "Ali #general (Rust Port)");
    assert_eq!(n.body, "hey @me see #general @helpers :blob: <t:1>");
    assert_eq!((n.guild_id, n.channel_id, n.message_id), (Some(Snowflake(GUILD)), Snowflake(GENERAL), Snowflake(5000)));
}

#[test]
fn dm_and_group_titles() {
    let state = state();
    let (_, dm) = apply_dispatch(&state, &message_create(5001, DM, ALICE, "yo"), &focus(false, None), NOW);
    let dm = dm.expect("dm notifies");
    assert_eq!((dm.kind, dm.title.as_str(), dm.guild_id), (NotificationKind::DirectMessage, "Alice", None));
    let (_, group) = apply_dispatch(&state, &message_create(5002, GROUP, ALICE, "yo"), &focus(false, None), NOW);
    assert_eq!(group.expect("group notifies").title, "Alice (Weekend)");
}

#[test]
fn focused_viewed_channel_is_sound_only_and_other_events_never_notify() {
    let state = state();
    let d = message_create(5003, GENERAL, ALICE, "hi");
    let (_, n) = apply_dispatch(&state, &d, &focus(true, Some(GENERAL)), NOW);
    assert_eq!(n.map(|n| n.kind), Some(NotificationKind::SameChannelSound));
    // Unfocused while viewing it: a full notification.
    let (_, n) = apply_dispatch(&state, &message_create(5004, GENERAL, ALICE, "hi"), &focus(false, Some(GENERAL)), NOW);
    assert_eq!(n.map(|n| n.kind), Some(NotificationKind::Message));
    let typing = dispatch("TYPING_START", json!({ "channel_id": GENERAL.to_string(), "user_id": ALICE.to_string() }));
    assert_eq!(apply_dispatch(&state, &typing, &focus(false, None), NOW).1, None);
    // Own messages never notify.
    assert_eq!(apply_dispatch(&state, &message_create(5005, GENERAL, ME, "mine"), &focus(false, None), NOW).1, None);
}

#[test]
fn muted_guild_and_dnd_are_silent() {
    let state = state();
    state.lock().expect("lock").apply(&dispatch(
        "USER_GUILD_SETTINGS_UPDATE",
        json!({ "guild_id": GUILD.to_string(), "muted": true }),
    ));
    let (_, n) = apply_dispatch(&state, &message_create(5006, GENERAL, ALICE, "hi"), &focus(false, None), NOW);
    assert_eq!(n, None, "muted guild");
    state.lock().expect("lock").apply(&dispatch("USER_SETTINGS_UPDATE", json!({ "status": "dnd" })));
    let (_, n) = apply_dispatch(&state, &message_create(5007, DM, ALICE, "hi"), &focus(false, None), NOW);
    assert_eq!(n, None, "do not disturb");
}

/// Spoilers never reach the notification centre (`hideSpoilers`).
#[test]
fn spoilers_are_hidden_in_the_toast_body() {
    assert_eq!(hide_spoilers("a ||secret|| b ||x\ny|| c"),"a █████ b █████ c");
    assert_eq!(hide_spoilers("open || only"), "open || only");
    assert_eq!(hide_spoilers("||||"), "||||");
    let state = state();
    let d = message_create(5010, DM, ALICE, "the code is ||1234||");
    let (_, n) = apply_dispatch(&state, &d, &focus(false, None), NOW);
    assert_eq!(n.map(|n| n.body).as_deref(), Some("the code is █████"));
}

#[test]
fn file_only_body() {
    let state = state();
    let mut d = message_create(5008, DM, ALICE, "");
    d.d["attachments"] = json!([{ "id": "1", "filename": "a.png" }, { "id": "2", "filename": "b.png" }]);
    let (_, n) = apply_dispatch(&state, &d, &focus(false, None), NOW);
    assert_eq!(n.expect("notifies").body, "Sent 2 attachments");
}

/// Records what the notifier did.
#[derive(Clone, Default)]
pub(crate) struct Recorder {
    pub toasts: Rc<RefCell<Vec<Toast>>>,
    pub sounds: Rc<RefCell<Vec<Sound>>>,
}

impl Toaster for Recorder {
    fn show(&self, toast: Toast) {
        self.toasts.borrow_mut().push(toast);
    }
}

impl SoundPlayer for Recorder {
    fn play(&self, sound: Sound) {
        self.sounds.borrow_mut().push(sound);
    }
}

impl Recorder {
    pub(crate) fn notifier(&self) -> Notifier {
        Notifier::new(Box::new(self.clone()), Box::new(self.clone()))
    }
}

pub(crate) fn notification(kind: NotificationKind, message_id: u64) -> Notification {
    Notification {
        kind,
        guild_id: Some(Snowflake(GUILD)),
        channel_id: Snowflake(GENERAL),
        message_id: Snowflake(message_id),
        title: "Ali #general (Rust Port)".to_owned(),
        body: "hey @me".to_owned(),
    }
}

#[test]
fn notifier_toasts_plays_and_dedupes() {
    let rec = Recorder::default();
    let mut notifier = rec.notifier();
    assert_eq!(notifier.handle(&notification(NotificationKind::Message, 1)), Outcome::Toast);
    assert_eq!(notifier.handle(&notification(NotificationKind::Message, 1)), Outcome::Nothing, "same message");
    assert_eq!(notifier.handle(&notification(NotificationKind::SameChannelSound, 2)), Outcome::SoundOnly);
    assert_eq!(*rec.sounds.borrow(), [Sound::Message, Sound::SameChannel]);
    let toasts = rec.toasts.borrow();
    assert_eq!(toasts.len(), 1);
    assert_eq!(
        toasts[0],
        Toast {
            guild_id: Some(Snowflake(GUILD)),
            channel_id: Snowflake(GENERAL),
            message_id: Snowflake(1),
            title: "Ali #general (Rust Port)".to_owned(),
            body: "hey @me".to_owned()
        }
    );
    drop(toasts);
    notifier.enabled = false;
    assert_eq!(notifier.handle(&notification(NotificationKind::DirectMessage, 3)), Outcome::Nothing);
    assert_eq!(rec.sounds.borrow().len(), 2, "disabled: no sound");
}

#[test]
fn message_sound_switches_gate_only_the_sound() {
    let rec = Recorder::default();
    let mut notifier = rec.notifier();
    notifier.set_sound_enabled("message", false);
    assert_eq!(notifier.handle(&notification(NotificationKind::Message, 1)), Outcome::Toast);
    assert!(rec.sounds.borrow().is_empty(), "community message sound switched off");
    let mut dm = notification(NotificationKind::DirectMessage, 2);
    dm.guild_id = None;
    notifier.handle(&dm);
    assert_eq!(*rec.sounds.borrow(), [Sound::DirectMessage], "direct messages have their own switch");
    notifier.set_sound_enabled("same_channel_message", false);
    assert_eq!(notifier.handle(&notification(NotificationKind::SameChannelSound, 3)), Outcome::Nothing);
    notifier.preview(Sound::SameChannel);
    assert_eq!(rec.sounds.borrow().last(), Some(&Sound::SameChannel), "preview ignores the switches");
    assert_eq!(super::sound_for_setting_id("stream_end"), Some(Sound::ScreenShareStop));
    assert_eq!(super::sound_for_setting_id("incoming_ring"), Some(Sound::IncomingRing));
}

#[test]
fn streamer_mode_gates_sounds_and_toasts() {
    let rec = Recorder::default();
    let mut notifier = Notifier::new(Box::new(rec.clone()), Box::new(rec.clone()));
    let mut sm = crate::prefs::StreamerModePrefs::default();
    sm.manual_enabled = true;
    notifier.sync_streamer_mode(&sm);

    assert_eq!(notifier.handle(&notification(NotificationKind::Message, 10)), Outcome::Nothing);
    assert_eq!(notifier.handle(&notification(NotificationKind::SameChannelSound, 11)), Outcome::Nothing);
    assert!(!notifier.play_voice(Sound::UserJoin, std::time::Instant::now()));
    assert!(!notifier.start_incoming_ring());
    assert!(rec.toasts.borrow().is_empty());
    assert!(rec.sounds.borrow().is_empty());

    // Allowing sounds while keeping notifications paused plays sound only.
    sm.disable_sounds = false;
    notifier.sync_streamer_mode(&sm);
    assert_eq!(notifier.handle(&notification(NotificationKind::Message, 12)), Outcome::SoundOnly);
    assert!(rec.toasts.borrow().is_empty());
    assert_eq!(*rec.sounds.borrow(), [Sound::Message]);

    // Turning streamer mode off restores normal toasts and sounds.
    sm.manual_enabled = false;
    notifier.sync_streamer_mode(&sm);
    assert_eq!(notifier.handle(&notification(NotificationKind::Message, 13)), Outcome::Toast);
    assert_eq!(rec.toasts.borrow().len(), 1);
}

#[test]
fn modal_open_plays_regular_sound_without_toast_and_respects_dnd() {
    let state = state();
    let f = focus(true, Some(GENERAL));
    f.set_modal_open(true);
    let d = message_create(5200, GENERAL, ALICE, "modal open");
    let (_, n) = apply_dispatch(&state, &d, &f, NOW);
    let n = n.expect("obscured notification");
    assert_eq!(n.kind, NotificationKind::ObscuredMessage);

    let rec = Recorder::default();
    let mut notifier = Notifier::new(Box::new(rec.clone()), Box::new(rec.clone()));
    assert_eq!(notifier.handle(&n), Outcome::SoundOnly);
    assert!(rec.toasts.borrow().is_empty(), "modal open must not show a toast");
    assert_eq!(*rec.sounds.borrow(), [Sound::Message]);

    // DM while modal open plays DirectMessage sound, no toast.
    let f_dm = focus(true, Some(DM));
    f_dm.set_modal_open(true);
    let d_dm = message_create(5201, DM, ALICE, "dm modal open");
    let (_, n_dm) = apply_dispatch(&state, &d_dm, &f_dm, NOW);
    let n_dm = n_dm.expect("obscured dm notification");
    assert_eq!(n_dm.kind, NotificationKind::ObscuredDirectMessage);
    assert_eq!(notifier.handle(&n_dm), Outcome::SoundOnly);
    assert!(rec.toasts.borrow().is_empty());
    assert_eq!(rec.sounds.borrow().last(), Some(&Sound::DirectMessage));

    // The modal only suppresses toasts for the channel open behind it.
    let d_other = message_create(5202, DM, ALICE, "another channel");
    let (_, n_other) = apply_dispatch(&state, &d_other, &f, NOW);
    assert_eq!(notifier.handle(&n_other.expect("other channel notification")), Outcome::Toast);
}

#[test]
fn relationship_add_notifies_incoming_request_and_friend_accept_with_dedupe() {
    let state = state();
    let f = focus(false, None);
    let incoming = dispatch(
        "RELATIONSHIP_ADD",
        json!({
            "id": "200",
            "type": 3,
            "user": { "id": "200", "username": "alice", "global_name": "Alice" }
        }),
    );
    let (_, _, _, rel) = apply_with_speech(&state, &incoming, &f, NOW);
    let rel = rel.expect("incoming friend request notification");
    assert_eq!(rel.title, "Friend request");
    assert_eq!(rel.body, "Alice sent you a friend request");

    let rec = Recorder::default();
    let mut notifier = Notifier::new(Box::new(rec.clone()), Box::new(rec.clone()));
    assert_eq!(notifier.handle_relationship(&rel), Outcome::Toast);
    assert_eq!(notifier.handle_relationship(&rel), Outcome::Nothing, "duplicate relationship key deduped");
    assert_eq!(rec.toasts.borrow().len(), 1);
    assert_eq!(*rec.sounds.borrow(), [Sound::Message]);

    let accepted = dispatch(
        "RELATIONSHIP_ADD",
        json!({
            "id": "200",
            "type": 1,
            "user": { "id": "200", "username": "alice", "global_name": "Alice" }
        }),
    );
    let (_, _, _, rel2) = apply_with_speech(&state, &accepted, &f, NOW);
    let rel2 = rel2.expect("friend accepted notification");
    assert_eq!(rel2.title, "Friend added");
    assert_eq!(rel2.body, "Alice is now your friend!");
    assert_eq!(notifier.handle_relationship(&rel2), Outcome::Toast);
    assert_eq!(rec.toasts.borrow().len(), 2);
}
