//! Local audio-level speaking detection, the same signal the official app ORs with LiveKit's
//! server-side active speakers (`VoiceSpeakingThreshold.ts`, `VoiceSpeakingDetection.ts`).
//!
//! LiveKit reports active speakers only after a server round trip (about half a second to switch on
//! and longer to switch off), so the ring lags and flickers. Frames are measured as they pass through
//! the engine instead: a 10 ms frame at or above [`SPEAKING_RMS`] marks the participant as speaking
//! and the flag drops [`SPEAKING_RELEASE`] after the last such frame.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Official `SPEAKING_AUDIBLE_RMS` (`LOCAL_MIN_RMS`): frames at or above this RMS count as speech.
pub const SPEAKING_RMS: f32 = 0.0003;
/// Official `SPEAKING_REMOTE_RELEASE_MS`: the indicator stays on this long after the last audible frame.
pub const SPEAKING_RELEASE: Duration = Duration::from_millis(220);

#[derive(Default)]
struct Inner {
    local_last: Option<Instant>,
    /// Voice-activity gate state when the gate is enabled; it replaces the RMS rule like the official
    /// `LocalTransmitGate.open`.
    local_gate: Option<bool>,
    remote: HashMap<String, Instant>,
}

/// Shared between the engine thread (local frames), the remote track tasks and the worker main loop.
#[derive(Default)]
pub struct SpeakingMeter {
    inner: Mutex<Inner>,
}

fn audible(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|t| now.saturating_duration_since(t) < SPEAKING_RELEASE)
}

impl SpeakingMeter {
    /// Feeds the RMS of one transmitted 10 ms microphone frame (after gate and gain).
    pub fn note_local(&self, rms: f32, gate_open: Option<bool>, now: Instant) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.local_gate = gate_open;
            if rms >= SPEAKING_RMS {
                inner.local_last = Some(now);
            }
        }
    }

    /// Feeds the RMS of one decoded 10 ms frame of a remote participant's microphone.
    pub fn note_remote(&self, user_id: &str, rms: f32, now: Instant) {
        if rms < SPEAKING_RMS {
            return;
        }
        if let Ok(mut inner) = self.inner.lock() {
            match inner.remote.get_mut(user_id) {
                Some(last) => *last = now,
                None => {
                    inner.remote.insert(user_id.to_owned(), now);
                }
            }
        }
    }

    /// Local speaking flag and the user ids of the remote participants currently speaking.
    pub fn snapshot(&self, now: Instant) -> (bool, Vec<String>) {
        let Ok(mut inner) = self.inner.lock() else { return (false, Vec::new()) };
        inner.remote.retain(|_, last| audible(Some(*last), now));
        let local = match inner.local_gate {
            Some(open) => open,
            None => audible(inner.local_last, now),
        };
        let mut remote: Vec<String> = inner.remote.keys().cloned().collect();
        remote.sort();
        (local, remote)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_speaking_switches_on_immediately_and_off_after_the_release() {
        let meter = SpeakingMeter::default();
        let t0 = Instant::now();
        assert!(meter.snapshot(t0).1.is_empty());
        meter.note_remote("1", 0.01, t0);
        meter.note_remote("2", 0.0001, t0);
        assert_eq!(meter.snapshot(t0).1, vec!["1".to_owned()]);
        assert_eq!(meter.snapshot(t0 + Duration::from_millis(219)).1, vec!["1".to_owned()]);
        assert!(meter.snapshot(t0 + Duration::from_millis(220)).1.is_empty());
    }

    #[test]
    fn local_rule_uses_rms_or_the_gate() {
        let meter = SpeakingMeter::default();
        let t0 = Instant::now();
        meter.note_local(0.01, None, t0);
        assert!(meter.snapshot(t0).0);
        assert!(!meter.snapshot(t0 + SPEAKING_RELEASE).0);
        // A closed gate silences the indicator at once even while the hold of the last frame runs.
        meter.note_local(0.01, Some(false), t0);
        assert!(!meter.snapshot(t0).0);
        meter.note_local(0.0, Some(true), t0);
        assert!(meter.snapshot(t0).0);
    }
}
