//! Optimistic `PATCH /users/@me/settings` on [`Backend`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::{ChannelOverride, FavoriteGifEntry, GuildSettingsPatch, MuteConfig, UserSettingsPatch};
use fluxer_client_core::state::{
    ChannelOverride as StoredChannelOverride, ClientState, Snowflake, UserGuildSettings,
    message_notifications::INHERIT,
};
use serde_json::{Map, Value, json};

use super::{Backend, UiEvent, lock};

fn guild_write_lock_for(
    locks: &Arc<std::sync::Mutex<BTreeMap<Option<Snowflake>, Arc<tokio::sync::Mutex<()>>>>>,
    guild: Option<Snowflake>,
) -> Arc<tokio::sync::Mutex<()>> {
    lock(locks)
        .entry(guild)
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

enum FavoriteGifEdit {
    SetSaveAsSavedMedia(bool),
    Add(FavoriteGifEntry),
    Remove(String),
}

/// Builds a `USER_SETTINGS_UPDATE` payload that restores the keys present in
/// `patch_obj` back to their values in `previous_raw` (or `null` when absent).
fn revert_payload(previous_raw: &Value, patch_obj: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    for key in patch_obj.keys() {
        let prev = previous_raw.get(key).cloned().unwrap_or(Value::Null);
        out.insert(key.clone(), prev);
    }
    Value::Object(out)
}

/// Copies existing `channel_overrides` from `raw` (either a keyed object or an
/// array of `{channel_id, ...}`) into a `channel_id -> Value` map so setting one
/// channel's mute never drops sibling overrides.
fn existing_channel_overrides(raw: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    match raw.and_then(|v| v.get("channel_overrides")) {
        Some(Value::Object(map)) => {
            for (k, v) in map {
                out.insert(k.clone(), v.clone());
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(id) = item.get("channel_id").and_then(|id| {
                    id.as_str().map(str::to_owned).or_else(|| id.as_u64().map(|id| id.to_string()))
                }) {
                    out.insert(id, item.clone());
                }
            }
        }
        _ => {}
    }
    out
}

/// Builds the full `channel_overrides` map sent to `PATCH /users/@me/guilds/{g|@me}/settings`
/// (the server replaces the whole map, so siblings and existing channel flags must be preserved).
#[cfg(test)]
pub(crate) fn build_channel_override_patch(
    existing: Option<&UserGuildSettings>,
    channel_id: Snowflake,
    muted: Option<bool>,
    message_notifications: Option<u8>,
) -> GuildSettingsPatch {
    build_channel_override_patch_with(existing, channel_id, muted, message_notifications, None)
}

/// Official `createMuteConfig`: `None` duration (indefinite) -> no config (`null`); otherwise
/// `selected_time_window` is the duration in milliseconds and `end_time` is `now + duration`.
pub(crate) fn mute_config_for(now: chrono::DateTime<chrono::Utc>, duration_ms: Option<i64>) -> Option<MuteConfig> {
    let ms = duration_ms?;
    let end = now.checked_add_signed(chrono::Duration::milliseconds(ms))?;
    Some(MuteConfig {
        end_time: Some(end.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        selected_time_window: ms,
    })
}

fn override_level(level: i8) -> Option<u8> {
    u8::try_from(level).ok().filter(|&level| level <= INHERIT as u8)
}

fn normalized_channel_override(ov: &StoredChannelOverride) -> ChannelOverride {
    ChannelOverride {
        collapsed: Some(ov.collapsed),
        message_notifications: Some(ov.message_notifications.and_then(override_level).unwrap_or(INHERIT as u8)),
        muted: Some(ov.muted),
        mute_config: ov.mute_config.as_ref().map(|m| {
            Some(MuteConfig {
                end_time: m.end_time.clone(),
                selected_time_window: m.selected_time_window.unwrap_or(0),
            })
        }),
        unread_badges: Some(ov.unread_badges.and_then(override_level)),
    }
}

fn normalized_channel_overrides(existing: Option<&UserGuildSettings>) -> BTreeMap<String, ChannelOverride> {
    existing
        .into_iter()
        .flat_map(|settings| &settings.channel_overrides)
        .map(|(id, ov)| (id.to_string(), normalized_channel_override(ov)))
        .collect()
}

/// Like [`build_channel_override_patch`], additionally carrying a timed `mute_config`
/// when `muted == Some(true)` and `mute_config` is `Some`.
pub(crate) fn build_channel_override_patch_with(
    existing: Option<&UserGuildSettings>,
    channel_id: Snowflake,
    muted: Option<bool>,
    message_notifications: Option<u8>,
    mute_config: Option<MuteConfig>,
) -> GuildSettingsPatch {
    let mut patch_overrides = normalized_channel_overrides(existing);
    let target = patch_overrides
        .entry(channel_id.to_string())
        .or_insert_with(|| normalized_channel_override(&StoredChannelOverride::default()));
    if let Some(m) = muted {
        target.muted = Some(m);
        target.mute_config = Some(if m { mute_config } else { None });
    }
    if let Some(level) = message_notifications.filter(|&level| level <= INHERIT as u8) {
        target.message_notifications = Some(level);
    }
    GuildSettingsPatch {
        channel_overrides: Some(Some(patch_overrides)),
        ..Default::default()
    }
}

fn build_remove_channel_override_patch(existing: Option<&UserGuildSettings>, channel_id: Snowflake) -> GuildSettingsPatch {
    let mut patch_overrides = normalized_channel_overrides(existing);
    patch_overrides.remove(&channel_id.to_string());
    GuildSettingsPatch {
        channel_overrides: Some((!patch_overrides.is_empty()).then_some(patch_overrides)),
        ..Default::default()
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ChannelOverrideEdit {
    Remove,
    Fields {
        reset_first: bool,
        muted: Option<bool>,
        mute_config: Option<Option<MuteConfig>>,
        message_notifications: Option<u8>,
        collapsed: Option<bool>,
    },
}

fn merge_override_edits(
    newer: &mut BTreeMap<Snowflake, ChannelOverrideEdit>,
    older: BTreeMap<Snowflake, ChannelOverrideEdit>,
) {
    use std::collections::btree_map::Entry;
    for (channel, old_edit) in older {
        match newer.entry(channel) {
            Entry::Vacant(slot) => {
                slot.insert(old_edit);
            }
            Entry::Occupied(mut slot) => match (slot.get_mut(), old_edit) {
                (ChannelOverrideEdit::Remove, _) => {}
                (ChannelOverrideEdit::Fields { reset_first, .. }, ChannelOverrideEdit::Remove) => {
                    *reset_first = true;
                }
                (ChannelOverrideEdit::Fields { reset_first: true, .. }, ChannelOverrideEdit::Fields { .. }) => {}
                (
                    ChannelOverrideEdit::Fields {
                        reset_first: nr,
                        muted: nm,
                        mute_config: nmc,
                        message_notifications: nmn,
                        collapsed: nc,
                    },
                    ChannelOverrideEdit::Fields {
                        reset_first: or,
                        muted: om,
                        mute_config: omc,
                        message_notifications: omn,
                        collapsed: oc,
                    },
                ) => {
                    *nr = or;
                    if nm.is_none() {
                        *nm = om;
                    }
                    if nmc.is_none() {
                        *nmc = omc;
                    }
                    if nmn.is_none() {
                        *nmn = omn;
                    }
                    if nc.is_none() {
                        *nc = oc;
                    }
                }
            },
        }
    }
}

fn prune_edits_by_attempted_revs(
    state: &ClientState,
    guild: Option<Snowflake>,
    edits: &BTreeMap<Snowflake, ChannelOverrideEdit>,
    attempted_ch_gw_rev: &BTreeMap<Snowflake, u64>,
    attempted_field_gw_rev: &BTreeMap<(Snowflake, &'static str), u64>,
) -> BTreeMap<Snowflake, ChannelOverrideEdit> {
    let ch_superseded = |ch: Snowflake| -> bool {
        attempted_ch_gw_rev.get(&ch).is_some_and(|&base| {
            state.channel_override_gw_rev.get(&(guild, ch)).copied().unwrap_or(0) != base
        })
    };
    let field_superseded = |ch: Snowflake, field: &'static str| -> bool {
        attempted_field_gw_rev.get(&(ch, field)).is_some_and(|&base| {
            state
                .channel_override_field_gw_rev
                .get(&(guild, ch, field))
                .copied()
                .unwrap_or(0)
                != base
        })
    };
    let mut kept = BTreeMap::new();
    for (&ch, edit) in edits {
        match edit {
            ChannelOverrideEdit::Remove => {
                if !ch_superseded(ch) {
                    kept.insert(ch, ChannelOverrideEdit::Remove);
                }
            }
            ChannelOverrideEdit::Fields {
                reset_first,
                muted,
                mute_config,
                message_notifications,
                collapsed,
            } => {
                let mut reset_first = *reset_first;
                let mut muted = *muted;
                let mut mute_config = mute_config.clone();
                let mut message_notifications = *message_notifications;
                let mut collapsed = *collapsed;
                if ch_superseded(ch) {
                    reset_first = false;
                }
                if field_superseded(ch, "muted") || field_superseded(ch, "mute_config") {
                    muted = None;
                    mute_config = None;
                }
                if field_superseded(ch, "message_notifications") {
                    message_notifications = None;
                }
                if field_superseded(ch, "collapsed") {
                    collapsed = None;
                }
                if reset_first
                    || muted.is_some()
                    || mute_config.is_some()
                    || message_notifications.is_some()
                    || collapsed.is_some()
                {
                    kept.insert(
                        ch,
                        ChannelOverrideEdit::Fields {
                            reset_first,
                            muted,
                            mute_config,
                            message_notifications,
                            collapsed,
                        },
                    );
                }
            }
        }
    }
    kept
}

fn stamp_attempted_revs(
    state: &ClientState,
    guild: Option<Snowflake>,
    edits: &BTreeMap<Snowflake, ChannelOverrideEdit>,
    attempted_ch_gw_rev: &mut BTreeMap<Snowflake, u64>,
    attempted_field_gw_rev: &mut BTreeMap<(Snowflake, &'static str), u64>,
) {
    let cur_field = |ch: Snowflake, field: &'static str| -> u64 {
        state
            .channel_override_field_gw_rev
            .get(&(guild, ch, field))
            .copied()
            .unwrap_or(0)
    };
    for (&ch, edit) in edits {
        let cur_ch = state.channel_override_gw_rev.get(&(guild, ch)).copied().unwrap_or(0);
        match edit {
            ChannelOverrideEdit::Remove => {
                attempted_ch_gw_rev.entry(ch).or_insert(cur_ch);
            }
            ChannelOverrideEdit::Fields {
                reset_first,
                muted,
                message_notifications,
                collapsed,
                ..
            } => {
                if *reset_first {
                    attempted_ch_gw_rev.entry(ch).or_insert(cur_ch);
                }
                if muted.is_some() {
                    attempted_field_gw_rev.entry((ch, "muted")).or_insert_with(|| cur_field(ch, "muted"));
                    attempted_field_gw_rev
                        .entry((ch, "mute_config"))
                        .or_insert_with(|| cur_field(ch, "mute_config"));
                }
                if message_notifications.is_some() {
                    attempted_field_gw_rev
                        .entry((ch, "message_notifications"))
                        .or_insert_with(|| cur_field(ch, "message_notifications"));
                }
                if collapsed.is_some() {
                    attempted_field_gw_rev
                        .entry((ch, "collapsed"))
                        .or_insert_with(|| cur_field(ch, "collapsed"));
                }
            }
        }
    }
}

fn merge_failed_override_edits(
    next: &mut OverrideWrite,
    failed_edits: BTreeMap<Snowflake, ChannelOverrideEdit>,
    failed_ch_rev: &BTreeMap<Snowflake, u64>,
    failed_field_rev: &BTreeMap<(Snowflake, &'static str), u64>,
) {
    use std::collections::btree_map::Entry;
    for (ch, old_edit) in failed_edits {
        match next.edits.entry(ch) {
            Entry::Vacant(slot) => {
                if let Some(&rev) = failed_ch_rev.get(&ch) {
                    next.attempted_ch_gw_rev.insert(ch, rev);
                }
                for field in ["muted", "mute_config", "message_notifications", "collapsed"] {
                    if let Some(&rev) = failed_field_rev.get(&(ch, field)) {
                        next.attempted_field_gw_rev.insert((ch, field), rev);
                    }
                }
                slot.insert(old_edit);
            }
            Entry::Occupied(mut slot) => match (slot.get_mut(), old_edit) {
                (ChannelOverrideEdit::Remove, _) => {}
                (ChannelOverrideEdit::Fields { reset_first, .. }, ChannelOverrideEdit::Remove) => {
                    *reset_first = true;
                    if let Some(&rev) = failed_ch_rev.get(&ch) {
                        next.attempted_ch_gw_rev.entry(ch).or_insert(rev);
                    }
                }
                (ChannelOverrideEdit::Fields { reset_first: true, .. }, ChannelOverrideEdit::Fields { .. }) => {}
                (
                    ChannelOverrideEdit::Fields {
                        reset_first: nr,
                        muted: nm,
                        mute_config: nmc,
                        message_notifications: nmn,
                        collapsed: nc,
                    },
                    ChannelOverrideEdit::Fields {
                        reset_first: or,
                        muted: om,
                        mute_config: omc,
                        message_notifications: omn,
                        collapsed: oc,
                    },
                ) => {
                    *nr = or;
                    if or && let Some(&rev) = failed_ch_rev.get(&ch) {
                        next.attempted_ch_gw_rev.entry(ch).or_insert(rev);
                    }
                    if nm.is_none() && om.is_some() {
                        *nm = om;
                        if let Some(&rev) = failed_field_rev.get(&(ch, "muted")) {
                            next.attempted_field_gw_rev.insert((ch, "muted"), rev);
                        }
                    }
                    if nmc.is_none() && omc.is_some() {
                        *nmc = omc;
                        if let Some(&rev) = failed_field_rev.get(&(ch, "mute_config")) {
                            next.attempted_field_gw_rev.insert((ch, "mute_config"), rev);
                        }
                    }
                    if nmn.is_none() && omn.is_some() {
                        *nmn = omn;
                        if let Some(&rev) = failed_field_rev.get(&(ch, "message_notifications")) {
                            next.attempted_field_gw_rev.insert((ch, "message_notifications"), rev);
                        }
                    }
                    if nc.is_none() && oc.is_some() {
                        *nc = oc;
                        if let Some(&rev) = failed_field_rev.get(&(ch, "collapsed")) {
                            next.attempted_field_gw_rev.insert((ch, "collapsed"), rev);
                        }
                    }
                }
            },
        }
    }
}

struct GuildFieldsInFlightGuard {
    map: Arc<std::sync::Mutex<BTreeMap<(Snowflake, String), usize>>>,
    guild_id: Snowflake,
    keys: Vec<String>,
}

impl GuildFieldsInFlightGuard {
    fn acquire(
        map: Arc<std::sync::Mutex<BTreeMap<(Snowflake, String), usize>>>,
        guild_id: Snowflake,
        keys: Vec<String>,
    ) -> Option<Self> {
        if keys.is_empty() {
            return None;
        }
        {
            let mut guard = lock(&map);
            for key in &keys {
                *guard.entry((guild_id, key.clone())).or_insert(0) += 1;
            }
        }
        Some(Self { map, guild_id, keys })
    }
}

impl Drop for GuildFieldsInFlightGuard {
    fn drop(&mut self) {
        let mut guard = lock(&self.map);
        for key in &self.keys {
            if let Some(count) = guard.get_mut(&(self.guild_id, key.clone())) {
                if *count <= 1 {
                    guard.remove(&(self.guild_id, key.clone()));
                } else {
                    *count -= 1;
                }
            }
        }
    }
}

struct GuildNonHideWriteGuard {
    state: Arc<std::sync::Mutex<ClientState>>,
    guild_id: Snowflake,
    expected_user: Option<Snowflake>,
    expected_ready_gen: u64,
    expected_guild_gen: u64,
    finished: bool,
}

impl GuildNonHideWriteGuard {
    fn acquire_locked(
        state: &mut ClientState,
        state_arc: Arc<std::sync::Mutex<ClientState>>,
        guild_id: Snowflake,
    ) -> Self {
        let expected_user = state.current_user_id();
        let expected_ready_gen = state.ready_generation();
        let expected_guild_gen = state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0);
        state.begin_non_hide_guild_write(guild_id);
        Self {
            state: state_arc,
            guild_id,
            expected_user,
            expected_ready_gen,
            expected_guild_gen,
            finished: false,
        }
    }

    fn finish(&mut self, state: &mut ClientState) {
        let _ = self.finish_with_http(state, None, None);
    }

    fn finish_with_http(&mut self, state: &mut ClientState, resp_ver: Option<i64>, http_snapshot: Option<&Value>) -> bool {
        if self.finished {
            return false;
        }
        self.finished = true;
        if state.current_user_id() == self.expected_user
            && state.ready_generation() == self.expected_ready_gen
            && state.guild_membership_gen.get(&self.guild_id).copied().unwrap_or(0) == self.expected_guild_gen
        {
            let claimed = resp_ver
                .is_some_and(|rv| state.claim_deferred_same_hide_gw_version(self.guild_id, rv, http_snapshot));
            state.end_non_hide_guild_write(self.guild_id);
            claimed
        } else {
            false
        }
    }
}

impl Drop for GuildNonHideWriteGuard {
    fn drop(&mut self) {
        if !self.finished {
            let state = self.state.clone();
            let mut guard = lock(&state);
            self.finish(&mut guard);
        }
    }
}

struct BulkHideWatchGuard {
    state: Arc<std::sync::Mutex<ClientState>>,
    expected_user: Option<Snowflake>,
    expected_ready_gen: u64,
}

impl BulkHideWatchGuard {
    fn acquire_locked(state: &mut ClientState, state_arc: Arc<std::sync::Mutex<ClientState>>) -> Self {
        let expected_user = state.current_user_id();
        let expected_ready_gen = state.ready_generation();
        state.begin_bulk_hide_watch();
        Self {
            state: state_arc,
            expected_user,
            expected_ready_gen,
        }
    }
}

impl Drop for BulkHideWatchGuard {
    fn drop(&mut self) {
        let mut guard = lock(&self.state);
        if guard.current_user_id() == self.expected_user && guard.ready_generation() == self.expected_ready_gen {
            guard.end_bulk_hide_watch();
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "pure reconciliation guard for aborted retries")]
fn should_record_aborted_bulk_guild_failure(
    state: &ClientState,
    guild_id: Snowflake,
    hide: bool,
    expected_guild_gen: u64,
    aborted_unavailable: bool,
    target_gw_rev: u64,
    target_vless_gw_rev: u64,
    target_base_ver: Option<i64>,
) -> bool {
    aborted_unavailable
        && (state.guilds.get(&guild_id).is_some_and(|g| !g.visiting)
            || state.unavailable_guilds.contains(&guild_id))
        && state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_guild_gen
        && !state.guild_hide_muted_gw_changed_since(guild_id, target_gw_rev, target_vless_gw_rev, target_base_ver)
        && (state.is_guild_hide_muted_optimistic(guild_id)
            || state.guild_confirmed_hides_muted_channels(guild_id) != hide)
}

fn pending_bulk_hide_target_scopes(
    state: &ClientState,
    guild_seq_map: &BTreeMap<Snowflake, u64>,
    base_targets: &[(Snowflake, u64, u64, u64, Option<i64>)],
    base_guild_hide_seq: &BTreeMap<Snowflake, u64>,
    hide: bool,
) -> Vec<(Snowflake, u64)> {
    base_targets
        .iter()
        .filter_map(
            |&(guild_id, expected_guild_gen, target_gw_rev, target_vless_gw_rev, target_base_ver)| {
                (state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_guild_gen
                    && !state.guild_hide_muted_gw_changed_since(
                        guild_id,
                        target_gw_rev,
                        target_vless_gw_rev,
                        target_base_ver,
                    )
                    && guild_seq_map.get(&guild_id).copied().unwrap_or(0)
                        == base_guild_hide_seq.get(&guild_id).copied().unwrap_or(0)
                    && (state.is_guild_hide_muted_optimistic(guild_id)
                        || state.guild_confirmed_hides_muted_channels(guild_id) != hide)
                    && (state.guilds.get(&guild_id).is_some_and(|g| !g.visiting)
                        || state.unavailable_guilds.contains(&guild_id)))
                .then_some((guild_id, expected_guild_gen))
            },
        )
        .collect()
}

fn in_flight_guild_fields(
    map: &Arc<std::sync::Mutex<BTreeMap<(Snowflake, String), usize>>>,
    guild_id: Option<Snowflake>,
) -> BTreeSet<String> {
    let Some(id) = guild_id else {
        return BTreeSet::new();
    };
    lock(map)
        .iter()
        .filter_map(|((g, k), &count)| (*g == id && count > 0).then(|| k.clone()))
        .collect()
}

fn snapshot_guild_field_gw_revs(s: &ClientState, guild_id: Option<Snowflake>) -> BTreeMap<String, u64> {
    s.guild_field_gw_rev
        .range((guild_id, String::new())..)
        .take_while(|((g, _), _)| *g == guild_id)
        .map(|((_, k), &rev)| (k.clone(), rev))
        .collect()
}

fn snapshot_guild_field_vless_gw_revs(s: &ClientState, guild_id: Option<Snowflake>) -> BTreeMap<String, u64> {
    s.guild_field_versionless_gw_rev
        .range((guild_id, String::new())..)
        .take_while(|((g, _), _)| *g == guild_id)
        .map(|((_, k), &rev)| (k.clone(), rev))
        .collect()
}

#[expect(clippy::too_many_arguments, reason = "explicit versionless vs versioned baseline maps")]
fn gw_moved_sibling_keys(
    s: &ClientState,
    guild_id: Option<Snowflake>,
    updated: &Value,
    base: &BTreeMap<String, u64>,
    base_vless: &BTreeMap<String, u64>,
    resp_strictly_newer: bool,
    out: &mut BTreeSet<String>,
) {
    let Some(obj) = updated.as_object() else {
        return;
    };
    for k in obj.keys() {
        let cur_vless = s
            .guild_field_versionless_gw_rev
            .get(&(guild_id, k.clone()))
            .copied()
            .unwrap_or(0);
        if cur_vless != base_vless.get(k).copied().unwrap_or(0) {
            out.insert(k.clone());
            continue;
        }
        if !resp_strictly_newer {
            let cur = s.guild_field_gw_rev.get(&(guild_id, k.clone())).copied().unwrap_or(0);
            if cur != base.get(k).copied().unwrap_or(0) {
                out.insert(k.clone());
            }
        }
    }
}

fn build_patch_from_edits(
    existing: Option<&UserGuildSettings>,
    edits: &BTreeMap<Snowflake, ChannelOverrideEdit>,
) -> GuildSettingsPatch {
    let mut patch_overrides = normalized_channel_overrides(existing);
    for (ch, edit) in edits {
        match edit {
            ChannelOverrideEdit::Remove => {
                patch_overrides.remove(&ch.to_string());
            }
            ChannelOverrideEdit::Fields {
                reset_first,
                muted,
                mute_config,
                message_notifications,
                collapsed,
            } => {
                let key = ch.to_string();
                let target = if *reset_first {
                    patch_overrides.insert(key.clone(), normalized_channel_override(&StoredChannelOverride::default()));
                    patch_overrides.get_mut(&key).expect("just inserted")
                } else {
                    patch_overrides
                        .entry(key)
                        .or_insert_with(|| normalized_channel_override(&StoredChannelOverride::default()))
                };
                if let Some(m) = muted {
                    target.muted = Some(*m);
                    target.mute_config = Some(if *m { mute_config.clone().flatten() } else { None });
                }
                if let Some(level) = message_notifications.filter(|&level| level <= INHERIT as u8) {
                    target.message_notifications = Some(level);
                }
                if let Some(c) = collapsed {
                    target.collapsed = Some(*c);
                }
            }
        }
    }
    GuildSettingsPatch {
        channel_overrides: Some((!patch_overrides.is_empty()).then_some(patch_overrides)),
        ..Default::default()
    }
}

fn apply_edits_to_raw_overrides(
    base: Option<&UserGuildSettings>,
    edits: &BTreeMap<Snowflake, ChannelOverrideEdit>,
    guild_id: Option<Snowflake>,
) -> UserGuildSettings {
    let mut merged = existing_channel_overrides(base.map(|s| &s.raw));
    for (ch, edit) in edits {
        let key = ch.to_string();
        match edit {
            ChannelOverrideEdit::Remove => {
                merged.remove(&key);
            }
            ChannelOverrideEdit::Fields {
                reset_first,
                muted,
                mute_config,
                message_notifications,
                collapsed,
            } => {
                let mut obj = if *reset_first {
                    Map::new()
                } else {
                    merged.get(&key).and_then(Value::as_object).cloned().unwrap_or_default()
                };
                obj.insert("channel_id".to_owned(), Value::String(key.clone()));
                if let Some(m) = muted {
                    obj.insert("muted".to_owned(), Value::Bool(*m));
                    let serialized = if *m {
                        mute_config.clone().flatten().map_or(Value::Null, |c| {
                            json!({
                                "end_time": c.end_time,
                                "selected_time_window": c.selected_time_window,
                            })
                        })
                    } else {
                        Value::Null
                    };
                    obj.insert("mute_config".to_owned(), serialized);
                } else {
                    obj.entry("muted".to_owned()).or_insert(Value::Bool(false));
                }
                if let Some(level) = message_notifications.filter(|&level| level <= INHERIT as u8) {
                    obj.insert("message_notifications".to_owned(), Value::from(level));
                }
                obj.entry("message_notifications".to_owned()).or_insert(Value::from(INHERIT));
                if let Some(c) = collapsed {
                    obj.insert("collapsed".to_owned(), Value::Bool(*c));
                } else {
                    obj.entry("collapsed".to_owned()).or_insert(Value::Bool(false));
                }
                merged.insert(key, Value::Object(obj));
            }
        }
    }
    UserGuildSettings::from_raw(json!({
        "guild_id": guild_id.map(|g| g.to_string()),
        "channel_overrides": Value::Object(merged),
    }))
}

fn effective_override_settings(
    state: &ClientState,
    writes: &BTreeMap<Option<Snowflake>, ChannelOverrideWrites>,
    guild_id: Option<Snowflake>,
    session: OverrideSessionKey,
) -> Option<UserGuildSettings> {
    let live_base = state
        .channel_overrides_confirmed
        .get(&guild_id)
        .or_else(|| state.guild_settings.get(&guild_id));
    if let Some(queue) = writes.get(&guild_id).filter(|q| q.session == session) {
        let mut combined = queue.pending.as_ref().map(|p| p.edits.clone()).unwrap_or_default();
        let cur_gw_rev = state.channel_overrides_gw_rev.get(&guild_id).copied().unwrap_or(0);
        if cur_gw_rev == queue.active_gw_rev {
            merge_override_edits(&mut combined, queue.active_edits.clone());
        }
        Some(apply_edits_to_raw_overrides(live_base, &combined, guild_id))
    } else {
        live_base.cloned()
    }
}

#[cfg(test)]
pub(crate) fn build_channel_mute_patch(
    existing: Option<&UserGuildSettings>,
    channel_id: Snowflake,
    muted: bool,
) -> GuildSettingsPatch {
    build_channel_override_patch(existing, channel_id, Some(muted), None)
}

/// Reverts only `channel_id` inside `channel_overrides` so concurrent gateway
/// updates to sibling channels or guild-wide settings are preserved.
#[cfg(test)]
pub(crate) fn apply_channel_mute_rollback(
    state: &mut ClientState,
    guild_id: Option<Snowflake>,
    channel_id: Snowflake,
    previous_entry: Option<Value>,
) {
    let current_raw = state.guild_settings.get(&guild_id).map(|s| &s.raw);
    let mut merged = existing_channel_overrides(current_raw);
    let key = channel_id.to_string();
    match previous_entry {
        Some(entry) => {
            merged.insert(key, entry);
        }
        None => {
            merged.remove(&key);
        }
    }
    state.apply_local_channel_overrides(guild_id, Value::Object(merged));
}

fn override_guild_still_valid(
    s: &ClientState,
    guild: Option<Snowflake>,
    expected_user: Option<Snowflake>,
    expected_scope_gen: u64,
) -> bool {
    s.current_user_id() == expected_user
        && match guild {
            Some(id) => {
                s.guild_membership_gen.get(&id).copied().unwrap_or(0) == expected_scope_gen
                    && (expected_scope_gen == 0
                        || s.guilds.contains_key(&id)
                        || s.unavailable_guilds.contains(&id))
            }
            None => s.ready_generation() == expected_scope_gen,
        }
}

fn clear_guild_patch_field(patch: &mut GuildSettingsPatch, key: &str) {
    match key {
        "message_notifications" => patch.message_notifications = None,
        "unread_badges" => patch.unread_badges = None,
        "muted" => patch.muted = None,
        "mute_config" => patch.mute_config = None,
        "suppress_everyone" => patch.suppress_everyone = None,
        "suppress_roles" => patch.suppress_roles = None,
        "channel_overrides" => patch.channel_overrides = None,
        _ => {}
    }
}

type OverrideSessionKey = (Option<Snowflake>, u64, u64);

struct OverrideWrite {
    #[allow(dead_code)]
    patch: GuildSettingsPatch,
    edits: BTreeMap<Snowflake, ChannelOverrideEdit>,
    attempted_ch_gw_rev: BTreeMap<Snowflake, u64>,
    attempted_field_gw_rev: BTreeMap<(Snowflake, &'static str), u64>,
    err_prefix: &'static str,
}

pub(super) struct ChannelOverrideWrites {
    session: OverrideSessionKey,
    // Combined with live `channel_overrides_confirmed` when `channel_overrides_gw_rev == active_gw_rev`.
    active_edits: BTreeMap<Snowflake, ChannelOverrideEdit>,
    active_gw_rev: u64,
    pending: Option<OverrideWrite>,
}

impl Backend {
    pub(crate) fn start_notification_probe(
        &self,
        guild: Snowflake,
        action: &str,
        overrides: Option<Value>,
    ) -> Option<tokio::sync::oneshot::Receiver<Result<Value, fluxer_client_core::rest::RestError>>> {
        use fluxer_client_core::rest::RestError;
        let state = self.state();
        let me = state.current_user_id()?;
        if !super::moderation::is_lane_test_account(&state.users.get(&me)?.username) || state.guilds.get(&guild)?.owner_id != Some(me) {
            return None;
        }
        drop(state);
        let rest = self.rest.clone();
        let action = action.to_owned();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let result = match action.as_str() {
                "guild" | "dm" => {
                    let scope = (action == "guild").then_some(guild);
                    rest.probe_notification_overrides(scope, overrides).await
                }
                "guild_channels" => rest.get_guild_channels(guild).await,
                "create_forum_fixture" => rest.probe_create_notification_forum(guild).await,
                "dm_channels" => rest.get_private_channels().await,
                _ => Err(RestError::InvalidArgument("notification probe action")),
            };
            let _ = tx.send(result);
        });
        Some(rx)
    }

    pub(crate) fn channel_override_write_pending(&self, guild: Option<Snowflake>) -> bool {
        lock(&self.channel_override_writes).contains_key(&guild)
    }

    fn override_session_key(&self, state: &ClientState, guild: Option<Snowflake>) -> OverrideSessionKey {
        let scope_gen = match guild {
            Some(id) => state.guild_membership_gen.get(&id).copied().unwrap_or(0),
            None => state.ready_generation(),
        };
        (state.current_user_id(), self.rest.token_generation(), scope_gen)
    }

    // Called under the client state lock so optimistic edits and enqueue order agree.
    fn enqueue_channel_override(
        &self,
        state: &ClientState,
        guild: Option<Snowflake>,
        mut write: OverrideWrite,
    ) {
        #[cfg(test)]
        super::lock_sent(&self.sent_guild_settings).push((guild, write.patch.clone()));
        let session = self.override_session_key(state, guild);
        let active_gw_rev = state.channel_overrides_gw_rev.get(&guild).copied().unwrap_or(0);
        {
            use std::collections::btree_map::Entry;
            match lock(&self.channel_override_writes).entry(guild) {
                Entry::Occupied(mut entry) if entry.get().session == session => {
                    let queue = entry.get_mut();
                    if let Some(pending) = queue.pending.take() {
                        merge_override_edits(&mut write.edits, pending.edits);
                    }
                    queue.pending = Some(write);
                    return;
                }
                Entry::Occupied(mut entry) => {
                    *entry.get_mut() = ChannelOverrideWrites {
                        session,
                        active_edits: write.edits.clone(),
                        active_gw_rev,
                        pending: None,
                    };
                }
                Entry::Vacant(entry) => {
                    entry.insert(ChannelOverrideWrites {
                        session,
                        active_edits: write.edits.clone(),
                        active_gw_rev,
                        pending: None,
                    });
                }
            }
        }
        let (expected_user, expected_token_gen, expected_guild_gen) = session;
        let expected_ready_gen = state.ready_generation();
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let writes = self.channel_override_writes.clone();
        let guild_write_locks = self.guild_write_locks.clone();
        let guild_settings_in_flight = self.guild_settings_in_flight.clone();
        let closed = self.closed.clone();
        let remove_if_same_session = move || {
            let mut map = lock(&writes);
            if map.get(&guild).is_some_and(|queue| queue.session == session) {
                map.remove(&guild);
            }
        };
        let should_send = {
            let closed = closed.clone();
            let rest = rest.clone();
            let state = state.clone();
            move || -> bool {
                !closed.load(Ordering::Acquire)
                    && rest.token_generation() == expected_token_gen
                    && override_guild_still_valid(&lock(&state), guild, expected_user, expected_guild_gen)
            }
        };
        let writes = self.channel_override_writes.clone();
        self.runtime.spawn(async move {
            loop {
                if closed.load(Ordering::Acquire) {
                    remove_if_same_session();
                    break;
                }
                let guild_lock = guild_write_lock_for(&guild_write_locks, guild);
                let _guild_guard = guild_lock.lock().await;
                if !should_send() {
                    remove_if_same_session();
                    break;
                }
                let mut non_hide_guard = guild.map(|gid| {
                    let mut st = lock(&state);
                    GuildNonHideWriteGuard::acquire_locked(&mut st, state.clone(), gid)
                });
                let attempt_gw_rev = AtomicU64::new(0);
                let attempt_co_vless_gw_rev = AtomicU64::new(0);
                let attempt_hide_gw_rev = AtomicU64::new(0);
                let attempt_hide_vless_gw_rev = AtomicU64::new(0);
                let attempt_base_ver = std::sync::Mutex::new(None::<i64>);
                let attempt_ch_gw_rev = std::sync::Mutex::new(BTreeMap::<Snowflake, u64>::new());
                let attempt_field_gw_rev = std::sync::Mutex::new(BTreeMap::<(Snowflake, &'static str), u64>::new());
                let attempt_sibling_field_gw_rev = std::sync::Mutex::new(BTreeMap::<String, u64>::new());
                let attempt_sibling_field_vless_revs = std::sync::Mutex::new(BTreeMap::<String, u64>::new());
                let attempt_edits = std::sync::Mutex::new((
                    write.edits.clone(),
                    write.attempted_ch_gw_rev.clone(),
                    write.attempted_field_gw_rev.clone(),
                ));
                let sent_edits = std::sync::Mutex::new(BTreeMap::<Snowflake, ChannelOverrideEdit>::new());
                let sent_overrides = std::sync::Mutex::new(Map::<String, Value>::new());
                let all_superseded = AtomicBool::new(false);
                let should_send_attempt = || -> bool {
                    if !should_send() {
                        return false;
                    }
                    let s = lock(&state);
                    let has_remaining = {
                        let att = lock(&attempt_edits);
                        !prune_edits_by_attempted_revs(&s, guild, &att.0, &att.1, &att.2).is_empty()
                    };
                    if !has_remaining {
                        all_superseded.store(true, Ordering::Release);
                    }
                    has_remaining
                };
                let build_patch = || -> Result<Vec<u8>, fluxer_client_core::rest::RestError> {
                    if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                        return Err(fluxer_client_core::rest::RestError::NotAuthenticated);
                    }
                    let s = lock(&state);
                    if !override_guild_still_valid(&s, guild, expected_user, expected_guild_gen) {
                        return Err(fluxer_client_core::rest::RestError::NotAuthenticated);
                    }
                    let pruned = {
                        let mut att = lock(&attempt_edits);
                        let pruned = prune_edits_by_attempted_revs(&s, guild, &att.0, &att.1, &att.2);
                        if pruned.is_empty() {
                            all_superseded.store(true, Ordering::Release);
                            return Err(fluxer_client_core::rest::RestError::NotAuthenticated);
                        }
                        att.0 = pruned.clone();
                        let (_, ref mut att_ch, ref mut att_field) = *att;
                        stamp_attempted_revs(&s, guild, &pruned, att_ch, att_field);
                        pruned
                    };
                    let gw_rev = s.channel_overrides_gw_rev.get(&guild).copied().unwrap_or(0);
                    let co_vless_gw_rev = s.channel_overrides_versionless_gw_rev.get(&guild).copied().unwrap_or(0);
                    let hide_gw_rev = guild
                        .and_then(|id| s.guild_hide_muted_gw_rev.get(&id).copied())
                        .unwrap_or(0);
                    let hide_vless_gw_rev = guild
                        .and_then(|id| s.guild_hide_muted_versionless_gw_rev.get(&id).copied())
                        .unwrap_or(0);
                    let base_ver = s.guild_settings_version.get(&guild).copied();
                    let sibling_field_revs = snapshot_guild_field_gw_revs(&s, guild);
                    let sibling_field_vless_revs = snapshot_guild_field_vless_gw_revs(&s, guild);
                    let mut ch_revs = BTreeMap::new();
                    let mut field_revs = BTreeMap::new();
                    for &ch in pruned.keys() {
                        ch_revs.insert(ch, s.channel_override_gw_rev.get(&(guild, ch)).copied().unwrap_or(0));
                        for field in [
                            "muted",
                            "mute_config",
                            "message_notifications",
                            "collapsed",
                            "unread_badges",
                            "flags",
                        ] {
                            field_revs.insert(
                                (ch, field),
                                s.channel_override_field_gw_rev
                                    .get(&(guild, ch, field))
                                    .copied()
                                    .unwrap_or(0),
                            );
                        }
                    }
                    let patch = build_patch_from_edits(s.channel_overrides_confirmed.get(&guild), &pruned);
                    let bytes = fluxer_client_core::rest::serialize_guild_settings_patch(&patch)?;
                    let sent_raw = apply_edits_to_raw_overrides(s.channel_overrides_confirmed.get(&guild), &pruned, guild);
                    let sent_raw_map = existing_channel_overrides(Some(&sent_raw.raw));
                    attempt_gw_rev.store(gw_rev, Ordering::Release);
                    attempt_co_vless_gw_rev.store(co_vless_gw_rev, Ordering::Release);
                    attempt_hide_gw_rev.store(hide_gw_rev, Ordering::Release);
                    attempt_hide_vless_gw_rev.store(hide_vless_gw_rev, Ordering::Release);
                    *lock(&attempt_base_ver) = base_ver;
                    *lock(&attempt_ch_gw_rev) = ch_revs;
                    *lock(&attempt_field_gw_rev) = field_revs;
                    *lock(&attempt_sibling_field_gw_rev) = sibling_field_revs;
                    *lock(&attempt_sibling_field_vless_revs) = sibling_field_vless_revs;
                    *lock(&sent_edits) = pruned;
                    *lock(&sent_overrides) = sent_raw_map;
                    if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                        return Err(fluxer_client_core::rest::RestError::NotAuthenticated);
                    }
                    Ok(bytes)
                };
                let result = match guild {
                    Some(id) => {
                        rest.update_guild_settings_dynamic(
                            &id.to_string(),
                            expected_token_gen,
                            true,
                            Some(&should_send_attempt),
                            &build_patch,
                        )
                        .await
                    }
                    None => {
                        rest.update_dm_settings_dynamic(expected_token_gen, true, Some(&should_send_attempt), &build_patch)
                            .await
                    }
                };
                if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                    remove_if_same_session();
                    break;
                }
                let sent_gw_rev = attempt_gw_rev.load(Ordering::Acquire);
                let sent_co_vless_gw_rev = attempt_co_vless_gw_rev.load(Ordering::Acquire);
                let sent_hide_gw_rev = attempt_hide_gw_rev.load(Ordering::Acquire);
                let sent_hide_vless_gw_rev = attempt_hide_vless_gw_rev.load(Ordering::Acquire);
                let sent_base_ver = *lock(&attempt_base_ver);
                let sent_ch_gw_rev = lock(&attempt_ch_gw_rev).clone();
                let sent_field_gw_rev = lock(&attempt_field_gw_rev).clone();
                let sent_sibling_field_gw_rev = lock(&attempt_sibling_field_gw_rev).clone();
                let sent_sibling_field_vless_revs = lock(&attempt_sibling_field_vless_revs).clone();
                let sent_edits_map = lock(&sent_edits).clone();
                let sent_overrides_map = lock(&sent_overrides).clone();
                let mut state = lock(&state);
                if closed.load(Ordering::Acquire)
                    || rest.token_generation() != expected_token_gen
                    || !override_guild_still_valid(&state, guild, expected_user, expected_guild_gen)
                {
                    if let Some(g) = non_hide_guard.as_mut() {
                        g.finish(&mut state);
                    }
                    remove_if_same_session();
                    break;
                }
                let mut writes = lock(&writes);
                if writes.get(&guild).is_none_or(|queue| queue.session != session) {
                    if let Some(g) = non_hide_guard.as_mut() {
                        g.finish(&mut state);
                    }
                    break;
                }
                if all_superseded.load(Ordering::Acquire) {
                    if let Some(next) = writes.get_mut(&guild).and_then(|queue| queue.pending.take()) {
                        let next_gw_rev = state.channel_overrides_gw_rev.get(&guild).copied().unwrap_or(0);
                        if let Some(queue) = writes.get_mut(&guild) {
                            queue.active_edits = next.edits.clone();
                            queue.active_gw_rev = next_gw_rev;
                        }
                        if let Some(g) = non_hide_guard.as_mut() {
                            g.finish(&mut state);
                        }
                        drop(writes);
                        drop(state);
                        write = next;
                        continue;
                    }
                    writes.remove(&guild);
                    let confirmed_raw = state.confirmed_channel_overrides_raw(guild);
                    state.apply_local_channel_overrides(guild, confirmed_raw);
                    if let Some(g) = non_hide_guard.as_mut() {
                        g.finish(&mut state);
                    }
                    drop(writes);
                    drop(state);
                    let _ = events.send(UiEvent::StateChanged);
                    break;
                }
                let mut sibling_changed = false;
                if let Ok(ref updated) = result {
                    let resp_ver = updated.get("version").and_then(Value::as_i64);
                    let claimed_deferred = non_hide_guard
                        .as_mut()
                        .is_some_and(|g| g.finish_with_http(&mut state, resp_ver, Some(updated)));
                    let known_co_ver = state.channel_overrides_version.get(&guild).copied();
                    let known_row_ver = state.guild_settings_version.get(&guild).copied();
                    let known_ver = match (known_co_ver, known_row_ver) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                    let resp_stale_ver = matches!((resp_ver, known_ver), (Some(rv), Some(kv)) if rv < kv);
                    let resp_strictly_newer = matches!((resp_ver, known_ver), (Some(rv), Some(kv)) if rv > kv);
                    if !resp_stale_ver {
                        let cur_gw_rev = state.channel_overrides_gw_rev.get(&guild).copied().unwrap_or(0);
                        let co_strictly_newer = resp_strictly_newer
                            && state
                                .channel_overrides_versionless_gw_rev
                                .get(&guild)
                                .copied()
                                .unwrap_or(0)
                                == sent_co_vless_gw_rev;
                        let hide_strictly_newer = resp_strictly_newer
                            && guild.is_some_and(|id| {
                                state
                                    .guild_hide_muted_versionless_gw_rev
                                    .get(&id)
                                    .copied()
                                    .unwrap_or(0)
                                    == sent_hide_vless_gw_rev
                            });
                        if let Some(overrides) = updated.get("channel_overrides") {
                            if cur_gw_rev == sent_gw_rev || co_strictly_newer {
                                state.confirm_channel_overrides(guild, overrides.clone(), resp_ver);
                                if resp_ver.is_none() {
                                    state.record_http_channel_overrides_echo(guild, None, sent_base_ver);
                                }
                                if let Some(rv) = resp_ver {
                                    let in_flight_other = in_flight_guild_fields(&guild_settings_in_flight, guild);
                                    let sync_hide = guild.is_some_and(|id| {
                                        !state.guild_hide_muted_gw_changed_since(
                                            id,
                                            sent_hide_gw_rev,
                                            sent_hide_vless_gw_rev,
                                            sent_base_ver,
                                        ) || hide_strictly_newer
                                    });
                                    let mut skip_other = BTreeSet::new();
                                    gw_moved_sibling_keys(
                                        &state,
                                        guild,
                                        updated,
                                        &sent_sibling_field_gw_rev,
                                        &sent_sibling_field_vless_revs,
                                        resp_strictly_newer,
                                        &mut skip_other,
                                    );
                                    sibling_changed = state.sync_sibling_guild_settings_from_http(
                                        guild,
                                        updated,
                                        rv,
                                        false,
                                        false,
                                        sync_hide,
                                        true,
                                        &skip_other,
                                        &in_flight_other,
                                        claimed_deferred,
                                    );
                                    if !sync_hide
                                        && let Some(id) = guild
                                        && let Some(h) = updated.get("hide_muted_channels").and_then(Value::as_bool)
                                    {
                                        state.record_rejected_guild_hide_muted_version(id, rv, h);
                                    }
                                }
                            } else {
                                let updated_map = existing_channel_overrides(Some(updated));
                                let field_unchanged = |state: &ClientState, ch: Snowflake, field: &'static str| -> bool {
                                    state
                                        .channel_override_field_gw_rev
                                        .get(&(guild, ch, field))
                                        .copied()
                                        .unwrap_or(0)
                                        == sent_field_gw_rev.get(&(ch, field)).copied().unwrap_or(0)
                                };
                                let mut any_confirmed = false;
                                for (&ch, edit) in &sent_edits_map {
                                    match edit {
                                        ChannelOverrideEdit::Remove => {
                                            if state.channel_override_gw_rev.get(&(guild, ch)).copied().unwrap_or(0)
                                                == sent_ch_gw_rev.get(&ch).copied().unwrap_or(0)
                                            {
                                                state.confirm_channel_override_entries(
                                                    guild,
                                                    &BTreeMap::from([(ch, updated_map.get(&ch.to_string()).cloned())]),
                                                );
                                                any_confirmed = true;
                                            }
                                        }
                                        ChannelOverrideEdit::Fields {
                                            reset_first,
                                            muted,
                                            message_notifications,
                                            collapsed,
                                            ..
                                        } => {
                                            let Some(uobj) = updated_map.get(&ch.to_string()).and_then(Value::as_object) else {
                                                continue;
                                            };
                                            let mut fields_to_confirm = BTreeMap::new();
                                            if (muted.is_some() || *reset_first)
                                                && field_unchanged(&state, ch, "muted")
                                                && field_unchanged(&state, ch, "mute_config")
                                            {
                                                if let Some(v) = uobj.get("muted") {
                                                    fields_to_confirm.insert("muted".to_owned(), Some(v.clone()));
                                                }
                                                fields_to_confirm.insert(
                                                    "mute_config".to_owned(),
                                                    Some(uobj.get("mute_config").cloned().unwrap_or(Value::Null)),
                                                );
                                            }
                                            if (message_notifications.is_some() || *reset_first)
                                                && field_unchanged(&state, ch, "message_notifications")
                                                && let Some(v) = uobj.get("message_notifications")
                                            {
                                                fields_to_confirm.insert("message_notifications".to_owned(), Some(v.clone()));
                                            }
                                            if (collapsed.is_some() || *reset_first)
                                                && field_unchanged(&state, ch, "collapsed")
                                                && let Some(v) = uobj.get("collapsed")
                                            {
                                                fields_to_confirm.insert("collapsed".to_owned(), Some(v.clone()));
                                            }
                                            if *reset_first {
                                                if field_unchanged(&state, ch, "unread_badges") {
                                                    fields_to_confirm.insert(
                                                        "unread_badges".to_owned(),
                                                        Some(uobj.get("unread_badges").cloned().unwrap_or(Value::Null)),
                                                    );
                                                }
                                                if field_unchanged(&state, ch, "flags") {
                                                    fields_to_confirm.insert("flags".to_owned(), uobj.get("flags").cloned());
                                                }
                                            }
                                            if !fields_to_confirm.is_empty() {
                                                state.confirm_channel_override_fields(guild, ch, &fields_to_confirm);
                                                any_confirmed = true;
                                            }
                                        }
                                    }
                                }
                                if any_confirmed {
                                    state.record_http_channel_overrides_echo(guild, resp_ver, sent_base_ver);
                                }
                                if let Some(rv) = resp_ver {
                                    state.record_channel_overrides_version(guild, rv);
                                    let in_flight_other = in_flight_guild_fields(&guild_settings_in_flight, guild);
                                    let sync_hide = guild.is_some_and(|id| {
                                        !state.guild_hide_muted_gw_changed_since(
                                            id,
                                            sent_hide_gw_rev,
                                            sent_hide_vless_gw_rev,
                                            sent_base_ver,
                                        ) || hide_strictly_newer
                                    });
                                    let mut skip_other = BTreeSet::new();
                                    gw_moved_sibling_keys(
                                        &state,
                                        guild,
                                        updated,
                                        &sent_sibling_field_gw_rev,
                                        &sent_sibling_field_vless_revs,
                                        resp_strictly_newer,
                                        &mut skip_other,
                                    );
                                    sibling_changed = state.sync_sibling_guild_settings_from_http(
                                        guild,
                                        updated,
                                        rv,
                                        false,
                                        false,
                                        sync_hide,
                                        true,
                                        &skip_other,
                                        &in_flight_other,
                                        claimed_deferred,
                                    );
                                    if !sync_hide
                                        && let Some(id) = guild
                                        && let Some(h) = updated.get("hide_muted_channels").and_then(Value::as_bool)
                                    {
                                        state.record_rejected_guild_hide_muted_version(id, rv, h);
                                    }
                                }
                            }
                        } else {
                            let mut any_confirmed = false;
                            let field_unchanged = |state: &ClientState, ch: Snowflake, field: &'static str| -> bool {
                                co_strictly_newer
                                    || state
                                        .channel_override_field_gw_rev
                                        .get(&(guild, ch, field))
                                        .copied()
                                        .unwrap_or(0)
                                        == sent_field_gw_rev.get(&(ch, field)).copied().unwrap_or(0)
                            };
                            for (&ch, edit) in &sent_edits_map {
                                match edit {
                                    ChannelOverrideEdit::Remove => {
                                        if co_strictly_newer
                                            || state.channel_override_gw_rev.get(&(guild, ch)).copied().unwrap_or(0)
                                                == sent_ch_gw_rev.get(&ch).copied().unwrap_or(0)
                                        {
                                            state.confirm_channel_override_entries(
                                                guild,
                                                &BTreeMap::from([(ch, None)]),
                                            );
                                            any_confirmed = true;
                                        }
                                    }
                                    ChannelOverrideEdit::Fields {
                                        reset_first,
                                        muted,
                                        message_notifications,
                                        collapsed,
                                        ..
                                    } => {
                                        let Some(uobj) = sent_overrides_map.get(&ch.to_string()).and_then(Value::as_object) else {
                                            continue;
                                        };
                                        let ch_unchanged = co_strictly_newer
                                            || state.channel_override_gw_rev.get(&(guild, ch)).copied().unwrap_or(0)
                                                == sent_ch_gw_rev.get(&ch).copied().unwrap_or(0);
                                        let has_confirmed_entry = existing_channel_overrides(
                                            state.channel_overrides_confirmed.get(&guild).map(|s| &s.raw),
                                        )
                                        .contains_key(&ch.to_string());
                                        if ch_unchanged && (*reset_first || !has_confirmed_entry) {
                                            state.confirm_channel_override_entries(
                                                guild,
                                                &BTreeMap::from([(ch, Some(Value::Object(uobj.clone())))]),
                                            );
                                            any_confirmed = true;
                                            continue;
                                        }
                                        let mut fields_to_confirm = BTreeMap::new();
                                        if (muted.is_some() || *reset_first)
                                            && field_unchanged(&state, ch, "muted")
                                            && field_unchanged(&state, ch, "mute_config")
                                        {
                                            if let Some(v) = uobj.get("muted") {
                                                fields_to_confirm.insert("muted".to_owned(), Some(v.clone()));
                                            }
                                            fields_to_confirm.insert(
                                                "mute_config".to_owned(),
                                                Some(uobj.get("mute_config").cloned().unwrap_or(Value::Null)),
                                            );
                                        }
                                        if (message_notifications.is_some() || *reset_first)
                                            && field_unchanged(&state, ch, "message_notifications")
                                            && let Some(v) = uobj.get("message_notifications")
                                        {
                                            fields_to_confirm.insert("message_notifications".to_owned(), Some(v.clone()));
                                        }
                                        if (collapsed.is_some() || *reset_first)
                                            && field_unchanged(&state, ch, "collapsed")
                                            && let Some(v) = uobj.get("collapsed")
                                        {
                                            fields_to_confirm.insert("collapsed".to_owned(), Some(v.clone()));
                                        }
                                        if *reset_first {
                                            if field_unchanged(&state, ch, "unread_badges") {
                                                fields_to_confirm.insert("unread_badges".to_owned(), None);
                                            }
                                            if field_unchanged(&state, ch, "flags") {
                                                fields_to_confirm.insert("flags".to_owned(), None);
                                            }
                                        }
                                        if !fields_to_confirm.is_empty() {
                                            state.confirm_channel_override_fields(guild, ch, &fields_to_confirm);
                                            any_confirmed = true;
                                        }
                                    }
                                }
                            }
                            if any_confirmed {
                                state.record_http_channel_overrides_echo(guild, resp_ver, sent_base_ver);
                            }
                            if let Some(rv) = resp_ver {
                                state.record_channel_overrides_version(guild, rv);
                                let in_flight_other = in_flight_guild_fields(&guild_settings_in_flight, guild);
                                let sync_hide = guild.is_some_and(|id| {
                                    !state.guild_hide_muted_gw_changed_since(
                                        id,
                                        sent_hide_gw_rev,
                                        sent_hide_vless_gw_rev,
                                        sent_base_ver,
                                    ) || hide_strictly_newer
                                });
                                let mut skip_other = BTreeSet::new();
                                gw_moved_sibling_keys(
                                    &state,
                                    guild,
                                    updated,
                                    &sent_sibling_field_gw_rev,
                                    &sent_sibling_field_vless_revs,
                                    resp_strictly_newer,
                                    &mut skip_other,
                                );
                                sibling_changed = state.sync_sibling_guild_settings_from_http(
                                    guild,
                                    updated,
                                    rv,
                                    false,
                                    false,
                                    sync_hide,
                                    true,
                                    &skip_other,
                                    &in_flight_other,
                                    claimed_deferred,
                                );
                                if !sync_hide
                                    && let Some(id) = guild
                                    && let Some(h) = updated.get("hide_muted_channels").and_then(Value::as_bool)
                                {
                                    state.record_rejected_guild_hide_muted_version(id, rv, h);
                                }
                            }
                        }
                    }
                }
                if let Some(g) = non_hide_guard.as_mut() {
                    g.finish(&mut state);
                }
                if let Some(mut next) = writes.get_mut(&guild).and_then(|queue| queue.pending.take()) {
                    if result.is_err() {
                        // Retry unconfirmed edits from the failed write while preserving attempted GW baselines
                        // so subsequent 429 retries cannot resurrect Gateway-superseded edits.
                        let (cur_edits, cur_att_ch, cur_att_field) = {
                            let att = lock(&attempt_edits);
                            (att.0.clone(), att.1.clone(), att.2.clone())
                        };
                        let pruned_edits = prune_edits_by_attempted_revs(
                            &state,
                            guild,
                            &cur_edits,
                            &cur_att_ch,
                            &cur_att_field,
                        );
                        merge_failed_override_edits(&mut next, pruned_edits, &cur_att_ch, &cur_att_field);
                    }
                    let next_gw_rev = state.channel_overrides_gw_rev.get(&guild).copied().unwrap_or(0);
                    if let Some(queue) = writes.get_mut(&guild) {
                        queue.active_edits = next.edits.clone();
                        queue.active_gw_rev = next_gw_rev;
                    }
                    drop(writes);
                    drop(state);
                    if sibling_changed {
                        let _ = events.send(UiEvent::StateChanged);
                    }
                    write = next;
                    continue;
                }
                writes.remove(&guild);
                match result {
                    Ok(_) => {
                        let confirmed_raw = state.confirmed_channel_overrides_raw(guild);
                        state.apply_local_channel_overrides(guild, confirmed_raw);
                    }
                    Err(err) => {
                        let confirmed_raw = state.confirmed_channel_overrides_raw(guild);
                        state.apply_local_channel_overrides(guild, confirmed_raw);
                        let _ = events.send(UiEvent::SessionActionFailed {
                            user_id: expected_user,
                            ready_gen: expected_ready_gen,
                            guild_scopes: guild.map(|gid| (gid, expected_guild_gen)).into_iter().collect(),
                            error: format!("{}: {err}", write.err_prefix),
                        });
                    }
                }
                let _ = events.send(UiEvent::StateChanged);
                break;
            }
        });
    }

    /// Updates the synced `favoriteGifs.saveAsSavedMedia` flag in the shared `favoriteGifs` bundle.
    pub fn set_favorite_gifs_save_as_saved_media(&self, enabled: bool) {
        self.queue_favorite_gifs_edit(FavoriteGifEdit::SetSaveAsSavedMedia(enabled));
    }

    /// Adds a URL-only favorite GIF to the synced `favoriteGifs` bundle (serialized with other bundle writes).
    pub fn add_favorite_gif(&self, entry: FavoriteGifEntry) {
        self.queue_favorite_gifs_edit(FavoriteGifEdit::Add(entry));
    }

    /// Removes a URL-only favorite GIF from the synced `favoriteGifs` bundle.
    pub fn remove_favorite_gif(&self, url: String) {
        self.queue_favorite_gifs_edit(FavoriteGifEdit::Remove(url));
    }

    /// Returns true while any serialized synced-preferences update is queued or in flight.
    pub fn synced_preferences_in_flight(&self) -> bool {
        self.synced_preferences_in_flight.load(Ordering::Acquire) > 0
    }

    /// Builds and sends a synced-preferences patch while holding the shared write lock, so the
    /// payload always derives from the latest server-confirmed snapshot (no stale CAS base hash).
    /// On HTTP `409 Conflict`, refetches `/users/@me/settings`, updates the local snapshot, and
    /// retries building and sending the patch up to `MAX_SYNCED_PREFERENCES_CONFLICT_RETRIES` times.
    pub fn update_synced_preferences<F>(&self, build: F)
    where
        F: Fn(&Value) -> Option<UserSettingsPatch> + Send + 'static,
    {
        self.spawn_synced_preferences_update(build, None);
    }

    /// Queues a read-modify-write of the `favoriteGifs` synced preference bundle. The lock is held
    /// across building the payload from the latest server-confirmed snapshot, the PATCH, and local
    /// snapshot application so rapid stars/removals never reuse a stale CAS base hash.
    fn queue_favorite_gifs_edit(&self, edit: FavoriteGifEdit) {
        let completion_url = match &edit {
            FavoriteGifEdit::Add(entry) => Some(entry.url.clone()),
            FavoriteGifEdit::Remove(url) => Some(url.clone()),
            FavoriteGifEdit::SetSaveAsSavedMedia(_) => None,
        };
        self.spawn_synced_preferences_update(
            move |raw| match &edit {
                FavoriteGifEdit::SetSaveAsSavedMedia(enabled) => {
                    UserSettingsPatch::with_favorite_gifs_save_as_saved_media(raw, *enabled)
                }
                FavoriteGifEdit::Add(entry) => UserSettingsPatch::with_favorite_gif_added(raw, entry),
                FavoriteGifEdit::Remove(url) => UserSettingsPatch::with_favorite_gif_removed(raw, url),
            },
            completion_url,
        );
    }

    fn spawn_synced_preferences_update<F>(&self, build: F, completion_url: Option<String>)
    where
        F: Fn(&Value) -> Option<UserSettingsPatch> + Send + 'static,
    {
        const MAX_SYNCED_PREFERENCES_CONFLICT_RETRIES: usize = 3;
        struct SyncedPrefsInFlightGuard {
            counter: Arc<std::sync::atomic::AtomicUsize>,
            closed: Arc<AtomicBool>,
            events: tokio::sync::mpsc::UnboundedSender<UiEvent>,
        }
        impl Drop for SyncedPrefsInFlightGuard {
            fn drop(&mut self) {
                if self.counter.fetch_sub(1, Ordering::AcqRel) == 1 && !self.closed.load(Ordering::Acquire) {
                    let _ = self.events.send(UiEvent::StateChanged);
                }
            }
        }
        let expected_token_gen = self.rest.token_generation();
        let (expected_user, expected_ready_gen) = {
            let state = self.state();
            (state.current_user_id(), state.ready_generation())
        };
        let Some(expected_user) = expected_user else { return };
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let closed = self.closed.clone();
        let write_queue_tail = self.synced_preferences_queue_tail.clone();
        self.synced_preferences_in_flight.fetch_add(1, Ordering::AcqRel);
        let _in_flight = SyncedPrefsInFlightGuard {
            counter: self.synced_preferences_in_flight.clone(),
            closed: closed.clone(),
            events: events.clone(),
        };
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let prev_done = lock(&write_queue_tail).replace(done_rx);
        #[cfg(test)]
        let sent_settings = self.sent_settings.clone();
        self.runtime.spawn(async move {
            // Drop order: `_in_flight` drops first (after `state` is unlocked), then `_done_tx`
            // wakes the next queued task so submission order is preserved strictly FIFO.
            let _done_tx = done_tx;
            let _in_flight = _in_flight;
            if let Some(prev) = prev_done {
                let _ = prev.await;
            }
            for attempt in 0..=MAX_SYNCED_PREFERENCES_CONFLICT_RETRIES {
                if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                    return;
                }
                let (previous, patch) = {
                    let st = lock(&state);
                    if st.current_user_id() != Some(expected_user) || st.ready_generation() != expected_ready_gen {
                        return;
                    }
                    let previous = st.user_settings.raw.get("synced_preferences").cloned();
                    (previous, build(&st.user_settings.raw))
                };
                let Some(patch) = patch else {
                    if let Some(url) = completion_url {
                        let _ = events.send(UiEvent::FavoriteGifsEdited { url: Some(url), error: None });
                    }
                    return;
                };
                #[cfg(test)]
                super::lock_sent(&sent_settings).push(patch.clone());
                let should_send = || {
                    !closed.load(Ordering::Acquire) && rest.token_generation() == expected_token_gen
                };
                match rest
                    .update_user_settings_guarded(&patch, expected_token_gen, Some(&should_send))
                    .await
                {
                    Ok(response) => {
                        if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                            return;
                        }
                        let mut st = lock(&state);
                        if st.current_user_id() != Some(expected_user) || st.ready_generation() != expected_ready_gen {
                            return;
                        }
                        let mut changed = false;
                        if st.user_settings.raw.get("synced_preferences") == previous.as_ref()
                            && let Some(snapshot) = response.get("synced_preferences")
                        {
                            st.confirm_synced_preferences_from_http(snapshot, true);
                            changed = true;
                        }
                        drop(st);
                        if let Some(url) = completion_url {
                            let _ = events.send(UiEvent::FavoriteGifsEdited { url: Some(url), error: None });
                        }
                        if changed {
                            let _ = events.send(UiEvent::StateChanged);
                        }
                        return;
                    }
                    Err(err) if err.status() == Some(409) && attempt < MAX_SYNCED_PREFERENCES_CONFLICT_RETRIES => {
                        let gw_rev_before = {
                            let st = lock(&state);
                            if st.current_user_id() != Some(expected_user)
                                || st.ready_generation() != expected_ready_gen
                            {
                                return;
                            }
                            st.synced_preferences_gw_rev
                        };
                        let refetch = rest
                            .get_user_settings_guarded(expected_token_gen, Some(&should_send))
                            .await;
                        if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                            return;
                        }
                        match refetch {
                            Ok(fetched) => {
                                let mut st = lock(&state);
                                if st.current_user_id() != Some(expected_user)
                                    || st.ready_generation() != expected_ready_gen
                                {
                                    return;
                                }
                                if st.synced_preferences_gw_rev != gw_rev_before {
                                    // A newer Gateway snapshot arrived while the GET was in flight;
                                    // retry from that newer state instead of overwriting it.
                                    drop(st);
                                    continue;
                                }
                                if let Some(snapshot) = fetched.get("synced_preferences") {
                                    st.confirm_synced_preferences_from_http(snapshot, false);
                                    drop(st);
                                    let _ = events.send(UiEvent::StateChanged);
                                    continue;
                                }
                                drop(st);
                                let _ = events.send(UiEvent::SessionActionFailed {
                                    user_id: Some(expected_user),
                                    ready_gen: expected_ready_gen,
                                    guild_scopes: Vec::new(),
                                    error: format!("Could not save settings: {err}"),
                                });
                                if let Some(url) = completion_url {
                                    let _ = events.send(UiEvent::FavoriteGifsEdited { url: Some(url), error: None });
                                }
                                return;
                            }
                            Err(refetch_err) => {
                                let st = lock(&state);
                                if st.current_user_id() == Some(expected_user)
                                    && st.ready_generation() == expected_ready_gen
                                {
                                    let _ = events.send(UiEvent::SessionActionFailed {
                                        user_id: Some(expected_user),
                                        ready_gen: expected_ready_gen,
                                        guild_scopes: Vec::new(),
                                        error: format!("Could not save settings: {refetch_err}"),
                                    });
                                    if let Some(url) = completion_url {
                                        let _ = events.send(UiEvent::FavoriteGifsEdited { url: Some(url), error: None });
                                    }
                                }
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        let st = lock(&state);
                        if !closed.load(Ordering::Acquire)
                            && rest.token_generation() == expected_token_gen
                            && st.current_user_id() == Some(expected_user)
                            && st.ready_generation() == expected_ready_gen
                        {
                            let _ = events.send(UiEvent::SessionActionFailed {
                                user_id: Some(expected_user),
                                ready_gen: expected_ready_gen,
                                guild_scopes: Vec::new(),
                                error: format!("Could not save settings: {err}"),
                            });
                            if let Some(url) = completion_url {
                                let _ = events.send(UiEvent::FavoriteGifsEdited { url: Some(url), error: None });
                            }
                        }
                        return;
                    }
                }
            }
        });
    }

    /// Applies `patch` to local `user_settings` immediately via a synthetic
    /// `USER_SETTINGS_UPDATE` dispatch, then sends `PATCH /users/@me/settings`
    /// and reverts those keys if the request fails.
    pub fn update_user_settings(&self, mut patch: UserSettingsPatch) {
        #[cfg(test)]
        super::lock_sent(&self.sent_settings).push(patch.clone());
        let expected_token_gen = self.rest.token_generation();
        if patch.synced_preferences.is_some() {
            // The next snapshot must be based on server-confirmed bytes for its CAS hash.
            let (previous, expected_user, expected_ready_gen, base_dhm_rev, base_dhm_gw_rev) = {
                let state = self.state();
                (
                    state.user_settings.raw.get("synced_preferences").cloned(),
                    state.current_user_id(),
                    state.ready_generation(),
                    state.default_hide_muted_rev,
                    state.default_hide_muted_gw_rev,
                )
            };
            let td_seq = patch
                .trusted_domains
                .as_ref()
                .map(|_| self.trusted_domains_seq.fetch_add(1, Ordering::Relaxed) + 1);
            let dhm_seq = patch
                .default_hide_muted_channels
                .as_ref()
                .map(|_| self.default_hide_muted_seq.fetch_add(1, Ordering::Relaxed) + 1);
            let td_write_lock = td_seq.map(|_| self.trusted_domains_write_lock.clone());
            let dhm_write_lock = dhm_seq.map(|_| self.default_hide_muted_write_lock.clone());
            let trusted_domains_seq = self.trusted_domains_seq.clone();
            let default_hide_muted_seq = self.default_hide_muted_seq.clone();
            let closed = self.closed.clone();
            let rest = self.rest.clone();
            let state = self.state.clone();
            let events = self.events.clone();
            self.runtime.spawn(async move {
                let _td_guard = match td_write_lock {
                    Some(ref write_lock) => Some(write_lock.lock().await),
                    None => None,
                };
                let _dhm_guard = match dhm_write_lock {
                    Some(ref write_lock) => Some(write_lock.lock().await),
                    None => None,
                };
                if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                    return;
                }
                if let Some(ts) = td_seq {
                    let s = lock(&state);
                    if trusted_domains_seq.load(Ordering::Relaxed) != ts
                        || s.current_user_id() != expected_user
                        || s.ready_generation() != expected_ready_gen
                    {
                        patch.trusted_domains = None;
                    }
                }
                let mut dhm_still_owned = dhm_seq.is_some();
                if let Some(ds) = dhm_seq {
                    let s = lock(&state);
                    if default_hide_muted_seq.load(Ordering::Relaxed) != ds
                        || s.current_user_id() != expected_user
                        || s.ready_generation() != expected_ready_gen
                    {
                        patch.default_hide_muted_channels = None;
                        dhm_still_owned = false;
                    }
                }
                match rest.update_user_settings_for_generation(&patch, expected_token_gen).await {
                    Ok(response) => {
                        if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                            return;
                        }
                        let mut state = lock(&state);
                        if state.current_user_id() != expected_user || state.ready_generation() != expected_ready_gen {
                            return;
                        }
                        let mut changed = false;
                        if state.user_settings.raw.get("synced_preferences") == previous.as_ref()
                            && let Some(snapshot) = response.get("synced_preferences")
                        {
                            state.apply_optimistic_user_settings(&json!({ "synced_preferences": snapshot }), false);
                            changed = true;
                        }
                        if dhm_still_owned
                            && let Some(confirmed) = response.get("default_hide_muted_channels").and_then(Value::as_bool)
                        {
                            if dhm_seq.is_some_and(|ds| default_hide_muted_seq.load(Ordering::Relaxed) == ds) {
                                let cur_rev = state.default_hide_muted_rev;
                                let own_echo = cur_rev == base_dhm_rev.wrapping_add(1)
                                    && state.user_settings.default_hide_muted_channels() == confirmed;
                                if cur_rev == base_dhm_rev || own_echo {
                                    state.apply_confirmed_default_hide_muted_channels(confirmed, cur_rev == base_dhm_rev);
                                    changed = true;
                                }
                            } else if state.default_hide_muted_gw_rev == base_dhm_gw_rev {
                                state.record_superseded_confirmed_default_hide_muted_channels(confirmed);
                            }
                        }
                        if changed {
                            drop(state);
                            let _ = events.send(UiEvent::StateChanged);
                        }
                    }
                    Err(err) => {
                        let state = lock(&state);
                        if !closed.load(Ordering::Acquire)
                            && rest.token_generation() == expected_token_gen
                            && state.current_user_id() == expected_user
                            && state.ready_generation() == expected_ready_gen
                        {
                            let _ = events.send(UiEvent::SessionActionFailed {
                                user_id: expected_user,
                                ready_gen: expected_ready_gen,
                                guild_scopes: Vec::new(),
                                error: format!("Could not save settings: {err}"),
                            });
                        }
                    }
                }
            });
            return;
        }
        let seq = self.settings_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let td_seq = patch
            .trusted_domains
            .as_ref()
            .map(|_| self.trusted_domains_seq.fetch_add(1, Ordering::Relaxed) + 1);
        let dhm_seq = patch
            .default_hide_muted_channels
            .as_ref()
            .map(|_| self.default_hide_muted_seq.fetch_add(1, Ordering::Relaxed) + 1);
        let patch_value = serde_json::to_value(&patch).unwrap_or(Value::Null);
        let mut patch_obj = patch_value.as_object().cloned().unwrap_or_default();
        let (previous_raw, expected_user, expected_ready_gen, base_td_rev, base_dhm_rev, base_dhm_gw_rev) = {
            let mut state = self.state();
            let user = state.current_user_id();
            let ready_gen = state.ready_generation();
            let prev = state.user_settings.raw.clone();
            state.apply_optimistic_user_settings(&patch_value, true);
            (
                prev,
                user,
                ready_gen,
                state.trusted_domains_rev,
                state.default_hide_muted_rev,
                state.default_hide_muted_gw_rev,
            )
        };
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let settings_seq = self.settings_seq.clone();
        let trusted_domains_seq = self.trusted_domains_seq.clone();
        let default_hide_muted_seq = self.default_hide_muted_seq.clone();
        let td_write_lock = td_seq.map(|_| self.trusted_domains_write_lock.clone());
        let dhm_write_lock = dhm_seq.map(|_| self.default_hide_muted_write_lock.clone());
        let closed = self.closed.clone();
        self.runtime.spawn(async move {
            let _td_guard = match td_write_lock {
                Some(ref write_lock) => Some(write_lock.lock().await),
                None => None,
            };
            let _dhm_guard = match dhm_write_lock {
                Some(ref write_lock) => Some(write_lock.lock().await),
                None => None,
            };
            if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                return;
            }
            let mut td_still_owned = td_seq.is_some();
            if let Some(ts) = td_seq {
                let s = lock(&state);
                if trusted_domains_seq.load(Ordering::Relaxed) != ts
                    || s.current_user_id() != expected_user
                    || s.ready_generation() != expected_ready_gen
                {
                    patch.trusted_domains = None;
                    patch_obj.remove("trusted_domains");
                    td_still_owned = false;
                }
            }
            let mut dhm_still_owned = dhm_seq.is_some();
            if let Some(ds) = dhm_seq {
                let s = lock(&state);
                if default_hide_muted_seq.load(Ordering::Relaxed) != ds
                    || s.current_user_id() != expected_user
                    || s.ready_generation() != expected_ready_gen
                {
                    patch.default_hide_muted_channels = None;
                    patch_obj.remove("default_hide_muted_channels");
                    dhm_still_owned = false;
                }
            }
            if patch_obj.is_empty() {
                return;
            }
            match rest.update_user_settings_for_generation(&patch, expected_token_gen).await {
                Ok(response) => {
                    if dhm_still_owned {
                        let mut state = lock(&state);
                        if !closed.load(Ordering::Acquire)
                            && rest.token_generation() == expected_token_gen
                            && state.current_user_id() == expected_user
                            && state.ready_generation() == expected_ready_gen
                        {
                            if dhm_seq.is_some_and(|ds| default_hide_muted_seq.load(Ordering::Relaxed) == ds) {
                                if let Some(confirmed) = response.get("default_hide_muted_channels").and_then(Value::as_bool) {
                                    let cur_rev = state.default_hide_muted_rev;
                                    let own_echo = cur_rev == base_dhm_rev.wrapping_add(1)
                                        && state.user_settings.default_hide_muted_channels() == confirmed;
                                    if cur_rev == base_dhm_rev || own_echo {
                                        state.apply_confirmed_default_hide_muted_channels(confirmed, cur_rev == base_dhm_rev);
                                        let _ = events.send(UiEvent::StateChanged);
                                    }
                                } else if state.default_hide_muted_rev == base_dhm_rev {
                                    let changed = state.reconcile_default_hide_muted_to_confirmed();
                                    if changed {
                                        let _ = events.send(UiEvent::StateChanged);
                                    }
                                    let _ = events.send(UiEvent::SessionActionFailed {
                                        user_id: expected_user,
                                        ready_gen: expected_ready_gen,
                                        guild_scopes: Vec::new(),
                                        error: "Could not save settings: server response omitted default_hide_muted_channels"
                                            .to_owned(),
                                    });
                                }
                            } else if let Some(confirmed) = response.get("default_hide_muted_channels").and_then(Value::as_bool)
                                && state.default_hide_muted_gw_rev == base_dhm_gw_rev
                            {
                                state.record_superseded_confirmed_default_hide_muted_channels(confirmed);
                            }
                        }
                    }
                }
                Err(err) => {
                    let mut state = lock(&state);
                    if closed.load(Ordering::Acquire)
                        || rest.token_generation() != expected_token_gen
                        || state.current_user_id() != expected_user
                        || state.ready_generation() != expected_ready_gen
                    {
                        return;
                    }
                    let general_current = settings_seq.load(Ordering::Relaxed) == seq;
                    let td_current = td_still_owned
                        && td_seq.is_some_and(|ts| trusted_domains_seq.load(Ordering::Relaxed) == ts)
                        && state.trusted_domains_rev == base_td_rev;
                    let dhm_current = dhm_still_owned
                        && dhm_seq.is_some_and(|ds| default_hide_muted_seq.load(Ordering::Relaxed) == ds)
                        && state.default_hide_muted_rev == base_dhm_rev;
                    let mut revert_keys = Map::new();
                    for (k, v) in &patch_obj {
                        if k == "trusted_domains" {
                            if td_current {
                                revert_keys.insert(k.clone(), v.clone());
                            }
                        } else if k == "default_hide_muted_channels" {
                            if dhm_current {
                                revert_keys.insert(k.clone(), Value::Bool(state.default_hide_muted_confirmed()));
                            }
                        } else if general_current {
                            revert_keys.insert(k.clone(), v.clone());
                        }
                    }
                    if !revert_keys.is_empty() {
                        let mut revert = revert_payload(&previous_raw, &revert_keys);
                        if let Some(confirmed_hide) = revert_keys.get("default_hide_muted_channels")
                            && let Some(obj) = revert.as_object_mut()
                        {
                            obj.insert("default_hide_muted_channels".to_owned(), confirmed_hide.clone());
                        }
                        state.apply_optimistic_user_settings(&revert, false);
                        let _ = events.send(UiEvent::SessionActionFailed {
                            user_id: expected_user,
                            ready_gen: expected_ready_gen,
                            guild_scopes: Vec::new(),
                            error: format!("Could not save settings: {err}"),
                        });
                        let _ = events.send(UiEvent::StateChanged);
                    }
                }
            }
        });
    }

    /// Updates `trusted_domains` to `["*"]` (trust all) or `[]` (disable trust all)
    /// via `PATCH /users/@me/settings`. Serializes all `trusted_domains` writes on the
    /// wire and waits for a valid server response carrying `trusted_domains` before
    /// applying so out-of-order requests, failed/malformed responses, or account switches
    /// can never silently disable external link warnings or resurrect older allowlists.
    pub fn set_trust_all_domains(&self, trust_all: bool) {
        let Some(expected_user) = self.state().current_user_id() else {
            return;
        };
        let next = if trust_all {
            vec![crate::trusted_domains::TRUST_ALL_PATTERN.to_owned()]
        } else {
            Vec::new()
        };
        let patch = UserSettingsPatch {
            trusted_domains: Some(next),
            ..Default::default()
        };
        #[cfg(test)]
        super::lock_sent(&self.sent_settings).push(patch.clone());
        let seq = self.trusted_domains_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let trusted_domains_seq = self.trusted_domains_seq.clone();
        let write_lock = self.trusted_domains_write_lock.clone();
        self.runtime.spawn(async move {
            let _guard = write_lock.lock().await;
            let base_rev = {
                let state = lock(&state);
                if trusted_domains_seq.load(Ordering::Relaxed) != seq
                    || state.current_user_id() != Some(expected_user)
                {
                    return;
                }
                state.trusted_domains_rev
            };
            match rest.update_user_settings(&patch).await {
                Ok(response) => {
                    let confirmed = response
                        .get("trusted_domains")
                        .and_then(Value::as_array)
                        .filter(|items| items.iter().all(Value::is_string))
                        .cloned();
                    let mut state = lock(&state);
                    if trusted_domains_seq.load(Ordering::Relaxed) != seq
                        || state.current_user_id() != Some(expected_user)
                        || state.trusted_domains_rev != base_rev
                    {
                        return;
                    }
                    let Some(confirmed) = confirmed else {
                        drop(state);
                        let _ = events.send(UiEvent::ActionFailed {
                            error: "Could not save settings: server response omitted trusted_domains".to_owned(),
                        });
                        return;
                    };
                    state.apply_confirmed_trusted_domains(confirmed);
                    drop(state);
                    let _ = events.send(UiEvent::StateChanged);
                }
                Err(err) => {
                    let state = lock(&state);
                    if trusted_domains_seq.load(Ordering::Relaxed) == seq
                        && state.current_user_id() == Some(expected_user)
                        && state.trusted_domains_rev == base_rev
                    {
                        drop(state);
                        let _ = events.send(UiEvent::ActionFailed {
                            error: format!("Could not save settings: {err}"),
                        });
                    }
                }
            }
        });
    }

    /// Updates `default_hide_muted_channels` via `PATCH /users/@me/settings`, waiting for
    /// a valid server response carrying the field before mutating local state. When
    /// `apply_to_existing` is true and the user setting update succeeds, sequentially updates
    /// `hide_muted_channels` via `PATCH /users/@me/guilds/{g}/settings` for every joined
    /// non-visiting community whose current value differs.
    ///
    /// Upstream boundary: `AdvancedChatControls.tsx` performs the same per-guild PATCH loop;
    /// multi-session server row merging in `fluxer_api/.../UserSettingsRepository.ts` is
    /// upstream server scope (out of `desktop-rs` client scope).
    #[cfg(test)]
    pub fn set_default_hide_muted_channels(&self, hide: bool, apply_to_existing: bool) {
        let expected_token_gen = self.rest.token_generation();
        let (expected_user, expected_ready_gen) = {
            let state = self.state();
            let Some(user) = state.current_user_id() else {
                return;
            };
            (user, state.ready_generation())
        };
        self.set_default_hide_muted_channels_for_session(
            expected_user,
            expected_ready_gen,
            expected_token_gen,
            hide,
            apply_to_existing,
        );
    }

    /// Session-bound variant of [`Self::set_default_hide_muted_channels`] so UI confirmations
    /// opened under one session cannot mutate another session after an intervening `READY`,
    /// token replacement, or `close()`.
    pub fn set_default_hide_muted_channels_for_session(
        &self,
        expected_user: Snowflake,
        expected_ready_gen: u64,
        expected_token_gen: u64,
        hide: bool,
        apply_to_existing: bool,
    ) {
        let (seq, base_guild_hide_seq, base_targets, bulk_watch_guard) = {
            let mut state = self.state();
            if self.closed.load(Ordering::Acquire)
                || self.rest.token_generation() != expected_token_gen
                || state.current_user_id() != Some(expected_user)
                || state.ready_generation() != expected_ready_gen
            {
                return;
            }
            let base_guild_hide_seq = lock(&self.guild_hide_muted_seq).clone();
            let bulk_watch_guard =
                apply_to_existing.then(|| BulkHideWatchGuard::acquire_locked(&mut state, self.state.clone()));
            let base_targets = if apply_to_existing {
                let mut map: BTreeMap<Snowflake, (u64, u64, u64, Option<i64>)> = state
                    .guilds
                    .iter()
                    .filter(|(_, g)| !g.visiting)
                    .map(|(&id, _)| {
                        (
                            id,
                            (
                                state.guild_membership_gen.get(&id).copied().unwrap_or(0),
                                state.guild_hide_muted_gw_rev.get(&id).copied().unwrap_or(0),
                                state.guild_hide_muted_versionless_gw_rev.get(&id).copied().unwrap_or(0),
                                state.guild_settings_version.get(&Some(id)).copied(),
                            ),
                        )
                    })
                    .collect();
                for &id in &state.unavailable_guilds {
                    map.entry(id).or_insert_with(|| {
                        (
                            state.guild_membership_gen.get(&id).copied().unwrap_or(0),
                            state.guild_hide_muted_gw_rev.get(&id).copied().unwrap_or(0),
                            state.guild_hide_muted_versionless_gw_rev.get(&id).copied().unwrap_or(0),
                            state.guild_settings_version.get(&Some(id)).copied(),
                        )
                    });
                }
                map.into_iter()
                    .map(|(id, (mgen, gw_rev, vless_gw_rev, base_ver))| (id, mgen, gw_rev, vless_gw_rev, base_ver))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let seq = self.default_hide_muted_seq.fetch_add(1, Ordering::Relaxed) + 1;
            (seq, base_guild_hide_seq, base_targets, bulk_watch_guard)
        };
        let patch = UserSettingsPatch {
            default_hide_muted_channels: Some(hide),
            ..Default::default()
        };
        #[cfg(test)]
        {
            super::lock_sent(&self.sent_settings).push(patch.clone());
            super::lock_sent(&self.sent_default_hide_muted).push((hide, apply_to_existing));
        }
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let default_hide_muted_seq = self.default_hide_muted_seq.clone();
        let write_lock = self.default_hide_muted_write_lock.clone();
        let guild_write_locks = self.guild_write_locks.clone();
        let guild_hide_muted_seq = self.guild_hide_muted_seq.clone();
        let channel_override_writes = self.channel_override_writes.clone();
        let guild_settings_in_flight = self.guild_settings_in_flight.clone();
        let closed = self.closed.clone();
        #[cfg(test)]
        let sent_guild_settings = self.sent_guild_settings.clone();
        self.runtime.spawn(async move {
            let _bulk_watch_guard = bulk_watch_guard;
            let _guard = write_lock.lock().await;
            if closed.load(Ordering::Acquire)
                || rest.token_generation() != expected_token_gen
                || default_hide_muted_seq.load(Ordering::Relaxed) != seq
            {
                return;
            }
            let (base_dhm_rev, base_dhm_gw_rev) = {
                let state = lock(&state);
                if state.current_user_id() != Some(expected_user) || state.ready_generation() != expected_ready_gen {
                    return;
                }
                (state.default_hide_muted_rev, state.default_hide_muted_gw_rev)
            };
            let attempt_dhm_rev = AtomicU64::new(base_dhm_rev);
            let attempt_dhm_gw_rev = AtomicU64::new(base_dhm_gw_rev);
            let session_still_valid = || -> bool {
                !closed.load(Ordering::Acquire)
                    && rest.token_generation() == expected_token_gen
                    && {
                        let s = lock(&state);
                        s.current_user_id() == Some(expected_user) && s.ready_generation() == expected_ready_gen
                    }
            };
            let should_send_settings = || -> bool {
                if closed.load(Ordering::Acquire)
                    || rest.token_generation() != expected_token_gen
                    || default_hide_muted_seq.load(Ordering::Relaxed) != seq
                {
                    return false;
                }
                let s = lock(&state);
                if s.current_user_id() != Some(expected_user) || s.ready_generation() != expected_ready_gen {
                    return false;
                }
                attempt_dhm_rev.store(s.default_hide_muted_rev, Ordering::Release);
                attempt_dhm_gw_rev.store(s.default_hide_muted_gw_rev, Ordering::Release);
                true
            };
            #[expect(clippy::type_complexity, reason = "per-guild baseline versions and rev guards")]
            let (accepted_dhm_rev, guild_targets): (
                u64,
                Vec<(Snowflake, u64, u64, u64, Option<i64>)>,
            ) =
                match rest
                    .update_user_settings_guarded(&patch, expected_token_gen, Some(&should_send_settings))
                    .await
                {
                    Ok(response) => {
                        let (confirm_rev, confirm_gw_rev, response) =
                            if response.get("default_hide_muted_channels").and_then(Value::as_bool).is_some() {
                                (
                                    attempt_dhm_rev.load(Ordering::Acquire),
                                    attempt_dhm_gw_rev.load(Ordering::Acquire),
                                    Some(response),
                                )
                            } else if session_still_valid() {
                                let (cr, cgr) = {
                                    let s = lock(&state);
                                    (s.default_hide_muted_rev, s.default_hide_muted_gw_rev)
                                };
                                let confirm_rev_atomic = AtomicU64::new(cr);
                                let confirm_gw_rev_atomic = AtomicU64::new(cgr);
                                let should_send_confirm_get = || -> bool {
                                    if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                                        return false;
                                    }
                                    let s = lock(&state);
                                    if s.current_user_id() != Some(expected_user)
                                        || s.ready_generation() != expected_ready_gen
                                    {
                                        return false;
                                    }
                                    confirm_rev_atomic.store(s.default_hide_muted_rev, Ordering::Release);
                                    confirm_gw_rev_atomic.store(s.default_hide_muted_gw_rev, Ordering::Release);
                                    true
                                };
                                let fetched = rest
                                    .get_user_settings_guarded(expected_token_gen, Some(&should_send_confirm_get))
                                    .await
                                    .ok();
                                (
                                    confirm_rev_atomic.load(Ordering::Acquire),
                                    confirm_gw_rev_atomic.load(Ordering::Acquire),
                                    fetched,
                                )
                            } else {
                                (
                                    attempt_dhm_rev.load(Ordering::Acquire),
                                    attempt_dhm_gw_rev.load(Ordering::Acquire),
                                    None,
                                )
                            };
                        let confirmed = response
                            .as_ref()
                            .and_then(|v| v.get("default_hide_muted_channels"))
                            .and_then(Value::as_bool);
                        let mut state = lock(&state);
                        if closed.load(Ordering::Acquire)
                            || rest.token_generation() != expected_token_gen
                            || state.current_user_id() != Some(expected_user)
                            || state.ready_generation() != expected_ready_gen
                        {
                            return;
                        }
                        if default_hide_muted_seq.load(Ordering::Relaxed) != seq {
                            if let Some(confirmed) = confirmed
                                && state.default_hide_muted_gw_rev == confirm_gw_rev
                            {
                                if state.is_default_hide_muted_optimistic() {
                                    state.record_superseded_confirmed_default_hide_muted_channels(confirmed);
                                } else {
                                    state.apply_confirmed_default_hide_muted_channels(confirmed, true);
                                    let _ = events.send(UiEvent::StateChanged);
                                }
                            }
                            return;
                        }
                        let Some(confirmed) = confirmed else {
                            if state.default_hide_muted_rev == base_dhm_rev {
                                let reconciled = state.reconcile_default_hide_muted_to_confirmed();
                                if reconciled {
                                    let _ = events.send(UiEvent::StateChanged);
                                }
                                if state.default_hide_muted_confirmed() != hide {
                                    let _ = events.send(UiEvent::SessionActionFailed {
                                        user_id: Some(expected_user),
                                        ready_gen: expected_ready_gen,
                                        guild_scopes: Vec::new(),
                                        error: "Could not save settings: server response omitted default_hide_muted_channels"
                                            .to_owned(),
                                    });
                                } else {
                                    let map = lock(&guild_hide_muted_seq);
                                    let pending_scopes = pending_bulk_hide_target_scopes(
                                        &state,
                                        &map,
                                        &base_targets,
                                        &base_guild_hide_seq,
                                        hide,
                                    );
                                    if !pending_scopes.is_empty() {
                                        let _ = events.send(UiEvent::SessionActionFailed {
                                            user_id: Some(expected_user),
                                            ready_gen: expected_ready_gen,
                                            guild_scopes: pending_scopes,
                                            error: "Could not apply hidden channels filter to existing communities: server response omitted default_hide_muted_channels"
                                                .to_owned(),
                                        });
                                    }
                                }
                            } else if !state.is_default_hide_muted_optimistic()
                                && state.default_hide_muted_confirmed() == hide
                                && state.user_settings.default_hide_muted_channels() == hide
                            {
                                let map = lock(&guild_hide_muted_seq);
                                let pending_scopes = pending_bulk_hide_target_scopes(
                                    &state,
                                    &map,
                                    &base_targets,
                                    &base_guild_hide_seq,
                                    hide,
                                );
                                if !pending_scopes.is_empty() {
                                    let _ = events.send(UiEvent::SessionActionFailed {
                                        user_id: Some(expected_user),
                                        ready_gen: expected_ready_gen,
                                        guild_scopes: pending_scopes,
                                        error: "Could not apply hidden channels filter to existing communities: server response omitted default_hide_muted_channels"
                                            .to_owned(),
                                    });
                                }
                            }
                            return;
                        };
                        let cur_rev = state.default_hide_muted_rev;
                        let gw_unchanged = state.default_hide_muted_gw_rev == confirm_gw_rev;
                        let settled_on_confirmed = (cur_rev != confirm_rev || !gw_unchanged)
                            && state.default_hide_muted_confirmed() == confirmed
                            && state.user_settings.default_hide_muted_channels() == confirmed;
                        if (cur_rev != confirm_rev || !gw_unchanged) && !settled_on_confirmed {
                            if state.is_default_hide_muted_optimistic() {
                                let reconciled = state.reconcile_default_hide_muted_to_confirmed();
                                if reconciled {
                                    let _ = events.send(UiEvent::StateChanged);
                                }
                            } else if !state.is_default_hide_muted_optimistic()
                                && state.default_hide_muted_confirmed() == hide
                                && state.user_settings.default_hide_muted_channels() == hide
                            {
                                let map = lock(&guild_hide_muted_seq);
                                let pending_scopes = pending_bulk_hide_target_scopes(
                                    &state,
                                    &map,
                                    &base_targets,
                                    &base_guild_hide_seq,
                                    hide,
                                );
                                if !pending_scopes.is_empty() {
                                    let _ = events.send(UiEvent::SessionActionFailed {
                                        user_id: Some(expected_user),
                                        ready_gen: expected_ready_gen,
                                        guild_scopes: pending_scopes,
                                        error: "Could not apply hidden channels filter to existing communities: server returned conflicting default_hide_muted_channels"
                                            .to_owned(),
                                    });
                                }
                            }
                            return;
                        }
                        state.apply_confirmed_default_hide_muted_channels(
                            confirmed,
                            cur_rev == confirm_rev && gw_unchanged,
                        );
                        if confirmed != hide {
                            if !closed.load(Ordering::Acquire)
                                && rest.token_generation() == expected_token_gen
                                && default_hide_muted_seq.load(Ordering::Relaxed) == seq
                            {
                                let _ = events.send(UiEvent::StateChanged);
                                let _ = events.send(UiEvent::SessionActionFailed {
                                    user_id: Some(expected_user),
                                    ready_gen: expected_ready_gen,
                                    guild_scopes: Vec::new(),
                                    error: "Could not save settings: server rejected default_hide_muted_channels"
                                        .to_owned(),
                                });
                            }
                            return;
                        }
                        let accepted_dhm_rev = state.default_hide_muted_rev;
                        let _ = events.send(UiEvent::StateChanged);
                        drop(state);
                        (accepted_dhm_rev, base_targets)
                    }
                    Err(err) => {
                        let mut state = lock(&state);
                        if !closed.load(Ordering::Acquire)
                            && rest.token_generation() == expected_token_gen
                            && default_hide_muted_seq.load(Ordering::Relaxed) == seq
                            && state.current_user_id() == Some(expected_user)
                            && state.ready_generation() == expected_ready_gen
                        {
                            if state.default_hide_muted_rev == base_dhm_rev {
                                let reconciled = state.reconcile_default_hide_muted_to_confirmed();
                                if reconciled {
                                    let _ = events.send(UiEvent::StateChanged);
                                }
                                if state.default_hide_muted_confirmed() != hide {
                                    let _ = events.send(UiEvent::SessionActionFailed {
                                        user_id: Some(expected_user),
                                        ready_gen: expected_ready_gen,
                                        guild_scopes: Vec::new(),
                                        error: format!("Could not save settings: {err}"),
                                    });
                                } else {
                                    let map = lock(&guild_hide_muted_seq);
                                    let pending_scopes = pending_bulk_hide_target_scopes(
                                        &state,
                                        &map,
                                        &base_targets,
                                        &base_guild_hide_seq,
                                        hide,
                                    );
                                    if !pending_scopes.is_empty() {
                                        let _ = events.send(UiEvent::SessionActionFailed {
                                            user_id: Some(expected_user),
                                            ready_gen: expected_ready_gen,
                                            guild_scopes: pending_scopes,
                                            error: format!(
                                                "Could not apply hidden channels filter to existing communities: {err}"
                                            ),
                                        });
                                    }
                                }
                            } else if !state.is_default_hide_muted_optimistic()
                                && state.default_hide_muted_confirmed() == hide
                                && state.user_settings.default_hide_muted_channels() == hide
                            {
                                let map = lock(&guild_hide_muted_seq);
                                let pending_scopes = pending_bulk_hide_target_scopes(
                                    &state,
                                    &map,
                                    &base_targets,
                                    &base_guild_hide_seq,
                                    hide,
                                );
                                if !pending_scopes.is_empty() {
                                    let _ = events.send(UiEvent::SessionActionFailed {
                                        user_id: Some(expected_user),
                                        ready_gen: expected_ready_gen,
                                        guild_scopes: pending_scopes,
                                        error: format!(
                                            "Could not apply hidden channels filter to existing communities: {err}"
                                        ),
                                    });
                                }
                            }
                        }
                        return;
                    }
                };
            if guild_targets.is_empty() {
                return;
            }

            struct BulkGuildFailure {
                guild_id: Snowflake,
                expected_guild_gen: u64,
                expected_gseq: u64,
                target_gw_rev: u64,
                target_vless_gw_rev: u64,
                target_base_ver: Option<i64>,
                error: String,
            }
            let guild_patch = GuildSettingsPatch {
                hide_muted_channels: Some(hide),
                ..Default::default()
            };
            let mut failures: Vec<BulkGuildFailure> = Vec::new();
            for (
                guild_id,
                expected_guild_gen,
                target_guild_gw_rev,
                target_guild_vless_gw_rev,
                target_guild_base_ver,
            ) in guild_targets
            {
                if closed.load(Ordering::Acquire)
                    || rest.token_generation() != expected_token_gen
                    || default_hide_muted_seq.load(Ordering::Relaxed) != seq
                {
                    break;
                }
                let guild_lock = guild_write_lock_for(&guild_write_locks, Some(guild_id));
                let _guild_guard = guild_lock.lock().await;
                if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                    break;
                }
                let (
                    gseq,
                    base_guild_rev,
                    base_guild_gw_rev,
                    base_guild_vless_gw_rev,
                    base_guild_ver,
                    base_co_gw_rev,
                    base_co_vless_gw_rev,
                    base_sibling_revs,
                    base_sibling_vless_revs,
                ) = {
                    let state = lock(&state);
                    let mut map = lock(&guild_hide_muted_seq);
                    if default_hide_muted_seq.load(Ordering::Relaxed) != seq
                        || state.current_user_id() != Some(expected_user)
                        || state.ready_generation() != expected_ready_gen
                        || state.default_hide_muted_rev != accepted_dhm_rev
                        || state.default_hide_muted_confirmed() != hide
                    {
                        break;
                    }
                    if state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) != expected_guild_gen
                        || state.guild_hide_muted_gw_changed_since(
                            guild_id,
                            target_guild_gw_rev,
                            target_guild_vless_gw_rev,
                            target_guild_base_ver,
                        )
                    {
                        continue;
                    }
                    // Preserve causality: if a newer per-guild toggle ran after this bulk click, let it win.
                    if map.get(&guild_id).copied().unwrap_or(0)
                        != base_guild_hide_seq.get(&guild_id).copied().unwrap_or(0)
                    {
                        continue;
                    }
                    // Only skip when the *confirmed* non-optimistic state already matches `hide`.
                    if !state.is_guild_hide_muted_optimistic(guild_id)
                        && state.guild_confirmed_hides_muted_channels(guild_id) == hide
                    {
                        continue;
                    }
                    if !state.guilds.get(&guild_id).is_some_and(|g| !g.visiting) {
                        if state.unavailable_guilds.contains(&guild_id) {
                            failures.push(BulkGuildFailure {
                                guild_id,
                                expected_guild_gen,
                                expected_gseq: base_guild_hide_seq.get(&guild_id).copied().unwrap_or(0),
                                target_gw_rev: target_guild_gw_rev,
                                target_vless_gw_rev: target_guild_vless_gw_rev,
                                target_base_ver: target_guild_base_ver,
                                error: "community temporarily unavailable".to_owned(),
                            });
                        }
                        continue;
                    }
                    let rev = state.guild_hide_muted_rev.get(&guild_id).copied().unwrap_or(0);
                    let gw_rev = state.guild_hide_muted_gw_rev.get(&guild_id).copied().unwrap_or(0);
                    let vless_gw_rev = state
                        .guild_hide_muted_versionless_gw_rev
                        .get(&guild_id)
                        .copied()
                        .unwrap_or(0);
                    let base_ver = state.guild_settings_version.get(&Some(guild_id)).copied();
                    let co_gw_rev = state.channel_overrides_gw_rev.get(&Some(guild_id)).copied().unwrap_or(0);
                    let co_vless_gw_rev = state
                        .channel_overrides_versionless_gw_rev
                        .get(&Some(guild_id))
                        .copied()
                        .unwrap_or(0);
                    let sibling_revs = snapshot_guild_field_gw_revs(&state, Some(guild_id));
                    let sibling_vless_revs = snapshot_guild_field_vless_gw_revs(&state, Some(guild_id));
                    let entry = map.entry(guild_id).or_insert(0);
                    *entry += 1;
                    #[cfg(test)]
                    super::lock_sent(&sent_guild_settings).push((Some(guild_id), guild_patch.clone()));
                    (
                        *entry,
                        rev,
                        gw_rev,
                        vless_gw_rev,
                        base_ver,
                        co_gw_rev,
                        co_vless_gw_rev,
                        sibling_revs,
                        sibling_vless_revs,
                    )
                };

                let attempt_guild_rev = AtomicU64::new(base_guild_rev);
                let attempt_guild_gw_rev = AtomicU64::new(base_guild_gw_rev);
                let attempt_guild_vless_gw_rev = AtomicU64::new(base_guild_vless_gw_rev);
                let attempt_guild_base_ver = std::sync::Mutex::new(base_guild_ver);
                let attempt_co_gw_rev = AtomicU64::new(base_co_gw_rev);
                let attempt_co_vless_gw_rev = AtomicU64::new(base_co_vless_gw_rev);
                let attempt_sibling_revs = std::sync::Mutex::new(base_sibling_revs);
                let attempt_sibling_vless_revs = std::sync::Mutex::new(base_sibling_vless_revs);
                let aborted_by_guard = AtomicBool::new(false);
                let aborted_unavailable = AtomicBool::new(false);
                let reconcile_bulk_owned_optimistic =
                    |state: &mut ClientState, map: &BTreeMap<Snowflake, u64>| -> bool {
                        if state.current_user_id() == Some(expected_user)
                            && state.ready_generation() == expected_ready_gen
                            && state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_guild_gen
                            && map.get(&guild_id).copied() == Some(gseq)
                            && state.is_guild_hide_muted_optimistic(guild_id)
                        {
                            let confirmed = state.guild_confirmed_hides_muted_channels(guild_id);
                            state.apply_optimistic_guild_hide_muted(guild_id, confirmed, false);
                            true
                        } else {
                            false
                        }
                    };
                let should_send_guild = || -> bool {
                    if closed.load(Ordering::Acquire)
                        || rest.token_generation() != expected_token_gen
                        || default_hide_muted_seq.load(Ordering::Relaxed) != seq
                    {
                        aborted_by_guard.store(true, Ordering::Release);
                        return false;
                    }
                    let revs = {
                        let s = lock(&state);
                        if s.current_user_id() == Some(expected_user)
                            && s.ready_generation() == expected_ready_gen
                            && s.default_hide_muted_rev == accepted_dhm_rev
                            && s.default_hide_muted_confirmed() == hide
                            && !s.guilds.get(&guild_id).is_some_and(|g| !g.visiting)
                            && s.unavailable_guilds.contains(&guild_id)
                            && s.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_guild_gen
                            && !s.guild_hide_muted_gw_changed_since(
                                guild_id,
                                target_guild_gw_rev,
                                target_guild_vless_gw_rev,
                                target_guild_base_ver,
                            )
                        {
                            aborted_unavailable.store(true, Ordering::Release);
                        }
                        (s.current_user_id() == Some(expected_user)
                            && s.ready_generation() == expected_ready_gen
                            && s.default_hide_muted_rev == accepted_dhm_rev
                            && s.default_hide_muted_confirmed() == hide
                            && s.guilds.get(&guild_id).is_some_and(|g| !g.visiting)
                            && s.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_guild_gen
                            && !s.guild_hide_muted_gw_changed_since(
                                guild_id,
                                target_guild_gw_rev,
                                target_guild_vless_gw_rev,
                                target_guild_base_ver,
                            ))
                            .then(|| {
                                (
                                    s.guild_hide_muted_rev.get(&guild_id).copied().unwrap_or(0),
                                    s.guild_hide_muted_gw_rev.get(&guild_id).copied().unwrap_or(0),
                                    s.guild_hide_muted_versionless_gw_rev
                                        .get(&guild_id)
                                        .copied()
                                        .unwrap_or(0),
                                    s.guild_settings_version.get(&Some(guild_id)).copied(),
                                    s.channel_overrides_gw_rev.get(&Some(guild_id)).copied().unwrap_or(0),
                                    s.channel_overrides_versionless_gw_rev
                                        .get(&Some(guild_id))
                                        .copied()
                                        .unwrap_or(0),
                                    snapshot_guild_field_gw_revs(&s, Some(guild_id)),
                                    snapshot_guild_field_vless_gw_revs(&s, Some(guild_id)),
                                )
                            })
                    };
                    let Some((
                        cur_rev,
                        cur_gw_rev,
                        cur_vless_gw_rev,
                        cur_base_ver,
                        cur_co_gw_rev,
                        cur_co_vless_gw_rev,
                        cur_sibling_revs,
                        cur_sibling_vless_revs,
                    )) = revs
                    else {
                        aborted_by_guard.store(true, Ordering::Release);
                        return false;
                    };
                    if lock(&guild_hide_muted_seq).get(&guild_id).copied() != Some(gseq) {
                        aborted_by_guard.store(true, Ordering::Release);
                        return false;
                    }
                    attempt_guild_rev.store(cur_rev, Ordering::Release);
                    attempt_guild_gw_rev.store(cur_gw_rev, Ordering::Release);
                    attempt_guild_vless_gw_rev.store(cur_vless_gw_rev, Ordering::Release);
                    *lock(&attempt_guild_base_ver) = cur_base_ver;
                    attempt_co_gw_rev.store(cur_co_gw_rev, Ordering::Release);
                    attempt_co_vless_gw_rev.store(cur_co_vless_gw_rev, Ordering::Release);
                    *lock(&attempt_sibling_revs) = cur_sibling_revs;
                    *lock(&attempt_sibling_vless_revs) = cur_sibling_vless_revs;
                    true
                };

                match rest
                    .update_guild_settings_guarded(
                        &guild_id.to_string(),
                        &guild_patch,
                        expected_token_gen,
                        Some(&should_send_guild),
                    )
                    .await
                {
                    Ok(updated) => {
                        let attempt_guild_rev = attempt_guild_rev.load(Ordering::Acquire);
                        let attempt_guild_gw_rev = attempt_guild_gw_rev.load(Ordering::Acquire);
                        let attempt_guild_vless_gw_rev = attempt_guild_vless_gw_rev.load(Ordering::Acquire);
                        let attempt_guild_base_ver = *lock(&attempt_guild_base_ver);
                        let attempt_co_gw_rev = attempt_co_gw_rev.load(Ordering::Acquire);
                        let attempt_co_vless_gw_rev = attempt_co_vless_gw_rev.load(Ordering::Acquire);
                        let attempt_sibling_revs = lock(&attempt_sibling_revs).clone();
                        let attempt_sibling_vless_revs = lock(&attempt_sibling_vless_revs).clone();
                        let resp_ver = updated.get("version").and_then(Value::as_i64);
                        let confirmed_hide = updated.get("hide_muted_channels").and_then(Value::as_bool);
                        let mut state = lock(&state);
                        if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                            break;
                        }
                        let known_ver = state.guild_settings_version.get(&Some(guild_id)).copied();
                        let resp_stale_ver = matches!((resp_ver, known_ver), (Some(rv), Some(kv)) if rv < kv);
                        let resp_strictly_newer = matches!((resp_ver, known_ver), (Some(rv), Some(kv)) if rv > kv);
                        if resp_stale_ver {
                            let map = lock(&guild_hide_muted_seq);
                            if reconcile_bulk_owned_optimistic(&mut state, &map) {
                                let _ = events.send(UiEvent::StateChanged);
                            }
                            if default_hide_muted_seq.load(Ordering::Relaxed) == seq
                                && state.current_user_id() == Some(expected_user)
                                && state.ready_generation() == expected_ready_gen
                                && state.default_hide_muted_rev == accepted_dhm_rev
                                && state.default_hide_muted_confirmed() == hide
                                && map.get(&guild_id).copied() == Some(gseq)
                                && (state.guilds.get(&guild_id).is_some_and(|g| !g.visiting)
                                    || state.unavailable_guilds.contains(&guild_id))
                                && state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0)
                                    == expected_guild_gen
                                && !state.guild_hide_muted_gw_changed_since(
                                    guild_id,
                                    target_guild_gw_rev,
                                    target_guild_vless_gw_rev,
                                    target_guild_base_ver,
                                )
                                && state.guild_confirmed_hides_muted_channels(guild_id) != hide
                            {
                                let error = match confirmed_hide {
                                    Some(ch) if ch != hide => "server rejected hide_muted_channels".to_owned(),
                                    None => "server response omitted hide_muted_channels".to_owned(),
                                    Some(_) => "stale guild settings response".to_owned(),
                                };
                                failures.push(BulkGuildFailure {
                                    guild_id,
                                    expected_guild_gen,
                                    expected_gseq: gseq,
                                    target_gw_rev: target_guild_gw_rev,
                                    target_vless_gw_rev: target_guild_vless_gw_rev,
                                    target_base_ver: target_guild_base_ver,
                                    error,
                                });
                            }
                            continue;
                        }
                        let map = lock(&guild_hide_muted_seq);
                        if state.current_user_id() != Some(expected_user)
                            || state.ready_generation() != expected_ready_gen
                        {
                            break;
                        }
                        if !(state.guilds.get(&guild_id).is_some_and(|g| !g.visiting)
                            || state.unavailable_guilds.contains(&guild_id))
                            || state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) != expected_guild_gen
                        {
                            continue;
                        }
                        let gseq_current = map.get(&guild_id).copied() == Some(gseq);
                        drop(map);
                        let hide_strictly_newer = resp_strictly_newer
                            && state
                                .guild_hide_muted_versionless_gw_rev
                                .get(&guild_id)
                                .copied()
                                .unwrap_or(0)
                                == attempt_guild_vless_gw_rev;
                        let co_strictly_newer = resp_strictly_newer
                            && state
                                .channel_overrides_versionless_gw_rev
                                .get(&Some(guild_id))
                                .copied()
                                .unwrap_or(0)
                                == attempt_co_vless_gw_rev;
                        let bulk_sync_siblings = |state: &mut ClientState, rv: i64| -> bool {
                            let apply_co_ui = !lock(&channel_override_writes).contains_key(&Some(guild_id));
                            let sync_co = state.channel_overrides_gw_rev.get(&Some(guild_id)).copied().unwrap_or(0)
                                == attempt_co_gw_rev
                                || co_strictly_newer;
                            let in_flight_other =
                                in_flight_guild_fields(&guild_settings_in_flight, Some(guild_id));
                            let mut skip_other = BTreeSet::new();
                            gw_moved_sibling_keys(
                                state,
                                Some(guild_id),
                                &updated,
                                &attempt_sibling_revs,
                                &attempt_sibling_vless_revs,
                                resp_strictly_newer,
                                &mut skip_other,
                            );
                            state.sync_sibling_guild_settings_from_http(
                                Some(guild_id),
                                &updated,
                                rv,
                                sync_co,
                                apply_co_ui,
                                false,
                                true,
                                &skip_other,
                                &in_flight_other,
                                false,
                            )
                        };
                        if !gseq_current {
                            let mut sibling_changed = false;
                            let mut synced_siblings = false;
                            if let Some(confirmed_hide) = confirmed_hide
                                && (!state.guild_hide_muted_gw_changed_since(
                                    guild_id,
                                    attempt_guild_gw_rev,
                                    attempt_guild_vless_gw_rev,
                                    attempt_guild_base_ver,
                                ) || hide_strictly_newer)
                            {
                                state.record_superseded_confirmed_guild_hide_muted_with_version(
                                    guild_id,
                                    confirmed_hide,
                                    resp_ver,
                                );
                                if let Some(rv) = resp_ver {
                                    sibling_changed = bulk_sync_siblings(&mut state, rv);
                                    synced_siblings = true;
                                }
                            }
                            if !synced_siblings
                                && let Some(rv) = resp_ver
                            {
                                if let Some(h) = confirmed_hide {
                                    state.record_rejected_guild_hide_muted_version(guild_id, rv, h);
                                }
                                sibling_changed = bulk_sync_siblings(&mut state, rv);
                            }
                            if sibling_changed {
                                let _ = events.send(UiEvent::StateChanged);
                            }
                            drop(state);
                            continue;
                        }
                        if let Some(confirmed_hide) = confirmed_hide {
                            let cur_guild_rev = state.guild_hide_muted_rev.get(&guild_id).copied().unwrap_or(0);
                            let gw_unchanged = !state.guild_hide_muted_gw_changed_since(
                                guild_id,
                                attempt_guild_gw_rev,
                                attempt_guild_vless_gw_rev,
                                attempt_guild_base_ver,
                            );
                            let settled_on_confirmed = (cur_guild_rev != attempt_guild_rev || !gw_unchanged)
                                && state.guild_confirmed_hides_muted_channels(guild_id) == confirmed_hide
                                && state.guild_hides_muted_channels(guild_id) == confirmed_hide;
                            if (cur_guild_rev != attempt_guild_rev || !gw_unchanged)
                                && !settled_on_confirmed
                                && !hide_strictly_newer
                            {
                                let mut sibling_changed = false;
                                if state.is_guild_hide_muted_optimistic(guild_id) {
                                    let confirmed = state.guild_confirmed_hides_muted_channels(guild_id);
                                    state.apply_optimistic_guild_hide_muted(guild_id, confirmed, false);
                                    sibling_changed = true;
                                }
                                if let Some(rv) = resp_ver {
                                    state.record_rejected_guild_hide_muted_version(guild_id, rv, confirmed_hide);
                                    sibling_changed |= bulk_sync_siblings(&mut state, rv);
                                }
                                if sibling_changed {
                                    let _ = events.send(UiEvent::StateChanged);
                                }
                                drop(state);
                                continue;
                            }
                            state.apply_confirmed_guild_hide_muted_with_version(
                                guild_id,
                                confirmed_hide,
                                (cur_guild_rev == attempt_guild_rev && gw_unchanged) || hide_strictly_newer,
                                resp_ver,
                            );
                            if let Some(rv) = resp_ver {
                                bulk_sync_siblings(&mut state, rv);
                            }
                            if confirmed_hide != hide {
                                failures.push(BulkGuildFailure {
                                    guild_id,
                                    expected_guild_gen,
                                    expected_gseq: gseq,
                                    target_gw_rev: state.guild_hide_muted_gw_rev.get(&guild_id).copied().unwrap_or(0),
                                    target_vless_gw_rev: state
                                        .guild_hide_muted_versionless_gw_rev
                                        .get(&guild_id)
                                        .copied()
                                        .unwrap_or(0),
                                    target_base_ver: resp_ver
                                        .or_else(|| state.guild_settings_version.get(&Some(guild_id)).copied()),
                                    error: "server rejected hide_muted_channels".to_owned(),
                                });
                            }
                            let _ = events.send(UiEvent::StateChanged);
                            drop(state);
                        } else {
                            if state.is_guild_hide_muted_optimistic(guild_id) {
                                let confirmed = state.guild_confirmed_hides_muted_channels(guild_id);
                                state.apply_optimistic_guild_hide_muted(guild_id, confirmed, false);
                                let _ = events.send(UiEvent::StateChanged);
                            }
                            if state.guild_confirmed_hides_muted_channels(guild_id) != hide {
                                failures.push(BulkGuildFailure {
                                    guild_id,
                                    expected_guild_gen,
                                    expected_gseq: gseq,
                                    target_gw_rev: target_guild_gw_rev,
                                    target_vless_gw_rev: target_guild_vless_gw_rev,
                                    target_base_ver: target_guild_base_ver,
                                    error: "server response omitted hide_muted_channels".to_owned(),
                                });
                            }
                        }
                    }
                    Err(err) => {
                        let mut state = lock(&state);
                        if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                            break;
                        }
                        let map = lock(&guild_hide_muted_seq);
                        if reconcile_bulk_owned_optimistic(&mut state, &map) {
                            let _ = events.send(UiEvent::StateChanged);
                        }
                        if state.current_user_id() != Some(expected_user)
                            || state.ready_generation() != expected_ready_gen
                            || state.default_hide_muted_rev != accepted_dhm_rev
                            || state.default_hide_muted_confirmed() != hide
                        {
                            break;
                        }
                        if aborted_by_guard.load(Ordering::Acquire) {
                            if default_hide_muted_seq.load(Ordering::Relaxed) == seq
                                && map.get(&guild_id).copied() == Some(gseq)
                                && should_record_aborted_bulk_guild_failure(
                                    &state,
                                    guild_id,
                                    hide,
                                    expected_guild_gen,
                                    aborted_unavailable.load(Ordering::Acquire),
                                    target_guild_gw_rev,
                                    target_guild_vless_gw_rev,
                                    target_guild_base_ver,
                                )
                            {
                                failures.push(BulkGuildFailure {
                                    guild_id,
                                    expected_guild_gen,
                                    expected_gseq: gseq,
                                    target_gw_rev: target_guild_gw_rev,
                                    target_vless_gw_rev: target_guild_vless_gw_rev,
                                    target_base_ver: target_guild_base_ver,
                                    error: "community temporarily unavailable".to_owned(),
                                });
                            }
                            continue;
                        }
                        if state.guild_hide_muted_gw_changed_since(
                            guild_id,
                            target_guild_gw_rev,
                            target_guild_vless_gw_rev,
                            target_guild_base_ver,
                        ) {
                            continue;
                        }
                        if default_hide_muted_seq.load(Ordering::Relaxed) == seq
                            && map.get(&guild_id).copied() == Some(gseq)
                            && (state.guilds.get(&guild_id).is_some_and(|g| !g.visiting)
                                || state.unavailable_guilds.contains(&guild_id))
                            && state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_guild_gen
                            && (state.is_guild_hide_muted_optimistic(guild_id)
                                || state.guild_confirmed_hides_muted_channels(guild_id) != hide)
                        {
                            failures.push(BulkGuildFailure {
                                guild_id,
                                expected_guild_gen,
                                expected_gseq: gseq,
                                target_gw_rev: target_guild_gw_rev,
                                target_vless_gw_rev: target_guild_vless_gw_rev,
                                target_base_ver: target_guild_base_ver,
                                error: err.to_string(),
                            });
                        }
                    }
                }
            }

            if !failures.is_empty() {
                let state = lock(&state);
                let map = lock(&guild_hide_muted_seq);
                if !closed.load(Ordering::Acquire)
                    && rest.token_generation() == expected_token_gen
                    && default_hide_muted_seq.load(Ordering::Relaxed) == seq
                    && state.current_user_id() == Some(expected_user)
                    && state.ready_generation() == expected_ready_gen
                    && state.default_hide_muted_rev == accepted_dhm_rev
                    && state.default_hide_muted_confirmed() == hide
                {
                    let mut unresolved_guilds: Vec<(Snowflake, u64)> = Vec::new();
                    let mut last_error: Option<String> = None;
                    for f in &failures {
                        if (state.guilds.get(&f.guild_id).is_some_and(|g| !g.visiting)
                            || state.unavailable_guilds.contains(&f.guild_id))
                            && state.guild_membership_gen.get(&f.guild_id).copied().unwrap_or(0) == f.expected_guild_gen
                            && map.get(&f.guild_id).copied().unwrap_or(0) == f.expected_gseq
                            && !state.guild_hide_muted_gw_changed_since(
                                f.guild_id,
                                f.target_gw_rev,
                                f.target_vless_gw_rev,
                                f.target_base_ver,
                            )
                            && (state.is_guild_hide_muted_optimistic(f.guild_id)
                                || state.guild_confirmed_hides_muted_channels(f.guild_id) != hide)
                        {
                            last_error = Some(f.error.clone());
                            unresolved_guilds.push((f.guild_id, f.expected_guild_gen));
                        }
                    }
                    if let Some(err) = last_error
                        && !unresolved_guilds.is_empty()
                    {
                        let unresolved_count = unresolved_guilds.len();
                        let error = if unresolved_count == 1 {
                            format!("Could not update hidden channels filter: {err}")
                        } else {
                            format!(
                                "Could not update hidden channels filter for {unresolved_count} communities: {err}"
                            )
                        };
                        let _ = events.send(UiEvent::SessionActionFailed {
                            user_id: Some(expected_user),
                            ready_gen: expected_ready_gen,
                            guild_scopes: unresolved_guilds,
                            error,
                        });
                    }
                }
            }
        });
    }

    /// Optimistically mutes or unmutes `channel_id` (inside `guild_id` or `@me`
    /// for DMs), then calls `PATCH /users/@me/guilds/{g|@me}/settings`.
    pub fn set_channel_muted(&self, guild_id: Option<Snowflake>, channel_id: Snowflake, muted: bool) {
        self.update_channel_override(guild_id, channel_id, Some(muted), None, None, None, "Could not update channel mute");
    }

    /// Mutes `channel_id` for `duration_ms` milliseconds (`None` = until unmuted) using the
    /// official `mute_config { end_time, selected_time_window }` shape. Expiry is handled by
    /// `mute_active` on read.
    pub fn set_channel_muted_until(
        &self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        duration_ms: Option<i64>,
    ) {
        let config = mute_config_for(chrono::Utc::now(), duration_ms);
        self.update_channel_override(guild_id, channel_id, Some(true), None, config, None, "Could not update channel mute");
    }

    /// Mutes `guild_id` for `duration_ms` milliseconds (`None` = until unmuted) with the official
    /// `{ muted: true, mute_config }` guild settings shape (`useMuteSheet.ts`).
    pub fn mute_guild(&self, guild_id: Snowflake, duration_ms: Option<i64>) {
        let config = mute_config_for(chrono::Utc::now(), duration_ms);
        self.update_guild_settings_fields(
            guild_id,
            GuildSettingsPatch { muted: Some(true), mute_config: Some(config), ..Default::default() },
            "Could not mute community",
        );
    }

    pub fn mute_category(&self, guild_id: Snowflake, category_id: Snowflake, duration_ms: Option<i64>) {
        let config = mute_config_for(chrono::Utc::now(), duration_ms);
        self.update_channel_override(Some(guild_id), category_id, Some(true), None, config, Some(true), "Could not mute category");
    }

    /// Optimistically updates `message_notifications` (`0`=all, `1`=mentions,
    /// `2`=nothing, `3`=community default) for `channel_id` via
    /// `PATCH /users/@me/guilds/{g|@me}/settings`.
    pub fn set_channel_notification_level(&self, guild_id: Option<Snowflake>, channel_id: Snowflake, level: u8) {
        self.update_channel_override(
            guild_id,
            channel_id,
            None,
            Some(level),
            None,
            None,
            "Could not update notification settings",
        );
    }

    fn update_channel_override(
        &self,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        muted: Option<bool>,
        message_notifications: Option<u8>,
        mute_config: Option<MuteConfig>,
        collapsed: Option<bool>,
        err_prefix: &'static str,
    ) {
        let message_notifications = message_notifications.filter(|&level| level <= INHERIT as u8);
        {
            let mut state = self.state();
            // READY hydrates the existing overrides before a full map can be replaced.
            if state.current_user.is_none() {
                let _ = self.events.send(UiEvent::ActionFailed {
                    error: format!("{err_prefix}: notification settings are still loading"),
                });
                return;
            }
            if self.closed.load(Ordering::Acquire)
                || guild_id.is_some_and(|gid| {
                    state.guild_membership_gen.get(&gid).copied().unwrap_or(0) > 0
                        && !state.guilds.contains_key(&gid)
                        && !state.unavailable_guilds.contains(&gid)
                })
            {
                return;
            }
            let session = self.override_session_key(&state, guild_id);
            let writes = lock(&self.channel_override_writes);
            let effective_existing = effective_override_settings(&state, &writes, guild_id, session);
            let existing = effective_existing.as_ref();
            let current = existing
                .and_then(|s| s.channel_overrides.get(&channel_id))
                .map(normalized_channel_override)
                .unwrap_or_else(|| normalized_channel_override(&StoredChannelOverride::default()));
            let mute_changed = muted.is_some()
                && (muted != current.muted || mute_config.as_ref() != current.mute_config.as_ref().and_then(Option::as_ref));
            let level_changed = message_notifications.is_some() && message_notifications != current.message_notifications;
            let collapse_changed = collapsed.is_some() && collapsed != current.collapsed;
            if !mute_changed && !level_changed && !collapse_changed {
                return;
            }
            let local_mute_config = match (&mute_config, muted) {
                (Some(c), Some(true)) => Some(json!({
                    "end_time": c.end_time,
                    "selected_time_window": c.selected_time_window,
                })),
                _ => None,
            };
            let edit = ChannelOverrideEdit::Fields {
                reset_first: false,
                muted: mute_changed.then_some(muted).flatten(),
                mute_config: mute_changed.then(|| if muted == Some(true) { mute_config.clone() } else { None }),
                message_notifications: level_changed.then_some(message_notifications).flatten(),
                collapsed: collapse_changed.then_some(collapsed).flatten(),
            };
            let mut patch = build_channel_override_patch_with(
                existing,
                channel_id,
                muted,
                message_notifications,
                mute_config,
            );
            if let Some(collapsed) = collapsed
                && let Some(Some(overrides)) = &mut patch.channel_overrides
                && let Some(target) = overrides.get_mut(&channel_id.to_string())
            {
                target.collapsed = Some(collapsed);
            }
            let mut merged = existing_channel_overrides(existing.map(|s| &s.raw));
            drop(writes);
            let key = channel_id.to_string();
            let mut entry = merged
                .get(&key)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            entry.insert("channel_id".to_owned(), Value::String(key.clone()));
            if let Some(m) = muted {
                entry.insert("muted".to_owned(), Value::Bool(m));
                entry.insert("mute_config".to_owned(), local_mute_config.unwrap_or(Value::Null));
            } else {
                entry.entry("muted".to_owned()).or_insert(Value::Bool(false));
            }
            if let Some(level) = message_notifications {
                entry.insert("message_notifications".to_owned(), Value::from(level));
            }
            entry.entry("message_notifications".to_owned()).or_insert(Value::from(INHERIT));
            if let Some(collapsed) = collapsed {
                entry.insert("collapsed".to_owned(), Value::Bool(collapsed));
            } else {
                entry.entry("collapsed".to_owned()).or_insert(Value::Bool(false));
            }
            merged.insert(key, Value::Object(entry));

            state.apply_local_channel_overrides(guild_id, Value::Object(merged));
            self.enqueue_channel_override(&state, guild_id, OverrideWrite {
                patch,
                edits: BTreeMap::from([(channel_id, edit)]),
                attempted_ch_gw_rev: BTreeMap::new(),
                attempted_field_gw_rev: BTreeMap::new(),
                err_prefix,
            });
        }
        let _ = self.events.send(UiEvent::StateChanged);
    }

    /// Favorites mute: applied to the `@favorites` state entry and sent with
    /// `PATCH /users/@me/guilds/@favorites/settings`. Servers that reject the pseudo guild id (400, the
    /// self-hosted server only takes snowflakes) keep the local value, so a failure is only logged.
    pub fn update_favorites_muted(&self, muted: bool) {
        {
            let mut state = self.state();
            state.apply(&Dispatch {
                t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                s: 0,
                d: json!({ "guild_id": "@favorites", "muted": muted }),
            });
        }
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            let patch = GuildSettingsPatch { muted: Some(muted), ..GuildSettingsPatch::default() };
            if let Err(err) = rest.update_favorites_settings(&patch).await {
                tracing::debug!(%err, muted, "favorites mute was not saved to the server");
            }
        });
    }

    /// Optimistically updates top-level guild notification settings fields
    /// (`muted`, `message_notifications`, `suppress_everyone`, `suppress_roles`,
    /// `hide_muted_channels`) via `PATCH /users/@me/guilds/{g}/settings`.
    pub fn update_guild_settings_fields(
        &self,
        guild_id: Snowflake,
        mut patch: GuildSettingsPatch,
        err_prefix: &'static str,
    ) {
        let expected_token_gen = self.rest.token_generation();
        let patch_value = serde_json::to_value(&patch).unwrap_or(Value::Null);
        let patch_obj = patch_value.as_object().cloned().unwrap_or_default();
        let (
            field_seqs,
            in_flight_guard,
            hide_seq,
            expected_user,
            expected_ready_gen,
            expected_guild_gen,
            base_hide_rev,
            base_hide_gw_rev,
            base_hide_base_ver,
        ) = {
            let mut state = self.state();
            let expected_user = state.current_user_id();
            let expected_ready_gen = state.ready_generation();
            let expected_guild_gen = state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0);
            if self.closed.load(Ordering::Acquire)
                || (expected_guild_gen > 0
                    && !state.guilds.contains_key(&guild_id)
                    && !state.unavailable_guilds.contains(&guild_id))
            {
                return;
            }
            if let Some(hide_val) = patch.hide_muted_channels {
                state.apply_optimistic_guild_hide_muted(guild_id, hide_val, true);
            }
            let mut non_hide_obj = patch_obj.clone();
            non_hide_obj.remove("hide_muted_channels");
            let (field_seqs, in_flight_guard) = if !non_hide_obj.is_empty() {
                let seqs: Vec<(String, u64)> = {
                    let mut map = lock(&self.guild_settings_seq);
                    non_hide_obj
                        .keys()
                        .map(|key| {
                            let seq = map.entry((Some(guild_id), key.clone())).or_insert(0);
                            *seq += 1;
                            (key.clone(), *seq)
                        })
                        .collect()
                };
                let keys: Vec<String> = non_hide_obj.keys().cloned().collect();
                let guard = GuildFieldsInFlightGuard::acquire(
                    self.guild_settings_in_flight.clone(),
                    guild_id,
                    keys,
                );
                state.apply_optimistic_guild_settings_fields(guild_id, &non_hide_obj);
                (seqs, guard)
            } else {
                (Vec::new(), None)
            };
            let hide_seq = if patch.hide_muted_channels.is_some() {
                let mut map = lock(&self.guild_hide_muted_seq);
                let seq = map.entry(guild_id).or_insert(0);
                *seq += 1;
                Some(*seq)
            } else {
                None
            };
            let base_hide_rev = state.guild_hide_muted_rev.get(&guild_id).copied().unwrap_or(0);
            let base_hide_gw_rev = state.guild_hide_muted_gw_rev.get(&guild_id).copied().unwrap_or(0);
            let base_hide_base_ver = state.guild_settings_version.get(&Some(guild_id)).copied();
            (
                field_seqs,
                in_flight_guard,
                hide_seq,
                expected_user,
                expected_ready_gen,
                expected_guild_gen,
                base_hide_rev,
                base_hide_gw_rev,
                base_hide_base_ver,
            )
        };
        #[cfg(test)]
        super::lock_sent(&self.sent_guild_settings).push((Some(guild_id), patch.clone()));
        let _ = self.events.send(UiEvent::StateChanged);

        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let guild_settings_seq = self.guild_settings_seq.clone();
        let guild_settings_in_flight = self.guild_settings_in_flight.clone();
        let guild_hide_muted_seq = self.guild_hide_muted_seq.clone();
        let guild_write_locks = self.guild_write_locks.clone();
        let channel_override_writes = self.channel_override_writes.clone();
        let closed = self.closed.clone();
        self.runtime.spawn(async move {
            let _in_flight_guard = in_flight_guard;
            let guild_lock = guild_write_lock_for(&guild_write_locks, Some(guild_id));
            let _guild_guard = guild_lock.lock().await;
            if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                return;
            }
            let mut hide_still_owned = hide_seq.is_some();
            let mut owned_field_seqs: Vec<(String, u64)> = Vec::new();
            let mut base_field_gw_rev: BTreeMap<String, u64> = BTreeMap::new();
            let mut base_field_vless_gw_rev: BTreeMap<String, u64> = BTreeMap::new();
            let mut active_obj = patch_obj.clone();
            let (
                base_hide_vless_gw_rev,
                base_co_gw_rev,
                base_co_vless_gw_rev,
                base_sibling_field_revs,
                base_sibling_field_vless_revs,
                mut non_hide_guard,
            ) = {
                let state_arc = state.clone();
                let mut state = lock(&state);
                if state.current_user_id() != expected_user
                    || state.ready_generation() != expected_ready_gen
                    || state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) != expected_guild_gen
                    || (expected_guild_gen > 0
                        && !state.guilds.contains_key(&guild_id)
                        && !state.unavailable_guilds.contains(&guild_id))
                {
                    return;
                }
                if let Some(hs) = hide_seq
                    && lock(&guild_hide_muted_seq).get(&guild_id).copied() != Some(hs)
                {
                    patch.hide_muted_channels = None;
                    active_obj.remove("hide_muted_channels");
                    hide_still_owned = false;
                }
                let seq_map = lock(&guild_settings_seq);
                for (key, fseq) in field_seqs {
                    if seq_map.get(&(Some(guild_id), key.clone())).copied() == Some(fseq) {
                        base_field_gw_rev.insert(
                            key.clone(),
                            state.guild_field_gw_rev.get(&(Some(guild_id), key.clone())).copied().unwrap_or(0),
                        );
                        base_field_vless_gw_rev.insert(
                            key.clone(),
                            state
                                .guild_field_versionless_gw_rev
                                .get(&(Some(guild_id), key.clone()))
                                .copied()
                                .unwrap_or(0),
                        );
                        owned_field_seqs.push((key, fseq));
                    } else {
                        clear_guild_patch_field(&mut patch, &key);
                        active_obj.remove(&key);
                    }
                }
                let nh_guard = (!hide_still_owned && !owned_field_seqs.is_empty())
                    .then(|| GuildNonHideWriteGuard::acquire_locked(&mut state, state_arc, guild_id));
                (
                    state
                        .guild_hide_muted_versionless_gw_rev
                        .get(&guild_id)
                        .copied()
                        .unwrap_or(0),
                    state.channel_overrides_gw_rev.get(&Some(guild_id)).copied().unwrap_or(0),
                    state
                        .channel_overrides_versionless_gw_rev
                        .get(&Some(guild_id))
                        .copied()
                        .unwrap_or(0),
                    snapshot_guild_field_gw_revs(&state, Some(guild_id)),
                    snapshot_guild_field_vless_gw_revs(&state, Some(guild_id)),
                    nh_guard,
                )
            };
            if active_obj.is_empty() {
                return;
            }
            let attempt_hide_rev = AtomicU64::new(base_hide_rev);
            let attempt_hide_gw_rev = AtomicU64::new(base_hide_gw_rev);
            let attempt_hide_vless_gw_rev = AtomicU64::new(base_hide_vless_gw_rev);
            let attempt_hide_base_ver = std::sync::Mutex::new(base_hide_base_ver);
            let attempt_co_gw_rev = AtomicU64::new(base_co_gw_rev);
            let attempt_co_vless_gw_rev = AtomicU64::new(base_co_vless_gw_rev);
            let attempt_field_gw_rev = std::sync::Mutex::new(base_field_gw_rev);
            let attempt_field_vless_gw_rev = std::sync::Mutex::new(base_field_vless_gw_rev);
            let attempt_sibling_field_revs = std::sync::Mutex::new(base_sibling_field_revs);
            let attempt_sibling_field_vless_revs = std::sync::Mutex::new(base_sibling_field_vless_revs);
            let should_send_patch = || -> bool {
                if closed.load(Ordering::Acquire) || rest.token_generation() != expected_token_gen {
                    return false;
                }
                let snapshot = {
                    let s = lock(&state);
                    let valid = s.current_user_id() == expected_user
                        && s.ready_generation() == expected_ready_gen
                        && s.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == expected_guild_gen
                        && (expected_guild_gen == 0
                            || s.guilds.contains_key(&guild_id)
                            || s.unavailable_guilds.contains(&guild_id));
                    valid.then(|| {
                        let hide_revs = (
                            s.guild_hide_muted_rev.get(&guild_id).copied().unwrap_or(0),
                            s.guild_hide_muted_gw_rev.get(&guild_id).copied().unwrap_or(0),
                            s.guild_hide_muted_versionless_gw_rev
                                .get(&guild_id)
                                .copied()
                                .unwrap_or(0),
                            s.guild_settings_version.get(&Some(guild_id)).copied(),
                            s.channel_overrides_gw_rev.get(&Some(guild_id)).copied().unwrap_or(0),
                            s.channel_overrides_versionless_gw_rev
                                .get(&Some(guild_id))
                                .copied()
                                .unwrap_or(0),
                        );
                        let mut field_gw_revs = BTreeMap::new();
                        let mut field_vless_gw_revs = BTreeMap::new();
                        for (k, _) in &owned_field_seqs {
                            field_gw_revs.insert(
                                k.clone(),
                                s.guild_field_gw_rev.get(&(Some(guild_id), k.clone())).copied().unwrap_or(0),
                            );
                            field_vless_gw_revs.insert(
                                k.clone(),
                                s.guild_field_versionless_gw_rev
                                    .get(&(Some(guild_id), k.clone()))
                                    .copied()
                                    .unwrap_or(0),
                            );
                        }
                        let sibling_field_revs = snapshot_guild_field_gw_revs(&s, Some(guild_id));
                        let sibling_field_vless_revs = snapshot_guild_field_vless_gw_revs(&s, Some(guild_id));
                        (
                            hide_revs,
                            field_gw_revs,
                            field_vless_gw_revs,
                            sibling_field_revs,
                            sibling_field_vless_revs,
                        )
                    })
                };
                let Some((
                    (
                        cur_hide_rev,
                        cur_hide_gw_rev,
                        cur_hide_vless_gw_rev,
                        cur_hide_base_ver,
                        cur_co_gw_rev,
                        cur_co_vless_gw_rev,
                    ),
                    cur_field_gw_revs,
                    cur_field_vless_gw_revs,
                    cur_sibling_revs,
                    cur_sibling_vless_revs,
                )) = snapshot
                else {
                    return false;
                };
                let hide_ok = hide_still_owned
                    && hide_seq.is_some_and(|hs| lock(&guild_hide_muted_seq).get(&guild_id).copied() == Some(hs));
                let any_field_ok = if owned_field_seqs.is_empty() {
                    false
                } else {
                    let seq_map = lock(&guild_settings_seq);
                    owned_field_seqs
                        .iter()
                        .any(|(k, fs)| seq_map.get(&(Some(guild_id), k.clone())).copied() == Some(*fs))
                };
                if hide_ok || any_field_ok {
                    attempt_hide_rev.store(cur_hide_rev, Ordering::Release);
                    attempt_hide_gw_rev.store(cur_hide_gw_rev, Ordering::Release);
                    attempt_hide_vless_gw_rev.store(cur_hide_vless_gw_rev, Ordering::Release);
                    *lock(&attempt_hide_base_ver) = cur_hide_base_ver;
                    attempt_co_gw_rev.store(cur_co_gw_rev, Ordering::Release);
                    attempt_co_vless_gw_rev.store(cur_co_vless_gw_rev, Ordering::Release);
                    *lock(&attempt_field_gw_rev) = cur_field_gw_revs;
                    *lock(&attempt_field_vless_gw_rev) = cur_field_vless_gw_revs;
                    *lock(&attempt_sibling_field_revs) = cur_sibling_revs;
                    *lock(&attempt_sibling_field_vless_revs) = cur_sibling_vless_revs;
                    true
                } else {
                    false
                }
            };
            let res = rest
                .update_guild_settings_guarded(
                    &guild_id.to_string(),
                    &patch,
                    expected_token_gen,
                    Some(&should_send_patch),
                )
                .await;
            let attempt_hide_rev = attempt_hide_rev.load(Ordering::Acquire);
            let attempt_hide_gw_rev = attempt_hide_gw_rev.load(Ordering::Acquire);
            let attempt_hide_vless_gw_rev = attempt_hide_vless_gw_rev.load(Ordering::Acquire);
            let attempt_hide_base_ver = *lock(&attempt_hide_base_ver);
            let attempt_co_gw_rev = attempt_co_gw_rev.load(Ordering::Acquire);
            let attempt_co_vless_gw_rev = attempt_co_vless_gw_rev.load(Ordering::Acquire);
            let attempt_field_gw_rev = lock(&attempt_field_gw_rev).clone();
            let attempt_field_vless_gw_rev = lock(&attempt_field_vless_gw_rev).clone();
            let attempt_sibling_field_revs = lock(&attempt_sibling_field_revs).clone();
            let attempt_sibling_field_vless_revs = lock(&attempt_sibling_field_vless_revs).clone();
            let mut state = lock(&state);
            if closed.load(Ordering::Acquire)
                || rest.token_generation() != expected_token_gen
                || state.current_user_id() != expected_user
                || state.ready_generation() != expected_ready_gen
                || state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) != expected_guild_gen
                || (expected_guild_gen > 0
                    && !state.guilds.contains_key(&guild_id)
                    && !state.unavailable_guilds.contains(&guild_id))
            {
                if let Some(g) = non_hide_guard.as_mut() {
                    g.finish(&mut state);
                }
                return;
            }
            let hide_current = hide_still_owned
                && hide_seq.is_some_and(|hs| lock(&guild_hide_muted_seq).get(&guild_id).copied() == Some(hs));
            let still_owned_keys: BTreeSet<String> = {
                let seq_map = lock(&guild_settings_seq);
                owned_field_seqs
                    .iter()
                    .filter(|(k, fs)| seq_map.get(&(Some(guild_id), k.clone())).copied() == Some(*fs))
                    .map(|(k, _)| k.clone())
                    .collect()
            };
            let owned_keys: BTreeSet<String> = owned_field_seqs.iter().map(|(k, _)| k.clone()).collect();
            match res {
                Ok(updated) => {
                    let resp_ver = updated.get("version").and_then(Value::as_i64);
                    let claimed_deferred = non_hide_guard
                        .as_mut()
                        .is_some_and(|g| g.finish_with_http(&mut state, resp_ver, Some(&updated)));
                    let known_ver = state.guild_settings_version.get(&Some(guild_id)).copied();
                    let resp_stale_ver = matches!((resp_ver, known_ver), (Some(rv), Some(kv)) if rv < kv);
                    let resp_strictly_newer = matches!((resp_ver, known_ver), (Some(rv), Some(kv)) if rv > kv);
                    let hide_strictly_newer = resp_strictly_newer
                        && state
                            .guild_hide_muted_versionless_gw_rev
                            .get(&guild_id)
                            .copied()
                            .unwrap_or(0)
                            == attempt_hide_vless_gw_rev;
                    let co_strictly_newer = resp_strictly_newer
                        && state
                            .channel_overrides_versionless_gw_rev
                            .get(&Some(guild_id))
                            .copied()
                            .unwrap_or(0)
                            == attempt_co_vless_gw_rev;
                    if resp_stale_ver {
                        let mut changed = false;
                        if hide_current && state.is_guild_hide_muted_optimistic(guild_id) {
                            let confirmed = state.guild_confirmed_hides_muted_channels(guild_id);
                            state.apply_optimistic_guild_hide_muted(guild_id, confirmed, false);
                            changed = true;
                        }
                        if !still_owned_keys.is_empty() {
                            state.set_guild_settings_fields_optimistic(
                                guild_id,
                                still_owned_keys.iter().cloned(),
                                false,
                            );
                            let mut revert_map = Map::new();
                            for key in &still_owned_keys {
                                if let Some(val) = state.guild_confirmed_field(guild_id, key) {
                                    revert_map.insert(key.clone(), val);
                                }
                            }
                            if !revert_map.is_empty() {
                                state.apply_local_guild_settings_fields(Some(guild_id), &revert_map);
                                changed = true;
                            }
                        }
                        if hide_current
                            && let Some(req_hide) = patch.hide_muted_channels
                            && state.guild_confirmed_hides_muted_channels(guild_id) != req_hide
                        {
                            let resp_hide = updated.get("hide_muted_channels").and_then(Value::as_bool);
                            if resp_hide != Some(req_hide) {
                                let reason = if resp_hide.is_none() {
                                    "server response omitted hide_muted_channels"
                                } else {
                                    "server rejected hide_muted_channels"
                                };
                                let _ = events.send(UiEvent::SessionActionFailed {
                                    user_id: expected_user,
                                    ready_gen: expected_ready_gen,
                                    guild_scopes: vec![(guild_id, expected_guild_gen)],
                                    error: format!("{err_prefix}: {reason}"),
                                });
                            }
                        }
                        if changed {
                            let _ = events.send(UiEvent::StateChanged);
                        }
                        return;
                    }
                    let mut changed = false;
                    let mut omitted_hide = false;
                    let mut rejected_hide = false;
                    if hide_still_owned {
                        if let Some(confirmed_hide) = updated.get("hide_muted_channels").and_then(Value::as_bool) {
                            if hide_current {
                                let cur_rev = state.guild_hide_muted_rev.get(&guild_id).copied().unwrap_or(0);
                                let gw_unchanged = !state.guild_hide_muted_gw_changed_since(
                                    guild_id,
                                    attempt_hide_gw_rev,
                                    attempt_hide_vless_gw_rev,
                                    attempt_hide_base_ver,
                                );
                                let settled_on_confirmed = (cur_rev != attempt_hide_rev || !gw_unchanged)
                                    && state.guild_confirmed_hides_muted_channels(guild_id) == confirmed_hide
                                    && state.guild_hides_muted_channels(guild_id) == confirmed_hide;
                                if (cur_rev == attempt_hide_rev && gw_unchanged)
                                    || settled_on_confirmed
                                    || hide_strictly_newer
                                {
                                    state.apply_confirmed_guild_hide_muted_with_version(
                                        guild_id,
                                        confirmed_hide,
                                        (cur_rev == attempt_hide_rev && gw_unchanged) || hide_strictly_newer,
                                        resp_ver,
                                    );
                                    changed = true;
                                    if patch.hide_muted_channels.is_some_and(|req| req != confirmed_hide) {
                                        rejected_hide = true;
                                    }
                                } else if let Some(rv) = resp_ver {
                                    state.record_rejected_guild_hide_muted_version(guild_id, rv, confirmed_hide);
                                }
                            } else if !state.guild_hide_muted_gw_changed_since(
                                guild_id,
                                attempt_hide_gw_rev,
                                attempt_hide_vless_gw_rev,
                                attempt_hide_base_ver,
                            ) || hide_strictly_newer
                            {
                                state.record_superseded_confirmed_guild_hide_muted_with_version(
                                    guild_id,
                                    confirmed_hide,
                                    resp_ver,
                                );
                            } else if let Some(rv) = resp_ver {
                                state.record_rejected_guild_hide_muted_version(guild_id, rv, confirmed_hide);
                            }
                        } else if hide_current
                            && state.guild_hide_muted_rev.get(&guild_id).copied().unwrap_or(0) == base_hide_rev
                        {
                            let confirmed = state.guild_confirmed_hides_muted_channels(guild_id);
                            state.apply_optimistic_guild_hide_muted(guild_id, confirmed, false);
                            changed = true;
                            omitted_hide = true;
                        }
                    }
                    if !owned_keys.is_empty() && let Some(updated_map) = updated.as_object() {
                        let mut confirmed_fields = Map::new();
                        let mut apply_map = Map::new();
                        for (key, value) in updated_map {
                            let vless_unchanged = state
                                .guild_field_versionless_gw_rev
                                .get(&(Some(guild_id), key.clone()))
                                .copied()
                                .unwrap_or(0)
                                == attempt_field_vless_gw_rev.get(key).copied().unwrap_or(0);
                            if owned_keys.contains(key)
                                && (state.guild_field_gw_rev.get(&(Some(guild_id), key.clone())).copied().unwrap_or(0)
                                    == attempt_field_gw_rev.get(key).copied().unwrap_or(0)
                                    || (resp_strictly_newer && vless_unchanged))
                            {
                                confirmed_fields.insert(key.clone(), value.clone());
                                if still_owned_keys.contains(key) {
                                    apply_map.insert(key.clone(), value.clone());
                                }
                            }
                        }
                        if !confirmed_fields.is_empty() {
                            state.confirm_guild_settings_fields(Some(guild_id), &confirmed_fields);
                        }
                        if !apply_map.is_empty() {
                            state.apply_local_guild_settings_fields(Some(guild_id), &apply_map);
                            changed = true;
                        }
                    }
                    if !still_owned_keys.is_empty() {
                        state.set_guild_settings_fields_optimistic(
                            guild_id,
                            still_owned_keys.iter().cloned(),
                            false,
                        );
                    }
                    drop(_in_flight_guard);
                    if let Some(rv) = resp_ver {
                        let apply_co_ui = !lock(&channel_override_writes).contains_key(&Some(guild_id));
                        let sync_co = state.channel_overrides_gw_rev.get(&Some(guild_id)).copied().unwrap_or(0)
                            == attempt_co_gw_rev
                            || co_strictly_newer;
                        let sync_hide = !hide_still_owned
                            && (!state.guild_hide_muted_gw_changed_since(
                                guild_id,
                                attempt_hide_gw_rev,
                                attempt_hide_vless_gw_rev,
                                attempt_hide_base_ver,
                            ) || hide_strictly_newer);
                        let mut skip_other = owned_keys.clone();
                        gw_moved_sibling_keys(
                            &state,
                            Some(guild_id),
                            &updated,
                            &attempt_sibling_field_revs,
                            &attempt_sibling_field_vless_revs,
                            resp_strictly_newer,
                            &mut skip_other,
                        );
                        let in_flight_other = in_flight_guild_fields(&guild_settings_in_flight, Some(guild_id));
                        if state.sync_sibling_guild_settings_from_http(
                            Some(guild_id),
                            &updated,
                            rv,
                            sync_co,
                            apply_co_ui,
                            sync_hide,
                            true,
                            &skip_other,
                            &in_flight_other,
                            claimed_deferred,
                        ) {
                            changed = true;
                        }
                        if !hide_still_owned
                            && !sync_hide
                            && let Some(h) = updated.get("hide_muted_channels").and_then(Value::as_bool)
                        {
                            state.record_rejected_guild_hide_muted_version(guild_id, rv, h);
                        }
                    }
                    if changed {
                        let _ = events.send(UiEvent::StateChanged);
                    }
                    if omitted_hide {
                        let _ = events.send(UiEvent::SessionActionFailed {
                            user_id: expected_user,
                            ready_gen: expected_ready_gen,
                            guild_scopes: vec![(guild_id, expected_guild_gen)],
                            error: format!("{err_prefix}: server response omitted hide_muted_channels"),
                        });
                    } else if rejected_hide {
                        let _ = events.send(UiEvent::SessionActionFailed {
                            user_id: expected_user,
                            ready_gen: expected_ready_gen,
                            guild_scopes: vec![(guild_id, expected_guild_gen)],
                            error: format!("{err_prefix}: server rejected hide_muted_channels"),
                        });
                    }
                }
                Err(err) => {
                    if !still_owned_keys.is_empty() {
                        state.set_guild_settings_fields_optimistic(
                            guild_id,
                            still_owned_keys.iter().cloned(),
                            false,
                        );
                    }
                    let mut revert_map = Map::new();
                    for key in &still_owned_keys {
                        let prev_val = state.guild_confirmed_field(guild_id, key).unwrap_or(Value::Null);
                        revert_map.insert(key.clone(), prev_val);
                    }
                    let mut reverted_any = false;
                    if hide_current
                        && state.guild_hide_muted_rev.get(&guild_id).copied().unwrap_or(0) == base_hide_rev
                    {
                        let confirmed = state.guild_confirmed_hides_muted_channels(guild_id);
                        state.apply_optimistic_guild_hide_muted(guild_id, confirmed, false);
                        reverted_any = true;
                    }
                    if !revert_map.is_empty() {
                        state.apply_local_guild_settings_fields(Some(guild_id), &revert_map);
                        reverted_any = true;
                    }
                    if let Some(g) = non_hide_guard.as_mut() {
                        g.finish(&mut state);
                    }
                    if reverted_any {
                        let _ = events.send(UiEvent::SessionActionFailed {
                            user_id: expected_user,
                            ready_gen: expected_ready_gen,
                            guild_scopes: vec![(guild_id, expected_guild_gen)],
                            error: format!("{err_prefix}: {err}"),
                        });
                        let _ = events.send(UiEvent::StateChanged);
                    }
                }
            }
        });
    }

    pub fn set_guild_hide_muted_channels(&self, guild_id: Snowflake, hide: bool) {
        self.update_guild_settings_fields(
            guild_id,
            GuildSettingsPatch {
                hide_muted_channels: Some(hide),
                ..Default::default()
            },
            "Could not update hidden channels filter",
        );
    }

    /// Removes `channel_id` from `channel_overrides` for `guild_id` while
    /// preserving sibling overrides, rolling back on REST error.
    pub fn remove_channel_override(&self, guild_id: Snowflake, channel_id: Snowflake) {
        let key = Some(guild_id);
        {
            let mut state = self.state();
            if state.current_user.is_none() {
                let _ = self.events.send(UiEvent::ActionFailed {
                    error: "Could not remove channel override: notification settings are still loading".to_owned(),
                });
                return;
            }
            if self.closed.load(Ordering::Acquire)
                || (state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) > 0
                    && !state.guilds.contains_key(&guild_id)
                    && !state.unavailable_guilds.contains(&guild_id))
            {
                return;
            }
            let session = self.override_session_key(&state, key);
            let writes = lock(&self.channel_override_writes);
            let effective_existing = effective_override_settings(&state, &writes, key, session);
            let existing = effective_existing.as_ref();
            let mut merged = existing_channel_overrides(existing.map(|s| &s.raw));
            let Some(_) = merged.remove(&channel_id.to_string()) else {
                return;
            };
            let patch = build_remove_channel_override_patch(existing, channel_id);
            drop(writes);
            state.apply_local_channel_overrides(key, Value::Object(merged));
            self.enqueue_channel_override(&state, key, OverrideWrite {
                patch,
                edits: BTreeMap::from([(channel_id, ChannelOverrideEdit::Remove)]),
                attempted_ch_gw_rev: BTreeMap::new(),
                attempted_field_gw_rev: BTreeMap::new(),
                err_prefix: "Could not remove channel override",
            });
        }
        let _ = self.events.send(UiEvent::StateChanged);
    }

    pub fn fetch_entrance_sounds(
        &self,
    ) -> tokio::task::JoinHandle<Result<fluxer_client_core::rest::EntranceSoundLibrary, String>> {
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            rest.list_entrance_sounds().await.map_err(|err| format!("Could not load entrance sounds: {err}"))
        })
    }

    pub fn set_entrance_sound(
        &self,
        scope: fluxer_client_core::rest::EntranceSoundScope,
        sound_id: Option<String>,
    ) -> tokio::task::JoinHandle<Result<(), String>> {
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            rest.set_entrance_sound(scope, sound_id.as_deref())
                .await
                .map_err(|err| format!("Could not update entrance sound: {err}"))
        })
    }

    /// Downloads another member's entrance sound clip and plays it once at `volume_percent`.
    /// Download and decode failures (including m4a, which rodio is not built for) are logged only.
    pub fn play_entrance_sound_clip(&self, url: String, hash: String, volume_percent: u16) {
        self.runtime.spawn(async move {
            match crate::notify::entrance::fetch_bytes(&url, &hash).await {
                Ok(bytes) => crate::notify::entrance::play_in_background(bytes, volume_percent),
                Err(err) => {
                    crate::notify::entrance::FAILED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    tracing::warn!(%err, "entrance sound download failed");
                }
            }
        });
    }

    pub fn upload_entrance_sound(
        &self,
        name: String,
        audio_base64: String,
    ) -> tokio::task::JoinHandle<Result<fluxer_client_core::rest::EntranceSound, String>> {
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            rest.upload_entrance_sound(&name, &audio_base64)
                .await
                .map_err(|err| format!("Could not upload entrance sound: {err}"))
        })
    }

    pub fn rename_entrance_sound(&self, sound_id: String, name: String) -> tokio::task::JoinHandle<Result<(), String>> {
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            rest.rename_entrance_sound(&sound_id, &name)
                .await
                .map(|_| ())
                .map_err(|err| format!("Could not rename entrance sound: {err}"))
        })
    }

    pub fn delete_entrance_sound(&self, sound_id: String) -> tokio::task::JoinHandle<Result<(), String>> {
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            rest.delete_entrance_sound(&sound_id)
                .await
                .map_err(|err| format!("Could not delete entrance sound: {err}"))
        })
    }

    /// Asks the server to fan the own entrance sound out to the channel. The server rejects the
    /// request until it sees the sender's voice state in the channel (HTTP 400 right after the
    /// LiveKit connect), so a rejected request is retried a few times.
    pub fn play_entrance_sound(&self, channel_id: Snowflake, sound_id: String) {
        const ATTEMPTS: u32 = 5;
        const RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(900);
        let rest = self.rest.clone();
        self.runtime.spawn(async move {
            for attempt in 1..=ATTEMPTS {
                match rest.play_entrance_sound(channel_id, &sound_id).await {
                    Ok(()) => {
                        crate::notify::entrance::REQUESTS_OK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        return;
                    }
                    Err(err) => {
                        tracing::debug!(%err, %channel_id, %sound_id, attempt, "entrance sound playback request failed");
                        *crate::notify::entrance::REQUEST_ERROR
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = format!("{err} (attempt {attempt})");
                        if attempt < ATTEMPTS {
                            tokio::time::sleep(RETRY_DELAY).await;
                        }
                    }
                }
            }
            crate::notify::entrance::REQUESTS_FAILED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_with_overrides(overrides: Value) -> Dispatch {
        Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "fixture",
                "user": {"id": "100", "username": "me"},
                "user_guild_settings": [
                    {"guild_id": "1", "channel_overrides": overrides},
                    {"guild_id": null, "channel_overrides": overrides}
                ]
            }),
        }
    }

    #[test]
    fn full_map_patches_preserve_fields_in_guilds_and_dms() {
        let mut state = ClientState::new();
        let config = json!({"selected_time_window": 900_000, "end_time": "2026-01-01T00:15:00.000Z"});
        let original = json!({
            "11": {"collapsed": true, "muted": false, "message_notifications": 0, "unread_badges": 0, "flags": 8192},
            "12": {"collapsed": false, "muted": true, "message_notifications": 1, "unread_badges": 1, "flags": 16384, "mute_config": config},
            "13": {"collapsed": true, "muted": false, "message_notifications": 2, "unread_badges": 2},
            "14": {"collapsed": false, "muted": false, "message_notifications": 3, "unread_badges": 3},
            "15": {"collapsed": false, "muted": false, "message_notifications": 99, "unread_badges": null},
            "16": {"collapsed": false, "muted": false, "unread_badges": 0},
            "17": {"collapsed": false, "muted": false, "message_notifications": -1, "unread_badges": 256}
        });
        state.apply(&ready_with_overrides(original.clone()));
        let mut expected = original;
        expected["11"].as_object_mut().unwrap().remove("flags");
        expected["12"].as_object_mut().unwrap().remove("flags");
        expected["15"]["message_notifications"] = json!(3);
        expected["16"]["message_notifications"] = json!(3);
        expected["17"]["message_notifications"] = json!(3);
        expected["17"]["unread_badges"] = Value::Null;

        for guild in [Some(Snowflake(1)), None] {
            let existing = state.guild_settings.get(&guild);
            let mut muted = expected.clone();
            muted["11"]["muted"] = json!(true);
            muted["11"]["mute_config"] = Value::Null;
            let mut notification = expected.clone();
            notification["12"]["message_notifications"] = json!(2);
            let mut added = expected.clone();
            added["18"] = json!({
                "collapsed": false, "message_notifications": 3, "muted": true,
                "mute_config": null, "unread_badges": null
            });
            let mut removed = expected.clone();
            removed.as_object_mut().unwrap().remove("11");
            for (patch, expected) in [
                (build_channel_mute_patch(existing, Snowflake(11), true), muted),
                (build_channel_override_patch(existing, Snowflake(12), None, Some(2)), notification),
                (build_channel_mute_patch(existing, Snowflake(18), true), added),
                (build_remove_channel_override_patch(existing, Snowflake(11)), removed),
            ] {
                assert_eq!(serde_json::to_value(patch).unwrap()["channel_overrides"], expected);
            }
        }
    }

    #[test]
    fn new_channel_timed_and_indefinite_mutes_serialize_required_fields() {
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).single().unwrap();
        for (duration, config) in [
            (Some(900_000), json!({"end_time": "2026-01-01T00:15:00.000Z", "selected_time_window": 900_000})),
            (None, Value::Null),
        ] {
            let patch = build_channel_override_patch_with(
                None, Snowflake(11), Some(true), None, mute_config_for(now, duration),
            );
            assert_eq!(serde_json::to_value(patch).unwrap(), json!({
                "channel_overrides": {
                    "11": {"collapsed": false, "message_notifications": 3, "muted": true, "mute_config": config, "unread_badges": null}
                }
            }));
        }
    }

    #[test]
    fn channel_override_patch_waits_for_ready() {
        let rt = crate::tests::runtime();
        let (backend, mut events) = Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
        let guild = Some(Snowflake(1));
        let channel = Snowflake(11);
        backend.set_channel_muted(guild, channel, true);
        backend.set_channel_muted(None, channel, true);
        backend.remove_channel_override(guild.unwrap(), channel);
        assert!(backend.state().guild_settings.is_empty());
        assert!(super::super::lock_sent(&backend.sent_guild_settings).is_empty());
        assert!(lock(&backend.guild_settings_seq).is_empty());
        for _ in 0..3 {
            assert!(matches!(events.try_recv(), Ok(UiEvent::ActionFailed { .. })));
        }
    }

    #[test]
    fn unchanged_channel_overrides_do_not_send_a_patch() {
        let rt = crate::tests::runtime();
        let (backend, mut events) = Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
        backend.state().apply(&ready_with_overrides(json!({
            "11": {"muted": true, "message_notifications": 1, "mute_config": null}
        })));
        let guild = Snowflake(1);
        let channel = Snowflake(11);
        backend.set_channel_muted(Some(guild), channel, true);
        backend.set_channel_notification_level(None, channel, 1);
        backend.set_channel_notification_level(Some(guild), channel, 99);
        backend.set_channel_notification_level(Some(guild), Snowflake(12), INHERIT as u8);
        backend.set_channel_muted(Some(guild), Snowflake(12), false);
        backend.remove_channel_override(guild, Snowflake(12));
        assert!(super::super::lock_sent(&backend.sent_guild_settings).is_empty());
        assert!(lock(&backend.guild_settings_seq).is_empty());
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn pending_channel_patch_coalesces_changes_including_before_gateway_ack() {
        let rt = crate::tests::runtime();
        let (backend, _) = Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
        backend.state().apply(&ready_with_overrides(json!({})));
        let guild = Some(Snowflake(1));
        backend.set_channel_muted_until(guild, Snowflake(11), Some(900_000));
        assert_eq!(backend.state().guild_settings[&guild].raw["channel_overrides"]["11"]["message_notifications"], 3);
        // An older settings event must not become the base of the next full replacement.
        backend.state().apply(&ready_with_overrides(json!({})));
        backend.set_channel_muted(guild, Snowflake(12), true);
        backend.set_channel_notification_level(guild, Snowflake(12), 1);
        let sent = super::super::lock_sent(&backend.sent_guild_settings);
        assert_eq!(sent.len(), 3);
        let first = serde_json::to_value(&sent[0].1).unwrap();
        let writes = lock(&backend.channel_override_writes);
        let pending = writes[&guild].pending.as_ref().unwrap();
        let latest = serde_json::to_value(&pending.patch).unwrap();
        assert_eq!(pending.patch, sent[2].1);
        assert_eq!(
            pending.edits.get(&Snowflake(12)),
            Some(&ChannelOverrideEdit::Fields {
                reset_first: false,
                muted: Some(true),
                mute_config: Some(None),
                message_notifications: Some(1),
                collapsed: None,
            })
        );
        assert_eq!(first["channel_overrides"]["11"], latest["channel_overrides"]["11"]);
        assert_eq!(latest["channel_overrides"]["12"]["message_notifications"], 1);
        assert_eq!(latest["channel_overrides"]["12"]["muted"], true);
    }

    #[tokio::test]
    async fn channel_override_http_success_and_failure_reconcile_local_state() {
        use fluxer_client_core::rest::{ClientIdentity, Endpoints, RestClient, RestConfig, SecretToken, TransportPolicy};
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::time::timeout;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let response = json!({
            "guild_id": "1",
            "channel_overrides": {
                "11": {"collapsed": false, "muted": true, "message_notifications": 3, "unread_badges": null},
                "12": {"collapsed": true, "muted": false, "message_notifications": 1, "unread_badges": 0, "flags": 8192}
            }
        });
        let body = response.to_string();
        let server = tokio::spawn(async move {
            for (status, response_body, muted, badges) in [(200, body.as_str(), true, 2), (400, "{}", false, 0)] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line);
                }
                assert!(headers.starts_with("PATCH /api/v1/users/@me/guilds/1/settings HTTP/1.1\r\n"));
                let headers = headers.to_ascii_lowercase();
                assert!(headers.contains("x-fluxer-features: view_channel_members_permission\r\n"));
                let len = headers.lines().find_map(|line| line.strip_prefix("content-length: ")).unwrap().parse().unwrap();
                let mut request = vec![0; len];
                stream.read_exact(&mut request).await.unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&request).unwrap(), json!({
                    "channel_overrides": {
                        "11": {"collapsed": false, "muted": muted, "message_notifications": 3, "mute_config": null, "unread_badges": null},
                        "12": {"collapsed": true, "muted": false, "message_notifications": 1, "unread_badges": badges}
                    }
                }));
                let reply = format!(
                    "HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                    response_body.len()
                );
                stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let endpoints = Endpoints {
            api_code_version: 1,
            api: format!("http://{addr}/api"),
            gateway: format!("ws://{addr}/gateway"),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: format!("http://{addr}/.well-known/fluxer"),
            document: json!({}),
        };
        let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
        config.policy = TransportPolicy { allow_insecure_loopback: true };
        let rest = RestClient::new(config).unwrap();
        rest.set_token(Some(SecretToken::new("fixture-token"))).await;
        let (backend, mut events) = Backend::new(tokio::runtime::Handle::current(), Arc::new(rest), None);
        backend.state().apply(&ready_with_overrides(json!({
            "12": {"collapsed": true, "muted": false, "message_notifications": 1, "unread_badges": 2, "flags": 8192}
        })));
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(11), true);
        assert!(matches!(events.try_recv().unwrap(), UiEvent::StateChanged));
        assert!(matches!(timeout(Duration::from_secs(5), events.recv()).await.unwrap(), Some(UiEvent::StateChanged)));
        assert_eq!(backend.state().guild_settings[&Some(Snowflake(1))].raw, response);

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(11), false);
        assert!(matches!(events.try_recv().unwrap(), UiEvent::StateChanged));
        assert!(
            timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .as_ref()
                .and_then(UiEvent::action_failed_error)
                .is_some()
        );
        timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
        let state = backend.state();
        let settings = &state.guild_settings[&Some(Snowflake(1))];
        assert_eq!(settings.raw, response);
        assert_eq!(settings.channel_overrides[&Snowflake(12)].unread_badges, Some(0));
        assert_eq!(settings.channel_overrides[&Snowflake(12)].flags, Some(8192));
    }

    #[test]
    fn first_channel_override_carries_every_field_the_server_requires() {
        // The server's `ChannelOverrideSchema` rejects an override without collapsed/message_notifications/muted.
        let channel = Snowflake(7);
        let patch = build_channel_override_patch(None, channel, Some(true), None);
        let overrides = patch.channel_overrides.flatten().expect("overrides map");
        let ov = overrides.get(&channel.to_string()).expect("target override");
        assert_eq!(ov.message_notifications, Some(3));
        assert_eq!(ov.muted, Some(true));
        assert_eq!(ov.collapsed, Some(false));
        let json = serde_json::to_value(&ov).expect("serialize");
        assert!(json.get("message_notifications").is_some());
    }

    #[test]
    fn channel_notification_level_patch_preserves_muted_collapsed_and_siblings() {
        let mut state = ClientState::new();
        state.apply(&ready_with_overrides(json!({})));
        let guild = Snowflake(1);
        let target = Snowflake(11);
        let sibling = Snowflake(12);
        state.apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 1,
            d: json!({
                "guild_id": guild.to_string(),
                "channel_overrides": {
                    target.to_string(): {
                        "channel_id": target.to_string(),
                        "collapsed": false,
                        "message_notifications": 0,
                        "muted": true
                    },
                    sibling.to_string(): {
                        "channel_id": sibling.to_string(),
                        "collapsed": true,
                        "message_notifications": 2,
                        "muted": false
                    }
                }
            }),
        });

        let patch = build_channel_override_patch(state.guild_settings.get(&Some(guild)), target, None, Some(1));
        let overrides = patch.channel_overrides.flatten().expect("overrides map");
        assert_eq!(overrides.len(), 2);
        let target_ov = overrides.get(&target.to_string()).expect("target override");
        assert_eq!(target_ov.message_notifications, Some(1));
        assert_eq!(target_ov.muted, Some(true));
        assert_eq!(target_ov.collapsed, Some(false));
        let sibling_ov = overrides.get(&sibling.to_string()).expect("sibling override");
        assert_eq!(sibling_ov.message_notifications, Some(2));
        assert_eq!(sibling_ov.muted, Some(false));
    }

    #[test]
    fn channel_mute_patch_preserves_siblings_and_target_fields() {
        let mut state = ClientState::new();
        state.apply(&ready_with_overrides(json!({})));
        let guild = Snowflake(1);
        let target = Snowflake(11);
        let sibling = Snowflake(12);
        state.apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 1,
            d: json!({
                "guild_id": guild.to_string(),
                "channel_overrides": {
                    target.to_string(): {
                        "channel_id": target.to_string(),
                        "collapsed": true,
                        "message_notifications": 2,
                        "muted": false
                    },
                    sibling.to_string(): {
                        "channel_id": sibling.to_string(),
                        "collapsed": false,
                        "message_notifications": 1,
                        "muted": true
                    }
                }
            }),
        });

        let patch = build_channel_mute_patch(state.guild_settings.get(&Some(guild)), target, true);
        let overrides = patch.channel_overrides.flatten().expect("overrides map");
        assert_eq!(overrides.len(), 2);
        let target_ov = overrides.get(&target.to_string()).expect("target override");
        assert_eq!(target_ov.muted, Some(true));
        assert_eq!(target_ov.collapsed, Some(true));
        assert_eq!(target_ov.message_notifications, Some(2));
        let sibling_ov = overrides.get(&sibling.to_string()).expect("sibling override");
        assert_eq!(sibling_ov.muted, Some(true));
        assert_eq!(sibling_ov.message_notifications, Some(1));
    }

    #[test]
    fn channel_mute_rollback_restores_only_target_channel() {
        let mut state = ClientState::new();
        state.apply(&ready_with_overrides(json!({})));
        let guild = Snowflake(1);
        let target = Snowflake(11);
        let sibling = Snowflake(12);
        state.apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 1,
            d: json!({
                "guild_id": guild.to_string(),
                "suppress_everyone": true,
                "channel_overrides": {
                    target.to_string(): { "channel_id": target.to_string(), "muted": true },
                    sibling.to_string(): { "channel_id": sibling.to_string(), "muted": true }
                }
            }),
        });

        // Concurrent gateway update unmuted sibling while target's PATCH was in flight;
        // rollback reverts target back to None without clobbering sibling or suppress_everyone.
        state.apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({
                "guild_id": guild.to_string(),
                "channel_overrides": {
                    target.to_string(): { "channel_id": target.to_string(), "muted": true },
                    sibling.to_string(): { "channel_id": sibling.to_string(), "muted": false }
                }
            }),
        });

        apply_channel_mute_rollback(&mut state, Some(guild), target, None);
        assert!(!state.is_channel_muted(Some(guild), target, 0));
        assert!(!state.is_channel_muted(Some(guild), sibling, 0));
        assert!(state.guild_settings.get(&Some(guild)).is_some_and(|s| s.suppress_everyone));

        // Restoring an explicit previous value puts it back while leaving sibling untouched.
        apply_channel_mute_rollback(
            &mut state,
            Some(guild),
            target,
            Some(json!({
                "channel_id": target.to_string(), "muted": true, "collapsed": true,
                "unread_badges": 0, "flags": 8192,
            })),
        );
        assert!(state.is_channel_muted(Some(guild), target, 0));
        assert!(!state.is_channel_muted(Some(guild), sibling, 0));
        let settings = &state.guild_settings[&Some(guild)];
        assert_eq!(settings.raw["channel_overrides"]["11"]["unread_badges"], 0);
        assert_eq!(settings.raw["channel_overrides"]["11"]["flags"], 8192);
    }

    use chrono::{TimeZone as _, Utc};


    #[test]
    fn mute_config_for_sets_end_time_and_ms_window() {
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).single().expect("valid time");
        let c = mute_config_for(now, Some(15 * 60_000)).expect("config");
        assert_eq!(c.selected_time_window, 900_000);
        assert_eq!(c.end_time.as_deref(), Some("2026-01-01T00:15:00.000Z"));
        let c = mute_config_for(now, Some(3 * 24 * 60 * 60_000)).expect("config");
        assert_eq!(c.end_time.as_deref(), Some("2026-01-04T00:00:00.000Z"));
        assert_eq!(c.selected_time_window, 259_200_000);
    }

    #[test]
    fn indefinite_mute_has_no_config() {
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).single().expect("valid time");
        assert!(mute_config_for(now, None).is_none());
        let patch = build_channel_override_patch_with(None, Snowflake(5), Some(true), None, None);
        let ov = &patch.channel_overrides.flatten().expect("overrides")["5"];
        assert_eq!(ov.muted, Some(true));
        assert_eq!(ov.mute_config, Some(None));
    }

    #[test]
    fn timed_mute_patch_carries_config_and_unmute_clears_it() {
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).single().expect("valid time");
        let cfg = mute_config_for(now, Some(60 * 60_000));
        let patch = build_channel_override_patch_with(None, Snowflake(5), Some(true), None, cfg.clone());
        let ov = &patch.channel_overrides.flatten().expect("overrides")["5"];
        assert_eq!(ov.mute_config, Some(cfg.clone()));
        let patch = build_channel_override_patch_with(None, Snowflake(5), Some(false), None, cfg);
        let ov = &patch.channel_overrides.flatten().expect("overrides")["5"];
        assert_eq!(ov.muted, Some(false));
        assert_eq!(ov.mute_config, Some(None));
    }

    #[test]
    fn expired_end_time_is_not_muted_and_rollback_keeps_sibling() {
        let mut state = ClientState::new();
        state.apply(&ready_with_overrides(json!({})));
        let guild = Snowflake(1);
        let target = Snowflake(11);
        let sibling = Snowflake(12);
        state.apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 1,
            d: json!({
                "guild_id": guild.to_string(),
                "channel_overrides": {
                    target.to_string(): {
                        "channel_id": target.to_string(), "muted": true,
                        "mute_config": {"end_time": "2026-01-01T00:15:00.000Z", "selected_time_window": 900000}
                    },
                    sibling.to_string(): {"channel_id": sibling.to_string(), "muted": true}
                }
            }),
        });
        let before = Utc.with_ymd_and_hms(2026, 1, 1, 0, 14, 0).single().expect("t").timestamp_millis();
        let after = Utc.with_ymd_and_hms(2026, 1, 1, 0, 16, 0).single().expect("t").timestamp_millis();
        assert!(state.is_channel_muted(Some(guild), target, before));
        assert!(!state.is_channel_muted(Some(guild), target, after));
        apply_channel_mute_rollback(&mut state, Some(guild), target, None);
        assert!(!state.is_channel_muted(Some(guild), target, before));
        assert!(state.is_channel_muted(Some(guild), sibling, before));
    }

    #[tokio::test]
    async fn trust_all_domains_http_confirmation_validation_and_race_safety() {
        use fluxer_client_core::rest::{ClientIdentity, Endpoints, RestClient, RestConfig, SecretToken, TransportPolicy};
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::sync::oneshot;
        use tokio::time::timeout;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (gw_race_reached_tx, gw_race_reached_rx) = oneshot::channel::<()>();
        let (gw_race_release_tx, gw_race_release_rx) = oneshot::channel::<()>();
        let (acct_race_reached_tx, acct_race_reached_rx) = oneshot::channel::<()>();
        let (acct_race_release_tx, acct_race_release_rx) = oneshot::channel::<()>();

        let server = tokio::spawn(async move {
            let read_req = async |stream: &mut BufReader<tokio::net::TcpStream>| -> Value {
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line);
                }
                assert!(headers.starts_with("PATCH /api/v1/users/@me/settings HTTP/1.1\r\n"));
                let len: usize = headers
                    .to_ascii_lowercase()
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; len];
                stream.read_exact(&mut body).await.unwrap();
                serde_json::from_slice(&body).unwrap()
            };
            let reply = |status: u16, body: &str| -> String {
                if status == 204 {
                    "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                } else {
                    format!(
                        "HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
            };

            // 1. 200 OK omitting `trusted_domains` -> must NOT apply `["*"]`.
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": ["*"] }));
            stream.get_mut().write_all(reply(200, "{}").as_bytes()).await.unwrap();

            // 2. 204 No Content (parsed as Value::Null) -> must NOT apply `["*"]`.
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": ["*"] }));
            stream.get_mut().write_all(reply(204, "").as_bytes()).await.unwrap();

            // 3. Valid 200 OK `{"trusted_domains": ["*"]}` while an unrelated `locale` patch runs concurrently.
            let (s1, _) = listener.accept().await.unwrap();
            let (s2, _) = listener.accept().await.unwrap();
            let mut s1 = BufReader::new(s1);
            let mut s2 = BufReader::new(s2);
            let b1 = read_req(&mut s1).await;
            let b2 = read_req(&mut s2).await;
            for (mut s, b) in [(s1, b1), (s2, b2)] {
                let resp = if b.get("trusted_domains").is_some() {
                    r#"{"trusted_domains":["*"]}"#
                } else {
                    r#"{"locale":"ko"}"#
                };
                s.get_mut().write_all(reply(200, resp).as_bytes()).await.unwrap();
            }

            // 4. Stale REST response `["*"]` arriving after newer Gateway `USER_SETTINGS_UPDATE` (`[]`).
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": ["*"] }));
            let _ = gw_race_reached_tx.send(());
            gw_race_release_rx.await.unwrap();
            stream.get_mut().write_all(reply(200, r#"{"trusted_domains":["*"]}"#).as_bytes()).await.unwrap();

            // 5. Account switch while `set_trust_all_domains(true)` is in flight -> dropped for new user.
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": ["*"] }));
            let _ = acct_race_reached_tx.send(());
            acct_race_release_rx.await.unwrap();
            stream.get_mut().write_all(reply(200, r#"{"trusted_domains":["*"]}"#).as_bytes()).await.unwrap();
        });

        let endpoints = Endpoints {
            api_code_version: 1,
            api: format!("http://{addr}/api"),
            gateway: format!("ws://{addr}/gateway"),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: format!("http://{addr}/.well-known/fluxer"),
            document: json!({}),
        };
        let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
        config.policy = TransportPolicy { allow_insecure_loopback: true };
        let rest = RestClient::new(config).unwrap();
        rest.set_token(Some(SecretToken::new("fixture-token"))).await;
        let (backend, mut events) = Backend::new(tokio::runtime::Handle::current(), Arc::new(rest), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-1",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "trusted_domains": ["example.org"] },
                "guilds": []
            }),
        });

        // 1. Omitted `trusted_domains` in 200 OK -> ActionFailed, state unchanged.
        backend.set_trust_all_domains(true);
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::ActionFailed { error }) if error.contains("omitted trusted_domains")
        ));
        assert_eq!(backend.state().user_settings.trusted_domains(), vec!["example.org"]);

        // 2. 204 empty response -> ActionFailed, state unchanged.
        backend.set_trust_all_domains(true);
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::ActionFailed { error }) if error.contains("omitted trusted_domains")
        ));
        assert_eq!(backend.state().user_settings.trusted_domains(), vec!["example.org"]);

        // 3. Unrelated `locale` patch does NOT cancel valid `set_trust_all_domains(true)`.
        backend.set_trust_all_domains(true);
        backend.update_user_settings(UserSettingsPatch {
            locale: Some("ko".to_owned()),
            ..Default::default()
        });
        // Drain optimistic locale StateChanged + confirmed trust-all StateChanged.
        let mut saw_trust_all = false;
        for _ in 0..4 {
            if backend.state().user_settings.trusted_domains() == vec!["*"] {
                saw_trust_all = true;
                break;
            }
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        assert!(saw_trust_all, "unrelated locale update must not suppress valid trusted_domains confirmation");

        // Reset to `["example.org"]` via Gateway before race #4.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "trusted_domains": ["example.org"] }),
        });

        // 4. Stale HTTP `["*"]` response after intervening Gateway `[]` must be dropped.
        backend.set_trust_all_domains(true);
        timeout(Duration::from_secs(5), gw_race_reached_rx).await.unwrap().unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "trusted_domains": [] }),
        });
        let _ = gw_race_release_tx.send(());
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            backend.state().user_settings.trusted_domains().is_empty(),
            "stale REST response must not overwrite newer gateway USER_SETTINGS_UPDATE"
        );

        // 5. Account switch while `set_trust_all_domains(true)` is in flight must drop the reply.
        backend.set_trust_all_domains(true);
        timeout(Duration::from_secs(5), acct_race_reached_rx).await.unwrap().unwrap();
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-2",
                "user": { "id": "200", "username": "bob" },
                "user_settings": { "trusted_domains": [] },
                "guilds": []
            }),
        });
        let _ = acct_race_release_tx.send(());
        timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            backend.state().user_settings.trusted_domains().is_empty(),
            "account switch must drop in-flight trust-all confirmation for previous user"
        );
    }

    #[tokio::test]
    async fn trust_all_domains_serializes_writes_tolerates_full_gateway_updates_and_blocks_stale_clear_rollback() {
        use fluxer_client_core::rest::{ClientIdentity, Endpoints, RestClient, RestConfig, SecretToken, TransportPolicy};
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::sync::oneshot;
        use tokio::time::timeout;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (enable_in_flight_tx, enable_in_flight_rx) = oneshot::channel::<()>();
        let (enable_release_tx, enable_release_rx) = oneshot::channel::<()>();
        let (full_gw_ok_reached_tx, full_gw_ok_reached_rx) = oneshot::channel::<()>();
        let (full_gw_ok_release_tx, full_gw_ok_release_rx) = oneshot::channel::<()>();
        let (full_gw_err_reached_tx, full_gw_err_reached_rx) = oneshot::channel::<()>();
        let (full_gw_err_release_tx, full_gw_err_release_rx) = oneshot::channel::<()>();
        let (clear_reached_tx, clear_reached_rx) = oneshot::channel::<()>();
        let (clear_release_tx, clear_release_rx) = oneshot::channel::<()>();

        let server = tokio::spawn(async move {
            let read_req = async |stream: &mut BufReader<tokio::net::TcpStream>| -> Value {
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line);
                }
                assert!(headers.starts_with("PATCH /api/v1/users/@me/settings HTTP/1.1\r\n"));
                let len: usize = headers
                    .to_ascii_lowercase()
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; len];
                stream.read_exact(&mut body).await.unwrap();
                serde_json::from_slice(&body).unwrap()
            };
            let reply = |status: u16, body: &str| -> String {
                format!(
                    "HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };

            // 1. Enable (`["*"]`) is in flight while Disable (`[]`) is queued behind it.
            // Because writes are serialized, the server MUST receive Enable FIRST, then Disable SECOND.
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": ["*"] }));
            let _ = enable_in_flight_tx.send(());
            enable_release_rx.await.unwrap();
            stream.get_mut().write_all(reply(200, r#"{"trusted_domains":["*"]}"#).as_bytes()).await.unwrap();

            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": [] }));
            stream.get_mut().write_all(reply(200, r#"{"trusted_domains":[]}"#).as_bytes()).await.unwrap();

            // 2. Unrelated full-object Gateway USER_SETTINGS_UPDATE (same `trusted_domains`) during
            // trust-all Enable must NOT drop the valid REST success response.
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": ["*"] }));
            let _ = full_gw_ok_reached_tx.send(());
            full_gw_ok_release_rx.await.unwrap();
            stream.get_mut().write_all(reply(200, r#"{"trusted_domains":["*"]}"#).as_bytes()).await.unwrap();

            // 3. Unrelated full-object Gateway USER_SETTINGS_UPDATE (same `trusted_domains`) during
            // trust-all Disable failure must NOT drop the ActionFailed notification.
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": [] }));
            let _ = full_gw_err_reached_tx.send(());
            full_gw_err_release_rx.await.unwrap();
            stream.get_mut().write_all(reply(500, r#"{"message":"boom"}"#).as_bytes()).await.unwrap();

            // 4. Slow failing Clear (`update_user_settings`) superseded by `set_trust_all_domains(true)`
            // then `set_trust_all_domains(false)` must NOT roll back `["example.org"]`!
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": [] }));
            let _ = clear_reached_tx.send(());
            clear_release_rx.await.unwrap();
            stream.get_mut().write_all(reply(500, r#"{"message":"clear failed"}"#).as_bytes()).await.unwrap();

            // Because `set_trust_all_domains(false)` superseded `set_trust_all_domains(true)` while waiting
            // on the serialized lock, only the latest Disable (`[]`) executes after Clear finishes.
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            assert_eq!(read_req(&mut stream).await, json!({ "trusted_domains": [] }));
            stream.get_mut().write_all(reply(200, r#"{"trusted_domains":[]}"#).as_bytes()).await.unwrap();
        });

        let endpoints = Endpoints {
            api_code_version: 1,
            api: format!("http://{addr}/api"),
            gateway: format!("ws://{addr}/gateway"),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: format!("http://{addr}/.well-known/fluxer"),
            document: json!({}),
        };
        let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
        config.policy = TransportPolicy { allow_insecure_loopback: true };
        let rest = RestClient::new(config).unwrap();
        rest.set_token(Some(SecretToken::new("fixture-token"))).await;
        let (backend, mut events) = Backend::new(tokio::runtime::Handle::current(), Arc::new(rest), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-1",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "locale": "en-US", "trusted_domains": ["example.org"] },
                "guilds": []
            }),
        });

        // 1. Enable on wire -> queue Disable behind it -> release Enable -> Disable runs strictly second.
        backend.set_trust_all_domains(true);
        timeout(Duration::from_secs(5), enable_in_flight_rx).await.unwrap().unwrap();
        backend.set_trust_all_domains(false);
        let _ = enable_release_tx.send(());
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::StateChanged)
        ));
        assert!(backend.state().user_settings.trusted_domains().is_empty());

        // 2. Full-object Gateway USER_SETTINGS_UPDATE changing only locale (same `trusted_domains: []`)
        // must NOT suppress Enable confirmation.
        backend.set_trust_all_domains(true);
        timeout(Duration::from_secs(5), full_gw_ok_reached_rx).await.unwrap().unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "locale": "ko", "trusted_domains": [] }),
        });
        let _ = full_gw_ok_release_tx.send(());
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::StateChanged)
        ));
        assert_eq!(backend.state().user_settings.trusted_domains(), vec!["*"]);

        // 3. Full-object Gateway USER_SETTINGS_UPDATE changing only locale (same `trusted_domains: ["*"]`)
        // must NOT suppress Disable failure error.
        backend.set_trust_all_domains(false);
        timeout(Duration::from_secs(5), full_gw_err_reached_rx).await.unwrap().unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "locale": "ja", "trusted_domains": ["*"] }),
        });
        let _ = full_gw_err_release_tx.send(());
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::ActionFailed { error }) if error.contains("Could not save settings")
        ));
        assert_eq!(backend.state().user_settings.trusted_domains(), vec!["*"]);

        // 4. Slow failing Clear (`update_user_settings`) superseded by `set_trust_all_domains` must NOT
        // resurrect prior `["example.org"]`.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 4,
            d: json!({ "trusted_domains": ["example.org"] }),
        });
        backend.update_user_settings(UserSettingsPatch {
            trusted_domains: Some(Vec::new()),
            ..Default::default()
        });
        let _ = events.try_recv(); // optimistic StateChanged from Clear
        timeout(Duration::from_secs(5), clear_reached_rx).await.unwrap().unwrap();
        backend.set_trust_all_domains(true);
        backend.set_trust_all_domains(false);
        let _ = clear_release_tx.send(());
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::StateChanged)
        ));
        timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
        assert!(
            backend.state().user_settings.trusted_domains().is_empty(),
            "failed Clear rollback must not resurrect previous trusted_domains after set_trust_all_domains"
        );
    }

    #[tokio::test]
    async fn trust_all_domains_v3_delayed_gateway_echo_clear_vs_gateway_and_unrelated_rollback() {
        use fluxer_client_core::rest::{ClientIdentity, Endpoints, RestClient, RestConfig, SecretToken, TransportPolicy};
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::sync::oneshot;
        use tokio::time::timeout;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (clear_gw_reached_tx, clear_gw_reached_rx) = oneshot::channel::<()>();
        let (clear_gw_release_tx, clear_gw_release_rx) = oneshot::channel::<()>();
        let (density_reached_tx, density_reached_rx) = oneshot::channel::<()>();
        let (density_release_tx, density_release_rx) = oneshot::channel::<()>();
        let (comp_hold_reached_tx, comp_hold_reached_rx) = oneshot::channel::<()>();
        let (comp_hold_release_tx, comp_hold_release_rx) = oneshot::channel::<()>();

        let server = tokio::spawn(async move {
            let read_req = async |stream: &mut BufReader<tokio::net::TcpStream>| -> Value {
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line);
                }
                assert!(headers.starts_with("PATCH /api/v1/users/@me/settings HTTP/1.1\r\n"));
                let len: usize = headers
                    .to_ascii_lowercase()
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; len];
                stream.read_exact(&mut body).await.unwrap();
                serde_json::from_slice(&body).unwrap()
            };
            let reply = |status: u16, body: &str| -> String {
                format!(
                    "HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };

            // 1. Enable R1 (`["*"]`), then Disable R2 (`[]`) (Gateway E1 will arrive AFTER R2!).
            let (s, _) = listener.accept().await.unwrap();
            let mut s = BufReader::new(s);
            assert_eq!(read_req(&mut s).await, json!({ "trusted_domains": ["*"] }));
            s.get_mut().write_all(reply(200, r#"{"trusted_domains":["*"]}"#).as_bytes()).await.unwrap();

            let (s, _) = listener.accept().await.unwrap();
            let mut s = BufReader::new(s);
            assert_eq!(read_req(&mut s).await, json!({ "trusted_domains": [] }));
            s.get_mut().write_all(reply(200, r#"{"trusted_domains":[]}"#).as_bytes()).await.unwrap();

            // 2. Clear (`[]`) fails 500 after another session sent Gateway `["docs.rs"]`.
            let (s, _) = listener.accept().await.unwrap();
            let mut s = BufReader::new(s);
            assert_eq!(read_req(&mut s).await, json!({ "trusted_domains": [] }));
            let _ = clear_gw_reached_tx.send(());
            clear_gw_release_rx.await.unwrap();
            s.get_mut().write_all(reply(500, r#"{"message":"fail"}"#).as_bytes()).await.unwrap();

            // 3. Unrelated `message_display_compact` PATCH in flight while `set_trust_all_domains(true)` runs:
            // compact PATCH fails 500 and MUST still roll back + report error!
            let (s1, _) = listener.accept().await.unwrap();
            let mut s1 = BufReader::new(s1);
            assert_eq!(read_req(&mut s1).await, json!({ "message_display_compact": true }));
            let _ = density_reached_tx.send(());
            let (s2, _) = listener.accept().await.unwrap();
            let mut s2 = BufReader::new(s2);
            assert_eq!(read_req(&mut s2).await, json!({ "trusted_domains": ["*"] }));
            s2.get_mut().write_all(reply(200, r#"{"trusted_domains":["*"]}"#).as_bytes()).await.unwrap();
            density_release_rx.await.unwrap();
            s1.get_mut().write_all(reply(500, r#"{"message":"density fail"}"#).as_bytes()).await.unwrap();

            // 4. Composite PATCH (`message_display_compact` + `trusted_domains`) queued behind a held
            // `trusted_domains` write and superseded by `set_trust_all_domains(false)` must strip
            // `trusted_domains` before hitting the wire!
            let (s, _) = listener.accept().await.unwrap();
            let mut s = BufReader::new(s);
            assert_eq!(read_req(&mut s).await, json!({ "trusted_domains": ["*"] }));
            let _ = comp_hold_reached_tx.send(());
            comp_hold_release_rx.await.unwrap();
            s.get_mut().write_all(reply(200, r#"{"trusted_domains":["*"]}"#).as_bytes()).await.unwrap();

            // Both remaining requests are serialized behind `trusted_domains_write_lock`, so reply to
            // each sequentially before accepting the next.
            let mut bodies = Vec::with_capacity(2);
            for _ in 0..2 {
                let (s, _) = listener.accept().await.unwrap();
                let mut s = BufReader::new(s);
                bodies.push(read_req(&mut s).await);
                s.get_mut().write_all(reply(200, r#"{"trusted_domains":[]}"#).as_bytes()).await.unwrap();
            }
            assert!(bodies.contains(&json!({ "message_display_compact": true })), "composite patch must strip stale trusted_domains: {bodies:?}");
            assert!(bodies.contains(&json!({ "trusted_domains": [] })), "latest disable must execute: {bodies:?}");
        });

        let endpoints = Endpoints {
            api_code_version: 1,
            api: format!("http://{addr}/api"),
            gateway: format!("ws://{addr}/gateway"),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: format!("http://{addr}/.well-known/fluxer"),
            document: json!({}),
        };
        let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
        config.policy = TransportPolicy { allow_insecure_loopback: true };
        let rest = RestClient::new(config).unwrap();
        rest.set_token(Some(SecretToken::new("fixture-token"))).await;
        let (backend, mut events) = Backend::new(tokio::runtime::Handle::current(), Arc::new(rest), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-v3",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "locale": "en-US", "message_display_compact": false, "trusted_domains": ["example.org"] },
                "guilds": []
            }),
        });

        // 1. Enable R1 -> Disable R2 -> delayed Gateway E1 (`["*"]`, locale `"ko"`) arrives AFTER R2.
        backend.set_trust_all_domains(true);
        assert!(matches!(timeout(Duration::from_secs(5), events.recv()).await.unwrap(), Some(UiEvent::StateChanged)));
        assert_eq!(backend.state().user_settings.trusted_domains(), vec!["*"]);

        backend.set_trust_all_domains(false);
        assert!(matches!(timeout(Duration::from_secs(5), events.recv()).await.unwrap(), Some(UiEvent::StateChanged)));
        assert!(backend.state().user_settings.trusted_domains().is_empty());

        // Delayed E1 (`["*"]`) must NOT re-enable trust-all, while still merging `locale: "ko"`.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "locale": "ko", "trusted_domains": ["*"] }),
        });
        assert!(
            backend.state().user_settings.trusted_domains().is_empty(),
            "delayed Enable gateway echo must not re-enable trust-all after confirmed Disable"
        );
        assert_eq!(backend.state().user_settings.locale.as_deref(), Some("ko"));

        // Matching E2 (`[]`) completes the echo; subsequent genuine remote `["*"]` applies normally.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "trusted_domains": [] }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 4,
            d: json!({ "trusted_domains": ["*"] }),
        });
        assert_eq!(backend.state().user_settings.trusted_domains(), vec!["*"]);

        // 2. Failed Clear after remote Gateway `["docs.rs"]` must NOT roll back `["example.org"]`.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 5,
            d: json!({ "trusted_domains": ["example.org"] }),
        });
        backend.update_user_settings(UserSettingsPatch {
            trusted_domains: Some(Vec::new()),
            ..Default::default()
        });
        let _ = events.try_recv();
        timeout(Duration::from_secs(5), clear_gw_reached_rx).await.unwrap().unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 6,
            d: json!({ "trusted_domains": ["docs.rs"] }),
        });
        let _ = clear_gw_release_tx.send(());
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            backend.state().user_settings.trusted_domains(),
            vec!["docs.rs"],
            "failed Clear must not roll back over newer gateway trusted_domains"
        );

        // 3. Unrelated `message_display_compact` failure while `set_trust_all_domains` succeeds MUST still roll back.
        backend.update_user_settings(UserSettingsPatch {
            message_display_compact: Some(true),
            ..Default::default()
        });
        let _ = events.try_recv();
        timeout(Duration::from_secs(5), density_reached_rx).await.unwrap().unwrap();
        backend.set_trust_all_domains(true);
        assert!(matches!(timeout(Duration::from_secs(5), events.recv()).await.unwrap(), Some(UiEvent::StateChanged)));
        assert_eq!(backend.state().user_settings.trusted_domains(), vec!["*"]);
        let _ = density_release_tx.send(());
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not save settings")
        ));
        let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        assert!(
            !backend.state().user_settings.message_display_compact(),
            "Trust All must not prevent unrelated setting rollback on failure"
        );

        // 4. Composite PATCH with `trusted_domains` superseded while waiting on lock strips `trusted_domains`.
        backend.set_trust_all_domains(true);
        timeout(Duration::from_secs(5), comp_hold_reached_rx).await.unwrap().unwrap();
        backend.update_user_settings(UserSettingsPatch {
            message_display_compact: Some(true),
            trusted_domains: Some(vec!["stale.test".to_owned()]),
            ..Default::default()
        });
        let _ = events.try_recv();
        backend.set_trust_all_domains(false);
        let _ = comp_hold_release_tx.send(());
        timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(backend.state().user_settings.trusted_domains().is_empty());

        // 5. v4 invariants:
        // (a) Steady-state `["*"]` (no pending echo) -> Disable confirmed `[]` -> delayed locale snapshot
        // carrying stale `["*"]` must NOT re-enable trust-all while still merging `locale`.
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 10,
            d: json!({
                "session_id": "sess-v4",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "locale": "en-US", "trusted_domains": ["*"] },
                "guilds": []
            }),
        });
        backend.state().apply_confirmed_trusted_domains(Vec::new());
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 11,
            d: json!({ "locale": "de", "trusted_domains": ["*"] }),
        });
        assert!(
            backend.state().user_settings.trusted_domains().is_empty(),
            "delayed locale snapshot carrying prior `[\"*\"]` must not re-enable trust-all after confirmed Disable"
        );
        assert_eq!(backend.state().user_settings.locale.as_deref(), Some("de"));
        // Once Disable echo `[]` arrives, subsequent genuine remote `["*"]` applies normally.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 12,
            d: json!({ "trusted_domains": [] }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 13,
            d: json!({ "trusted_domains": ["*"] }),
        });
        assert_eq!(backend.state().user_settings.trusted_domains(), vec!["*"]);

        // (b) Optimistic Clear (`["example.org"]` -> `[]`) followed by another session's Gateway `[]`
        // bumps `trusted_domains_rev` so a failed local Clear will NOT roll back `["example.org"]`.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 14,
            d: json!({ "trusted_domains": ["example.org"] }),
        });
        let (offline_backend, _) = Backend::new(tokio::runtime::Handle::current(), crate::tests::offline_rest(), None);
        offline_backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-v4-clear",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "trusted_domains": ["example.org"] },
                "guilds": []
            }),
        });
        offline_backend.update_user_settings(UserSettingsPatch {
            trusted_domains: Some(Vec::new()),
            ..Default::default()
        });
        // Another session's Clear arrives via Gateway (`[]`, matching our optimistic value).
        offline_backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "trusted_domains": [] }),
        });
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            offline_backend.state().user_settings.trusted_domains().is_empty(),
            "failed local Clear must not resurrect `example.org` after Gateway already confirmed `[]`"
        );

        // (c) v6 invariant: trusting an individual domain immediately after Disable REST `[]`
        // must NOT clear the suppressed `["*"]` filter before Disable's Gateway echo arrives.
        let (offline_b2, _) = Backend::new(tokio::runtime::Handle::current(), crate::tests::offline_rest(), None);
        offline_b2.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-v6-individual",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "trusted_domains": ["*"] },
                "guilds": []
            }),
        });
        offline_b2.state().apply_confirmed_trusted_domains(Vec::new());
        // Local optimistic individual domain trust (e.g. LinkWarningModal "Always trust").
        offline_b2.state().apply_optimistic_user_settings(&json!({ "trusted_domains": ["example.org"] }), true);
        // Delayed Gateway `["*"]` arrives before Disable/individual echoes -> MUST stay suppressed!
        offline_b2.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "trusted_domains": ["*"] }),
        });
        assert_eq!(
            offline_b2.state().user_settings.trusted_domains(),
            vec!["example.org"],
            "optimistic individual domain save after Disable must not let delayed `[\"*\"]` echo re-enable trust-all"
        );
        // Once matching `["example.org"]` echo arrives, pending filter clears and remote updates work again.
        offline_b2.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "trusted_domains": ["example.org"] }),
        });
        offline_b2.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 4,
            d: json!({ "trusted_domains": ["*"] }),
        });
        assert_eq!(offline_b2.state().user_settings.trusted_domains(), vec!["*"]);

        // (d) v7 invariant: Disable REST `[]` -> optimistic individual domain `["example.org"]`
        // -> Disable Gateway echo `[]` arrives -> individual save fails and rolls back to `[]`
        // -> subsequent genuine remote Trust All `["*"]` must NOT stay suppressed!
        let (offline_b3, _) = Backend::new(tokio::runtime::Handle::current(), crate::tests::offline_rest(), None);
        offline_b3.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-v7-rollback",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "trusted_domains": ["*"] },
                "guilds": []
            }),
        });
        offline_b3.state().apply_confirmed_trusted_domains(Vec::new());
        offline_b3.state().apply_optimistic_user_settings(&json!({ "trusted_domains": ["example.org"] }), true);
        // Disable Gateway echo `[]` arrives while individual save is still in flight.
        offline_b3.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "trusted_domains": [] }),
        });
        assert_eq!(offline_b3.state().user_settings.trusted_domains(), vec!["example.org"]);
        // Individual save fails and rolls back to `[]`.
        offline_b3.state().apply_optimistic_user_settings(&json!({ "trusted_domains": [] }), false);
        assert!(offline_b3.state().user_settings.trusted_domains().is_empty());
        // Genuine remote Trust All `["*"]` from another session must apply immediately.
        offline_b3.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "trusted_domains": ["*"] }),
        });
        assert_eq!(
            offline_b3.state().user_settings.trusted_domains(),
            vec!["*"],
            "failed individual domain rollback after Disable echo must not leave `[\"*\"]` suppressed"
        );
    }

    #[tokio::test]
    async fn default_hide_muted_channels_new_only_and_bulk_all_communities_http() {
        use fluxer_client_core::rest::{ClientIdentity, Endpoints, RestClient, RestConfig, SecretToken, TransportPolicy};
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::time::timeout;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let read_req = async |stream: &mut BufReader<tokio::net::TcpStream>| -> (String, Value) {
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line);
                }
                let first_line = headers.lines().next().unwrap().to_owned();
                let len: usize = headers
                    .lines()
                    .find_map(|l| {
                        l.split_once(':')
                            .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, v)| v.trim().parse().ok())
                    })
                    .unwrap_or(0);
                let mut raw_body = vec![0u8; len];
                stream.read_exact(&mut raw_body).await.unwrap();
                let parsed: Value = serde_json::from_slice(&raw_body).unwrap();
                (first_line, parsed)
            };
            let reply_json = async |mut stream: BufReader<tokio::net::TcpStream>, status: u16, body: String| {
                let res = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.get_mut().write_all(res.as_bytes()).await.unwrap();
                stream.get_mut().flush().await.unwrap();
            };

            let mut recorded = Vec::new();
            // 1. "New communities only" (true, false): only /users/@me/settings
            {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let (line, body) = read_req(&mut stream).await;
                assert!(line.starts_with("PATCH /api/v1/users/@me/settings "));
                assert_eq!(body, json!({ "default_hide_muted_channels": true }));
                recorded.push((line, body));
                reply_json(stream, 200, json!({ "default_hide_muted_channels": true }).to_string()).await;
            }

            // 2. "Apply to all communities" (true, true): settings + only guilds not yet hiding (guilds 1 and 3; skip guild 2)
            {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let (line, body) = read_req(&mut stream).await;
                assert!(line.starts_with("PATCH /api/v1/users/@me/settings "));
                assert_eq!(body, json!({ "default_hide_muted_channels": true }));
                recorded.push((line, body));
                reply_json(stream, 200, json!({ "default_hide_muted_channels": true }).to_string()).await;
            }
            for expected_guild in ["1", "3"] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let (line, body) = read_req(&mut stream).await;
                assert!(line.starts_with(&format!("PATCH /api/v1/users/@me/guilds/{expected_guild}/settings ")));
                assert_eq!(body, json!({ "hide_muted_channels": true }));
                recorded.push((line, body));
                reply_json(
                    stream,
                    200,
                    json!({ "guild_id": expected_guild, "hide_muted_channels": true }).to_string(),
                )
                .await;
            }

            // 3. "Show in all communities" (false, true): settings + guilds 1, 2, 3 (visiting guild 4 still excluded)
            {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let (line, body) = read_req(&mut stream).await;
                assert!(line.starts_with("PATCH /api/v1/users/@me/settings "));
                assert_eq!(body, json!({ "default_hide_muted_channels": false }));
                recorded.push((line, body));
                reply_json(stream, 200, json!({ "default_hide_muted_channels": false }).to_string()).await;
            }
            for expected_guild in ["1", "2", "3"] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let (line, body) = read_req(&mut stream).await;
                assert!(line.starts_with(&format!("PATCH /api/v1/users/@me/guilds/{expected_guild}/settings ")));
                assert_eq!(body, json!({ "hide_muted_channels": false }));
                recorded.push((line, body));
                reply_json(
                    stream,
                    200,
                    json!({ "guild_id": expected_guild, "hide_muted_channels": false }).to_string(),
                )
                .await;
            }

            recorded
        });

        let endpoints = Endpoints {
            api_code_version: 1,
            api: format!("http://{addr}/api"),
            gateway: format!("ws://{addr}/gateway"),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: format!("http://{addr}/.well-known/fluxer"),
            document: json!({}),
        };
        let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
        config.policy = TransportPolicy { allow_insecure_loopback: true };
        let rest = RestClient::new(config).unwrap();
        rest.set_token(Some(SecretToken::new("tok"))).await;
        let (backend, mut events) = Backend::new(tokio::runtime::Handle::current(), Arc::new(rest), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-hm-1",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "default_hide_muted_channels": false },
                "user_guild_settings": [
                    { "guild_id": "1", "hide_muted_channels": false },
                    { "guild_id": "2", "hide_muted_channels": true },
                    { "guild_id": "4", "hide_muted_channels": false }
                ],
                "guilds": [
                    { "id": "1", "name": "One" },
                    { "id": "2", "name": "Two" },
                    { "id": "3", "name": "Three" },
                    { "id": "4", "name": "VisitingGuild", "visiting": true }
                ]
            }),
        });

        // 1. New communities only -> updates user setting, sends zero guild PATCHes.
        backend.set_default_hide_muted_channels(true, false);
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::StateChanged)
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(backend.state().user_settings.default_hide_muted_channels());
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(backend.state().guild_hides_muted_channels(Snowflake(2)));
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(4)));
        assert!(super::super::lock_sent(&backend.sent_guild_settings).is_empty());

        // Reset via Gateway, then Apply to all communities (true, true).
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !(backend.state().user_settings.default_hide_muted_channels()
            && backend.state().guild_hides_muted_channels(Snowflake(1))
            && backend.state().guild_hides_muted_channels(Snowflake(3)))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(2)));
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(4)), "visiting guild must stay excluded");

        // 3. Show in all communities (false, true).
        backend.set_default_hide_muted_channels(false, true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().user_settings.default_hide_muted_channels()
            || backend.state().guild_hides_muted_channels(Snowflake(1))
            || backend.state().guild_hides_muted_channels(Snowflake(2))
            || backend.state().guild_hides_muted_channels(Snowflake(3))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }

        let recorded = timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
        assert_eq!(recorded.len(), 8);
    }

    #[tokio::test]
    async fn default_hide_muted_channels_failures_partial_bulk_and_races_http() {
        use fluxer_client_core::rest::{ClientIdentity, Endpoints, RestClient, RestConfig, SecretToken, TransportPolicy};
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::sync::{mpsc, oneshot};
        use tokio::time::timeout;

        struct MockReq {
            method: String,
            path: String,
            body: Value,
            reply: oneshot::Sender<(u16, Option<&'static str>, String)>,
        }

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (req_tx, mut req_rx) = mpsc::unbounded_channel::<MockReq>();

        let accept_loop = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let req_tx = req_tx.clone();
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        headers.push_str(&line);
                    }
                    let first_line = headers.lines().next().unwrap_or_default().to_owned();
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_owned();
                    let path = parts.next().unwrap_or_default().to_owned();
                    let len: usize = headers
                        .lines()
                        .find_map(|l| {
                            l.split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                .and_then(|(_, v)| v.trim().parse().ok())
                        })
                        .unwrap_or(0);
                    let mut raw_body = vec![0u8; len];
                    if len > 0 {
                        stream.read_exact(&mut raw_body).await.unwrap();
                    }
                    let parsed: Value = serde_json::from_slice(&raw_body).unwrap_or(Value::Null);
                    let (reply_tx, reply_rx) = oneshot::channel();
                    if req_tx.send(MockReq { method, path, body: parsed, reply: reply_tx }).is_ok()
                        && let Ok((status, retry_after, body)) = reply_rx.await
                    {
                        let res = if status == 204 {
                            "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                        } else {
                            let reason = match status {
                                400 => "Bad Request",
                                429 => "Too Many Requests",
                                500..=599 => "Internal Server Error",
                                _ => "OK",
                            };
                            let ra = retry_after
                                .map(|v| format!("Retry-After: {v}\r\n"))
                                .unwrap_or_default();
                            format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n{ra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        };
                        let _ = stream.get_mut().write_all(res.as_bytes()).await;
                        let _ = stream.get_mut().flush().await;
                    }
                });
            }
        });

        let endpoints = Endpoints {
            api_code_version: 1,
            api: format!("http://{addr}/api"),
            gateway: format!("ws://{addr}/gateway"),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: format!("http://{addr}/.well-known/fluxer"),
            document: json!({}),
        };
        let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
        config.policy = TransportPolicy { allow_insecure_loopback: true };
        let rest = Arc::new(RestClient::new(config).unwrap());
        rest.set_token(Some(SecretToken::new("tok-a"))).await;
        let (backend, mut events) = Backend::new(tokio::runtime::Handle::current(), rest.clone(), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-hm-fail",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "default_hide_muted_channels": false },
                "guilds": [
                    { "id": "1", "name": "One" },
                    { "id": "2", "name": "Two" },
                    { "id": "3", "name": "Three" }
                ]
            }),
        });

        let recv_req = async |rx: &mut mpsc::UnboundedReceiver<MockReq>| -> MockReq {
            timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap()
        };

        // 1a. 204 No Content -> re-fetches GET /users/@me/settings; GET 400 -> ActionFailed, zero guild PATCHes.
        backend.set_default_hide_muted_channels(true, true);
        let req = recv_req(&mut req_rx).await;
        assert_eq!((req.method.as_str(), req.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        req.reply.send((204, None, String::new())).unwrap();
        let get_req = recv_req(&mut req_rx).await;
        assert_eq!((get_req.method.as_str(), get_req.path.as_str()), ("GET", "/api/v1/users/@me/settings"));
        get_req.reply.send((400, None, json!({ "message": "boom" }).to_string())).unwrap();
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
            Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("omitted default_hide_muted_channels")
        ));
        assert!(!backend.state().user_settings.default_hide_muted_channels());
        assert!(req_rx.try_recv().is_err());

        // 1b. Omitted field -> re-fetches GET /users/@me/settings; GET confirms `false` -> ActionFailed("rejected..."), zero guild PATCHes.
        backend.set_default_hide_muted_channels(true, true);
        let req = recv_req(&mut req_rx).await;
        assert_eq!((req.method.as_str(), req.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        req.reply.send((200, None, "{}".to_owned())).unwrap();
        let get_req = recv_req(&mut req_rx).await;
        assert_eq!((get_req.method.as_str(), get_req.path.as_str()), ("GET", "/api/v1/users/@me/settings"));
        get_req.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("rejected default_hide_muted_channels")
            ) {
                break;
            }
        }
        assert!(!backend.state().user_settings.default_hide_muted_channels());
        assert!(req_rx.try_recv().is_err());

        // 1c. Server confirmed != hide (`false` returned for `true`) -> keeps `false`, ActionFailed, zero guild PATCHes.
        backend.set_default_hide_muted_channels(true, true);
        let req = recv_req(&mut req_rx).await;
        assert_eq!(req.body, json!({ "default_hide_muted_channels": true }));
        req.reply
            .send((200, None, json!({ "default_hide_muted_channels": false }).to_string()))
            .unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("rejected default_hide_muted_channels")
            ) {
                break;
            }
        }
        assert!(!backend.state().user_settings.default_hide_muted_channels());
        assert!(req_rx.try_recv().is_err());

        // 1d. 204 No Content where GET confirms `true` proceeds to bulk guild PATCHes!
        backend.set_default_hide_muted_channels(true, true);
        let req = recv_req(&mut req_rx).await;
        req.reply.send((204, None, String::new())).unwrap();
        let get_req = recv_req(&mut req_rx).await;
        assert_eq!((get_req.method.as_str(), get_req.path.as_str()), ("GET", "/api/v1/users/@me/settings"));
        get_req.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        for gid in ["1", "2", "3"] {
            let greq = recv_req(&mut req_rx).await;
            assert_eq!(greq.path, format!("/api/v1/users/@me/guilds/{gid}/settings"));
            greq.reply.send((200, None, json!({ "guild_id": gid, "hide_muted_channels": true }).to_string())).unwrap();
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().guild_hides_muted_channels(Snowflake(3)) {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 100, d: json!({ "default_hide_muted_channels": true }) });
        for gid in ["1", "2", "3"] {
            backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 101, d: json!({ "guild_id": gid, "hide_muted_channels": true }) });
        }
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 102, d: json!({ "default_hide_muted_channels": false }) });
        for gid in ["1", "2", "3"] {
            backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 103, d: json!({ "guild_id": gid, "hide_muted_channels": false }) });
        }

        // 2. Partial guild failure: settings 200 -> g1 200, g2 500, g3 200.
        backend.set_default_hide_muted_channels(true, true);
        let req = recv_req(&mut req_rx).await;
        req.reply
            .send((200, None, json!({ "default_hide_muted_channels": true }).to_string()))
            .unwrap();
        for (gid, status) in [("1", 200u16), ("2", 500), ("3", 200)] {
            let greq = recv_req(&mut req_rx).await;
            assert_eq!(greq.path, format!("/api/v1/users/@me/guilds/{gid}/settings"));
            let body = if status == 200 {
                json!({ "guild_id": gid, "hide_muted_channels": true }).to_string()
            } else {
                json!({ "message": "boom" }).to_string()
            };
            greq.reply.send((status, None, body)).unwrap();
        }
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update hidden channels filter")
            ) {
                break;
            }
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(2)));
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));

        // Delayed pre-change `false` full-object snapshot suppressed before own `true` echo arrives!
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "default_hide_muted_channels": false }),
        });
        assert!(backend.state().user_settings.default_hide_muted_channels());
        // Own `true` echo arrives and clears expectation queue; also clear g1/g3 echoes for next steps.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 3,
            d: json!({ "default_hide_muted_channels": true }),
        });
        for gid in ["1", "3"] {
            backend.state().apply(&Dispatch {
                t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                s: 4,
                d: json!({ "guild_id": gid, "hide_muted_channels": true }),
            });
        }

        // 3. P1 #1 (cross-field independence + optimistic skip fix):
        // Hold a channel override lock on guild 1; queue bulk ON AND manual `message_notifications: 1` (g1 already false).
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 5,
            d: json!({ "guild_id": "1", "hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 6,
            d: json!({ "guild_id": "2", "hide_muted_channels": true }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(11), true);
        let ov_req = recv_req(&mut req_rx).await;
        assert_eq!(ov_req.path, "/api/v1/users/@me/guilds/1/settings");
        assert!(ov_req.body.get("channel_overrides").is_some());
        // Queue bulk ON (`default_hide_muted_channels` was true -> flip false then true? Let's bulk ON directly: settings 200 -> waits on g1 lock!)
        backend.set_default_hide_muted_channels(true, true);
        let settings_req = recv_req(&mut req_rx).await;
        settings_req
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": true }).to_string()))
            .unwrap();
        // Queue manual `message_notifications: 1` AND `suppress_everyone: true` on guild 1 while bulk is waiting on g1 lock!
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(1), ..Default::default() },
            "Could not update notification settings",
        );
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { suppress_everyone: Some(true), ..Default::default() },
            "Could not update notification settings",
        );
        // Prove queued g1 writes do NOT bypass `_guild_guard` while `ov_req` is held!
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(req_rx.try_recv().is_err(), "guild_write_lock must block queued g1 writes while override is in flight");
        ov_req
            .reply
            .send((200, None, json!({ "guild_id": "1", "channel_overrides": {} }).to_string()))
            .unwrap();
        // ALL THREE (bulk `hide_muted_channels: true`, `message_notifications: 1`, `suppress_everyone: true`) MUST reach server!
        let mut bodies = Vec::new();
        for _ in 0..3 {
            let r = recv_req(&mut req_rx).await;
            bodies.push(r.body);
            r.reply
                .send((200, None, json!({
                    "guild_id": "1",
                    "hide_muted_channels": true,
                    "message_notifications": 1,
                    "suppress_everyone": true
                }).to_string()))
                .unwrap();
        }
        assert!(bodies.iter().any(|b| b.get("hide_muted_channels") == Some(&json!(true))));
        assert!(bodies.iter().any(|b| b.get("message_notifications") == Some(&json!(1))));
        assert!(bodies.iter().any(|b| b.get("suppress_everyone") == Some(&json!(true))));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().guild_confirmed_hides_muted_channels(Snowflake(1))
            || backend.state().guild_confirmed_field(Snowflake(1), "message_notifications") != Some(json!(1))
            || backend.state().guild_confirmed_field(Snowflake(1), "suppress_everyone") != Some(json!(true))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 7,
            d: json!({ "default_hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 8,
            d: json!({ "guild_id": "1", "hide_muted_channels": true }),
        });

        // 4. P1 #1 (manual ON held on g1, bulk ON queued concurrently -> proves bulk waits on _guild_guard, sees rollback, does NOT skip g1):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 9,
            d: json!({ "guild_id": "1", "hide_muted_channels": false }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let manual_req = recv_req(&mut req_rx).await;
        assert_eq!(manual_req.body, json!({ "hide_muted_channels": true }));
        backend.set_default_hide_muted_channels(true, true);
        let bulk_settings_req = recv_req(&mut req_rx).await;
        bulk_settings_req
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": true }).to_string()))
            .unwrap();
        // Bulk must now be blocked on g1 `_guild_guard`!
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(req_rx.try_recv().is_err(), "bulk g1 must wait on _guild_guard until manual g1 finishes");
        // Fail manual ON (500) -> rolls back to `false` -> bulk acquires lock, sees confirmed `false`, and sends `true`!
        while events.try_recv().is_ok() {}
        manual_req.reply.send((500, None, json!({ "message": "fail" }).to_string())).unwrap();
        let bulk_g1_req = recv_req(&mut req_rx).await;
        assert_eq!(bulk_g1_req.path, "/api/v1/users/@me/guilds/1/settings");
        assert_eq!(bulk_g1_req.body, json!({ "hide_muted_channels": true }));
        bulk_g1_req
            .reply
            .send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string()))
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().guild_hides_muted_channels(Snowflake(1))
            || backend.state().is_guild_hide_muted_optimistic(Snowflake(1))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 10,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 5. P1 #2 (rollback echo poisoning fix):
        // g1 confirmed true -> manual optimistic OFF -> ON echo arrives while OFF fails (500) -> rolls back to true ->
        // subsequent remote Gateway OFF (`false`) MUST take effect immediately!
        backend.set_guild_hide_muted_channels(Snowflake(1), false);
        let fail_off = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 12,
            d: json!({ "guild_id": "1", "hide_muted_channels": true }),
        });
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        fail_off.reply.send((500, None, json!({ "message": "fail" }).to_string())).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().guild_hides_muted_channels(Snowflake(1)) {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 13,
            d: json!({ "guild_id": "1", "hide_muted_channels": false }),
        });
        assert!(
            !backend.state().guild_hides_muted_channels(Snowflake(1)),
            "consumed ON echo must never be re-armed on rollback to suppress genuine remote OFF"
        );

        // 6. P2 #4 (own Gateway echo AFTER `base_dhm_rev` captured, BEFORE HTTP 200 still runs bulk guild PATCH):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 14,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let own_settings_req = recv_req(&mut req_rx).await;
        // Inject own Gateway echo AFTER `base_dhm_rev` was captured and request hit server, BEFORE HTTP 200!
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 15,
            d: json!({ "default_hide_muted_channels": true }),
        });
        own_settings_req
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": true }).to_string()))
            .unwrap();
        let bulk_g1_after_echo = recv_req(&mut req_rx).await;
        assert_eq!(bulk_g1_after_echo.path, "/api/v1/users/@me/guilds/1/settings");
        bulk_g1_after_echo
            .reply
            .send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string()))
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().guild_hides_muted_channels(Snowflake(1)) {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 16,
            d: json!({ "default_hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 17,
            d: json!({ "guild_id": "1", "hide_muted_channels": true }),
        });

        // 7. P2 #1 (leave+rejoin guild g2 AFTER target snapshot while holding g1 -> ZERO PATCH for g2):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 18,
            d: json!({ "guild_id": "2", "hide_muted_channels": true }),
        });
        backend.set_default_hide_muted_channels(false, true);
        let s_req = recv_req(&mut req_rx).await;
        s_req
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": false }).to_string()))
            .unwrap();
        // g1, g2, g3 are all true -> g1 starts first; hold g1 while leaving & rejoining g2!
        let g1_hold = recv_req(&mut req_rx).await;
        assert_eq!(g1_hold.path, "/api/v1/users/@me/guilds/1/settings");
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 19,
            d: json!({ "id": "2" }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 20,
            d: json!({ "id": "2", "name": "RejoinedTwo" }),
        });
        g1_hold
            .reply
            .send((200, None, json!({ "guild_id": "1", "hide_muted_channels": false }).to_string()))
            .unwrap();
        // Next guild PATCH MUST skip g2 and go straight to g3!
        let g3_next = recv_req(&mut req_rx).await;
        assert_eq!(g3_next.path, "/api/v1/users/@me/guilds/3/settings");
        g3_next
            .reply
            .send((200, None, json!({ "guild_id": "3", "hide_muted_channels": false }).to_string()))
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().guild_hides_muted_channels(Snowflake(3)) {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        assert!(req_rx.try_recv().is_err(), "left+rejoined g2 must not receive PATCH from pre-leave bulk action");

        // 8. P2 #2 (generic `update_user_settings` optimistic ON superseded by dedicated OFF, both failing 500 -> reconciles back to confirmed `false`):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 21,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.update_user_settings(UserSettingsPatch {
            default_hide_muted_channels: Some(true),
            ..Default::default()
        });
        assert!(backend.state().user_settings.default_hide_muted_channels());
        let gen_on = recv_req(&mut req_rx).await;
        backend.set_default_hide_muted_channels(false, false);
        gen_on.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        let ded_off = recv_req(&mut req_rx).await;
        ded_off.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().user_settings.default_hide_muted_channels() {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }

        // 10. v3 P1 #3 (delayed Gateway snapshot with prior `confirmed` does not drop optimistic state or skip bulk OFF):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 200,
            d: json!({ "guild_id": "1", "hide_muted_channels": false, "suppress_everyone": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 201,
            d: json!({ "guild_id": "3", "hide_muted_channels": false }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let manual_on_req = recv_req(&mut req_rx).await;
        assert_eq!(manual_on_req.body, json!({ "hide_muted_channels": true }));
        backend.set_default_hide_muted_channels(false, true);
        let bulk_off_settings_req = recv_req(&mut req_rx).await;
        bulk_off_settings_req
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": false }).to_string()))
            .unwrap();
        // Inject delayed full snapshot carrying sibling update + prior `confirmed` (`false`)!
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 202,
            d: json!({ "guild_id": "1", "suppress_everyone": true, "hide_muted_channels": false }),
        });
        assert!(
            backend.state().guild_settings[&Some(Snowflake(1))].suppress_everyone,
            "sibling fields from snapshot must apply"
        );
        assert!(
            backend.state().guild_hides_muted_channels(Snowflake(1))
                && backend.state().is_guild_hide_muted_optimistic(Snowflake(1)),
            "delayed snapshot with prior confirmed value must preserve optimistic hide_muted_channels"
        );
        manual_on_req
            .reply
            .send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string()))
            .unwrap();
        let bulk_g1_off = recv_req(&mut req_rx).await;
        assert_eq!(bulk_g1_off.path, "/api/v1/users/@me/guilds/1/settings");
        assert_eq!(bulk_g1_off.body, json!({ "hide_muted_channels": false }));
        bulk_g1_off
            .reply
            .send((200, None, json!({ "guild_id": "1", "hide_muted_channels": false }).to_string()))
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().guild_hides_muted_channels(Snowflake(1))
            || backend.state().is_guild_hide_muted_optimistic(Snowflake(1))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 203,
            d: json!({ "guild_id": "1", "hide_muted_channels": true }),
        });
        assert!(
            !backend.state().guild_hides_muted_channels(Snowflake(1)),
            "delayed ON echo must be suppressed after bulk OFF settled"
        );
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 204,
            d: json!({ "guild_id": "1", "hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 205,
            d: json!({ "default_hide_muted_channels": false }),
        });

        // 11. v3 P2 #1 (new READY while channel override is in flight does not wipe post-READY override queue):
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(11), true);
        let ch11_req = recv_req(&mut req_rx).await;
        assert!(ch11_req.body["channel_overrides"]["11"]["muted"] == json!(true));
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 206,
            d: json!({
                "session_id": "sess-hm-fail-2",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "default_hide_muted_channels": false },
                "guilds": [
                    { "id": "1", "name": "One" },
                    { "id": "3", "name": "Three" }
                ]
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(12), true);
        ch11_req
            .reply
            .send((200, None, json!({ "guild_id": "1", "channel_overrides": {} }).to_string()))
            .unwrap();
        let ch12_req = recv_req(&mut req_rx).await;
        assert_eq!(ch12_req.path, "/api/v1/users/@me/guilds/1/settings");
        assert!(ch12_req.body["channel_overrides"]["12"]["muted"] == json!(true));
        ch12_req
            .reply
            .send((200, None, json!({
                "guild_id": "1",
                "channel_overrides": { "12": { "muted": true } }
            }).to_string()))
            .unwrap();
        while backend.channel_override_write_pending(Some(Snowflake(1))) {
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(12), 0));

        // 12. v3 P2 #2 (429 retry aborts cleanly when guild is left+rejoined mid-wait):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 207,
            d: json!({ "guild_id": "1", "hide_muted_channels": true }),
        });
        backend.set_default_hide_muted_channels(false, true);
        let s_req_429 = recv_req(&mut req_rx).await;
        s_req_429
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": false }).to_string()))
            .unwrap();
        let g1_429 = recv_req(&mut req_rx).await;
        assert_eq!(g1_429.path, "/api/v1/users/@me/guilds/1/settings");
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 208,
            d: json!({ "id": "1" }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 209,
            d: json!({ "id": "1", "name": "RejoinedOne" }),
        });
        g1_429.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        // g3 is already false so bulk skips g3 and MUST abort g1 retry!
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert!(req_rx.try_recv().is_err(), "429 retry must abort after leave+rejoin of target guild");

        // 13. v4 P1 (`ON(200) -> OFF(500) -> bulk OFF` does not skip guild 1):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 210,
            d: json!({ "guild_id": "1", "hide_muted_channels": false }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let manual_on_req = recv_req(&mut req_rx).await;
        assert_eq!(manual_on_req.body, json!({ "hide_muted_channels": true }));
        backend.set_guild_hide_muted_channels(Snowflake(1), false);
        backend.set_default_hide_muted_channels(false, true);
        let bulk_off_settings_req = recv_req(&mut req_rx).await;
        bulk_off_settings_req
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": false }).to_string()))
            .unwrap();
        // ON completes 200 after OFF + bulk OFF queued; confirmed must become `true` while UI stays optimistic `false`.
        manual_on_req
            .reply
            .send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string()))
            .unwrap();
        let manual_off_req = recv_req(&mut req_rx).await;
        assert_eq!(manual_off_req.body, json!({ "hide_muted_channels": false }));
        manual_off_req.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        let bulk_g1_off_req = recv_req(&mut req_rx).await;
        assert_eq!(bulk_g1_off_req.path, "/api/v1/users/@me/guilds/1/settings");
        assert_eq!(bulk_g1_off_req.body, json!({ "hide_muted_channels": false }));
        bulk_g1_off_req
            .reply
            .send((200, None, json!({ "guild_id": "1", "hide_muted_channels": false }).to_string()))
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().guild_hides_muted_channels(Snowflake(1))
            || backend.state().is_guild_hide_muted_optimistic(Snowflake(1))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 211,
            d: json!({ "guild_id": "1", "hide_muted_channels": true }),
        });
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));

        // 14. v4 P2 #2 (`0 -> 1(cancelled) -> 2(500)` restores baseline `0`, not unsent `1`):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 212,
            d: json!({ "guild_id": "1", "message_notifications": 0 }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let lock_holder = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(1), ..Default::default() },
            "Could not update notification settings",
        );
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(2), ..Default::default() },
            "Could not update notification settings",
        );
        lock_holder
            .reply
            .send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string()))
            .unwrap();
        let notif_2_req = recv_req(&mut req_rx).await;
        assert_eq!(notif_2_req.body, json!({ "message_notifications": 2 }));
        while events.try_recv().is_ok() {}
        notif_2_req.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update notification settings")
            ) {
                break;
            }
        }
        assert_eq!(
            backend.state().guild_settings[&Some(Snowflake(1))].message_notifications,
            0,
            "rollback must restore server baseline 0 instead of cancelled optimistic 1"
        );
        assert!(req_rx.try_recv().is_err());

        // 15. v4 P2 #1 (`@me` DM override queue isolates across same-account READY):
        backend.set_channel_muted(None, Snowflake(11), true);
        let dm11_req = recv_req(&mut req_rx).await;
        assert_eq!(dm11_req.path, "/api/v1/users/@me/guilds/@me/settings");
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 213,
            d: json!({
                "session_id": "sess-hm-fail-3",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "default_hide_muted_channels": false },
                "user_guild_settings": [{
                    "guild_id": null,
                    "channel_overrides": [{ "channel_id": "22", "muted": true, "message_notifications": 3 }]
                }],
                "guilds": [
                    { "id": "1", "name": "One" },
                    { "id": "3", "name": "Three" }
                ]
            }),
        });
        backend.set_channel_muted(None, Snowflake(12), true);
        dm11_req
            .reply
            .send((200, None, json!({ "guild_id": null, "channel_overrides": {} }).to_string()))
            .unwrap();
        let dm12_req = recv_req(&mut req_rx).await;
        assert_eq!(dm12_req.path, "/api/v1/users/@me/guilds/@me/settings");
        assert!(dm12_req.body["channel_overrides"].get("22").is_some(), "post-READY DM PATCH must preserve channel 22 from READY");
        assert_eq!(dm12_req.body["channel_overrides"]["12"]["muted"], json!(true));
        assert!(dm12_req.body["channel_overrides"].get("11").is_none(), "post-READY DM PATCH must not inherit pre-READY channel 11");
        dm12_req
            .reply
            .send((200, None, json!({
                "guild_id": null,
                "channel_overrides": dm12_req.body["channel_overrides"].clone()
            }).to_string()))
            .unwrap();
        while backend.channel_override_write_pending(None) {
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        assert!(backend.state().is_channel_muted(None, Snowflake(22), 0));
        assert!(backend.state().is_channel_muted(None, Snowflake(12), 0));

        // 16. v5 P1 #1 (`bulk ON(200)` superseded by `manual ON(cancelled) + manual OFF(500)` -> next `bulk OFF` still updates g1):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 214,
            d: json!({ "guild_id": "1", "hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 215,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let bulk_on_s = recv_req(&mut req_rx).await;
        bulk_on_s.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let bulk_g1_hold = recv_req(&mut req_rx).await;
        assert_eq!(bulk_g1_hold.path, "/api/v1/users/@me/guilds/1/settings");
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        backend.set_guild_hide_muted_channels(Snowflake(1), false);
        bulk_g1_hold.reply.send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string())).unwrap();
        let mut saw_man_off = false;
        let mut saw_g3_on = false;
        for _ in 0..2 {
            let r = recv_req(&mut req_rx).await;
            if r.path.contains("/1/") {
                assert_eq!(r.body, json!({ "hide_muted_channels": false }));
                r.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
                saw_man_off = true;
            } else {
                assert_eq!(r.path, "/api/v1/users/@me/guilds/3/settings");
                r.reply.send((200, None, json!({ "guild_id": "3", "hide_muted_channels": true }).to_string())).unwrap();
                saw_g3_on = true;
            }
        }
        assert!(saw_man_off && saw_g3_on);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().guild_hides_muted_channels(Snowflake(1))
            || backend.state().is_guild_hide_muted_optimistic(Snowflake(1))
            || !backend.state().guild_confirmed_hides_muted_channels(Snowflake(3))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.set_default_hide_muted_channels(false, true);
        let bulk_off_s = recv_req(&mut req_rx).await;
        bulk_off_s.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let mut off_paths = Vec::new();
        for _ in 0..2 {
            let r = recv_req(&mut req_rx).await;
            off_paths.push(r.path.clone());
            let gid = if r.path.contains("/1/") { "1" } else { "3" };
            r.reply.send((200, None, json!({ "guild_id": gid, "hide_muted_channels": false }).to_string())).unwrap();
        }
        assert!(off_paths.contains(&"/api/v1/users/@me/guilds/1/settings".to_owned()));
        assert!(off_paths.contains(&"/api/v1/users/@me/guilds/3/settings".to_owned()));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().guild_hides_muted_channels(Snowflake(1))
            || backend.state().guild_hides_muted_channels(Snowflake(3))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        for s_id in [216u64, 217] {
            backend.state().apply(&Dispatch {
                t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                s: s_id,
                d: json!({ "guild_id": "1", "hide_muted_channels": false }),
            });
        }
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 218, d: json!({ "default_hide_muted_channels": false }) });

        // 17. v5 P1 #2 (`GUILD_DELETE(unavailable=true)` + `GUILD_CREATE` preserves confirmed ON so bulk OFF still updates guild):
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 219, d: json!({ "guild_id": "1", "hide_muted_channels": true }) });
        backend.state().apply(&Dispatch { t: "GUILD_DELETE".to_owned(), s: 220, d: json!({ "id": "1", "unavailable": true }) });
        backend.state().apply(&Dispatch { t: "GUILD_CREATE".to_owned(), s: 221, d: json!({ "id": "1", "name": "OneBack" }) });
        backend.set_default_hide_muted_channels(false, true);
        let s_req = recv_req(&mut req_rx).await;
        s_req.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let g1_recovered = recv_req(&mut req_rx).await;
        assert_eq!((g1_recovered.path.as_str(), &g1_recovered.body), ("/api/v1/users/@me/guilds/1/settings", &json!({ "hide_muted_channels": false })));
        g1_recovered.reply.send((200, None, json!({ "guild_id": "1", "hide_muted_channels": false }).to_string())).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().guild_hides_muted_channels(Snowflake(1)) {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 222, d: json!({ "default_hide_muted_channels": false }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 223, d: json!({ "guild_id": "1", "hide_muted_channels": false }) });

        // 18. v5 P2 #1 (`new-only ON(200)` superseded by `all-communities ON(500)` -> UI keeps confirmed ON):
        backend.set_default_hide_muted_channels(true, false);
        let first_on = recv_req(&mut req_rx).await;
        backend.set_default_hide_muted_channels(true, true);
        first_on.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let second_on = recv_req(&mut req_rx).await;
        second_on.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().user_settings.default_hide_muted_channels() {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 224, d: json!({ "default_hide_muted_channels": true }) });

        // 19. v5 P2 #2 (`0 -> 1(Gateway confirmed, HTTP 1 lost) -> 2(500)` restores Gateway-confirmed `1`):
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 225, d: json!({ "guild_id": "1", "message_notifications": 0 }) });
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(1), ..Default::default() },
            "Could not update notification settings",
        );
        let mn1_req = recv_req(&mut req_rx).await;
        assert_eq!(mn1_req.body, json!({ "message_notifications": 1 }));
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 226, d: json!({ "guild_id": "1", "message_notifications": 1 }) });
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(2), ..Default::default() },
            "Could not update notification settings",
        );
        mn1_req.reply.send((500, None, json!({ "message": "lost" }).to_string())).unwrap();
        let mn2_req = recv_req(&mut req_rx).await;
        assert_eq!(mn2_req.body, json!({ "message_notifications": 2 }));
        while events.try_recv().is_ok() {}
        mn2_req.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update notification settings")
            ) {
                break;
            }
        }
        assert_eq!(
            backend.state().guild_settings[&Some(Snowflake(1))].message_notifications,
            1,
            "rollback must restore Gateway-confirmed 1 instead of stale 0"
        );
        assert!(req_rx.try_recv().is_err());

        // 20. v6 P1 #1 (late bulk HTTP 200 ON never overwrites newer Gateway Authoritative OFF):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 227,
            d: json!({ "guild_id": "1", "hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 228,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let b20_s = recv_req(&mut req_rx).await;
        b20_s.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let b20_g1 = recv_req(&mut req_rx).await;
        assert_eq!(b20_g1.path, "/api/v1/users/@me/guilds/1/settings");
        backend.set_guild_hide_muted_channels(Snowflake(1), false);
        // Gateway confirms ON then Authoritative remote OFF arrives while bulk ON HTTP 200 is still in flight.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 229,
            d: json!({ "guild_id": "1", "hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 230,
            d: json!({ "guild_id": "1", "hide_muted_channels": false }),
        });
        b20_g1.reply.send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string())).unwrap();
        let mut saw_m_off = false;
        let mut saw_g3_on = false;
        for _ in 0..2 {
            let r = recv_req(&mut req_rx).await;
            if r.path.contains("/1/") {
                r.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
                saw_m_off = true;
            } else {
                assert_eq!(r.path, "/api/v1/users/@me/guilds/3/settings");
                r.reply.send((200, None, json!({ "guild_id": "3", "hide_muted_channels": true }).to_string())).unwrap();
                saw_g3_on = true;
            }
        }
        assert!(saw_m_off && saw_g3_on);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().is_guild_hide_muted_optimistic(Snowflake(1))
            || !backend.state().guild_confirmed_hides_muted_channels(Snowflake(3))
        {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));
        // Next bulk ON MUST NOT skip guild 1!
        backend.set_default_hide_muted_channels(true, true);
        let b20_s2 = recv_req(&mut req_rx).await;
        b20_s2.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let b20_g1_retry = recv_req(&mut req_rx).await;
        assert_eq!((b20_g1_retry.path.as_str(), &b20_g1_retry.body), ("/api/v1/users/@me/guilds/1/settings", &json!({ "hide_muted_channels": true })));
        b20_g1_retry.reply.send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string())).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)) {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        for s_id in [231u64, 232] {
            backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: s_id, d: json!({ "default_hide_muted_channels": true }) });
        }
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 233, d: json!({ "guild_id": "1", "hide_muted_channels": true }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 234, d: json!({ "guild_id": "3", "hide_muted_channels": true }) });

        // 21. v6 P1 #2 (`GUILD_DELETE(unavailable=true) + GUILD_CREATE` on g3 mid-bulk still updates g3):
        backend.set_default_hide_muted_channels(false, true);
        let b21_s = recv_req(&mut req_rx).await;
        b21_s.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let b21_g1 = recv_req(&mut req_rx).await;
        assert_eq!(b21_g1.path, "/api/v1/users/@me/guilds/1/settings");
        backend.state().apply(&Dispatch { t: "GUILD_DELETE".to_owned(), s: 235, d: json!({ "id": "3", "unavailable": true }) });
        backend.state().apply(&Dispatch { t: "GUILD_CREATE".to_owned(), s: 236, d: json!({ "id": "3", "name": "ThreeRecovered" }) });
        b21_g1.reply.send((200, None, json!({ "guild_id": "1", "hide_muted_channels": false }).to_string())).unwrap();
        let b21_g3 = recv_req(&mut req_rx).await;
        assert_eq!((b21_g3.path.as_str(), &b21_g3.body), ("/api/v1/users/@me/guilds/3/settings", &json!({ "hide_muted_channels": false })));
        b21_g3.reply.send((200, None, json!({ "guild_id": "3", "hide_muted_channels": false }).to_string())).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.state().guild_hides_muted_channels(Snowflake(3)) {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 237, d: json!({ "default_hide_muted_channels": false }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 238, d: json!({ "guild_id": "1", "hide_muted_channels": false }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 239, d: json!({ "guild_id": "3", "hide_muted_channels": false }) });

        // 22. v6 P2 #1 (`mute_guild` across `GUILD_DELETE(unavailable=true) + GUILD_CREATE` -> 500 still rolls back + emits ActionFailed):
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 240, d: json!({ "guild_id": "1", "muted": false }) });
        backend.mute_guild(Snowflake(1), None);
        assert!(backend.state().is_guild_muted(Some(Snowflake(1)), 0));
        let mute_req = recv_req(&mut req_rx).await;
        assert_eq!(mute_req.path, "/api/v1/users/@me/guilds/1/settings");
        backend.state().apply(&Dispatch { t: "GUILD_DELETE".to_owned(), s: 241, d: json!({ "id": "1", "unavailable": true }) });
        backend.state().apply(&Dispatch { t: "GUILD_CREATE".to_owned(), s: 242, d: json!({ "id": "1", "name": "OneRecovered" }) });
        while events.try_recv().is_ok() {}
        mute_req.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not mute community")
            ) {
                break;
            }
        }
        assert!(!backend.state().is_guild_muted(Some(Snowflake(1)), 0));

        // 23. v6 P2 #2 (superseded 204 default PATCH still executes GET confirmation, keeps ON when 2nd fails 500):
        backend.set_default_hide_muted_channels(true, false);
        let p23_first = recv_req(&mut req_rx).await;
        backend.set_default_hide_muted_channels(true, true);
        p23_first.reply.send((204, None, String::new())).unwrap();
        let p23_get = recv_req(&mut req_rx).await;
        assert_eq!((p23_get.method.as_str(), p23_get.path.as_str()), ("GET", "/api/v1/users/@me/settings"));
        p23_get.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p23_second = recv_req(&mut req_rx).await;
        p23_second.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().user_settings.default_hide_muted_channels() {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 243, d: json!({ "default_hide_muted_channels": true }) });

        // 24. v7 P1 #1 (READY with unavailable guild + GUILD_CREATE recovery must not reuse pre-READY channel override queue):
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(11), true);
        let p24_ch11 = recv_req(&mut req_rx).await;
        assert!(p24_ch11.body["channel_overrides"]["11"]["muted"] == json!(true));
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 244,
            d: json!({
                "session_id": "sess-hm-fail-4",
                "user": { "id": "100", "username": "alice" },
                "user_settings": { "default_hide_muted_channels": false },
                "user_guild_settings": [{
                    "guild_id": "1",
                    "hide_muted_channels": false,
                    "channel_overrides": [{ "channel_id": "22", "muted": true, "message_notifications": 3 }]
                }],
                "guilds": [
                    { "id": "1", "name": "OneUnavail", "unavailable": true },
                    { "id": "3", "name": "Three" }
                ]
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 245,
            d: json!({ "id": "1", "name": "OneRecovered" }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(12), true);
        p24_ch11.reply.send((200, None, json!({ "guild_id": "1", "channel_overrides": {} }).to_string())).unwrap();
        let p24_ch12 = recv_req(&mut req_rx).await;
        assert!(p24_ch12.body["channel_overrides"].get("22").is_some(), "post-READY recovery PATCH must keep channel 22 from READY");
        assert_eq!(p24_ch12.body["channel_overrides"]["12"]["muted"], json!(true));
        assert!(p24_ch12.body["channel_overrides"].get("11").is_none(), "pre-READY channel 11 must not overwrite post-READY overrides");
        p24_ch12
            .reply
            .send((200, None, json!({ "guild_id": "1", "channel_overrides": p24_ch12.body["channel_overrides"].clone() }).to_string()))
            .unwrap();
        while backend.channel_override_write_pending(Some(Snowflake(1))) {
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }

        // 25. v7 P1 #2 (Gateway OFF increments gw_rev before 204 arrives -> follow-up GET ON still applies):
        backend.set_default_hide_muted_channels(true, false);
        let p25_first = recv_req(&mut req_rx).await;
        backend.set_default_hide_muted_channels(true, true);
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 246, d: json!({ "default_hide_muted_channels": false }) });
        p25_first.reply.send((204, None, String::new())).unwrap();
        let p25_get = recv_req(&mut req_rx).await;
        assert_eq!((p25_get.method.as_str(), p25_get.path.as_str()), ("GET", "/api/v1/users/@me/settings"));
        p25_get.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p25_second = recv_req(&mut req_rx).await;
        p25_second.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !backend.state().user_settings.default_hide_muted_channels() {
            assert!(tokio::time::Instant::now() < deadline);
            let _ = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        }
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 247, d: json!({ "default_hide_muted_channels": true }) });

        // 26. v7 P1 #3 ((a) pre-existing unavailable guild recovers mid-bulk -> patched; (b) guild goes unavailable mid-PATCH & fails 500 -> ActionFailed emitted):
        for (s_id, gid) in [(248u64, "1"), (249, "3")] {
            backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: s_id, d: json!({ "guild_id": gid, "hide_muted_channels": true }) });
        }
        backend.state().apply(&Dispatch { t: "GUILD_DELETE".to_owned(), s: 250, d: json!({ "id": "3", "unavailable": true }) });
        backend.set_default_hide_muted_channels(false, true);
        let p26_s = recv_req(&mut req_rx).await;
        p26_s.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let p26_g1 = recv_req(&mut req_rx).await;
        assert_eq!(p26_g1.path, "/api/v1/users/@me/guilds/1/settings");
        backend.state().apply(&Dispatch { t: "GUILD_CREATE".to_owned(), s: 251, d: json!({ "id": "3", "name": "ThreeUp" }) });
        // Also take g1 unavailable BEFORE p26_g1 returns 500 to verify failed_guilds still counts it!
        backend.state().apply(&Dispatch { t: "GUILD_DELETE".to_owned(), s: 252, d: json!({ "id": "1", "unavailable": true }) });
        while events.try_recv().is_ok() {}
        p26_g1.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        let p26_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p26_g3.path.as_str(), &p26_g3.body), ("/api/v1/users/@me/guilds/3/settings", &json!({ "hide_muted_channels": false })));
        p26_g3.reply.send((200, None, json!({ "guild_id": "3", "hide_muted_channels": false }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update hidden channels filter")
            ) {
                break;
            }
        }
        backend.state().apply(&Dispatch { t: "GUILD_CREATE".to_owned(), s: 253, d: json!({ "id": "1", "name": "OneBack" }) });
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 254, d: json!({ "default_hide_muted_channels": false }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 255, d: json!({ "guild_id": "3", "hide_muted_channels": false }) });

        // 27. v7 P2 #1 (channel mute 500 while guild unavailable still rolls back & emits ActionFailed):
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(13), true);
        let p27_req = recv_req(&mut req_rx).await;
        assert!(p27_req.body["channel_overrides"]["13"]["muted"] == json!(true));
        backend.state().apply(&Dispatch { t: "GUILD_DELETE".to_owned(), s: 256, d: json!({ "id": "1", "unavailable": true }) });
        while events.try_recv().is_ok() {}
        p27_req.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update channel mute")
            ) {
                break;
            }
        }
        backend.state().apply(&Dispatch { t: "GUILD_CREATE".to_owned(), s: 257, d: json!({ "id": "1", "name": "OneUpAgain" }) });
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(13), 0));

        // 28. v7 P2 #2 (late HTTP 200 `1` must not overwrite Gateway-confirmed `2` when `3` fails 500):
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 258, d: json!({ "guild_id": "1", "message_notifications": 0 }) });
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(1), ..Default::default() },
            "Could not update notification settings",
        );
        let p28_mn1 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 259, d: json!({ "guild_id": "1", "message_notifications": 2 }) });
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(3), ..Default::default() },
            "Could not update notification settings",
        );
        p28_mn1.reply.send((200, None, json!({ "guild_id": "1", "message_notifications": 1 }).to_string())).unwrap();
        let p28_mn3 = recv_req(&mut req_rx).await;
        assert_eq!(p28_mn3.body, json!({ "message_notifications": 3 }));
        while events.try_recv().is_ok() {}
        p28_mn3.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update notification settings")
            ) {
                break;
            }
        }
        assert_eq!(
            backend.state().guild_settings[&Some(Snowflake(1))].message_notifications,
            2,
            "late HTTP 200 (1) must not clobber Gateway-confirmed 2"
        );
        // 29. v8 P1 #1 (multi-bounce Gateway ON -> OFF -> ON before HTTP 200 still runs bulk guild PATCHes):
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 260, d: json!({ "default_hide_muted_channels": false }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 261, d: json!({ "guild_id": "1", "hide_muted_channels": false }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 262, d: json!({ "guild_id": "3", "hide_muted_channels": true }) });
        backend.set_default_hide_muted_channels(true, true);
        let p29_s = recv_req(&mut req_rx).await;
        assert_eq!((p29_s.path.as_str(), &p29_s.body), ("/api/v1/users/@me/settings", &json!({ "default_hide_muted_channels": true })));
        for (s_id, val) in [(263u64, true), (264, false), (265, true)] {
            backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: s_id, d: json!({ "default_hide_muted_channels": val }) });
        }
        p29_s.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p29_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p29_g1.path.as_str(), &p29_g1.body), ("/api/v1/users/@me/guilds/1/settings", &json!({ "hide_muted_channels": true })));
        p29_g1.reply.send((200, None, json!({ "guild_id": "1", "hide_muted_channels": true }).to_string())).unwrap();
        for _ in 0..40 {
            if backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));

        // 30. v8 P1 #2 (204 -> confirm GET 429 -> Gateway OFF + 2nd save queued during wait -> retry GET 200 ON confirms -> 2nd PATCH 500 keeps ON):
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 266, d: json!({ "default_hide_muted_channels": false }) });
        backend.set_default_hide_muted_channels(true, false);
        let p30_patch = recv_req(&mut req_rx).await;
        p30_patch.reply.send((204, None, String::new())).unwrap();
        let p30_get1 = recv_req(&mut req_rx).await;
        assert_eq!((p30_get1.method.as_str(), p30_get1.path.as_str()), ("GET", "/api/v1/users/@me/settings"));
        p30_get1.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 267, d: json!({ "default_hide_muted_channels": false }) });
        backend.set_default_hide_muted_channels(false, false);
        let p30_get2 = recv_req(&mut req_rx).await;
        assert_eq!((p30_get2.method.as_str(), p30_get2.path.as_str()), ("GET", "/api/v1/users/@me/settings"));
        p30_get2.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p30_fail = recv_req(&mut req_rx).await;
        assert_eq!((p30_fail.path.as_str(), &p30_fail.body), ("/api/v1/users/@me/settings", &json!({ "default_hide_muted_channels": false })));
        while events.try_recv().is_ok() {}
        p30_fail.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not save settings")
            ) {
                break;
            }
        }
        assert!(backend.state().default_hide_muted_confirmed());
        assert!(backend.state().user_settings.default_hide_muted_channels());

        // 31. v8 P2 #1 (update_guild_settings_fields 429 -> Gateway 2 during wait -> retry 1 succeeds 200 -> 3 fails 500 rolls back to 1):
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 268, d: json!({ "guild_id": "1", "message_notifications": 0 }) });
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(1), ..Default::default() },
            "Could not update notification settings",
        );
        let p31_1a = recv_req(&mut req_rx).await;
        assert_eq!(p31_1a.body, json!({ "message_notifications": 1 }));
        p31_1a.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 269, d: json!({ "guild_id": "1", "message_notifications": 2 }) });
        let p31_1b = recv_req(&mut req_rx).await;
        assert_eq!(p31_1b.body, json!({ "message_notifications": 1 }));
        p31_1b.reply.send((200, None, json!({ "guild_id": "1", "message_notifications": 1 }).to_string())).unwrap();
        for _ in 0..40 {
            if backend.state().guild_confirmed_field(Snowflake(1), "message_notifications") == Some(json!(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_confirmed_field(Snowflake(1), "message_notifications"), Some(json!(1)));
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(3), ..Default::default() },
            "Could not update notification settings",
        );
        let p31_3 = recv_req(&mut req_rx).await;
        assert_eq!(p31_3.body, json!({ "message_notifications": 3 }));
        while events.try_recv().is_ok() {}
        p31_3.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update notification settings")
            ) {
                break;
            }
        }
        assert_eq!(backend.state().guild_settings[&Some(Snowflake(1))].message_notifications, 1);

        // 32. v8 P2 #2 (channel override mute rollback preserves sibling message_notifications updated by Gateway while in flight):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 270,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "14": { "channel_id": "14", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(14), true);
        let p32_req = recv_req(&mut req_rx).await;
        assert_eq!(p32_req.body["channel_overrides"]["14"]["muted"], json!(true));
        backend.state().apply(&Dispatch { t: "GUILD_DELETE".to_owned(), s: 271, d: json!({ "id": "1", "unavailable": true }) });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 272,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "14": { "channel_id": "14", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        while events.try_recv().is_ok() {}
        p32_req.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update channel mute")
            ) {
                break;
            }
        }
        backend.state().apply(&Dispatch { t: "GUILD_CREATE".to_owned(), s: 273, d: json!({ "id": "1", "name": "OneRecovered32" }) });
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(14), 0));
        assert_eq!(backend.state().guild_settings[&Some(Snowflake(1))].channel_overrides[&Snowflake(14)].message_notifications, Some(2));
        // 33. v9 P1 (channel override PATCH waiting on guild write lock preserves live Gateway updates to sibling channel/field):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 274,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "15": { "channel_id": "15", "muted": false, "message_notifications": 0 },
                    "16": { "channel_id": "16", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(1), ..Default::default() },
            "Could not update notification settings",
        );
        let p33_hold = recv_req(&mut req_rx).await;
        assert_eq!(p33_hold.body, json!({ "message_notifications": 1 }));
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(15), true);
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 275,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "15": { "channel_id": "15", "muted": false, "message_notifications": 2 },
                    "16": { "channel_id": "16", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        p33_hold.reply.send((200, None, json!({ "guild_id": "1", "message_notifications": 1 }).to_string())).unwrap();
        let p33_ch = recv_req(&mut req_rx).await;
        assert_eq!(p33_ch.body["channel_overrides"]["16"]["message_notifications"], json!(2));
        assert_eq!(p33_ch.body["channel_overrides"]["15"]["muted"], json!(true));
        assert_eq!(p33_ch.body["channel_overrides"]["15"]["message_notifications"], json!(2));
        let p33_reply = json!({ "guild_id": "1", "channel_overrides": p33_ch.body["channel_overrides"] }).to_string();
        p33_ch.reply.send((200, None, p33_reply)).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 34. v9 P2 #1 + v10 P2 #2 (coalesced remove + re-mute both fail while Gateway updates sibling message_notifications: 3 [INHERIT]):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 276,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "17": { "channel_id": "17", "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.remove_channel_override(Snowflake(1), Snowflake(17));
        let p34_rm = recv_req(&mut req_rx).await;
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(17), true);
        p34_rm.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        let p34_mute = recv_req(&mut req_rx).await;
        assert_eq!(p34_mute.body["channel_overrides"]["17"]["muted"], json!(true));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 277,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "17": { "channel_id": "17", "muted": false, "message_notifications": 3 }
                }
            }),
        });
        while events.try_recv().is_ok() {}
        p34_mute.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update channel mute")
            ) {
                break;
            }
        }
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(17), 0));
        assert_eq!(backend.state().guild_settings[&Some(Snowflake(1))].channel_overrides[&Snowflake(17)].message_notifications, Some(3));

        // 35. v10 P1 #1 (queued pending channel B does not leak into channel A's PATCH when B later fails 500):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 278,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "18": { "channel_id": "18", "muted": false, "message_notifications": 0 },
                    "19": { "channel_id": "19", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch { message_notifications: Some(2), ..Default::default() },
            "Could not update notification settings",
        );
        let p35_hold = recv_req(&mut req_rx).await;
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(18), true);
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(19), true);
        p35_hold.reply.send((200, None, json!({ "guild_id": "1", "message_notifications": 2 }).to_string())).unwrap();
        let p35_a = recv_req(&mut req_rx).await;
        assert_eq!(p35_a.body["channel_overrides"]["18"]["muted"], json!(true));
        assert_eq!(p35_a.body["channel_overrides"]["19"]["muted"], json!(false));
        let p35_a_reply = json!({ "guild_id": "1", "channel_overrides": p35_a.body["channel_overrides"] }).to_string();
        p35_a.reply.send((200, None, p35_a_reply)).unwrap();
        let p35_b = recv_req(&mut req_rx).await;
        assert_eq!(p35_b.body["channel_overrides"]["18"]["muted"], json!(true));
        assert_eq!(p35_b.body["channel_overrides"]["19"]["muted"], json!(true));
        while events.try_recv().is_ok() {}
        p35_b.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        loop {
            if matches!(
                timeout(Duration::from_secs(5), events.recv()).await.unwrap(),
                Some(UiEvent::SessionActionFailed { error, .. }) if error.contains("Could not update channel mute")
            ) {
                break;
            }
        }
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(18), 0));
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(19), 0));

        // 36. v10 P1 #2 (429 retry rebuilds channel override PATCH from live Gateway sibling B 0 -> 2):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 279,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "20": { "channel_id": "20", "muted": false, "message_notifications": 0 },
                    "21": { "channel_id": "21", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(20), true);
        let p36_1 = recv_req(&mut req_rx).await;
        assert_eq!(p36_1.body["channel_overrides"]["21"]["message_notifications"], json!(0));
        p36_1.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 280,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "20": { "channel_id": "20", "muted": false, "message_notifications": 0 },
                    "21": { "channel_id": "21", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        let p36_2 = recv_req(&mut req_rx).await;
        assert_eq!(p36_2.body["channel_overrides"]["20"]["muted"], json!(true));
        assert_eq!(p36_2.body["channel_overrides"]["21"]["message_notifications"], json!(2));
        let p36_reply = json!({ "guild_id": "1", "channel_overrides": p36_2.body["channel_overrides"] }).to_string();
        p36_2.reply.send((200, None, p36_reply)).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 37. v10 P2 #1 (late HTTP 200 on last override PATCH does not clobber sibling channel updated by Gateway while in flight):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 281,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "22": { "channel_id": "22", "muted": false, "message_notifications": 0 },
                    "23": { "channel_id": "23", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(22), true);
        let p37 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 282,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "22": { "channel_id": "22", "muted": false, "message_notifications": 0 },
                    "23": { "channel_id": "23", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        p37.reply.send((200, None, json!({
            "guild_id": "1",
            "channel_overrides": {
                "22": { "channel_id": "22", "muted": true, "message_notifications": 0 },
                "23": { "channel_id": "23", "muted": false, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(22), 0));
        assert_eq!(backend.state().guild_settings[&Some(Snowflake(1))].channel_overrides[&Snowflake(23)].message_notifications, Some(2));
        // 38. v11 P1 (delayed Gateway snapshot with older `version` must not regress `channel_overrides_confirmed`):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 283,
            d: json!({
                "guild_id": "1",
                "version": 1,
                "channel_overrides": {
                    "24": { "channel_id": "24", "muted": false, "message_notifications": 0 },
                    "25": { "channel_id": "25", "muted": false, "message_notifications": 0 },
                    "26": { "channel_id": "26", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(24), true);
        let p38_a = recv_req(&mut req_rx).await;
        p38_a.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 2,
            "channel_overrides": {
                "24": { "channel_id": "24", "muted": true, "message_notifications": 0 },
                "25": { "channel_id": "25", "muted": false, "message_notifications": 0 },
                "26": { "channel_id": "26", "muted": false, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(25), true);
        let p38_b = recv_req(&mut req_rx).await;
        p38_b.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 3,
            "channel_overrides": {
                "24": { "channel_id": "24", "muted": true, "message_notifications": 0 },
                "25": { "channel_id": "25", "muted": true, "message_notifications": 0 },
                "26": { "channel_id": "26", "muted": false, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Delayed Gateway frame for A (version 2 < confirmed version 3) arrives before B's Gateway frame:
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 284,
            d: json!({
                "guild_id": "1",
                "version": 2,
                "channel_overrides": {
                    "24": { "channel_id": "24", "muted": true, "message_notifications": 0 },
                    "25": { "channel_id": "25", "muted": false, "message_notifications": 0 },
                    "26": { "channel_id": "26", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(26), true);
        let p38_c = recv_req(&mut req_rx).await;
        assert_eq!(p38_c.body["channel_overrides"]["25"]["muted"], json!(true));
        assert_eq!(p38_c.body["channel_overrides"]["26"]["muted"], json!(true));
        p38_c.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 4,
            "channel_overrides": p38_c.body["channel_overrides"]
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 39. v11 P2 #1 (per-field gw_rev confirms `muted: true` on same channel while keeping Gateway `message_notifications: 2`):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 285,
            d: json!({
                "guild_id": "1",
                "version": 5,
                "channel_overrides": {
                    "27": { "channel_id": "27", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(27), true);
        let p39 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 286,
            d: json!({
                "guild_id": "1",
                "version": 6,
                "channel_overrides": {
                    "27": { "channel_id": "27", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        p39.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 6,
            "channel_overrides": {
                "27": { "channel_id": "27", "muted": true, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(27), 0));
        assert_eq!(backend.state().guild_settings[&Some(Snowflake(1))].channel_overrides[&Snowflake(27)].message_notifications, Some(2));

        // 40. v11 P2 #2 (coalescing Remove + Re-mute in `pending` sets `reset_first`, so recreated entry uses `message_notifications: 3`):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 287,
            d: json!({
                "guild_id": "1",
                "version": 10,
                "channel_overrides": {
                    "28": { "channel_id": "28", "muted": false, "message_notifications": 0 },
                    "29": { "channel_id": "29", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(28), true);
        let p40_a = recv_req(&mut req_rx).await;
        backend.remove_channel_override(Snowflake(1), Snowflake(29));
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(29), true);
        p40_a.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 11,
            "channel_overrides": p40_a.body["channel_overrides"]
        }).to_string())).unwrap();
        let p40_b = recv_req(&mut req_rx).await;
        assert_eq!(p40_b.body["channel_overrides"]["29"]["muted"], json!(true));
        assert_eq!(p40_b.body["channel_overrides"]["29"]["message_notifications"], json!(3));
        p40_b.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 12,
            "channel_overrides": p40_b.body["channel_overrides"]
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 41. v11 P2 #3 (Gateway mute on B while A is in flight is seen immediately when user clicks unmute on B):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 289,
            d: json!({
                "guild_id": "1",
                "version": 20,
                "channel_overrides": {
                    "30": { "channel_id": "30", "muted": false, "message_notifications": 0 },
                    "31": { "channel_id": "31", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(30), true);
        let p41_a = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 290,
            d: json!({
                "guild_id": "1",
                "version": 21,
                "channel_overrides": {
                    "30": { "channel_id": "30", "muted": false, "message_notifications": 0 },
                    "31": { "channel_id": "31", "muted": true, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(31), false);
        p41_a.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 22,
            "channel_overrides": {
                "30": { "channel_id": "30", "muted": true, "message_notifications": 0 },
                "31": { "channel_id": "31", "muted": false, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        let p41_b = recv_req(&mut req_rx).await;
        assert_eq!(p41_b.body["channel_overrides"]["31"]["muted"], json!(false));
        p41_b.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 23,
            "channel_overrides": p41_b.body["channel_overrides"]
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(30), 0));
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(31), 0));
        // 42. v12 P1 #1 (strictly-newer HTTP v33 advances version across Gateway v31 so delayed Gateway v32 is rejected):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 291,
            d: json!({
                "guild_id": "1",
                "version": 30,
                "channel_overrides": {
                    "32": { "channel_id": "32", "muted": false, "message_notifications": 0 },
                    "33": { "channel_id": "33", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(32), true);
        let p42_a = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 292,
            d: json!({
                "guild_id": "1",
                "version": 31,
                "channel_overrides": {
                    "32": { "channel_id": "32", "muted": false, "message_notifications": 0 },
                    "33": { "channel_id": "33", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        p42_a.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 33,
            "channel_overrides": {
                "32": { "channel_id": "32", "muted": true, "message_notifications": 0 },
                "33": { "channel_id": "33", "muted": false, "message_notifications": 2 }
            }
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 293,
            d: json!({
                "guild_id": "1",
                "version": 32,
                "channel_overrides": {
                    "32": { "channel_id": "32", "muted": false, "message_notifications": 0 },
                    "33": { "channel_id": "33", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(33), true);
        let p42_b = recv_req(&mut req_rx).await;
        assert_eq!(p42_b.body["channel_overrides"]["32"]["muted"], json!(true));
        p42_b.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 34,
            "channel_overrides": p42_b.body["channel_overrides"]
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 43. v12 P1 #2 (strictly-newer HTTP 200 v42 wins over older Gateway v41 on same field before B's PATCH):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 294,
            d: json!({
                "guild_id": "1",
                "version": 40,
                "channel_overrides": {
                    "34": { "channel_id": "34", "muted": false, "message_notifications": 0 },
                    "35": { "channel_id": "35", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_notification_level(Some(Snowflake(1)), Snowflake(34), 1);
        let p43_a = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 295,
            d: json!({
                "guild_id": "1",
                "version": 41,
                "channel_overrides": {
                    "34": { "channel_id": "34", "muted": false, "message_notifications": 2 },
                    "35": { "channel_id": "35", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(35), true);
        p43_a.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 42,
            "channel_overrides": {
                "34": { "channel_id": "34", "muted": false, "message_notifications": 1 },
                "35": { "channel_id": "35", "muted": false, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        let p43_b = recv_req(&mut req_rx).await;
        assert_eq!(p43_b.body["channel_overrides"]["34"]["message_notifications"], json!(1));
        p43_b.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 43,
            "channel_overrides": p43_b.body["channel_overrides"]
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 44. v12 P1 #3 (stale Gateway v50 `hide_muted_channels: false` after v51 `true` does not drop guild 1 from bulk apply):
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 296, d: json!({ "guild_id": "3", "hide_muted_channels": false }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 297, d: json!({ "guild_id": "1", "version": 51, "hide_muted_channels": true }) });
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 298, d: json!({ "default_hide_muted_channels": true }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 299, d: json!({ "guild_id": "1", "version": 50, "hide_muted_channels": false }) });
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));
        backend.set_default_hide_muted_channels(false, true);
        let p44_s = recv_req(&mut req_rx).await;
        p44_s.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let p44_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p44_g1.path.as_str(), &p44_g1.body), ("/api/v1/users/@me/guilds/1/settings", &json!({ "hide_muted_channels": false })));
        p44_g1.reply.send((200, None, json!({ "guild_id": "1", "version": 52, "hide_muted_channels": false }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));

        // 45. v12 P2 #1 (`reset_first` per-field confirmation clears `unread_badges: null` so next PATCH does not resurrect `unread_badges: 2`):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 300,
            d: json!({
                "guild_id": "1",
                "version": 60,
                "channel_overrides": {
                    "36": { "channel_id": "36", "muted": false, "message_notifications": 0 },
                    "37": { "channel_id": "37", "muted": false, "message_notifications": 0, "unread_badges": 2, "flags": 8192 },
                    "38": { "channel_id": "38", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(36), true);
        let p45_a = recv_req(&mut req_rx).await;
        backend.remove_channel_override(Snowflake(1), Snowflake(37));
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(37), true);
        p45_a.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 61,
            "channel_overrides": {
                "36": { "channel_id": "36", "muted": true, "message_notifications": 0 },
                "37": { "channel_id": "37", "muted": false, "message_notifications": 0, "unread_badges": 2, "flags": 8192 },
                "38": { "channel_id": "38", "muted": false, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        let p45_b = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 301,
            d: json!({
                "guild_id": "1",
                "version": 62,
                "channel_overrides": {
                    "36": { "channel_id": "36", "muted": true, "message_notifications": 0 },
                    "37": { "channel_id": "37", "muted": false, "message_notifications": 0, "unread_badges": 2, "flags": 8192 },
                    "38": { "channel_id": "38", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        p45_b.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 62,
            "channel_overrides": {
                "36": { "channel_id": "36", "muted": true, "message_notifications": 0 },
                "37": { "channel_id": "37", "muted": true, "message_notifications": 3, "unread_badges": null },
                "38": { "channel_id": "38", "muted": false, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(38), true);
        let p45_c = recv_req(&mut req_rx).await;
        assert_eq!(p45_c.body["channel_overrides"]["37"]["unread_badges"], Value::Null);
        assert_eq!(backend.state().guild_settings[&Some(Snowflake(1))].channel_overrides[&Snowflake(37)].flags, None);
        assert_eq!(
            backend.state().channel_overrides_confirmed[&Some(Snowflake(1))].channel_overrides[&Snowflake(37)].flags,
            None
        );
        p45_c.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 63,
            "channel_overrides": p45_c.body["channel_overrides"]
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 46. v12 P2 #2 (`active_gw_rev` lets user re-mute A after Gateway v72 unmuted A while v71 mute was still in flight):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 302,
            d: json!({
                "guild_id": "1",
                "version": 70,
                "channel_overrides": {
                    "39": { "channel_id": "39", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(39), true);
        let p46_a = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 303,
            d: json!({
                "guild_id": "1",
                "version": 72,
                "channel_overrides": {
                    "39": { "channel_id": "39", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(39), true);
        p46_a.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 71,
            "channel_overrides": {
                "39": { "channel_id": "39", "muted": true, "message_notifications": 0 }
            }
        }).to_string())).unwrap();
        let p46_b = recv_req(&mut req_rx).await;
        assert_eq!(p46_b.body["channel_overrides"]["39"]["muted"], json!(true));
        p46_b.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 73,
            "channel_overrides": p46_b.body["channel_overrides"]
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(39), 0));
        // 47. v13 P1 #1 (bulk hide v82 syncs sibling `channel_overrides` so delayed Gateway v81 cannot leave next channel PATCH stale):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 304,
            d: json!({
                "guild_id": "1",
                "version": 80,
                "hide_muted_channels": false,
                "channel_overrides": {
                    "40": { "channel_id": "40", "muted": false, "message_notifications": 0 },
                    "41": { "channel_id": "41", "muted": false, "message_notifications": 0 }
                }
            }),
        });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 305, d: json!({ "guild_id": "3", "hide_muted_channels": true }) });
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 306, d: json!({ "default_hide_muted_channels": false }) });
        backend.set_default_hide_muted_channels(true, true);
        let p47_s = recv_req(&mut req_rx).await;
        p47_s.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p47_g1 = recv_req(&mut req_rx).await;
        p47_g1.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 82,
            "hide_muted_channels": true,
            "channel_overrides": {
                "40": { "channel_id": "40", "muted": false, "message_notifications": 0 },
                "41": { "channel_id": "41", "muted": false, "message_notifications": 2 }
            }
        }).to_string())).unwrap();
        for _ in 0..40 {
            if backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 307,
            d: json!({
                "guild_id": "1",
                "version": 81,
                "hide_muted_channels": false,
                "channel_overrides": {
                    "40": { "channel_id": "40", "muted": false, "message_notifications": 0 },
                    "41": { "channel_id": "41", "muted": false, "message_notifications": 2 }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(40), true);
        let p47_ch = recv_req(&mut req_rx).await;
        assert_eq!(p47_ch.body["channel_overrides"]["41"]["message_notifications"], json!(2));
        p47_ch.reply.send((200, None, json!({
            "guild_id": "1",
            "version": 83,
            "channel_overrides": p47_ch.body["channel_overrides"]
        }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 48. v13 P1 #2 (stale HTTP v91 rejected against Gateway v92 reconciles optimistic ON UI back to OFF):
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 308, d: json!({ "guild_id": "1", "version": 90, "hide_muted_channels": false }) });
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let p48 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 309, d: json!({ "guild_id": "1", "version": 92, "hide_muted_channels": false }) });
        p48.reply.send((200, None, json!({ "guild_id": "1", "version": 91, "hide_muted_channels": true }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.state().is_guild_hide_muted_optimistic(Snowflake(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().is_guild_hide_muted_optimistic(Snowflake(1)));
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));

        // 49. v13 P1 #3 (strictly-newer bulk HTTP v103 ON accepted over Gateway v101 -> v102 OFF so follow-up bulk OFF does not skip guild 1):
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 310, d: json!({ "guild_id": "1", "version": 100, "hide_muted_channels": false }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 311, d: json!({ "guild_id": "3", "hide_muted_channels": true }) });
        backend.state().apply(&Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 312, d: json!({ "default_hide_muted_channels": false }) });
        backend.set_default_hide_muted_channels(true, true);
        let p49_s_on = recv_req(&mut req_rx).await;
        p49_s_on.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p49_g1_on = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 313, d: json!({ "guild_id": "1", "version": 101, "hide_muted_channels": true }) });
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 314, d: json!({ "guild_id": "1", "version": 102, "hide_muted_channels": false }) });
        p49_g1_on.reply.send((200, None, json!({ "guild_id": "1", "version": 103, "hide_muted_channels": true }).to_string())).unwrap();
        for _ in 0..40 {
            if backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));
        backend.state().apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 315, d: json!({ "guild_id": "3", "hide_muted_channels": false }) });
        backend.set_default_hide_muted_channels(false, true);
        let p49_s_off = recv_req(&mut req_rx).await;
        p49_s_off.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let p49_g1_off = recv_req(&mut req_rx).await;
        assert_eq!((p49_g1_off.path.as_str(), &p49_g1_off.body), ("/api/v1/users/@me/guilds/1/settings", &json!({ "hide_muted_channels": false })));
        p49_g1_off.reply.send((200, None, json!({ "guild_id": "1", "version": 104, "hide_muted_channels": false }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));

        // 50. v14 P1 #1 (multi-PATCH v111 -> v112 -> v113 followed by dropped Gateway v111/v112, v113 echo, then authoritative v114):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 317,
            d: json!({ "guild_id": "1", "version": 110, "hide_muted_channels": false }),
        });
        for (target, ver) in [(true, 111), (false, 112), (true, 113)] {
            backend.set_guild_hide_muted_channels(Snowflake(1), target);
            let req = recv_req(&mut req_rx).await;
            req.reply.send((
                200,
                None,
                json!({ "guild_id": "1", "version": ver, "hide_muted_channels": target }).to_string(),
            )).unwrap();
            for _ in 0..40 {
                if !backend.state().is_guild_hide_muted_optimistic(Snowflake(1))
                    && backend.state().guild_settings_version.get(&Some(Snowflake(1))).copied() == Some(ver)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));
        // Delayed Gateway frames v111 and v112 are dropped (< known_ver 113), then v113 matches our echo cleanly:
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 318,
            d: json!({ "guild_id": "1", "version": 111, "hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 319,
            d: json!({ "guild_id": "1", "version": 112, "hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 320,
            d: json!({ "guild_id": "1", "version": 113, "hide_muted_channels": true }),
        });
        assert!(backend.state().guild_hides_muted_channels(Snowflake(1)));
        // Authoritative Gateway v114 OFF from another client must NOT be swallowed by stale v111/v112 echo entries:
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 321,
            d: json!({ "guild_id": "1", "version": 114, "hide_muted_channels": false }),
        });
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));

        // 51. v14 P1 #2 (failed channel-override `write.edits` prunes Gateway-superseded fields before merging into `next.edits`):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 322,
            d: json!({
                "guild_id": "1",
                "version": 120,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.set_channel_notification_level(Some(Snowflake(1)), Snowflake(10), 1);
        let p51_1 = recv_req(&mut req_rx).await;
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(10), true);
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 323,
            d: json!({
                "guild_id": "1",
                "version": 121,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 2, "collapsed": false }
                }
            }),
        });
        p51_1.reply.send((500, None, json!({ "message": "err" }).to_string())).unwrap();
        let p51_2 = recv_req(&mut req_rx).await;
        assert_eq!(p51_2.body["channel_overrides"]["10"]["muted"], json!(true));
        assert_eq!(
            p51_2.body["channel_overrides"]["10"]["message_notifications"],
            json!(2),
            "superseded failed write must not resurrect stale message_notifications over Gateway v121"
        );
        p51_2.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 122,
                "channel_overrides": p51_2.body["channel_overrides"]
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 52. v14 P2 (HTTP 200 sibling top-level fields update UI display immediately without clobbering in-flight optimistic field edits):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 324,
            d: json!({
                "guild_id": "1",
                "version": 130,
                "hide_muted_channels": false,
                "suppress_everyone": false,
                "suppress_roles": false
            }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let p52_hide = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch {
                suppress_roles: Some(true),
                ..Default::default()
            },
            "suppress_roles err",
        );
        p52_hide.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 132,
                "hide_muted_channels": true,
                "suppress_everyone": true,
                "suppress_roles": false
            }).to_string(),
        )).unwrap();
        let p52_roles = recv_req(&mut req_rx).await;
        {
            let st = backend.state();
            let raw = &st.guild_settings[&Some(Snowflake(1))].raw;
            assert_eq!(raw["suppress_everyone"], json!(true));
            assert_eq!(raw["suppress_roles"], json!(true));
            assert_eq!(st.guild_confirmed_field(Snowflake(1), "suppress_everyone"), Some(json!(true)));
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 325,
            d: json!({
                "guild_id": "1",
                "version": 131,
                "suppress_everyone": true
            }),
        });
        p52_roles.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 133,
                "hide_muted_channels": true,
                "suppress_everyone": true,
                "suppress_roles": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_confirmed_field(Snowflake(1), "suppress_roles") == Some(json!(true)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_confirmed_field(Snowflake(1), "suppress_roles"), Some(json!(true)));
        assert_eq!(backend.state().guild_settings[&Some(Snowflake(1))].raw["suppress_roles"], json!(true));

        // 53. v15 P1 #1 (failed/merged edit keeps its attempted GW rev so 429 retry of `next` prunes superseded edit after Gateway update):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 326,
            d: json!({
                "guild_id": "1",
                "version": 140,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.set_channel_notification_level(Some(Snowflake(1)), Snowflake(10), 1);
        let p53_1 = recv_req(&mut req_rx).await;
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(37), true);
        p53_1.reply.send((500, None, json!({ "message": "err" }).to_string())).unwrap();
        let p53_2 = recv_req(&mut req_rx).await;
        assert_eq!(p53_2.body["channel_overrides"]["10"]["message_notifications"], json!(1));
        assert_eq!(p53_2.body["channel_overrides"]["37"]["muted"], json!(true));
        p53_2.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 327,
            d: json!({
                "guild_id": "1",
                "version": 141,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 2, "collapsed": false },
                    "37": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        let p53_3 = recv_req(&mut req_rx).await;
        assert_eq!(p53_3.body["channel_overrides"]["37"]["muted"], json!(true));
        assert_eq!(
            p53_3.body["channel_overrides"]["10"]["message_notifications"],
            json!(2),
            "429 retry must drop Gateway-superseded merged edit and preserve Gateway v141 message_notifications=2"
        );
        p53_3.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 142,
                "channel_overrides": p53_3.body["channel_overrides"]
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 54. v15 P2 #1 (same-version Gateway echo v152 must not revert in-flight optimistic `suppress_roles`):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 328,
            d: json!({
                "guild_id": "1",
                "version": 150,
                "hide_muted_channels": false,
                "suppress_everyone": false,
                "suppress_roles": false
            }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let p54_hide = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch {
                suppress_roles: Some(true),
                ..Default::default()
            },
            "suppress_roles err",
        );
        p54_hide.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 152,
                "hide_muted_channels": true,
                "suppress_everyone": true,
                "suppress_roles": false
            }).to_string(),
        )).unwrap();
        let p54_roles = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 329,
            d: json!({
                "guild_id": "1",
                "version": 152,
                "hide_muted_channels": true,
                "suppress_everyone": true,
                "suppress_roles": false
            }),
        });
        {
            let st = backend.state();
            let gs = &st.guild_settings[&Some(Snowflake(1))];
            assert!(gs.suppress_roles, "same-version Gateway echo must not revert in-flight suppress_roles");
            assert_eq!(gs.raw["suppress_roles"], json!(true));
            assert!(gs.suppress_everyone);
        }
        p54_roles.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 153,
                "hide_muted_channels": true,
                "suppress_everyone": true,
                "suppress_roles": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_confirmed_field(Snowflake(1), "suppress_roles") == Some(json!(true)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_settings[&Some(Snowflake(1))].suppress_roles);

        // 55. v15 P2 #2 (first-observed HTTP version v12 on guild 3 syncs sibling top-level fields immediately):
        assert!(backend.state().guild_settings_version.get(&Some(Snowflake(3))).is_none());
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "guild 3 notify err",
        );
        let p55_g3 = recv_req(&mut req_rx).await;
        p55_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 12,
                "message_notifications": 1,
                "suppress_everyone": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(12) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let st = backend.state();
            let gs = &st.guild_settings[&Some(Snowflake(3))];
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(3))).copied(), Some(12));
            assert!(gs.suppress_everyone);
            assert_eq!(gs.raw["suppress_everyone"], json!(true));
            assert_eq!(st.guild_confirmed_field(Snowflake(3), "suppress_everyone"), Some(json!(true)));
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 330,
            d: json!({
                "guild_id": "3",
                "version": 11,
                "suppress_everyone": false
            }),
        });
        assert!(backend.state().guild_settings[&Some(Snowflake(3))].suppress_everyone);

        // 56. v16 P1 #1 (429 retry aborts cleanly and does not resurrect Gateway-deleted channel_override entry):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 331,
            d: json!({
                "guild_id": "1",
                "version": 160,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(10), true);
        let p56_1 = recv_req(&mut req_rx).await;
        p56_1.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 332,
            d: json!({
                "guild_id": "1",
                "version": 161,
                "channel_overrides": {
                    "37": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert!(
            req_rx.try_recv().is_err(),
            "429 retry must abort instead of resurrecting deleted channel 10 override"
        );
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        assert!(
            !backend.state().guild_settings[&Some(Snowflake(1))]
                .channel_overrides
                .contains_key(&Snowflake(10))
        );

        // 57. v16 P2 #1 (rapid toggle false -> true (A) -> false (B): delayed Gateway echo of A must not clobber optimistic B):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 333,
            d: json!({
                "guild_id": "1",
                "version": 170,
                "suppress_roles": false
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch {
                suppress_roles: Some(true),
                ..Default::default()
            },
            "toggle A err",
        );
        let p57_a = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(1),
            GuildSettingsPatch {
                suppress_roles: Some(false),
                ..Default::default()
            },
            "toggle B err",
        );
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 334,
            d: json!({
                "guild_id": "1",
                "version": 171,
                "suppress_roles": true
            }),
        });
        assert!(
            !backend.state().guild_settings[&Some(Snowflake(1))].suppress_roles,
            "Gateway echo from toggle A must not revert in-flight optimistic toggle B"
        );
        assert_eq!(
            backend.state().guild_confirmed_field(Snowflake(1), "suppress_roles"),
            Some(json!(true))
        );
        p57_a.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 171,
                "suppress_roles": true
            }).to_string(),
        )).unwrap();
        let p57_b = recv_req(&mut req_rx).await;
        p57_b.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 172,
                "suppress_roles": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_confirmed_field(Snowflake(1), "suppress_roles") == Some(json!(false)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_confirmed_field(Snowflake(1), "suppress_roles"), Some(json!(false)));
        assert!(!backend.state().guild_settings[&Some(Snowflake(1))].suppress_roles);

        // 58. v16 P2 #2 (first-observed HTTP version v12 still syncs sibling fields after versionless partial Gateway event):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 335,
            d: json!({
                "id": "4",
                "name": "Guild 4",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        assert!(backend.state().guild_settings_version.get(&Some(Snowflake(4))).is_none());
        backend.update_guild_settings_fields(
            Snowflake(4),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "guild 4 notify err",
        );
        let p58_g4 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 336,
            d: json!({
                "guild_id": "4",
                "message_notifications": 1
            }),
        });
        p58_g4.reply.send((
            200,
            None,
            json!({
                "guild_id": "4",
                "version": 12,
                "message_notifications": 1,
                "suppress_everyone": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(4))).copied() == Some(12) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let st = backend.state();
            let gs = &st.guild_settings[&Some(Snowflake(4))];
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(4))).copied(), Some(12));
            assert!(gs.suppress_everyone);
            assert_eq!(st.guild_confirmed_field(Snowflake(4), "suppress_everyone"), Some(json!(true)));
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 337,
            d: json!({ "id": "4" }),
        });

        // 60. v17 P1 #2 (known_ver == None HTTP v12 must not overwrite versionless Gateway channel_override delete):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 338,
            d: json!({
                "id": "5",
                "name": "Guild 5",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 339,
            d: json!({
                "guild_id": "5",
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(5),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "guild 5 notify err",
        );
        let p60_g5 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 340,
            d: json!({
                "guild_id": "5",
                "message_notifications": 1,
                "channel_overrides": {}
            }),
        });
        p60_g5.reply.send((
            200,
            None,
            json!({
                "guild_id": "5",
                "version": 12,
                "message_notifications": 1,
                "suppress_everyone": true,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(5))).copied() == Some(12) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let st = backend.state();
            let gs = &st.guild_settings[&Some(Snowflake(5))];
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(5))).copied(), Some(12));
            assert!(gs.suppress_everyone);
            assert!(
                !gs.channel_overrides.contains_key(&Snowflake(10)),
                "stale HTTP v12 must not resurrect channel 10 deleted by versionless Gateway"
            );
            assert!(
                !st.channel_overrides_confirmed[&Some(Snowflake(5))]
                    .channel_overrides
                    .contains_key(&Snowflake(10))
            );
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 341,
            d: json!({ "id": "5" }),
        });

        // 61. v17 P2 (rapid guild hide_muted toggle OFF -> ON(A) -> OFF(B): delayed Gateway echo of A must not revert optimistic B):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 342,
            d: json!({
                "guild_id": "1",
                "version": 180,
                "hide_muted_channels": false
            }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let p61_a = recv_req(&mut req_rx).await;
        backend.set_guild_hide_muted_channels(Snowflake(1), false);
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 343,
            d: json!({
                "guild_id": "1",
                "version": 181,
                "hide_muted_channels": true
            }),
        });
        assert!(
            !backend.state().guild_hides_muted_channels(Snowflake(1)),
            "Gateway echo from hide ON(A) must not revert in-flight optimistic hide OFF(B)"
        );
        assert!(backend.state().is_guild_hide_muted_optimistic(Snowflake(1)));
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));
        p61_a.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 181,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        let p61_b = recv_req(&mut req_rx).await;
        p61_b.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 182,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if !backend.state().is_guild_hide_muted_optimistic(Snowflake(1))
                && !backend.state().guild_confirmed_hides_muted_channels(Snowflake(1))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(1)));
        assert!(!backend.state().is_guild_hide_muted_optimistic(Snowflake(1)));

        // 62. v18 P1 #2 (prior known_ver == 11 + versionless Gateway delete must NOT be reverted by HTTP v12):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 344,
            d: json!({
                "id": "6",
                "name": "Guild 6",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 345,
            d: json!({
                "guild_id": "6",
                "version": 11,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(6),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "guild 6 notify err",
        );
        let p62_g6 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 346,
            d: json!({
                "guild_id": "6",
                "message_notifications": 1,
                "channel_overrides": {}
            }),
        });
        p62_g6.reply.send((
            200,
            None,
            json!({
                "guild_id": "6",
                "version": 12,
                "message_notifications": 1,
                "suppress_everyone": true,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(6))).copied() == Some(12) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let st = backend.state();
            let gs = &st.guild_settings[&Some(Snowflake(6))];
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(6))).copied(), Some(12));
            assert!(gs.suppress_everyone);
            assert!(
                !gs.channel_overrides.contains_key(&Snowflake(10)),
                "HTTP v12 over v11 must not resurrect channel 10 deleted by versionless Gateway"
            );
            assert!(
                !st.channel_overrides_confirmed[&Some(Snowflake(6))]
                    .channel_overrides
                    .contains_key(&Snowflake(10))
            );
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 347,
            d: json!({ "id": "6" }),
        });

        // 63. v18 P2 (superseded Gateway echo bumps hide_muted gw_rev so concurrent HTTP 200 preserves confirmed ON on failure):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 348,
            d: json!({
                "id": "7",
                "name": "Guild 7",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(7),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "guild 7 notif err",
        );
        let p63_notif = recv_req(&mut req_rx).await;
        backend.set_guild_hide_muted_channels(Snowflake(7), true);
        backend.set_guild_hide_muted_channels(Snowflake(7), false);
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 349,
            d: json!({
                "guild_id": "7",
                "hide_muted_channels": true
            }),
        });
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(7)));
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(7)));
        p63_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "7",
                "version": 12,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        let p63_off = recv_req(&mut req_rx).await;
        assert!(
            backend.state().guild_confirmed_hides_muted_channels(Snowflake(7)),
            "stale sibling hide_muted_channels=false must not overwrite versionless Gateway ON"
        );
        p63_off.reply.send((500, None, json!({ "message": "err" }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.state().is_guild_hide_muted_optimistic(Snowflake(7)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            backend.state().guild_hides_muted_channels(Snowflake(7)),
            "failed OFF PATCH must roll back to Gateway-confirmed ON"
        );
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 350,
            d: json!({ "id": "7" }),
        });

        // 64. v19 P1 (partial channel_overrides confirm with known_ver=11 records resp_ver=13 so delayed v=12/13 GW cannot resurrect/revert):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 351,
            d: json!({
                "id": "8",
                "name": "Guild 8",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 352,
            d: json!({
                "guild_id": "8",
                "version": 11,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(8)), Snowflake(10), true);
        let p64_req = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 353,
            d: json!({
                "guild_id": "8",
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        p64_req.reply.send((
            200,
            None,
            json!({
                "guild_id": "8",
                "version": 13,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().channel_overrides_version.get(&Some(Snowflake(8))).copied() == Some(13) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let st = backend.state();
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(8))).copied(), Some(13));
            assert_eq!(st.channel_overrides_version.get(&Some(Snowflake(8))).copied(), Some(13));
            assert!(
                st.guild_settings[&Some(Snowflake(8))]
                    .channel_overrides
                    .get(&Snowflake(10))
                    .is_some_and(|o| o.muted)
            );
            assert!(
                !st.guild_settings[&Some(Snowflake(8))]
                    .channel_overrides
                    .contains_key(&Snowflake(37))
            );
            assert!(
                !st.channel_overrides_confirmed[&Some(Snowflake(8))]
                    .channel_overrides
                    .contains_key(&Snowflake(37))
            );
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 354,
            d: json!({
                "guild_id": "8",
                "version": 12,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 355,
            d: json!({
                "guild_id": "8",
                "version": 13,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        {
            let st = backend.state();
            assert!(
                st.guild_settings[&Some(Snowflake(8))]
                    .channel_overrides
                    .get(&Snowflake(10))
                    .is_some_and(|o| o.muted),
                "delayed Gateway v12/13 must not revert partially confirmed channel 10"
            );
            assert!(
                st.channel_overrides_confirmed[&Some(Snowflake(8))]
                    .channel_overrides
                    .get(&Snowflake(10))
                    .is_some_and(|o| o.muted)
            );
            assert!(
                !st.guild_settings[&Some(Snowflake(8))]
                    .channel_overrides
                    .contains_key(&Snowflake(37)),
                "delayed Gateway v12/13 must not resurrect Gateway-deleted channel 37"
            );
            assert!(
                !st.channel_overrides_confirmed[&Some(Snowflake(8))]
                    .channel_overrides
                    .contains_key(&Snowflake(37))
            );
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 356,
            d: json!({ "id": "8" }),
        });

        // 65. v19/v20 P2 (bulk hide_muted_channels ON PATCH must not overwrite same-value versionless GW OFF or allow same-ver GW echo):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 357,
            d: json!({
                "id": "9",
                "name": "Guild 9",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 358,
            d: json!({
                "guild_id": "9",
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 359,
            d: json!({
                "guild_id": "1",
                "version": 190,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 360,
            d: json!({
                "guild_id": "3",
                "version": 20,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 361,
            d: json!({ "default_hide_muted_channels": false }),
        });
        assert_eq!(backend.state().guild_settings_version.get(&Some(Snowflake(9))).copied(), None);
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(9)));
        backend.set_default_hide_muted_channels(true, true);
        let p65_user = recv_req(&mut req_rx).await;
        assert_eq!((p65_user.method.as_str(), p65_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        p65_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p65_g9 = recv_req(&mut req_rx).await;
        assert_eq!((p65_g9.method.as_str(), p65_g9.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/9/settings"));
        let (p65_rev_before, p65_gw_rev_before) = {
            let st = backend.state();
            (
                st.guild_hide_muted_rev.get(&Snowflake(9)).copied().unwrap_or(0),
                st.guild_hide_muted_gw_rev.get(&Snowflake(9)).copied().unwrap_or(0),
            )
        };
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 362,
            d: json!({
                "guild_id": "9",
                "hide_muted_channels": false
            }),
        });
        {
            let st = backend.state();
            assert_eq!(st.guild_hide_muted_rev.get(&Snowflake(9)).copied().unwrap_or(0), p65_rev_before);
            assert_eq!(st.guild_hide_muted_gw_rev.get(&Snowflake(9)).copied().unwrap_or(0), p65_gw_rev_before + 1);
        }
        p65_g9.reply.send((
            200,
            None,
            json!({
                "guild_id": "9",
                "version": 12,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(9))).copied() == Some(12) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_settings_version.get(&Some(Snowflake(9))).copied(), Some(12));
        assert!(
            !backend.state().guild_hides_muted_channels(Snowflake(9)),
            "bulk ON HTTP 200 must not overwrite versionless Gateway OFF"
        );
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(9)));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 363,
            d: json!({
                "guild_id": "9",
                "version": 12,
                "hide_muted_channels": true
            }),
        });
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(9)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(9)));
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 364,
            d: json!({ "id": "9" }),
        });

        // 66. v20 P1 #1 (stale default_hide_muted_channels HTTP 200 after Gateway OFF must NOT start bulk guild PATCHes):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 365,
            d: json!({ "default_hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 366,
            d: json!({ "default_hide_muted_channels": false }),
        });
        assert!(!backend.state().user_settings.default_hide_muted_channels());
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 367,
            d: json!({
                "guild_id": "1",
                "version": 191,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p66_user = recv_req(&mut req_rx).await;
        assert_eq!((p66_user.method.as_str(), p66_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        let (dhm_rev_before, dhm_gw_rev_before) = {
            let st = backend.state();
            (st.default_hide_muted_rev, st.default_hide_muted_gw_rev)
        };
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 368,
            d: json!({ "default_hide_muted_channels": false }),
        });
        {
            let st = backend.state();
            assert_eq!(st.default_hide_muted_rev, dhm_rev_before);
            assert_eq!(st.default_hide_muted_gw_rev, dhm_gw_rev_before + 1);
        }
        p66_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        {
            let st = backend.state();
            assert!(!st.user_settings.default_hide_muted_channels());
            assert!(!st.default_hide_muted_confirmed());
        }
        assert!(req_rx.try_recv().is_err(), "stale default_hide_muted_channels HTTP 200 must not dispatch bulk guild PATCHes");

        // 67. v20 P2 (#1 direct toggle pure versionless GW OFF, #2 skipped channel_overrides same-ver GW echo, #3 GUILD_DELETE resurrection):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 369,
            d: json!({
                "id": "10",
                "name": "Guild 10",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 370,
            d: json!({
                "guild_id": "10",
                "hide_muted_channels": false
            }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(10), true);
        let p67_req = recv_req(&mut req_rx).await;
        assert_eq!((p67_req.method.as_str(), p67_req.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/10/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 371,
            d: json!({
                "guild_id": "10",
                "hide_muted_channels": false
            }),
        });
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(10)));
        assert!(!backend.state().is_guild_hide_muted_optimistic(Snowflake(10)));
        p67_req.reply.send((
            200,
            None,
            json!({
                "guild_id": "10",
                "version": 12,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(10))).copied() == Some(12) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(10)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(10)));

        // P2 #2: skipped channel_overrides on sibling HTTP 200 v14 records channel_overrides_version=14 so delayed v14 GW cannot resurrect:
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 372,
            d: json!({
                "guild_id": "10",
                "version": 13,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(10),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "guild 10 notify err",
        );
        let p67_co = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 373,
            d: json!({
                "guild_id": "10",
                "channel_overrides": {}
            }),
        });
        p67_co.reply.send((
            200,
            None,
            json!({
                "guild_id": "10",
                "version": 14,
                "message_notifications": 1,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(10))).copied() == Some(14) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let st = backend.state();
            assert_eq!(st.channel_overrides_version.get(&Some(Snowflake(10))).copied(), Some(14));
            assert!(!st.guild_settings[&Some(Snowflake(10))].channel_overrides.contains_key(&Snowflake(10)));
            assert!(!st.channel_overrides_confirmed[&Some(Snowflake(10))].channel_overrides.contains_key(&Snowflake(10)));
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 374,
            d: json!({
                "guild_id": "10",
                "version": 14,
                "message_notifications": 1,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        {
            let st = backend.state();
            assert!(!st.guild_settings[&Some(Snowflake(10))].channel_overrides.contains_key(&Snowflake(10)));
            assert!(!st.channel_overrides_confirmed[&Some(Snowflake(10))].channel_overrides.contains_key(&Snowflake(10)));
        }

        // P2 #3: GUILD_DELETE followed by delayed USER_GUILD_SETTINGS_UPDATE must not resurrect settings/versions:
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 375,
            d: json!({ "id": "10" }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 376,
            d: json!({
                "guild_id": "10",
                "version": 15,
                "hide_muted_channels": true,
                "suppress_everyone": true
            }),
        });
        {
            let st = backend.state();
            assert!(!st.guild_settings.contains_key(&Some(Snowflake(10))));
            assert!(!st.guild_settings_version.contains_key(&Some(Snowflake(10))));
            assert!(!st.channel_overrides_version.contains_key(&Some(Snowflake(10))));
            assert!(!st.channel_overrides_confirmed.contains_key(&Some(Snowflake(10))));
            assert!(!st.guild_confirmed_hides_muted_channels(Snowflake(10)));
        }

        // 68. v21 P1 #1 (join order: USER_GUILD_SETTINGS_UPDATE arrives before GUILD_CREATE and is replayed on join):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 377,
            d: json!({
                "guild_id": "11",
                "version": 1,
                "hide_muted_channels": true
            }),
        });
        assert!(!backend.state().guild_settings.contains_key(&Some(Snowflake(11))));
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 378,
            d: json!({
                "id": "11",
                "name": "Guild 11",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        {
            let st = backend.state();
            assert!(st.guild_hides_muted_channels(Snowflake(11)));
            assert!(st.guild_confirmed_hides_muted_channels(Snowflake(11)));
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(11))).copied(), Some(1));
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 379,
            d: json!({ "id": "11" }),
        });

        // 69. v21 P1 #2 (unrelated USER_SETTINGS_UPDATE full snapshot carrying unchanged default_hide_muted_channels=false must NOT cancel bulk ON):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 380,
            d: json!({
                "default_hide_muted_channels": false,
                "message_display_compact": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 381,
            d: json!({
                "guild_id": "1",
                "version": 192,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 382,
            d: json!({
                "guild_id": "3",
                "version": 21,
                "hide_muted_channels": true
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p69_user = recv_req(&mut req_rx).await;
        let dhm_gw_before = backend.state().default_hide_muted_gw_rev;
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 383,
            d: json!({
                "default_hide_muted_channels": false,
                "message_display_compact": true
            }),
        });
        {
            let st = backend.state();
            assert_eq!(st.default_hide_muted_gw_rev, dhm_gw_before);
            assert!(st.user_settings.message_display_compact());
        }
        p69_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p69_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p69_g1.method.as_str(), p69_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        assert_eq!(p69_g1.body, json!({ "hide_muted_channels": true }));
        p69_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 193,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(1))).copied() == Some(193) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 384,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 70. v21 P1 #3 (in-flight bulk loop skips/aborts on Gateway changes from another device):
        // 70a: per-guild GW update skips Guild 3.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 385,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 386,
            d: json!({
                "guild_id": "1",
                "version": 194,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 387,
            d: json!({
                "guild_id": "3",
                "version": 22,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p70a_user = recv_req(&mut req_rx).await;
        p70a_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p70a_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p70a_g1.method.as_str(), p70a_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 388,
            d: json!({
                "guild_id": "3",
                "version": 23,
                "hide_muted_channels": false
            }),
        });
        p70a_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 195,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "bulk loop must skip Guild 3 after per-guild GW change");
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 389,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 70b: account default GW flip OFF breaks bulk loop before Guild 3.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 390,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 391,
            d: json!({
                "guild_id": "1",
                "version": 196,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 392,
            d: json!({
                "guild_id": "3",
                "version": 24,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p70b_user = recv_req(&mut req_rx).await;
        p70b_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p70b_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p70b_g1.method.as_str(), p70b_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 393,
            d: json!({ "default_hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 394,
            d: json!({ "default_hide_muted_channels": false }),
        });
        p70b_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 197,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "bulk loop must abort remaining guilds after account default GW OFF");
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));

        // 71. v21 P2 (stale menu toggle after GUILD_DELETE leaves no orphan guild_settings and blocks delayed GW echo):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 395,
            d: json!({
                "id": "12",
                "name": "Guild 12",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 396,
            d: json!({ "id": "12" }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(12), true);
        {
            let st = backend.state();
            assert!(!st.guild_settings.contains_key(&Some(Snowflake(12))));
            assert!(!st.is_guild_hide_muted_optimistic(Snowflake(12)));
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(req_rx.try_recv().is_err(), "deleted guild toggle must not send HTTP PATCH");
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 397,
            d: json!({
                "guild_id": "12",
                "version": 2,
                "hide_muted_channels": true
            }),
        });
        {
            let st = backend.state();
            assert!(!st.guild_settings.contains_key(&Some(Snowflake(12))));
            assert!(!st.guild_settings_version.contains_key(&Some(Snowflake(12))));
        }

        // 72. v22 P1 #1 (concurrent optimistic compact update + Gateway snapshot with unchanged default_hide_muted=false must NOT cancel bulk ON):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 398,
            d: json!({
                "default_hide_muted_channels": false,
                "message_display_compact": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 399,
            d: json!({
                "guild_id": "1",
                "version": 198,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 400,
            d: json!({
                "guild_id": "3",
                "version": 25,
                "hide_muted_channels": true
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p72_user = recv_req(&mut req_rx).await;
        backend.update_user_settings(UserSettingsPatch {
            message_display_compact: Some(true),
            ..Default::default()
        });
        let p72_compact = recv_req(&mut req_rx).await;
        let dhm_gw_before_72 = backend.state().default_hide_muted_gw_rev;
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 401,
            d: json!({
                "default_hide_muted_channels": false,
                "message_display_compact": true
            }),
        });
        assert_eq!(backend.state().default_hide_muted_gw_rev, dhm_gw_before_72);
        p72_compact.reply.send((200, None, json!({ "message_display_compact": true }).to_string())).unwrap();
        p72_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p72_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p72_g1.method.as_str(), p72_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        assert_eq!(p72_g1.body, json!({ "hide_muted_channels": true }));
        p72_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 199,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(1))).copied() == Some(199) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 402,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 73. v22 P1 #2 (per-guild GW OFF arriving BEFORE account HTTP 200 must still skip that guild in bulk loop):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 403,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 404,
            d: json!({
                "guild_id": "1",
                "version": 200,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 405,
            d: json!({
                "guild_id": "3",
                "version": 26,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p73_user = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 406,
            d: json!({
                "guild_id": "3",
                "version": 27,
                "hide_muted_channels": false
            }),
        });
        p73_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p73_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p73_g1.method.as_str(), p73_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p73_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 201,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "pre-200 GW OFF on Guild 3 must still skip Guild 3");
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 407,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 74. v22 P1 #3 (delayed pre-ON snapshot must suppress via prior before expected.back() so bulk OFF completes):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 408,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 409,
            d: json!({
                "guild_id": "1",
                "version": 202,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 410,
            d: json!({
                "guild_id": "3",
                "version": 28,
                "hide_muted_channels": true
            }),
        });
        backend.set_default_hide_muted_channels(true, false);
        let p74_on = recv_req(&mut req_rx).await;
        p74_on.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        for _ in 0..40 {
            if backend.state().default_hide_muted_confirmed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().default_hide_muted_confirmed());
        backend.set_default_hide_muted_channels(false, true);
        let p74_off = recv_req(&mut req_rx).await;
        p74_off.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let p74_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p74_g1.method.as_str(), p74_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        assert_eq!(p74_g1.body, json!({ "hide_muted_channels": false }));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 411,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 412,
            d: json!({ "default_hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 413,
            d: json!({ "default_hide_muted_channels": false }),
        });
        p74_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 203,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        let p74_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p74_g3.method.as_str(), p74_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p74_g3.body, json!({ "hide_muted_channels": false }));
        p74_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 29,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(29) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied(), Some(29));

        // 75. v22 P2 (guard abort during 429 retry must NOT emit spurious ActionFailed/NotAuthenticated):
        while events.try_recv().is_ok() {}
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 414,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 415,
            d: json!({
                "guild_id": "1",
                "version": 204,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 416,
            d: json!({
                "guild_id": "3",
                "version": 30,
                "hide_muted_channels": true
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p75_user = recv_req(&mut req_rx).await;
        p75_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p75_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p75_g1.method.as_str(), p75_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p75_g1.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 417,
            d: json!({
                "guild_id": "1",
                "version": 205,
                "hide_muted_channels": false
            }),
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(req_rx.try_recv().is_err(), "aborted 429 retry must not resend PATCH for Guild 1");
        while let Ok(ev) = events.try_recv() {
            assert!(
                ev.action_failed_error().is_none(),
                "guard-aborted 429 retry must not emit ActionFailed: {ev:?}"
            );
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 418,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 76. v23 P1 #1 (HTTP 200 synced_preferences must NOT pollute user_settings_gateway_raw so later Gateway snapshot still sees sibling change):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 419,
            d: json!({
                "default_hide_muted_channels": false,
                "synced_preferences": "old"
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 420,
            d: json!({
                "guild_id": "1",
                "version": 206,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 421,
            d: json!({
                "guild_id": "3",
                "version": 31,
                "hide_muted_channels": true
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p76_user = recv_req(&mut req_rx).await;
        backend.update_user_settings(UserSettingsPatch {
            synced_preferences: Some("new".to_owned()),
            ..Default::default()
        });
        let p76_gif = recv_req(&mut req_rx).await;
        p76_gif.reply.send((200, None, json!({ "synced_preferences": "new" }).to_string())).unwrap();
        for _ in 0..40 {
            if backend.state().user_settings.raw.get("synced_preferences") == Some(&json!("new")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().user_settings.raw.get("synced_preferences"), Some(&json!("new")));
        let dhm_gw_before_76 = backend.state().default_hide_muted_gw_rev;
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 422,
            d: json!({
                "default_hide_muted_channels": false,
                "synced_preferences": "new"
            }),
        });
        assert_eq!(backend.state().default_hide_muted_gw_rev, dhm_gw_before_76);
        p76_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p76_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p76_g1.method.as_str(), p76_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        assert_eq!(p76_g1.body, json!({ "hide_muted_channels": true }));
        p76_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 207,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(1))).copied() == Some(207) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 423,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 77. v23 P1 #2 (TWO pre-save unrelated snapshots carrying OFF must preserve prior so own ON echo still completes bulk):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 424,
            d: json!({
                "default_hide_muted_channels": false,
                "message_display_compact": false,
                "locale": "en-US"
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 425,
            d: json!({
                "guild_id": "1",
                "version": 208,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 426,
            d: json!({
                "guild_id": "3",
                "version": 32,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p77_user = recv_req(&mut req_rx).await;
        p77_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p77_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p77_g1.method.as_str(), p77_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 427,
            d: json!({
                "default_hide_muted_channels": false,
                "message_display_compact": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 428,
            d: json!({
                "default_hide_muted_channels": false,
                "locale": "ko"
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 429,
            d: json!({ "default_hide_muted_channels": true }),
        });
        p77_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 209,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        let p77_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p77_g3.method.as_str(), p77_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p77_g3.body, json!({ "hide_muted_channels": true }));
        p77_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 33,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(33) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied(), Some(33));

        // 78. v23 P1 #3 (sibling HTTP 200 advancing version past another device's OFF must bump gw_rev so bulk loop skips Guild 3):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 430,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 431,
            d: json!({
                "guild_id": "1",
                "version": 210,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 432,
            d: json!({
                "guild_id": "3",
                "version": 34,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p78_user = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif",
        );
        let p78_g3_notif = recv_req(&mut req_rx).await;
        p78_g3_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 36,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(36) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied(), Some(36));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 433,
            d: json!({
                "guild_id": "3",
                "version": 35,
                "hide_muted_channels": false
            }),
        });
        p78_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p78_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p78_g1.method.as_str(), p78_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p78_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 211,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "sibling-advanced v36 write must skip Guild 3 in bulk loop");
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 434,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 79. v23 P2 #1 (leave+rejoin BEFORE account HTTP 200 settles must still invalidate that guild for bulk loop):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 435,
            d: json!({
                "id": "13",
                "name": "Guild 13",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 436,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 437,
            d: json!({
                "guild_id": "1",
                "version": 212,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 438,
            d: json!({
                "guild_id": "3",
                "version": 37,
                "hide_muted_channels": true
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p79_user = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 439,
            d: json!({ "id": "13" }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 440,
            d: json!({
                "id": "13",
                "name": "Guild 13",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        p79_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "guild leaving and rejoining before account HTTP 200 must be skipped");
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 441,
            d: json!({ "id": "13" }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 442,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 80. v23 P2 #2 (guild becoming temporarily unavailable during 429 retry counts toward partial failure warning):
        while events.try_recv().is_ok() {}
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 443,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 444,
            d: json!({
                "guild_id": "1",
                "version": 213,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 445,
            d: json!({
                "guild_id": "3",
                "version": 38,
                "hide_muted_channels": true
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p80_user = recv_req(&mut req_rx).await;
        p80_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p80_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p80_g1.method.as_str(), p80_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p80_g1.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 446,
            d: json!({ "id": "1", "unavailable": true }),
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(req_rx.try_recv().is_err(), "unavailable guild 429 retry must not resend PATCH");
        let mut saw_unavail_error = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("community temporarily unavailable")
            {
                saw_unavail_error = true;
            }
        }
        assert!(saw_unavail_error, "unavailable guild during 429 wait must emit ActionFailed");
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 447,
            d: json!({
                "id": "1",
                "name": "Guild 1",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 448,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 81. v24 P1 #1 (channel_override HTTP 200 v41 + delayed remote OFF Gateway v40 still skips Guild 3 in bulk ON):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 449,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 450,
            d: json!({
                "guild_id": "1",
                "version": 214,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 451,
            d: json!({
                "guild_id": "3",
                "version": 39,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p81_user = recv_req(&mut req_rx).await;
        backend.set_channel_muted(Some(Snowflake(3)), Snowflake(10), true);
        let p81_co = recv_req(&mut req_rx).await;
        p81_co.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 41,
                "hide_muted_channels": false,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(41) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 452,
            d: json!({
                "guild_id": "3",
                "version": 40,
                "hide_muted_channels": false
            }),
        });
        p81_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p81_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p81_g1.method.as_str(), p81_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p81_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 215,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "delayed v40 remote OFF after channel_override v41 must skip Guild 3");
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 453,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 82. v24 P1 #2 (notification HTTP 200 v43 + same-ver GW v43 echo + remote OFF GW v44 skips Guild 3 in bulk ON):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 454,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 455,
            d: json!({
                "guild_id": "1",
                "version": 216,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 456,
            d: json!({
                "guild_id": "3",
                "version": 42,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p82_user = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif",
        );
        let p82_notif = recv_req(&mut req_rx).await;
        p82_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 43,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(43) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 457,
            d: json!({
                "guild_id": "3",
                "version": 43,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 458,
            d: json!({
                "guild_id": "3",
                "version": 44,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        p82_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p82_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p82_g1.method.as_str(), p82_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p82_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 217,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "remote OFF v44 after same-ver v43 GW echo must skip Guild 3");
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 459,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 83. v24 P1 #3 (rejoin with delayed pre-leave v15 buffered then fresh v1 after GUILD_CREATE resets stale pre-leave settings):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 460,
            d: json!({
                "id": "14",
                "name": "Guild 14",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 461,
            d: json!({
                "guild_id": "14",
                "version": 14,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 462,
            d: json!({ "id": "14" }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 463,
            d: json!({
                "guild_id": "14",
                "version": 15,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 464,
            d: json!({
                "id": "14",
                "name": "Guild 14",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 465,
            d: json!({
                "guild_id": "14",
                "version": 1,
                "hide_muted_channels": true,
                "message_notifications": 1
            }),
        });
        {
            let st = backend.state();
            assert!(st.guild_hides_muted_channels(Snowflake(14)));
            assert!(st.guild_confirmed_hides_muted_channels(Snowflake(14)));
            assert_eq!(st.guild_settings[&Some(Snowflake(14))].message_notifications, 1);
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(14))).copied(), Some(1));
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 466,
            d: json!({ "id": "14" }),
        });

        // 84. v24 P2 (unrelated notification-only v46 & v47 skip does NOT drop Guild 3 from bulk ON):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 467,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 468,
            d: json!({
                "guild_id": "1",
                "version": 218,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 469,
            d: json!({
                "guild_id": "3",
                "version": 45,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p84_user = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(2),
                ..Default::default()
            },
            "g3 notif2",
        );
        let p84_notif = recv_req(&mut req_rx).await;
        p84_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 47,
                "message_notifications": 2,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(47) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 470,
            d: json!({
                "guild_id": "3",
                "version": 46,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 471,
            d: json!({
                "guild_id": "3",
                "version": 47,
                "message_notifications": 2,
                "hide_muted_channels": false
            }),
        });
        p84_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p84_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p84_g3.method.as_str(), p84_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p84_g3.body, json!({ "hide_muted_channels": true }));
        p84_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 48,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(48) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 472,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 85. v25 P1 #1 (concurrent same-version v50 notification + remote v50 hide=true applies remote hide=true):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 473,
            d: json!({
                "guild_id": "3",
                "version": 49,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v50",
        );
        let p85_notif = recv_req(&mut req_rx).await;
        p85_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 50,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(50) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 474,
            d: json!({
                "guild_id": "3",
                "version": 50,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 475,
            d: json!({
                "guild_id": "3",
                "version": 50,
                "message_notifications": 0,
                "hide_muted_channels": true
            }),
        });
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(3)));

        // 86. v25 P1 #2 (rejoin with TWO delayed pre-leave frames v15 and v16 BEFORE fresh v1 & v2 applies fresh settings):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 476,
            d: json!({
                "id": "15",
                "name": "Guild 15",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 477,
            d: json!({
                "guild_id": "15",
                "version": 14,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 478,
            d: json!({ "id": "15" }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 479,
            d: json!({
                "guild_id": "15",
                "version": 15,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 480,
            d: json!({
                "id": "15",
                "name": "Guild 15",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 481,
            d: json!({
                "guild_id": "15",
                "version": 16,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 482,
            d: json!({
                "guild_id": "15",
                "version": 1,
                "hide_muted_channels": true,
                "message_notifications": 1
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 483,
            d: json!({
                "guild_id": "15",
                "version": 2,
                "hide_muted_channels": true,
                "message_notifications": 2
            }),
        });
        {
            let st = backend.state();
            assert!(st.guild_hides_muted_channels(Snowflake(15)));
            assert!(st.guild_confirmed_hides_muted_channels(Snowflake(15)));
            assert_eq!(st.guild_settings[&Some(Snowflake(15))].message_notifications, 2);
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(15))).copied(), Some(2));
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 484,
            d: json!({ "id": "15" }),
        });

        // 87. v25 P2 #1 (re-saving same notification value v53=1 over v52=1 does NOT skip Guild 3 in bulk ON):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 485,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 486,
            d: json!({
                "guild_id": "1",
                "version": 219,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 487,
            d: json!({
                "guild_id": "3",
                "version": 51,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p87_user = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v53",
        );
        let p87_notif = recv_req(&mut req_rx).await;
        p87_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 53,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(53) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 488,
            d: json!({
                "guild_id": "3",
                "version": 52,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 489,
            d: json!({
                "guild_id": "3",
                "version": 53,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        p87_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p87_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p87_g3.method.as_str(), p87_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p87_g3.body, json!({ "hide_muted_channels": true }));
        p87_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 54,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(54) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 490,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 88. v25 P2 #2 (prior notification HTTP 200 carrying unchanged confirmed ON during optimistic OFF does NOT block bulk ON):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 491,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 492,
            d: json!({
                "guild_id": "1",
                "version": 220,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 493,
            d: json!({
                "guild_id": "3",
                "version": 55,
                "message_notifications": 0,
                "hide_muted_channels": true
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v56",
        );
        let p88_notif = recv_req(&mut req_rx).await;
        backend.set_guild_hide_muted_channels(Snowflake(3), false);
        backend.set_default_hide_muted_channels(true, true);
        let p88_user = recv_req(&mut req_rx).await;
        p88_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 56,
                "message_notifications": 1,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        let p88_g3_off = recv_req(&mut req_rx).await;
        assert_eq!((p88_g3_off.method.as_str(), p88_g3_off.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p88_g3_off.body, json!({ "hide_muted_channels": false }));
        p88_g3_off.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 57,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        p88_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p88_g3_on = recv_req(&mut req_rx).await;
        assert_eq!((p88_g3_on.method.as_str(), p88_g3_on.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p88_g3_on.body, json!({ "hide_muted_channels": true }));
        p88_g3_on.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 58,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(58) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 494,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 89. v26 P1 #1 (reversed Step 85: remote v60 hide=true arrives BEFORE own v60 notif=1 echo -> remote hide wins):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 495,
            d: json!({
                "guild_id": "3",
                "version": 59,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v60",
        );
        let p89_notif = recv_req(&mut req_rx).await;
        p89_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 60,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(60) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 496,
            d: json!({
                "guild_id": "3",
                "version": 60,
                "message_notifications": 0,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 497,
            d: json!({
                "guild_id": "3",
                "version": 60,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));
        assert!(backend.state().guild_confirmed_hides_muted_channels(Snowflake(3)));

        // 90. v26 P1 #2 (delayed pre-leave v16 carrying channel_overrides does NOT clear rejoin guard):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 498,
            d: json!({
                "id": "15",
                "name": "Guild 15",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 499,
            d: json!({
                "guild_id": "15",
                "version": 14,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 500,
            d: json!({ "id": "15" }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 501,
            d: json!({
                "guild_id": "15",
                "version": 15,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 502,
            d: json!({
                "id": "15",
                "name": "Guild 15",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 503,
            d: json!({
                "guild_id": "15",
                "version": 16,
                "hide_muted_channels": false,
                "message_notifications": 0,
                "channel_overrides": {}
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 504,
            d: json!({
                "guild_id": "15",
                "version": 1,
                "hide_muted_channels": true,
                "message_notifications": 1
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 505,
            d: json!({
                "guild_id": "15",
                "version": 2,
                "hide_muted_channels": true,
                "message_notifications": 2
            }),
        });
        {
            let st = backend.state();
            assert!(st.guild_hides_muted_channels(Snowflake(15)));
            assert!(st.guild_confirmed_hides_muted_channels(Snowflake(15)));
            assert_eq!(st.guild_settings[&Some(Snowflake(15))].message_notifications, 2);
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(15))).copied(), Some(2));
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 506,
            d: json!({ "id": "15" }),
        });

        // 91. v26 P1 #3 (rejoin current v1 -> delayed pre-leave v16 -> current v2 rejects stale v16):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 507,
            d: json!({
                "id": "16",
                "name": "Guild 16",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 508,
            d: json!({
                "guild_id": "16",
                "version": 14,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 509,
            d: json!({ "id": "16" }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 510,
            d: json!({
                "id": "16",
                "name": "Guild 16",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 511,
            d: json!({
                "guild_id": "16",
                "version": 1,
                "hide_muted_channels": true,
                "message_notifications": 1
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 512,
            d: json!({
                "guild_id": "16",
                "version": 16,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 513,
            d: json!({
                "guild_id": "16",
                "version": 2,
                "hide_muted_channels": true,
                "message_notifications": 2
            }),
        });
        {
            let st = backend.state();
            assert!(st.guild_hides_muted_channels(Snowflake(16)));
            assert!(st.guild_confirmed_hides_muted_channels(Snowflake(16)));
            assert_eq!(st.guild_settings[&Some(Snowflake(16))].message_notifications, 2);
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(16))).copied(), Some(2));
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 514,
            d: json!({ "id": "16" }),
        });

        // 92. v26 P2 #1 (delayed echo of rejected HTTP 200 (v62, false) even as first GW v62 does NOT skip Guild 3):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 515,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 516,
            d: json!({
                "guild_id": "1",
                "version": 221,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 517,
            d: json!({
                "guild_id": "3",
                "version": 61,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v62",
        );
        let p92_notif = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 518,
            d: json!({
                "guild_id": "3",
                "hide_muted_channels": true
            }),
        });
        p92_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 62,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(62) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 519,
            d: json!({
                "guild_id": "3",
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p92_user = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 520,
            d: json!({
                "guild_id": "3",
                "version": 62,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        p92_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p92_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p92_g3.method.as_str(), p92_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p92_g3.body, json!({ "hide_muted_channels": true }));
        p92_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 63,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(63) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 521,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 93. v26 P2 #2 (reversed Step 87: GW v66 same-value notif echo BEFORE HTTP 200 v66 does NOT skip Guild 3, while 500 failure DOES skip Guild 3):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 522,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 523,
            d: json!({
                "guild_id": "1",
                "version": 222,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 524,
            d: json!({
                "guild_id": "3",
                "version": 65,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p93_user = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v66",
        );
        let p93_notif = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 525,
            d: json!({
                "guild_id": "3",
                "version": 66,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        p93_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 66,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if !lock(&backend.guild_settings_in_flight)
                .contains_key(&(Snowflake(3), "message_notifications".to_owned()))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        p93_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p93_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p93_g3.method.as_str(), p93_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p93_g3.body, json!({ "hide_muted_channels": true }));
        p93_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 67,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(67) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 526,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // Part B: same-hide GW v69 while non-hide PATCH fails 500 flushes deferred gw_rev and skips Guild 3.
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 527,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 528,
            d: json!({
                "guild_id": "3",
                "version": 68,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p93b_user = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v69 fail",
        );
        let p93b_notif = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 529,
            d: json!({
                "guild_id": "3",
                "version": 69,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        p93b_notif.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if !lock(&backend.guild_settings_in_flight)
                .contains_key(&(Snowflake(3), "message_notifications".to_owned()))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        p93b_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "unclaimed deferred GW v69 on 500 failure must bump gw_rev and skip Guild 3");
        while events.try_recv().is_ok() {}
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 530,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 94. v27 P1 #1 (rejoin after last observed v1 still blocks delayed pre-leave v3 -> current v2 applies):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 531,
            d: json!({
                "id": "17",
                "name": "Guild 17",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 532,
            d: json!({
                "guild_id": "17",
                "version": 1,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 533,
            d: json!({ "id": "17" }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 534,
            d: json!({
                "id": "17",
                "name": "Guild 17",
                "channels": [],
                "roles": [],
                "members": []
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 535,
            d: json!({
                "guild_id": "17",
                "version": 1,
                "hide_muted_channels": true,
                "message_notifications": 1
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 536,
            d: json!({
                "guild_id": "17",
                "version": 3,
                "hide_muted_channels": false,
                "message_notifications": 0
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 537,
            d: json!({
                "guild_id": "17",
                "version": 2,
                "hide_muted_channels": true,
                "message_notifications": 2
            }),
        });
        {
            let st = backend.state();
            assert!(st.guild_hides_muted_channels(Snowflake(17)));
            assert!(st.guild_confirmed_hides_muted_channels(Snowflake(17)));
            assert_eq!(st.guild_settings[&Some(Snowflake(17))].message_notifications, 2);
            assert_eq!(st.guild_settings_version.get(&Some(Snowflake(17))).copied(), Some(2));
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 538,
            d: json!({ "id": "17" }),
        });

        // 95. v27 P1 #2 (same-version v70 remote channel_overrides applies after HTTP v70 & is preserved on local write):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 539,
            d: json!({
                "guild_id": "3",
                "version": 69,
                "message_notifications": 1,
                "hide_muted_channels": false,
                "channel_overrides": {}
            }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(3), true);
        let p95_hide = recv_req(&mut req_rx).await;
        p95_hide.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 70,
                "message_notifications": 1,
                "hide_muted_channels": true,
                "channel_overrides": {}
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(70) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 540,
            d: json!({
                "guild_id": "3",
                "version": 70,
                "message_notifications": 1,
                "hide_muted_channels": false,
                "channel_overrides": {
                    "11": { "muted": true }
                }
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 541,
            d: json!({
                "guild_id": "3",
                "version": 70,
                "message_notifications": 1,
                "hide_muted_channels": true,
                "channel_overrides": {}
            }),
        });
        {
            let st = backend.state();
            assert!(st.guild_hides_muted_channels(Snowflake(3)));
            assert!(st.is_channel_muted(Some(Snowflake(3)), Snowflake(11), 0));
            assert!(
                st.channel_overrides_confirmed
                    .get(&Some(Snowflake(3)))
                    .and_then(|co| co.channel_overrides.get(&Snowflake(11)))
                    .is_some_and(|c| c.muted),
                "concurrent same-version remote channel mute must be confirmed"
            );
        }
        backend.set_channel_muted(Some(Snowflake(3)), Snowflake(12), true);
        let p95_ch12 = recv_req(&mut req_rx).await;
        assert_eq!((p95_ch12.method.as_str(), p95_ch12.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p95_ch12.body["channel_overrides"]["11"]["muted"], json!(true));
        assert_eq!(p95_ch12.body["channel_overrides"]["12"]["muted"], json!(true));
        p95_ch12.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 71,
                "message_notifications": 1,
                "hide_muted_channels": true,
                "channel_overrides": {
                    "11": { "muted": true },
                    "12": { "muted": true }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.channel_overrides_version.get(&Some(Snowflake(3))).copied() == Some(71)
                && !lock(&backend.channel_override_writes).contains_key(&Some(Snowflake(3)))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // 96. v27 P1 #3 (queued non-hide notif write behind bulk guild lock must NOT suppress remote same-hide gw_rev during 429 retry):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 542,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 543,
            d: json!({
                "guild_id": "1",
                "version": 223,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 544,
            d: json!({
                "guild_id": "3",
                "version": 72,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p96_user = recv_req(&mut req_rx).await;
        p96_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p96_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p96_g3.method.as_str(), p96_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p96_g3.body, json!({ "hide_muted_channels": true }));
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 queued notif during 429",
        );
        p96_g3.reply.send((429, Some("0.08"), json!({ "retry_after": 0.08 }).to_string())).unwrap();
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 545,
            d: json!({
                "guild_id": "3",
                "version": 73,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        let p96_notif = recv_req(&mut req_rx).await;
        assert_eq!((p96_notif.method.as_str(), p96_notif.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p96_notif.body, json!({ "message_notifications": 1 }));
        p96_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 74,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(74)
                && !lock(&backend.guild_settings_in_flight)
                    .contains_key(&(Snowflake(3), "message_notifications".to_owned()))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(req_rx.try_recv().is_err(), "bulk 429 retry must abort after remote same-hide v73 even with queued notif");
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 546,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 97. v27 P1 #4 (deferred GW (v75, false) must NOT be claimed by HTTP (v75, true)):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 547,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 548,
            d: json!({
                "guild_id": "1",
                "version": 224,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 549,
            d: json!({
                "guild_id": "3",
                "version": 74,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p97_user = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v75 mismatch",
        );
        let p97_notif = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 550,
            d: json!({
                "guild_id": "3",
                "version": 75,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        p97_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 75,
                "message_notifications": 1,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if !lock(&backend.guild_settings_in_flight)
                .contains_key(&(Snowflake(3), "message_notifications".to_owned()))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(3)));
        p97_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "unclaimed deferred GW (v75, false) must bump gw_rev and skip Guild 3");
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 551,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 98. v27 P2 #1 (confirming HTTP v78 does NOT evict rejected (v77, false) before Gateway observes v77):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 552,
            d: json!({
                "guild_id": "1",
                "version": 225,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 553,
            d: json!({
                "guild_id": "3",
                "version": 76,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v77 rejected",
        );
        let p98_notif = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 554,
            d: json!({
                "guild_id": "3",
                "hide_muted_channels": true
            }),
        });
        p98_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 77,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(77) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.set_guild_hide_muted_channels(Snowflake(3), true);
        let p98_hide = recv_req(&mut req_rx).await;
        p98_hide.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 78,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(78) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.set_default_hide_muted_channels(false, true);
        let p98_user = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 555,
            d: json!({
                "guild_id": "3",
                "version": 77,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        p98_user.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let p98_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p98_g3.method.as_str(), p98_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p98_g3.body, json!({ "hide_muted_channels": false }));
        p98_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 79,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(79) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        while events.try_recv().is_ok() {}

        // 99. v28 P1 #2 (successful full channel PATCH must NOT block concurrent same-version remote channel_overrides):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 556,
            d: json!({
                "guild_id": "3",
                "version": 79,
                "message_notifications": 1,
                "hide_muted_channels": false,
                "channel_overrides": {
                    "11": { "muted": true }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(3)), Snowflake(12), true);
        let p99_ch12 = recv_req(&mut req_rx).await;
        p99_ch12.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 80,
                "message_notifications": 1,
                "hide_muted_channels": false,
                "channel_overrides": {
                    "11": { "muted": true },
                    "12": { "muted": true }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.channel_overrides_version.get(&Some(Snowflake(3))).copied() == Some(80)
                && !lock(&backend.channel_override_writes).contains_key(&Some(Snowflake(3)))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 557,
            d: json!({
                "guild_id": "3",
                "version": 80,
                "message_notifications": 1,
                "hide_muted_channels": false,
                "channel_overrides": {
                    "11": { "muted": true },
                    "12": { "muted": true },
                    "13": { "muted": true }
                }
            }),
        });
        {
            let st = backend.state();
            assert!(st.is_channel_muted(Some(Snowflake(3)), Snowflake(13), 0));
            assert!(
                st.channel_overrides_confirmed
                    .get(&Some(Snowflake(3)))
                    .and_then(|co| co.channel_overrides.get(&Snowflake(13)))
                    .is_some_and(|c| c.muted),
                "concurrent same-version remote channel 13 mute after successful full PATCH must confirm"
            );
        }
        backend.set_channel_muted(Some(Snowflake(3)), Snowflake(14), true);
        let p99_ch14 = recv_req(&mut req_rx).await;
        assert_eq!(p99_ch14.body["channel_overrides"]["13"]["muted"], json!(true));
        assert_eq!(p99_ch14.body["channel_overrides"]["14"]["muted"], json!(true));
        p99_ch14.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 81,
                "message_notifications": 1,
                "hide_muted_channels": false,
                "channel_overrides": {
                    "11": { "muted": true },
                    "12": { "muted": true },
                    "13": { "muted": true },
                    "14": { "muted": true }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.channel_overrides_version.get(&Some(Snowflake(3))).copied() == Some(81)
                && !lock(&backend.channel_override_writes).contains_key(&Some(Snowflake(3)))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // 100. v28 P1 #3 (HTTP (v82, true) -> remote (v82, false) -> delayed own echo (v82, true) must stay false):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 558,
            d: json!({
                "guild_id": "3",
                "version": 81,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        backend.set_guild_hide_muted_channels(Snowflake(3), true);
        let p100_hide = recv_req(&mut req_rx).await;
        p100_hide.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 82,
                "message_notifications": 1,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(82) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 559,
            d: json!({
                "guild_id": "3",
                "version": 82,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(3)));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 560,
            d: json!({
                "guild_id": "3",
                "version": 82,
                "message_notifications": 1,
                "hide_muted_channels": true
            }),
        });
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        assert!(!backend.state().guild_confirmed_hides_muted_channels(Snowflake(3)));

        // 101. v28 P1 #4 (deferred GW (v84, hide=false, notif=0) must NOT be claimed by HTTP (v84, hide=false, notif=1)):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 561,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 562,
            d: json!({
                "guild_id": "1",
                "version": 226,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 563,
            d: json!({
                "guild_id": "3",
                "version": 83,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.set_default_hide_muted_channels(true, true);
        let p101_user = recv_req(&mut req_rx).await;
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v84 diff",
        );
        let p101_notif = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 564,
            d: json!({
                "guild_id": "3",
                "version": 84,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        p101_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 84,
                "message_notifications": 1,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if !lock(&backend.guild_settings_in_flight)
                .contains_key(&(Snowflake(3), "message_notifications".to_owned()))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        p101_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "unclaimed deferred GW (v84, notif=0) must bump gw_rev and skip Guild 3");
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 565,
            d: json!({ "default_hide_muted_channels": true }),
        });

        // 102. v28 P2 #1 (9 rejected HTTP (v86..=v94, false) must NOT evict unobserved v86 before delayed GW v86):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 566,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 567,
            d: json!({
                "guild_id": "1",
                "version": 227,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 568,
            d: json!({
                "guild_id": "3",
                "version": 85,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        let mut s_next = 569u64;
        for i in 0..9i64 {
            let ver = 86 + i;
            let notif = ((i + 1) % 2) as u8;
            backend.update_guild_settings_fields(
                Snowflake(3),
                GuildSettingsPatch {
                    message_notifications: Some(notif),
                    ..Default::default()
                },
                "g3 reject overflow",
            );
            let req = recv_req(&mut req_rx).await;
            backend.state().apply(&Dispatch {
                t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                s: s_next,
                d: json!({
                    "guild_id": "3",
                    "hide_muted_channels": false
                }),
            });
            s_next += 1;
            req.reply.send((
                200,
                None,
                json!({
                    "guild_id": "3",
                    "version": ver,
                    "message_notifications": notif,
                    "hide_muted_channels": false
                }).to_string(),
            )).unwrap();
            for _ in 0..40 {
                let st = backend.state();
                if st.guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(ver)
                    && !lock(&backend.guild_settings_in_flight)
                        .contains_key(&(Snowflake(3), "message_notifications".to_owned()))
                {
                    break;
                }
                drop(st);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        backend.set_default_hide_muted_channels(true, true);
        let p102_user = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: s_next,
            d: json!({
                "guild_id": "3",
                "version": 86,
                "message_notifications": 1,
                "hide_muted_channels": false
            }),
        });
        p102_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p102_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p102_g3.method.as_str(), p102_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p102_g3.body, json!({ "hide_muted_channels": true }));
        p102_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 95,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(95) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));
        while events.try_recv().is_ok() {}

        // 103. v29 P1 #1 (partial channel confirm blocks delayed matching GW v96, allows concurrent remote GW v96 with different map):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 579,
            d: json!({ "id": "18", "name": "Guild 18" }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 579,
            d: json!({
                "guild_id": "18",
                "version": 95,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(18)), Snowflake(10), true);
        let p103_ch10 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 580,
            d: json!({
                "guild_id": "18",
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        p103_ch10.reply.send((
            200,
            None,
            json!({
                "guild_id": "18",
                "version": 96,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.channel_overrides_version.get(&Some(Snowflake(18))).copied() == Some(96)
                && !lock(&backend.channel_override_writes).contains_key(&Some(Snowflake(18)))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 581,
            d: json!({
                "guild_id": "18",
                "version": 96,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        assert!(!backend.state().guild_settings[&Some(Snowflake(18))].channel_overrides.contains_key(&Snowflake(37)));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 582,
            d: json!({
                "guild_id": "18",
                "version": 96,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "22": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(Some(Snowflake(18)), Snowflake(22), 0));
        backend.set_channel_muted(Some(Snowflake(18)), Snowflake(23), true);
        let p103_ch23 = recv_req(&mut req_rx).await;
        assert_eq!(p103_ch23.body["channel_overrides"]["22"]["muted"], json!(true));
        assert_eq!(p103_ch23.body["channel_overrides"]["23"]["muted"], json!(true));
        p103_ch23.reply.send((
            200,
            None,
            json!({
                "guild_id": "18",
                "version": 97,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "22": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "23": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.channel_overrides_version.get(&Some(Snowflake(18))).copied() == Some(97)
                && !lock(&backend.channel_override_writes).contains_key(&Some(Snowflake(18)))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 582,
            d: json!({ "id": "18" }),
        });

        // 104. v29 P1 #2 (notif HTTP 200 changing hide=false -> true registers own echo so delayed GW echo does not skip bulk OFF):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 583,
            d: json!({ "default_hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 584,
            d: json!({
                "guild_id": "1",
                "version": 228,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 585,
            d: json!({
                "guild_id": "3",
                "version": 98,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(1),
                ..Default::default()
            },
            "g3 notif v99 hide changed",
        );
        let p104_notif = recv_req(&mut req_rx).await;
        p104_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 99,
                "message_notifications": 1,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(99)
                && !lock(&backend.guild_settings_in_flight)
                    .contains_key(&(Snowflake(3), "message_notifications".to_owned()))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.set_default_hide_muted_channels(false, true);
        let p104_user = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 586,
            d: json!({
                "guild_id": "3",
                "version": 99,
                "message_notifications": 1,
                "hide_muted_channels": true
            }),
        });
        p104_user.reply.send((200, None, json!({ "default_hide_muted_channels": false }).to_string())).unwrap();
        let p104_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p104_g3.method.as_str(), p104_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p104_g3.body, json!({ "hide_muted_channels": false }));
        p104_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 100,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(100) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));

        // 105. v29 P2 #2 (DM scope partial confirm + GW version advance cleans HTTP snapshot tracking):
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 587,
            d: json!({
                "guild_id": null,
                "version": 9,
                "channel_overrides": {
                    "30": { "muted": false, "message_notifications": 0, "collapsed": false },
                    "31": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.set_channel_muted(None, Snowflake(30), true);
        let p105_dm30 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 588,
            d: json!({
                "guild_id": null,
                "channel_overrides": {
                    "30": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        p105_dm30.reply.send((
            200,
            None,
            json!({
                "guild_id": null,
                "version": 10,
                "channel_overrides": {
                    "30": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "31": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.channel_overrides_version.get(&None).copied() == Some(10)
                && !lock(&backend.channel_override_writes).contains_key(&None)
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 589,
            d: json!({
                "guild_id": null,
                "version": 11,
                "channel_overrides": {
                    "30": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "32": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(None, Snowflake(32), 0));
        assert!(!backend.state().is_channel_muted(None, Snowflake(31), 0));
        assert_eq!(backend.state().guild_settings_version.get(&None).copied(), Some(11));
        while events.try_recv().is_ok() {}

        // 106. v30 P1 #1 (stale delayed GW v102 carrying old value after HTTP v104 must NOT skip Guild 3 in bulk ON):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 590,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 591,
            d: json!({
                "guild_id": "1",
                "version": 250,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 592,
            d: json!({
                "guild_id": "3",
                "version": 100,
                "message_notifications": 0,
                "hide_muted_channels": false
            }),
        });
        backend.update_guild_settings_fields(
            Snowflake(3),
            GuildSettingsPatch {
                message_notifications: Some(2),
                ..Default::default()
            },
            "p106 notif",
        );
        let p106_notif = recv_req(&mut req_rx).await;
        p106_notif.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 104,
                "message_notifications": 2,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(104) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied(), Some(104));
        backend.set_default_hide_muted_channels(true, true);
        let p106_user = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 593,
            d: json!({
                "guild_id": "3",
                "version": 102,
                "hide_muted_channels": true
            }),
        });
        p106_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p106_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p106_g3.method.as_str(), p106_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p106_g3.body["hide_muted_channels"], json!(true));
        p106_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 105,
                "message_notifications": 2,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_hides_muted_channels(Snowflake(3)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));
        while events.try_recv().is_ok() {}

        // 107. v30 P1 #2 (remote v96 differing in suppress_everyone with same channel_overrides restores ch37):
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 594,
            d: json!({ "id": "19", "name": "Guild 19" }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 595,
            d: json!({
                "guild_id": "19",
                "version": 95,
                "suppress_everyone": false,
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        backend.set_channel_muted(Some(Snowflake(19)), Snowflake(10), true);
        let p107_ch10 = recv_req(&mut req_rx).await;
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 596,
            d: json!({
                "guild_id": "19",
                "channel_overrides": {
                    "10": { "muted": false, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        p107_ch10.reply.send((
            200,
            None,
            json!({
                "guild_id": "19",
                "version": 96,
                "suppress_everyone": false,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.channel_overrides_version.get(&Some(Snowflake(19))).copied() == Some(96)
                && !lock(&backend.channel_override_writes).contains_key(&Some(Snowflake(19)))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().guild_settings[&Some(Snowflake(19))].channel_overrides.contains_key(&Snowflake(37)));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 597,
            d: json!({
                "guild_id": "19",
                "version": 96,
                "suppress_everyone": true,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }),
        });
        assert!(backend.state().guild_settings[&Some(Snowflake(19))].suppress_everyone);
        assert!(backend.state().is_channel_muted(Some(Snowflake(19)), Snowflake(37), 0));
        backend.set_channel_muted(Some(Snowflake(19)), Snowflake(24), true);
        let p107_ch24 = recv_req(&mut req_rx).await;
        assert_eq!(p107_ch24.body["channel_overrides"]["37"]["muted"], json!(true));
        assert_eq!(p107_ch24.body["channel_overrides"]["24"]["muted"], json!(true));
        p107_ch24.reply.send((
            200,
            None,
            json!({
                "guild_id": "19",
                "version": 97,
                "suppress_everyone": true,
                "channel_overrides": {
                    "10": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "37": { "muted": true, "message_notifications": 0, "collapsed": false },
                    "24": { "muted": true, "message_notifications": 0, "collapsed": false }
                }
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            let st = backend.state();
            if st.channel_overrides_version.get(&Some(Snowflake(19))).copied() == Some(97)
                && !lock(&backend.channel_override_writes).contains_key(&Some(Snowflake(19)))
            {
                break;
            }
            drop(st);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 598,
            d: json!({ "id": "19" }),
        });
        while events.try_recv().is_ok() {}

        // 108. v33 P2 (unavailable guild whose confirmed hide already matches target must NOT report partial failure):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 599,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 600,
            d: json!({
                "guild_id": "1",
                "version": 251,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 601,
            d: json!({
                "guild_id": "3",
                "version": 106,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 602,
            d: json!({ "id": "3", "unavailable": true }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p108_user = recv_req(&mut req_rx).await;
        p108_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "no guild PATCH expected when all guilds already match target");
        while let Ok(ev) = events.try_recv() {
            assert!(
                ev.action_failed_error().is_none(),
                "unavailable guild already matching target must not emit ActionFailed: {ev:?}"
            );
        }
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 603,
            d: json!({ "id": "3", "name": "Guild 3" }),
        });
        while events.try_recv().is_ok() {}

        // 109. v34 P2 (unavailable guild recovering & receiving target hide via GW before bulk finishes must NOT emit ActionFailed):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 604,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 605,
            d: json!({
                "guild_id": "1",
                "version": 252,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 606,
            d: json!({
                "guild_id": "3",
                "version": 107,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 607,
            d: json!({ "id": "1", "unavailable": true }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p109_user = recv_req(&mut req_rx).await;
        p109_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p109_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p109_g3.method.as_str(), p109_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 608,
            d: json!({ "id": "1", "name": "Guild 1" }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 609,
            d: json!({
                "guild_id": "1",
                "version": 253,
                "hide_muted_channels": true
            }),
        });
        p109_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 108,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(108) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));
        while let Ok(ev) = events.try_recv() {
            assert!(
                ev.action_failed_error().is_none(),
                "recovered guild already matching target via GW must not emit ActionFailed: {ev:?}"
            );
        }

        // 110. v35 P2 #2 & #3 (newer HTTP v110 rejection after GW v109 still reports failure; 429 retry aborted by unavailable + quick recover still reports failure):
        // Part A (v35 P2 #2):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 610,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 611,
            d: json!({
                "guild_id": "1",
                "version": 254,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 612,
            d: json!({
                "guild_id": "3",
                "version": 108,
                "hide_muted_channels": false
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p110a_user = recv_req(&mut req_rx).await;
        p110a_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p110a_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p110a_g3.method.as_str(), p110a_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 613,
            d: json!({
                "guild_id": "3",
                "version": 109,
                "hide_muted_channels": true
            }),
        });
        p110a_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 110,
                "hide_muted_channels": false
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(110) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        let mut saw_rejected = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("server rejected hide_muted_channels")
            {
                saw_rejected = true;
            }
        }
        assert!(saw_rejected, "strictly newer HTTP v110 rejection after GW v109 must still report ActionFailed");

        // Part B (v35 P2 #3):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 614,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 615,
            d: json!({
                "guild_id": "1",
                "version": 255,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 616,
            d: json!({
                "guild_id": "3",
                "version": 110,
                "hide_muted_channels": false
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p110b_user = recv_req(&mut req_rx).await;
        p110b_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p110b_g3 = recv_req(&mut req_rx).await;
        p110b_g3.reply.send((429, Some("0.04"), json!({ "retry_after": 0.04 }).to_string())).unwrap();
        backend.state().apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 617,
            d: json!({ "id": "3", "unavailable": true }),
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        backend.state().apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 618,
            d: json!({ "id": "3", "name": "Guild 3" }),
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        let mut saw_unavailable = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("community temporarily unavailable")
            {
                saw_unavailable = true;
            }
        }
        assert!(saw_unavailable, "429 retry aborted by unavailable then recovered must still report ActionFailed");

        // 111. v36 P1 (duplicate same-value USER_SETTINGS_UPDATE after own echo must NOT abort remaining bulk communities):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 619,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 620,
            d: json!({
                "guild_id": "1",
                "version": 256,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 621,
            d: json!({
                "guild_id": "3",
                "version": 111,
                "hide_muted_channels": false
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p111_user = recv_req(&mut req_rx).await;
        p111_user.reply.send((200, None, json!({ "default_hide_muted_channels": true }).to_string())).unwrap();
        let p111_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p111_g1.method.as_str(), p111_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 622,
            d: json!({ "default_hide_muted_channels": true }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 623,
            d: json!({ "default_hide_muted_channels": true }),
        });
        p111_g1.reply.send((
            200,
            None,
            json!({
                "guild_id": "1",
                "version": 257,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        let p111_g3 = recv_req(&mut req_rx).await;
        assert_eq!((p111_g3.method.as_str(), p111_g3.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/3/settings"));
        assert_eq!(p111_g3.body["hide_muted_channels"], json!(true));
        p111_g3.reply.send((
            200,
            None,
            json!({
                "guild_id": "3",
                "version": 112,
                "hide_muted_channels": true
            }).to_string(),
        )).unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(3))).copied() == Some(112) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(3)));

        // 112. v37 P1 (account PATCH fails after GW already confirmed target while bulk had pending communities):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 624,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 625,
            d: json!({
                "guild_id": "1",
                "version": 258,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 626,
            d: json!({
                "guild_id": "3",
                "version": 113,
                "hide_muted_channels": false
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p112_user = recv_req(&mut req_rx).await;
        assert_eq!((p112_user.method.as_str(), p112_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 627,
            d: json!({ "default_hide_muted_channels": true }),
        });
        p112_user.reply.send((500, None, json!({ "message": "timeout" }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(req_rx.try_recv().is_err(), "no guild PATCH expected when account PATCH fails after GW confirm");
        assert!(backend.state().default_hide_muted_confirmed());
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(3)));
        let mut saw_bulk_skipped_error = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("Could not apply hidden channels filter to existing communities")
            {
                saw_bulk_skipped_error = true;
            }
        }
        assert!(
            saw_bulk_skipped_error,
            "account PATCH failure after GW confirm must warn when existing community updates did not run"
        );

        // 113. v38 P1 & P2 #1:
        // Part A (v38 P1): GW confirms target `true` while bulk has pending communities, then HTTP 200 conflicts with `false`:
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 628,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 629,
            d: json!({
                "guild_id": "1",
                "version": 259,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 630,
            d: json!({
                "guild_id": "3",
                "version": 114,
                "hide_muted_channels": false
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p113a_user = recv_req(&mut req_rx).await;
        assert_eq!((p113a_user.method.as_str(), p113a_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 631,
            d: json!({ "default_hide_muted_channels": true }),
        });
        p113a_user
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": false }).to_string()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(req_rx.try_recv().is_err(), "conflicting HTTP 200 false after GW true must not dispatch guild PATCHes");
        assert!(backend.state().default_hide_muted_confirmed());
        let expected_ready_gen_113 = backend.state().ready_generation();
        let mut saw_conflicting_bulk_error = false;
        while let Ok(ev) = events.try_recv() {
            if let UiEvent::SessionActionFailed { user_id, ready_gen, guild_scopes, error } = ev
                && user_id == Some(Snowflake(100))
                && ready_gen == expected_ready_gen_113
                && guild_scopes.iter().any(|&(gid, _)| gid == Snowflake(1))
                && guild_scopes.iter().any(|&(gid, _)| gid == Snowflake(3))
                && error.contains("Could not apply hidden channels filter to existing communities")
            {
                saw_conflicting_bulk_error = true;
            }
        }
        assert!(
            saw_conflicting_bulk_error,
            "conflicting account PATCH response after GW confirm must emit SessionActionFailed when communities still need hide"
        );

        // Part B (v38 P2 #1): ALL existing communities already match `true` when GW confirms `true` and HTTP 500 fails -> NO error:
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 632,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 633,
            d: json!({
                "guild_id": "1",
                "version": 260,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 634,
            d: json!({
                "guild_id": "3",
                "version": 115,
                "hide_muted_channels": true
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p113b_user = recv_req(&mut req_rx).await;
        assert_eq!((p113b_user.method.as_str(), p113b_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 635,
            d: json!({ "default_hide_muted_channels": true }),
        });
        p113b_user.reply.send((500, None, json!({ "message": "timeout" }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(req_rx.try_recv().is_err(), "no guild PATCH expected when all communities already match true");
        assert!(backend.state().default_hide_muted_confirmed());
        while let Ok(ev) = events.try_recv() {
            assert!(
                ev.action_failed_error().is_none(),
                "must not emit ActionFailed when all existing communities already match target: {ev:?}"
            );
        }

        // 114. v39 P2 #1 (204->GET 400 after GW confirm OR account already at target + HTTP 500 when all communities already match target -> NO error)
        //      & v39 P2 #3 (per-guild hide PATCH returning HTTP 200 with opposite boolean emits SessionActionFailed):
        // Part A (v39 P2 #1a):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 636,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 637,
            d: json!({
                "guild_id": "1",
                "version": 261,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 638,
            d: json!({
                "guild_id": "3",
                "version": 116,
                "hide_muted_channels": true
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p114a_user = recv_req(&mut req_rx).await;
        assert_eq!((p114a_user.method.as_str(), p114a_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 639,
            d: json!({ "default_hide_muted_channels": true }),
        });
        p114a_user.reply.send((204, None, String::new())).unwrap();
        let p114a_get = recv_req(&mut req_rx).await;
        assert_eq!((p114a_get.method.as_str(), p114a_get.path.as_str()), ("GET", "/api/v1/users/@me/settings"));
        p114a_get.reply.send((400, None, json!({ "message": "bad request" }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(req_rx.try_recv().is_err(), "no guild PATCH expected when all communities already match true");
        assert!(backend.state().default_hide_muted_confirmed());
        while let Ok(ev) = events.try_recv() {
            assert!(
                ev.action_failed_error().is_none(),
                "204->GET 400 after GW confirm must not emit ActionFailed when all communities already match target: {ev:?}"
            );
        }

        // Part B (v39 P2 #1b): account AND all communities ALREADY confirmed at target `true` -> PATCH 500 -> NO error:
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p114b_user = recv_req(&mut req_rx).await;
        assert_eq!((p114b_user.method.as_str(), p114b_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        p114b_user.reply.send((500, None, json!({ "message": "timeout" }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(req_rx.try_recv().is_err(), "no guild PATCH expected on failed re-confirm when everything already matches true");
        assert!(backend.state().default_hide_muted_confirmed());
        while let Ok(ev) = events.try_recv() {
            assert!(
                ev.action_failed_error().is_none(),
                "account PATCH 500 when account and all communities already match target must not emit ActionFailed: {ev:?}"
            );
        }

        // Part C (v39 P2 #3): per-guild hide PATCH returning HTTP 200 with rejected opposite boolean emits SessionActionFailed:
        while events.try_recv().is_ok() {}
        backend.set_guild_hide_muted_channels(Snowflake(1), false);
        let p114c_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p114c_g1.method.as_str(), p114c_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        assert_eq!(p114c_g1.body, json!({ "hide_muted_channels": false }));
        p114c_g1
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 262,
                    "hide_muted_channels": true
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..40 {
            if backend.state().guild_settings_version.get(&Some(Snowflake(1))).copied() == Some(262) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(backend.state().guild_hides_muted_channels(Snowflake(1)));
        let mut saw_guild_rejected = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("server rejected hide_muted_channels")
            {
                saw_guild_rejected = true;
            }
        }
        assert!(saw_guild_rejected, "per-guild PATCH 200 returning opposite hide_muted_channels must emit SessionActionFailed");

        // Part D (v40 P2 #1): GW delivers rejected `hide_muted_channels: true` v263 BEFORE HTTP 200 -> still emits SessionActionFailed:
        while events.try_recv().is_ok() {}
        backend.set_guild_hide_muted_channels(Snowflake(1), false);
        let p114d_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p114d_g1.method.as_str(), p114d_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 640,
            d: json!({
                "guild_id": "1",
                "version": 263,
                "hide_muted_channels": true
            }),
        });
        p114d_g1
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 263,
                    "hide_muted_channels": true
                })
                .to_string(),
            ))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(backend.state().guild_hides_muted_channels(Snowflake(1)));
        let mut saw_gw_first_rejected = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("server rejected hide_muted_channels")
            {
                saw_gw_first_rejected = true;
            }
        }
        assert!(
            saw_gw_first_rejected,
            "per-guild PATCH 200 settled_on_confirmed with rejected hide_muted_channels must still emit SessionActionFailed"
        );

        // 115. v41 P2 (bulk supersedes optimistic guild hide_muted_channels and rolls back on failure/omission):
        // Part A: bulk supersedes optimistic guild hide then fails HTTP 500 -> clears optimistic & reverts to confirmed:
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 641,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 642,
            d: json!({
                "guild_id": "1",
                "version": 264,
                "hide_muted_channels": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 643,
            d: json!({
                "guild_id": "3",
                "version": 117,
                "hide_muted_channels": true
            }),
        });
        backend.state().apply_optimistic_guild_hide_muted(Snowflake(1), true, true);
        assert!(backend.state().is_guild_hide_muted_optimistic(Snowflake(1)));
        assert!(backend.state().guild_hides_muted_channels(Snowflake(1)));
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p115a_user = recv_req(&mut req_rx).await;
        assert_eq!((p115a_user.method.as_str(), p115a_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        p115a_user
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": true }).to_string()))
            .unwrap();
        let p115a_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p115a_g1.method.as_str(), p115a_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p115a_g1.reply.send((500, None, json!({ "message": "boom" }).to_string())).unwrap();
        for _ in 0..40 {
            if !backend.state().is_guild_hide_muted_optimistic(Snowflake(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().is_guild_hide_muted_optimistic(Snowflake(1)));
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        let mut saw_p115a_error = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("Could not update hidden channels filter")
            {
                saw_p115a_error = true;
            }
        }
        assert!(saw_p115a_error, "bulk 500 after superseding optimistic guild hide must emit SessionActionFailed");

        // Part B: bulk supersedes optimistic guild hide then HTTP 200 omits `hide_muted_channels` -> rolls back & alerts:
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 644,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply_optimistic_guild_hide_muted(Snowflake(1), true, true);
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p115b_user = recv_req(&mut req_rx).await;
        assert_eq!((p115b_user.method.as_str(), p115b_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        p115b_user
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": true }).to_string()))
            .unwrap();
        let p115b_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p115b_g1.method.as_str(), p115b_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p115b_g1
            .reply
            .send((200, None, json!({ "guild_id": "1", "version": 265 }).to_string()))
            .unwrap();
        for _ in 0..40 {
            if !backend.state().is_guild_hide_muted_optimistic(Snowflake(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.state().is_guild_hide_muted_optimistic(Snowflake(1)));
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        let mut saw_p115b_error = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("server response omitted hide_muted_channels")
            {
                saw_p115b_error = true;
            }
        }
        assert!(saw_p115b_error, "bulk 200 omitting hide_muted_channels after superseding optimistic guild hide must emit SessionActionFailed");

        // 116. v42 P2 #1 (sibling-only GW v268 overtaking rejected stale HTTP v267 still reports partial failure):
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 645,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 646,
            d: json!({
                "guild_id": "1",
                "version": 266,
                "hide_muted_channels": false,
                "suppress_everyone": false
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 647,
            d: json!({
                "guild_id": "3",
                "version": 118,
                "hide_muted_channels": true
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_default_hide_muted_channels(true, true);
        let p116_user = recv_req(&mut req_rx).await;
        assert_eq!((p116_user.method.as_str(), p116_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        p116_user
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": true }).to_string()))
            .unwrap();
        let p116_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p116_g1.method.as_str(), p116_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 648,
            d: json!({
                "guild_id": "1",
                "version": 268,
                "hide_muted_channels": false,
                "suppress_everyone": true
            }),
        });
        p116_g1
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 267,
                    "hide_muted_channels": false
                })
                .to_string(),
            ))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        let mut saw_p116_error = false;
        while let Ok(ev) = events.try_recv() {
            if let Some(error) = ev.action_failed_error()
                && error.contains("server rejected hide_muted_channels")
            {
                saw_p116_error = true;
            }
        }
        assert!(
            saw_p116_error,
            "stale rejected guild PATCH response after sibling-only GW advance must still emit SessionActionFailed"
        );

        // Part B (v43 P2 #1): direct per-guild toggle stale v270 response after sibling-only GW v271 still emits SessionActionFailed:
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 649,
            d: json!({
                "guild_id": "1",
                "version": 269,
                "hide_muted_channels": false,
                "suppress_everyone": false
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_guild_hide_muted_channels(Snowflake(1), true);
        let p116b_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p116b_g1.method.as_str(), p116b_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 650,
            d: json!({
                "guild_id": "1",
                "version": 271,
                "hide_muted_channels": false,
                "suppress_everyone": true
            }),
        });
        p116b_g1
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 270,
                    "hide_muted_channels": false
                })
                .to_string(),
            ))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!backend.state().guild_hides_muted_channels(Snowflake(1)));
        let mut saw_p116b_error = false;
        while let Ok(ev) = events.try_recv() {
            if let UiEvent::SessionActionFailed { guild_scopes, error, .. } = ev
                && guild_scopes.iter().any(|&(gid, _)| gid == Snowflake(1))
                && error.contains("server rejected hide_muted_channels")
            {
                saw_p116b_error = true;
            }
        }
        assert!(
            saw_p116b_error,
            "direct per-guild stale rejected response after sibling-only GW advance must still emit guild-scoped SessionActionFailed"
        );

        // 117. v45 (v44 P1): omitted channel_overrides (204 No Content) confirms sent edits so a
        // subsequent mute on another channel preserves prior mutes and concurrent GW sibling mutes.
        // Part A: mute ch 41 -> 204 No Content (no GW event) -> mute ch 42 includes BOTH 41 and 42:
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(41), true);
        let p117a_ch41 = recv_req(&mut req_rx).await;
        assert_eq!(
            (p117a_ch41.method.as_str(), p117a_ch41.path.as_str()),
            ("PATCH", "/api/v1/users/@me/guilds/1/settings")
        );
        assert_eq!(p117a_ch41.body["channel_overrides"]["41"]["muted"], json!(true));
        p117a_ch41.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(41), 0));
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(42), true);
        let p117a_ch42 = recv_req(&mut req_rx).await;
        assert_eq!(
            (p117a_ch42.method.as_str(), p117a_ch42.path.as_str()),
            ("PATCH", "/api/v1/users/@me/guilds/1/settings")
        );
        assert_eq!(p117a_ch42.body["channel_overrides"]["41"]["muted"], json!(true));
        assert_eq!(p117a_ch42.body["channel_overrides"]["42"]["muted"], json!(true));
        p117a_ch42
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "channel_overrides": p117a_ch42.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // Part B: concurrent sibling GW mute on ch 43 arrives while ch 44 PATCH returns 204 -> next mute ch 45 preserves 43, 44, and 45:
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(44), true);
        let p117b_ch44 = recv_req(&mut req_rx).await;
        assert_eq!(
            (p117b_ch44.method.as_str(), p117b_ch44.path.as_str()),
            ("PATCH", "/api/v1/users/@me/guilds/1/settings")
        );
        assert_eq!(p117b_ch44.body["channel_overrides"]["44"]["muted"], json!(true));
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 651,
            d: json!({
                "guild_id": "1",
                "channel_overrides": {
                    "41": { "muted": true },
                    "42": { "muted": true },
                    "43": { "muted": true }
                }
            }),
        });
        p117b_ch44.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(45), true);
        let p117b_ch45 = recv_req(&mut req_rx).await;
        assert_eq!(
            (p117b_ch45.method.as_str(), p117b_ch45.path.as_str()),
            ("PATCH", "/api/v1/users/@me/guilds/1/settings")
        );
        assert_eq!(p117b_ch45.body["channel_overrides"]["43"]["muted"], json!(true));
        assert_eq!(p117b_ch45.body["channel_overrides"]["44"]["muted"], json!(true));
        assert_eq!(p117b_ch45.body["channel_overrides"]["45"]["muted"], json!(true));
        p117b_ch45
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "channel_overrides": p117b_ch45.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // Part C (v46 / v45 P1): sequential 204 mutes on ch 46 then ch 47, followed by delayed GW
        // echo carrying only ch 46 must NOT erase 204-confirmed ch 47, and subsequent ch 48 mute sends {46, 47, 48};
        // then an authoritative GW removal after catch-up still removes 47 and 48.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 652,
            d: json!({
                "guild_id": "1",
                "version": 272,
                "channel_overrides": {}
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(46), true);
        let p117c_ch46 = recv_req(&mut req_rx).await;
        assert_eq!(p117c_ch46.body["channel_overrides"]["46"]["muted"], json!(true));
        p117c_ch46.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(47), true);
        let p117c_ch47 = recv_req(&mut req_rx).await;
        assert_eq!(p117c_ch47.body["channel_overrides"]["46"]["muted"], json!(true));
        assert_eq!(p117c_ch47.body["channel_overrides"]["47"]["muted"], json!(true));
        p117c_ch47.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 653,
            d: json!({
                "guild_id": "1",
                "version": 273,
                "channel_overrides": {
                    "46": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(46), 0));
        assert!(
            backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(47), 0),
            "delayed GW echo for ch 46 must not erase subsequent 204-confirmed mute on ch 47"
        );

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(48), true);
        let p117c_ch48 = recv_req(&mut req_rx).await;
        assert_eq!(p117c_ch48.body["channel_overrides"]["46"]["muted"], json!(true));
        assert_eq!(p117c_ch48.body["channel_overrides"]["47"]["muted"], json!(true));
        assert_eq!(p117c_ch48.body["channel_overrides"]["48"]["muted"], json!(true));
        p117c_ch48
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 275,
                    "channel_overrides": p117c_ch48.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 654,
            d: json!({
                "guild_id": "1",
                "version": 276,
                "channel_overrides": {
                    "46": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(46), 0));
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(47), 0));
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(48), 0));

        // Part D (v47 / v46 P1 #1): 204 ch 51 + 204 ch 52 -> GW v278 {51} -> sibling-only GW v279 {51, suppress_everyone: true}
        // must advance guild_settings_gateway_raw on suppressed v278 so v279 sees unchanged channel_overrides and keeps ch 52.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 655,
            d: json!({
                "guild_id": "1",
                "version": 277,
                "suppress_everyone": false,
                "channel_overrides": {}
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(51), true);
        let p117d_ch51 = recv_req(&mut req_rx).await;
        assert_eq!(p117d_ch51.body["channel_overrides"]["51"]["muted"], json!(true));
        p117d_ch51.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(52), true);
        let p117d_ch52 = recv_req(&mut req_rx).await;
        assert_eq!(p117d_ch52.body["channel_overrides"]["51"]["muted"], json!(true));
        assert_eq!(p117d_ch52.body["channel_overrides"]["52"]["muted"], json!(true));
        p117d_ch52.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 656,
            d: json!({
                "guild_id": "1",
                "version": 278,
                "suppress_everyone": false,
                "channel_overrides": {
                    "51": { "muted": true }
                }
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 657,
            d: json!({
                "guild_id": "1",
                "version": 279,
                "suppress_everyone": true,
                "channel_overrides": {
                    "51": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(51), 0));
        assert!(
            backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(52), 0),
            "sibling-only GW v279 after suppressed v278 echo must preserve 204-confirmed ch 52"
        );
        assert_eq!(
            backend
                .state()
                .guild_settings
                .get(&Some(Snowflake(1)))
                .and_then(|s| s.raw.get("suppress_everyone").and_then(Value::as_bool)),
            Some(true)
        );

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(53), true);
        let p117d_ch53 = recv_req(&mut req_rx).await;
        assert_eq!(p117d_ch53.body["channel_overrides"]["51"]["muted"], json!(true));
        assert_eq!(p117d_ch53.body["channel_overrides"]["52"]["muted"], json!(true));
        assert_eq!(p117d_ch53.body["channel_overrides"]["53"]["muted"], json!(true));
        p117d_ch53
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 281,
                    "channel_overrides": p117d_ch53.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // Part E (v47 / v46 P1 #2): {54} 204, {54,55} 204, {54,55,56} HTTP v284, then bulk PATCH
        // returns v286 {54} after remote device deleted 55 & 56 -> v286 MUST delete 55 & 56!
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 658,
            d: json!({
                "guild_id": "1",
                "version": 282,
                "hide_muted_channels": false,
                "channel_overrides": {}
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 659,
            d: json!({ "default_hide_muted_channels": false }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 660,
            d: json!({
                "guild_id": "3",
                "version": 120,
                "hide_muted_channels": true
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(54), true);
        let p117e_ch54 = recv_req(&mut req_rx).await;
        p117e_ch54.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(55), true);
        let p117e_ch55 = recv_req(&mut req_rx).await;
        p117e_ch55.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(56), true);
        let p117e_ch56 = recv_req(&mut req_rx).await;
        assert_eq!(p117e_ch56.body["channel_overrides"]["54"]["muted"], json!(true));
        assert_eq!(p117e_ch56.body["channel_overrides"]["55"]["muted"], json!(true));
        assert_eq!(p117e_ch56.body["channel_overrides"]["56"]["muted"], json!(true));
        p117e_ch56
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 284,
                    "channel_overrides": p117e_ch56.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_default_hide_muted_channels(true, true);
        let p117e_user = recv_req(&mut req_rx).await;
        assert_eq!((p117e_user.method.as_str(), p117e_user.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        p117e_user
            .reply
            .send((200, None, json!({ "default_hide_muted_channels": true }).to_string()))
            .unwrap();
        let p117e_g1 = recv_req(&mut req_rx).await;
        assert_eq!((p117e_g1.method.as_str(), p117e_g1.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/1/settings"));
        p117e_g1
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 286,
                    "hide_muted_channels": true,
                    "channel_overrides": {
                        "54": { "muted": true }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if backend.state().guild_settings_version.get(&Some(Snowflake(1))).copied() == Some(286) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(backend.state().guild_settings_version.get(&Some(Snowflake(1))).copied(), Some(286));
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(54), 0));
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(55), 0));
        assert!(!backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(56), 0));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(57), true);
        let p117e_ch57 = recv_req(&mut req_rx).await;
        assert_eq!(p117e_ch57.body["channel_overrides"]["54"]["muted"], json!(true));
        assert!(p117e_ch57.body["channel_overrides"].get("55").is_none());
        assert!(p117e_ch57.body["channel_overrides"].get("56").is_none());
        assert_eq!(p117e_ch57.body["channel_overrides"]["57"]["muted"], json!(true));
        p117e_ch57
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 287,
                    "channel_overrides": p117e_ch57.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // Part F (v47 / v46 P1 #3): ch 58 204, ch 59 versionless HTTP 200 {58,59}, then delayed GW {58}
        // must NOT erase 59, and ch 60 mute sends {58, 59, 60}.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 661,
            d: json!({
                "guild_id": "1",
                "version": 288,
                "channel_overrides": {}
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(58), true);
        let p117f_ch58 = recv_req(&mut req_rx).await;
        p117f_ch58.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(59), true);
        let p117f_ch59 = recv_req(&mut req_rx).await;
        assert_eq!(p117f_ch59.body["channel_overrides"]["58"]["muted"], json!(true));
        assert_eq!(p117f_ch59.body["channel_overrides"]["59"]["muted"], json!(true));
        p117f_ch59
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "channel_overrides": {
                        "58": { "muted": true },
                        "59": { "muted": true }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 662,
            d: json!({
                "guild_id": "1",
                "version": 289,
                "channel_overrides": {
                    "58": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(58), 0));
        assert!(
            backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(59), 0),
            "delayed GW ch 58 must not erase versionless 200-confirmed mute on ch 59"
        );

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(60), true);
        let p117f_ch60 = recv_req(&mut req_rx).await;
        assert_eq!(p117f_ch60.body["channel_overrides"]["58"]["muted"], json!(true));
        assert_eq!(p117f_ch60.body["channel_overrides"]["59"]["muted"], json!(true));
        assert_eq!(p117f_ch60.body["channel_overrides"]["60"]["muted"], json!(true));
        p117f_ch60
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 291,
                    "channel_overrides": p117f_ch60.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // Part G (v48 / v47 P1 #1): 204 {61} -> 200 v294 {61,62} -> 204 {61,62,63} -> delayed GW v294 {61,62}
        // -> sibling GW v295 {61,62, suppress_everyone: true} must NOT drop ch 63 from queue/confirmed.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 663,
            d: json!({
                "guild_id": "1",
                "version": 292,
                "suppress_everyone": false,
                "channel_overrides": {}
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(61), true);
        let p117g_ch61 = recv_req(&mut req_rx).await;
        p117g_ch61.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(62), true);
        let p117g_ch62 = recv_req(&mut req_rx).await;
        p117g_ch62
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 294,
                    "channel_overrides": {
                        "61": { "muted": true },
                        "62": { "muted": true }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(63), true);
        let p117g_ch63 = recv_req(&mut req_rx).await;
        p117g_ch63.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 664,
            d: json!({
                "guild_id": "1",
                "version": 294,
                "suppress_everyone": false,
                "channel_overrides": {
                    "61": { "muted": true },
                    "62": { "muted": true }
                }
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 665,
            d: json!({
                "guild_id": "1",
                "version": 295,
                "suppress_everyone": true,
                "channel_overrides": {
                    "61": { "muted": true },
                    "62": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(61), 0));
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(62), 0));
        assert!(
            backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(63), 0),
            "delayed v294 HTTP echo followed by sibling v295 GW update must preserve 204-confirmed ch 63"
        );

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(64), true);
        let p117g_ch64 = recv_req(&mut req_rx).await;
        assert_eq!(p117g_ch64.body["channel_overrides"]["61"]["muted"], json!(true));
        assert_eq!(p117g_ch64.body["channel_overrides"]["62"]["muted"], json!(true));
        assert_eq!(p117g_ch64.body["channel_overrides"]["63"]["muted"], json!(true));
        assert_eq!(p117g_ch64.body["channel_overrides"]["64"]["muted"], json!(true));
        p117g_ch64
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 297,
                    "channel_overrides": p117g_ch64.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // Part H (v48 / v47 P1 #2): DM (@me, guild_id: None) 204 {65} + 204 {66} -> delayed GW v21 {65}
        // -> sibling DM GW v22 {65, mobile_push: false} must preserve 204-confirmed ch 66.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 666,
            d: json!({
                "guild_id": null,
                "version": 20,
                "mobile_push": true,
                "channel_overrides": {}
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(None, Snowflake(65), true);
        let p117h_ch65 = recv_req(&mut req_rx).await;
        assert_eq!((p117h_ch65.method.as_str(), p117h_ch65.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/@me/settings"));
        p117h_ch65.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(None) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(None));

        backend.set_channel_muted(None, Snowflake(66), true);
        let p117h_ch66 = recv_req(&mut req_rx).await;
        assert_eq!((p117h_ch66.method.as_str(), p117h_ch66.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/@me/settings"));
        p117h_ch66.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(None) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(None));

        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 667,
            d: json!({
                "guild_id": null,
                "version": 21,
                "mobile_push": true,
                "channel_overrides": {
                    "65": { "muted": true }
                }
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 668,
            d: json!({
                "guild_id": null,
                "version": 22,
                "mobile_push": false,
                "channel_overrides": {
                    "65": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(None, Snowflake(65), 0));
        assert!(
            backend.state().is_channel_muted(None, Snowflake(66), 0),
            "DM sibling GW update after suppressed delayed 204 echo must preserve ch 66"
        );
        assert_eq!(
            backend
                .state()
                .guild_settings
                .get(&None)
                .and_then(|s| s.raw.get("mobile_push").and_then(Value::as_bool)),
            Some(false)
        );

        backend.set_channel_muted(None, Snowflake(67), true);
        let p117h_ch67 = recv_req(&mut req_rx).await;
        assert_eq!((p117h_ch67.method.as_str(), p117h_ch67.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/@me/settings"));
        assert_eq!(p117h_ch67.body["channel_overrides"]["65"]["muted"], json!(true));
        assert_eq!(p117h_ch67.body["channel_overrides"]["66"]["muted"], json!(true));
        assert_eq!(p117h_ch67.body["channel_overrides"]["67"]["muted"], json!(true));
        p117h_ch67
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": null,
                    "version": 24,
                    "channel_overrides": p117h_ch67.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(None) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(None));

        // Part I (v48 / v47 P1 #3): guild no-op GW update repeating unchanged suppress_everyone: false
        // and {68} after suppressed v299 {68} must still preserve 204-confirmed ch 69.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 669,
            d: json!({
                "guild_id": "1",
                "version": 298,
                "suppress_everyone": false,
                "channel_overrides": {}
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(68), true);
        let p117i_ch68 = recv_req(&mut req_rx).await;
        p117i_ch68.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(69), true);
        let p117i_ch69 = recv_req(&mut req_rx).await;
        p117i_ch69.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 670,
            d: json!({
                "guild_id": "1",
                "version": 299,
                "suppress_everyone": false,
                "channel_overrides": {
                    "68": { "muted": true }
                }
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 671,
            d: json!({
                "guild_id": "1",
                "version": 300,
                "suppress_everyone": false,
                "channel_overrides": {
                    "68": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(68), 0));
        assert!(
            backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(69), 0),
            "no-op GW v300 repeating unchanged sibling field and ch 68 must preserve 204-confirmed ch 69"
        );

        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(70), true);
        let p117i_ch70 = recv_req(&mut req_rx).await;
        assert_eq!(p117i_ch70.body["channel_overrides"]["68"]["muted"], json!(true));
        assert_eq!(p117i_ch70.body["channel_overrides"]["69"]["muted"], json!(true));
        assert_eq!(p117i_ch70.body["channel_overrides"]["70"]["muted"], json!(true));
        p117i_ch70
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 302,
                    "channel_overrides": p117i_ch70.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // Part J (v49 / v48 P1 #1): DM global muted: true synced via HTTP 200 v26 when GW v25 & v26
        // arrive late, and DM same-version collision preserves muted: true while updating mobile_push: false.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 672,
            d: json!({
                "guild_id": null,
                "version": 24,
                "muted": false,
                "mobile_push": true,
                "channel_overrides": {}
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(None, Snowflake(71), true);
        let p117j_ch71 = recv_req(&mut req_rx).await;
        assert_eq!((p117j_ch71.method.as_str(), p117j_ch71.path.as_str()), ("PATCH", "/api/v1/users/@me/guilds/@me/settings"));
        p117j_ch71
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": null,
                    "version": 26,
                    "muted": true,
                    "mobile_push": true,
                    "channel_overrides": {
                        "71": { "muted": true }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(None) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(None));
        assert!(
            backend.state().is_guild_muted(None, 0),
            "DM global muted: true from HTTP 200 v26 must sync immediately"
        );
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 673,
            d: json!({
                "guild_id": null,
                "version": 26,
                "muted": true,
                "mobile_push": false,
                "channel_overrides": {
                    "71": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_guild_muted(None, 0));
        assert_eq!(
            backend
                .state()
                .guild_settings
                .get(&None)
                .and_then(|s| s.raw.get("mobile_push").and_then(Value::as_bool)),
            Some(false)
        );

        // Part K (v49 / v48 P1 #2): out-of-order GW v305 {72} followed by delayed v304 {72, 73}
        // reconciles and applies remote deletion of ch 73 cleanly.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 674,
            d: json!({
                "guild_id": "1",
                "version": 303,
                "channel_overrides": {
                    "72": { "muted": true }
                }
            }),
        });
        while events.try_recv().is_ok() {}
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(73), true);
        let p117k_ch73 = recv_req(&mut req_rx).await;
        assert_eq!(p117k_ch73.body["channel_overrides"]["72"]["muted"], json!(true));
        assert_eq!(p117k_ch73.body["channel_overrides"]["73"]["muted"], json!(true));
        p117k_ch73.reply.send((204, None, String::new())).unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 675,
            d: json!({
                "guild_id": "1",
                "version": 305,
                "channel_overrides": {
                    "72": { "muted": true }
                }
            }),
        });
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 676,
            d: json!({
                "guild_id": "1",
                "version": 304,
                "channel_overrides": {
                    "72": { "muted": true },
                    "73": { "muted": true }
                }
            }),
        });
        assert!(backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(72), 0));
        assert!(
            !backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(73), 0),
            "delayed v304 proving 204 predated deferred v305 must apply remote deletion of ch 73"
        );
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(74), true);
        let p117k_ch74 = recv_req(&mut req_rx).await;
        assert_eq!(p117k_ch74.body["channel_overrides"]["72"]["muted"], json!(true));
        assert!(p117k_ch74.body["channel_overrides"].get("73").is_none());
        assert_eq!(p117k_ch74.body["channel_overrides"]["74"]["muted"], json!(true));
        p117k_ch74
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 306,
                    "channel_overrides": p117k_ch74.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // Part L (v49 / v48 P1 #3): 18 sequential 204 channel mutes before 1st GW echo arrives must
        // not evict earliest echo or wipe queue.
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 677,
            d: json!({
                "guild_id": "1",
                "version": 307,
                "channel_overrides": {}
            }),
        });
        while events.try_recv().is_ok() {}
        for ch_id in 80..98u64 {
            backend.set_channel_muted(Some(Snowflake(1)), Snowflake(ch_id), true);
            let req = recv_req(&mut req_rx).await;
            req.reply.send((204, None, String::new())).unwrap();
            for _ in 0..50 {
                while events.try_recv().is_ok() {}
                if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));
        }
        backend.state().apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 678,
            d: json!({
                "guild_id": "1",
                "version": 308,
                "channel_overrides": {
                    "80": { "muted": true }
                }
            }),
        });
        for ch_id in 80..98u64 {
            assert!(
                backend.state().is_channel_muted(Some(Snowflake(1)), Snowflake(ch_id), 0),
                "all 18 204-confirmed channels must stay muted after 1st delayed GW echo"
            );
        }
        backend.set_channel_muted(Some(Snowflake(1)), Snowflake(98), true);
        let p117l_ch98 = recv_req(&mut req_rx).await;
        assert_eq!(p117l_ch98.body["channel_overrides"]["80"]["muted"], json!(true));
        assert_eq!(p117l_ch98.body["channel_overrides"]["97"]["muted"], json!(true));
        assert_eq!(p117l_ch98.body["channel_overrides"]["98"]["muted"], json!(true));
        p117l_ch98
            .reply
            .send((
                200,
                None,
                json!({
                    "guild_id": "1",
                    "version": 330,
                    "channel_overrides": p117l_ch98.body["channel_overrides"]
                })
                .to_string(),
            ))
            .unwrap();
        for _ in 0..50 {
            while events.try_recv().is_ok() {}
            if !backend.channel_override_write_pending(Some(Snowflake(1))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.channel_override_write_pending(Some(Snowflake(1))));

        // 9. P1 #3 (`token_generation` swap + `RestClient::close()` across `429` retry):
        // Part A: token swap while request waits before send / during 429 prevents sending with new token.
        backend.set_default_hide_muted_channels(true, false);
        let req_429 = recv_req(&mut req_rx).await;
        rest.set_token(Some(SecretToken::new("tok-b"))).await;
        req_429.reply.send((429, Some("0.05"), json!({ "retry_after": 0.05 }).to_string())).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(req_rx.try_recv().is_err(), "429 retry must abort cleanly after token swap");

        // Part B: `backend.close()` during 429 wait stops retry cleanly (no wire retry after close!).
        backend.set_default_hide_muted_channels(true, true);
        let close_429 = recv_req(&mut req_rx).await;
        close_429.reply.send((429, Some("0.15"), json!({ "retry_after": 0.15 }).to_string())).unwrap();
        backend.close();
        tokio::time::sleep(Duration::from_millis(220)).await;
        assert!(req_rx.try_recv().is_err(), "RestClient::close() must abort 429 retries and bulk guild PATCHes");

        // 13. v3 P1 #1 (`logout()` + immediate `close()` still dispatches POST /auth/logout):
        backend.logout();
        backend.close();
        let logout_req = recv_req(&mut req_rx).await;
        assert_eq!((logout_req.method.as_str(), logout_req.path.as_str()), ("POST", "/api/v1/auth/logout"));
        logout_req.reply.send((204, None, String::new())).unwrap();

        accept_loop.abort();
    }

    #[test]
    fn bulk_hide_watch_guard_ignores_stale_ready_generation() {
        let state = Arc::new(std::sync::Mutex::new(ClientState::new()));
        let ready = |session_id: &str| Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": session_id,
                "user": { "id": "100", "username": "me" },
                "user_guild_settings": [{
                    "guild_id": "1",
                    "version": 10,
                    "hide_muted_channels": false
                }]
            }),
        };
        lock(&state).apply(&ready("sess-1"));
        let g1 = BulkHideWatchGuard::acquire_locked(&mut lock(&state), state.clone());
        lock(&state).apply(&ready("sess-2"));
        let g2 = BulkHideWatchGuard::acquire_locked(&mut lock(&state), state.clone());
        drop(g1);

        let skip = BTreeSet::new();
        let in_flight = BTreeSet::new();
        for ver in 11..=12 {
            let updated = json!({
                "guild_id": "1",
                "version": ver,
                "message_notifications": ver % 3,
                "hide_muted_channels": false
            });
            lock(&state).sync_sibling_guild_settings_from_http(
                Some(Snowflake(1)),
                &updated,
                ver,
                false,
                false,
                true,
                true,
                &skip,
                &in_flight,
                false,
            );
        }
        lock(&state).apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({
                "guild_id": "1",
                "version": 11,
                "hide_muted_channels": false
            }),
        });
        assert_eq!(
            lock(&state).guild_hide_muted_gw_rev.get(&Snowflake(1)).copied().unwrap_or(0),
            0,
            "dropping a stale READY session BulkHideWatchGuard must not decrement the new session watch"
        );
        drop(g2);
    }

    #[test]
    fn aborted_unavailable_bulk_retry_still_records_failure_after_immediate_recovery() {
        let mut state = ClientState::new();
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-1",
                "user": { "id": "100", "username": "me" },
                "guilds": [{ "id": "3", "name": "Guild 3" }],
                "user_guild_settings": [{
                    "guild_id": "3",
                    "version": 10,
                    "hide_muted_channels": false
                }]
            }),
        });
        let expected_guild_gen = state.guild_membership_gen.get(&Snowflake(3)).copied().unwrap_or(0);
        let base_gw_rev = state.guild_hide_muted_gw_rev.get(&Snowflake(3)).copied().unwrap_or(0);
        let base_vless_rev = state.guild_hide_muted_versionless_gw_rev.get(&Snowflake(3)).copied().unwrap_or(0);
        let base_ver = state.guild_settings_version.get(&Some(Snowflake(3))).copied();

        state.apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 2,
            d: json!({ "id": "3", "unavailable": true }),
        });
        state.apply(&Dispatch {
            t: "GUILD_CREATE".to_owned(),
            s: 3,
            d: json!({ "id": "3", "name": "Guild 3" }),
        });
        assert!(state.guilds.contains_key(&Snowflake(3)));
        assert!(!state.unavailable_guilds.contains(&Snowflake(3)));
        assert!(should_record_aborted_bulk_guild_failure(
            &state,
            Snowflake(3),
            true,
            expected_guild_gen,
            true,
            base_gw_rev,
            base_vless_rev,
            base_ver,
        ));
        assert!(!should_record_aborted_bulk_guild_failure(
            &state,
            Snowflake(3),
            true,
            expected_guild_gen,
            false,
            base_gw_rev,
            base_vless_rev,
            base_ver,
        ));

        state.apply(&Dispatch {
            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
            s: 4,
            d: json!({
                "guild_id": "3",
                "version": 11,
                "hide_muted_channels": true
            }),
        });
        assert!(!should_record_aborted_bulk_guild_failure(
            &state,
            Snowflake(3),
            true,
            expected_guild_gen,
            true,
            base_gw_rev,
            base_vless_rev,
            base_ver,
        ));

        state.apply(&Dispatch {
            t: "GUILD_DELETE".to_owned(),
            s: 5,
            d: json!({ "id": "3" }),
        });
        assert!(!should_record_aborted_bulk_guild_failure(
            &state,
            Snowflake(3),
            true,
            expected_guild_gen,
            true,
            base_gw_rev,
            base_vless_rev,
            base_ver,
        ));
    }

    #[tokio::test]
    async fn favorite_gifs_bundle_writes_serialize_and_rebase_on_confirmed_snapshot() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use fluxer_client_core::rest::{
            ClientIdentity, Endpoints, FavoriteGifEntry, RestClient, RestConfig, SecretToken, TransportPolicy,
        };
        use sha2::{Digest as _, Sha256};
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::sync::{mpsc, oneshot};
        use tokio::time::timeout;

        struct MockReq {
            method: String,
            path: String,
            body: Value,
            reply: oneshot::Sender<(u16, String)>,
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (req_tx, mut req_rx) = mpsc::unbounded_channel::<MockReq>();
        let accept_loop = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let req_tx = req_tx.clone();
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        headers.push_str(&line);
                    }
                    let first_line = headers.lines().next().unwrap_or_default().to_owned();
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_owned();
                    let path = parts.next().unwrap_or_default().to_owned();
                    let len: usize = headers
                        .lines()
                        .find_map(|l| {
                            l.split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                .and_then(|(_, v)| v.trim().parse().ok())
                        })
                        .unwrap_or(0);
                    let mut raw_body = vec![0u8; len];
                    if len > 0 {
                        stream.read_exact(&mut raw_body).await.unwrap();
                    }
                    let body: Value = serde_json::from_slice(&raw_body).unwrap_or(Value::Null);
                    let (reply_tx, reply_rx) = oneshot::channel();
                    if req_tx.send(MockReq { method, path, body, reply: reply_tx }).is_ok()
                        && let Ok((status, body)) = reply_rx.await
                    {
                        let res = format!(
                            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.get_mut().write_all(res.as_bytes()).await;
                        let _ = stream.get_mut().flush().await;
                    }
                });
            }
        });
        let endpoints = Endpoints {
            api_code_version: 1,
            api: format!("http://{addr}/api"),
            gateway: format!("ws://{addr}/gateway"),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: format!("http://{addr}/.well-known/fluxer"),
            document: json!({}),
        };
        let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
        config.policy = TransportPolicy { allow_insecure_loopback: true };
        let rest = Arc::new(RestClient::new(config).unwrap());
        rest.set_token(Some(SecretToken::new("tok-a"))).await;
        let (backend, _events) = Backend::new(tokio::runtime::Handle::current(), rest.clone(), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-fav-gifs",
                "user": { "id": "100", "username": "alice" },
                "guilds": []
            }),
        });
        let recv_req = async |rx: &mut mpsc::UnboundedReceiver<MockReq>| -> MockReq {
            timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap()
        };
        let entry1 = FavoriteGifEntry {
            url: "https://example.test/one.gif".to_owned(),
            proxy_url: "https://cdn.example.test/one.gif".to_owned(),
            width: 200,
            height: 100,
            ..Default::default()
        };
        let entry2 = FavoriteGifEntry {
            url: "https://example.test/two.gif".to_owned(),
            proxy_url: "https://cdn.example.test/two.gif".to_owned(),
            width: 300,
            height: 150,
            ..Default::default()
        };
        // Queue both stars before the first response arrives: the second write must wait and rebase.
        backend.add_favorite_gif(entry1.clone());
        backend.add_favorite_gif(entry2.clone());

        let req1 = recv_req(&mut req_rx).await;
        assert_eq!((req1.method.as_str(), req1.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        let snapshot1 = req1.body["synced_preferences"].as_str().expect("snapshot 1").to_owned();
        assert_eq!(
            req1.body["synced_preferences_base_hash"].as_str(),
            Some(format!("{:x}", Sha256::digest(b"")).as_str())
        );
        let decoded1: Value = serde_json::json!({ "synced_preferences": &snapshot1 });
        let parsed1 = fluxer_client_core::rest::UserSettingsPatch::favorite_gifs(&decoded1);
        assert_eq!(parsed1.entries, vec![entry1.clone()]);
        assert!(
            timeout(Duration::from_millis(200), req_rx.recv()).await.is_err(),
            "second favorite GIF write must wait for the first response"
        );
        req1.reply
            .send((200, json!({ "synced_preferences": &snapshot1 }).to_string()))
            .unwrap();

        let req2 = recv_req(&mut req_rx).await;
        assert_eq!((req2.method.as_str(), req2.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        let snapshot2 = req2.body["synced_preferences"].as_str().expect("snapshot 2").to_owned();
        let bytes1 = STANDARD.decode(&snapshot1).unwrap();
        assert_eq!(
            req2.body["synced_preferences_base_hash"].as_str(),
            Some(format!("{:x}", Sha256::digest(&bytes1)).as_str()),
            "second write must use the first server-confirmed snapshot as its CAS base"
        );
        let decoded2: Value = serde_json::json!({ "synced_preferences": &snapshot2 });
        let parsed2 = fluxer_client_core::rest::UserSettingsPatch::favorite_gifs(&decoded2);
        assert_eq!(parsed2.entries, vec![entry1, entry2]);
        req2.reply
            .send((200, json!({ "synced_preferences": &snapshot2 }).to_string()))
            .unwrap();
        for _ in 0..100 {
            if fluxer_client_core::rest::UserSettingsPatch::favorite_gifs(&backend.state().user_settings.raw)
                .entries
                .len()
                == 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            fluxer_client_core::rest::UserSettingsPatch::favorite_gifs(&backend.state().user_settings.raw)
                .entries
                .len(),
            2
        );

        // Setting toggle is serialized through the same bundle lock and keeps both entries.
        backend.set_favorite_gifs_save_as_saved_media(true);
        let req3 = recv_req(&mut req_rx).await;
        let snapshot3 = req3.body["synced_preferences"].as_str().expect("snapshot 3").to_owned();
        let bytes2 = STANDARD.decode(&snapshot2).unwrap();
        assert_eq!(
            req3.body["synced_preferences_base_hash"].as_str(),
            Some(format!("{:x}", Sha256::digest(&bytes2)).as_str())
        );
        let parsed3 = fluxer_client_core::rest::UserSettingsPatch::favorite_gifs(
            &json!({ "synced_preferences": &snapshot3 }),
        );
        assert!(parsed3.save_as_saved_media);
        assert_eq!(parsed3.entries.len(), 2);
        req3.reply
            .send((200, json!({ "synced_preferences": &snapshot3 }).to_string()))
            .unwrap();
        for _ in 0..100 {
            if fluxer_client_core::rest::UserSettingsPatch::favorite_gifs_save_as_saved_media(
                &backend.state().user_settings.raw,
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(fluxer_client_core::rest::UserSettingsPatch::favorite_gifs_save_as_saved_media(
            &backend.state().user_settings.raw
        ));
        accept_loop.abort();
    }

    #[tokio::test]
    async fn synced_preferences_fifo_order_and_in_flight_counter() {
        use fluxer_client_core::rest::{
            ClientIdentity, Endpoints, RestClient, RestConfig, SecretToken, TransportPolicy,
        };
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::sync::{mpsc, oneshot};
        use tokio::time::timeout;

        struct MockReq {
            method: String,
            path: String,
            body: Value,
            reply: oneshot::Sender<(u16, String)>,
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (req_tx, mut req_rx) = mpsc::unbounded_channel::<MockReq>();
        let accept_loop = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else { break };
                let req_tx = req_tx.clone();
                tokio::spawn(async move {
                    let mut stream = BufReader::new(socket);
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        headers.push_str(&line);
                    }
                    let first = headers.lines().next().unwrap_or_default();
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_owned();
                    let path = parts.next().unwrap_or_default().to_owned();
                    let len: usize = headers
                        .lines()
                        .find_map(|l| {
                            l.split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                .and_then(|(_, v)| v.trim().parse().ok())
                        })
                        .unwrap_or(0);
                    let mut raw_body = vec![0u8; len];
                    if len > 0 {
                        stream.read_exact(&mut raw_body).await.unwrap();
                    }
                    let body: Value = serde_json::from_slice(&raw_body).unwrap_or(Value::Null);
                    let (reply_tx, reply_rx) = oneshot::channel();
                    if req_tx.send(MockReq { method, path, body, reply: reply_tx }).is_ok()
                        && let Ok((status, body)) = reply_rx.await
                    {
                        let res = format!(
                            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.get_mut().write_all(res.as_bytes()).await;
                        let _ = stream.get_mut().flush().await;
                    }
                });
            }
        });
        let endpoints = Endpoints {
            api_code_version: 1,
            api: format!("http://{addr}/api"),
            gateway: format!("ws://{addr}/gateway"),
            media: None,
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: format!("http://{addr}/.well-known/fluxer"),
            document: json!({}),
        };
        let mut config = RestConfig::new(&endpoints, ClientIdentity::default());
        config.policy = TransportPolicy { allow_insecure_loopback: true };
        let rest = Arc::new(RestClient::new(config).unwrap());
        rest.set_token(Some(SecretToken::new("tok-fifo"))).await;
        let (backend, _events) = Backend::new(tokio::runtime::Handle::current(), rest.clone(), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-fifo",
                "user": { "id": "100", "username": "me" },
                "guilds": []
            }),
        });
        let recv_req = async |rx: &mut mpsc::UnboundedReceiver<MockReq>| -> MockReq {
            timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap()
        };

        assert!(!backend.synced_preferences_in_flight());
        backend.update_synced_preferences(|raw| UserSettingsPatch::with_saturation_factor(raw, 0.99));
        backend.update_synced_preferences(|raw| UserSettingsPatch::with_saturation_factor(raw, 0.98));

        let req1 = recv_req(&mut req_rx).await;
        assert_eq!((req1.method.as_str(), req1.path.as_str()), ("PATCH", "/api/v1/users/@me/settings"));
        assert!(backend.synced_preferences_in_flight());
        let snap1 = req1.body["synced_preferences"].as_str().expect("snapshot 1").to_owned();
        let f1 = UserSettingsPatch::saturation_factor(&json!({ "synced_preferences": &snap1 }));
        assert!((f1 - 0.99).abs() < 1e-6, "expected first queued write to be 0.99, got {f1}");
        assert!(
            timeout(Duration::from_millis(150), req_rx.recv()).await.is_err(),
            "second write must wait for first response"
        );
        req1.reply.send((200, json!({ "synced_preferences": &snap1 }).to_string())).unwrap();

        let req2 = recv_req(&mut req_rx).await;
        assert!(backend.synced_preferences_in_flight(), "in_flight must stay true while second write is pending");
        let snap2 = req2.body["synced_preferences"].as_str().expect("snapshot 2").to_owned();
        let f2 = UserSettingsPatch::saturation_factor(&json!({ "synced_preferences": &snap2 }));
        assert!((f2 - 0.98).abs() < 1e-6, "expected second queued write to be 0.98, got {f2}");
        req2.reply.send((200, json!({ "synced_preferences": &snap2 }).to_string())).unwrap();

        for _ in 0..100 {
            if !backend.synced_preferences_in_flight() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!backend.synced_preferences_in_flight());
        let confirmed = UserSettingsPatch::saturation_factor(&backend.state().user_settings.raw);
        assert!((confirmed - 0.98).abs() < 1e-6, "expected confirmed saturation 0.98, got {confirmed}");
        accept_loop.abort();
    }
}
