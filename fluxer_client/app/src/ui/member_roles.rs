//! Member role assignment shared by the member context menu "Roles" submenu and the
//! profile popout `+` checklist (official `ManageRolesMenuItem` / `ManageRolesMenuContent`).

use fluxer_client_core::state::{ClientState, Snowflake};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{Context, Div, Hsla, Role, div, prelude::*, px, rgb};

use crate::backend::access::AccessChange;
use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleRow {
    pub id: Snowflake,
    pub name: String,
    pub color: Option<u32>,
    pub checked: bool,
    /// The viewer may toggle this role (MANAGE_ROLES and a role above it).
    pub toggleable: bool,
}

/// Rows for `user` in `guild`: every role but `@everyone` by position (high first) for a
/// role manager, otherwise only the roles the member already holds, read-only.
pub fn role_rows(state: &ClientState, guild: Snowflake, user: Snowflake) -> Vec<RoleRow> {
    let (Some(guild_info), Some(member)) = (
        state.guilds.get(&guild),
        state.members.get(&guild).and_then(|members| members.get(&user)),
    ) else {
        return Vec::new();
    };
    let manager = state.can_manage_guild_roles(guild);
    let mut roles: Vec<_> = guild_info.roles.values().filter(|role| role.id != guild).collect();
    roles.sort_by(|a, b| b.position.cmp(&a.position).then(a.id.cmp(&b.id)));
    roles
        .into_iter()
        .filter(|role| manager || member.roles.contains(&role.id))
        .map(|role| RoleRow {
            id: role.id,
            name: role.name.clone(),
            color: u32::try_from(role.color).ok().filter(|&color| color != 0),
            checked: member.roles.contains(&role.id),
            toggleable: state.can_manage_role(guild, role.id),
        })
        .collect()
}

/// Whether the member context menu shows "Roles" (official `hasVisibleRoles`).
pub fn has_visible_roles(state: &ClientState, guild: Snowflake, user: Snowflake) -> bool {
    !role_rows(state, guild, user).is_empty()
}

impl ClientView {
    pub(crate) fn set_member_role(&mut self, guild: Snowflake, user: Snowflake, role: Snowflake, add: bool, cx: &mut Context<Self>) {
        // The cached server profile lists the old roles; drop it so the card follows live state.
        self.profile_cache.remove(&(user, Some(guild)));
        self.start_access_change(AccessChange::SetMemberRole { guild, user, role, add }, cx);
    }
}

/// Checklist body: one row per role; toggleable rows call `set_member_role`.
pub fn render_role_rows(
    rows: &[RoleRow],
    guild: Snowflake,
    user: Snowflake,
    id_prefix: &'static str,
    theme: &Theme,
    hover_bg: Hsla,
    cx: &mut Context<ClientView>,
) -> Div {
    div().flex().flex_col().children(rows.iter().map(|row| {
        let id = row.id;
        let add = !row.checked;
        let dot = row.color.map(|color| rgb(color).into()).unwrap_or(theme.muted_foreground);
        let item = div()
            .id(gpui_kit::SharedString::from(format!("{id_prefix}-{}", row.id)))
            .debug_selector({
                let selector = format!("{id_prefix}-{}", row.id);
                move || selector.clone()
            })
            .role(Role::Button)
            .flx_text("member-role-row", format!("{}{}", if row.checked { "[x] " } else { "[ ] " }, row.name))
            .min_h(px(32.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .line_height(px(18.))
            .when(row.toggleable, |item| {
                item.cursor_pointer().hover(move |s| s.bg(hover_bg)).on_click(
                    cx.listener(move |view, _, _, cx| view.set_member_role(guild, user, id, add, cx)),
                )
            })
            .when(!row.toggleable, |item| item.opacity(0.6))
            .child(div().size(px(12.)).flex_none().rounded_full().bg(dot))
            .child(div().flex_1().min_w_0().truncate().text_color(theme.foreground).child(row.name.clone()));
        item.child(div().size(px(16.)).flex_none().when(row.checked, |slot| {
            slot.child(Icon::new(AppIcon::Check).with_size(px(16.)).text_color(theme.foreground))
        }))
    }))
}

#[cfg(test)]
mod tests {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::state::bits;
    use serde_json::json;

    use super::*;

    const ME: u64 = 100;
    const TARGET: u64 = 200;
    const GUILD: u64 = 1;

    fn state(my_permissions: u64, my_roles: &[u64], owner: u64) -> ClientState {
        let mut state = ClientState::new();
        let ids = |ids: &[u64]| ids.iter().map(u64::to_string).collect::<Vec<_>>();
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s",
                "user": { "id": ME.to_string(), "username": "me" },
                "guilds": [{
                    "id": GUILD.to_string(),
                    "properties": { "name": "G", "owner_id": owner.to_string() },
                    "roles": [
                        { "id": "1", "name": "@everyone", "position": 0, "permissions": "0" },
                        { "id": "10", "name": "mod", "position": 5, "color": 255, "permissions": my_permissions.to_string() },
                        { "id": "11", "name": "low", "position": 1, "permissions": "0" },
                        { "id": "12", "name": "high", "position": 9, "permissions": "0" }
                    ],
                    "channels": [],
                    "members": [
                        { "user": { "id": ME.to_string(), "username": "me" }, "roles": ids(my_roles) },
                        { "user": { "id": TARGET.to_string(), "username": "t" }, "roles": ids(&[11]) }
                    ]
                }],
                "private_channels": []
            }),
        });
        state
    }

    fn summary(rows: &[RoleRow]) -> Vec<(u64, bool, bool)> {
        rows.iter().map(|row| (row.id.0, row.checked, row.toggleable)).collect()
    }

    #[test]
    fn manager_sees_every_role_and_only_toggles_roles_below_their_own() {
        let rows = role_rows(&state(bits::MANAGE_ROLES, &[10], 999), Snowflake(GUILD), Snowflake(TARGET));
        // Sorted by position (high first); `high` (9) is above the viewer's `mod` (5).
        assert_eq!(summary(&rows), [(12, false, false), (10, false, false), (11, true, true)]);
        assert_eq!(rows[1].color, Some(255));
    }

    #[test]
    fn owner_toggles_everything() {
        let rows = role_rows(&state(0, &[], ME), Snowflake(GUILD), Snowflake(TARGET));
        assert_eq!(summary(&rows), [(12, false, true), (10, false, true), (11, true, true)]);
    }

    #[test]
    fn non_manager_gets_a_read_only_list_of_the_members_roles() {
        let state = state(0, &[10], 999);
        let rows = role_rows(&state, Snowflake(GUILD), Snowflake(TARGET));
        assert_eq!(summary(&rows), [(11, true, false)]);
        assert!(has_visible_roles(&state, Snowflake(GUILD), Snowflake(TARGET)));
        assert!(!has_visible_roles(&state, Snowflake(GUILD), Snowflake(ME + 1)));
    }
}
