//! Automatic voice rejoin policy after an unexpected transport drop.
//!
//! Port of `VoiceEngineV2AppReconnectPolicy.ts`: retries stop once the outage
//! has lasted longer than 30 s or after 5 attempts; the delay starts at 1 s and
//! doubles per attempt. User-initiated leaves never reach this policy.

use std::time::{Duration, Instant};

pub(super) const RECONNECT_WINDOW: Duration = Duration::from_secs(30);
pub(super) const MAX_RECONNECT_ATTEMPTS: u32 = 5;
pub(super) const RECONNECT_BASE_DELAY: Duration = Duration::from_secs(1);
/// How long a rejoin may wait for `VOICE_SERVER_UPDATE` and the room connect
/// before it counts as a failed attempt.
pub(super) const RECONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(12);
/// Extra time a rejoin whose room connect already started may run past
/// `RECONNECT_ATTEMPT_TIMEOUT`, so the worker handshake limit (15 s) can finish.
pub(super) const RECONNECT_CONNECT_GRACE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Default)]
pub(super) struct VoiceReconnectPolicy {
    outage_started: Option<Instant>,
    attempts: u32,
}

impl VoiceReconnectPolicy {
    /// Registers a failure at `now` and returns the delay before the next
    /// rejoin, or `None` when the window or attempt budget is exhausted (the
    /// policy is reset so a later manual join starts fresh).
    pub(super) fn next_delay(&mut self, now: Instant) -> Option<Duration> {
        let started = *self.outage_started.get_or_insert(now);
        if now.saturating_duration_since(started) > RECONNECT_WINDOW || self.attempts >= MAX_RECONNECT_ATTEMPTS {
            self.reset();
            return None;
        }
        let delay = RECONNECT_BASE_DELAY.saturating_mul(1u32 << self.attempts.min(16));
        self.attempts += 1;
        Some(delay)
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Number of rejoin attempts started in the current outage (0 when healthy).
    pub(super) fn attempts(&self) -> u32 {
        self.attempts
    }

    pub(super) fn in_progress(&self) -> bool {
        self.outage_started.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_double_and_stop_after_five_attempts() {
        let mut policy = VoiceReconnectPolicy::default();
        let now = Instant::now();
        let delays: Vec<_> = (0..5).map(|_| policy.next_delay(now).unwrap()).collect();
        assert_eq!(
            delays,
            [1, 2, 4, 8, 16].map(Duration::from_secs),
            "official base delay 1 s, doubling"
        );
        assert_eq!(policy.attempts(), 5);
        assert!(policy.in_progress());
        assert_eq!(policy.next_delay(now), None, "6th attempt exceeds the budget");
        assert!(!policy.in_progress(), "exhaustion resets the policy");
        assert!(policy.next_delay(now).is_some(), "a later outage starts fresh");
    }

    #[test]
    fn outage_longer_than_the_window_gives_up() {
        let mut policy = VoiceReconnectPolicy::default();
        let start = Instant::now();
        assert!(policy.next_delay(start).is_some());
        assert!(policy.next_delay(start + Duration::from_secs(29)).is_some());
        assert_eq!(policy.next_delay(start + Duration::from_secs(31)), None);
        assert_eq!(policy.attempts(), 0);
    }

    #[test]
    fn reset_clears_progress() {
        let mut policy = VoiceReconnectPolicy::default();
        policy.next_delay(Instant::now());
        policy.reset();
        assert!(!policy.in_progress());
        assert_eq!(policy.attempts(), 0);
    }
}
