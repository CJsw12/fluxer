//! Shared user avatar renderer (`StatusAwareAvatar.tsx` / `BaseAvatar.tsx`):
//! loads `avatar_url` when available, falls back to the deterministic Fluxer
//! default avatar asset for `user_id` (or an initials circle), and optionally
//! places a presence status indicator dot at the bottom-right corner.

use std::sync::{Arc, OnceLock};

use fluxer_client_core::state::{Snowflake, Status};
use gpui_kit::component::{Icon, tooltip::Tooltip};
use gpui_kit::{
    AnyElement, FontWeight, Hsla, Image, ImageFormat, ObjectFit, SharedString, StyledImage as _, div, img,
    prelude::*, px, rgb,
};

use crate::format::{DEFAULT_AVATAR_COLORS, default_avatar_index, initials};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::{l10n, member_list::status_label};

/// Input specification for [`render_avatar`].
#[derive(Debug, Clone)]
pub struct AvatarSpec {
    pub user_id: Snowflake,
    pub avatar_url: Option<SharedString>,
    pub display_name: SharedString,
    pub size: f32,
    pub status: Option<Status>,
    pub status_border_bg: Option<Hsla>,
}

/// Renders a circular user avatar with optional bottom-right presence dot.
pub fn render_avatar(spec: AvatarSpec, theme: &Theme) -> AnyElement {
    render_avatar_tagged(spec, theme, &[])
}

/// [`render_avatar`] whose picture box (equal to the official `BaseAvatar` image box) carries
/// the given parity-probe tags.
pub fn render_avatar_tagged(spec: AvatarSpec, theme: &Theme, flx_tags: &'static [&'static str]) -> AnyElement {
    render_avatar_inner(spec, theme, flx_tags, false, false)
}

pub fn render_clickable_avatar_tagged(spec: AvatarSpec, theme: &Theme, flx_tags: &'static [&'static str]) -> AnyElement {
    render_avatar_inner(spec, theme, flx_tags, true, false)
}

pub fn render_group_dm_avatar(spec: AvatarSpec, theme: &Theme) -> AnyElement {
    render_avatar_inner(spec, theme, &[], false, true)
}

fn render_avatar_inner(
    spec: AvatarSpec,
    theme: &Theme,
    flx_tags: &'static [&'static str],
    clickable: bool,
    group_dm: bool,
) -> AnyElement {
    let tag = |d: gpui_kit::Div| flx_tags.iter().fold(d, |d, f| d.flx(f));
    let size = spec.size.max(12.);
    let default_index = default_avatar_index(spec.user_id);
    let user_initials: SharedString = initials(&spec.display_name).into();
    let color = default_avatar_color(default_index);
    let text_color = theme.on_fill;
    let font_px = (size * 0.4).clamp(10., 28.);

    let icon_size = (size * 0.55).round();
    let circle = move || {
        let mut base = div()
            .size(px(size))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(color)
            .text_color(text_color);
        if group_dm {
            base = base
                .debug_selector(|| "group-dm-default-icon".to_owned())
                .child(Icon::new(AppIcon::UsersThreeFill).size(px(icon_size)).text_color(text_color));
        } else {
            base = base
                .text_size(px(font_px))
                .font_weight(FontWeight::SEMIBOLD)
                .child(user_initials.clone());
        }
        base.into_any_element()
    };

    let default_image = default_avatar(default_index);
    let fallback = {
        let circle = circle.clone();
        move || {
            if group_dm {
                return circle();
            }
            match default_image.clone() {
                Some(image) => img(image).size(px(size)).rounded_full().object_fit(ObjectFit::Cover).into_any_element(),
                None => circle(),
            }
        }
    };

    let picture = match spec.avatar_url.filter(|url| !url.is_empty()) {
        Some(url) => tag(div()
            .size(px(size))
            .flex_none()
            .rounded_full()
            .overflow_hidden()
            .debug_selector(|| "avatar-image".to_owned()))
            .child(
                img(url)
                    .size(px(size))
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
                    .with_loading(circle)
                    .with_fallback(fallback),
            )
            .into_any_element(),
        None => tag(div()
            .size(px(size))
            .flex_none()
            .rounded_full()
            .overflow_hidden()
            .debug_selector(|| "avatar-default".to_owned()))
            .child(fallback())
            .into_any_element(),
    };

    if spec.status.is_none() && !clickable {
        return picture;
    }

    let mut avatar = div()
        .id(("avatar-container", spec.user_id.0))
        .relative()
        .flex_none()
        .size(px(size))
        .child(picture);
    if clickable {
        let mut shade = theme.popover_shadow;
        shade.a = 0.4;
        avatar = avatar
            .group("clickable-avatar")
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .flx("ui.base-avatar.hover-overlay")
                    .group_hover("clickable-avatar", |s| s.bg(shade)),
            );
    }
    let Some(status) = spec.status else {
        return avatar.into_any_element();
    };
    let (dot_size, cut_r, center) = status_geometry(size);
    let border_bg = spec.status_border_bg.unwrap_or(theme.background);
    let status_tip = match status {
        Status::Invisible if group_dm => status_label(Status::Offline),
        _ => status_label(status),
    };
    let status_tip = if status_tip.is_empty() { l10n::tr("Avatar") } else { status_tip };
    // Official masks cut a `cut_r` hole around the indicator; the ring approximates it.
    let dot = div()
        .debug_selector(|| "avatar-status-dot".to_owned())
        .absolute()
        .left(px(center - cut_r))
        .top(px(center - cut_r))
        .size(px(cut_r * 2.))
        .rounded_full()
        .bg(border_bg)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id(("avatar-status-tooltip", spec.user_id.0))
                .size(px(dot_size))
                .flex_none()
                .when(group_dm, |d| d.flx("app.group-dm-avatar.render-group-status-dot.tooltip"))
                .when(!group_dm, |d| d.flx("ui.base-avatar.tooltip"))
                .tooltip(move |window, cx| Tooltip::new(status_tip.clone()).build(window, cx))
                .when(!flx_tags.is_empty(), |d| {
                    d.flx("ui.base-avatar.status-indicator-svg.svg").flx("ui.base-avatar.status-indicator-svg.rect")
                })
                .child(super::status_indicator::themed(status, dot_size, theme)),
        );

    avatar.child(dot).into_any_element()
}

/// `(status size, cutout radius, cutout centre)` from `GenerateAvatarMasks.ts` `STATUS_CONFIG`,
/// interpolated between neighbouring sizes and scaled past the largest one.
pub(crate) fn status_geometry(avatar: f32) -> (f32, f32, f32) {
    const TABLE: [(f32, f32, f32, f32); 11] = [
        (16., 10., 5., 13.),
        (20., 10., 6., 17.),
        (24., 10., 7., 20.),
        (32., 10., 8., 27.),
        (36., 10., 8., 30.),
        (40., 12., 9., 34.),
        (44., 14., 10., 38.),
        (48., 14., 10., 42.),
        (56., 16., 11., 49.),
        (80., 16., 16. / 2. + 16. * 0.2, 68.),
        (120., 24., 24. / 2. + 24. * 0.2, 100.),
    ];
    let first = TABLE[0];
    let last = TABLE[TABLE.len() - 1];
    if avatar <= first.0 {
        return (first.1, first.2, first.3);
    }
    if avatar >= last.0 {
        let k = avatar / last.0;
        return (last.1 * k, last.2 * k, last.3 * k);
    }
    for w in TABLE.windows(2) {
        let (lo, hi) = (w[0], w[1]);
        if avatar <= hi.0 {
            let t = (avatar - lo.0) / (hi.0 - lo.0);
            let l = |a: f32, b: f32| a + (b - a) * t;
            return (l(lo.1, hi.1), l(lo.2, hi.2), l(lo.3, hi.3));
        }
    }
    (last.1, last.2, last.3)
}

fn default_avatar_color(index: usize) -> Hsla {
    rgb(DEFAULT_AVATAR_COLORS.get(index).copied().unwrap_or(DEFAULT_AVATAR_COLORS[0])).into()
}

/// The web client's default avatars (`fluxer_app/src/media/images/avatars`),
/// decoded once.
fn default_avatar(index: usize) -> Option<Arc<Image>> {
    static IMAGES: OnceLock<Vec<Arc<Image>>> = OnceLock::new();
    const PNGS: [&[u8]; 6] = [
        include_bytes!("../../assets/avatars/0.png"),
        include_bytes!("../../assets/avatars/1.png"),
        include_bytes!("../../assets/avatars/2.png"),
        include_bytes!("../../assets/avatars/3.png"),
        include_bytes!("../../assets/avatars/4.png"),
        include_bytes!("../../assets/avatars/5.png"),
    ];
    IMAGES
        .get_or_init(|| PNGS.iter().map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec()))).collect())
        .get(index)
        .cloned()
}

#[cfg(test)]
mod tests {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::{ClientIdentity, Endpoints, MessageSearchOutcome, MessageSearchPage, RestClient, RestConfig};
    use fluxer_client_core::state::{LoadMode, Message, Snowflake, Status, bits};
    use gpui_kit::{Context, Render, TestAppContext, VisualTestContext, Window, div};
    use serde_json::json;

    use super::*;
    use crate::backend::{Backend, UiEvent};
    use crate::client_view::ClientView;
    use crate::view_model::Place;

    struct AvatarHost {
        spec: AvatarSpec,
    }

    impl Render for AvatarHost {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = Theme::current(cx);
            div().p_4().child(render_avatar(self.spec.clone(), &theme))
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    #[gpui_kit::test]
    fn renders_image_when_avatar_url_present_and_default_when_absent(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, vcx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| AvatarHost {
                spec: AvatarSpec {
                    user_id: Snowflake(42),
                    avatar_url: Some("https://media.example/avatars/42/abc.webp?size=80".into()),
                    display_name: "Alice".into(),
                    size: 40.,
                    status: Some(Status::Online),
                    status_border_bg: None,
                },
            });
            gpui_kit::base::Root::new(host, window, cx)
        });
        draw(vcx);
        assert!(vcx.debug_bounds("avatar-image").is_some(), "avatar_url renders image element");
        assert!(vcx.debug_bounds("avatar-status-dot").is_some(), "status renders status dot");
        assert!(vcx.debug_bounds("avatar-default").is_none());

        let (_, vcx2) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| AvatarHost {
                spec: AvatarSpec {
                    user_id: Snowflake(43),
                    avatar_url: None,
                    display_name: "Bob".into(),
                    size: 32.,
                    status: None,
                    status_border_bg: None,
                },
            });
            gpui_kit::base::Root::new(host, window, cx)
        });
        draw(vcx2);
        assert!(vcx2.debug_bounds("avatar-default").is_some(), "missing url renders default fallback");
        assert!(vcx2.debug_bounds("avatar-image").is_none());
        assert!(vcx2.debug_bounds("avatar-status-dot").is_none());
    }

    #[gpui_kit::test]
    fn group_dm_avatar_renders_group_icon_when_no_custom_icon(cx: &mut TestAppContext) {
        struct GroupHost;
        impl Render for GroupHost {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = Theme::current(cx);
                render_group_dm_avatar(
                    AvatarSpec {
                        user_id: Snowflake(77),
                        avatar_url: None,
                        display_name: "Friends".into(),
                        size: 32.,
                        status: None,
                        status_border_bg: None,
                    },
                    &theme,
                )
            }
        }
        cx.update(gpui_kit::init);
        let (_, vcx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| GroupHost);
            gpui_kit::base::Root::new(host, window, cx)
        });
        draw(vcx);
        assert!(vcx.debug_bounds("group-dm-default-icon").is_some());
        assert_eq!(
            crate::view_model::channel_icon_url("https://media.example", Snowflake(99), Some("abc")),
            Some("https://media.example/channel-icons/99/abc.webp?size=80".to_owned())
        );
        assert_eq!(
            crate::view_model::channel_icon_url("https://media.example", Snowflake(99), None),
            None
        );
    }

    #[gpui_kit::test]
    fn avatar_urls_render_across_dm_row_dm_banner_settings_search_and_members(cx: &mut TestAppContext) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        let endpoints = Endpoints {
            api_code_version: 1,
            api: "https://fluxer.invalid/api".to_owned(),
            gateway: "wss://fluxer.invalid/gateway".to_owned(),
            media: Some("https://media.example".to_owned()),
            static_cdn: None,
            upload_relay: None,
            invite: None,
            webapp: None,
            discovery_url: "https://fluxer.invalid/.well-known/fluxer".to_owned(),
            document: json!({}),
        };
        let rest = Arc::new(RestClient::new(RestConfig::new(&endpoints, ClientIdentity::default())).expect("rest"));
        let (mut backend, events) = Backend::new(rt.handle().clone(), rest, None);
        backend.set_media_for_test(Some("https://media.example".to_owned()));
        let perms = (bits::VIEW_CHANNEL | bits::SEND_MESSAGES | bits::READ_MESSAGE_HISTORY).to_string();
        {
            let mut state = backend.state();
            state.apply(&Dispatch {
                t: "READY".to_owned(),
                s: 1,
                d: json!({
                    "session_id": "s1",
                    "user": { "id": "100", "username": "me", "global_name": "Me", "avatar": "mehash" },
                    "guilds": [{
                        "id": "1",
                        "properties": { "name": "Guild", "owner_id": "100" },
                        "roles": [{ "id": "1", "name": "@everyone", "permissions": perms }],
                        "channels": [{ "id": "11", "type": 0, "name": "general", "position": 0 }],
                        "members": [
                            { "user": { "id": "100", "username": "me", "avatar": "mehash" }, "roles": [] },
                            { "user": { "id": "201", "username": "alice", "global_name": "Alice", "avatar": "alicehash" }, "roles": [] }
                        ]
                    }],
                    "private_channels": [{
                        "id": "30",
                        "type": 1,
                        "recipients": [{ "id": "201", "username": "alice", "global_name": "Alice", "avatar": "alicehash" }]
                    }],
                    "read_states": []
                }),
            });
            state.apply(&Dispatch {
                t: "GUILD_MEMBER_LIST_UPDATE".to_owned(),
                s: 2,
                d: json!({
                    "guild_id": "1",
                    "id": "everyone",
                    "channel_id": "11",
                    "member_count": 1,
                    "online_count": 1,
                    "groups": [{ "id": "online", "count": 1 }],
                    "ops": [{
                        "op": "SYNC",
                        "range": [0, 1],
                        "items": [
                            { "group": { "id": "online", "count": 1 } },
                            { "member": {
                                "user": { "id": "201", "username": "alice", "global_name": "Alice", "avatar": "alicehash" },
                                "roles": [],
                                "presence": { "status": "online" }
                            } }
                        ]
                    }]
                }),
            });
            state.messages.load(Snowflake(30), Vec::new(), LoadMode::Replace);
        }

        cx.update(gpui_kit::init);
        cx.update(crate::shortcuts::bind_keys);
        let mut content = None;
        let (_, vcx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ClientView::new(backend, events, window, cx));
            content = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = content.expect("view");

        // 1. DM row + empty DM welcome banner both render avatar image
        view.update(vcx, |v, cx| {
            v.select_place(Place::Home, cx);
            v.select_channel(Snowflake(30), cx);
        });
        vcx.run_until_parked();
        draw(vcx);
        view.read_with(vcx, |v, _| {
            let dm = v.channels.iter().find(|c| c.id == Snowflake(30)).expect("dm channel");
            assert_eq!(dm.dm_user_id, Some(Snowflake(201)));
            assert_eq!(
                dm.dm_avatar_url.as_deref(),
                Some("https://media.example/avatars/201/alicehash.webp?size=80")
            );
        });
        assert!(vcx.debug_bounds("dm-row-avatar").is_some(), "DM row renders shared avatar");
        assert!(vcx.debug_bounds("dm-banner-avatar").is_some(), "DM welcome banner renders shared avatar");
        assert!(vcx.debug_bounds("avatar-image").is_some(), "avatar image rendered for DM");

        // 2. Settings sidebar profile renders avatar image
        view.update_in(vcx, |v, window, cx| v.open_settings(window, cx));
        vcx.run_until_parked();
        draw(vcx);
        assert!(vcx.debug_bounds("settings-profile-avatar").is_some(), "settings profile renders shared avatar");
        assert!(vcx.debug_bounds("avatar-image").is_some(), "settings profile avatar image rendered");
        view.update_in(vcx, |v, window, cx| v.close_overlay(window, cx));
        vcx.run_until_parked();

        // 3. Guild member list renders member avatar image
        view.update(vcx, |v, cx| v.select_place(Place::Guild(Snowflake(1)), cx));
        vcx.run_until_parked();
        draw(vcx);
        assert!(vcx.debug_bounds("member-panel").is_some());
        assert!(vcx.debug_bounds("member-row-1").is_some());
        assert!(vcx.debug_bounds("avatar-image").is_some(), "member list avatar image rendered");

        // 4. Search result renders author avatar image
        view.update_in(vcx, |v, window, cx| {
            v.open_search(window, cx);
            if let Some(panel) = &v.search {
                panel.input.update(cx, |s, cx| s.set_value("hello", window, cx));
            }
            v.search_submit(cx);
        });
        vcx.run_until_parked();
        let seq = view.read_with(vcx, |v, _| v.search.as_ref().map(|s| s.request_seq)).unwrap();
        let msg: Message = serde_json::from_value(json!({
            "id": "555",
            "channel_id": "11",
            "guild_id": "1",
            "author": { "id": "201", "username": "alice", "global_name": "Alice", "avatar": "alicehash" },
            "content": "hello world",
            "timestamp": "2026-11-18T10:20:30.000000+00:00"
        }))
        .expect("msg");
        view.update(vcx, |v, cx| {
            v.handle_events(
                vec![UiEvent::SearchLoaded {
                    seq,
                    result: Ok(MessageSearchOutcome::Results(MessageSearchPage {
                        messages: vec![msg],
                        channels: Vec::new(),
                        threads: Vec::new(),
                        total: 1,
                        hits_per_page: 25,
                        page: 1,
                        cursor: None,
                    })),
                }],
                cx,
            );
        });
        vcx.run_until_parked();
        draw(vcx);
        view.read_with(vcx, |v, _| {
            let hit = &v.search.as_ref().unwrap().hits[0];
            assert_eq!(
                hit.avatar_url.as_deref(),
                Some("https://media.example/avatars/201/alicehash.webp?size=80")
            );
        });
        assert!(vcx.debug_bounds("search-hit-avatar").is_some(), "search hit renders shared avatar");
        assert!(vcx.debug_bounds("avatar-image").is_some(), "search hit avatar image rendered");

        drop(rt);
    }
}
