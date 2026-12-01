//! Voice and screen-share sound effects (`SoundUtils.ts` `SoundType`,
//! `VoiceStateUpdate.ts` join/leave chimes, `Sound.ts` one-shot cooldown
//! policies). [`voice_sounds`] maps two consecutive voice snapshots to the
//! sounds the official client plays; [`CooldownGate`] drops sounds of one
//! group that repeat within the group's cooldown.
//!
//! Viewer join/leave follows non-`user_` participant identities that appear in
//! or vanish from `published_tracks` (`VoiceRoomEventBinder.ts`).
//!
//! Not ported: camera (no local camera path). Incoming-call ringing is driven
//! directly by `CALL_CREATE`/`CALL_UPDATE`/`CALL_DELETE` state in `ClientView`.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use fluxer_client_core::state::Snowflake;

use super::Sound;
use crate::backend::voice::{VoiceConnectionState, VoiceSnapshot};

/// Member changes this soon after the local user joined are the initial
/// roster, not people arriving.
pub const ROSTER_SETTLE: Duration = Duration::from_millis(1500);

/// Cooldown groups of the official one-shot policies (`Sound.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Presence,
    Control,
    Media,
    Disconnect,
    Viewer,
}

impl Group {
    const COUNT: usize = 5;

    fn of(sound: Sound) -> Option<Self> {
        match sound {
            Sound::UserJoin | Sound::UserLeave => Some(Self::Presence),
            Sound::Mute | Sound::Unmute | Sound::Deaf | Sound::Undeaf => Some(Self::Control),
            Sound::ScreenShareStart | Sound::ScreenShareStop => Some(Self::Media),
            Sound::VoiceDisconnect => Some(Self::Disconnect),
            Sound::ViewerJoin | Sound::ViewerLeave => Some(Self::Viewer),
            Sound::Message | Sound::DirectMessage | Sound::SameChannel | Sound::IncomingRing => None,
        }
    }

    fn cooldown(self) -> Duration {
        Duration::from_millis(match self {
            Self::Presence => 900,
            Self::Control => 250,
            Self::Media => 350,
            Self::Disconnect => 750,
            Self::Viewer => 900,
        })
    }
}

/// Per-group "last played" times.
#[derive(Debug, Default)]
pub struct CooldownGate {
    last: [Option<Instant>; Group::COUNT],
}

impl CooldownGate {
    /// Whether `sound` may play at `now`; records it when it may.
    pub fn allow(&mut self, sound: Sound, now: Instant) -> bool {
        let Some(group) = Group::of(sound) else { return true };
        let slot = &mut self.last[group as usize];
        if slot.is_some_and(|at| now.saturating_duration_since(at) < group.cooldown()) {
            return false;
        }
        *slot = Some(now);
        true
    }
}

fn is_connected(v: &VoiceSnapshot) -> bool {
    v.state == VoiceConnectionState::Connected && v.channel_id.is_some()
}

fn others_in_channel(v: &VoiceSnapshot, me: Option<Snowflake>) -> BTreeSet<Snowflake> {
    let Some(channel) = v.channel_id else { return BTreeSet::new() };
    v.channel_members
        .values()
        .filter(|m| m.channel_id == channel && Some(m.user_id) != me)
        .map(|m| m.user_id)
        .collect()
}

/// Anonymous viewer identities (anything but `user_*`) that publish a track.
fn viewer_identities(v: &VoiceSnapshot) -> BTreeSet<&str> {
    v.published_tracks
        .iter()
        .map(|t| t.participant_identity.as_str())
        .filter(|identity| !identity.starts_with("user_"))
        .collect()
}

/// Remote users who newly joined the current voice channel after settle.
pub fn joined_remote_users(
    prev: &VoiceSnapshot,
    next: &VoiceSnapshot,
    me: Option<Snowflake>,
    settled: bool,
) -> Vec<Snowflake> {
    if !settled || !is_connected(prev) || !is_connected(next) || prev.channel_id != next.channel_id {
        return Vec::new();
    }
    let before = others_in_channel(prev, me);
    let after = others_in_channel(next, me);
    after.difference(&before).copied().collect()
}

/// The sounds for the change from `prev` to `next`. `settled` is false right
/// after the local user joined (roster changes are then silent).
pub fn voice_sounds(prev: &VoiceSnapshot, next: &VoiceSnapshot, me: Option<Snowflake>, settled: bool) -> Vec<Sound> {
    let mut out = Vec::new();
    let was = is_connected(prev);
    let now = is_connected(next);
    if now && (!was || prev.channel_id != next.channel_id) {
        // The local join chime.
        out.push(Sound::UserJoin);
        return out;
    }
    if was && !now {
        if next.state == VoiceConnectionState::Disconnected {
            out.push(Sound::VoiceDisconnect);
        }
        return out;
    }
    if !(was && now) {
        return out;
    }
    if next.self_deaf != prev.self_deaf {
        out.push(if next.self_deaf { Sound::Deaf } else { Sound::Undeaf });
    } else if next.self_mute != prev.self_mute {
        out.push(if next.self_mute { Sound::Mute } else { Sound::Unmute });
    }
    if next.self_stream != prev.self_stream {
        out.push(if next.self_stream { Sound::ScreenShareStart } else { Sound::ScreenShareStop });
    }
    if settled {
        let before = others_in_channel(prev, me);
        let after = others_in_channel(next, me);
        if after.difference(&before).next().is_some() {
            out.push(Sound::UserJoin);
        } else if before.difference(&after).next().is_some() {
            out.push(Sound::UserLeave);
        }
        let before = viewer_identities(prev);
        let after = viewer_identities(next);
        if after.difference(&before).next().is_some() {
            out.push(Sound::ViewerJoin);
        } else if before.difference(&after).next().is_some() {
            out.push(Sound::ViewerLeave);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::voice::{ChannelVoiceMember, TrackSubscriptionKey, VoiceTrackSource};

    const ME: u64 = 1;
    const ALICE: u64 = 2;
    const BOB: u64 = 3;
    const ROOM: u64 = 50;

    fn member(user: u64, channel: u64) -> ChannelVoiceMember {
        ChannelVoiceMember {
            user_id: Snowflake(user),
            guild_id: Some(Snowflake(9)),
            channel_id: Snowflake(channel),
            session_id: String::new(),
            connection_id: None,
            self_mute: false,
            self_deaf: false,
            self_video: false,
            self_stream: false,
            mute: false,
            deaf: false,
            suppress: false,
        }
    }

    fn connected(members: &[u64]) -> VoiceSnapshot {
        let mut v = VoiceSnapshot { state: VoiceConnectionState::Connected, channel_id: Some(Snowflake(ROOM)), ..Default::default() };
        for &u in members {
            v.channel_members.insert((Some(Snowflake(9)), Snowflake(u)), member(u, ROOM));
        }
        v
    }

    fn me() -> Option<Snowflake> {
        Some(Snowflake(ME))
    }

    #[test]
    fn local_join_and_disconnect() {
        let off = VoiceSnapshot::default();
        assert_eq!(voice_sounds(&off, &connected(&[ME, ALICE]), me(), false), vec![Sound::UserJoin]);
        assert_eq!(voice_sounds(&connected(&[ME]), &off, me(), true), vec![Sound::VoiceDisconnect]);
        let connecting = VoiceSnapshot { state: VoiceConnectionState::Connecting, channel_id: Some(Snowflake(ROOM)), ..Default::default() };
        assert!(voice_sounds(&off, &connecting, me(), true).is_empty());
        let reconnecting = VoiceSnapshot { state: VoiceConnectionState::Reconnecting, ..connected(&[]) };
        assert!(voice_sounds(&connected(&[]), &reconnecting, me(), true).is_empty());
    }

    #[test]
    fn mute_deaf_and_screen_share() {
        let base = connected(&[ME]);
        let muted = VoiceSnapshot { self_mute: true, ..base.clone() };
        assert_eq!(voice_sounds(&base, &muted, me(), true), vec![Sound::Mute]);
        assert_eq!(voice_sounds(&muted, &base, me(), true), vec![Sound::Unmute]);
        // Deafening also mutes: only the deaf sound plays.
        let deaf = VoiceSnapshot { self_mute: true, self_deaf: true, ..base.clone() };
        assert_eq!(voice_sounds(&base, &deaf, me(), true), vec![Sound::Deaf]);
        assert_eq!(voice_sounds(&deaf, &base, me(), true), vec![Sound::Undeaf]);
        let live = VoiceSnapshot { self_stream: true, ..base.clone() };
        assert_eq!(voice_sounds(&base, &live, me(), true), vec![Sound::ScreenShareStart]);
        assert_eq!(voice_sounds(&live, &base, me(), true), vec![Sound::ScreenShareStop]);
    }

    #[test]
    fn others_joining_and_leaving_my_channel() {
        let alone = connected(&[ME]);
        let with_alice = connected(&[ME, ALICE]);
        assert_eq!(voice_sounds(&alone, &with_alice, me(), true), vec![Sound::UserJoin]);
        assert_eq!(voice_sounds(&with_alice, &alone, me(), true), vec![Sound::UserLeave]);
        // Roster still filling in right after the local join.
        assert!(voice_sounds(&alone, &with_alice, me(), false).is_empty());
        // Other channels' members and unchanged rosters stay silent.
        let mut elsewhere = alone.clone();
        elsewhere.channel_members.insert((Some(Snowflake(9)), Snowflake(BOB)), member(BOB, 77));
        assert!(voice_sounds(&alone, &elsewhere, me(), true).is_empty());
        assert!(voice_sounds(&with_alice, &with_alice, me(), true).is_empty());
    }

    fn track(identity: &str, sid: &str) -> TrackSubscriptionKey {
        TrackSubscriptionKey {
            participant_identity: identity.to_owned(),
            participant_sid: format!("PA_{identity}"),
            track_sid: sid.to_owned(),
            source: VoiceTrackSource::ScreenShare,
        }
    }

    #[test]
    fn viewer_identities_joining_and_leaving() {
        let base = connected(&[ME]);
        let with_user_track = VoiceSnapshot { published_tracks: vec![track("user_2_conn", "TR_1")], ..base.clone() };
        // A regular `user_*` participant publishing is not a viewer.
        assert!(voice_sounds(&base, &with_user_track, me(), true).is_empty());
        let with_viewer = VoiceSnapshot {
            published_tracks: vec![track("user_2_conn", "TR_1"), track("viewer-abc", "TR_2")],
            ..base.clone()
        };
        assert_eq!(voice_sounds(&with_user_track, &with_viewer, me(), true), vec![Sound::ViewerJoin]);
        assert_eq!(voice_sounds(&with_viewer, &with_user_track, me(), true), vec![Sound::ViewerLeave]);
        // Unchanged viewers and the roster-settle window stay silent.
        assert!(voice_sounds(&with_viewer, &with_viewer, me(), true).is_empty());
        assert!(voice_sounds(&with_user_track, &with_viewer, me(), false).is_empty());
    }

    #[test]
    fn per_sound_toggle_and_viewer_cooldown() {
        use crate::notify::{Notifier, Silent};
        let mut n = Notifier::new(Box::new(Silent), Box::new(Silent));
        let t0 = Instant::now();
        n.set_sound_enabled("viewer_join", false);
        assert!(!n.play_voice(Sound::ViewerJoin, t0), "per-sound switch off is silent");
        assert_eq!(n.sounds_requested, 0);
        assert!(n.play_voice(Sound::ViewerLeave, t0), "other sounds keep playing");
        n.set_sound_enabled("viewer_join", true);
        assert!(!n.play_voice(Sound::ViewerJoin, t0 + Duration::from_millis(300)), "viewer cooldown 900 ms");
        assert!(n.play_voice(Sound::ViewerJoin, t0 + Duration::from_millis(1000)));
        assert_eq!(n.last_sound, Some(Sound::ViewerJoin));
    }

    #[test]
    fn cooldown_groups_drop_repeats() {
        let mut gate = CooldownGate::default();
        let t0 = Instant::now();
        assert!(gate.allow(Sound::UserJoin, t0));
        assert!(!gate.allow(Sound::UserLeave, t0 + Duration::from_millis(500)));
        assert!(gate.allow(Sound::Mute, t0 + Duration::from_millis(500)));
        assert!(!gate.allow(Sound::Unmute, t0 + Duration::from_millis(600)));
        assert!(gate.allow(Sound::Unmute, t0 + Duration::from_millis(800)));
        assert!(gate.allow(Sound::UserLeave, t0 + Duration::from_millis(1000)));
        assert!(gate.allow(Sound::Message, t0));
        assert!(gate.allow(Sound::Message, t0));
    }

    #[test]
    fn notifier_respects_the_sounds_switch_and_cooldown() {
        use crate::notify::{Notifier, Silent};
        let mut n = Notifier::new(Box::new(Silent), Box::new(Silent));
        let t0 = Instant::now();
        n.sounds_enabled = false;
        assert!(!n.play_voice(Sound::Mute, t0));
        assert_eq!(n.sounds_requested, 0);
        n.sounds_enabled = true;
        assert!(n.play_voice(Sound::Mute, t0));
        assert!(!n.play_voice(Sound::Unmute, t0 + Duration::from_millis(100)));
        assert_eq!((n.sounds_requested, n.last_sound), (1, Some(Sound::Mute)));
    }
}
