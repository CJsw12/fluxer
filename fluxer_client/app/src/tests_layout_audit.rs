//! Headless GPUI layout & geometry invariant tests (`parity_probe::test_capture`).
//!
//! Verifies required controls, non-zero bounds, clip visibility, viewport containment,
//! and directional ordering across viewports (1280x800 and 1024x700) without screenshots.

use fluxer_client_core::state::Snowflake;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, point, px, size};

use crate::client_view::ClientView;
use crate::parity_probe::{Entry, test_capture};
use crate::tests::{backend_with_fixture, draw, open_client, runtime};
use crate::ui::emoji_picker::sections::PickerTarget;
use crate::ui::settings::SettingsTab;
use crate::view_model::Place;

const GUILD: Snowflake = Snowflake(1);

fn open_guild_client(cx: &mut TestAppContext) -> (tokio::runtime::Runtime, Entity<ClientView>, &mut VisualTestContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    view.update(cx, |v, cx| v.select_place(Place::Guild(GUILD), cx));
    cx.run_until_parked();
    draw(cx);
    (rt, view, cx)
}

fn capture_at(cx: &mut VisualTestContext, width: f32, height: f32) -> Vec<Entry> {
    cx.simulate_resize(size(px(width), px(height)));
    cx.run_until_parked();
    let (_, entries) = test_capture(|| draw(cx));
    entries
}

fn require_visible<'a>(entries: &'a [Entry], flx_needle: &str, min_vis: f32, ctx: &str) -> &'a Entry {
    let hit = entries
        .iter()
        .find(|e| e.flx == flx_needle)
        .or_else(|| entries.iter().find(|e| e.flx.contains(flx_needle)))
        .unwrap_or_else(|| panic!("[{ctx}] missing required element `{flx_needle}`"));
    assert!(
        hit.w.is_finite() && hit.h.is_finite() && hit.w > 0.0 && hit.h > 0.0,
        "[{ctx}] element `{}` collapsed to {}x{}",
        hit.flx,
        hit.w,
        hit.h
    );
    let vis = hit.visible_fraction();
    assert!(
        vis >= min_vis,
        "[{ctx}] element `{}` clipped (visible={vis:.2} < {min_vis:.2}, rect=({:.1},{:.1},{:.1}x{:.1}))",
        hit.flx,
        hit.x,
        hit.y,
        hit.w,
        hit.h
    );
    hit
}

fn assert_inside_viewport(e: &Entry, vw: f32, vh: f32, ctx: &str) {
    assert!(
        e.x >= -1.0 && e.y >= -1.0 && e.right() <= vw + 1.0 && e.bottom() <= vh + 1.0,
        "[{ctx}] element `{}` overflows {vw}x{vh} viewport: ({:.1},{:.1})..({:.1},{:.1})",
        e.flx,
        e.x,
        e.y,
        e.right(),
        e.bottom()
    );
}

#[gpui_kit::test]
fn layout_audit_main_chat_shell_invariants(cx: &mut TestAppContext) {
    let (_rt, _view, cx) = open_guild_client(cx);
    for (vw, vh) in [(1280.0_f32, 800.0_f32), (1024.0_f32, 700.0_f32)] {
        let label = format!("main_chat@{vw}x{vh}");
        let entries = capture_at(cx, vw, vh);
        let rail = require_visible(&entries, "app.guilds-layout.guild-list.guild-list-scroller-wrapper", 0.85, &label);
        let sidebar = require_visible(&entries, "app.guild-sidebar.guild-navbar", 0.85, &label);
        let user_area = require_visible(&entries, "app.user-area.user-area-inner.user-area-container", 0.85, &label);
        let header = require_visible(&entries, "channel.channel-header.header-wrapper", 0.85, &label);
        let messages = require_visible(&entries, "channel.channel-chat-layout.messages-area", 0.85, &label);
        let composer = require_visible(&entries, "channel.channel-chat-layout.textarea-area", 0.85, &label);

        assert_inside_viewport(header, vw, vh, &label);
        assert_inside_viewport(user_area, vw, vh, &label);
        assert_inside_viewport(composer, vw, vh, &label);

        assert!(rail.right() <= sidebar.x + 4.0, "[{label}] guild rail overlaps sidebar");
        assert!(sidebar.right() <= header.x + 4.0, "[{label}] sidebar overlaps header");
        assert!(header.bottom() <= messages.y + 4.0, "[{label}] header overlaps messages");
        assert!(messages.bottom() <= composer.y + 4.0, "[{label}] messages overlap composer");
        assert!(messages.w >= 300.0, "[{label}] messages area too narrow: {}", messages.w);
    }
}

#[gpui_kit::test]
fn layout_audit_settings_tabs_invariants(cx: &mut TestAppContext) {
    let (_rt, view, cx) = open_guild_client(cx);
    view.update_in(cx, |v, window, cx| v.open_settings(window, cx));
    cx.run_until_parked();

    for tab in [
        SettingsTab::Account,
        SettingsTab::PrivacySafety,
        SettingsTab::Appearance,
        SettingsTab::VoiceVideo,
        SettingsTab::Notifications,
    ] {
        view.update(cx, |v, cx| v.select_settings_tab(tab, cx));
        cx.run_until_parked();
        for (vw, vh) in [(1280.0_f32, 800.0_f32), (1024.0_f32, 700.0_f32)] {
            let label = format!("settings_{tab:?}@{vw}x{vh}");
            let entries = capture_at(cx, vw, vh);
            let modal = require_visible(&entries, "app.settings-modal-layout.settings-modal-container.container", 0.9, &label);
            let sidebar = require_visible(&entries, "app.settings-modal-layout.settings-modal-desktop-sidebar.desktop-sidebar", 0.85, &label);
            let content = require_visible(&entries, "app.settings-modal-layout.settings-modal-desktop-content-component.desktop-content", 0.85, &label);
            let close = require_visible(&entries, "app.settings-modal-header.button.close", 0.9, &label);

            assert_inside_viewport(modal, vw, vh, &label);
            assert_inside_viewport(close, vw, vh, &label);
            assert!(sidebar.right() <= content.x + 4.0, "[{label}] settings sidebar overlaps content");
            assert!(content.w >= 400.0, "[{label}] settings content too narrow: {}", content.w);

            if tab == SettingsTab::VoiceVideo {
                // Scrollable lower section: require >0% visible at 700px height and >=50% at 800px.
                let min_vis = if vh >= 800.0 { 0.5 } else { 0.25 };
                let radio_group = require_visible(&entries, "user.voice-tab.radio-group.voice-processing-mode-change", min_vis, &label);
                assert!(radio_group.w >= 300.0 && radio_group.h >= 120.0, "[{label}] voice radio group collapsed: {}x{}", radio_group.w, radio_group.h);
            }
        }
    }
}

#[gpui_kit::test]
fn layout_audit_profile_popout_golden_invariants(cx: &mut TestAppContext) {
    let rt = runtime();
    let (view, cx, _frames) = crate::ui::member_list::headless_tests::open(cx, &rt);
    for (vw, vh, first, selector) in [
        (1280.0_f32, 800.0_f32, 0, "member-row-1"),
        (1024.0_f32, 700.0_f32, 20, "member-row-21"),
    ] {
        let label = format!("profile_popout@{vw}x{vh}");
        cx.simulate_resize(size(px(vw), px(vh)));
        cx.run_until_parked();
        let scroll = view.read_with(cx, |v, _| v.member_scroll.clone());
        scroll.scroll_to_item(first, gpui_kit::ScrollStrategy::Top);
        draw(cx);
        let panel = cx.debug_bounds("member-panel").expect("member list visible");
        let row = cx.debug_bounds(selector).expect("member visible");
        cx.simulate_click(row.center(), Default::default());
        cx.run_until_parked();
        let (_, entries) = test_capture(|| draw(cx));

        let card = require_visible(&entries, "user.user-profile-popout.profile-card-layout", 0.9, &label);
        let footer = require_visible(&entries, "user.user-profile-popout.profile-card-footer", 0.85, &label);
        assert_inside_viewport(card, vw, vh, &label);
        assert!((card.right() + 8.0 - f32::from(row.left())).abs() <= 1.0, "[{label}] wrong member gap");
        assert!((card.y - f32::from(row.top())).abs() <= 1.0, "[{label}] wrong member row");
        assert!(
            (295.0..=315.0).contains(&card.w),
            "[{label}] profile popout width expected ~305px, got {}",
            card.w
        );
        assert!(
            card.right() <= f32::from(panel.left()),
            "[{label}] profile popout overlaps member list (card.right={}, panel.left={:?})",
            card.right(), panel.left()
        );
        assert!(footer.y >= card.y && footer.bottom() <= card.bottom() + 2.0, "[{label}] footer escaped card");
        view.update_in(cx, |v, window, cx| v.dismiss_profile(window, cx));
    }
}

#[gpui_kit::test]
fn layout_audit_emoji_picker_golden_invariants(cx: &mut TestAppContext) {
    let (_rt, view, cx) = open_guild_client(cx);
    for (vw, vh) in [(1280.0_f32, 800.0_f32), (1024.0_f32, 700.0_f32)] {
        let label = format!("emoji_picker@{vw}x{vh}");
        cx.simulate_resize(size(px(vw), px(vh)));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            v.open_emoji_picker(PickerTarget::Composer, point(px(vw - 270.0), px(vh - 76.0)), window, cx);
        });
        cx.run_until_parked();
        let (_, entries) = test_capture(|| draw(cx));

        let container = require_visible(&entries, "expressions.expression-picker-popout.container", 0.95, &label);
        let tabs = require_visible(&entries, "expressions.expression-picker-popout.tab-list", 0.9, &label);
        let content = require_visible(&entries, "expressions.expression-picker-popout.content", 0.9, &label);
        assert_inside_viewport(container, vw, vh, &label);
        assert!(
            container.y >= 84.0,
            "[{label}] expression picker overlapped channel header (y={})",
            container.y
        );
        assert!(tabs.bottom() <= content.y + 80.0, "[{label}] tab list misaligned with content");
    }
}

#[gpui_kit::test]
fn layout_audit_search_open_then_home_friends_no_collapse(cx: &mut TestAppContext) {
    let (_rt, view, cx) = open_guild_client(cx);
    view.update_in(cx, |v, window, cx| {
        v.open_search(window, cx);
        v.select_place(Place::Home, cx);
        v.selected_channel = None;
    });
    cx.run_until_parked();

    for (vw, vh, min_w) in [(1280.0_f32, 800.0_f32, 360.0_f32), (1024.0_f32, 700.0_f32, 240.0_f32)] {
        let label = format!("friends_after_search@{vw}x{vh}");
        let entries = capture_at(cx, vw, vh);
        let has_search_panel = entries.iter().any(|e| e.flx.contains("channel-search-results"));
        assert!(!has_search_panel, "[{label}] guild search panel leaked into Friends home view");
        let sidebar = require_visible(&entries, "app.user-area.user-area-inner.user-area-container", 0.85, &label);
        assert!(
            vw - sidebar.right() >= min_w,
            "[{label}] remaining main pane width too small: {}",
            vw - sidebar.right()
        );
    }
}

#[gpui_kit::test]
fn layout_audit_media_viewer_invariants(cx: &mut TestAppContext) {
    let (_rt, view, cx) = open_guild_client(cx);
    let make_item = |id: &str| {
        crate::ui::media_viewer::from_attachment(
            &crate::view_model::ImagePreview {
                id: Some(id.to_owned().into()),
                url: format!("https://cdn.example/{id}.png").into(),
                proxy_url: None,
                animated: false,
                width: 800.0,
                height: 600.0,
            },
            1.0,
        )
    };
    view.update_in(cx, |v, window, cx| {
        v.open_media_viewer(vec![make_item("a"), make_item("b")], 0, window, cx);
    });
    cx.run_until_parked();

    for (vw, vh) in [(1280.0_f32, 800.0_f32), (1024.0_f32, 700.0_f32)] {
        let label = format!("media_viewer@{vw}x{vh}");
        let entries = capture_at(cx, vw, vh);
        let overlay = require_visible(&entries, "messaging.media-modal.modal-overlay", 0.95, &label);
        let area = require_visible(&entries, "messaging.media-modal.media-area", 0.9, &label);
        let actions = require_visible(&entries, "messaging.media-modal.media-overlay-actions.action-bar", 0.9, &label);
        let info = require_visible(&entries, "messaging.media-modal.bottom-info-bar", 0.9, &label);
        let nav_l = require_visible(&entries, "messaging.media-modal.floating-nav-button", 0.9, &label);
        let nav_r = require_visible(&entries, "messaging.media-modal.floating-nav-button--2", 0.9, &label);

        assert_inside_viewport(overlay, vw, vh, &label);
        assert_inside_viewport(actions, vw, vh, &label);
        assert_inside_viewport(info, vw, vh, &label);
        assert_inside_viewport(nav_l, vw, vh, &label);
        assert_inside_viewport(nav_r, vw, vh, &label);
        assert!(area.w >= 400.0 && area.h >= 300.0, "[{label}] media area collapsed: {}x{}", area.w, area.h);
        assert!(actions.right() <= info.x + 2.0, "[{label}] action bar overlaps bottom info bar");
        assert!(nav_l.right() < nav_r.x, "[{label}] nav buttons misaligned");
    }
}

#[gpui_kit::test]
fn layout_audit_screen_share_modal_invariants(cx: &mut TestAppContext) {
    let (_rt, view, cx) = open_guild_client(cx);
    view.update(cx, |v, cx| {
        v.overlay = crate::ui::overlay::Overlay::ScreenSharePicker(
            crate::ui::screen_share_modal::ScreenSharePickerModal::from_prefs("1080p", 30, "auto"),
        );
        cx.notify();
    });
    cx.run_until_parked();

    for (vw, vh) in [(1280.0_f32, 800.0_f32), (1024.0_f32, 700.0_f32)] {
        let label = format!("screen_share_modal@{vw}x{vh}");
        let entries = capture_at(cx, vw, vh);
        let root = require_visible(&entries, "voice.screen-share-picker-modal.preloader.root", 0.9, &label);
        let content = require_visible(&entries, "voice.screen-share-picker-modal.content", 0.85, &label);
        let footer = require_visible(&entries, "voice.screen-share-picker-modal.footer", 0.9, &label);
        assert_inside_viewport(root, vw, vh, &label);
        assert_inside_viewport(footer, vw, vh, &label);
        assert!(content.bottom() <= footer.y + 4.0, "[{label}] content overlaps footer");
    }
}

#[gpui_kit::test]
fn layout_audit_search_panel_invariants(cx: &mut TestAppContext) {
    let (_rt, view, cx) = open_guild_client(cx);
    view.update_in(cx, |v, window, cx| v.open_search(window, cx));
    cx.run_until_parked();

    for (vw, vh, min_msg_w) in [(1280.0_f32, 800.0_f32, 360.0_f32), (1024.0_f32, 700.0_f32, 180.0_f32)] {
        let label = format!("search_panel@{vw}x{vh}");
        let entries = capture_at(cx, vw, vh);
        let messages = require_visible(&entries, "channel.channel-chat-layout.messages-area", 0.85, &label);
        let panel = require_visible(&entries, "channel.channel-search-results.search-results-container", 0.9, &label);
        assert_inside_viewport(panel, vw, vh, &label);
        assert!(messages.right() <= panel.x + 4.0, "[{label}] messages overlap search panel");
        assert!(messages.w >= min_msg_w, "[{label}] messages squeezed too narrow: {}", messages.w);
        assert!(panel.w >= 260.0, "[{label}] search panel collapsed: {}", panel.w);
    }
}
