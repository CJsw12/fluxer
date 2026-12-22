//! Headless UI and unit tests for the emoji picker popover.

use fluxer_client_core::Dispatch;
use fluxer_client_core::search::emoji::{EmojiChoice, normalize_picker_query, unicode_by_name};
use fluxer_client_core::state::{Message, Snowflake, bits};
use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, point, px};
use serde_json::json;

use crate::backend::Backend;
use crate::client_view::ClientView;
use crate::tests::{composer_text, draw, focus_composer, msg_id, offline_rest, open_client, runtime};
use crate::ui::composer_text::wire_text;
use crate::ui::overlay::Overlay;
use crate::view_model::Place;

const GUILD: Snowflake = Snowflake(1);
const GENERAL: Snowflake = Snowflake(11);

fn emoji_ready() -> Dispatch {
    let perms = bits::VIEW_CHANNEL | bits::SEND_MESSAGES | bits::READ_MESSAGE_HISTORY | bits::USE_EXTERNAL_EMOJIS;
    Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "s",
            "user": { "id": "100", "username": "me" },
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Rust Port", "owner_id": "999" },
                "roles": [{ "id": GUILD.to_string(), "name": "@everyone", "permissions": perms.to_string() }],
                "channels": [{ "id": GENERAL.to_string(), "type": 0, "name": "general", "position": 0 }],
                "members": [{ "user": { "id": "100", "username": "me" }, "roles": [] }],
                "emojis": [{ "id": "9002", "name": "pepe", "animated": false }]
            }],
            "private_channels": [],
            "read_states": []
        }),
    }
}

fn open_emoji_channel(cx: &mut TestAppContext) -> (tokio::runtime::Runtime, Backend, gpui_kit::Entity<ClientView>, &mut VisualTestContext) {
    let rt = runtime();
    let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
    {
        let mut state = backend.state();
        state.apply(&emoji_ready());
        let msg: Message = serde_json::from_value(json!({
            "id": msg_id(1).to_string(),
            "channel_id": GENERAL.to_string(),
            "author": { "id": "201", "username": "alice" },
            "content": "hello",
            "timestamp": "2026-11-18T10:20:30+00:00"
        }))
        .expect("message");
        state.messages.load(GENERAL, vec![msg], fluxer_client_core::state::LoadMode::Replace);
    }
    let (view, cx) = open_client(cx, backend.clone(), events);
    view.update(cx, |v, cx| v.select_place(Place::Guild(GUILD), cx));
    cx.run_until_parked();
    draw(cx);
    (rt, backend, view, cx)
}

#[test]
fn pure_picker_query_and_tone() {
    assert_eq!(normalize_picker_query(":smile:"), "smile");
    assert_eq!(normalize_picker_query("hello world"), "hello_world");
    assert_eq!(normalize_picker_query(":+1"), "+1");
    assert_eq!(normalize_picker_query("<3"), "heart");
    let wave = unicode_by_name("wave").expect("wave");
    let choice = EmojiChoice::from_unicode(wave);
    assert_eq!(choice.with_tone(0).glyph, wave.surrogates);
    assert_eq!(choice.with_tone(3).glyph, wave.with_skin_tone(3));
}

#[gpui_kit::test]
fn ctrl_e_opens_and_esc_closes_emoji_picker(cx: &mut TestAppContext) {
    let (rt, _backend, view, cx) = open_emoji_channel(cx);
    focus_composer(&view, cx);

    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::EmojiPicker(_))));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    drop(rt);
}

#[gpui_kit::test]
fn picking_unicode_and_custom_emoji_inserts_into_composer_and_shift_keeps_open(cx: &mut TestAppContext) {
    let (rt, _backend, view, cx) = open_emoji_channel(cx);
    let composer = focus_composer(&view, cx);

    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    draw(cx);

    // Pick toned unicode emoji with Shift (stays open).
    let wave = unicode_by_name("wave").expect("wave");
    let wave_choice = EmojiChoice::from_unicode(wave);
    let expected_toned = wave.with_skin_tone(3).to_owned();
    view.update_in(cx, |v, window, cx| {
        v.emoji_picker_set_tone(3, cx);
        v.emoji_picker_pick(wave_choice.clone(), true, window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::EmojiPicker(_))), "keep_open stays open");
    assert_eq!(composer_text(&composer, cx), format!("{expected_toned} "));

    // Pick custom emoji without Shift (inserts :pepe: display and <:pepe:9002> wire, then closes).
    let custom_choice = view.read_with(cx, |v, _| {
        let Overlay::EmojiPicker(p) = &v.overlay else { panic!("picker closed") };
        p.sections
            .iter()
            .flat_map(|s| &s.choices)
            .find(|c| c.custom_id == Some(Snowflake(9002)))
            .cloned()
            .expect("custom emoji")
    });
    view.update_in(cx, |v, window, cx| v.emoji_picker_pick(custom_choice, false, window, cx));
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert_eq!(composer_text(&composer, cx), format!("{expected_toned} :pepe: "));
    let wire = composer.read_with(cx, |s, _| wire_text(s));
    assert_eq!(wire, format!("{expected_toned} <:pepe:9002> "));
    drop(rt);
}

#[gpui_kit::test]
fn reaction_target_adds_optimistic_reaction(cx: &mut TestAppContext) {
    let (rt, _backend, view, cx) = open_emoji_channel(cx);
    let msg_id_1 = msg_id(1);
    view.update_in(cx, |v, window, cx| {
        v.open_reaction_emoji_picker(GENERAL, msg_id_1, point(px(200.), px(200.)), window, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let heart = EmojiChoice::from_unicode(unicode_by_name("heart").expect("heart"));
    let heart_glyph = heart.glyph.clone();
    view.update_in(cx, |v, window, cx| v.emoji_picker_pick(heart, false, window, cx));
    cx.run_until_parked();
    draw(cx);

    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    let added = view.read_with(cx, |v, _| {
        v.rows.borrow()[0].reactions.iter().any(|r| r.emoji.name == heart_glyph && r.me && r.count == 1)
    });
    assert!(added, "reaction target inserts optimistic reaction");
    drop(rt);
}

#[gpui_kit::test]
fn empty_search_shows_empty_state_and_click_cell_works(cx: &mut TestAppContext) {
    let (rt, _backend, view, cx) = open_emoji_channel(cx);
    focus_composer(&view, cx);

    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    draw(cx);

    // Section 0 is the guild custom emojis (:pepe:); click it via its drawn bounds.
    let pepe_bounds = cx.debug_bounds("emoji-cell-pepe").expect("pepe cell drawn");
    cx.simulate_click(pepe_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    let composer = view.read_with(cx, |v, _| v.composer.clone());
    assert_eq!(composer_text(&composer, cx), ":pepe: ");

    // Reopen (now Frequently used is section 0 because :pepe: was recorded),
    // switch to the People category, and click grinning.
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        let Overlay::EmojiPicker(p) = &v.overlay else { panic!("picker closed") };
        let people_ix = p
            .sections
            .iter()
            .position(|s| {
                matches!(
                    s.kind,
                    crate::ui::emoji_picker::sections::SectionKind::Category(
                        fluxer_client_core::search::emoji::EmojiCategory::People
                    )
                )
            })
            .expect("People section");
        v.emoji_picker_select_section(people_ix, cx);
    });
    cx.run_until_parked();
    draw(cx);
    let grinning_bounds = cx.debug_bounds("emoji-cell-grinning").expect("grinning cell drawn");
    cx.simulate_click(grinning_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert!(composer_text(&composer, cx).contains("😀"));

    // Colon-only query stays in section view (search_results is None).
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    cx.simulate_input(":");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| {
        let Overlay::EmojiPicker(p) = &v.overlay else { return false };
        p.search_results.is_none()
    }));

    // Empty search
    cx.simulate_input("zzzzzz_no_such_emoji");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        let Overlay::EmojiPicker(p) = &v.overlay else { return false };
        p.active_choices().is_empty()
    }));
    drop(rt);
}

#[gpui_kit::test]
fn saved_media_shortcut_toggles_media_with_gif_search_enabled(cx: &mut TestAppContext) {
    use crate::ui::emoji_picker::ExpressionTab;

    let (rt, _backend, view, cx) = open_emoji_channel(cx);
    view.update(cx, |v, _| v.backend.set_gif_enabled_for_test(true));
    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-shift-g");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Media)
    }));
    cx.simulate_keystrokes("ctrl-shift-g");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    drop(rt);
}

#[gpui_kit::test]
fn composer_expression_tabs_switch_and_toggle_close(cx: &mut TestAppContext) {
    use crate::ui::emoji_picker::ExpressionTab;

    let (rt, _backend, view, cx) = open_emoji_channel(cx);
    let media_pos = cx.debug_bounds("composer-gif").expect("media btn").center();
    let sticker_pos = cx.debug_bounds("composer-sticker").expect("sticker btn").center();
    let emoji_pos = cx.debug_bounds("composer-emoji").expect("emoji btn").center();

    // Media button opens Media tab (not file dialog).
    cx.simulate_click(media_pos, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Media)
    }));
    assert!(cx.debug_bounds("media-picker-panel").is_some());
    let images_pill = cx.debug_bounds("media-filter-Images").expect("Images filter pill").center();
    cx.simulate_click(images_pill, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        matches!(&v.overlay, Overlay::EmojiPicker(p) if p.media_filter == "Images")
    }));

    // Clicking Stickers directly switches tab without needing Escape.
    cx.simulate_click(sticker_pos, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Stickers)
    }));
    assert!(cx.debug_bounds("sticker-picker-panel").is_some());
    assert!(cx.debug_bounds("media-picker-panel").is_none());
    assert!(cx.debug_bounds("emoji-picker-grid").is_none());

    // Clicking Emojis directly switches to Emojis grid.
    cx.simulate_click(emoji_pos, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Emojis)
    }));
    assert!(cx.debug_bounds("emoji-cell-pepe").is_some());

    // In-popout tab bar switches cleanly back to Stickers, then Escape closes.
    let tab_stickers = cx.debug_bounds("expression-tab-Stickers").expect("Stickers tab").center();
    cx.simulate_click(tab_stickers, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Stickers)
    }));

    // Repeat-clicking Stickers composer button toggles popout closed.
    cx.simulate_click(sticker_pos, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));

    // Dismissing on outside click still lets the next composer click open normally.
    cx.simulate_click(emoji_pos, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::EmojiPicker(_))));
    cx.simulate_click(point(px(200.), px(200.)), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    cx.simulate_click(emoji_pos, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Emojis)
    }));
    drop(rt);
}

#[gpui_kit::test]
fn sticker_tab_lists_guild_stickers_searches_and_sends_sticker_ids(cx: &mut TestAppContext) {
    use crate::backend::lock_sent;
    let (rt, backend, view, cx) = open_emoji_channel(cx);
    backend.state().apply(&Dispatch {
        t: "GUILD_STICKERS_UPDATE".to_owned(),
        s: 2,
        d: json!({"guild_id": GUILD.to_string(), "stickers": [
            {"id": "7001", "name": "Wave", "description": "hello", "tags": ["greeting"], "animated": false},
            {"id": "7002", "name": "Dance", "description": "", "tags": [], "animated": true}
        ]}),
    });
    let sticker_btn = cx.debug_bounds("composer-sticker").expect("sticker btn").center();
    cx.simulate_click(sticker_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sticker-cell-7001").is_some() && cx.debug_bounds("sticker-cell-7002").is_some());

    // The search matches tags and hides non-matching stickers.
    cx.simulate_input("greet");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sticker-cell-7001").is_some());
    assert!(cx.debug_bounds("sticker-cell-7002").is_none());

    let pos = cx.debug_bounds("sticker-cell-7001").expect("sticker").center();
    cx.simulate_click(pos, Modifiers::default());
    cx.run_until_parked();
    let (_, request) = lock_sent(&backend.sent).last().cloned().expect("sticker request");
    assert_eq!(request.sticker_ids, vec![Snowflake(7001)]);
    assert!(request.content.is_none());
    assert!(view.read_with(cx, |v, _| !matches!(v.overlay, Overlay::EmojiPicker(_))), "picker closes after sending");
    drop(rt);
}

#[gpui_kit::test]
fn error_modal_event_opens_the_official_small_modal_and_escape_closes_it(cx: &mut TestAppContext) {
    use crate::backend::{ErrorModalKind, UiEvent};

    let (rt, _backend, view, cx) = open_emoji_channel(cx);
    view.update(cx, |v, cx| {
        v.handle_events(vec![UiEvent::ErrorModal(ErrorModalKind::PinFailed { unpin: false, dm_restricted: false })], cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::ErrorModal(m) if m.title == "Failed to pin message" && m.body == "Something went wrong. Try again later.")));
    assert!(cx.debug_bounds("error-modal-title").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    drop(rt);
}

#[gpui_kit::test]
fn gif_tab_only_on_gif_enabled_instances_and_shows_results_and_errors(cx: &mut TestAppContext) {
    use crate::backend::UiEvent;
    use crate::ui::emoji_picker::ExpressionTab;
    use crate::ui::emoji_picker::expressions::GifLoad;
    use fluxer_client_core::rest::Gif;

    let (rt, _backend, view, cx) = open_emoji_channel(cx);
    // Default (discovery without `services.gif_enabled`): no GIF tab, no composer GIF button.
    assert!(cx.debug_bounds("composer-gifs").is_none());

    view.update(cx, |v, cx| {
        v.backend.set_gif_enabled_for_test(true);
        cx.notify();
    });
    draw(cx);
    let gif_btn = cx.debug_bounds("composer-gifs").expect("GIF button on gif-enabled instances").center();
    cx.simulate_click(gif_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Gifs)));
    assert!(cx.debug_bounds("expression-tab-GIFs").is_some());
    assert!(cx.debug_bounds("gif-picker-panel").is_some());

    // A newer result list renders one tile per GIF; a failure shows the error state.
    let gif = |id: &str, w: u32, h: u32| Gif {
        id: id.to_owned(),
        slug: String::new(),
        provider: String::new(),
        title: String::new(),
        url: format!("https://example.test/{id}"),
        src: String::new(),
        proxy_src: String::new(),
        width: w,
        height: h,
    };
    view.update(cx, |v, cx| {
        let seq = match &v.overlay {
            Overlay::EmojiPicker(p) => p.gifs.seq,
            _ => panic!("picker open"),
        };
        v.handle_events(vec![UiEvent::GifsLoaded { seq, result: Ok(vec![gif("a", 200, 100), gif("b", 100, 200)]) }], cx);
    });
    draw(cx);
    assert!(cx.debug_bounds("gif-tile-0").is_some() && cx.debug_bounds("gif-tile-1").is_some());
    view.update(cx, |v, cx| {
        let seq = match &v.overlay {
            Overlay::EmojiPicker(p) => p.gifs.seq,
            _ => panic!("picker open"),
        };
        v.handle_events(vec![UiEvent::GifsLoaded { seq, result: Err("403".to_owned()) }], cx);
    });
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::EmojiPicker(p) if p.gifs.load == GifLoad::Failed)));
    drop(rt);
}

#[gpui_kit::test]
fn gif_pick_respects_auto_send_setting_and_shift_draft(cx: &mut TestAppContext) {
    use crate::backend::{UiEvent, lock_sent};
    use crate::ui::emoji_picker::ExpressionTab;
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::{Gif, UserSettingsPatch};
    use serde_json::json;

    let (rt, backend, view, cx) = open_emoji_channel(cx);
    let composer = focus_composer(&view, cx);
    view.update(cx, |v, cx| {
        v.backend.set_gif_enabled_for_test(true);
        cx.notify();
    });
    draw(cx);

    let sample_gif = |id: &str| Gif {
        id: id.to_owned(),
        slug: id.to_owned(),
        provider: "klipy".to_owned(),
        title: format!("Gif {id}"),
        url: format!("https://example.test/gif/{id}"),
        src: String::new(),
        proxy_src: String::new(),
        width: 200,
        height: 100,
    };

    let open_gif_tab_with = |view: &gpui_kit::Entity<crate::client_view::ClientView>, cx: &mut gpui_kit::VisualTestContext, gif: Gif| {
        let gif_btn = cx.debug_bounds("composer-gifs").expect("GIF button").center();
        cx.simulate_click(gif_btn, Modifiers::default());
        cx.run_until_parked();
        draw(cx);
        view.update(cx, |v, cx| {
            let seq = match &v.overlay {
                Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Gifs => p.gifs.seq,
                _ => panic!("GIF picker not open"),
            };
            v.handle_events(vec![UiEvent::GifsLoaded { seq, result: Ok(vec![gif]) }], cx);
        });
        draw(cx);
    };

    // 1. Default (auto_send_klipy_gifs == true): picking a GIF registers share once,
    // normalizes the klipy share URL, sends exactly once, and leaves composer draft empty.
    assert!(UserSettingsPatch::auto_send_klipy_gifs(&backend.state().user_settings.raw));
    open_gif_tab_with(&view, cx, sample_gif("auto1"));
    let tile = cx.debug_bounds("gif-tile-0").expect("gif tile").center();
    let sent_before = lock_sent(&backend.sent).len();
    let shares_before = lock_sent(&backend.sent_gif_shares).len();
    cx.simulate_click(tile, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let sent_after = lock_sent(&backend.sent);
    assert_eq!(sent_after.len(), sent_before + 1, "auto-send ON should send exactly once");
    assert_eq!(sent_after.last().unwrap().1.content.as_deref(), Some("https://klipy.com/gifs/auto1"));
    drop(sent_after);
    assert_eq!(lock_sent(&backend.sent_gif_shares).len(), shares_before + 1, "share should register exactly once");
    assert_eq!(lock_sent(&backend.sent_gif_shares).last().unwrap().0, "auto1");
    assert_eq!(composer_text(&composer, cx), "");
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));

    // 2. Shift-click while auto-send ON inserts normalized share URL into composer draft without sending and keeps picker open.
    open_gif_tab_with(&view, cx, sample_gif("shift1"));
    let tile = cx.debug_bounds("gif-tile-0").expect("gif tile").center();
    let sent_before = lock_sent(&backend.sent).len();
    let shares_before = lock_sent(&backend.sent_gif_shares).len();
    cx.simulate_click(tile, Modifiers::shift());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(lock_sent(&backend.sent).len(), sent_before, "shift-click must not auto-send");
    assert_eq!(lock_sent(&backend.sent_gif_shares).len(), shares_before + 1, "shift-click still registers share once");
    assert_eq!(composer_text(&composer, cx), "https://klipy.com/gifs/shift1 ");
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::EmojiPicker(_))));
    view.update_in(cx, |v, window, cx| v.close_overlay(window, cx));
    cx.run_until_parked();
    draw(cx);

    // Clear composer before testing auto-send OFF.
    composer.update_in(cx, |s, window, cx| s.set_value("", window, cx));
    draw(cx);

    // 3. Toggle auto_send_klipy_gifs OFF via server USER_SETTINGS_UPDATE: normal click appends to draft exactly once without sending.
    let off_patch = UserSettingsPatch::with_auto_send_klipy_gifs(&backend.state().user_settings.raw, false).unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 10,
        d: json!({ "synced_preferences": off_patch.synced_preferences.unwrap() }),
    });
    assert!(!UserSettingsPatch::auto_send_klipy_gifs(&backend.state().user_settings.raw));

    open_gif_tab_with(&view, cx, sample_gif("draft1"));
    let tile = cx.debug_bounds("gif-tile-0").expect("gif tile").center();
    let sent_before = lock_sent(&backend.sent).len();
    let shares_before = lock_sent(&backend.sent_gif_shares).len();
    cx.simulate_click(tile, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(lock_sent(&backend.sent).len(), sent_before, "auto-send OFF must not send message");
    assert_eq!(lock_sent(&backend.sent_gif_shares).len(), shares_before + 1, "auto-send OFF still registers share once");
    assert_eq!(composer_text(&composer, cx), "https://klipy.com/gifs/draft1 ");
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));

    // 4. Appending onto existing non-empty draft follows official `appendText` (`prev.is_empty() ? '' : ' '`),
    // including when the prior draft already ends with a space.
    composer.update_in(cx, |s, window, cx| s.set_value("look ", window, cx));
    draw(cx);
    open_gif_tab_with(&view, cx, sample_gif("draft2"));
    let tile = cx.debug_bounds("gif-tile-0").expect("gif tile").center();
    let sent_before = lock_sent(&backend.sent).len();
    let shares_before = lock_sent(&backend.sent_gif_shares).len();
    cx.simulate_click(tile, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(lock_sent(&backend.sent).len(), sent_before, "auto-send OFF must still draft only");
    assert_eq!(lock_sent(&backend.sent_gif_shares).len(), shares_before + 1);
    assert_eq!(composer_text(&composer, cx), "look  https://klipy.com/gifs/draft2 ");

    // 5. Re-enabling auto_send_klipy_gifs resumes immediate single send and percent-encodes slugs with spaces.
    let on_patch = UserSettingsPatch::with_auto_send_klipy_gifs(&backend.state().user_settings.raw, true).unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 11,
        d: json!({ "synced_preferences": on_patch.synced_preferences.unwrap() }),
    });
    assert!(UserSettingsPatch::auto_send_klipy_gifs(&backend.state().user_settings.raw));
    open_gif_tab_with(&view, cx, sample_gif("hello world"));
    let tile = cx.debug_bounds("gif-tile-0").expect("gif tile").center();
    let sent_before = lock_sent(&backend.sent).len();
    let shares_before = lock_sent(&backend.sent_gif_shares).len();
    cx.simulate_click(tile, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let sent_after = lock_sent(&backend.sent);
    assert_eq!(sent_after.len(), sent_before + 1, "re-enabled auto-send should send exactly once");
    assert_eq!(sent_after.last().unwrap().1.content.as_deref(), Some("https://klipy.com/gifs/hello%20world"));
    drop(sent_after);
    assert_eq!(lock_sent(&backend.sent_gif_shares).len(), shares_before + 1);
    assert_eq!(lock_sent(&backend.sent_gif_shares).last().unwrap().0, "hello world");
    assert_eq!(composer_text(&composer, cx), "look  https://klipy.com/gifs/draft2 ");

    // Also verify Klipy `clips` path preservation + encoded URL slug decoding round-trip
    // (`https://klipy.com/clips/hello%20clip` -> share_id `hello clip` -> `https://klipy.com/clips/hello%20clip`).
    let encoded_url_gif = Gif {
        id: "fallback-id".to_owned(),
        slug: String::new(),
        provider: "klipy".to_owned(),
        title: "Encoded Clip".to_owned(),
        url: "https://klipy.com/clips/hello%20clip".to_owned(),
        src: String::new(),
        proxy_src: String::new(),
        width: 200,
        height: 100,
    };
    open_gif_tab_with(&view, cx, encoded_url_gif);
    let tile = cx.debug_bounds("gif-tile-0").expect("gif tile").center();
    let sent_before = lock_sent(&backend.sent).len();
    let shares_before = lock_sent(&backend.sent_gif_shares).len();
    cx.simulate_click(tile, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(lock_sent(&backend.sent).len(), sent_before + 1);
    assert_eq!(
        lock_sent(&backend.sent).last().unwrap().1.content.as_deref(),
        Some("https://klipy.com/clips/hello%20clip")
    );
    assert_eq!(lock_sent(&backend.sent_gif_shares).len(), shares_before + 1);
    assert_eq!(lock_sent(&backend.sent_gif_shares).last().unwrap().0, "hello clip");

    // Verify Tenor slug handling matches official `TenorUtils.ts`:
    // no double-encoding (`view/hello%20world`), preserve case (`VIEW/cat-123`),
    // reject non-locale prefix (`notlocale/view/cat-123` -> fallback to `id`),
    // and accept valid locale prefix (`en-US/view/happy-cat-42`).
    for (id, slug, url, expected_share_id, expected_url) in [
        (
            "t1",
            "view/hello%20world",
            "https://tenor.com/view/hello%20world",
            "view/hello%20world",
            "https://tenor.com/view/hello%20world",
        ),
        (
            "t2",
            "VIEW/cat-123",
            "https://tenor.com/view/cat-123",
            "VIEW/cat-123",
            "https://tenor.com/VIEW/cat-123",
        ),
        (
            "fallback",
            "",
            "https://tenor.com/notlocale/view/cat-123",
            "fallback",
            "https://tenor.com/view/fallback",
        ),
        (
            "t4",
            "",
            "https://tenor.com/en-US/view/happy-cat-42",
            "view/happy-cat-42",
            "https://tenor.com/view/happy-cat-42",
        ),
    ] {
        let tenor_gif = Gif {
            id: id.to_owned(),
            slug: slug.to_owned(),
            provider: "tenor".to_owned(),
            title: "Tenor".to_owned(),
            url: url.to_owned(),
            src: String::new(),
            proxy_src: String::new(),
            width: 200,
            height: 100,
        };
        open_gif_tab_with(&view, cx, tenor_gif);
        let tile = cx.debug_bounds("gif-tile-0").expect("gif tile").center();
        let sent_before = lock_sent(&backend.sent).len();
        let shares_before = lock_sent(&backend.sent_gif_shares).len();
        cx.simulate_click(tile, Modifiers::default());
        cx.run_until_parked();
        draw(cx);
        assert_eq!(lock_sent(&backend.sent).len(), sent_before + 1);
        assert_eq!(
            lock_sent(&backend.sent).last().unwrap().1.content.as_deref(),
            Some(expected_url),
            "tenor share URL mismatch for id={id} slug={slug} url={url}"
        );
        assert_eq!(lock_sent(&backend.sent_gif_shares).len(), shares_before + 1);
        assert_eq!(
            lock_sent(&backend.sent_gif_shares).last().unwrap().0,
            expected_share_id,
            "tenor share ID mismatch for id={id} slug={slug} url={url}"
        );
    }

    // 6. When `can_send` is false, picking a GIF neither sends, drafts, nor registers a share.
    open_gif_tab_with(&view, cx, sample_gif("blocked"));
    view.update(cx, |v, _| v.can_send = false);
    let sent_before = lock_sent(&backend.sent).len();
    let shares_before = lock_sent(&backend.sent_gif_shares).len();
    let draft_before = composer_text(&composer, cx);
    view.update_in(cx, |v, window, cx| v.emoji_picker_pick_gif(sample_gif("blocked"), false, window, cx));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(lock_sent(&backend.sent).len(), sent_before, "can_send=false must not send");
    assert_eq!(lock_sent(&backend.sent_gif_shares).len(), shares_before, "can_send=false must not register share");
    assert_eq!(composer_text(&composer, cx), draft_before, "can_send=false must not modify draft");

    drop(rt);
}

#[gpui_kit::test]
fn gif_favorites_honor_save_as_saved_media_for_starring_and_preview(cx: &mut TestAppContext) {
    use crate::backend::{UiEvent, lock_sent};
    use crate::ui::emoji_picker::ExpressionTab;
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::Gif;
    use serde_json::json;

    let (rt, backend, view, cx) = open_emoji_channel(cx);
    let composer = focus_composer(&view, cx);
    let _ = composer;
    view.update(cx, |v, cx| {
        v.backend.set_gif_enabled_for_test(true);
        cx.notify();
    });
    draw(cx);
    let gif = Gif {
        id: "cat".to_owned(),
        slug: "cat".to_owned(),
        provider: "klipy".to_owned(),
        title: "Cat".to_owned(),
        url: "https://klipy.com/gifs/cat".to_owned(),
        src: "https://cdn.example.test/cat.gif".to_owned(),
        proxy_src: "https://cdn.example.test/cat_proxy.gif".to_owned(),
        width: 200,
        height: 120,
    };
    let gif_btn = cx.debug_bounds("composer-gifs").expect("GIF button").center();
    cx.simulate_click(gif_btn, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    view.update(cx, |v, cx| {
        let seq = match &v.overlay {
            Overlay::EmojiPicker(p) if p.active_tab == ExpressionTab::Gifs => p.gifs.seq,
            _ => panic!("GIF picker not open"),
        };
        v.handle_events(vec![UiEvent::GifsLoaded { seq, result: Ok(vec![gif.clone()]) }], cx);
    });
    draw(cx);
    assert!(cx.debug_bounds("gif-favorite-btn-0").is_some(), "GIF tile renders favorite star");
    assert!(cx.debug_bounds("gif-favorites-preview").is_none(), "no favorites yet");

    let wait_sent = |cx: &mut VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if lock_sent(&backend.sent_settings).len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for favorite GIF patch");
            rt.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            });
        }
    };
    let wait_pending_clear = |cx: &mut VisualTestContext, url: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if view.read_with(cx, |v, _| !v.gif_favorite_pending.contains_key(url)) {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for favorite GIF completion");
            rt.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            });
        }
    };

    // Default `saveAsSavedMedia=false`: starring writes a URL-only favoriteGifs entry.
    let sent_before = lock_sent(&backend.sent_settings).len();
    let star = cx.debug_bounds("gif-favorite-btn-0").expect("star button").center();
    cx.simulate_click(star, Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    wait_pending_clear(cx, &gif.url);
    let url_only_snapshot = {
        let sent = lock_sent(&backend.sent_settings);
        let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
        let parsed = fluxer_client_core::rest::UserSettingsPatch::favorite_gifs(&json!({ "synced_preferences": &encoded }));
        assert!(!parsed.save_as_saved_media);
        assert_eq!(parsed.entries.len(), 1);
        let entry = &parsed.entries[0];
        assert_eq!(entry.url, gif.url);
        assert_eq!(entry.proxy_url, gif.proxy_src);
        assert_eq!((entry.width, entry.height), (200, 120));
        encoded
    };

    // Confirmed local entry previews in the GIF tab and toggling removes it.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 10,
        d: json!({ "synced_preferences": &url_only_snapshot }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    draw(cx);
    assert!(cx.debug_bounds("gif-favorite-preview-0").is_some(), "URL-only favorite preview rendered");

    let sent_before = lock_sent(&backend.sent_settings).len();
    view.update(cx, |v, cx| v.emoji_picker_toggle_gif_favorite(gif.clone(), cx));
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    wait_pending_clear(cx, &gif.url);
    {
        let sent = lock_sent(&backend.sent_settings);
        let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
        let parsed = fluxer_client_core::rest::UserSettingsPatch::favorite_gifs(&json!({ "synced_preferences": encoded }));
        assert!(parsed.entries.is_empty(), "second star removes URL-only entry");
    }

    // `saveAsSavedMedia=true` uses saved media memes for previews instead of URL-only entries.
    let enabled_snapshot = fluxer_client_core::rest::UserSettingsPatch::with_favorite_gifs_save_as_saved_media(
        &json!({ "synced_preferences": &url_only_snapshot }),
        true,
    )
    .unwrap()
    .synced_preferences
    .unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 11,
        d: json!({ "synced_preferences": &enabled_snapshot }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    draw(cx);
    assert!(
        cx.debug_bounds("gif-favorite-preview-0").is_some(),
        "existing URL-only entries remain previewed even after enabling saved media"
    );
    let saved_media_empty_snapshot = fluxer_client_core::rest::UserSettingsPatch::with_favorite_gifs_save_as_saved_media(
        &json!({}),
        true,
    )
    .unwrap()
    .synced_preferences
    .unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 12,
        d: json!({ "synced_preferences": &saved_media_empty_snapshot }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    draw(cx);
    assert!(
        cx.debug_bounds("gif-favorites-preview").is_none(),
        "with saved-media mode on and no local entries, no preview until a saved GIF meme exists"
    );
    backend.state().apply(&Dispatch {
        t: "FAVORITE_MEME_CREATE".to_owned(),
        s: 13,
        d: json!({
            "id": "900",
            "name": "Cat",
            "content_type": "image/gif",
            "is_gifv": true,
            "url": "https://cdn.example.test/cat_proxy.gif",
            "gif_slug": "cat",
            "gif_provider": "klipy"
        }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    draw(cx);
    assert!(cx.debug_bounds("gif-favorite-preview-0").is_some(), "saved media GIF preview rendered");

    drop(rt);
}

#[test]
fn static_gif_preview_url_forces_still_webp_and_preserves_other_params() {
    use crate::ui::emoji_picker::expressions::static_gif_preview_url;

    assert_eq!(
        static_gif_preview_url("https://media.example.test/cat.gif?width=320&height=240&animated=true&format=gif"),
        "https://media.example.test/cat.gif?width=320&height=240&format=webp&animated=false"
    );
    assert_eq!(
        static_gif_preview_url("https://media.example.test/cat.gif"),
        "https://media.example.test/cat.gif?format=webp&animated=false"
    );
    assert_eq!(static_gif_preview_url("not-a-valid-url"), "not-a-valid-url");
}

#[gpui_kit::test]
fn emoji_picker_gif_hover_updates_and_resets_cleanly(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = crate::tests::backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    view.update_in(cx, |v, window, cx| {
        v.open_expression_picker(
            crate::ui::emoji_picker::sections::PickerTarget::Composer,
            crate::ui::emoji_picker::ExpressionTab::Gifs,
            gpui_kit::point(gpui_kit::px(100.), gpui_kit::px(100.)),
            window,
            cx,
        );
    });
    draw(cx);

    let url = "https://media.example.test/hover.gif".to_owned();
    view.update(cx, |v, cx| v.emoji_picker_gif_hover(url.clone(), true, cx));
    assert_eq!(
        view.read_with(cx, |v, _| match &v.overlay {
            Overlay::EmojiPicker(p) => p.hovered_gif_url.clone(),
            _ => None,
        }),
        Some(url.clone())
    );
    view.update(cx, |v, cx| v.emoji_picker_gif_hover(url, false, cx));
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::EmojiPicker(p) if p.hovered_gif_url.is_none())));

    view.update(cx, |v, cx| v.emoji_picker_gif_hover("https://media.example.test/a.gif".to_owned(), true, cx));
    view.update_in(cx, |v, window, cx| {
        v.expression_picker_select_tab(crate::ui::emoji_picker::ExpressionTab::Emojis, window, cx);
    });
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::EmojiPicker(p) if p.hovered_gif_url.is_none())));

    drop(rt);
}
