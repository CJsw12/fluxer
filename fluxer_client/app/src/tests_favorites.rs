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
