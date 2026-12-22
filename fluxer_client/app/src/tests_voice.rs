//! Headless GPUI tests for voice channel sidebar join, permission gating,
//! voice connection bar controls (mute/deaf/disconnect), member list display,
//! and E2EE unsupported failure rendering.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fluxer_client_core::Dispatch;
use fluxer_client_core::state::{Snowflake, bits};
use fluxer_client_core::voice::{DecodedVideoFrame, VideoCodec};
use gpui_kit::TestAppContext;
use serde_json::json;

use crate::backend::voice::{
    TrackSubscriptionKey, VoiceConnectionState, VoiceCredentials, VoiceFailure, VoiceRoom, VoiceTrackSource,
    VoiceTransport,
};
use crate::backend::{Backend, UiEvent, lock};
use crate::client_view::ClientView;
use crate::tests::{draw, offline_rest, open_client, runtime};
use crate::view_model::Place;

const ME: Snowflake = Snowflake(100);
const PEER: Snowflake = Snowflake(200);
const OWNER: Snowflake = Snowflake(999);
const GUILD: Snowflake = Snowflake(1);
const VOICE_OPEN: Snowflake = Snowflake(13);
const VOICE_DENIED: Snowflake = Snowflake(14);

fn voice_ready() -> Dispatch {
    let base = (bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK).to_string();
    let deny_connect = bits::CONNECT.to_string();
    Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-voice-ui",
            "user": { "id": ME.to_string(), "username": "me" },
            "users": [
                { "id": PEER.to_string(), "username": "peer", "global_name": "Peer User" }
            ],
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Voice Guild", "owner_id": OWNER.to_string() },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": base, "position": 0 }],
                "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }],
                "channels": [
                    { "id": VOICE_OPEN.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "Lounge", "position": 0, "permission_overwrites": [] },
                    {
                        "id": VOICE_DENIED.to_string(),
                        "guild_id": GUILD.to_string(),
                        "type": 2,
                        "name": "Locked",
                        "position": 1,
                        "permission_overwrites": [{
                            "id": GUILD.to_string(),
                            "type": 0,
                            "allow": "0",
                            "deny": deny_connect
                        }]
                    }
                ]
            }]
        }),
    }
}

#[gpui_kit::test]
fn voice_channel_join_permission_gate_and_controls(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);

    view.update(vcx, |v: &mut ClientView, cx| {
        v.select_place(Place::Guild(GUILD), cx);
    });
    draw(vcx);

    // Denied voice channel sets an error and does NOT send opcode 4.
    view.update(vcx, |v, cx| v.join_voice_channel(VOICE_DENIED, cx));
    draw(vcx);
    assert!(lock(&backend.sent_voice_states).is_empty());
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.state, VoiceConnectionState::Disconnected);
        assert!(v.error.is_some());
    });

    // Allowed voice channel sends opcode 4 join and displays the voice panel.
    view.update(vcx, |v, cx| v.join_voice_channel(VOICE_OPEN, cx));
    draw(vcx);
    assert_eq!(lock(&backend.sent_voice_states).len(), 1);
    assert_eq!(lock(&backend.sent_voice_states)[0].channel_id.as_deref(), Some("13"));
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.state, VoiceConnectionState::Connecting);
        assert_eq!(v.voice.channel_id, Some(VOICE_OPEN));
        assert!(v.error.is_none());
    });

    // Remote peer joins the voice channel via VOICE_STATE_UPDATE.
    backend.feed_voice_dispatch_for_test(&Dispatch {
        t: "VOICE_STATE_UPDATE".into(),
        s: 2,
        d: json!({
            "guild_id": GUILD.to_string(),
            "channel_id": VOICE_OPEN.to_string(),
            "user_id": PEER.to_string(),
            "session_id": "peer-sess",
            "self_mute": true
        }),
    });
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.members_in_channel(VOICE_OPEN).len(), 1);
        assert_eq!(v.voice_member_name(Some(GUILD), PEER).as_ref(), "Peer User");
    });

    // Mute, deafen, and disconnect emit updated opcode 4 frames.
    view.update(vcx, |v, cx| v.toggle_voice_mute(cx));
    view.update(vcx, |v, cx| v.toggle_voice_deaf(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.voice.self_mute);
        assert!(v.voice.self_deaf);
    });

    view.update(vcx, |v, cx| v.leave_voice_channel(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.state, VoiceConnectionState::Disconnected);
        assert_eq!(v.voice.channel_id, None);
    });
    let last = lock(&backend.sent_voice_states).last().unwrap().clone();
    assert_eq!(last.channel_id, None);
}

#[gpui_kit::test]
fn voice_e2ee_rejection_surfaces_failure_without_leaking_credentials(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);

    view.update(vcx, |v, cx| {
        v.select_place(Place::Guild(GUILD), cx);
        v.join_voice_channel(VOICE_OPEN, cx);
    });
    backend.feed_voice_dispatch_for_test(&Dispatch {
        t: "VOICE_SERVER_UPDATE".into(),
        s: 2,
        d: json!({
            "guild_id": GUILD.to_string(),
            "channel_id": VOICE_OPEN.to_string(),
            "connection_id": "conn-e2ee",
            "endpoint": "wss://rtc.example.test",
            "token": "secret-jwt-must-not-appear",
            "e2ee_key": "base64-key"
        }),
    });
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);

    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.state, VoiceConnectionState::Failed(VoiceFailure::UnsupportedE2ee));
        let rendered = format!("{:?}", v.voice);
        assert!(!rendered.contains("secret-jwt-must-not-appear"));
        assert!(!rendered.contains("wss://rtc.example.test"));
    });
    let _ = UiEvent::VoiceChanged;
}

struct TestVoiceRoom {
    screen_share_active: AtomicBool,
    screen_share_audio: AtomicBool,
    subscribed_tracks: Mutex<Vec<TrackSubscriptionKey>>,
    published_tracks: Mutex<Vec<TrackSubscriptionKey>>,
    watched_video_tracks: Mutex<Vec<Option<String>>>,
}

impl TestVoiceRoom {
    fn new() -> Self {
        Self {
            screen_share_active: AtomicBool::new(false),
            screen_share_audio: AtomicBool::new(false),
            subscribed_tracks: Mutex::new(Vec::new()),
            published_tracks: Mutex::new(Vec::new()),
            watched_video_tracks: Mutex::new(Vec::new()),
        }
    }
}

impl VoiceRoom for TestVoiceRoom {
    fn set_microphone_muted(&self, _muted: bool) {}
    fn set_playback_muted(&self, _muted: bool) {}
    fn set_screen_share(&self, active: bool, with_audio: bool) {
        self.screen_share_active.store(active, Ordering::SeqCst);
        self.screen_share_audio.store(active && with_audio, Ordering::SeqCst);
    }
    fn set_watched_video_track(&self, track_sid: Option<String>) {
        self.watched_video_tracks.lock().unwrap().push(track_sid);
    }
    fn subscribed_tracks(&self) -> Vec<TrackSubscriptionKey> {
        self.subscribed_tracks.lock().unwrap().clone()
    }
    fn published_tracks(&self) -> Vec<TrackSubscriptionKey> {
        let published = self.published_tracks.lock().unwrap();
        if published.is_empty() {
            self.subscribed_tracks.lock().unwrap().clone()
        } else {
            published.clone()
        }
    }
    fn close(&self) {}
}

struct ImmediateTestTransport(Arc<TestVoiceRoom>);

impl VoiceTransport for ImmediateTestTransport {
    fn connect(
        &self,
        _credentials: VoiceCredentials,
    ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn VoiceRoom>, String>> + Send>> {
        let room = self.0.clone();
        Box::pin(async move { Ok(room as Arc<dyn VoiceRoom>) })
    }
}

fn connect_voice_in_view(
    rt: &tokio::runtime::Runtime,
    backend: &Backend,
    view: &gpui_kit::Entity<ClientView>,
    vcx: &mut gpui_kit::VisualTestContext,
) -> Arc<TestVoiceRoom> {
    let room = Arc::new(TestVoiceRoom::new());
    backend.set_voice_transport_for_test(Arc::new(ImmediateTestTransport(room.clone())));

    view.update(vcx, |v, cx| {
        v.select_place(Place::Guild(GUILD), cx);
        v.join_voice_channel(VOICE_OPEN, cx);
    });
    backend.feed_voice_dispatch_for_test(&Dispatch {
        t: "VOICE_SERVER_UPDATE".into(),
        s: 2,
        d: json!({
            "guild_id": GUILD.to_string(),
            "channel_id": VOICE_OPEN.to_string(),
            "connection_id": "conn-ui",
            "endpoint": "wss://rtc.example.test",
            "token": "jwt-ui"
        }),
    });
    rt.block_on(async {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while backend.voice_snapshot().state != VoiceConnectionState::Connected {
            assert!(tokio::time::Instant::now() < deadline, "voice connect timeout");
            tokio::task::yield_now().await;
        }
    });
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);
    room
}

/// Offline connected voice + text channel fixture shared with `tests_layout_audit`.
pub(crate) fn open_connected_voice_with_chat(
    cx: &mut TestAppContext,
) -> (
    tokio::runtime::Runtime,
    Backend,
    gpui_kit::Entity<ClientView>,
    &mut gpui_kit::VisualTestContext,
) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let perms = (bits::VIEW_CHANNEL
        | bits::SEND_MESSAGES
        | bits::READ_MESSAGE_HISTORY
        | bits::CONNECT
        | bits::SPEAK
        | bits::STREAM)
        .to_string();
    let text_channel = Snowflake(11);
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-voice-layout-audit",
            "user": { "id": ME.to_string(), "username": "me", "global_name": "Me" },
            "users": [
                { "id": PEER.to_string(), "username": "peer", "global_name": "Peer User" }
            ],
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Voice Guild", "owner_id": OWNER.to_string() },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": perms, "position": 0 }],
                "members": [
                    { "user": { "id": ME.to_string(), "username": "me" }, "roles": [] },
                    { "user": { "id": PEER.to_string(), "username": "peer" }, "roles": [] }
                ],
                "channels": [
                    { "id": text_channel.to_string(), "guild_id": GUILD.to_string(), "type": 0, "name": "general", "position": 0, "permission_overwrites": [] },
                    { "id": VOICE_OPEN.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "Lounge", "position": 1, "permission_overwrites": [] }
                ]
            }]
        }),
    });
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let _room = connect_voice_in_view(&rt, &backend, &view, vcx);
    backend.feed_voice_dispatch_for_test(&Dispatch {
        t: "VOICE_STATE_UPDATE".into(),
        s: 3,
        d: json!({
            "guild_id": GUILD.to_string(),
            "channel_id": VOICE_OPEN.to_string(),
            "user_id": PEER.to_string(),
            "session_id": "peer-layout-sess",
            "self_mute": false
        }),
    });
    view.update(vcx, |v, cx| {
        v.select_channel(text_channel, cx);
        v.voice_stage_open = true;
        v.voice_stage_expanded = false;
        v.refresh(cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    (rt, backend, view, vcx)
}

#[gpui_kit::test]
fn screen_share_picker_keeps_the_selected_device_until_removed(cx: &mut TestAppContext) {
    use crate::backend::voice::CameraDeviceInfo;
    use crate::ui::{overlay::Overlay, screen_share_modal::ScreenShareTab};

    let (_rt, _backend, view, vcx) = open_connected_voice_with_chat(cx);
    view.update(vcx, |view, cx| {
        let mut snapshot = view.voice.clone();
        snapshot.camera_devices = vec![CameraDeviceInfo { id: "capture".into(), name: "Capture Card".into() }];
        view.set_voice(snapshot.clone());
        view.open_screen_share_picker(cx);
        view.set_screen_share_picker_tab(ScreenShareTab::Devices, cx);
        view.select_screen_share_device("capture".into(), cx);

        view.set_screen_share_picker_tab(ScreenShareTab::Applications, cx);
        view.set_screen_share_picker_tab(ScreenShareTab::Devices, cx);
        assert!(matches!(&view.overlay, Overlay::ScreenSharePicker(modal)
            if modal.selected_device_id.as_deref() == Some("capture")));

        snapshot.camera_devices.clear();
        view.set_voice(snapshot);
        assert!(matches!(&view.overlay, Overlay::ScreenSharePicker(modal)
            if modal.selected_device_id.is_none()));
    });
}

#[gpui_kit::test]
fn voice_screen_share_requires_stream_permission_in_ui(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);

    let sent_before = lock(&backend.sent_voice_states).len();
    view.update(vcx, |v, cx| v.toggle_screen_share(false, cx));
    draw(vcx);

    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.state, VoiceConnectionState::Connected);
        assert!(v.error.is_some());
        assert!(!v.voice.self_stream);
        assert!(!v.voice.screen_share_audio);
    });
    assert_eq!(lock(&backend.sent_voice_states).len(), sent_before);
    assert!(!room.screen_share_active.load(Ordering::SeqCst));
}

#[gpui_kit::test]
fn voice_screen_share_and_audio_toggle_render_voice_panel(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let stream_perms = (bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK | bits::STREAM).to_string();
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-voice-stream-ui",
            "user": { "id": ME.to_string(), "username": "me" },
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Voice Guild", "owner_id": OWNER.to_string() },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": stream_perms, "position": 0 }],
                "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }],
                "channels": [
                    { "id": VOICE_OPEN.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "Lounge", "position": 0, "permission_overwrites": [] }
                ]
            }]
        }),
    });
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);

    assert!(vcx.debug_bounds("voice-share-btn").is_some());

    // Start screen share (audio off by default).
    view.update(vcx, |v, cx| v.toggle_screen_share(false, cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.error.is_none());
        assert!(v.voice.self_stream);
        assert!(!v.voice.screen_share_audio);
    });
    assert!(room.screen_share_active.load(Ordering::SeqCst));
    assert!(!room.screen_share_audio.load(Ordering::SeqCst));
    assert!(vcx.debug_bounds("voice-share-btn").is_some());

    // Toggle screen share audio on, then back off.
    view.update(vcx, |v, cx| v.toggle_screen_share_audio(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.voice.self_stream);
        assert!(v.voice.screen_share_audio);
    });
    assert!(room.screen_share_audio.load(Ordering::SeqCst));

    view.update(vcx, |v, cx| v.toggle_screen_share_audio(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.voice.self_stream);
        assert!(!v.voice.screen_share_audio);
    });
    assert!(!room.screen_share_audio.load(Ordering::SeqCst));

    // Stop screen share.
    view.update(vcx, |v, cx| v.toggle_screen_share(false, cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(!v.voice.self_stream);
        assert!(!v.voice.screen_share_audio);
    });
    assert!(!room.screen_share_active.load(Ordering::SeqCst));
}

#[gpui_kit::test]
fn a11y_labels_and_roles_render_without_panic(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let perms = (bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK | bits::MANAGE_CHANNELS).to_string();
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-a11y-ui",
            "user": { "id": ME.to_string(), "username": "me" },
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Access Guild", "owner_id": OWNER.to_string() },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": perms, "position": 0 }],
                "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }],
                "channels": [
                    { "id": "11", "guild_id": GUILD.to_string(), "type": 4, "name": "Category", "position": 0, "permission_overwrites": [] },
                    { "id": "12", "guild_id": GUILD.to_string(), "type": 0, "name": "general", "parent_id": "11", "position": 1, "permission_overwrites": [] },
                    { "id": VOICE_OPEN.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "Lounge", "parent_id": "11", "position": 2, "permission_overwrites": [] }
                ]
            }]
        }),
    });
    let (view, vcx) = open_client(cx, backend.clone(), rx);

    // Render Home place: guild rail, channel list (Friends + create-group-dm-btn), user panel.
    view.update(vcx, |v, cx| v.select_place(Place::Home, cx));
    draw(vcx);
    assert!(vcx.debug_bounds("join-guild").is_some());
    assert!(vcx.debug_bounds("home-friends").is_some());
    assert!(vcx.debug_bounds("create-group-dm-btn").is_some());

    // Render Guild place with active voice connection: unified user area, voice panel, text/voice channels, header buttons.
    let _room = connect_voice_in_view(&rt, &backend, &view, vcx);
    view.update(vcx, |v, cx| {
        v.select_place(Place::Guild(GUILD), cx);
        v.select_channel(Snowflake(12), cx);
    });
    draw(vcx);
    assert!(vcx.debug_bounds("create-channel-btn").is_none());
    let menu_btn = vcx.debug_bounds("guild-header-menu-btn").expect("guild menu trigger").center();
    vcx.simulate_click(menu_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("guild-popout-create-channel").is_some());
    vcx.simulate_click(menu_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("user-area-wrapper").is_some());
    assert!(vcx.debug_bounds("voice-panel").is_some());
    assert!(vcx.debug_bounds("voice-signal-icon").is_some());
    assert!(vcx.debug_bounds("voice-noise-suppression-btn").is_some());
    assert!(vcx.debug_bounds("voice-disconnect-btn").is_some());
    assert!(vcx.debug_bounds("voice-channel-source-link").is_some());
    assert!(vcx.debug_bounds("voice-camera-btn").is_some());
    assert!(vcx.debug_bounds("voice-share-btn").is_some());
    assert!(vcx.debug_bounds("user-panel-mute").is_some());
    assert!(vcx.debug_bounds("user-panel-deafen").is_some());
    assert!(vcx.debug_bounds("edit-selected-channel-btn").is_none());
    assert!(vcx.debug_bounds("edit-channel-12").is_some());
    assert!(vcx.debug_bounds("toggle-search").is_some());
    assert!(vcx.debug_bounds("toggle-member-list").is_some());
}

#[gpui_kit::test]
fn voice_watch_video_track_toggles_and_renders_watch_button(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);

    assert!(vcx.debug_bounds("voice-stage-watch-TR_screen_peer").is_none());

    let remote_screen = TrackSubscriptionKey {
        participant_identity: "peer:conn-peer".into(),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_screen_peer".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    room.subscribed_tracks.lock().unwrap().push(remote_screen.clone());
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);

    assert!(vcx.debug_bounds("voice-stage-watch-TR_screen_peer").is_some());

    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen.clone(), cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, Some(remote_screen.clone()));
    });
    assert!(vcx.debug_bounds("voice-stage-watch-TR_screen_peer").is_some());

    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen, cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, None);
    });
    assert!(vcx.debug_bounds("voice-stage-watch-TR_screen_peer").is_some());
}

#[gpui_kit::test]
fn voice_video_viewer_renders_waiting_frame_and_tears_down(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);

    let remote_screen = TrackSubscriptionKey {
        participant_identity: "peer:conn-peer".into(),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_screen_peer".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    room.subscribed_tracks.lock().unwrap().push(remote_screen.clone());
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);

    assert!(vcx.debug_bounds("video-viewer").is_none());

    // Start watching: viewer mounts in waiting state (no frame yet).
    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen.clone(), cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, Some(remote_screen.clone()));
        assert_eq!(v.watched_video_track_sid.as_deref(), Some("TR_screen_peer"));
        assert_eq!(v.watched_video_frame_seq, 0);
        assert!(v.watched_video_frame.is_none());
    });
    assert!(vcx.debug_bounds("video-viewer").is_some());
    assert!(vcx.debug_bounds("video-viewer-stop-btn").is_some());

    // Push a decoded 2x2 RGBA frame and render.
    let frame = DecodedVideoFrame {
        width: 2,
        height: 2,
        timestamp_us: 1000,
        codec: Some(VideoCodec::H264),
        data: vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255],
    };
    assert!(backend.push_video_frame_for_test(frame));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.watched_video_frame_seq, 1);
        let (w, h, _) = v
            .watched_video_frame
            .as_ref()
            .expect("decoded frame should be converted to RenderImage");
        assert_eq!((*w, *h), (2, 2));
    });
    assert!(vcx.debug_bounds("video-viewer").is_some());

    // Stop Watching tears down the viewer and clears frame state.
    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen.clone(), cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, None);
        assert_eq!(v.watched_video_track_sid, None);
        assert_eq!(v.watched_video_frame_seq, 0);
        assert!(v.watched_video_frame.is_none());
    });
    assert!(vcx.debug_bounds("video-viewer").is_none());

    // Watch again, push a frame, then disconnect voice: tears down cleanly.
    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen, cx));
    draw(vcx);
    let frame2 = DecodedVideoFrame {
        width: 2,
        height: 2,
        timestamp_us: 2000,
        codec: Some(VideoCodec::H264),
        data: [1u8, 2, 3, 255].repeat(4),
    };
    assert!(backend.push_video_frame_for_test(frame2));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.watched_video_frame.is_some());
    });

    view.update(vcx, |v, cx| v.leave_voice_channel(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, None);
        assert_eq!(v.watched_video_track_sid, None);
        assert_eq!(v.watched_video_frame_seq, 0);
        assert!(v.watched_video_frame.is_none());
    });
    assert!(vcx.debug_bounds("video-viewer").is_none());
}

#[gpui_kit::test]
fn voice_published_unsubscribed_screen_share_renders_watch_button_and_triggers_watch(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);

    let remote_screen = TrackSubscriptionKey {
        participant_identity: "peer:conn-peer".into(),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_screen_unsub".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    room.published_tracks.lock().unwrap().push(remote_screen.clone());
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);

    view.read_with(vcx, |v, _| {
        assert!(v.voice.subscribed_tracks.is_empty());
        assert_eq!(v.voice.published_tracks, vec![remote_screen.clone()]);
    });
    assert!(vcx.debug_bounds("voice-stage-watch-TR_screen_unsub").is_some());

    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen.clone(), cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, Some(remote_screen));
    });
    assert_eq!(
        *room.watched_video_tracks.lock().unwrap(),
        vec![Some("TR_screen_unsub".to_owned())]
    );
}

#[gpui_kit::test]
fn voice_stage_lifecycle_tiles_screen_share_controls_and_back_to_chat(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let perms = (bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK | bits::STREAM).to_string();
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-voice-stage",
            "user": { "id": ME.to_string(), "username": "me", "global_name": "Me" },
            "users": [
                { "id": PEER.to_string(), "username": "peer", "global_name": "Peer User" }
            ],
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Stage Guild", "owner_id": OWNER.to_string() },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": perms, "position": 0 }],
                "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }],
                "channels": [
                    { "id": "11", "guild_id": GUILD.to_string(), "type": 0, "name": "general", "position": 0 },
                    { "id": VOICE_OPEN.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "Lounge", "position": 1 }
                ]
            }]
        }),
    });
    let (view, vcx) = open_client(cx, backend.clone(), rx);

    // Before joining voice, central stage is not shown.
    view.update(vcx, |v, cx| v.select_place(Place::Guild(GUILD), cx));
    draw(vcx);
    assert!(vcx.debug_bounds("voice-stage").is_none());

    // Joining voice channel connects and transitions center pane to VoiceCallView stage (audio-only wrapped avatar list initially).
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);
    assert!(vcx.debug_bounds("voice-stage").is_some(), "voice stage rendered on connect");
    assert!(vcx.debug_bounds("voice-stage-grid").is_some());
    assert!(vcx.debug_bounds("voice-stage-avatar-list").is_some(), "audio-only call renders circular avatar list");
    assert!(vcx.debug_bounds("voice-stage-controls").is_some());
    assert!(vcx.debug_bounds("voice-stage-input-settings-btn").is_some());
    assert!(vcx.debug_bounds("voice-stage-output-settings-btn").is_some());
    assert!(vcx.debug_bounds("voice-stage-camera-btn").is_some());
    assert!(vcx.debug_bounds("voice-stage-share-settings-btn").is_some());
    assert!(vcx.debug_bounds("voice-stage-more-btn").is_some());
    assert!(vcx.debug_bounds("voice-stage-control-separator").is_some());
    assert!(vcx.debug_bounds("voice-stage-tile-100").is_some(), "self participant tile rendered");
    // Connected header shows only the channel title/stats button; the chat toggle is the bottom-left icon pill.
    let stage_bounds = vcx.debug_bounds("voice-stage").expect("voice stage bounds");
    let toggle_bounds = vcx.debug_bounds("voice-stage-expand-btn").expect("bottom-left chat toggle");
    assert!(
        toggle_bounds.origin.x < stage_bounds.origin.x + stage_bounds.size.width * 0.2,
        "chat toggle belongs at the bottom-left of the stage"
    );
    assert!(
        toggle_bounds.origin.y > stage_bounds.origin.y + stage_bounds.size.height * 0.6,
        "chat toggle belongs at the bottom of the stage"
    );
    let stats_btn = vcx.debug_bounds("voice-stage-stats-btn").expect("header stats button").center();
    vcx.simulate_click(stats_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-details-popout").is_some(), "header stats button opens VoiceDetailsPopout");
    assert!(vcx.debug_bounds("voice-details-advanced-toggle").is_some());
    let stats_close = vcx.debug_bounds("voice-details-close").unwrap().center();
    vcx.simulate_click(stats_close, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-details-popout").is_none());

    // Remote muted peer joins and publishes a screen share track.
    backend.feed_voice_dispatch_for_test(&Dispatch {
        t: "VOICE_STATE_UPDATE".into(),
        s: 3,
        d: json!({
            "guild_id": GUILD.to_string(),
            "channel_id": VOICE_OPEN.to_string(),
            "user_id": PEER.to_string(),
            "session_id": "peer-sess",
            "self_mute": true,
            "self_stream": true
        }),
    });
    let remote_screen = TrackSubscriptionKey {
        participant_identity: format!("{}:conn-peer", PEER.0),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_stage_screen".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    room.published_tracks.lock().unwrap().push(remote_screen.clone());
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);

    assert!(vcx.debug_bounds("voice-stage-tile-200").is_some(), "remote participant tile rendered");
    assert!(vcx.debug_bounds("voice-tile-muted-200").is_some(), "muted badge rendered on peer tile");
    assert!(vcx.debug_bounds("voice-stage-live-200").is_some(), "LIVE badge rendered on streaming peer");
    assert!(vcx.debug_bounds("voice-member-live-200").is_some(), "channel sidebar row renders LIVE badge");
    assert!(vcx.debug_bounds("voice-member-muted-200").is_some(), "channel sidebar row renders muted icon");

    // Caret buttons on grouped split controls open anchored settings menus (`VoiceInputSettingsMenu`).
    let in_caret = vcx.debug_bounds("voice-stage-input-settings-btn").unwrap().center();
    vcx.simulate_click(in_caret, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-context-menu").is_some(), "input caret opens the input settings menu");
    vcx.simulate_click(in_caret, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-context-menu").is_none());

    // Waveform button in the sidebar opens the small centered Audio processing modal.
    let ns_btn = vcx.debug_bounds("voice-noise-suppression-btn").unwrap().center();
    vcx.simulate_click(ns_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("audio-processing-modal").is_some(), "audio processing button opens its centered modal");
    let close_btn = vcx.debug_bounds("audio-processing-modal-close").unwrap().center();
    vcx.simulate_click(close_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("audio-processing-modal").is_none());

    // Sidebar status button opens the VoiceDetailsPopout above the status row.
    let status_btn = vcx.debug_bounds("voice-panel-status-btn").unwrap().center();
    vcx.simulate_click(status_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-details-popout").is_some(), "status button opens VoiceDetailsPopout");
    let details_close = vcx.debug_bounds("voice-details-close").unwrap().center();
    vcx.simulate_click(details_close, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-details-popout").is_none());
    let watch_btn = vcx
        .debug_bounds("voice-stage-watch-TR_stage_screen")
        .expect("stage Watch Stream button")
        .center();
    vcx.simulate_click(watch_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("video-viewer").is_some(), "video viewer expanded inside stage");

    // Bottom grouped controls toggle mute, deafen, and screen share with official LocalVoiceStateMachine coupling.
    let mute_pos = vcx.debug_bounds("voice-stage-mute-btn").unwrap().center();
    vcx.simulate_click(mute_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    let deaf_pos = vcx.debug_bounds("voice-stage-deaf-btn").unwrap().center();
    vcx.simulate_click(deaf_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    let share_pos = vcx.debug_bounds("voice-stage-share-btn").unwrap().center();
    vcx.simulate_click(share_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("screen-share-picker-modal").is_some(), "clicking share opens picker modal");
    // Go Live needs a real source now that the fake `Primary Display` fallback is gone.
    view.update(vcx, |v, _| {
        v.voice.screen_sources =
            vec![crate::backend::voice::ScreenSourceInfo { id: 1, kind: "screen".into(), title: "Display 1".into(), display_id: 1 }];
    });
    draw(vcx);
    // Clicking a source card starts the share (official picker has no separate Go Live button).
    view.update(vcx, |v, cx| v.set_screen_share_picker_tab(crate::ui::screen_share_modal::ScreenShareTab::Screens, cx));
    draw(vcx);
    let go_live_pos = vcx.debug_bounds("screen-share-source-0").unwrap().center();
    vcx.simulate_click(go_live_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.voice.self_mute);
        assert!(v.voice.self_deaf);
        assert!(!v.voice.should_unmute_on_undeafen, "was muted before deafen, so undeafen keeps mute");
        assert!(v.voice.self_stream);
    });

    // Toggle split view (Top Call Surface + Bottom Text Chat) and back to full-height call view.
    let expand_pos = vcx.debug_bounds("voice-stage-expand-btn").unwrap().center();
    vcx.simulate_click(expand_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-stage-split-chat").is_some(), "split view renders call stage above text chat");
    let expand_pos2 = vcx.debug_bounds("voice-stage-expand-btn").unwrap().center();
    vcx.simulate_click(expand_pos2, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-stage-split-chat").is_none(), "re-expanding returns to full-height stage");

    // Back to Chat hides the stage while keeping voice connected; clicking active voice channel reopens stage without extra opcode 4.
    let sent_before_reopen = lock(&backend.sent_voice_states).len();
    let back_pos = vcx.debug_bounds("voice-stage-back-btn").unwrap().center();
    vcx.simulate_click(back_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-stage").is_none(), "Back to Chat returns to text channel");
    assert!(vcx.debug_bounds("voice-panel").is_some(), "voice remains connected in sidebar bar");

    view.update(vcx, |v, cx| v.join_voice_channel(VOICE_OPEN, cx));
    draw(vcx);
    assert!(vcx.debug_bounds("voice-stage").is_some(), "clicking active voice channel reopens stage");
    assert_eq!(lock(&backend.sent_voice_states).len(), sent_before_reopen, "reopening active stage does not resend opcode 4");

    // Disconnect button leaves voice and closes the stage cleanly.
    let disc_pos = vcx.debug_bounds("voice-stage-disconnect-btn").unwrap().center();
    vcx.simulate_click(disc_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-stage").is_none(), "disconnect closes voice stage");
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.state, VoiceConnectionState::Disconnected);
        assert_eq!(v.voice.channel_id, None);
    });
}

#[gpui_kit::test]
fn voice_control_bar_tooltips_and_right_click_context_menus(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let mut ready = voice_ready();
    ready.d["guilds"][0]["roles"][0]["permissions"] =
        json!((bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK | bits::STREAM).to_string());
    backend.state().apply(&ready);
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let _room = connect_voice_in_view(&rt, &backend, &view, vcx);

    // All primary and caret control buttons render with bounds.
    for id in [
        "voice-stage-mute-btn",
        "voice-stage-input-settings-btn",
        "voice-stage-deaf-btn",
        "voice-stage-output-settings-btn",
        "voice-stage-camera-btn",
        "voice-stage-camera-settings-btn",
        "voice-stage-share-btn",
        "voice-stage-share-settings-btn",
        "voice-stage-more-btn",
        "voice-stage-disconnect-btn",
    ] {
        assert!(vcx.debug_bounds(id).is_some(), "missing voice control button {id}");
    }

    // 1. Right-click mute opens the input settings menu (even when server_mute locks left-click).
    view.update(vcx, |v, cx| {
        v.voice.server_mute = true;
        cx.notify();
    });
    draw(vcx);
    let mute_pos = vcx.debug_bounds("voice-stage-mute-btn").unwrap().center();
    vcx.simulate_mouse_down(mute_pos, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(matches!(
            v.voice_context_menu.as_ref().map(|m| m.kind),
            Some(crate::ui::voice_panel::VoiceMenuKind::InputSettings)
        ));
    });
    assert!(vcx.debug_bounds("voice-context-menu").is_some());
    view.update(vcx, |v, cx| {
        v.voice_context_menu = None;
        cx.notify();
    });
    vcx.run_until_parked();

    // 2. Right-click deafen opens the output settings menu.
    let deaf_pos = vcx.debug_bounds("voice-stage-deaf-btn").unwrap().center();
    vcx.simulate_mouse_down(deaf_pos, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(matches!(
            v.voice_context_menu.as_ref().map(|m| m.kind),
            Some(crate::ui::voice_panel::VoiceMenuKind::OutputSettings)
        ));
    });
    assert!(vcx.debug_bounds("voice-context-menu").is_some());
    view.update(vcx, |v, cx| {
        v.voice_context_menu = None;
        cx.notify();
    });
    vcx.run_until_parked();

    // 3. Right-click screen share opens the screen share settings menu.
    let share_pos = vcx.debug_bounds("voice-stage-share-btn").unwrap().center();
    vcx.simulate_mouse_down(share_pos, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(matches!(
            v.voice_context_menu.as_ref().map(|m| m.kind),
            Some(crate::ui::voice_panel::VoiceMenuKind::ScreenShare)
        ));
    });
    assert!(vcx.debug_bounds("voice-context-menu").is_some());
    view.update(vcx, |v, cx| {
        v.voice_context_menu = None;
        cx.notify();
    });
    vcx.run_until_parked();

    // 4. Right-click camera opens the camera settings menu.
    let cam_pos = vcx.debug_bounds("voice-stage-camera-btn").unwrap().center();
    vcx.simulate_mouse_down(cam_pos, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(matches!(
            v.voice_context_menu.as_ref().map(|m| m.kind),
            Some(crate::ui::voice_panel::VoiceMenuKind::Camera)
        ));
    });
    assert!(vcx.debug_bounds("voice-context-menu").is_some());

    // 5. Clicking the camera button while the camera is off opens Camera preview instead of toggling it.
    view.update(vcx, |v, cx| {
        v.voice_context_menu = None;
        cx.notify();
    });
    vcx.run_until_parked();
    draw(vcx);
    vcx.simulate_click(cam_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("camera-preview-modal").is_some(), "camera off click opens Camera preview modal");
    let cancel_pos = vcx.debug_bounds("camera-preview-cancel").unwrap().center();
    vcx.simulate_click(cancel_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("camera-preview-modal").is_none());
}

#[gpui_kit::test]
fn voice_local_participant_controls_follow_permissions_and_camera_cap(cx: &mut TestAppContext) {
    use crate::backend::voice::ChannelVoiceMember;

    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let _room = connect_voice_in_view(&rt, &backend, &view, vcx);

    // Without STREAM the sidebar media controls are disabled with permission labels and ignore clicks.
    view.read_with(vcx, |v, _| {
        let state = crate::ui::voice_stage::voice_local_participant_control_state(v, true);
        assert!(state.camera_disabled);
        assert_eq!(state.camera_label, "You can't turn on your camera in this channel");
        assert!(state.screen_share_disabled);
        assert_eq!(state.screen_share_label, "You can't share your screen in this channel");
    });
    let camera = vcx.debug_bounds("voice-camera-btn").unwrap().center();
    vcx.simulate_click(camera, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("camera-preview-modal").is_none());
    assert!(vcx.debug_bounds("voice-context-menu").is_none());
    let share = vcx.debug_bounds("voice-share-btn").unwrap().center();
    vcx.simulate_click(share, gpui_kit::Modifiers::default());
    vcx.simulate_mouse_down(share, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("screen-share-picker-modal").is_none());
    assert!(vcx.debug_bounds("voice-context-menu").is_none());

    // Granting STREAM restores the controls.
    let mut ready = voice_ready();
    ready.d["guilds"][0]["roles"][0]["permissions"] =
        json!((bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK | bits::STREAM).to_string());
    backend.state().apply(&ready);
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        let state = crate::ui::voice_stage::voice_local_participant_control_state(v, true);
        assert!(!state.camera_disabled);
        assert_eq!(state.camera_label, "Turn on camera");
        assert!(!state.screen_share_disabled);
        assert_eq!(state.screen_share_label, "Share your screen");
    });

    // Beyond 25 channel participants only the control bar camera is limited; the sidebar button
    // follows `LocalParticipantControlsStateMachine` (permission + camera user cap).
    let member = |user_id: Snowflake, self_video: bool, self_stream: bool| ChannelVoiceMember {
        user_id,
        guild_id: Some(GUILD),
        channel_id: VOICE_OPEN,
        session_id: format!("sess-{}", user_id.0),
        connection_id: Some(format!("conn-{}", user_id.0)),
        self_mute: false,
        self_deaf: false,
        self_video,
        self_stream,
        mute: false,
        deaf: false,
        suppress: false,
    };
    view.update(vcx, |v, _| {
        for i in 0..26u64 {
            let uid = Snowflake(3000 + i);
            v.voice.channel_members.insert((Some(GUILD), uid), member(uid, false, false));
        }
    });
    view.read_with(vcx, |v, _| {
        let bar = crate::ui::voice_stage::voice_media_control_state(v, true);
        assert!(bar.camera_disabled);
        assert_eq!(bar.camera_label, "Cameras are off above 25 participants");
        let local = crate::ui::voice_stage::voice_local_participant_control_state(v, true);
        assert!(!local.camera_disabled);
        assert_eq!(local.camera_label, "Turn on camera");
    });

    // 25 distinct camera users reach the camera user cap for both surfaces.
    view.update(vcx, |v, _| {
        v.voice.channel_members.clear();
        for i in 0..25u64 {
            let uid = Snowflake(4000 + i);
            v.voice.channel_members.insert((Some(GUILD), uid), member(uid, true, false));
        }
    });
    view.read_with(vcx, |v, _| {
        let local = crate::ui::voice_stage::voice_local_participant_control_state(v, true);
        assert!(local.camera_disabled);
        assert_eq!(
            local.camera_label,
            "This channel is at its camera limit. Up to 25 people can share video in it."
        );
        assert!(!local.screen_share_disabled);
        assert_eq!(local.screen_share_label, "Share your screen");
    });

    // Active local media stays controllable and reports command labels.
    view.update(vcx, |v, _| {
        v.voice.channel_members.clear();
        v.voice.self_video = true;
        v.voice.self_stream = true;
    });
    view.read_with(vcx, |v, _| {
        let local = crate::ui::voice_stage::voice_local_participant_control_state(v, true);
        assert!(!local.camera_disabled);
        assert_eq!(local.camera_label, "Turn off camera");
        assert!(!local.screen_share_disabled);
        assert_eq!(local.screen_share_label, "Configure or end screen share");
    });
}

#[gpui_kit::test]
fn voice_control_bar_media_controls_follow_permissions_and_camera_limits(cx: &mut TestAppContext) {
    use crate::backend::voice::ChannelVoiceMember;

    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let _room = connect_voice_in_view(&rt, &backend, &view, vcx);
    draw(vcx);

    // Without STREAM permission camera and screen share are disabled and explain why.
    view.read_with(vcx, |v, _| {
        let state = crate::ui::voice_stage::voice_media_control_state(v, true);
        assert_eq!(state.camera_label, "You can't turn on your camera in this channel");
        assert!(state.camera_disabled);
        assert_eq!(state.screen_share_label, "You can't share your screen in this channel");
        assert!(state.screen_share_disabled);
    });

    // Disabled main buttons and the screen share caret ignore clicks and pointer menus.
    let share_pos = vcx.debug_bounds("voice-stage-share-btn").unwrap().center();
    vcx.simulate_click(share_pos, gpui_kit::Modifiers::default());
    vcx.simulate_mouse_down(share_pos, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("screen-share-picker-modal").is_none());
    assert!(vcx.debug_bounds("voice-context-menu").is_none());
    let share_caret = vcx.debug_bounds("voice-stage-share-settings-btn").unwrap().center();
    vcx.simulate_click(share_caret, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("voice-context-menu").is_none());

    let cam_pos = vcx.debug_bounds("voice-stage-camera-btn").unwrap().center();
    vcx.simulate_click(cam_pos, gpui_kit::Modifiers::default());
    vcx.simulate_mouse_down(cam_pos, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("camera-preview-modal").is_none());
    assert!(vcx.debug_bounds("voice-context-menu").is_none());
    // Camera settings stay available without the permission to enable the camera.
    let cam_caret = vcx.debug_bounds("voice-stage-camera-settings-btn").unwrap().center();
    vcx.simulate_click(cam_caret, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(matches!(
            v.voice_context_menu.as_ref().map(|m| m.kind),
            Some(crate::ui::voice_panel::VoiceMenuKind::Camera)
        ));
    });
    view.update(vcx, |v, cx| {
        v.voice_context_menu = None;
        cx.notify();
    });

    // Granting STREAM restores both controls.
    let mut ready = voice_ready();
    ready.d["guilds"][0]["roles"][0]["permissions"] =
        json!((bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK | bits::STREAM).to_string());
    backend.state().apply(&ready);
    view.update(vcx, |v, cx| v.refresh(cx));
    view.read_with(vcx, |v, _| {
        let state = crate::ui::voice_stage::voice_media_control_state(v, true);
        assert_eq!(state.camera_label, "Turn on camera");
        assert!(!state.camera_disabled);
        assert_eq!(state.screen_share_label, "Share Screen");
        assert!(!state.screen_share_disabled);
    });

    // More than 25 participants in the channel disable cameras with the participant-limit label.
    let member = |user_id: Snowflake, self_video: bool| ChannelVoiceMember {
        user_id,
        guild_id: Some(GUILD),
        channel_id: VOICE_OPEN,
        session_id: format!("sess-{}", user_id.0),
        connection_id: Some(format!("conn-{}", user_id.0)),
        self_mute: false,
        self_deaf: false,
        self_video,
        self_stream: false,
        mute: false,
        deaf: false,
        suppress: false,
    };
    view.update(vcx, |v, _| {
        for i in 0..26u64 {
            let uid = Snowflake(1000 + i);
            v.voice.channel_members.insert((Some(GUILD), uid), member(uid, false));
        }
    });
    view.read_with(vcx, |v, _| {
        let state = crate::ui::voice_stage::voice_media_control_state(v, true);
        assert_eq!(state.camera_label, "Cameras are off above 25 participants");
        assert!(state.camera_disabled);
        assert!(!state.screen_share_disabled);
    });

    // At 25 participants, 25 distinct camera users reach the camera cap.
    view.update(vcx, |v, _| {
        v.voice.channel_members.clear();
        for i in 0..25u64 {
            let uid = Snowflake(2000 + i);
            v.voice.channel_members.insert((Some(GUILD), uid), member(uid, true));
        }
    });
    view.read_with(vcx, |v, _| {
        let state = crate::ui::voice_stage::voice_media_control_state(v, true);
        assert_eq!(
            state.camera_label,
            "This channel is at its camera limit. Up to 25 people can share video in it."
        );
        assert!(state.camera_disabled);
    });

    // An active local camera can always be turned off.
    view.update(vcx, |v, _| v.voice.self_video = true);
    view.read_with(vcx, |v, _| {
        let state = crate::ui::voice_stage::voice_media_control_state(v, true);
        assert_eq!(state.camera_label, "Turn off camera");
        assert!(!state.camera_disabled);
    });
}

#[gpui_kit::test]
fn local_voice_state_machine_prevents_speaker_only_deafen_and_restores_mute(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let _room = connect_voice_in_view(&rt, &backend, &view, vcx);

    // 1. Starting unmuted: toggling deafen ON forces self_mute=true, self_deaf=true, should_unmute_on_undeafen=true.
    view.update(vcx, |v, cx| v.toggle_voice_deaf(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.voice.self_deaf);
        assert!(v.voice.self_mute, "deafening must also mute microphone");
        assert!(v.voice.should_unmute_on_undeafen);
        assert!(v.voice.effective_muted());
        assert!(v.voice.effective_deafened());
    });

    // 2. Toggling deafen OFF restores self_mute=false because user was unmuted before deafening.
    view.update(vcx, |v, cx| v.toggle_voice_deaf(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(!v.voice.self_deaf);
        assert!(!v.voice.self_mute, "undeafening restores prior unmuted state");
        assert!(!v.voice.should_unmute_on_undeafen);
    });

    // 3. Starting manually muted: toggling deafen ON -> OFF keeps self_mute=true.
    view.update(vcx, |v, cx| v.toggle_voice_mute(cx));
    view.update(vcx, |v, cx| v.toggle_voice_deaf(cx));
    view.read_with(vcx, |v, _| {
        assert!(v.voice.self_deaf);
        assert!(v.voice.self_mute);
        assert!(!v.voice.should_unmute_on_undeafen);
    });
    view.update(vcx, |v, cx| v.toggle_voice_deaf(cx));
    view.read_with(vcx, |v, _| {
        assert!(!v.voice.self_deaf);
        assert!(v.voice.self_mute, "undeafening preserves prior manual mute");
    });

    // 4. While deafened, clicking the mic mute button to unmute automatically undeafens too.
    view.update(vcx, |v, cx| v.toggle_voice_deaf(cx));
    view.read_with(vcx, |v, _| {
        assert!(v.voice.self_deaf && v.voice.self_mute);
    });
    view.update(vcx, |v, cx| v.toggle_voice_mute(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(!v.voice.self_mute, "unmuting while deafened unmutes mic");
        assert!(!v.voice.self_deaf, "unmuting while deafened also clears deafen");
        assert!(!v.voice.should_unmute_on_undeafen);
    });
}

#[test]
fn parse_participant_user_id_handles_official_and_legacy_identities() {
    use crate::backend::voice::parse_participant_user_id;

    assert_eq!(parse_participant_user_id("user_200_abc123"), Some(Snowflake(200)));
    assert_eq!(parse_participant_user_id("user_1572284491404148736_sess99"), Some(Snowflake(1572284491404148736)));
    assert_eq!(parse_participant_user_id("user_200"), Some(Snowflake(200)));
    assert_eq!(parse_participant_user_id("200:session"), Some(Snowflake(200)));
    assert_eq!(parse_participant_user_id("200"), Some(Snowflake(200)));
    assert_eq!(parse_participant_user_id("user_notanumber_abc"), None);
    assert_eq!(parse_participant_user_id(""), None);
    assert_eq!(parse_participant_user_id("   "), None);
}

#[test]
fn voice_ipc_screen_share_options_sources_and_active_speakers_round_trip() {
    use crate::backend::voice::{ScreenSourceInfo, SpeakerInfo};
    use crate::backend::voice_ipc::{WorkerCommand, WorkerEvent};

    let cmd = WorkerCommand::SetScreenShare {
        active: true,
        with_audio: true,
        source_id: Some(99),
        source_kind: Some("window".to_owned()),
        width: Some(1920),
        height: Some(1080),
        fps: Some(60),
        codec: Some("h264".to_owned()),
        max_bitrate: Some(5_000_000),
        video_encoder: Some("hardware".to_owned()),
        scalability_mode: Some("L1T1".to_owned()),
        content_hint: Some("motion".to_owned()),
    };
    let encoded = serde_json::to_string(&cmd).unwrap();
    assert!(encoded.contains("\"type\":\"set_screen_share\""));
    assert_eq!(serde_json::from_str::<WorkerCommand>(&encoded).unwrap(), cmd);

    let list_cmd = WorkerCommand::ListScreenSources;
    let list_json = serde_json::to_string(&list_cmd).unwrap();
    assert!(list_json.contains("\"type\":\"list_screen_sources\""));
    assert_eq!(serde_json::from_str::<WorkerCommand>(&list_json).unwrap(), list_cmd);

    let sources_ev = WorkerEvent::ScreenSources {
        sources: vec![
            ScreenSourceInfo { id: 1, kind: "screen".into(), title: "Display 1".into(), display_id: 1 },
            ScreenSourceInfo { id: 2, kind: "window".into(), title: "Fluxer".into(), display_id: 0 },
        ],
    };
    let s_json = serde_json::to_string(&sources_ev).unwrap();
    assert!(s_json.contains("\"type\":\"screen_sources\""));
    assert_eq!(serde_json::from_str::<WorkerEvent>(&s_json).unwrap(), sources_ev);

    let speakers_ev = WorkerEvent::ActiveSpeakers {
        speakers: vec![SpeakerInfo {
            participant_identity: format!("user_{}_sess", PEER.0),
            audio_level: 0.62,
        }],
    };
    let sp_json = serde_json::to_string(&speakers_ev).unwrap();
    assert!(sp_json.contains("\"type\":\"active_speakers\""));
    assert_eq!(serde_json::from_str::<WorkerEvent>(&sp_json).unwrap(), speakers_ev);
}

#[gpui_kit::test]
fn screen_share_picker_modal_sources_quality_active_speakers_and_stage_header(cx: &mut TestAppContext) {
    use crate::backend::voice::{ScreenShareOptions, ScreenSourceInfo, SpeakerInfo, VoiceRoomEvent};
    use crate::ui::overlay::Overlay;
    use crate::ui::screen_share_modal::ScreenShareTab;
    use crate::ui::video_viewer::{format_stage_header, participant_display_name};

    struct PickerVoiceRoom {
        requested_sources: AtomicBool,
        last_options: Mutex<Option<ScreenShareOptions>>,
        event_rx: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<VoiceRoomEvent>>>,
        published_tracks: Mutex<Vec<TrackSubscriptionKey>>,
    }

    impl VoiceRoom for PickerVoiceRoom {
        fn set_microphone_muted(&self, _muted: bool) {}
        fn set_playback_muted(&self, _muted: bool) {}
        fn set_screen_share(&self, _active: bool, _with_audio: bool) {}
        fn set_screen_share_with_options(&self, active: bool, opts: &ScreenShareOptions) {
            if active {
                *self.last_options.lock().unwrap() = Some(opts.clone());
            } else {
                *self.last_options.lock().unwrap() = None;
            }
        }
        fn request_screen_sources(&self) {
            self.requested_sources.store(true, Ordering::SeqCst);
        }
        fn published_tracks(&self) -> Vec<TrackSubscriptionKey> {
            self.published_tracks.lock().unwrap().clone()
        }
        fn take_event_rx(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<VoiceRoomEvent>> {
            self.event_rx.lock().unwrap().take()
        }
        fn close(&self) {}
    }

    struct PickerTransport(Arc<PickerVoiceRoom>);
    impl VoiceTransport for PickerTransport {
        fn connect(
            &self,
            _credentials: VoiceCredentials,
        ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn VoiceRoom>, String>> + Send>> {
            let r = self.0.clone();
            Box::pin(async move { Ok(r as Arc<dyn VoiceRoom>) })
        }
    }

    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let mut ready = voice_ready();
    let perms = (bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK | bits::STREAM).to_string();
    ready.d["guilds"][0]["roles"][0]["permissions"] = json!(perms);
    backend.state().apply(&ready);

    let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let peer_track = TrackSubscriptionKey {
        participant_identity: format!("user_{}_sess42", PEER.0),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_peer_screen".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    let room = Arc::new(PickerVoiceRoom {
        requested_sources: AtomicBool::new(false),
        last_options: Mutex::new(None),
        event_rx: Mutex::new(Some(ev_rx)),
        published_tracks: Mutex::new(vec![peer_track.clone()]),
    });
    backend.set_voice_transport_for_test(Arc::new(PickerTransport(room.clone())));

    let (view, vcx) = open_client(cx, backend.clone(), rx);
    view.update(vcx, |v, cx| {
        v.select_place(Place::Guild(GUILD), cx);
        v.join_voice_channel(VOICE_OPEN, cx);
    });
    backend.feed_voice_dispatch_for_test(&Dispatch {
        t: "VOICE_SERVER_UPDATE".into(),
        s: 2,
        d: json!({
            "guild_id": GUILD.to_string(),
            "channel_id": VOICE_OPEN.to_string(),
            "connection_id": "conn-picker",
            "endpoint": "wss://rtc.example.test",
            "token": "jwt-picker"
        }),
    });
    rt.block_on(async {
        for _ in 0..30 {
            if backend.voice_snapshot().state == VoiceConnectionState::Connected {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);

    // Deliver ScreenSources and ActiveSpeakers events from worker.
    ev_tx
        .send(VoiceRoomEvent::ScreenSources(vec![
            ScreenSourceInfo { id: 10, kind: "screen".into(), title: "Main Monitor".into(), display_id: 1 },
            ScreenSourceInfo { id: 20, kind: "window".into(), title: "Code Editor".into(), display_id: 0 },
        ]))
        .unwrap();
    ev_tx
        .send(VoiceRoomEvent::ActiveSpeakers(vec![SpeakerInfo {
            participant_identity: format!("user_{}_sess42", PEER.0),
            audio_level: 0.75,
        }]))
        .unwrap();
    rt.block_on(async {
        for _ in 0..30 {
            let snap = backend.voice_snapshot();
            if !snap.screen_sources.is_empty() && snap.is_speaking(PEER) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);

    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.screen_sources.len(), 2);
        assert!(v.voice.is_speaking(PEER));
        assert_eq!(v.voice.audio_level_milli(PEER), 750);

        // Official "user_<uid>_<session>" identity resolves to display name and never exposes "user_".
        let name = participant_display_name(v, &peer_track);
        assert_eq!(name.as_ref(), "Peer User");
        let header = format_stage_header(&peer_track, name.as_ref());
        assert_eq!(header, "Peer User's screen");
        assert!(!header.contains("user_"));
    });

    // Opening picker requests sources and shows modal; selecting window + 1080p/60fps/h264 + Go Live starts share.
    view.update(vcx, |v, cx| v.handle_screen_share_button(cx));
    draw(vcx);
    assert!(room.requested_sources.load(Ordering::SeqCst));
    assert!(vcx.debug_bounds("screen-share-picker-modal").is_some());

    view.update(vcx, |v, cx| {
        v.set_screen_share_picker_tab(ScreenShareTab::Applications, cx);
        v.set_screen_share_picker_audio(false, cx);
        v.set_screen_share_picker_tab(ScreenShareTab::Screens, cx);
        assert!(matches!(&v.overlay, Overlay::ScreenSharePicker(m) if m.include_audio));
        v.set_screen_share_picker_tab(ScreenShareTab::Applications, cx);
        assert!(matches!(&v.overlay, Overlay::ScreenSharePicker(m) if !m.include_audio));
        v.select_screen_share_source(20, "window".to_owned(), cx);
        v.set_screen_share_picker_resolution("1080p".to_owned(), cx);
        v.set_screen_share_picker_fps(60, cx);
        v.set_screen_share_picker_codec("h264".to_owned(), cx);
        v.set_screen_share_picker_audio(true, cx);
    });
    draw(vcx);
    // The window tab lists source 20 first; clicking its card starts the share.
    let go_live_pos = vcx.debug_bounds("screen-share-source-0").unwrap().center();
    vcx.simulate_click(go_live_pos, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);

    view.read_with(vcx, |v, _| {
        assert!(matches!(v.overlay, Overlay::None), "picker closes after sharing starts");
        assert!(v.voice.self_stream);
        assert!(v.voice.screen_share_audio);
    });
    let sent_opts = room.last_options.lock().unwrap().clone().expect("screen share options sent");
    assert_eq!(sent_opts.source_id, Some(20));
    assert_eq!(sent_opts.source_kind.as_deref(), Some("window"));
    assert_eq!(sent_opts.width, Some(1920));
    assert_eq!(sent_opts.height, Some(1080));
    assert_eq!(sent_opts.fps, Some(60));
    assert_eq!(sent_opts.codec.as_deref(), Some("h264"));
    assert!(sent_opts.with_audio);

    // Clicking share button while already streaming stops sharing without reopening picker.
    view.update(vcx, |v, cx| v.handle_screen_share_button(cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(!v.voice.self_stream);
        assert!(matches!(v.overlay, Overlay::None));
    });
}

#[test]
fn screen_share_picker_selection_refresh_missing_and_empty() {
    use crate::backend::voice::ScreenSourceInfo;
    use crate::ui::screen_share_modal::{
        ScreenShareTab, Selection, go_live_enabled, resolve_selection, sources_for_tab,
    };
    let src = |id: u64, kind: &str| ScreenSourceInfo {
        id,
        kind: kind.into(),
        title: format!("S{id}"),
        display_id: 0,
    };
    let before = vec![src(1, "screen"), src(2, "screen"), src(9, "window")];
    let screens = sources_for_tab(&before, ScreenShareTab::Screens);
    assert_eq!(screens.len(), 2);
    assert_eq!(resolve_selection(&screens, None), Selection::Ok(1));
    assert_eq!(resolve_selection(&screens, Some(2)), Selection::Ok(2));

    // Refresh replaces the list; the same ID stays selected.
    let after = sources_for_tab(&[src(2, "screen"), src(3, "screen")], ScreenShareTab::Screens);
    assert_eq!(resolve_selection(&after, Some(2)), Selection::Ok(2));

    // A vanished ID is reported as Missing, never replaced by the first source.
    let gone = sources_for_tab(&[src(3, "screen")], ScreenShareTab::Screens);
    let sel = resolve_selection(&gone, Some(2));
    assert_eq!(sel, Selection::Missing);
    assert!(!go_live_enabled(sel));
    // Picking another source clears the error.
    assert!(go_live_enabled(resolve_selection(&gone, Some(3))));

    // Empty list: Go Live disabled, no fake Primary Display entry.
    let empty = sources_for_tab(&[], ScreenShareTab::Screens);
    assert!(empty.is_empty());
    assert_eq!(resolve_selection(&empty, None), Selection::Empty);
    assert!(!go_live_enabled(Selection::Empty));
}

#[test]
fn video_viewer_header_waiting_state_and_kind() {
    use crate::ui::video_viewer::{format_stage_header, viewer_is_waiting};
    let track = TrackSubscriptionKey {
        participant_identity: "x".into(),
        participant_sid: "PA".into(),
        track_sid: "TR".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    assert_eq!(format_stage_header(&track, "Al"), "Al's screen");
    assert!(viewer_is_waiting(None));
    assert!(!viewer_is_waiting(Some((1, 1))));
}

#[gpui_kit::test]
fn voice_stream_focus_cycles_between_focus_grid_and_local_screen(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let mut ready = voice_ready();
    ready.d["guilds"][0]["roles"][0]["permissions"] =
        json!((bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK | bits::STREAM).to_string());
    backend.state().apply(&ready);
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);
    let remote_screen = TrackSubscriptionKey {
        participant_identity: "peer:conn-peer".into(),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_screen_peer".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    room.subscribed_tracks.lock().unwrap().push(remote_screen.clone());
    view.update(vcx, |v, cx| v.refresh(cx));
    draw(vcx);

    // First click on an unwatched stream watches it and focuses it.
    view.update(vcx, |v, cx| v.focus_stream_tile(remote_screen.clone(), cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, Some(remote_screen.clone()));
        assert!(!v.voice_stream_grid && !v.voice_focus_local_screen);
    });
    assert!(vcx.debug_bounds("video-viewer").is_some());
    assert!(vcx.debug_bounds("voice-stage-stop-watching-btn").is_some());

    // Clicking the focused stream returns to the grid and keeps watching; another click refocuses.
    view.update(vcx, |v, cx| v.focus_stream_tile(remote_screen.clone(), cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, Some(remote_screen.clone()));
        assert!(v.voice_stream_grid);
    });
    assert!(vcx.debug_bounds("video-viewer").is_none());
    assert!(vcx.debug_bounds("voice-stage-stop-watching-btn").is_none());
    view.update(vcx, |v, cx| v.focus_stream_tile(remote_screen.clone(), cx));
    draw(vcx);
    view.read_with(vcx, |v, _| assert!(!v.voice_stream_grid));
    assert!(vcx.debug_bounds("video-viewer").is_some());

    view.update(vcx, |v, cx| {
        v.toggle_screen_share(false, cx);
        v.toggle_local_screen_focus(cx);
    });
    draw(vcx);
    assert!(vcx.debug_bounds("video-viewer-local-body").is_some());
    assert!(vcx.debug_bounds("voice-stage-stop-watching-btn").is_none());
    view.read_with(vcx, |v, _| assert_eq!(v.voice.watched_video_track, Some(remote_screen)));

    view.update(vcx, |v, cx| v.toggle_local_screen_focus(cx));
    draw(vcx);
    let stop = vcx.debug_bounds("voice-stage-stop-watching-btn").unwrap().center();
    vcx.simulate_click(stop, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.voice.watched_video_track.is_none());
        assert!(v.voice.self_stream);
    });
    assert!(vcx.debug_bounds("voice-stage-stop-watching-btn").is_none());
}

#[gpui_kit::test]
fn starting_to_watch_stream_plays_viewer_join_sound(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);
    let remote_screen = TrackSubscriptionKey {
        participant_identity: "peer:conn-peer".into(),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_screen_peer".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    room.subscribed_tracks.lock().unwrap().push(remote_screen.clone());
    view.update(vcx, |v, cx| v.refresh(cx));
    view.update(vcx, |v, _| {
        v.notifier.last_sound = None;
        v.notifier.sounds_requested = 0;
    });

    view.update(vcx, |v, cx| v.focus_stream_tile(remote_screen.clone(), cx));
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.watched_video_track, Some(remote_screen));
        assert_eq!(v.notifier.last_sound, Some(crate::notify::Sound::ViewerJoin));
        assert_eq!(v.notifier.sounds_requested, 1);
    });
}

#[gpui_kit::test]
fn stopping_watch_plays_viewer_leave_sound_unless_self_deafened(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);
    let remote_screen = TrackSubscriptionKey {
        participant_identity: "peer:conn-peer".into(),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_screen_peer".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    room.subscribed_tracks.lock().unwrap().push(remote_screen.clone());
    view.update(vcx, |v, cx| v.refresh(cx));

    backend.watch_video_track(remote_screen.clone()).expect("watch track");
    view.update(vcx, |v, _| v.set_voice(backend.voice_snapshot()));
    view.update(vcx, |v, cx| v.toggle_voice_deaf(cx));
    view.update(vcx, |v, _| {
        v.notifier.last_sound = None;
        v.notifier.sounds_requested = 0;
    });

    // Self-deafening suppresses viewer chimes (`Sound.ts`).
    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen.clone(), cx));
    view.read_with(vcx, |v, _| {
        assert!(v.voice.watched_video_track.is_none());
        assert_eq!(v.notifier.sounds_requested, 0);
        assert!(v.notifier.last_sound.is_none());
    });

    view.update(vcx, |v, cx| v.toggle_voice_deaf(cx));
    view.update(vcx, |v, _| {
        v.notifier.last_sound = None;
        v.notifier.sounds_requested = 0;
    });
    backend.watch_video_track(remote_screen.clone()).expect("watch track");
    view.update(vcx, |v, _| v.set_voice(backend.voice_snapshot()));
    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen.clone(), cx));
    view.read_with(vcx, |v, _| {
        assert!(v.voice.watched_video_track.is_none());
        assert_eq!(v.notifier.last_sound, Some(crate::notify::Sound::ViewerLeave));
        assert_eq!(v.notifier.sounds_requested, 1);
    });
}

#[gpui_kit::test]
fn watched_stream_floats_as_pip_outside_the_call_view(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);
    let remote_screen = TrackSubscriptionKey {
        participant_identity: "peer:conn-peer".into(),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_screen_peer".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    room.subscribed_tracks.lock().unwrap().push(remote_screen.clone());
    view.update(vcx, |v, cx| v.refresh(cx));
    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen.clone(), cx));
    draw(vcx);
    assert!(vcx.debug_bounds("pip-overlay").is_none(), "the call view shows the stream, not the PiP");

    view.update(vcx, |v, cx| v.close_voice_stage(cx));
    view.update(vcx, |v, _| v.pip.hovered = true);
    draw(vcx);
    assert!(vcx.debug_bounds("pip-overlay").is_some());
    assert!(vcx.debug_bounds("video-viewer").is_none(), "the frame is drawn once");
    assert!(vcx.debug_bounds("pip-disconnect").is_none(), "screen-share PiP has no disconnect action");

    view.update(vcx, |v, cx| v.return_to_call(cx));
    draw(vcx);
    assert!(vcx.debug_bounds("pip-overlay").is_none());
    assert!(vcx.debug_bounds("video-viewer").is_some());

    // Closing the stage again and stopping the watch removes the PiP.
    view.update(vcx, |v, cx| v.close_voice_stage(cx));
    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_screen, cx));
    draw(vcx);
    assert!(vcx.debug_bounds("pip-overlay").is_none());
}

#[gpui_kit::test]
fn camera_pip_footer_disconnects_the_voice_call(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let room = connect_voice_in_view(&rt, &backend, &view, vcx);
    let remote_camera = TrackSubscriptionKey {
        participant_identity: "peer:conn-peer".into(),
        participant_sid: "PA_peer".into(),
        track_sid: "TR_camera_peer".into(),
        source: VoiceTrackSource::Camera,
    };
    room.subscribed_tracks.lock().unwrap().push(remote_camera.clone());
    view.update(vcx, |v, cx| v.refresh(cx));
    view.update(vcx, |v, cx| v.toggle_watch_video_track(remote_camera, cx));
    draw(vcx);
    assert!(vcx.debug_bounds("video-viewer").is_some());
    assert!(vcx.debug_bounds("voice-stage-stop-watching-btn").is_none());
    view.update(vcx, |v, cx| v.close_voice_stage(cx));
    view.update(vcx, |v, _| v.pip.hovered = true);
    draw(vcx);
    assert!(vcx.debug_bounds("pip-overlay").is_some());
    let disconnect = vcx
        .debug_bounds("pip-disconnect")
        .expect("camera PiP shows the official disconnect action")
        .center();
    vcx.simulate_click(disconnect, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.state, VoiceConnectionState::Disconnected);
    });
}

#[gpui_kit::test]
fn call_popout_opens_overlays_the_call_view_and_closes_with_the_call(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let perms = (bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK).to_string();
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-popout",
            "user": { "id": ME.to_string(), "username": "me", "global_name": "Me" },
            "users": [],
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Popout Guild", "owner_id": OWNER.to_string() },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": perms, "position": 0 }],
                "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }],
                "channels": [
                    { "id": "11", "guild_id": GUILD.to_string(), "type": 0, "name": "general", "position": 0 },
                    { "id": VOICE_OPEN.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "Lounge", "position": 1 }
                ]
            }]
        }),
    });
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let _room = connect_voice_in_view(&rt, &backend, &view, vcx);
    assert!(vcx.debug_bounds("voice-stage-popout-btn").is_some(), "Pop out call button on the call view");
    assert!(vcx.debug_bounds("voice-popped-out-overlay").is_none());

    view.update(vcx, |v, cx| v.open_call_popout(cx));
    vcx.run_until_parked();
    draw(vcx);
    assert!(
        view.read_with(vcx, |v, _| v.call_popout.as_ref().is_some_and(|p| p.window.is_some())),
        "pop-out window opened"
    );
    assert!(vcx.debug_bounds("voice-popped-out-overlay").is_some(), "original call view shows Popped out overlay");
    assert!(vcx.debug_bounds("voice-popped-out-focus").is_some());

    // "Pop back in" closes the window and removes the overlay.
    view.update(vcx, |v, cx| v.close_call_popout(cx));
    draw(vcx);
    assert!(vcx.debug_bounds("voice-popped-out-overlay").is_none());

    // Leaving the call closes a connection-bound pop-out.
    view.update(vcx, |v, cx| v.open_call_popout(cx));
    vcx.run_until_parked();
    assert!(view.read_with(vcx, |v, _| v.call_popout.is_some()));
    view.update(vcx, |v, cx| v.leave_voice_channel(cx));
    assert!(view.read_with(vcx, |v, _| v.call_popout.is_none()), "pop-out closes on disconnect");
}

#[gpui_kit::test]
fn tile_popout_opens_dedupes_and_disconnect_preserves_user_tile(cx: &mut TestAppContext) {
    use crate::ui::call_popout::{TilePopoutKey, TilePopoutSource};

    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let perms = (bits::VIEW_CHANNEL | bits::CONNECT | bits::SPEAK).to_string();
    let peer = Snowflake(200);
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-tile-popout",
            "user": { "id": ME.to_string(), "username": "me", "global_name": "Me" },
            "users": [],
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Popout Guild", "owner_id": OWNER.to_string() },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": perms, "position": 0 }],
                "members": [
                    { "user": { "id": ME.to_string(), "username": "me" }, "roles": [] },
                    { "user": { "id": peer.0.to_string(), "username": "peer", "global_name": "Peer" }, "roles": [] }
                ],
                "channels": [
                    { "id": "11", "guild_id": GUILD.to_string(), "type": 0, "name": "general", "position": 0 },
                    { "id": VOICE_OPEN.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "Lounge", "position": 1 }
                ]
            }]
        }),
    });
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    let _room = connect_voice_in_view(&rt, &backend, &view, vcx);
    vcx.run_until_parked();

    // Seed a live screen share for self so sync_call_popout keeps the ScreenShare popout open
    // without triggering a remote track subscription against the offline test backend.
    let me = ME;
    view.update(vcx, |v, _| {
        v.voice.self_stream = true;
    });

    // Open a screen-share tile popout and a user tile popout.
    view.update(vcx, |v, cx| {
        v.open_tile_popout(me, TilePopoutSource::ScreenShare, cx);
        v.open_tile_popout(me, TilePopoutSource::ScreenShare, cx); // duplicate focuses, no second entry
        v.open_tile_popout(peer, TilePopoutSource::User, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert_eq!(
        view.read_with(vcx, |v, _| v.tile_popouts.len()),
        2,
        "duplicate key does not open a second window"
    );
    assert!(
        view.read_with(vcx, |v, _| v.tile_popouts.iter().all(|p| p.window.is_some())),
        "both tile pop-out windows opened"
    );

    // Leaving voice closes screen-share tile popout, keeps user tile popout (PopoutWindowManager.ts).
    view.update(vcx, |v, cx| v.leave_voice_channel(cx));
    assert!(
        view.read_with(vcx, |v, _| v
            .tile_popout(TilePopoutKey { user_id: me, source: TilePopoutSource::ScreenShare })
            .is_none()),
        "screen-share popout closes on disconnect"
    );
    assert!(
        view.read_with(vcx, |v, _| v
            .tile_popout(TilePopoutKey { user_id: peer, source: TilePopoutSource::User })
            .is_some()),
        "user tile popout stays open on disconnect"
    );

    // Closing user tile popout explicitly removes it.
    view.update(vcx, |v, cx| {
        v.close_tile_popout(TilePopoutKey { user_id: peer, source: TilePopoutSource::User }, cx);
    });
    assert!(view.read_with(vcx, |v, _| v.tile_popouts.is_empty()));
}

#[gpui_kit::test]
fn voice_focus_members_row_height_drag_and_double_click_reset(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let (view, vcx) = open_client(cx, backend, rx);
    assert!(view.read_with(vcx, |v, _| v.voice_focus_members_height.is_none()));
    assert!(view.read_with(vcx, |v, _| v.prefs.data.voice_focus_members_row_height.is_none()));

    // Begin drag at y=500, move up by 40px (y=460) -> height grows by 40px from default (112 -> 152).
    view.update_in(vcx, |v, window, cx| {
        let down = gpui_kit::MouseDownEvent {
            button: gpui_kit::MouseButton::Left,
            position: gpui_kit::point(gpui_kit::px(300.), gpui_kit::px(500.)),
            click_count: 1,
            ..Default::default()
        };
        v.begin_voice_focus_members_resize(&down, window, cx);
        let mv = gpui_kit::MouseMoveEvent {
            position: gpui_kit::point(gpui_kit::px(300.), gpui_kit::px(460.)),
            ..Default::default()
        };
        v.handle_resize_move(&mv, window, cx);
        v.finish_resize(cx);
    });
    let resized = view.read_with(vcx, |v, _| v.voice_focus_members_height);
    assert!(resized.is_some_and(|h| h > 112.0), "dragging up should grow members row: {resized:?}");
    assert_eq!(
        view.read_with(vcx, |v, _| v.prefs.data.voice_focus_members_row_height),
        resized.map(|h| h.round() as u16)
    );

    // Double-click resets to default (None).
    view.update_in(vcx, |v, window, cx| {
        let dbl = gpui_kit::MouseDownEvent {
            button: gpui_kit::MouseButton::Left,
            position: gpui_kit::point(gpui_kit::px(300.), gpui_kit::px(460.)),
            click_count: 2,
            ..Default::default()
        };
        v.begin_voice_focus_members_resize(&dbl, window, cx);
    });
    assert!(view.read_with(vcx, |v, _| v.voice_focus_members_height.is_none()));
    assert!(view.read_with(vcx, |v, _| v.prefs.data.voice_focus_members_row_height.is_none()));
}

#[gpui_kit::test]
fn voice_channel_single_click_joins_by_default_and_reopens_when_connected(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    view.update(vcx, |v: &mut ClientView, cx| v.select_place(Place::Guild(GUILD), cx));
    draw(vcx);

    // Official default (double-click off, confirm off): one click joins at once, no join screen.
    view.update_in(vcx, |v, window, cx| v.voice_channel_row_clicked(VOICE_OPEN, 1, window, cx));
    draw(vcx);
    assert_eq!(lock(&backend.sent_voice_states).len(), 1);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.voice.channel_id, Some(VOICE_OPEN));
        assert!(v.voice_join_preview.is_none());
    });

    // Connected here: a click only reopens the stage, it does not send another join.
    view.update_in(vcx, |v, window, cx| v.voice_channel_row_clicked(VOICE_OPEN, 1, window, cx));
    draw(vcx);
    assert_eq!(lock(&backend.sent_voice_states).len(), 1);
}

/// `VoiceE2EEIndicator` (voice_channel variant) under the join button: only in a `VOICE_E2EE` guild, green while
/// every participant is `e2ee_capable`, red as soon as an unsupported one is connected.
#[gpui_kit::test]
fn join_screen_shows_the_voice_e2ee_indicator(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, rx) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&voice_ready());
    let (view, vcx) = open_client(cx, backend.clone(), rx);
    view.update(vcx, |v: &mut ClientView, cx| v.select_place(Place::Guild(GUILD), cx));
    view.update(vcx, |v: &mut ClientView, cx| v.preview_voice_channel(VOICE_OPEN, cx));
    draw(vcx);
    assert!(vcx.debug_bounds("voice-join-screen").is_some(), "join screen open");
    assert!(vcx.debug_bounds("voice-e2ee-indicator").is_none(), "no VOICE_E2EE feature: nothing shown");

    let state_update = |user: &str, capable: Option<bool>| {
        let mut d = json!({"guild_id": "1", "user_id": user, "connection_id": user, "channel_id": VOICE_OPEN.to_string()});
        if let Some(capable) = capable {
            d["e2ee_capable"] = json!(capable);
        }
        Dispatch { t: "VOICE_STATE_UPDATE".to_owned(), s: 90, d }
    };
    backend.state().apply(&Dispatch {
        t: "GUILD_UPDATE".to_owned(),
        s: 91,
        d: json!({"id": "1", "name": "Guild", "features": ["VOICE_E2EE"]}),
    });
    view.update(vcx, |v: &mut ClientView, cx| v.refresh(cx));
    draw(vcx);
    assert!(vcx.debug_bounds("voice-e2ee-indicator").is_some(), "empty channel of a VOICE_E2EE guild is encrypted");

    backend.state().apply(&state_update("300", Some(true)));
    assert_eq!(
        backend.state().channel_e2ee_status(GUILD, VOICE_OPEN),
        fluxer_client_core::state::ChannelE2eeStatus::Encrypted
    );
    backend.state().apply(&state_update("301", None));
    assert_eq!(
        backend.state().channel_e2ee_status(GUILD, VOICE_OPEN),
        fluxer_client_core::state::ChannelE2eeStatus::Broken
    );
    view.update(vcx, |v: &mut ClientView, cx| v.refresh(cx));
    draw(vcx);
    assert!(vcx.debug_bounds("voice-e2ee-indicator").is_some(), "broken state still shows the line");
}

#[gpui_kit::test]
fn voice_focus_self_screen_share_uses_compact_tile_without_duplicate_toggles(cx: &mut TestAppContext) {
    let (_rt, _backend, view, vcx) = open_connected_voice_with_chat(cx);
    view.update(vcx, |v, cx| {
        v.voice.self_stream = true;
        v.voice_focus_local_screen = true;
        v.voice_focus_members_visible = true;
        v.voice_stage_open = true;
        v.voice_stage_expanded = false;
        cx.notify();
    });
    draw(vcx);

    assert!(vcx.debug_bounds("voice-focus-members-toggle").is_none(), "compact split view hides members toggle");
    assert!(
        vcx.debug_bounds("voice-focus-participants-toggle").is_none(),
        "compact split view hides participants-grid toggle"
    );
    assert!(vcx.debug_bounds("voice-stage-local-metadata").is_some(), "local focus tile shows participant metadata");
    let stage = vcx.debug_bounds("voice-stage").expect("voice stage");
    let body = vcx.debug_bounds("video-viewer-local-body").expect("compact focus tile");
    let ratio = f32::from(body.size.width) / f32::from(body.size.height);
    assert!((ratio - 16.0 / 9.0).abs() < 0.05, "compact focus tile keeps 16:9 ratio, got {ratio}");
    let stage_center = stage.origin.x + stage.size.width / 2.0;
    let body_center = body.origin.x + body.size.width / 2.0;
    assert!(
        (stage_center - body_center).abs() <= gpui_kit::px(2.0),
        "compact focus tile centered in stage"
    );

    view.update(vcx, |v, cx| {
        v.voice_stage_expanded = true;
        cx.notify();
    });
    draw(vcx);
    let toggle = vcx
        .debug_bounds("voice-focus-members-toggle")
        .expect("full-height focus view shows a single members toggle");
    assert!(vcx.debug_bounds("voice-focus-participants-toggle").is_none());
    let stage = vcx.debug_bounds("voice-stage").expect("voice stage");
    let stage_center = stage.origin.x + stage.size.width / 2.0;
    let toggle_center = toggle.origin.x + toggle.size.width / 2.0;
    assert!(
        (stage_center - toggle_center).abs() <= gpui_kit::px(2.0),
        "members toggle centered above the control bar"
    );
}

#[gpui_kit::test]
fn request_start_dm_call_confirms_by_default_and_respects_bypass_and_setting(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::component::WindowExt as _;
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = crate::tests::backend_with_fixture(&rt);
    let dm = Snowflake(9001);
    backend.state().apply(&Dispatch {
        t: "CHANNEL_CREATE".to_owned(),
        s: 10,
        d: json!({
            "id": dm.to_string(),
            "type": 1,
            "recipients": [{ "id": "200", "username": "alice" }]
        }),
    });
    let (view, vcx) = open_client(cx, backend.clone(), events);
    view.update(vcx, |v, cx| v.open_channel(None, dm, cx));
    draw(vcx);

    // 1. Default setting is ON -> opens confirm alert dialog instead of starting call immediately.
    view.update_in(vcx, |v, window, cx| v.request_start_dm_voice_call(false, window, cx));
    vcx.run_until_parked();
    assert!(vcx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(view.read_with(vcx, |v, _| v.voice.channel_id), None);

    // Close dialog, test Shift bypass skips confirmation.
    vcx.update(|window, cx| window.close_all_dialogs(cx));
    view.update_in(vcx, |v, window, cx| v.request_start_dm_voice_call(true, window, cx));
    vcx.run_until_parked();
    assert!(!vcx.update(|window, cx| window.has_active_dialog(cx)));

    // 2. Existing active call skips confirmation dialog.
    view.update(vcx, |v, _| {
        v.voice.channel_id = None;
        v.voice.state = crate::backend::voice::VoiceConnectionState::Disconnected;
    });
    backend.state().apply(&Dispatch {
        t: "CALL_CREATE".to_owned(),
        s: 11,
        d: json!({ "channel_id": dm.to_string(), "message_id": "1", "ringing": ["1"] }),
    });
    view.update_in(vcx, |v, window, cx| v.request_start_dm_video_call(false, window, cx));
    vcx.run_until_parked();
    assert!(!vcx.update(|window, cx| window.has_active_dialog(cx)));

    // 3. Setting OFF skips confirmation dialog even with no active call.
    backend.state().apply(&Dispatch {
        t: "CALL_DELETE".to_owned(),
        s: 12,
        d: json!({ "channel_id": dm.to_string() }),
    });
    let off = UserSettingsPatch::with_confirm_before_starting_calls(&json!({}), false)
        .unwrap()
        .synced_preferences
        .unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 13,
        d: json!({ "synced_preferences": &off }),
    });
    view.update_in(vcx, |v, window, cx| v.request_start_dm_video_call(false, window, cx));
    vcx.run_until_parked();
    assert!(!vcx.update(|window, cx| window.has_active_dialog(cx)));

    drop(rt);
}
