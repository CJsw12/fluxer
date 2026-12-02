//! Headless tests for notifications (fake toaster / sound player) and the
//! attachment tray and multipart send (the backend's test log).

use bytes::Bytes;
use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::UploadSource;
use fluxer_client_core::state::{ATTACHMENT_FLAG_SPOILER, MessageState, NotificationKind, Snowflake};
use gpui_kit::{ClipboardItem, TestAppContext};
use serde_json::json;

use crate::backend::{UiEvent, UploadFailure, lock_sent};
use crate::notify::Sound;
use crate::notify::tests::{Recorder, notification};
use crate::tests::{backend_with_fixture, draw, focus_composer, open_client, open_general, runtime};
use crate::ui::attachments::{NewFile, Preview, text_file};
use crate::ui::overlay::Overlay;
use crate::view_model::Place;

const GUILD: Snowflake = Snowflake(1);
const GENERAL: Snowflake = Snowflake(11);

fn upload_failure(nonce: Snowflake, message: &str, uncertain: bool) -> UiEvent {
    UiEvent::UploadEnded { nonce, error: Some(UploadFailure { message: message.to_owned(), uncertain, ..UploadFailure::default() }) }
}

fn bytes_file(name: &str, size: u64) -> NewFile {
    NewFile {
        source: UploadSource::Bytes(Bytes::from_static(b"data")),
        name: name.to_owned(),
        mime: crate::ui::attachments::mime_for(name).map(str::to_owned),
        size,
        preview: Preview::None,
    }
}

#[gpui_kit::test]
fn notify_events_reach_the_toaster_and_sound_player(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    let rec = Recorder::default();
    view.update(cx, |v, _| v.notifier = rec.notifier());

    let toast = notification(NotificationKind::Message, 9001);
    view.update(cx, |v, cx| v.handle_events(vec![UiEvent::Notify(toast)], cx));
    let same = notification(NotificationKind::SameChannelSound, 9002);
    view.update(cx, |v, cx| v.handle_events(vec![UiEvent::Notify(same)], cx));
    assert_eq!(rec.toasts.borrow().len(), 1, "same-channel message: sound only");
    assert_eq!(rec.toasts.borrow()[0].title, "Ali #general (Rust Port)");
    assert_eq!(rec.toasts.borrow()[0].body, "hey @me");
    assert_eq!(*rec.sounds.borrow(), [Sound::Message, Sound::SameChannel]);

    // The header bell turns both off.
    view.update(cx, |v, cx| v.toggle_notifications(cx));
    let muted = notification(NotificationKind::DirectMessage, 9003);
    view.update(cx, |v, cx| v.handle_events(vec![UiEvent::Notify(muted)], cx));
    assert_eq!((rec.toasts.borrow().len(), rec.sounds.borrow().len()), (1, 2));
    drop(rt);
}

#[gpui_kit::test]
fn toast_click_opens_the_channel_and_focus_is_shared(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    assert_eq!(backend.notify_focus().viewing(), None);
    let target_msg = Snowflake(9123);
    let click = UiEvent::NotificationClicked {
        guild_id: Some(GUILD),
        channel_id: GENERAL,
        message_id: target_msg,
    };
    view.update(cx, |v, cx| v.handle_events(vec![click], cx));
    cx.run_until_parked();
    draw(cx);
    view.read_with(cx, |v, _| {
        assert_eq!((v.place, v.selected_channel), (Place::Guild(GUILD), Some(GENERAL)));
        assert!(
            v.highlighted_message == Some((GENERAL, target_msg))
                || v.pending_jump
                    .as_ref()
                    .is_some_and(|(ch, target)| *ch == GENERAL && format!("{target:?}").contains(&target_msg.0.to_string())),
            "notification click should jump to and highlight the target message"
        );
    });
    assert_eq!(backend.notify_focus().viewing(), Some(GENERAL), "the gateway task sees the viewed channel");
    drop(rt);
}

#[gpui_kit::test]
fn tray_add_remove_spoiler_and_limits(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend, events);

    view.update(cx, |v, cx| v.add_files(vec![bytes_file("a.png", 4), bytes_file("SPOILER_b.txt", 4)], cx));
    let ids = view.read_with(cx, |v, _| {
        let files = v.attachments.files(GENERAL);
        assert_eq!(files.iter().map(|f| f.file.name.as_str()).collect::<Vec<_>>(), ["a.png", "SPOILER_b.txt"]);
        assert_eq!(files.iter().map(|f| f.spoiler).collect::<Vec<_>>(), [false, true], "SPOILER_ prefix");
        files.iter().map(|f| f.id).collect::<Vec<_>>()
    });
    draw(cx);
    view.update(cx, |v, cx| v.toggle_attachment_spoiler(ids[0], cx));
    view.update(cx, |v, cx| v.remove_attachment(ids[1], cx));
    view.read_with(cx, |v, _| {
        let files = v.attachments.files(GENERAL);
        assert_eq!(files.len(), 1);
        assert!(files[0].spoiler);
    });

    // Ten in total at most, counting the queued one; nothing is added.
    let eleven: Vec<NewFile> = (0..10).map(|i| bytes_file(&format!("f{i}.bin"), 1)).collect();
    view.update(cx, |v, cx| v.add_files(eleven, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.attachments.files(GENERAL).len(), 1);
        assert!(v.error.is_none(), "the count rejection is a modal, not an error line");
        let Overlay::ErrorModal(modal) = &v.overlay else { panic!("too-many modal") };
        assert_eq!(modal.title, "Whoa, this is heavy");
        assert_eq!(modal.body, "You can only upload 10 files at a time. Try again with fewer files.");
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Over 25 MiB.
    view.update(cx, |v, cx| v.add_files(vec![bytes_file("big.mp4", 26 * 1024 * 1024)], cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.attachments.files(GENERAL).len(), 1);
        assert!(v.error.is_none());
        let Overlay::ErrorModal(modal) = &v.overlay else { panic!("file-size modal") };
        assert_eq!(modal.title, "File size too large");
        assert_eq!(
            modal.body,
            "The file you're trying to upload exceeds the maximum size limit of 25MB. This limit is configured by your instance administrator."
        );
    });
    drop(rt);
}

#[gpui_kit::test]
fn long_paste_becomes_message_txt(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend, events);
    let short = ClipboardItem::new_string("short".to_owned());
    assert!(!view.update(cx, |v, cx| v.paste(&short, cx)), "short text goes into the input");
    let long = "x".repeat(2001);
    assert!(view.update(cx, |v, cx| v.paste(&ClipboardItem::new_string(long.clone()), cx)));
    view.read_with(cx, |v, _| {
        let files = v.attachments.files(GENERAL);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file, text_file(&long));
        assert_eq!((files[0].file.name.as_str(), files[0].file.size), ("message.txt", 2001));
    });
    drop(rt);
}

#[gpui_kit::test]
fn enter_sends_text_and_files_as_one_multipart_message(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.add_files(vec![bytes_file("cat.png", 4), bytes_file("notes.txt", 4)], cx));
    let first = view.read_with(cx, |v, _| v.attachments.files(GENERAL)[0].id);
    view.update(cx, |v, cx| v.toggle_attachment_spoiler(first, cx));
    draw(cx);

    focus_composer(&view, cx);
    cx.simulate_input("look");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    draw(cx);

    assert!(lock_sent(&backend.sent).is_empty(), "no plain JSON POST");
    let upload = lock_sent(&backend.sent_uploads).last().cloned().expect("a multipart POST");
    assert_eq!(upload.channel_id, GENERAL);
    assert_eq!(upload.request.content.as_deref(), Some("look"));
    assert_eq!(upload.max_file_size, 25 * 1024 * 1024);
    let parts: Vec<(&str, Option<&str>, u32)> =
        upload.files.iter().map(|f| (f.filename.as_str(), f.content_type.as_deref(), f.flags)).collect();
    assert_eq!(
        parts,
        [("cat.png", Some("image/png"), ATTACHMENT_FLAG_SPOILER), ("notes.txt", Some("text/plain"), 0)],
        "a spoiler keeps its file name"
    );
    let nonce: Snowflake = upload.request.nonce.parse::<u64>().map(Snowflake).expect("nonce");
    view.read_with(cx, |v, _| {
        assert!(v.attachments.files(GENERAL).is_empty(), "tray emptied");
        let rows = v.rows.borrow();
        let last = rows.last().expect("pending row");
        assert_eq!(last.id, nonce);
        assert_eq!(last.state, MessageState::Sending);
        assert_eq!(last.upload_percent, Some(0));
        assert!(last.file_attachments.iter().any(|f| f.filename == "cat.png"), "the pending row shows an upload card");
        assert!(!last.body.contains("📎"), "{}", last.body);
    });

    // Progress events update the pending row.
    view.update(cx, |v, cx| v.handle_events(vec![UiEvent::UploadProgress { nonce, percent: 42 }], cx));
    view.read_with(cx, |v, _| assert_eq!(v.rows.borrow().last().and_then(|r| r.upload_percent), Some(42)));
    draw(cx);

    // `MessageUploadProgress`: one card per pending file, each with an X that cancels the whole message.
    for ix in 0..2 {
        let selector: &'static str = Box::leak(format!("cancel-upload-{}-{ix}", nonce.0).into_boxed_str());
        assert!(cx.debug_bounds(selector).is_some(), "{selector} drawn");
    }
    let selector: &'static str = Box::leak(format!("cancel-upload-{}-1", nonce.0).into_boxed_str());
    let at = cx.debug_bounds(selector).expect("cancel button").center();
    cx.simulate_click(at, gpui_kit::Modifiers::default());
    // The cancel itself runs in the backend's upload task (verified in the live client: the row disappears).
    cx.run_until_parked();
    drop(rt);
}

/// Files only (no text) still send; Enter in an empty composer otherwise
/// does nothing.
#[gpui_kit::test]
fn files_without_text_send(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend.clone(), events);
    focus_composer(&view, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(lock_sent(&backend.sent_uploads).is_empty());
    view.update(cx, |v, cx| v.add_files(vec![bytes_file("a.zip", 4)], cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let upload = lock_sent(&backend.sent_uploads).last().cloned().expect("multipart POST");
    assert_eq!((upload.request.content, upload.files.len()), (None, 1));
    drop(rt);
}

/// A failed upload puts its files back. A gateway-confirmed upload cannot
/// restore files on a late HTTP error.
#[gpui_kit::test]
fn failed_upload_restores_the_files(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.add_files(vec![bytes_file("cat.png", 4)], cx));
    focus_composer(&view, cx);
    cx.simulate_input("look");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let upload = lock_sent(&backend.sent_uploads).last().cloned().expect("a multipart POST");
    let nonce: Snowflake = upload.request.nonce.parse::<u64>().map(Snowflake).expect("nonce");
    view.read_with(cx, |v, _| assert!(v.attachments.files(GENERAL).is_empty(), "tray emptied while sending"));

    backend.state().messages.mark_failed(nonce);
    view.update(cx, |v, cx| {
        v.handle_events(vec![upload_failure(nonce, "upload failed", false)], cx);
    });
    // The official send-failed modal opens over the composer; dismiss it before typing again.
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, crate::ui::overlay::Overlay::ErrorModal(_))));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let names: Vec<&str> = v.attachments.files(GENERAL).iter().map(|f| f.file.name.as_str()).collect();
        assert_eq!(names, ["cat.png"], "back in the tray to send again");
        assert!(v.sent_files.is_empty());
    });

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let upload = lock_sent(&backend.sent_uploads).last().cloned().expect("retried upload");
    let retry = Snowflake::parse(&upload.request.nonce).unwrap();
    assert_ne!(retry, nonce);
    backend.state().apply(&Dispatch {
        t: "MESSAGE_CREATE".to_owned(),
        s: 3,
        d: json!({
            "id": crate::tests::msg_id(10), "channel_id": GENERAL, "nonce": retry,
            "author": { "id": "100", "username": "me" }, "content": "sent",
        }),
    });
    view.update(cx, |v, cx| v.handle_events(vec![upload_failure(retry, "late transport failure", true)], cx));
    assert!(view.read_with(cx, |v, _| v.attachments.files(GENERAL).is_empty() && v.sent_files.is_empty() && v.error.is_none()));
    drop(rt);
}

/// `MessageQueue`: a dropped connection and a server 413 open modals, a user cancel stays silent.
#[gpui_kit::test]
fn upload_end_modals_follow_the_failure_kind(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend.clone(), events);
    let send = |cx: &mut gpui_kit::VisualTestContext, name: &str| {
        view.update(cx, |v, cx| v.add_files(vec![bytes_file(name, 4)], cx));
        focus_composer(&view, cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let upload = lock_sent(&backend.sent_uploads).last().cloned().expect("a multipart POST");
        Snowflake::parse(&upload.request.nonce).unwrap()
    };
    let end = |cx: &mut gpui_kit::VisualTestContext, nonce: Snowflake, failure: UploadFailure| {
        backend.state().messages.mark_failed(nonce);
        view.update(cx, |v, cx| v.handle_events(vec![UiEvent::UploadEnded { nonce, error: Some(failure) }], cx));
        cx.run_until_parked();
    };
    let modal_title = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| match &v.overlay {
            Overlay::ErrorModal(m) => Some((m.title.clone(), m.body.clone())),
            _ => None,
        })
    };

    // Cancel: no modal, no error line.
    let nonce = send(cx, "a.bin");
    end(cx, nonce, UploadFailure { message: "Upload cancelled.".into(), uncertain: true, cancelled: true, ..Default::default() });
    assert_eq!(modal_title(cx), None);
    assert!(view.read_with(cx, |v, _| v.error.is_none()));

    // Connection lost mid-upload: the send-failed modal, even though the message may have arrived.
    let nonce = send(cx, "b.bin");
    end(cx, nonce, UploadFailure { message: "connection reset".into(), uncertain: true, ..Default::default() });
    assert_eq!(modal_title(cx).map(|m| m.0).as_deref(), Some("Your message didn't send"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Server 413: the file-size modal with the limit that applied.
    let nonce = send(cx, "c.bin");
    end(cx, nonce, UploadFailure { message: "too big".into(), too_large_limit: Some(25 * 1024 * 1024), ..Default::default() });
    let (title, body) = modal_title(cx).expect("file-size modal");
    assert_eq!(title, "File size too large");
    assert!(body.starts_with("One or more files you're trying to upload exceed the maximum size limit of 25MB per file."), "{body}");
    drop(rt);
}

#[gpui_kit::test]
fn failed_upload_restores_files_without_a_message_window(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.add_files(vec![bytes_file("retry.txt", 4)], cx));
    focus_composer(&view, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let upload = lock_sent(&backend.sent_uploads).last().cloned().expect("a multipart POST");
    let nonce = Snowflake::parse(&upload.request.nonce).unwrap();

    {
        let mut state = backend.state();
        state.apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 2,
            d: json!({ "id": GUILD, "unavailable": true }),
        });
        state.messages.select(None);
        for id in 0..fluxer_client_core::state::MAX_CACHED_CHANNELS {
            state.messages.load(Snowflake(1000 + id as u64), Vec::new(), fluxer_client_core::state::LoadMode::Replace);
        }
    }
    assert!(backend.state().messages.window(GENERAL).is_none());
    assert_eq!(backend.state().messages.mark_failed(nonce), Some(GENERAL));
    view.update(cx, |v, cx| {
        v.handle_events(vec![upload_failure(nonce, "upload interrupted", true)], cx);
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.attachments.files(GENERAL)[0].file.name, "retry.txt");
        assert!(v.sent_files.is_empty());
        assert!(v.error.as_ref().is_some_and(|error| error.contains("Check the channel before retrying")));
    });
    backend.state().messages.load(GENERAL, Vec::new(), fluxer_client_core::state::LoadMode::Replace);
    assert_eq!(backend.state().messages.message(GENERAL, nonce).map(|m| m.state), Some(MessageState::Failed));
}

#[gpui_kit::test]
fn failed_upload_keeps_newly_queued_files_and_checks_the_next_send_limit(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend.clone(), events);
    view.update(cx, |v, cx| {
        v.attachments.max_count = 1;
        v.add_files(vec![bytes_file("first.txt", 4)], cx);
    });
    focus_composer(&view, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let upload = lock_sent(&backend.sent_uploads).last().cloned().unwrap();
    let nonce = Snowflake::parse(&upload.request.nonce).unwrap();
    view.update(cx, |v, cx| {
        v.add_files(vec![bytes_file("second.txt", 4)], cx);
        v.handle_events(vec![upload_failure(nonce, "upload failed", false)], cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_input("still my draft");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(lock_sent(&backend.sent_uploads).len(), 1);
    assert!(view.read_with(cx, |v, cx| {
        let names: Vec<_> = v.attachments.files(GENERAL).iter().map(|file| file.file.name.as_str()).collect();
        names == ["first.txt", "second.txt"]
            && v.composer.read(cx).value().as_ref() == "still my draft"
            && matches!(&v.overlay, Overlay::ErrorModal(m) if m.body.starts_with("You can only upload 1 file at a time."))
    }));
}

/// Revoking ATTACH_FILES blocks both adding files and sending existing ones.
#[gpui_kit::test]
fn attach_files_permission_gates_the_tray(cx: &mut TestAppContext) {
    use fluxer_client_core::state::bits;
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.add_files(vec![bytes_file("already-queued.png", 4)], cx));
    let composer = focus_composer(&view, cx);
    cx.simulate_input("keep this text");
    let send_only = bits::VIEW_CHANNEL | bits::SEND_MESSAGES | bits::READ_MESSAGE_HISTORY;
    backend.state().apply(&Dispatch {
        t: "GUILD_ROLE_UPDATE".to_owned(),
        s: 2,
        d: serde_json::json!({ "guild_id": GUILD.to_string(),
            "role": { "id": GUILD.to_string(), "name": "@everyone", "permissions": send_only.to_string() } }),
    });
    view.update(cx, |v, cx| v.add_files(vec![bytes_file("cat.png", 4)], cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(lock_sent(&backend.sent_uploads).is_empty());
    assert_eq!(crate::tests::composer_text(&composer, cx), "keep this text");
    view.read_with(cx, |v, _| {
        assert!(v.can_send, "sending text is still allowed");
        let names: Vec<_> = v.attachments.files(GENERAL).iter().map(|file| file.file.name.as_str()).collect();
        assert_eq!(names, ["already-queued.png"]);
        let error = v.error.clone().expect("error shown");
        assert!(error.contains("permission to attach files"), "{error}");
    });
    drop(rt);
}

/// Renders the full `ClientView` with `ui/attachments/tray.rs` visible
/// (spoiler toggle, remove, and `on_drop` / `add_paths` with temp files).
#[gpui_kit::test]
fn tray_ui_renders_and_drop_paths_respect_limits(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend, events);

    // 1. Attach files (including SPOILER_ prefix), render full ClientView with tray visible.
    view.update(cx, |v, cx| {
        v.add_files(vec![bytes_file("preview.png", 512), bytes_file("SPOILER_secret.txt", 12_698)], cx);
    });
    draw(cx);
    let ids: Vec<u64> = view.read_with(cx, |v, _| {
        let files = v.attachments.files(GENERAL);
        assert_eq!(files.len(), 2);
        assert!(!files[0].spoiler && files[1].spoiler);
        files.iter().map(|f| f.id).collect()
    });

    // Toggle spoiler on first chip and remove second chip, then re-render.
    view.update(cx, |v, cx| v.toggle_attachment_spoiler(ids[0], cx));
    draw(cx);
    view.update(cx, |v, cx| v.remove_attachment(ids[1], cx));
    draw(cx);
    view.read_with(cx, |v, _| {
        let files = v.attachments.files(GENERAL);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file.name, "preview.png");
        assert!(files[0].spoiler);
    });

    // 2. Exercise the `on_drop` handler path (`add_paths` at client_view.rs:2383) with real temp files.
    let temp_dir = std::env::temp_dir().join(format!("fluxer_drop_test_{}", std::process::id()));
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");
    let drop_file = temp_dir.join("dropped.txt");
    std::fs::write(&drop_file, b"hello drop").expect("write temp file");

    view.update(cx, |v, cx| v.add_paths(std::slice::from_ref(&drop_file), cx));
    draw(cx);
    view.read_with(cx, |v, _| {
        let files = v.attachments.files(GENERAL);
        assert_eq!(files.len(), 2);
        assert_eq!(files[1].file.name, "dropped.txt");
        assert_eq!(files[1].file.size, 10);
        assert!(v.error.is_none());
    });

    // Dropping past the 10-file limit is rejected without mutating the tray.
    let mut extra_paths = Vec::new();
    for i in 0..9 {
        let p = temp_dir.join(format!("extra_{i}.txt"));
        std::fs::write(&p, b"x").expect("write extra temp file");
        extra_paths.push(p);
    }
    view.update(cx, |v, cx| v.add_paths(&extra_paths, cx));
    cx.run_until_parked();
    draw(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.attachments.files(GENERAL).len(), 2, "limit enforced on dropped batch");
        assert!(matches!(&v.overlay, Overlay::ErrorModal(m) if m.title == "Whoa, this is heavy"));
    });

    let _ = std::fs::remove_dir_all(&temp_dir);
    drop(rt);
}

fn png_bytes() -> Vec<u8> {
    let mut png = Vec::new();
    image::DynamicImage::new_rgba8(2, 2)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}

#[gpui_kit::test]
fn pasted_clipboard_image_joins_the_tray_with_per_paste_names_and_bmp_becomes_png(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend, events);

    let png = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png_bytes());
    assert!(view.update(cx, |v, cx| v.paste(&ClipboardItem::new_image(&png), cx)), "image paste is taken");
    // A second paste restarts at 1 like the official client.
    assert!(view.update(cx, |v, cx| v.paste(&ClipboardItem::new_image(&png), cx)));
    // Windows screenshots arrive as CF_DIB (BMP) and are re-encoded to PNG.
    let mut bmp = Vec::new();
    image::DynamicImage::new_rgba8(2, 2)
        .write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
        .unwrap();
    let bmp = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Bmp, bmp);
    assert!(view.update(cx, |v, cx| v.paste(&ClipboardItem::new_image(&bmp), cx)));
    view.read_with(cx, |v, _| {
        let files = v.attachments.files(GENERAL);
        let names: Vec<_> = files.iter().map(|f| f.file.name.as_str()).collect();
        assert_eq!(names, ["clipboard-image-1.png"; 3]);
        assert!(files.iter().all(|f| f.file.mime.as_deref() == Some("image/png")));
        assert!(files.iter().all(|f| matches!(f.file.preview, Preview::Image(_))));
        assert!(v.error.is_none());
    });
    drop(rt);
}

#[gpui_kit::test]
fn window_title_matches_document_title_rules(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_general(cx, backend, events);

    // Mentions + pending incoming friend requests sum into "(N) ".
    view.update(cx, |v, _| {
        v.mention_total = 2;
        v.pending_incoming = 1;
        assert_eq!(v.title_text(), "(3) Fluxer | #general | Rust Port");
        // Zero mentions/requests with unread + unread_badge_enabled => "• " prefix.
        v.mention_total = 0;
        v.pending_incoming = 0;
        v.home_unread.unread = true;
        v.prefs.data.unread_badge_enabled = true;
        assert_eq!(v.title_text(), "• Fluxer | #general | Rust Port");
        // Disabling unread_badge_enabled removes "• ".
        v.prefs.data.unread_badge_enabled = false;
        assert_eq!(v.title_text(), "Fluxer | #general | Rust Port");
        // Voice channel omits "#" / emoji prefix.
        v.channel_glyph = "🔊";
        v.channel_title = "Lounge".into();
        assert_eq!(v.title_text(), "Fluxer | Lounge | Rust Port");
        // DM uses "@Name" without server name.
        v.place = crate::view_model::Place::Home;
        v.channel_glyph = "@";
        v.channel_title = "Alice".into();
        assert_eq!(v.title_text(), "Fluxer | @Alice");
    });
    drop(rt);
}
