//! Guilds and roles: GUILD_CREATE/SYNC/UPDATE/DELETE, GUILD_ROLE_*.

use std::collections::BTreeSet;

use serde_json::Value;

use super::{id_field, parse, parse_list};
use crate::state::client::{ClientState, StateChange};
use crate::state::ids::Snowflake;
use crate::state::model::{Channel, Guild, GuildProperties, Member, Role};

impl ClientState {
    /// READY guild entry or GUILD_CREATE payload (`GuildReadyData`).
    /// Returns the guild id and whether it is available.
    pub(in crate::state) fn insert_guild_payload(&mut self, g: &Value) -> Option<(Snowflake, bool)> {
        let id = id_field(g, "id")?;
        if g.get("unavailable").and_then(Value::as_bool) == Some(true) {
            self.set_guild_unavailable(id);
            return Some((id, false));
        }
        let props: GuildProperties = g
            .get("properties")
            .and_then(|p| parse(p, "guild.properties"))
            .unwrap_or_default();
        let roles = parse_list::<Role>(g.get("roles"), "guild.roles")
            .into_iter()
            .map(|r| (r.id, r))
            .collect();
        let large_feature = props.large_feature();
        let member_dms_disabled = props.has_feature("MEMBER_DMS_DISABLED");
        let invites_disabled = props.has_feature("INVITES_DISABLED");
        let text_channel_flexible_names = props.has_feature("TEXT_CHANNEL_FLEXIBLE_NAMES");
        let hide_owner_crown = props.has_feature("HIDE_OWNER_CROWN");
        let has_banner_feature = props.has_feature("BANNER");
        let has_invite_splash_feature = props.has_feature("INVITE_SPLASH");
        let detached_banner = props.has_feature("DETACHED_BANNER");
        let clone_emoji_allowed = props.has_feature("CLONE_EMOJI_ENABLED");
        let clone_sticker_allowed = props.has_feature("CLONE_STICKER_ENABLED");
        let unlimited_emoji = props.has_feature("UNLIMITED_EMOJI");
        let max_voice_bitrate = props.max_voice_bitrate();
        let voice_e2ee = props.has_feature("VOICE_E2EE");
        let guild = Guild {
            id,
            features: props.features,
            default_message_notifications: props.default_message_notifications,
            verification_level: props.verification_level,
            explicit_content_filter: props.explicit_content_filter,
            large_feature,
            member_dms_disabled,
            invites_disabled,
            text_channel_flexible_names,
            hide_owner_crown,
            has_banner_feature,
            has_invite_splash_feature,
            detached_banner,
            clone_emoji_allowed,
            clone_sticker_allowed,
            unlimited_emoji,
            system_channel_id: props.system_channel_id,
            system_channel_flags: props.system_channel_flags,
            afk_channel_id: props.afk_channel_id,
            afk_timeout: props.afk_timeout.unwrap_or(300),
            max_voice_bitrate,
            message_history_cutoff: props.message_history_cutoff,
            name: props.name,
            icon: props.icon,
            banner: props.banner,
            splash: props.splash,
            embed_splash: props.embed_splash,
            splash_card_alignment: props.splash_card_alignment,
            owner_id: props.owner_id,
            mfa_level: props.mfa_level,
            joined_at: g.get("joined_at").and_then(Value::as_str).map(str::to_owned),
            member_count: g.get("member_count").and_then(Value::as_u64),
            visiting: g.get("visiting").and_then(Value::as_bool).unwrap_or(false),
            roles,
        };
        // GUILD_CREATE replaces the guild's channels (threads included) and
        // members wholesale. Channels missing from the payload are deleted
        // with their read state (`removeMissingGuildChannels`); read states
        // and message windows of the remaining channels survive.
        let mut channels = parse_list::<Channel>(g.get("channels"), "guild.channels");
        channels.extend(parse_list::<Channel>(g.get("threads"), "guild.threads"));
        let keep: BTreeSet<Snowflake> = channels.iter().map(|c| c.id).collect();
        self.remove_guild_channels(id, &keep, true);
        self.members.remove(&id);
        let was_unavailable = self.unavailable_guilds.remove(&id);
        self.forget_unavailable_channels(id, &keep);
        for mut c in channels {
            c.guild_id = Some(id);
            self.denied_channel_access.remove(&c.id);
            self.channels.insert(c.id, c);
        }
        let members = self.members.entry(id).or_default();
        for m in parse_list::<Member>(g.get("members"), "guild.members") {
            self.users.entry(m.user.id).or_insert_with(|| m.user.clone());
            members.insert(m.user.id, m);
        }
        if !self.guilds.contains_key(&id) && !was_unavailable {
            let membership_gen = self.guild_membership_gen.entry(id).or_insert(0);
            *membership_gen = membership_gen.wrapping_add(1);
        }
        self.guilds.insert(id, guild);
        self.set_voice_e2ee_feature(id, voice_e2ee);
        self.load_guild_emojis(id, g);
        self.load_guild_stickers(id, g);
        self.load_guild_presences(id, g);
        self.load_guild_voice_states(id, g);
        match g.get("online_count").and_then(Value::as_u64) {
            Some(n) => self.guild_online_counts.insert(id, n),
            None => self.guild_online_counts.remove(&id),
        };
        Some((id, true))
    }

    fn set_guild_unavailable(&mut self, guild_id: Snowflake) {
        self.unavailable_channels.extend(
            self.channels.values().filter(|channel| channel.guild_id == Some(guild_id))
                .map(|channel| (channel.id, guild_id)),
        );
        self.guild_membership_gen.entry(guild_id).or_insert(1);
        self.remove_guild_data(guild_id, false);
        self.unavailable_guilds.insert(guild_id);
    }

    fn forget_unavailable_channels(&mut self, guild_id: Snowflake, keep: &BTreeSet<Snowflake>) {
        self.unavailable_channels.retain(|channel_id, guild| {
            if *guild != guild_id {
                return true;
            }
            if !keep.contains(channel_id) {
                self.messages.remove_channel(*channel_id);
            }
            false
        });
    }

    /// Drop a guild with its channels, members, emojis and member lists.
    /// Read states stay, like the snapshot `GUILD_DELETE` (they are keyed by
    /// channel and cheap; a guild coming back from an outage keeps its
    /// unread markers).
    fn remove_guild_data(&mut self, guild_id: Snowflake, permanent: bool) {
        self.guilds.remove(&guild_id);
        if permanent {
            let last_ver = self.guild_settings_version.get(&Some(guild_id)).copied();
            self.deleted_guild_settings_version.insert(guild_id, last_ver);
            self.pending_guild_settings.remove(&guild_id);
            let membership_gen = self.guild_membership_gen.entry(guild_id).or_insert(0);
            *membership_gen = membership_gen.wrapping_add(1);
            self.guild_hide_muted_confirmed.remove(&guild_id);
            self.guild_hide_muted_expected_echoes.remove(&guild_id);
            self.guild_hide_muted_prior_before_echo.remove(&guild_id);
            self.guild_hide_muted_optimistic.remove(&guild_id);
            self.guild_hide_muted_superseded.remove(&guild_id);
            self.guild_hide_muted_gw_rev.remove(&guild_id);
            self.guild_hide_muted_gw_rev_by_version.remove(&guild_id);
            self.guild_hide_muted_versionless_gw_rev.remove(&guild_id);
            self.guild_field_gw_rev.retain(|(g, _), _| *g != Some(guild_id));
            self.guild_field_versionless_gw_rev.retain(|(g, _), _| *g != Some(guild_id));
            self.guild_settings_confirmed.remove(&Some(guild_id));
            self.guild_settings_gateway_raw.remove(&Some(guild_id));
            self.guild_settings_gateway_version.remove(&Some(guild_id));
            self.pending_rejoin_unverified_guilds.remove(&guild_id);
            self.rejoin_pre_leave_floor.remove(&guild_id);
            self.guild_hide_muted_rejected_version.remove(&guild_id);
            self.guild_own_non_hide_versions.remove(&guild_id);
            self.guild_in_flight_non_hide_writes.remove(&guild_id);
            self.guild_deferred_same_hide_gw_versions.remove(&guild_id);
            self.guild_http_observed_snapshots.remove(&Some(guild_id));
            self.guild_settings_optimistic.retain(|(g, _)| *g != guild_id);
            self.guild_settings_superseded.retain(|(g, _), _| *g != guild_id);
            self.channel_overrides_confirmed.remove(&Some(guild_id));
            self.channel_overrides_version.remove(&Some(guild_id));
            self.channel_overrides_pending_vless_echoes.remove(&Some(guild_id));
            self.channel_overrides_deferred_suppressed_gw.remove(&Some(guild_id));
            self.guild_settings_version.remove(&Some(guild_id));
            self.channel_overrides_gw_rev.remove(&Some(guild_id));
            self.channel_overrides_versionless_gw_rev.remove(&Some(guild_id));
            self.channel_override_gw_rev.retain(|(g, _), _| *g != Some(guild_id));
            self.channel_override_field_gw_rev.retain(|(g, _, _), _| *g != Some(guild_id));
            self.guild_settings.remove(&Some(guild_id));
        }
        self.members.remove(&guild_id);
        self.emojis.remove(&guild_id);
        self.stickers.remove(&guild_id);
        self.guild_voice.remove(&guild_id);
        self.voice_e2ee_guilds.remove(&guild_id);
        self.guild_online_counts.remove(&guild_id);
        self.member_lists.remove_guild(guild_id);
        self.remove_guild_channels(guild_id, &BTreeSet::new(), false);
    }

    /// Remove the guild's channels not in `keep`, with their message windows
    /// and typing, and, if `drop_read_states`, their read states.
    fn remove_guild_channels(&mut self, guild_id: Snowflake, keep: &BTreeSet<Snowflake>, drop_read_states: bool) {
        let gone: Vec<Snowflake> = self
            .channels
            .values()
            .filter(|c| c.guild_id == Some(guild_id) && !keep.contains(&c.id))
            .map(|c| c.id)
            .collect();
        for id in gone {
            self.denied_channel_access.remove(&id);
            self.channels.remove(&id);
            if drop_read_states {
                self.read_states.remove(&id);
            }
            if self.is_unavailable_channel(id) {
                self.messages.discard_channel_history(id);
            } else {
                self.messages.remove_channel(id);
            }
            self.typing.remove(&id);
        }
    }

    pub(in crate::state) fn apply_guild_create(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        match self.insert_guild_payload(d) {
            Some((guild_id, true)) => {
                let deleted_entry = self.deleted_guild_settings_version.remove(&guild_id);
                let was_deleted = deleted_entry.is_some();
                let del_ver = deleted_entry.flatten();
                out.push(StateChange::GuildUpserted { guild_id });
                let pending_ver = if let Some(pending) = self.pending_guild_settings.remove(&guild_id) {
                    let pv = pending.get("version").and_then(Value::as_i64);
                    self.apply_user_guild_settings_update(&pending, out);
                    pv
                } else {
                    None
                };
                if was_deleted && pending_ver != Some(1) {
                    self.pending_rejoin_unverified_guilds.insert(guild_id);
                }
                if was_deleted
                    && let Some(floor) = match (del_ver, pending_ver.filter(|&v| v > 1)) {
                        (Some(a), Some(b)) => Some(a.min(b).max(2)),
                        (Some(a), None) => Some(a.max(2)),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    }
                {
                    self.rejoin_pre_leave_floor.insert(guild_id, floor);
                }
            }
            Some((guild_id, false)) => {
                let deleted_entry = self.deleted_guild_settings_version.remove(&guild_id);
                let was_deleted = deleted_entry.is_some();
                let del_ver = deleted_entry.flatten();
                out.push(StateChange::GuildRemoved { guild_id, unavailable: true });
                let pending_ver = if let Some(pending) = self.pending_guild_settings.remove(&guild_id) {
                    let pv = pending.get("version").and_then(Value::as_i64);
                    self.apply_user_guild_settings_update(&pending, out);
                    pv
                } else {
                    None
                };
                if was_deleted && pending_ver != Some(1) {
                    self.pending_rejoin_unverified_guilds.insert(guild_id);
                }
                if was_deleted
                    && let Some(floor) = match (del_ver, pending_ver.filter(|&v| v > 1)) {
                        (Some(a), Some(b)) => Some(a.min(b).max(2)),
                        (Some(a), None) => Some(a.max(2)),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    }
                {
                    self.rejoin_pre_leave_floor.insert(guild_id, floor);
                }
            }
            None => tracing::debug!("GUILD_CREATE without id"),
        }
    }

    /// GUILD_UPDATE carries the flat wire `Guild`. Roles are kept; the
    /// role events maintain them.
    pub(in crate::state) fn apply_guild_update(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(id) = id_field(d, "id") else { return };
        let Some(props) = parse::<GuildProperties>(d, "GUILD_UPDATE") else { return };
        let Some(guild) = self.guilds.get_mut(&id) else { return };
        let owner_changed = guild.owner_id != props.owner_id;
        guild.default_message_notifications = props.default_message_notifications;
        guild.verification_level = props.verification_level;
        guild.explicit_content_filter = props.explicit_content_filter;
        guild.large_feature = props.large_feature();
        guild.member_dms_disabled = props.has_feature("MEMBER_DMS_DISABLED");
        guild.invites_disabled = props.has_feature("INVITES_DISABLED");
        guild.text_channel_flexible_names = props.has_feature("TEXT_CHANNEL_FLEXIBLE_NAMES");
        guild.hide_owner_crown = props.has_feature("HIDE_OWNER_CROWN");
        guild.has_banner_feature = props.has_feature("BANNER");
        guild.has_invite_splash_feature = props.has_feature("INVITE_SPLASH");
        guild.detached_banner = props.has_feature("DETACHED_BANNER");
        guild.clone_emoji_allowed = props.has_feature("CLONE_EMOJI_ENABLED");
        guild.clone_sticker_allowed = props.has_feature("CLONE_STICKER_ENABLED");
        guild.unlimited_emoji = props.has_feature("UNLIMITED_EMOJI");
        guild.system_channel_id = props.system_channel_id;
        guild.system_channel_flags = props.system_channel_flags;
        guild.afk_channel_id = props.afk_channel_id;
        if let Some(timeout) = props.afk_timeout {
            guild.afk_timeout = timeout;
        }
        guild.max_voice_bitrate = props.max_voice_bitrate();
        if props.has_feature("VOICE_E2EE") {
            self.voice_e2ee_guilds.insert(id);
        } else {
            self.voice_e2ee_guilds.remove(&id);
        }
        guild.features = props.features;
        guild.message_history_cutoff = props.message_history_cutoff;
        guild.name = props.name;
        guild.icon = props.icon;
        guild.banner = props.banner;
        guild.splash = props.splash;
        guild.embed_splash = props.embed_splash;
        guild.splash_card_alignment = props.splash_card_alignment;
        guild.owner_id = props.owner_id;
        if props.mfa_level.is_some() {
            guild.mfa_level = props.mfa_level;
        }
        if let Some(n) = d.get("online_count").and_then(Value::as_u64) {
            self.guild_online_counts.insert(id, n);
        }
        if let Some(n) = d.get("member_count").and_then(Value::as_u64) {
            guild.member_count = Some(n);
        }
        out.push(StateChange::GuildUpserted { guild_id: id });
        if owner_changed {
            out.push(StateChange::PermissionsChanged { guild_id: id });
        }
    }

    pub(in crate::state) fn apply_guild_delete(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(id) = id_field(d, "id") else { return };
        let unavailable = d.get("unavailable").and_then(Value::as_bool).unwrap_or(false);
        if unavailable {
            self.set_guild_unavailable(id);
        } else {
            self.remove_guild_data(id, true);
            self.unavailable_guilds.remove(&id);
            self.forget_unavailable_channels(id, &BTreeSet::new());
        }
        out.push(StateChange::GuildRemoved { guild_id: id, unavailable });
    }

    pub(in crate::state) fn apply_role_upsert(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(guild_id) = id_field(d, "guild_id") else { return };
        let Some(role) = d.get("role").and_then(|r| parse::<Role>(r, "role")) else { return };
        let Some(guild) = self.guilds.get_mut(&guild_id) else { return };
        guild.roles.insert(role.id, role);
        out.push(StateChange::PermissionsChanged { guild_id });
    }

    pub(in crate::state) fn apply_role_bulk(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(guild_id) = id_field(d, "guild_id") else { return };
        let roles = parse_list::<Role>(d.get("roles"), "roles");
        let Some(guild) = self.guilds.get_mut(&guild_id) else { return };
        if roles.is_empty() {
            return;
        }
        for role in roles {
            guild.roles.insert(role.id, role);
        }
        out.push(StateChange::PermissionsChanged { guild_id });
    }

    pub(in crate::state) fn apply_role_delete(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(guild_id) = id_field(d, "guild_id") else { return };
        let Some(role_id) = id_field(d, "role_id") else { return };
        let Some(guild) = self.guilds.get_mut(&guild_id) else { return };
        guild.roles.remove(&role_id);
        // TS GuildMembers.handleGuildRoleDelete drops the role from members.
        if let Some(members) = self.members.get_mut(&guild_id) {
            for m in members.values_mut() {
                m.roles.retain(|r| *r != role_id);
            }
        }
        out.push(StateChange::PermissionsChanged { guild_id });
    }
}
