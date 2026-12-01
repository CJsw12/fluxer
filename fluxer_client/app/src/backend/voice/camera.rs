//! `Backend` camera device enumeration, preview, and publishing API.

use super::*;

impl Backend {
    /// Requests an updated list of available camera devices.
    ///
    /// Uses the active voice worker when connected, or runs `fluxer_voice_worker --list-cameras`
    /// in the background when outside a voice session (e.g. Settings -> Voice & Video).
    pub fn request_camera_devices(&self) {
        let connected = {
            let mgr = lock(&self.voice);
            if mgr.state == VoiceConnectionState::Connected
                && let Some(media) = &mgr.media
            {
                media.room.request_camera_devices();
                true
            } else {
                false
            }
        };
        if !connected {
            let voice = self.voice.clone();
            let events = self.events.clone();
            self.runtime.spawn(async move {
                let devices = crate::backend::voice_ipc::list_cameras_via_worker().await;
                {
                    let mut mgr = lock(&voice);
                    mgr.camera_devices = devices;
                }
                let _ = events.send(UiEvent::VoiceChanged);
            });
        }
    }

    /// Starts or switches the local camera track for the active connected voice session.
    pub fn start_camera(&self, opts: CameraOptions) -> Result<(), &'static str> {
        let payload = {
            let mut mgr = lock(&self.voice);
            if mgr.state != VoiceConnectionState::Connected {
                return Err("voice session is not connected");
            }
            // Stop any standalone Settings preview so it does not hold the webcam exclusively.
            mgr.standalone_camera_preview = None;
            mgr.standalone_camera_frame = None;
            mgr.standalone_camera_error = None;
            mgr.self_video = true;
            mgr.local_camera_preview = None;
            mgr.last_camera_options = opts.clone();
            if let Some(media) = &mgr.media {
                media.room.set_camera(true, &opts);
            }
            mgr.current_state_update_payload()
        };

        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        let _ = self.events.send(UiEvent::VoiceChanged);
        Ok(())
    }

    /// Stops publishing the local camera track while keeping the voice session active.
    pub fn stop_camera(&self) {
        let (was_video, payload) = {
            let mut mgr = lock(&self.voice);
            let was_video = mgr.self_video;
            mgr.self_video = false;
            mgr.local_camera_preview = None;
            if let Some(media) = &mgr.media {
                media.room.set_camera(false, &CameraOptions::default());
            }
            let payload = if was_video {
                mgr.current_state_update_payload()
            } else {
                None
            };
            (was_video, payload)
        };
        if let Some(payload) = payload {
            #[cfg(test)]
            lock(&self.sent_voice_states).push(payload.clone());
            let _ = send_voice_gateway_update(self.gateway.as_ref(), &payload);
        }
        if was_video {
            let _ = self.events.send(UiEvent::VoiceChanged);
        }
    }

    /// Toggles the local camera on or off, returning the new active state.
    pub fn toggle_camera(&self, opts: CameraOptions) -> Result<bool, &'static str> {
        let currently_on = lock(&self.voice).self_video;
        if currently_on {
            self.stop_camera();
            Ok(false)
        } else {
            self.start_camera(opts)?;
            Ok(true)
        }
    }

    /// Takes the latest local camera preview frame for the active voice call.
    pub(crate) fn take_local_camera_preview(&self) -> Option<(u64, Option<DecodedVideoFrame>)> {
        let mut mgr = lock(&self.voice);
        let frame = mgr.local_camera_preview.take();
        if !mgr.self_video {
            return None;
        }
        let request = mgr.media.as_ref()?.room.camera_request_id()?;
        let frame = frame
            .filter(|(id, _)| *id == request)
            .map(|(_, frame)| frame);
        Some((request, frame))
    }

    /// Starts a standalone local camera preview (for Settings -> Voice & Video outside a call).
    pub fn start_camera_preview(&self, device_id: Option<String>) -> Result<(), String> {
        self.stop_camera_preview();
        let voice = self.voice.clone();
        let events = self.events.clone();
        let voice_err = self.voice.clone();
        let events_err = self.events.clone();
        let handle = crate::backend::voice_ipc::StandaloneCameraPreview::spawn(
            &self.runtime,
            device_id,
            move |frame| {
                {
                    let mut mgr = lock(&voice);
                    mgr.standalone_camera_frame = Some(frame);
                    mgr.standalone_camera_error = None;
                }
                let _ = events.send(UiEvent::VoiceChanged);
            },
            move |err| {
                {
                    let mut mgr = lock(&voice_err);
                    mgr.standalone_camera_error = Some(err);
                    mgr.standalone_camera_preview = None;
                }
                let _ = events_err.send(UiEvent::VoiceChanged);
            },
        )?;
        let mut mgr = lock(&self.voice);
        mgr.standalone_camera_preview = Some(handle);
        mgr.standalone_camera_error = None;
        drop(mgr);
        let _ = self.events.send(UiEvent::VoiceChanged);
        Ok(())
    }

    /// Stops the standalone local camera preview.
    pub fn stop_camera_preview(&self) {
        let mut mgr = lock(&self.voice);
        mgr.standalone_camera_preview = None;
        mgr.standalone_camera_frame = None;
        mgr.standalone_camera_error = None;
    }

    /// Returns whether the standalone camera preview is currently running.
    pub fn is_camera_preview_running(&self) -> bool {
        lock(&self.voice).standalone_camera_preview.is_some()
    }

    /// Returns the last standalone camera preview error, if any.
    pub fn camera_preview_error(&self) -> Option<String> {
        lock(&self.voice).standalone_camera_error.clone()
    }

    /// Takes the latest standalone camera preview frame.
    pub(crate) fn take_standalone_camera_preview(&self) -> Option<DecodedVideoFrame> {
        lock(&self.voice).standalone_camera_frame.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::voice::VoiceConnectionState;

    struct DummyRoom {
        camera_calls: Mutex<Vec<(bool, Option<String>)>>,
        camera_req: Mutex<u64>,
    }

    impl DummyRoom {
        fn new() -> Self {
            Self {
                camera_calls: Mutex::new(Vec::new()),
                camera_req: Mutex::new(0),
            }
        }
    }

    impl VoiceRoom for DummyRoom {
        fn set_microphone_muted(&self, _muted: bool) {}
        fn set_playback_muted(&self, _muted: bool) {}
        fn set_screen_share(&self, _active: bool, _with_audio: bool) {}
        fn set_camera(&self, active: bool, opts: &CameraOptions) {
            let mut req = self.camera_req.lock().unwrap();
            *req += 1;
            self.camera_calls
                .lock()
                .unwrap()
                .push((active, opts.device_id.clone()));
        }
        fn camera_request_id(&self) -> Option<u64> {
            Some(*self.camera_req.lock().unwrap())
        }
        fn close(&self) {}
    }

    #[test]
    fn camera_toggle_updates_snapshot_and_handles_failure_event() {
        let mut mgr = VoiceManager::new(Arc::new(UnconfiguredVoiceTransport));
        let room = Arc::new(DummyRoom::new());
        mgr.state = VoiceConnectionState::Connected;
        mgr.channel_id = Snowflake::parse("42");
        mgr.media = Some(OwnedVoiceMedia::new(room.clone()));

        assert!(!mgr.snapshot().self_video);
        mgr.self_video = true;
        room.set_camera(
            true,
            &CameraOptions {
                device_id: Some("fake-camera".to_owned()),
                ..Default::default()
            },
        );
        let payload = mgr.current_state_update_payload().unwrap();
        assert!(payload.self_video);
        assert!(mgr.snapshot().self_video);

        // Worker reports camera error for request 1 -> self_video reverts to false.
        let changed = mgr.handle_room_event(VoiceRoomEvent::CameraState {
            request: 1,
            active: false,
            error: Some("No camera device found".to_owned()),
        });
        assert!(changed);
        assert!(!mgr.snapshot().self_video);
        assert!(!mgr.current_state_update_payload().unwrap().self_video);

        // CameraDevices event populates snapshot.
        let changed = mgr.handle_room_event(VoiceRoomEvent::CameraDevices(vec![CameraDeviceInfo {
            id: "fake-camera".to_owned(),
            name: "Fluxer Test Camera (Fake)".to_owned(),
        }]));
        assert!(changed);
        assert_eq!(mgr.snapshot().camera_devices.len(), 1);
    }
}
