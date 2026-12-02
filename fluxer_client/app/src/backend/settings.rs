//! Optimistic `PATCH /users/@me/settings` on [`Backend`].

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::{ChannelOverride, GuildSettingsPatch, MuteConfig, UserSettingsPatch};
use fluxer_client_core::state::{
    ChannelOverride as StoredChannelOverride, ClientState, Snowflake, UserGuildSettings,
    message_notifications::INHERIT,
};
use serde_json::{Map, Value, json};

use super::{Backend, UiEvent, lock};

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
    rollback_channel_overrides(state, guild_id, BTreeMap::from([(channel_id, previous_entry)]));
}

fn rollback_channel_overrides(
    state: &mut ClientState,
    guild_id: Option<Snowflake>,
    previous: BTreeMap<Snowflake, Option<Value>>,
) {
    let current_raw = state.guild_settings.get(&guild_id).map(|s| &s.raw);
    let mut merged = existing_channel_overrides(current_raw);
    for (channel, entry) in previous {
        match entry {
            Some(entry) => {
                merged.insert(channel.to_string(), entry);
            }
            None => {
                merged.remove(&channel.to_string());
            }
        }
    }
    state.apply(&Dispatch {
        t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
        s: 0,
        d: json!({
            "guild_id": guild_id.map(|g| g.to_string()),
            "channel_overrides": Value::Object(merged),
        }),
    });
}

struct OverrideWrite {
    patch: GuildSettingsPatch,
    rollback: BTreeMap<Snowflake, Option<Value>>,
    err_prefix: &'static str,
}

pub(super) struct ChannelOverrideWrites {
    // Gateway updates can arrive before the corresponding HTTP reply.
    desired: UserGuildSettings,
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

    // Called under the client state lock so optimistic edits and enqueue order agree.
    fn enqueue_channel_override(
        &self,
        guild: Option<Snowflake>,
        desired: UserGuildSettings,
        mut write: OverrideWrite,
    ) {
        #[cfg(test)]
        super::lock_sent(&self.sent_guild_settings).push((guild, write.patch.clone()));
        {
            use std::collections::btree_map::Entry;
            match lock(&self.channel_override_writes).entry(guild) {
                Entry::Occupied(mut entry) => {
                    let queue = entry.get_mut();
                    queue.desired = desired;
                    if let Some(pending) = queue.pending.take() {
                        write.rollback.extend(pending.rollback);
                    }
                    queue.pending = Some(write);
                    return;
                }
                Entry::Vacant(entry) => {
                    entry.insert(ChannelOverrideWrites { desired, pending: None });
                }
            }
        }
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let writes = self.channel_override_writes.clone();
        self.runtime.spawn(async move {
            loop {
                let result = match guild {
                    Some(id) => rest.update_guild_settings(&id.to_string(), &write.patch).await,
                    None => rest.update_dm_settings(&write.patch).await,
                };
                let mut state = lock(&state);
                let mut writes = lock(&writes);
                if let Some(mut next) = writes.get_mut(&guild).and_then(|queue| queue.pending.take()) {
                    if result.is_err() {
                        // The latest full map retries all edits from the failed write.
                        next.rollback.extend(write.rollback);
                    }
                    write = next;
                    continue;
                }
                writes.remove(&guild);
                match result {
                    Ok(updated) => {
                        if let Some(overrides) = updated.get("channel_overrides") {
                            state.apply(&Dispatch {
                                t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                                s: 0,
                                d: json!({"guild_id": guild.map(|id| id.to_string()), "channel_overrides": overrides}),
                            });
                        }
                    }
                    Err(err) => {
                        rollback_channel_overrides(&mut state, guild, write.rollback);
                        let _ = events.send(UiEvent::ActionFailed {
                            error: format!("{}: {err}", write.err_prefix),
                        });
                    }
                }
                let _ = events.send(UiEvent::StateChanged);
                break;
            }
        });
    }

    /// Applies `patch` to local `user_settings` immediately via a synthetic
    /// `USER_SETTINGS_UPDATE` dispatch, then sends `PATCH /users/@me/settings`
    /// and reverts those keys if the request fails.
    pub fn update_user_settings(&self, patch: UserSettingsPatch) {
        #[cfg(test)]
        super::lock_sent(&self.sent_settings).push(patch.clone());
        if patch.synced_preferences.is_some() {
            // The next snapshot must be based on server-confirmed bytes for its CAS hash.
            let previous = self.state().user_settings.raw.get("synced_preferences").cloned();
            let rest = self.rest.clone();
            let state = self.state.clone();
            let events = self.events.clone();
            self.runtime.spawn(async move {
                match rest.update_user_settings(&patch).await {
                    Ok(response) => {
                        let mut state = lock(&state);
                        if state.user_settings.raw.get("synced_preferences") == previous.as_ref()
                            && let Some(snapshot) = response.get("synced_preferences")
                        {
                            state.apply(&Dispatch {
                                t: "USER_SETTINGS_UPDATE".to_owned(), s: 0,
                                d: json!({ "synced_preferences": snapshot }),
                            });
                            let _ = events.send(UiEvent::StateChanged);
                        }
                    }
                    Err(err) => {
                        let _ = events.send(UiEvent::ActionFailed { error: format!("Could not save settings: {err}") });
                    }
                }
            });
            return;
        }
        let seq = self.settings_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let patch_value = serde_json::to_value(&patch).unwrap_or(Value::Null);
        let patch_obj = patch_value.as_object().cloned().unwrap_or_default();
        let previous_raw = {
            let mut state = self.state();
            let prev = state.user_settings.raw.clone();
            let dispatch = Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 0, d: patch_value };
            state.apply(&dispatch);
            prev
        };
        let _ = self.events.send(UiEvent::StateChanged);
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let settings_seq = self.settings_seq.clone();
        self.runtime.spawn(async move {
            if let Err(err) = rest.update_user_settings(&patch).await {
                if settings_seq.load(Ordering::Relaxed) == seq {
                    let revert = revert_payload(&previous_raw, &patch_obj);
                    let dispatch = Dispatch { t: "USER_SETTINGS_UPDATE".to_owned(), s: 0, d: revert };
                    lock(&state).apply(&dispatch);
                    let _ = events.send(UiEvent::ActionFailed { error: format!("Could not save settings: {err}") });
                    let _ = events.send(UiEvent::StateChanged);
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
            let writes = lock(&self.channel_override_writes);
            let existing = writes.get(&guild_id).map(|queue| &queue.desired)
                .or_else(|| state.guild_settings.get(&guild_id));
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
            let previous_entry = merged.get(&key).cloned();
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

            let payload = json!({
                "guild_id": guild_id.map(|g| g.to_string()),
                "channel_overrides": Value::Object(merged),
            });
            state.apply(&Dispatch { t: "USER_GUILD_SETTINGS_UPDATE".to_owned(), s: 0, d: payload });
            self.enqueue_channel_override(guild_id, state.guild_settings[&guild_id].clone(), OverrideWrite {
                patch,
                rollback: BTreeMap::from([(channel_id, previous_entry)]),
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
        patch: GuildSettingsPatch,
        err_prefix: &'static str,
    ) {
        let patch_value = serde_json::to_value(&patch).unwrap_or(Value::Null);
        let patch_obj = patch_value.as_object().cloned().unwrap_or_default();
        let (previous_raw, seq) = {
            let mut state = self.state();
            let prev = state
                .guild_settings
                .get(&Some(guild_id))
                .map(|s| s.raw.clone())
                .unwrap_or(Value::Null);
            let mut dispatch_obj = patch_obj.clone();
            dispatch_obj.insert("guild_id".to_owned(), Value::String(guild_id.to_string()));
            state.apply(&Dispatch {
                t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                s: 0,
                d: Value::Object(dispatch_obj),
            });
            let mut map = lock(&self.guild_settings_seq);
            let seq = map.entry(Some(guild_id)).or_insert(0);
            *seq += 1;
            (prev, *seq)
        };
        #[cfg(test)]
        super::lock_sent(&self.sent_guild_settings).push((Some(guild_id), patch.clone()));
        let _ = self.events.send(UiEvent::StateChanged);

        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        let guild_settings_seq = self.guild_settings_seq.clone();
        self.runtime.spawn(async move {
            let res = rest.update_guild_settings(&guild_id.to_string(), &patch).await;
            let mut state = lock(&state);
            if lock(&guild_settings_seq).get(&Some(guild_id)).copied() != Some(seq) {
                return;
            }
            match res {
                Ok(mut updated) => {
                    if let Some(updated) = updated.as_object_mut() {
                        updated.retain(|key, _| key == "guild_id" || patch_obj.contains_key(key));
                        state.apply(&Dispatch {
                            t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                            s: 0,
                            d: Value::Object(std::mem::take(updated)),
                        });
                        let _ = events.send(UiEvent::StateChanged);
                    }
                }
                Err(err) => {
                    let mut revert = revert_payload(&previous_raw, &patch_obj);
                    if let Value::Object(map) = &mut revert {
                        map.insert("guild_id".to_owned(), Value::String(guild_id.to_string()));
                    }
                    state.apply(&Dispatch {
                        t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                        s: 0,
                        d: revert,
                    });
                    let _ = events.send(UiEvent::ActionFailed {
                        error: format!("{err_prefix}: {err}"),
                    });
                    let _ = events.send(UiEvent::StateChanged);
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
            let writes = lock(&self.channel_override_writes);
            let existing = writes.get(&key).map(|queue| &queue.desired)
                .or_else(|| state.guild_settings.get(&key));
            let mut merged = existing_channel_overrides(existing.map(|s| &s.raw));
            let Some(previous_entry) = merged.remove(&channel_id.to_string()) else {
                return;
            };
            let patch = build_remove_channel_override_patch(existing, channel_id);
            drop(writes);
            state.apply(&Dispatch {
                t: "USER_GUILD_SETTINGS_UPDATE".to_owned(),
                s: 0,
                d: json!({
                    "guild_id": guild_id.to_string(),
                    "channel_overrides": Value::Object(merged),
                }),
            });
            self.enqueue_channel_override(key, state.guild_settings[&key].clone(), OverrideWrite {
                patch,
                rollback: BTreeMap::from([(channel_id, Some(previous_entry))]),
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
        assert_eq!(pending.rollback[&Snowflake(12)], None);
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
        assert!(matches!(timeout(Duration::from_secs(5), events.recv()).await.unwrap(), Some(UiEvent::ActionFailed { .. })));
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
}
