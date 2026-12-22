//! Headless GPUI tests for the Favorites list route (`FavoritesLayout.tsx`).

use fluxer_client_core::rest::UserSettingsPatch;
use fluxer_client_core::state::{Snowflake, bits};
use fluxer_client_core::Dispatch;
use gpui_kit::{Modifiers, TestAppContext};
use serde_json::json;

use crate::backend::Backend;
use crate::tests::{draw, offline_rest, open_client, runtime};
use crate::view_model::Place;

const ME: Snowflake = Snowflake(100);
const GUILD: Snowflake = Snowflake(1);
const GENERAL: Snowflake = Snowflake(11);
const RANDOM: Snowflake = Snowflake(12);
const OTHER: Snowflake = Snowflake(13);

fn ready(favorites: &[(Snowflake, &str)]) -> Dispatch {
    let mut settings = json!({});
    for (channel, guild) in favorites {
        let patch = UserSettingsPatch::toggle_channel_favorite(&settings, &channel.to_string(), guild).unwrap();
        settings = json!({ "synced_preferences": patch.synced_preferences.unwrap() });
    }
    let perms = bits::VIEW_CHANNEL | bits::SEND_MESSAGES | bits::READ_MESSAGE_HISTORY;
    Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "s",
            "user": { "id": ME.to_string(), "username": "me", "global_name": "Me" },
            "user_settings": settings,
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Fav Guild", "owner_id": ME.to_string() },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": perms.to_string() }],
                "channels": [
                    { "id": GENERAL.to_string(), "type": 0, "name": "general", "position": 0 },
                    { "id": RANDOM.to_string(), "type": 0, "name": "random", "position": 1 },
                    { "id": OTHER.to_string(), "type": 0, "name": "other", "position": 2 }
                ],
                "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": [] }]
            }],
            "private_channels": []
        }),
    }
}

fn click_selector(cx: &mut gpui_kit::VisualTestContext, selector: &'static str) {
    let pt = cx.debug_bounds(selector).unwrap_or_else(|| panic!("expected debug_bounds({selector})")).center();
    cx.simulate_click(pt, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
}

#[gpui_kit::test]
fn favorites_list_opens_rows_keeps_the_route_and_walks_history(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    assert!(!backend.state().apply(&ready(&[(GENERAL, "1"), (RANDOM, "1")])).is_empty());
    let (view, cx) = open_client(cx, backend, events);
    view.update(cx, |v, cx| v.select_favorites(cx));
    cx.run_until_parked();
    draw(cx);

    let state = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| (v.place, v.favorites_selected, v.selected_channel))
    };
    assert_eq!(state(cx), (Place::Guild(GUILD), true, Some(GENERAL)), "first favorite opens, guild context kept");
    assert!(cx.debug_bounds("favorite-row-11").is_some());
    assert!(cx.debug_bounds("favorite-row-12").is_some());
    assert!(cx.debug_bounds("favorite-row-13").is_none(), "non-favorite channels are not listed");

    click_selector(cx, "favorite-row-12");
    assert_eq!(state(cx), (Place::Guild(GUILD), true, Some(RANDOM)));
    view.update(cx, |v, cx| v.history_back(cx));
    cx.run_until_parked();
    assert_eq!(state(cx), (Place::Guild(GUILD), true, Some(GENERAL)), "back stays in Favorites");

    // A non-favorite destination leaves the Favorites route.
    view.update(cx, |v, cx| v.open_channel(Some(GUILD), OTHER, cx));
    cx.run_until_parked();
    assert_eq!(state(cx), (Place::Guild(GUILD), false, Some(OTHER)));
    view.update(cx, |v, cx| v.history_back(cx));
    cx.run_until_parked();
    assert_eq!(state(cx), (Place::Guild(GUILD), true, Some(GENERAL)), "history restores the Favorites route");

    view.update(cx, |v, cx| v.select_place(Place::Home, cx));
    assert!(!view.read_with(cx, |v, _| v.favorites_selected));

    // Rail button returns to the last favorite channel.
    view.update(cx, |v, cx| v.select_favorites(cx));
    cx.run_until_parked();
    assert_eq!(state(cx), (Place::Guild(GUILD), true, Some(GENERAL)));
}

#[gpui_kit::test]
fn removing_the_open_favorite_selects_the_next_or_the_welcome_screen(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    backend.state().apply(&ready(&[(GENERAL, "1"), (RANDOM, "1")]));
    let (view, cx) = open_client(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.select_favorites(cx));

    for (removed, next) in [(GENERAL, Some(RANDOM)), (RANDOM, None)] {
        let mut state = backend.state();
        let patch = UserSettingsPatch::toggle_channel_favorite(&state.user_settings.raw, &removed.to_string(), "1").unwrap();
        state.apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 0,
            d: json!({ "synced_preferences": patch.synced_preferences.unwrap() }),
        });
        drop(state);
        view.update(cx, |v, cx| v.refresh(cx));
        assert_eq!(view.read_with(cx, |v, _| (v.favorites_selected, v.selected_channel)), (true, next));
    }
    draw(cx);
    assert!(cx.debug_bounds("favorites-welcome-disable").is_some());
}

#[gpui_kit::test]
fn empty_favorites_show_the_welcome_screen(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    assert!(!backend.state().apply(&ready(&[])).is_empty());
    let (view, cx) = open_client(cx, backend, events);
    view.update(cx, |v, cx| v.select_favorites(cx));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, _| (v.place, v.favorites_selected, v.selected_channel)),
        (Place::Home, true, None)
    );
    assert!(cx.debug_bounds("favorites-welcome-disable").is_some(), "welcome section with Disable favorites");
    assert!(cx.debug_bounds("favorite-row-11").is_none());
}

#[gpui_kit::test]
fn deleted_favorite_channels_are_skipped(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    // Channel 99 does not exist (deleted); the list must not show it or crash.
    assert!(!backend.state().apply(&ready(&[(Snowflake(99), "1"), (RANDOM, "1")])).is_empty());
    let (view, cx) = open_client(cx, backend, events);
    view.update(cx, |v, cx| v.select_favorites(cx));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(view.read_with(cx, |v, _| v.selected_channel), Some(RANDOM), "falls back to the first existing favorite");
    assert!(cx.debug_bounds("favorite-row-12").is_some());
    assert!(cx.debug_bounds("favorite-row-99").is_none());
}

#[gpui_kit::test]
fn favorites_categories_nicknames_move_and_collapse_persist_via_synced_prefs(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    assert!(!backend.state().apply(&ready(&[(GENERAL, "1"), (RANDOM, "1")])).is_empty());
    let (view, cx) = open_client(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.select_favorites(cx));
    cx.run_until_parked();

    let wait_patches = |cx: &mut gpui_kit::VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if backend.sent_settings.lock().unwrap().len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for favorites patch");
            rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await });
        }
    };
    let apply_last = |view: &gpui_kit::Entity<crate::client_view::ClientView>, cx: &mut gpui_kit::VisualTestContext| {
        let encoded = backend
            .sent_settings
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .synced_preferences
            .clone()
            .expect("synced_preferences payload");
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "synced_preferences": encoded }),
        });
        view.update(cx, |v, cx| v.refresh(cx));
        draw(cx);
    };

    // Set and clear channel nickname.
    let before = backend.sent_settings.lock().unwrap().len();
    view.update(cx, |v, cx| v.set_favorite_channel_nickname(GENERAL, Some("Main"), cx));
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    let list = UserSettingsPatch::favorites_list(&backend.state().user_settings.raw);
    assert_eq!(list.channels[0].nickname.as_deref(), Some("Main"));

    // Create category, move GENERAL into it, collapse it, rename it, then remove it.
    let before = backend.sent_settings.lock().unwrap().len();
    view.update(cx, |v, cx| v.create_favorite_category("Work", cx));
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    let cat_id = UserSettingsPatch::favorites_list(&backend.state().user_settings.raw)
        .categories[0]
        .id
        .clone();

    let before = backend.sent_settings.lock().unwrap().len();
    view.update(cx, |v, cx| v.move_favorite_channel(GENERAL, Some(&cat_id), cx));
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    let list = UserSettingsPatch::favorites_list(&backend.state().user_settings.raw);
    assert_eq!(list.channels.iter().find(|c| c.channel_id == "11").unwrap().parent_id.as_deref(), Some(cat_id.as_str()));

    let before = backend.sent_settings.lock().unwrap().len();
    view.update(cx, |v, cx| v.toggle_favorites_category(&cat_id, cx));
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    assert_eq!(UserSettingsPatch::favorites_list(&backend.state().user_settings.raw).collapsed_category_ids, [cat_id.as_str()]);

    let before = backend.sent_settings.lock().unwrap().len();
    view.update(cx, |v, cx| v.rename_favorite_category(&cat_id, "Office", cx));
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    assert_eq!(UserSettingsPatch::favorites_list(&backend.state().user_settings.raw).categories[0].name, "Office");

    let before = backend.sent_settings.lock().unwrap().len();
    view.update(cx, |v, cx| v.remove_favorite_category(&cat_id, cx));
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    let list = UserSettingsPatch::favorites_list(&backend.state().user_settings.raw);
    assert!(list.categories.is_empty());
    assert!(list.collapsed_category_ids.is_empty());
    assert!(list.channels.iter().all(|c| c.parent_id.is_none()));
}

#[gpui_kit::test]
fn removing_deleted_favorite_channel_works_without_channel_cache(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    let ghost = Snowflake(999);
    assert!(!backend.state().apply(&ready(&[(ghost, "1"), (RANDOM, "1")])).is_empty());
    let (view, cx) = open_client(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.remove_favorite_channel(ghost, cx));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        cx.run_until_parked();
        if !backend.sent_settings.lock().unwrap().is_empty() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for deleted favorite removal patch");
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await });
    }
    let encoded = backend
        .sent_settings
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .synced_preferences
        .clone()
        .expect("synced_preferences payload");
    let raw = json!({ "synced_preferences": encoded });
    assert!(!UserSettingsPatch::is_channel_favorite(&raw, "999"));
    assert!(UserSettingsPatch::is_channel_favorite(&raw, "12"));
}

#[gpui_kit::test]
fn add_favorite_channel_modal_adds_into_category_and_removes(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    assert!(!backend.state().apply(&ready(&[(GENERAL, "1")])).is_empty());
    let (view, cx) = open_client(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.select_favorites(cx));
    cx.run_until_parked();

    let wait_patches = |cx: &mut gpui_kit::VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if backend.sent_settings.lock().unwrap().len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for add/remove favorite patch");
            rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await });
        }
    };
    let apply_last = |view: &gpui_kit::Entity<crate::client_view::ClientView>, cx: &mut gpui_kit::VisualTestContext| {
        let encoded = backend
            .sent_settings
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .synced_preferences
            .clone()
            .expect("synced_preferences payload");
        backend.state().apply(&Dispatch {
            t: "USER_SETTINGS_UPDATE".to_owned(),
            s: 2,
            d: json!({ "synced_preferences": encoded }),
        });
        view.update(cx, |v, cx| v.refresh(cx));
        draw(cx);
    };

    // Create a category and open the Add channel modal targeting it.
    let before = backend.sent_settings.lock().unwrap().len();
    view.update(cx, |v, cx| v.create_favorite_category("Pins", cx));
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    let cat_id = UserSettingsPatch::favorites_list(&backend.state().user_settings.raw)
        .categories[0]
        .id
        .clone();

    view.update_in(cx, |v, window, cx| {
        v.open_add_favorite_channel_modal(Some(cat_id.clone()), window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("add-favorite-channel-modal").is_some());

    // Click Add on OTHER (id 13).
    let before = backend.sent_settings.lock().unwrap().len();
    click_selector(cx, "add-favorite-channel-btn-13");
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    let list = UserSettingsPatch::favorites_list(&backend.state().user_settings.raw);
    let added = list.channels.iter().find(|c| c.channel_id == "13").expect("channel 13 added");
    assert_eq!(added.parent_id.as_deref(), Some(cat_id.as_str()));

    // Click Remove on OTHER (id 13).
    let before = backend.sent_settings.lock().unwrap().len();
    click_selector(cx, "add-favorite-channel-btn-13");
    wait_patches(cx, before + 1);
    apply_last(&view, cx);
    assert!(!UserSettingsPatch::is_channel_favorite(&backend.state().user_settings.raw, "13"));
}
