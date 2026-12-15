//! Headless GPUI layout & geometry invariant tests (`parity_probe::test_capture`).
//!
//! Verifies required controls, non-zero bounds, clip visibility, viewport containment,
//! and directional ordering across viewports (1280x800 and 1024x700) without screenshots.

use fluxer_client_core::state::Snowflake;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};

use crate::client_view::ClientView;
use crate::parity_probe::{Entry, test_capture};
use crate::tests::{backend_with_fixture, draw, open_client, runtime};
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

            if tab == SettingsTab::Account {
                let rows: Vec<&Entry> = entries
                    .iter()
                    .filter(|e| e.flx == "user.account-security-card.row" && e.w > 0.0 && e.h > 0.0)
                    .collect();
                assert!(rows.len() >= 2, "[{label}] expected at least 2 account rows, got {}", rows.len());
                for row in &rows {
                    assert!(
                        row.x >= content.x - 1.0 && row.right() <= content.right() + 1.0,
                        "[{label}] account row horizontal overflow: row=({:.1}..{:.1}) content=({:.1}..{:.1})",
                        row.x,
                        row.right(),
                        content.x,
                        content.right()
                    );
                    assert!(
                        row.h >= 44.0 && row.h <= 160.0,
                        "[{label}] account row height out of expected bounds: {:.1}",
                        row.h
                    );
                }
                for pair in rows.windows(2) {
                    assert!(
                        pair[0].bottom() <= pair[1].y + 1.0,
                        "[{label}] account rows overlap vertically: {:.1} > {:.1}",
                        pair[0].bottom(),
                        pair[1].y
                    );
                }
                let row_label = require_visible(&entries, "user.account-security-card.row-label", 0.9, &label);
                // 0.875rem (14px) with inherited root `line-height: 1.5` -> 21px (not GPUI default phi=23px).
                assert!(
                    (row_label.h - 21.0).abs() <= 1.0,
                    "[{label}] account row-label height should inherit 1.5x (21px), got {:.1}",
                    row_label.h
                );
            }

            if tab == SettingsTab::PrivacySafety {
                let switches: Vec<&Entry> = entries
                    .iter()
                    .filter(|e| e.flx == "ui.form.switch.container" && e.w > 0.0 && e.h > 0.0)
                    .collect();
                assert!(!switches.is_empty(), "[{label}] expected privacy FormSwitch rows");
                for row in &switches {
                    assert!(
                        row.x >= content.x - 1.0 && row.right() <= content.right() + 1.0,
                        "[{label}] privacy switch row horizontal overflow: row=({:.1}..{:.1}) content=({:.1}..{:.1})",
                        row.x,
                        row.right(),
                        content.x,
                        content.right()
                    );
                    assert!(
                        row.w >= 300.0 && row.h >= 44.0,
                        "[{label}] privacy switch row collapsed below FormSwitch 2.75rem min-height: {:.1}x{:.1}",
                        row.w,
                        row.h
                    );
                }
                for pair in switches.windows(2) {
                    assert!(
                        pair[0].bottom() <= pair[1].y + 1.0,
                        "[{label}] privacy switch rows overlap vertically: {:.1} > {:.1}",
                        pair[0].bottom(),
                        pair[1].y
                    );
                }
                let radio_group = require_visible(&entries, "ui.radio-group.radio-group.group", 0.5, &label);
                assert!(
                    radio_group.x >= content.x - 1.0 && radio_group.right() <= content.right() + 1.0,
                    "[{label}] privacy radio group horizontal overflow"
                );
            }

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
    use crate::ui::emoji_picker::ExpressionTab;
    use crate::ui::overlay::Overlay;

    let (_rt, view, cx) = open_guild_client(cx);
    for (vw, vh) in [(1280.0_f32, 800.0_f32), (1024.0_f32, 700.0_f32), (1024.0_f32, 699.0_f32)] {
        let label = format!("emoji_picker@{vw}x{vh}");
        cx.simulate_resize(size(px(vw), px(vh)));
        cx.run_until_parked();
        draw(cx);

        // 1. Open via actual composer Media button click (`composer-gif`) -> anchored to emoji trigger right + 16.
        let media_btn = cx.debug_bounds("composer-gif").expect("composer media button visible");
        let sticker_btn = cx.debug_bounds("composer-sticker").expect("composer sticker button visible");
        let emoji_btn = cx.debug_bounds("composer-emoji").expect("composer emoji button visible");
        cx.simulate_click(media_btn.center(), Default::default());
        cx.run_until_parked();
        let (_, entries) = test_capture(|| draw(cx));

        let container = require_visible(&entries, "expressions.expression-picker-popout.container", 0.95, &label);
        let tabs = require_visible(&entries, "expressions.expression-picker-popout.tab-list", 0.9, &label);
        let content = require_visible(&entries, "expressions.expression-picker-popout.content", 0.9, &label);
        assert_inside_viewport(container, vw, vh, &label);
        let min_y = if vh >= 700.0 { 84.0 } else { 15.0 };
        assert!(
            container.y >= min_y,
            "[{label}] expression picker violated top clearance (y={}, min={min_y})",
            container.y
        );
        assert!(tabs.x >= container.x - 1.0 && tabs.right() <= container.right() + 1.0, "[{label}] tabs escaped container");
        assert!(tabs.bottom() <= content.y + 80.0, "[{label}] tab list misaligned with content");
        assert!(
            content.bottom() <= container.bottom() + 2.0,
            "[{label}] content escaped container"
        );
        let clicked_rect = (container.x, container.y, container.w, container.h);
        view.read_with(cx, |v, _| {
            assert!(matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Media));
        });

        // 2. Switching tabs via composer triggers keeps identical container bounds.
        cx.simulate_click(sticker_btn.center(), Default::default());
        cx.run_until_parked();
        let (_, sticker_entries) = test_capture(|| draw(cx));
        let sticker_container = require_visible(&sticker_entries, "expressions.expression-picker-popout.container", 0.95, &label);
        assert!(
            (sticker_container.x - clicked_rect.0).abs() <= 1.0
                && (sticker_container.y - clicked_rect.1).abs() <= 1.0
                && (sticker_container.w - clicked_rect.2).abs() <= 1.0
                && (sticker_container.h - clicked_rect.3).abs() <= 1.0,
            "[{label}] sticker tab switch shifted container bounds"
        );
        view.read_with(cx, |v, _| {
            assert!(matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Stickers));
        });

        cx.simulate_click(emoji_btn.center(), Default::default());
        cx.run_until_parked();
        draw(cx);
        view.read_with(cx, |v, _| {
            assert!(matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Emojis));
        });

        // 3. Close and reopen via Ctrl+E -> must share exact same anchor & container bounds as composer clicks.
        view.update_in(cx, |v, window, cx| v.close_overlay(window, cx));
        cx.run_until_parked();
        draw(cx);
        view.update_in(cx, |v, window, cx| v.focus_composer(window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-e");
        cx.run_until_parked();
        let (_, key_entries) = test_capture(|| draw(cx));
        let key_container = require_visible(&key_entries, "expressions.expression-picker-popout.container", 0.95, &label);
        assert!(
            (key_container.x - clicked_rect.0).abs() <= 1.0
                && (key_container.y - clicked_rect.1).abs() <= 1.0
                && (key_container.w - clicked_rect.2).abs() <= 1.0
                && (key_container.h - clicked_rect.3).abs() <= 1.0,
            "[{label}] Ctrl+E bounds ({:.1},{:.1},{:.1}x{:.1}) diverged from composer click ({:.1},{:.1},{:.1}x{:.1})",
            key_container.x,
            key_container.y,
            key_container.w,
            key_container.h,
            clicked_rect.0,
            clicked_rect.1,
            clicked_rect.2,
            clicked_rect.3,
        );

        view.update_in(cx, |v, window, cx| v.close_overlay(window, cx));
        cx.run_until_parked();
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

#[gpui_kit::test]
fn layout_audit_voice_stage_invariants(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};

    let (_rt, _backend, view, cx) = crate::tests_voice::open_connected_voice_with_chat(cx);
    for (vw, vh) in [(1280.0_f32, 800.0_f32), (1024.0_f32, 700.0_f32)] {
        let label = format!("voice_stage@{vw}x{vh}");
        view.update(cx, |v, cx| {
            v.voice_stage_open = true;
            v.voice_stage_expanded = false;
            cx.notify();
        });
        cx.simulate_resize(size(px(vw), px(vh)));
        cx.run_until_parked();
        let (_, entries) = test_capture(|| draw(cx));

        // 1. Split voice stage: stage above composer, required controls visible and inside viewport.
        assert!(cx.debug_bounds("voice-stage-split-chat").is_some(), "[{label}] split chat container missing");
        let stage = require_visible(
            &entries,
            "voice.compact-voice-call-view.compact-voice-call-view-inner.section.voice-root-pointer-activity",
            0.9,
            &label,
        );
        let controls = require_visible(&entries, "voice.voice-control-bar.voice-control-bar-inner.container", 0.9, &label);
        let composer = require_visible(&entries, "channel.channel-chat-layout.textarea-area", 0.85, &label);
        assert_inside_viewport(stage, vw, vh, &label);
        assert_inside_viewport(controls, vw, vh, &label);
        assert_inside_viewport(composer, vw, vh, &label);
        assert!(stage.bottom() <= composer.y + 4.0, "[{label}] split voice stage overlaps composer");
        for btn in [
            "voice-stage-mute-btn",
            "voice-stage-deaf-btn",
            "voice-stage-camera-btn",
            "voice-stage-share-btn",
            "voice-stage-disconnect-btn",
        ] {
            let b = cx.debug_bounds(btn).unwrap_or_else(|| panic!("[{label}] missing control `{btn}`"));
            assert!(
                f32::from(b.size.width) > 0.0 && f32::from(b.size.height) > 0.0,
                "[{label}] control `{btn}` collapsed"
            );
        }

        // 2. Resize split voice stage downward via its drag handle, then double-click to reset.
        let initial_h = stage.h;
        let handle = cx.debug_bounds("voice-split-resize-handle").expect("split resize handle").center();
        let target = point(handle.x, handle.y + px(60.0));
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: handle,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_event(MouseMoveEvent {
            position: target,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: target,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        cx.run_until_parked();
        let (_, resized_entries) = test_capture(|| draw(cx));
        let resized_stage = require_visible(
            &resized_entries,
            "voice.compact-voice-call-view.compact-voice-call-view-inner.section.voice-root-pointer-activity",
            0.9,
            &label,
        );
        let resized_composer = require_visible(&resized_entries, "channel.channel-chat-layout.textarea-area", 0.85, &label);
        assert!(
            resized_stage.h >= initial_h + 30.0,
            "[{label}] split voice stage did not grow on drag: {initial_h} -> {}",
            resized_stage.h
        );
        assert!(resized_stage.bottom() <= resized_composer.y + 4.0, "[{label}] resized stage overlaps composer");
        assert_inside_viewport(resized_composer, vw, vh, &label);

        let reset_handle = cx.debug_bounds("voice-split-resize-handle").expect("split resize handle").center();
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: reset_handle,
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: reset_handle,
                modifiers: Modifiers::default(),
                click_count,
            });
        }
        cx.run_until_parked();
        draw(cx);

        // 3. Expanded voice stage: occupies full pane height with chrome header, back button, and controls.
        view.update(cx, |v, cx| v.toggle_voice_stage_expanded(cx));
        cx.run_until_parked();
        let (_, exp_entries) = test_capture(|| draw(cx));
        let exp_stage = require_visible(
            &exp_entries,
            "voice.compact-voice-call-view.compact-voice-call-view-inner.section.voice-root-pointer-activity",
            0.9,
            &label,
        );
        let exp_chrome = require_visible(&exp_entries, "voice.voice-call-view.voice-call-view-inner.voice-chrome", 0.9, &label);
        let exp_controls = require_visible(&exp_entries, "voice.voice-control-bar.voice-control-bar-inner.container", 0.9, &label);
        assert_inside_viewport(exp_stage, vw, vh, &label);
        assert_inside_viewport(exp_chrome, vw, vh, &label);
        assert_inside_viewport(exp_controls, vw, vh, &label);
        assert!(
            exp_stage.h > initial_h + 100.0 && exp_stage.h >= vh - 80.0,
            "[{label}] expanded stage did not expand to viewport height: h={} vh={vh}",
            exp_stage.h
        );

        // 4. Return to chat via the expanded stage's back button -> main chat shell restores cleanly.
        let back_btn = cx.debug_bounds("voice-stage-back-btn").expect("voice back button");
        cx.simulate_click(back_btn.center(), Modifiers::default());
        cx.run_until_parked();
        let (_, chat_entries) = test_capture(|| draw(cx));
        assert!(view.read_with(cx, |v, _| !v.voice_stage_open), "[{label}] back button did not close voice stage");
        let header = require_visible(&chat_entries, "channel.channel-header.header-wrapper", 0.85, &label);
        let messages = require_visible(&chat_entries, "channel.channel-chat-layout.messages-area", 0.85, &label);
        let chat_composer = require_visible(&chat_entries, "channel.channel-chat-layout.textarea-area", 0.85, &label);
        assert_inside_viewport(header, vw, vh, &label);
        assert_inside_viewport(chat_composer, vw, vh, &label);
        assert!(header.bottom() <= messages.y + 4.0, "[{label}] restored chat header overlaps messages");
        assert!(messages.bottom() <= chat_composer.y + 4.0, "[{label}] restored chat messages overlap composer");
    }
}

#[gpui_kit::test]
fn layout_audit_stream_popout_invariants(cx: &mut TestAppContext) {
    use fluxer_client_core::voice::DecodedVideoFrame;

    use crate::backend::voice::{TrackSubscriptionKey, VoiceTrackSource};
    use crate::ui::call_popout::{POPOUT_MIN_SIZE, TILE_POPOUT_SIZE, TilePopoutKey, TilePopoutSource};
    use crate::ui::stream_popout::StreamPopout;
    use crate::ui::video_viewer::decoded_frame_to_render_image;

    let (_rt, view, _) = open_guild_client(cx);
    let user_id = Snowflake(201);
    let key = TilePopoutKey { user_id, source: TilePopoutSource::ScreenShare };
    let client = view.clone();
    let (_, cx) = cx.add_window_view(move |_, cx| StreamPopout::new(client, key, cx));
    let track = TrackSubscriptionKey {
        participant_identity: format!("user_{user_id}"),
        participant_sid: "PA_popout".into(),
        track_sid: "TR_popout".into(),
        source: VoiceTrackSource::ScreenShare,
    };
    let frame = decoded_frame_to_render_image(&DecodedVideoFrame {
        width: 2,
        height: 1,
        timestamp_us: 0,
        codec: None,
        data: vec![0, 0, 0, 255, 255, 255, 255, 255],
    })
    .expect("valid screen-share frame");

    for (content_tag, preview) in [
        ("standalone-user-content", None),
        ("voice.voice-tile-popout-content.media", Some(frame)),
    ] {
        if let Some(frame) = preview {
            view.update(cx, |v, cx| {
                v.voice.published_tracks.push(track.clone());
                v.voice.watched_video_tracks.push(track.clone());
                v.extra_video_frames.insert(track.track_sid.clone(), (2, 1, frame));
                cx.notify();
            });
        }
        for (vw, vh) in [TILE_POPOUT_SIZE, POPOUT_MIN_SIZE] {
            let label = format!("stream_popout {content_tag}@{vw}x{vh}");
            let entries = capture_at(cx, vw, vh);
            let titlebar = require_visible(&entries, "voice.popout-titlebar.titlebar", 0.95, &label);
            let pin = require_visible(
                &entries, "voice.popout-titlebar.control-button.toggle-always-on-top", 0.95, &label,
            );
            let restore = require_visible(&entries, "voice.popout-titlebar.control-button.restore", 0.95, &label);
            let body = require_visible(&entries, "voice.voice-tile-popout-content.tile-content", 0.95, &label);
            let content = require_visible(&entries, content_tag, 0.95, &label);
            for entry in [titlebar, pin, restore, body, content] {
                assert_inside_viewport(entry, vw, vh, &label);
            }
            assert!(pin.right() <= restore.x + 1.0, "[{label}] titlebar controls overlap");
            assert!((titlebar.bottom() - body.y).abs() <= 1.0, "[{label}] body does not follow titlebar");
            assert!((body.bottom() - vh).abs() <= 1.0, "[{label}] body does not fill remaining height");
            assert!(
                content.y >= body.y - 1.0 && content.bottom() <= body.bottom() + 1.0,
                "[{label}] tile content escapes its body"
            );
        }
    }
}

#[gpui_kit::test]
fn css_line_height_inheritance_preserves_explicit_parent(cx: &mut TestAppContext) {
    use fluxer_client_theme::CssStyleExt as _;
    use fluxer_client_theme::css_generated::{account_security_card, live_badge, profile_card_user_info};
    use gpui_kit::{Context, Render, Window, div, prelude::*, relative};

    struct LineHeightProbe;
    impl Render for LineHeightProbe {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = crate::theme::Theme::dark(cx);
            div()
                .w(px(400.0))
                .flex()
                .flex_col()
                // Root mirrors `html { line-height: 1.5; }`
                .line_height(relative(1.5))
                // 1. Inherited root 1.5x on `.rowLabel` (0.875rem = 14px -> 21px)
                .child(
                    div()
                        .debug_selector(|| "lh-root-inherited".to_owned())
                        .css(account_security_card::apply_row_label, &theme)
                        .child("Account"),
                )
                // 2. Explicit parent pixel line-height (`1.125rem = 18px`) preserved when child changes font-size (`.pronouns`: 0.8125rem = 13px)
                .child(
                    div()
                        .css(profile_card_user_info::apply_username_row, &theme)
                        .child(
                            div()
                                .debug_selector(|| "lh-parent-px-preserved".to_owned())
                                .css(profile_card_user_info::apply_pronouns, &theme)
                                .child("they/them"),
                        ),
                )
                // 3. Explicit parent unitless ratio (`line-height: 1.3`) preserved when child changes font-size (`.rowLabel`: 0.875rem = 14px -> 14*1.3 = 18px, not 21px)
                .child(
                    div()
                        .css(account_security_card::apply_title, &theme)
                        .child(
                            div()
                                .debug_selector(|| "lh-parent-ratio-preserved".to_owned())
                                .css(account_security_card::apply_row_label, &theme)
                                .child("Title Child"),
                        ),
                )
                // 4. Explicit parent `line-height: 1` preserved inside `.liveBadgeOnVoiceTile` (`font-size: 0.625rem = 10px` -> text height 10px, not 15px)
                .child(
                    div()
                        .css(live_badge::apply_live_badge, &theme)
                        .css(live_badge::apply_live_badge_on_voice_tile, &theme)
                        .child(div().debug_selector(|| "lh-live-badge-text".to_owned()).child("LIVE")),
                )
        }
    }

    let (_, cx) = cx.add_window_view(|_, _| LineHeightProbe);
    draw(cx);

    let root_inherited = cx.debug_bounds("lh-root-inherited").expect("lh-root-inherited bounds");
    let parent_px = cx.debug_bounds("lh-parent-px-preserved").expect("lh-parent-px-preserved bounds");
    let parent_ratio = cx.debug_bounds("lh-parent-ratio-preserved").expect("lh-parent-ratio-preserved bounds");
    let badge_text = cx.debug_bounds("lh-live-badge-text").expect("lh-live-badge-text bounds");

    assert!(
        (f32::from(root_inherited.size.height) - 21.0).abs() <= 1.0,
        "expected inherited root 1.5x (21px), got {}",
        f32::from(root_inherited.size.height)
    );
    assert!(
        (f32::from(parent_px.size.height) - 18.0).abs() <= 1.0,
        "expected explicit parent 1.125rem (18px) to be preserved, got {}",
        f32::from(parent_px.size.height)
    );
    assert!(
        (f32::from(parent_ratio.size.height) - 18.0).abs() <= 1.0,
        "expected explicit parent ratio 1.3 (18px) to be preserved, got {}",
        f32::from(parent_ratio.size.height)
    );
    assert!(
        (f32::from(badge_text.size.height) - 10.0).abs() <= 1.0,
        "expected explicit parent ratio 1.0 (10px) on live badge text to be preserved, got {}",
        f32::from(badge_text.size.height)
    );
}
