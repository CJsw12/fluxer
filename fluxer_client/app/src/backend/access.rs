//! Guild role and channel permission mutations.

use std::sync::Mutex;

use fluxer_client_core::Dispatch;
use fluxer_client_core::rest::{RestClient, RolePatch};
use fluxer_client_core::state::{ClientState, PermissionOverwrite, Role, Snowflake, bits};
use serde_json::{Value, json};

use super::{Backend, UiEvent, channels::access_was_denied, lock};

pub enum AccessChange {
    SetMemberRole {
        guild: Snowflake,
        user: Snowflake,
        role: Snowflake,
        add: bool,
    },
    CreateRole {
        guild: Snowflake,
        name: String,
    },
    EditRole {
        guild: Snowflake,
        before: Role,
        patch: RolePatch,
    },
    EditRoleWithIcon {
        guild: Snowflake,
        before: Role,
        patch: RolePatch,
        icon: Option<Option<String>>,
        unicode_emoji: Option<Option<String>>,
    },
    DuplicateRole {
        guild: Snowflake,
        source: Role,
    },
    DeleteRole {
        guild: Snowflake,
        before: Role,
    },
    MoveRole {
        guild: Snowflake,
        role: Snowflake,
        adjacent: Snowflake,
    },
    ReorderRole {
        guild: Snowflake,
        role: Snowflake,
        target: Snowflake,
        insert_after: bool,
    },
    Overwrite {
        channel: Snowflake,
        target: Snowflake,
        before: Option<PermissionOverwrite>,
        after: Option<PermissionOverwrite>,
    },
}

const CHANGED: &str = "The permissions or target changed. Reopen the editor and try again.";

impl Backend {
    pub fn change_access(&self, seq: u64, change: AccessChange) {
        let rest = self.rest.clone();
        let state = self.state.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = run_change(&rest, &state, change).await;
            let _ = events.send(UiEvent::StateChanged);
            let _ = events.send(UiEvent::AccessChanged {
                seq,
                error: result.err(),
            });
        });
    }
}

async fn run_change(rest: &RestClient, state: &Mutex<ClientState>, change: AccessChange) -> Result<(), String> {
    let session = lock(state).session_id.clone();
    match change {
        AccessChange::SetMemberRole { guild, user, role, add } => {
            {
                let state = lock(state);
                if role == guild
                    || !state.can_manage_role(guild, role)
                    || !state.members.get(&guild).is_some_and(|members| members.contains_key(&user))
                {
                    return Err(CHANGED.to_owned());
                }
            }
            rest.set_member_role(guild, user, role, add).await.map_err(|e| e.to_string())?;
            // The gateway `GUILD_MEMBER_UPDATE` carries the same result; applying it here keeps
            // the checklist from lagging behind the confirmed response.
            let mut state = lock(state);
            if state.session_id == session {
                if let Some(member) = state.members.get_mut(&guild).and_then(|members| members.get_mut(&user)) {
                    member.roles.retain(|id| *id != role);
                    if add {
                        member.roles.push(role);
                    }
                }
            }
        }
        AccessChange::CreateRole { guild, name } => {
            let before = {
                let state = lock(state);
                if !state.can_manage_guild_roles(guild) {
                    return Err(CHANGED.to_owned());
                }
                state.guilds[&guild].roles.clone()
            };
            let role = rest.create_guild_role(guild, &name).await.map_err(|e| e.to_string())?;
            let mut state = lock(state);
            if state.session_id == session
                && state
                    .guilds
                    .get(&guild)
                    .is_some_and(|g| g.roles == before && !g.roles.contains_key(&role.id))
            {
                dispatch(
                    &mut state,
                    "GUILD_ROLE_CREATE",
                    json!({ "guild_id": guild, "role": role }),
                );
            }
        }
        AccessChange::EditRole { guild, before, patch } => {
            edit_role_with_icon(rest, state, &session, guild, before, patch, None, None).await?;
        }
        AccessChange::EditRoleWithIcon {
            guild,
            before,
            patch,
            icon,
            unicode_emoji,
        } => {
            edit_role_with_icon(rest, state, &session, guild, before, patch, icon, unicode_emoji).await?;
        }
        AccessChange::DuplicateRole { guild, source } => {
            let (before, copy_name, color, grantable_permissions, icon_source_role_id) = {
                let state = lock(state);
                if source.id == guild
                    || !state.can_manage_guild_roles(guild)
                    || find_role(&state, guild, source.id) != Some(&source)
                {
                    return Err(CHANGED.to_owned());
                }
                let own = state.guild_permissions(guild);
                let own = if own & bits::ADMINISTRATOR != 0 {
                    own | bits::THREAD_AWARE_ALL
                } else {
                    own
                };
                let grantable = source.permissions & own;
                let color = u32::try_from(source.color).ok().filter(|&c| c <= 0xFF_FF_FF);
                let icon_source = (source.icon.is_some() || source.unicode_emoji.is_some()).then_some(source.id);
                (
                    state.guilds[&guild].roles.clone(),
                    duplicate_role_name(&source.name),
                    color,
                    grantable,
                    icon_source,
                )
            };
            let mut created = rest
                .create_guild_role_with_options(
                    guild,
                    &copy_name,
                    color,
                    Some(grantable_permissions),
                    icon_source_role_id,
                )
                .await
                .map_err(|e| e.to_string())?;
            if source.hoist || source.mentionable {
                let patch = RolePatch {
                    hoist: Some(source.hoist),
                    mentionable: Some(source.mentionable),
                    ..RolePatch::default()
                };
                created = rest
                    .update_guild_role(guild, created.id, &patch)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            let positions = {
                let state = lock(state);
                duplicate_role_positions(&state, guild, source.id, created.id)
            };
            let reordered = if !positions.is_empty() {
                match rest.reorder_guild_roles(guild, &positions).await {
                    Ok(()) => rest.list_guild_roles(guild).await.ok(),
                    Err(err) => {
                        tracing::warn!(%err, %guild, role = %created.id, "failed to position duplicated role");
                        None
                    }
                }
            } else {
                None
            };
            let mut state = lock(state);
            if state.session_id == session {
                if let Some(roles) = reordered {
                    if state.guilds.get(&guild).is_some_and(|g| !g.roles.contains_key(&created.id)) {
                        dispatch(
                            &mut state,
                            "GUILD_ROLE_CREATE",
                            json!({ "guild_id": guild, "role": created }),
                        );
                    }
                    dispatch(
                        &mut state,
                        "GUILD_ROLE_UPDATE_BULK",
                        json!({ "guild_id": guild, "roles": roles }),
                    );
                } else if state
                    .guilds
                    .get(&guild)
                    .is_some_and(|g| g.roles == before && !g.roles.contains_key(&created.id))
                {
                    dispatch(
                        &mut state,
                        "GUILD_ROLE_CREATE",
                        json!({ "guild_id": guild, "role": created }),
                    );
                }
            }
        }
        AccessChange::DeleteRole { guild, before } => {
            {
                let state = lock(state);
                if before.id == guild
                    || !state.can_manage_role(guild, before.id)
                    || find_role(&state, guild, before.id) != Some(&before)
                {
                    return Err(CHANGED.to_owned());
                }
            }
            rest.delete_guild_role(guild, before.id)
                .await
                .map_err(|e| e.to_string())?;
            let mut state = lock(state);
            if state.session_id == session && find_role(&state, guild, before.id) == Some(&before) {
                dispatch(
                    &mut state,
                    "GUILD_ROLE_DELETE",
                    json!({ "guild_id": guild, "role_id": before.id }),
                );
            }
        }
        AccessChange::MoveRole { guild, role, adjacent } => {
            let (before, positions) = {
                let state = lock(state);
                let positions = role_move_positions(&state, guild, role, adjacent).ok_or(CHANGED)?;
                (state.guilds[&guild].roles.clone(), positions)
            };
            apply_role_reorder(rest, state, &session, guild, before, &positions).await?;
        }
        AccessChange::ReorderRole {
            guild,
            role,
            target,
            insert_after,
        } => {
            let (before, positions) = {
                let state = lock(state);
                let Some(positions) = role_reorder_positions(&state, guild, role, target, insert_after) else {
                    return Ok(());
                };
                (state.guilds[&guild].roles.clone(), positions)
            };
            apply_role_reorder(rest, state, &session, guild, before, &positions).await?;
        }
        AccessChange::Overwrite {
            channel,
            target,
            before,
            after,
        } => {
            {
                let state = lock(state);
                if find_overwrite(&state, channel, target) != before.as_ref()
                    || !state.can_write_channel_overwrite(channel, before.as_ref(), after.as_ref())
                {
                    return Err(CHANGED.to_owned());
                }
            }
            match after {
                Some(overwrite) => rest.set_channel_overwrite(channel, &overwrite).await,
                None => rest.delete_channel_overwrite(channel, target).await,
            }
            .map_err(|e| e.to_string())?;
            let refreshed = fetch_overwrites(rest, channel).await?;
            let mut state = lock(state);
            if state.session_id == session {
                if let Some(overwrites) = refreshed {
                    apply_confirmed_overwrite(&mut state, channel, target, before.as_ref(), overwrites);
                } else if state.channels.contains_key(&channel)
                    && find_overwrite(&state, channel, target) == before.as_ref()
                {
                    state.set_denied_channel_access(channel, true);
                }
            }
        }
    }
    Ok(())
}

async fn edit_role_with_icon(
    rest: &RestClient,
    state: &Mutex<ClientState>,
    session: &Option<String>,
    guild: Snowflake,
    before: Role,
    patch: RolePatch,
    icon: Option<Option<String>>,
    unicode_emoji: Option<Option<String>>,
) -> Result<(), String> {
    {
        let state = lock(state);
        if !state.can_manage_role(guild, before.id)
            || find_role(&state, guild, before.id) != Some(&before)
            || patch
                .permissions
                .is_some_and(|p| !state.can_write_role_permissions(guild, p))
        {
            return Err(CHANGED.to_owned());
        }
    }
    let icon_ref = icon.as_ref().map(|opt| opt.as_deref());
    let emoji_ref = unicode_emoji.as_ref().map(|opt| opt.as_deref());
    let role = rest
        .update_guild_role_with_icon(guild, before.id, &patch, icon_ref, emoji_ref)
        .await
        .map_err(|e| e.to_string())?;
    let mut state = lock(state);
    if &state.session_id == session && find_role(&state, guild, before.id) == Some(&before) {
        dispatch(
            &mut state,
            "GUILD_ROLE_UPDATE",
            json!({ "guild_id": guild, "role": role }),
        );
    }
    Ok(())
}

async fn apply_role_reorder(
    rest: &RestClient,
    state: &Mutex<ClientState>,
    session: &Option<String>,
    guild: Snowflake,
    before: std::collections::BTreeMap<Snowflake, Role>,
    positions: &[(Snowflake, i32)],
) -> Result<(), String> {
    rest.reorder_guild_roles(guild, positions)
        .await
        .map_err(|e| e.to_string())?;
    let roles = rest.list_guild_roles(guild).await.map_err(refresh_error)?;
    let mut state = lock(state);
    if &state.session_id == session && state.guilds.get(&guild).is_some_and(|g| g.roles == before) {
        // Reordering changes positions. Keep the other fields from the gateway.
        let roles: Vec<_> = roles
            .into_iter()
            .filter_map(|role| {
                let mut current = before.get(&role.id)?.clone();
                current.position = role.position;
                Some(current)
            })
            .collect();
        dispatch(
            &mut state,
            "GUILD_ROLE_UPDATE_BULK",
            json!({ "guild_id": guild, "roles": roles }),
        );
    }
    Ok(())
}

/// Official `ROLE_COPY_NAME_DESCRIPTOR` (`"{name} copy"`, clamped to 100 UTF-16 code units).
pub(crate) fn duplicate_role_name(source_name: &str) -> String {
    let raw = format!("{} copy", source_name.trim());
    let mut out = String::new();
    let mut utf16 = 0usize;
    for ch in raw.chars() {
        let len = ch.len_utf16();
        if utf16 + len > 100 {
            break;
        }
        out.push(ch);
        utf16 += len;
    }
    out.trim().to_owned()
}

fn duplicate_role_positions(
    state: &ClientState,
    guild: Snowflake,
    source_id: Snowflake,
    created_id: Snowflake,
) -> Vec<(Snowflake, i32)> {
    let Some(g) = state.guilds.get(&guild) else {
        return Vec::new();
    };
    let mut roles: Vec<Snowflake> = g
        .roles
        .values()
        .filter(|r| r.id != guild && r.id != created_id)
        .collect::<Vec<_>>()
        .into_iter()
        .map(|r| (r.id, r.position))
        .collect::<Vec<_>>()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    roles.sort_by_key(|id| {
        let pos = g.roles.get(id).map_or(0, |r| r.position);
        (std::cmp::Reverse(pos), *id)
    });
    let insert_index = roles
        .iter()
        .position(|&id| id == source_id)
        .map_or(roles.len(), |idx| idx + 1);
    roles.insert(insert_index, created_id);
    let submittable: Vec<Snowflake> = roles
        .into_iter()
        .filter(|&id| id == created_id || state.can_manage_role(guild, id))
        .collect();
    let total = submittable.len() as i32;
    submittable
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, total - index as i32))
        .collect()
}

pub(crate) fn role_reorder_positions(
    state: &ClientState,
    guild: Snowflake,
    role: Snowflake,
    target: Snowflake,
    insert_after: bool,
) -> Option<Vec<(Snowflake, i32)>> {
    if role == target || role == guild || !state.can_manage_role(guild, role) {
        return None;
    }
    if target == guild && insert_after {
        return None;
    }
    let mut roles: Vec<_> = state
        .guilds
        .get(&guild)?
        .roles
        .values()
        .filter(|r| r.id != guild)
        .collect();
    roles.sort_by_key(|r| (std::cmp::Reverse(r.position), r.id));
    let dragged_index = roles.iter().position(|r| r.id == role)?;
    let destination_index = if target == guild {
        roles.len()
    } else {
        let target_index = roles.iter().position(|r| r.id == target)?;
        if insert_after { target_index + 1 } else { target_index }
    };
    let normalized = if destination_index > dragged_index {
        destination_index - 1
    } else {
        destination_index
    };
    if normalized == dragged_index {
        return None;
    }
    if normalized < dragged_index {
        for r in &roles[normalized..dragged_index] {
            if !state.can_manage_role(guild, r.id) {
                return None;
            }
        }
    } else {
        for r in &roles[(dragged_index + 1)..=normalized] {
            if !state.can_manage_role(guild, r.id) {
                return None;
            }
        }
    }
    let dragged = roles.remove(dragged_index);
    roles.insert(normalized, dragged);
    Some(
        roles
            .iter()
            .rev()
            .filter(|r| state.can_manage_role(guild, r.id))
            .enumerate()
            .map(|(index, r)| (r.id, index as i32 + 1))
            .collect(),
    )
}

fn apply_confirmed_overwrite(
    state: &mut ClientState,
    channel: Snowflake,
    target: Snowflake,
    before: Option<&PermissionOverwrite>,
    overwrites: Vec<PermissionOverwrite>,
) {
    if find_overwrite(state, channel, target) != before {
        return;
    }
    let Some(current) = state.channels.get(&channel) else {
        return;
    };
    let mut merged = current.permission_overwrites.clone();
    merged.retain(|item| item.id != target);
    merged.extend(overwrites.into_iter().filter(|item| item.id == target));
    dispatch(
        state,
        "CHANNEL_UPDATE",
        json!({ "id": channel, "permission_overwrites": merged }),
    );
}

fn role_move_positions(
    state: &ClientState,
    guild: Snowflake,
    role: Snowflake,
    adjacent: Snowflake,
) -> Option<Vec<(Snowflake, i32)>> {
    if !state.can_manage_role(guild, role)
        || !state.can_manage_role(guild, adjacent)
        || role == guild
        || adjacent == guild
    {
        return None;
    }
    let mut roles: Vec<_> = state
        .guilds
        .get(&guild)?
        .roles
        .values()
        .filter(|r| r.id != guild)
        .collect();
    roles.sort_by_key(|role| (std::cmp::Reverse(role.position), role.id));
    let from = roles.iter().position(|r| r.id == role)?;
    let to = roles.iter().position(|r| r.id == adjacent)?;
    if from.abs_diff(to) != 1 {
        return None;
    }
    roles.swap(from, to);
    Some(
        roles
            .iter()
            .rev()
            .filter(|r| state.can_manage_role(guild, r.id))
            .enumerate()
            .map(|(index, r)| (r.id, index as i32 + 1))
            .collect(),
    )
}

async fn fetch_overwrites(
    rest: &RestClient,
    channel: Snowflake,
) -> Result<Option<Vec<PermissionOverwrite>>, String> {
    let response = match rest.get_guild_channel(channel).await {
        Ok(response) => response,
        // The requested overwrite can remove the actor's own access.
        Err(error) if access_was_denied(&error) => return Ok(None),
        Err(error) => return Err(refresh_error(error)),
    };
    if response.get("id").and_then(Value::as_str).and_then(Snowflake::parse) != Some(channel) {
        return Err(refresh_error("channel did not match the request"));
    }
    let overwrites = response
        .get("permission_overwrites")
        .cloned()
        .ok_or_else(|| refresh_error("channel permissions missing from response"))?;
    serde_json::from_value(overwrites).map(Some).map_err(refresh_error)
}

fn find_role(state: &ClientState, guild: Snowflake, role: Snowflake) -> Option<&Role> {
    state.guilds.get(&guild)?.roles.get(&role)
}

pub(crate) fn find_overwrite(
    state: &ClientState,
    channel: Snowflake,
    target: Snowflake,
) -> Option<&PermissionOverwrite> {
    state
        .channels
        .get(&channel)?
        .permission_overwrites
        .iter()
        .find(|item| item.id == target)
}

fn dispatch(state: &mut ClientState, t: &str, d: Value) {
    state.apply(&Dispatch {
        t: t.to_owned(),
        s: 0,
        d,
    });
}

fn refresh_error(error: impl std::fmt::Display) -> String {
    format!("Saved, but the updated permissions could not be loaded: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overwrite_response_preserves_newer_target_and_sibling() {
        let channel = Snowflake(11);
        let target = Snowflake(2);
        let sibling = Snowflake(3);
        let item = |id, allow| PermissionOverwrite {
            id,
            kind: 0,
            allow,
            deny: 0,
        };
        let before = item(target, 0);
        let mut state = ClientState::new();
        dispatch(
            &mut state,
            "CHANNEL_CREATE",
            json!({ "id": channel, "type": 0, "permission_overwrites": [before] }),
        );
        dispatch(
            &mut state,
            "CHANNEL_UPDATE",
            json!({
                "id": channel, "permission_overwrites": [before, item(sibling, 8)],
            }),
        );
        apply_confirmed_overwrite(
            &mut state,
            channel,
            target,
            Some(&before),
            vec![item(target, 4), item(sibling, 0)],
        );
        assert_eq!(find_overwrite(&state, channel, sibling), Some(&item(sibling, 8)));
        assert_eq!(find_overwrite(&state, channel, target), Some(&item(target, 4)));
        apply_confirmed_overwrite(&mut state, channel, target, Some(&before), vec![item(target, 16)]);
        assert_eq!(find_overwrite(&state, channel, target), Some(&item(target, 4)));
    }

    #[test]
    fn duplicate_role_name_appends_copy_and_clamps_utf16() {
        assert_eq!(duplicate_role_name("Moderators"), "Moderators copy");
        let long = "a".repeat(98);
        let copy = duplicate_role_name(&long);
        assert_eq!(copy.encode_utf16().count(), 100);
        assert!(copy.ends_with(" c"));
    }

    #[test]
    fn role_reorder_positions_handles_multi_step_and_everyone_boundary() {
        let guild = Snowflake(10);
        let owner = Snowflake(99);
        let mut state = ClientState::new();
        dispatch(
            &mut state,
            "READY",
            json!({
                "user": { "id": owner, "username": "owner" },
                "guilds": [{
                    "id": guild,
                    "properties": { "name": "G", "owner_id": owner },
                    "roles": [
                        { "id": guild, "name": "@everyone", "position": 0, "permissions": "0" },
                        { "id": "11", "name": "Low", "position": 1, "permissions": "0" },
                        { "id": "12", "name": "Mid", "position": 2, "permissions": "0" },
                        { "id": "13", "name": "High", "position": 3, "permissions": "0" }
                    ],
                    "channels": [],
                    "members": []
                }]
            }),
        );
        // Drag Low(11) before High(13) -> order becomes [11, 13, 12] -> positions (12,1), (13,2), (11,3)
        let moved = role_reorder_positions(&state, guild, Snowflake(11), Snowflake(13), false).unwrap();
        assert_eq!(moved, vec![(Snowflake(12), 1), (Snowflake(13), 2), (Snowflake(11), 3)]);
        // Cannot drop after @everyone
        assert!(role_reorder_positions(&state, guild, Snowflake(13), guild, true).is_none());
        // Dropping before @everyone moves High(13) to the bottom -> order [12, 11, 13]
        let to_bottom = role_reorder_positions(&state, guild, Snowflake(13), guild, false).unwrap();
        assert_eq!(to_bottom, vec![(Snowflake(13), 1), (Snowflake(11), 2), (Snowflake(12), 3)]);
    }
}
