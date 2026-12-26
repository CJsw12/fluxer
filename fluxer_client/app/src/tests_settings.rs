//! Headless UI tests for the minimal settings modal.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::TestAppContext;

use crate::client_view::ClientEvent;
use crate::tests::{backend_with_fixture, draw, focus_composer, open_client, runtime};
use crate::theme::{self, Theme, ThemeKind};
use crate::ui::l10n;
use crate::ui::overlay::Overlay;
use crate::ui::settings::SettingsTab;
use crate::backend::lock_sent;

struct LocaleGuard;

impl Drop for LocaleGuard {
    fn drop(&mut self) {
        l10n::set_locale("en-US");
    }
}

#[gpui_kit::test]
fn settings_modal_updates_theme_switches_locale_and_logs_out(cx: &mut TestAppContext) {
    let _guard = LocaleGuard;
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    let logged_out = Arc::new(AtomicBool::new(false));
    let logged_out_flag = logged_out.clone();
    let _sub = cx.update(|_window, cx| {
        cx.subscribe(&view, move |_, ev: &ClientEvent, _| {
            if *ev == ClientEvent::LoggedOut {
                logged_out_flag.store(true, Ordering::SeqCst);
            }
        })
    });

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::Settings(_))));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));

    // Reopen and switch theme to Light -> Dark
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    view.update_in(cx, |v, window, cx| v.settings_set_theme(ThemeKind::Light, window, cx));
    cx.run_until_parked();
    draw(cx);
    let (kind, bg, expected_light) = cx.update(|_window, cx| {
        (theme::kind(cx), Theme::current(cx).background, Theme::light(cx).background)
    });
    assert_eq!(kind, ThemeKind::Light);
    assert_eq!(bg, expected_light);

    view.update_in(cx, |v, window, cx| v.settings_set_theme(ThemeKind::Dark, window, cx));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(cx.update(|_window, cx| theme::kind(cx)), ThemeKind::Dark);
    assert_eq!(
        cx.update(|_window, cx| Theme::current(cx).background),
        cx.update(|_window, cx| Theme::dark(cx).background)
    );

    view.update_in(cx, |v, window, cx| v.settings_set_theme(ThemeKind::Darker, window, cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_window, cx| Theme::current(cx).background),
        cx.update(|_window, cx| Theme::darker(cx).background)
    );
    view.update_in(cx, |v, window, cx| v.settings_set_theme(ThemeKind::Black, window, cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_window, cx| Theme::current(cx).background),
        cx.update(|_window, cx| Theme::black(cx).background)
    );

    // Switches mirror notifier.enabled, notifier.sounds_enabled, autostart, and close_to_tray
    view.update(cx, |v, cx| {
        v.settings_set_notifications(false, cx);
        v.settings_set_sounds(false, cx);
        v.settings_set_autostart(true, cx);
        v.settings_set_close_to_tray(false, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(!v.notifier.enabled);
        assert!(!v.notifier.sounds_enabled);
        assert!(!v.prefs.data.notifications);
        assert!(!v.prefs.data.sounds);
        assert!(v.prefs.data.autostart);
        assert!(!v.prefs.data.close_to_tray);
    });

    // Switch locale to Korean
    view.update(cx, |v, cx| v.settings_set_locale("ko", cx));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(l10n::current().locale(), "ko");
    assert_eq!(l10n::tr("Log out"), "로그아웃");
    assert_eq!(
        lock_sent(&backend.sent_settings)
            .iter()
            .filter_map(|p| p.theme.as_deref())
            .collect::<Vec<_>>(),
        vec!["light", "dark", "dark_legacy", "coal"]
    );
    assert_eq!(
        lock_sent(&backend.sent_settings)
            .iter()
            .filter_map(|p| p.locale.as_deref())
            .collect::<Vec<_>>(),
        vec!["ko"]
    );

    // Logout confirmation emits ClientEvent::LoggedOut
    view.update(cx, |v, cx| v.settings_prompt_logout(true, cx));
    cx.run_until_parked();
    draw(cx);
    let confirm_bounds = cx.debug_bounds("settings-logout-confirm").expect("confirm button drawn");
    cx.simulate_click(confirm_bounds.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    assert!(logged_out.load(Ordering::SeqCst));
    drop(rt);
}

#[gpui_kit::test]
fn settings_modal_updates_voice_volumes(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::Settings(_))));

    let voice_tab = cx.debug_bounds("settings-tab-voice").expect("voice tab drawn");
    cx.simulate_click(voice_tab.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    // Default voice prefs
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.voice_input_device, None);
        assert_eq!(v.prefs.data.voice_output_device, None);
        assert_eq!(v.prefs.data.voice_input_volume, 100);
        assert_eq!(v.prefs.data.voice_output_volume, 100);
    });

    for selector in ["voice-input-vol-reset", "voice-output-vol-reset"] {
        assert!(cx.debug_bounds(selector).is_none(), "{selector} should be hidden at 100");
    }

    for (selector, key) in [("voice-input-volume", "left"), ("voice-output-volume", "right")] {
        let slider = cx.debug_bounds(selector).expect("volume slider drawn");
        cx.simulate_click(slider.center(), gpui_kit::Modifiers::default());
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        draw(cx);
    }
    for selector in ["voice-input-vol-reset", "voice-output-vol-reset"] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector} should be drawn when not 100");
    }
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.voice_input_volume, 90);
        assert_eq!(v.prefs.data.voice_output_volume, 110);
    });

    view.update_in(cx, |v, window, cx| {
        v.apply_settings_effect(crate::settings_model::SettingsEffect::VoiceInputVolumeChanged(0), window, cx);
        v.apply_settings_effect(crate::settings_model::SettingsEffect::VoiceOutputVolumeChanged(250), window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.voice_input_volume, 0);
        assert_eq!(v.prefs.data.voice_output_volume, 200);
    });

    for selector in ["voice-input-vol-reset", "voice-output-vol-reset"] {
        let reset = cx.debug_bounds(selector).expect("volume reset drawn");
        cx.simulate_click(reset.center(), gpui_kit::Modifiers::default());
        cx.run_until_parked();
        draw(cx);
    }
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.voice_input_volume, 100);
        assert_eq!(v.prefs.data.voice_output_volume, 100);
    });

    drop(rt);
}

#[gpui_kit::test]
fn settings_modal_updates_reduced_motion(cx: &mut TestAppContext) {
    use crate::prefs::ReducedMotionPref;
    use crate::settings_model::SettingsEffect;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::Settings(_))));

    let a11y_tab = cx.debug_bounds("settings-tab-accessibility").expect("accessibility tab drawn");
    cx.simulate_click(a11y_tab.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    for selector in ["reduced-motion-system", "reduced-motion-on", "reduced-motion-off", "settings-a11y-voice-join-double-click"] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector} should be drawn");
    }

    view.update_in(cx, |v, window, cx| {
        v.apply_settings_effect(SettingsEffect::ReducedMotionChanged(ReducedMotionPref::On), window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|_window, cx| cx.reduce_motion()));
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.reduced_motion, ReducedMotionPref::On);
    });

    view.update_in(cx, |v, window, cx| {
        v.apply_settings_effect(SettingsEffect::ReducedMotionChanged(ReducedMotionPref::Off), window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(!cx.update(|_window, cx| cx.reduce_motion()));
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.reduced_motion, ReducedMotionPref::Off);
    });

    view.update_in(cx, |v, window, cx| {
        v.apply_settings_effect(SettingsEffect::ReducedMotionChanged(ReducedMotionPref::System), window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(!cx.update(|_window, cx| cx.reduce_motion()));
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.reduced_motion, ReducedMotionPref::System);
    });

    drop(rt);
}

#[gpui_kit::test]
fn os_notifications_disabled_shows_dismissible_global_notice(cx: &mut TestAppContext) {
    use crate::notify::DesktopNotificationStatus;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    let selector = "desktop-notification-nagbar";
    draw(cx);
    assert!(cx.debug_bounds(selector).is_none());
    view.update(cx, |view, cx| {
        view.notifier.enabled = true;
        view.notifier.desktop_status = DesktopNotificationStatus::Disabled;
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds(selector).is_some());
    view.update(cx, |view, cx| {
        view.prefs.dismiss_desktop_notification_notice();
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds(selector).is_none());
}

#[gpui_kit::test]
fn settings_modal_selects_enumerated_voice_devices(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        v.select_settings_tab(SettingsTab::VoiceVideo, cx);
        v.audio_devices = crate::audio_devices::AudioDeviceLists {
            input_devices: vec!["Built-in Mic".to_owned(), "USB Mic".to_owned()],
            output_devices: vec!["Headphones".to_owned(), "Speakers".to_owned()],
            ..Default::default()
        };
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("voice-refresh-devices").is_some());
    let select = |cx: &mut gpui_kit::VisualTestContext, selector, keys| {
        let trigger = cx.debug_bounds(selector).expect("device select drawn");
        cx.simulate_click(trigger.center(), gpui_kit::Modifiers::default());
        cx.run_until_parked();
        draw(cx);
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        draw(cx);
    };

    select(cx, "voice-input-device", "down down enter");
    select(cx, "voice-output-device", "down enter");
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.voice_input_device.as_deref(), Some("USB Mic"));
        assert_eq!(v.prefs.data.voice_output_device.as_deref(), Some("Headphones"));
    });

    select(cx, "voice-input-device", "up up enter");
    select(cx, "voice-output-device", "up enter");
    view.read_with(cx, |v, _| {
        assert_eq!(v.prefs.data.voice_input_device, None);
        assert_eq!(v.prefs.data.voice_output_device, None);
    });

    drop(rt);
}

#[gpui_kit::test]
fn settings_modal_renders_all_update_statuses(cx: &mut TestAppContext) {
    use crate::updater::UpdateStatus;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::Settings(_))));

    let adv_tab = cx.debug_bounds("settings-tab-advanced").expect("advanced tab drawn");
    cx.simulate_click(adv_tab.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-check-updates").is_some());

    // Checking
    view.update(cx, |v, cx| {
        v.update_status = UpdateStatus::Checking;
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-update-checking").is_some());

    // UpToDate
    view.update(cx, |v, cx| {
        v.update_status = UpdateStatus::UpToDate {
            current: "0.1.0".to_owned(),
            latest: "0.1.0".to_owned(),
        };
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-update-uptodate").is_some());

    // Available without asset + Open release page only
    let release_url = "https://github.com/CJsw12/fluxer/releases/tag/v0.2.0".to_owned();
    view.update(cx, |v, cx| {
        v.update_status = UpdateStatus::Available {
            current: "0.1.0".to_owned(),
            latest: "0.2.0".to_owned(),
            release_url: release_url.clone(),
            asset_name: None,
            asset_url: None,
            checksum_url: None,
            manifest: None,
        };
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-update-available").is_some());
    assert!(cx.debug_bounds("settings-download-update").is_none());
    assert!(cx.debug_bounds("settings-open-release").is_some());

    // Available with Windows asset + Download update button
    view.update(cx, |v, cx| {
        v.update_status = UpdateStatus::Available {
            current: "0.1.0".to_owned(),
            latest: "0.2.0".to_owned(),
            release_url,
            asset_name: Some("fluxer_client-windows-x86_64.zip".to_owned()),
            asset_url: Some(
                "https://github.com/CJsw12/fluxer/releases/download/v0.2.0/fluxer_client-windows-x86_64.zip"
                    .to_owned(),
            ),
            checksum_url: Some(
                "https://github.com/CJsw12/fluxer/releases/download/v0.2.0/SHA256SUMS.txt".to_owned(),
            ),
            manifest: None,
        };
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-update-available").is_some());
    assert!(cx.debug_bounds("settings-download-update").is_some());
    assert!(cx.debug_bounds("settings-open-release").is_some());

    // Downloading
    view.update(cx, |v, cx| {
        v.update_status = UpdateStatus::Downloading {
            latest: "0.2.0".to_owned(),
        };
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-update-downloading").is_some());

    // Downloaded (verified & unverified)
    view.update(cx, |v, cx| {
        v.update_status = UpdateStatus::Downloaded {
            latest: "0.2.0".to_owned(),
            path: "C:\\Users\\test\\AppData\\Local\\FluxerClient\\updates\\fluxer_client-windows-x86_64.zip"
                .to_owned(),
            sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            verified: true,
            manifest: None,
        };
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-update-downloaded").is_some());
    assert!(cx.debug_bounds("settings-update-unsigned").is_some(), "an unsigned asset shows why it cannot be installed");
    assert!(cx.debug_bounds("settings-restart-to-update").is_none());

    #[cfg(windows)]
    {
        use gpui_kit::component::WindowExt as _;
        view.update(cx, |v, cx| {
            v.update_status = UpdateStatus::Downloaded {
                latest: "0.2.0".to_owned(),
                path: "fluxer.zip".to_owned(),
                sha256: "ab".repeat(32),
                verified: true,
                manifest: Some(crate::update_manifest::SignedManifest::signed(
                    "0.2.0",
                    &"ab".repeat(32),
                    &crate::update_manifest::test_key(),
                )),
            };
            cx.notify();
        });
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("settings-update-unsigned").is_none());
        assert!(cx.debug_bounds("settings-restart-to-update").is_some(), "signed download offers a restart button");
        // The button runs this same handler (the card may sit below the visible part of the tab).
        view.update_in(cx, |v, window, cx| v.confirm_apply_update(window, cx));
        cx.run_until_parked();
        draw(cx);
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)), "the card asks before restarting");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(view.read_with(cx, |v, _| matches!(&v.update_status, UpdateStatus::Downloaded { .. })));
    }

    view.update(cx, |v, cx| {
        v.update_status = UpdateStatus::Downloaded {
            latest: "0.2.0".to_owned(),
            path: "C:\\Users\\test\\AppData\\Local\\FluxerClient\\updates\\fluxer_client-windows-x86_64.zip"
                .to_owned(),
            sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            verified: false,
            manifest: None,
        };
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-update-downloaded").is_some());

    // Error
    view.update(cx, |v, cx| {
        v.update_status = UpdateStatus::Error("Network error".to_owned());
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-update-error").is_some());

    drop(rt);
}

#[gpui_kit::test]
fn settings_modal_switches_tabs_filters_search_and_closes(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    draw(cx);

    // Default tab is Appearance and renders the live preview card.
    view.read_with(cx, |v, _| match &v.overlay {
        Overlay::Settings(modal) => assert_eq!(modal.active_tab, SettingsTab::Appearance),
        _ => panic!("expected settings overlay"),
    });
    assert!(cx.debug_bounds("settings-appearance-preview").is_some());
    assert!(cx.debug_bounds("settings-density-compact").is_some());

    // Switch through tabs via sidebar clicks (including official Profile card, Privacy, Themes, Messages & Media, Keybinds, and sub-section tree).
    assert!(cx.debug_bounds("settings-subitem-theme").is_some(), "active Appearance tab expands sub-section tree");
    let profile_card = cx.debug_bounds("settings-profile-card").expect("clickable profile card drawn");
    cx.simulate_click(profile_card.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    view.read_with(cx, |v, _| match &v.overlay {
        Overlay::Settings(modal) => assert_eq!(modal.active_tab, SettingsTab::Profile),
        _ => panic!("expected settings overlay"),
    });
    assert!(cx.debug_bounds("settings-profile-customization").is_some());

    for (selector, expected_tab, body_selector) in [
        ("settings-tab-account", SettingsTab::Account, "settings-account-passkeys"),
        ("settings-tab-privacy", SettingsTab::PrivacySafety, "settings-privacy-dm"),
        ("settings-tab-themes", SettingsTab::Themes, "settings-theme-swatch-dark"),
        ("settings-tab-notifications", SettingsTab::Notifications, "settings-notifications"),
        ("settings-tab-chat", SettingsTab::MessagesMedia, "settings-chat-display"),
        ("settings-tab-voice", SettingsTab::VoiceVideo, "voice-refresh-devices"),
        ("settings-tab-accessibility", SettingsTab::Accessibility, "reduced-motion-system"),
        ("settings-tab-language", SettingsTab::Language, "settings-locale-list"),
        ("settings-tab-keybinds", SettingsTab::Keybinds, "settings-keybinds-list"),
        ("settings-tab-advanced", SettingsTab::Advanced, "settings-check-updates"),
        ("settings-tab-appearance", SettingsTab::Appearance, "settings-appearance-preview"),
    ] {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} drawn"));
        cx.simulate_click(bounds.center(), gpui_kit::Modifiers::default());
        cx.run_until_parked();
        draw(cx);
        view.read_with(cx, |v, _| match &v.overlay {
            Overlay::Settings(modal) => assert_eq!(modal.active_tab, expected_tab),
            _ => panic!("expected settings overlay"),
        });
        assert!(cx.debug_bounds(body_selector).is_some(), "{body_selector} should be drawn for {selector}");
    }

    // Search filters sidebar tabs and displays matching sections in the content pane.
    view.update_in(cx, |v, window, cx| {
        if let Overlay::Settings(modal) = &v.overlay {
            modal.search.update(cx, |input, cx| input.set_value("voice", window, cx));
        }
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-tab-voice").is_some());
    assert!(cx.debug_bounds("settings-tab-appearance").is_none());
    assert!(cx.debug_bounds("settings-tab-language").is_none());
    assert!(cx.debug_bounds("voice-refresh-devices").is_some());

    // Clearing search restores all tabs and the active tab view.
    view.update_in(cx, |v, window, cx| {
        if let Overlay::Settings(modal) = &v.overlay {
            modal.search.update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-tab-appearance").is_some());
    assert!(cx.debug_bounds("settings-tab-language").is_some());
    assert!(cx.debug_bounds("settings-appearance-preview").is_some());

    // Close button dismisses the modal.
    let close_bounds = cx.debug_bounds("settings-close").expect("settings close button drawn");
    cx.simulate_click(close_bounds.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));

    drop(rt);
}

#[gpui_kit::test]
fn appearance_theme_swatches_sliders_and_custom_titlebar_render(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, vcx) = open_client(cx, backend, events);

    view.update_in(vcx, |v, window, cx| v.open_settings(window, cx));
    vcx.run_until_parked();
    draw(vcx);

    assert!(vcx.debug_bounds("settings-open-themes-tab").is_some());
    assert!(vcx.debug_bounds("settings-font-slider").is_some());
    assert!(vcx.debug_bounds("settings-zoom-slider").is_some());

    let themes_link = vcx.debug_bounds("settings-open-themes-tab").expect("open themes link").center();
    vcx.simulate_click(themes_link, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);

    assert!(vcx.debug_bounds("settings-theme-swatch-dark").is_some());
    assert!(vcx.debug_bounds("settings-theme-swatch-light").is_some());
    assert!(vcx.debug_bounds("settings-theme-swatch-dark_legacy").is_some());
    assert!(vcx.debug_bounds("settings-theme-swatch-coal").is_some());
    assert!(vcx.debug_bounds("settings-theme-swatch-system").is_some());

    let coal = vcx.debug_bounds("settings-theme-swatch-coal").expect("coal swatch").center();
    vcx.simulate_click(coal, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert_eq!(vcx.update(|_, cx| crate::theme::kind(cx)), crate::theme::ThemeKind::Black);

    drop(rt);
}

#[gpui_kit::test]
fn account_tab_renders_passkeys_and_handles_credential_events(cx: &mut TestAppContext) {
    use fluxer_client_core::rest::WebAuthnCredential;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, vcx) = open_client(cx, backend, events);

    view.update_in(vcx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(crate::ui::settings::SettingsTab::Account, cx);
    });
    vcx.run_until_parked();
    draw(vcx);

    assert!(vcx.debug_bounds("settings-account-passkeys").is_some());
    assert!(vcx.debug_bounds("settings-passkey-add-btn").is_some());

    view.update(vcx, |v, cx| {
        v.handle_events(
            vec![crate::backend::UiEvent::WebAuthnCredentialsLoaded {
                result: Ok(vec![WebAuthnCredential {
                    id: "cred-test-1".to_owned(),
                    name: "YubiKey 5C".to_owned(),
                    created_at: Some("2026-11-23".to_owned()),
                    last_used_at: None,
                }]),
            }],
            cx,
        );
    });
    vcx.run_until_parked();
    draw(vcx);

    view.read_with(vcx, |v, _| {
        let Overlay::Settings(modal) = &v.overlay else {
            panic!("expected settings overlay");
        };
        assert!(!modal.passkey_loading);
        assert_eq!(modal.passkeys.len(), 1);
        assert_eq!(modal.passkeys[0].name, "YubiKey 5C");
    });

    drop(rt);
}

#[gpui_kit::test]
fn m5_user_area_popout_and_interactive_settings_prefs_work(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, vcx) = open_client(cx, backend, events);

    // Home button renders brand icon.
    assert!(vcx.debug_bounds("rail-home-icon").is_some());

    // Clicking user-panel-profile toggles the dedicated bottom-left UserAreaPopout.
    let profile_row = vcx.debug_bounds("user-panel-profile").expect("user-panel-profile").center();
    vcx.simulate_click(profile_row, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("user-area-popout").is_some());
    assert!(vcx.debug_bounds("user-area-status-row").is_some());
    assert!(vcx.debug_bounds("user-area-switch-accounts").is_some());
    assert!(vcx.debug_bounds("user-area-copy-user-id").is_some());
    // Hovering the status row opens the status submenu.
    view.update(vcx, |v, cx| {
        v.user_area_submenu = Some(crate::ui::user_panel::UserAreaSubmenu::Status);
        cx.notify();
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("user-area-status-online").is_some());
    assert!(vcx.debug_bounds("user-area-status-dnd").is_some());
    assert!(vcx.debug_bounds("user-area-edit-profile").is_some());

    // Clicking Edit Profile in UserAreaPopout closes the popout and opens Settings on Profile tab.
    let edit_prof = vcx.debug_bounds("user-area-edit-profile").unwrap().center();
    vcx.simulate_click(edit_prof, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("user-area-popout").is_none());
    view.read_with(vcx, |v, _| {
        let Overlay::Settings(modal) = &v.overlay else {
            panic!("expected settings overlay");
        };
        assert_eq!(modal.active_tab, crate::ui::settings::SettingsTab::Profile);
    });

    // Switch to Voice & Video tab and toggle Push to Talk + Noise Suppression.
    view.update(vcx, |v, cx| {
        v.select_settings_tab(crate::ui::settings::SettingsTab::VoiceVideo, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-input-mode-ptt").is_some());

    let custom_btn = vcx.debug_bounds("settings-voice-profile-custom").unwrap().center();
    vcx.simulate_click(custom_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-ns-backend-combo").is_some());
    assert!(vcx.debug_bounds("settings-vad-threshold").is_none());
    let auto_switch = vcx.debug_bounds("settings-vad-auto-threshold").unwrap().center();
    vcx.simulate_click(auto_switch, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-vad-threshold").is_some());
    vcx.simulate_click(auto_switch, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-vad-threshold").is_none());

    let ptt_btn = vcx.debug_bounds("settings-input-mode-ptt").unwrap().center();
    vcx.simulate_click(ptt_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.prefs.data.voice_push_to_talk);
    });

    drop(rt);
}

#[gpui_kit::test]
fn m7_guild_rail_hover_indicator_and_full_video_voice_settings_work(cx: &mut TestAppContext) {
    use crate::client_view::RailHoverTarget;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, vcx) = open_client(cx, backend, events);

    // Home is selected by default -> 40px indicator pill on home, none on favorites.
    assert!(vcx.debug_bounds("rail-pill-home").is_some());
    assert!(vcx.debug_bounds("rail-pill-favorites").is_none());

    // Hovering Favorites shows its 20px indicator pill!
    view.update(vcx, |v, cx| {
        v.set_rail_hover(RailHoverTarget::Favorites, true, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    let fav_pill_hover = vcx.debug_bounds("rail-pill-favorites").expect("hovered favorites pill");
    assert!((f32::from(fav_pill_hover.size.height) - 20.0).abs() < 0.5);

    // Clicking Favorites selects it -> 40px indicator pill on favorites!
    let fav_btn = vcx.debug_bounds("rail-favorites-btn").expect("favorites button").center();
    vcx.simulate_click(fav_btn, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    let fav_pill_sel = vcx.debug_bounds("rail-pill-favorites").expect("selected favorites pill");
    assert!((f32::from(fav_pill_sel.size.height) - 40.0).abs() < 0.5);

    // Hovering Home while Favorites is selected shows 20px indicator pill on Home!
    view.update(vcx, |v, cx| {
        v.set_rail_hover(RailHoverTarget::Home, true, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    let home_pill_hover = vcx.debug_bounds("rail-pill-home").expect("hovered home pill");
    assert!((f32::from(home_pill_hover.size.height) - 20.0).abs() < 0.5);

    // Open Settings -> Voice & Video and exercise video codec, resolution, fps, bitrate, voice profile, mic test.
    view.update_in(vcx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(crate::ui::settings::SettingsTab::VoiceVideo, cx);
    });
    vcx.run_until_parked();
    draw(vcx);

    for sel in [
        "settings-voice-profile-custom",
        "settings-auto-gain-control",
        "settings-mic-test-btn",
        "settings-mic-test-meter",
        "settings-camera-quality-combo",
        "settings-mirror-camera",
        "settings-video-res-combo",
        "settings-video-fps-combo",
        "settings-video-bitrate-combo",
        "settings-open-advanced-media",
    ] {
        assert!(vcx.debug_bounds(sel).is_some(), "{sel} must be rendered in Voice & Video tab");
    }

    for pre_sel in ["settings-voice-profile-custom", "settings-input-mode-ptt"] {
        let pt = vcx.debug_bounds(pre_sel).expect(pre_sel).center();
        vcx.simulate_click(pt, gpui_kit::Modifiers::default());
        vcx.run_until_parked();
        draw(vcx);
    }
    for sel in [
        "settings-ns-backend-combo",
        "settings-echo-cancellation",
        "settings-ptt-delay-combo",
    ] {
        assert!(vcx.debug_bounds(sel).is_some(), "{sel} must be rendered in custom PTT mode");
    }

    let sec_pt = vcx.debug_bounds("settings-subitem-audio").expect("settings-subitem-audio").center();
    vcx.simulate_click(sec_pt, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);

    // Open PTT release delay combobox and pick 500ms.
    let scroll_pos = vcx.debug_bounds("settings-voice-profile-custom").expect("scroll anchor").center();
    vcx.simulate_event(gpui_kit::ScrollEvent {
        position: scroll_pos,
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-400.))),
        ..Default::default()
    });
    vcx.run_until_parked();
    draw(vcx);
    let ptt_delay_pt = vcx.debug_bounds("settings-ptt-delay-combo").expect("settings-ptt-delay-combo").center();
    vcx.simulate_click(ptt_delay_pt, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    let ptt_delay_opt_pt = vcx.debug_bounds("settings-ptt-delay-500").expect("settings-ptt-delay-500").center();
    vcx.simulate_click(ptt_delay_opt_pt, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);

    // Open Noise suppression combobox and pick DeepFilterNet while it is scrolled in view.
    let ns_pt = vcx.debug_bounds("settings-ns-backend-combo").expect("settings-ns-backend-combo").center();
    vcx.simulate_click(ns_pt, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    let ns_opt_pt = vcx
        .debug_bounds("settings-ns-backend-deep_filter")
        .expect("settings-ns-backend-deep_filter")
        .center();
    vcx.simulate_click(ns_opt_pt, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);

    for click_sel in ["settings-voice-profile-custom", "settings-mic-test-btn"] {
        if click_sel == "settings-mic-test-btn" {
            let scroll_pos = vcx.debug_bounds("settings-voice-profile-custom").expect("scroll anchor").center();
            vcx.simulate_event(gpui_kit::ScrollEvent {
                position: scroll_pos,
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-400.))),
                ..Default::default()
            });
            vcx.run_until_parked();
            draw(vcx);
        }
        let pt = vcx.debug_bounds(click_sel).expect(click_sel).center();
        vcx.simulate_click(pt, gpui_kit::Modifiers::default());
        vcx.run_until_parked();
        draw(vcx);
        if click_sel == "settings-mic-test-btn" {
            vcx.simulate_event(gpui_kit::ScrollEvent {
                position: pt,
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(800.))),
                ..Default::default()
            });
            vcx.run_until_parked();
            draw(vcx);
        }
    }

    let sec_pt = vcx.debug_bounds("settings-subitem-video").expect("settings-subitem-video").center();
    vcx.simulate_click(sec_pt, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);

    for (combo_sel, option_sel) in [
        ("settings-camera-quality-combo", "settings-camera-res-1080p"),
        ("settings-video-res-combo", "settings-video-res-1440p"),
        ("settings-video-fps-combo", "settings-video-fps-30"),
        ("settings-video-bitrate-combo", "settings-video-bitrate-8000"),
    ] {
        let combo_pt = vcx.debug_bounds(combo_sel).expect(combo_sel).center();
        vcx.simulate_click(combo_pt, gpui_kit::Modifiers::default());
        vcx.run_until_parked();
        draw(vcx);
        let opt_pt = vcx.debug_bounds(option_sel).expect(option_sel).center();
        vcx.simulate_click(opt_pt, gpui_kit::Modifiers::default());
        vcx.run_until_parked();
        draw(vcx);
    }

    view.read_with(vcx, |v, _| {
        assert_eq!(v.prefs.data.voice_processing_mode, "custom");
        assert_eq!(v.prefs.data.voice_noise_suppression_backend, "deep_filter");
        assert_eq!(v.prefs.data.voice_ptt_release_delay_ms, 500);
        assert!(v.mic_test_active);
        assert_eq!(v.prefs.data.camera_resolution, "1080p");
        assert_eq!(v.prefs.data.video_resolution, "1440p");
        assert_eq!(v.prefs.data.video_fps, 30);
        assert_eq!(v.prefs.data.video_bitrate_kbps, 8000);
    });

    // Clicking "Open advanced media settings" switches to Advanced -> Media.
    let adv_pt = vcx.debug_bounds("settings-open-advanced-media").expect("settings-open-advanced-media").center();
    vcx.simulate_click(adv_pt, gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| match &v.overlay {
        crate::ui::overlay::Overlay::Settings(m) => {
            assert_eq!(m.active_tab, crate::ui::settings::SettingsTab::Advanced);
            assert_eq!(m.active_section, Some("advanced-settings-media"));
        }
        _ => panic!("expected Settings overlay"),
    });

    drop(rt);
}

#[gpui_kit::test]
fn settings_modal_new_tabs_deeplinks_search_and_privacy_work(cx: &mut TestAppContext) {
    use fluxer_client_core::rest::{DeveloperApplication, DeveloperApplicationBot, UserConnection};

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, vcx) = open_client(cx, backend.clone(), events);

    // Deep link: fluxer://scene/settings/windows -> WindowsApp tab
    view.update_in(vcx, |v, window, cx| {
        assert!(v.apply_scene_deep_link("settings/windows", window, cx));
    });
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| match &v.overlay {
        Overlay::Settings(modal) => assert_eq!(modal.active_tab, SettingsTab::WindowsApp),
        _ => panic!("expected settings overlay"),
    });
    assert!(vcx.debug_bounds("settings-windows-app-tab").is_some());
    assert!(vcx.debug_bounds("settings-windows-autostart").is_some());
    assert!(vcx.debug_bounds("settings-windows-close-to-tray").is_some());

    // Deep link: fluxer://scene/settings/connections -> Connections tab + loaded event rendering
    view.update_in(vcx, |v, window, cx| {
        assert!(v.apply_scene_deep_link("settings/connections", window, cx));
    });
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| match &v.overlay {
        Overlay::Settings(modal) => assert_eq!(modal.active_tab, SettingsTab::Connections),
        _ => panic!("expected settings overlay"),
    });
    assert!(vcx.debug_bounds("settings-connections-tab").is_some());

    view.update(vcx, |v, cx| {
        v.handle_events(
            vec![crate::backend::UiEvent::ConnectionsLoaded {
                result: Ok(vec![UserConnection {
                    id: "conn-1".to_owned(),
                    kind: "domain".to_owned(),
                    name: "fluxer.dev".to_owned(),
                    verified: true,
                    visibility_flags: 1,
                    sort_order: 0,
                    provider_id: None,
                    url: Some("https://fluxer.dev".to_owned()),
                }]),
            }],
            cx,
        );
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-connection-card-conn-1").is_some());

    // Deep link: fluxer://scene/settings/applications -> Applications tab + detail view
    view.update_in(vcx, |v, window, cx| {
        assert!(v.apply_scene_deep_link("settings/applications", window, cx));
    });
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| match &v.overlay {
        Overlay::Settings(modal) => assert_eq!(modal.active_tab, SettingsTab::Applications),
        _ => panic!("expected settings overlay"),
    });
    assert!(vcx.debug_bounds("settings-applications-tab").is_some());
    assert!(vcx.debug_bounds("settings-applications-create").is_some());
    assert!(vcx.debug_bounds("settings-applications-docs").is_some());

    view.update(vcx, |v, cx| {
        v.handle_events(
            vec![crate::backend::UiEvent::ApplicationsLoaded {
                result: Ok(vec![DeveloperApplication {
                    id: "700000000000000001".to_owned(),
                    name: "My Test Bot".to_owned(),
                    redirect_uris: vec!["https://example.org/cb".to_owned()],
                    bot_public: true,
                    bot_require_code_grant: false,
                    bot: Some(DeveloperApplicationBot {
                        id: "700000000000000002".to_owned(),
                        username: "testbot".to_owned(),
                        discriminator: "0001".to_owned(),
                        avatar: None,
                        bio: None,
                        banner: None,
                        flags: None,
                    }),
                }]),
            }],
            cx,
        );
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-application-item-700000000000000001").is_some());

    view.update(vcx, |v, cx| {
        v.settings_select_application("700000000000000001".to_owned(), cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-application-detail").is_some());
    assert!(vcx.debug_bounds("settings-application-back").is_some());

    // Privacy tab renders enhanced sections and sends non-destructive privacy patches
    view.update(vcx, |v, cx| {
        v.select_settings_tab(SettingsTab::PrivacySafety, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    for sel in [
        "settings-profile-privacy-0",
        "settings-profile-privacy-2",
        "settings-allow-guild-dms",
        "settings-allow-bot-dms",
        "settings-incoming-call-select",
        "settings-group-dm-add-select",
        "settings-sensitive-friend-1",
        "settings-sensitive-other-2",
        "settings-sensitive-guild-1",
        "settings-privacy-data-export",
        "settings-privacy-data-deletion",
    ] {
        assert!(vcx.debug_bounds(sel).is_some(), "{sel} should be drawn in Privacy tab");
    }

    // Search filter finds Applications, Connections, and Windows app tabs
    for (query, expected_sel, hidden_sel) in [
        ("applications", "settings-tab-applications", "settings-tab-appearance"),
        ("connections", "settings-tab-connections", "settings-tab-language"),
        ("windows", "settings-tab-windows", "settings-tab-keybinds"),
    ] {
        view.update_in(vcx, |v, window, cx| {
            if let Overlay::Settings(modal) = &v.overlay {
                modal.search.update(cx, |input, cx| input.set_value(query, window, cx));
            }
            cx.notify();
        });
        vcx.run_until_parked();
        draw(vcx);
        assert!(vcx.debug_bounds(expected_sel).is_some(), "{expected_sel} should match query '{query}'");
        assert!(vcx.debug_bounds(hidden_sel).is_none(), "{hidden_sel} should be filtered out for '{query}'");
    }

    drop(rt);
}

#[gpui_kit::test]
fn keybinds_tab_editing_recording_conflicts_search_reset_and_runtime_dispatch(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, vcx) = open_client(cx, backend, events);
    vcx.update(|_, cx| crate::shortcuts::bind_keys(cx));

    // Open settings and switch to Keybinds tab.
    view.update_in(vcx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Keybinds, cx);
    });
    vcx.run_until_parked();
    draw(vcx);

    assert!(vcx.debug_bounds("settings-keybinds-list").is_some());
    assert!(vcx.debug_bounds("settings-keybinds-search").is_some());
    assert!(vcx.debug_bounds("settings-keybinds-add").is_some());
    assert!(vcx.debug_bounds("settings-keybinds-disable-builtins").is_some());
    assert!(vcx.debug_bounds("settings-keybinds-custom-empty").is_some());
    assert!(vcx.debug_bounds("settings-keybinds-reset-all").is_none());

    // Add a custom keybind via the Add button.
    let add_btn = vcx.debug_bounds("settings-keybinds-add").expect("add button drawn");
    vcx.simulate_click(add_btn.center(), gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);

    assert!(vcx.debug_bounds("settings-keybind-custom-row-kb-1").is_some());
    assert!(vcx.debug_bounds("settings-keybinds-reset-all").is_some());

    // Select action "nav_quick_switcher" from the dropdown.
    let action_btn = vcx
        .debug_bounds("settings-keybind-action-kb-1")
        .expect("action dropdown drawn");
    vcx.simulate_click(action_btn.center(), gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-keybind-action-menu-kb-1").is_some());
    view.update(vcx, |v, cx| {
        v.settings_set_custom_keybind_action("kb-1", Some("nav_quick_switcher".to_owned()), cx);
    });
    vcx.run_until_parked();
    draw(vcx);

    // Start recording and press Escape -> cancels recording without closing settings.
    view.update_in(vcx, |v, window, cx| {
        v.settings_toggle_record_keybind("kb-1".to_owned(), window, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(view.read_with(vcx, |v, _| v.is_recording_keybind()));

    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    draw(vcx);
    assert!(!view.read_with(vcx, |v, _| v.is_recording_keybind()));
    assert!(view.read_with(vcx, |v, _| matches!(v.overlay, Overlay::Settings(_))));

    // Start recording and press Ctrl+K -> pauses built-in QuickSwitcher and records "ctrl-k".
    view.update_in(vcx, |v, window, cx| {
        v.settings_toggle_record_keybind("kb-1".to_owned(), window, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    vcx.simulate_keystrokes("ctrl-k");
    vcx.run_until_parked();
    draw(vcx);
    assert!(!view.read_with(vcx, |v, _| v.is_recording_keybind()));
    assert!(view.read_with(vcx, |v, _| matches!(v.overlay, Overlay::Settings(_))));
    view.read_with(vcx, |v, _| {
        assert_eq!(v.prefs.data.custom_keybinds[0].combo, "ctrl-k");
    });

    // Re-record to Alt+J for runtime dispatch test.
    view.update_in(vcx, |v, window, cx| {
        v.settings_toggle_record_keybind("kb-1".to_owned(), window, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    vcx.simulate_keystrokes("alt-j");
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.prefs.data.custom_keybinds[0].combo, "alt-j");
    });

    // Add a second custom keybind with the same combo -> conflict badge appears.
    view.update(vcx, |v, cx| {
        let id2 = v.settings_add_custom_keybind(Some("misc_search".to_owned()), cx);
        v.settings_set_custom_keybind_combo(&id2, "alt-j".to_owned(), cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-keybind-conflict-kb-1").is_some());
    assert!(vcx.debug_bounds("settings-keybind-conflict-kb-2").is_some());

    // Disabling kb-2 clears the conflict badge.
    view.update(vcx, |v, cx| {
        v.settings_set_custom_keybind_enabled("kb-2", false, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-keybind-conflict-kb-1").is_none());

    // Real-time search filters custom and default keybinds.
    view.update_in(vcx, |v, window, cx| {
        if let Overlay::Settings(modal) = &v.overlay {
            modal.keybinds_search.update(cx, |input, cx| input.set_value("zzzz-no-match", window, cx));
        }
        cx.notify();
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-keybinds-custom-no-match").is_some());
    assert!(vcx.debug_bounds("settings-keybinds-defaults-no-match").is_some());

    view.update_in(vcx, |v, window, cx| {
        if let Overlay::Settings(modal) = &v.overlay {
            modal.keybinds_search.update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-keybind-custom-row-kb-1").is_some());

    // Close settings and verify runtime shortcut execution:
    // 1. Built-in ToggleQuickSwitcher is overridden by kb-1, so dispatching it does nothing.
    view.update_in(vcx, |v, window, cx| {
        v.close_overlay(window, cx);
        v.focus_root(window, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(view.read_with(vcx, |v, _| matches!(v.overlay, Overlay::None)));
    vcx.dispatch_action(crate::shortcuts::ToggleQuickSwitcher);
    vcx.run_until_parked();
    draw(vcx);
    assert!(
        view.read_with(vcx, |v, _| matches!(v.overlay, Overlay::None)),
        "overridden built-in ToggleQuickSwitcher should be suppressed"
    );

    // 2. Custom combo Alt+J opens QuickSwitcher.
    vcx.simulate_keystrokes("alt-j");
    vcx.run_until_parked();
    draw(vcx);
    assert!(
        view.read_with(vcx, |v, _| matches!(v.overlay, Overlay::QuickSwitcher(_))),
        "custom keybind alt-j should trigger nav_quick_switcher"
    );

    // 3. Disable built-ins suppresses built-in OpenSearch.
    view.update_in(vcx, |v, window, cx| {
        v.close_overlay(window, cx);
        v.settings_set_disable_builtin_keybinds(true, cx);
        v.focus_root(window, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    vcx.dispatch_action(crate::shortcuts::OpenSearch);
    vcx.run_until_parked();
    draw(vcx);
    assert!(view.read_with(vcx, |v, _| v.search.is_none()));

    // 4. Reset to defaults confirmation modal resets custom keybinds and disable_builtin_keybinds.
    view.update_in(vcx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Keybinds, cx);
        v.settings_set_keybinds_confirm_reset(true, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert!(vcx.debug_bounds("settings-keybinds-reset-confirm").is_some());
    let confirm_btn = vcx
        .debug_bounds("settings-keybinds-reset-confirm-btn")
        .expect("confirm reset button drawn");
    vcx.simulate_click(confirm_btn.center(), gpui_kit::Modifiers::default());
    vcx.run_until_parked();
    draw(vcx);
    view.read_with(vcx, |v, _| {
        assert!(v.prefs.data.custom_keybinds.is_empty());
        assert!(!v.prefs.data.disable_builtin_keybinds);
        assert!(v.prefs.data.disabled_builtin_actions.is_empty());
    });
    assert!(vcx.debug_bounds("settings-keybinds-custom-empty").is_some());

    drop(rt);
}

#[gpui_kit::test]
fn settings_modal_theme_tokens_and_rendering_across_dark_and_light(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, vcx) = open_client(cx, backend, events);

    let (dark, light) = vcx.update(|_window, cx| (Theme::dark(cx), Theme::light(cx)));

    // Dark/light theme tokens used by settings modal and overlay must be distinct and ordered.
    assert_ne!(dark.background_tertiary, light.background_tertiary);
    assert_ne!(dark.background_header_secondary, light.background_header_secondary);
    assert_ne!(dark.background_secondary, light.background_secondary);
    assert_ne!(dark.background_secondary_lighter, light.background_secondary_lighter);
    assert_ne!(dark.background_modifier_accent, light.background_modifier_accent);
    assert_ne!(dark.foreground, light.foreground);
    assert_ne!(dark.muted_foreground, light.muted_foreground);
    assert_ne!(dark.text_tertiary, light.text_tertiary);
    assert_ne!(dark.hover_bg, light.hover_bg);
    assert_ne!(dark.divider, light.divider);

    for theme in [&dark, &light] {
        assert_ne!(theme.background_tertiary, theme.background_secondary);
        assert_ne!(theme.background_secondary_lighter, theme.background_tertiary);
        assert!(theme.background_modifier_accent.a > 0.0);
        assert_ne!(theme.foreground, theme.muted_foreground);
        assert_ne!(theme.muted_foreground, theme.text_tertiary);
        assert!(theme.on_fill.l > 0.9);
    }
    // Dark sidebar (background_tertiary) must remain lighter than content (background_secondary).
    assert!(dark.background_tertiary.l > dark.background_secondary.l);
    assert!(dark.background_header_secondary.l < light.background_header_secondary.l);

    // Render settings modal in Dark mode and verify core settings surfaces draw cleanly.
    view.update_in(vcx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Appearance, cx);
        v.settings_set_theme(ThemeKind::Dark, window, cx);
    });
    vcx.run_until_parked();
    draw(vcx);
    assert_eq!(vcx.update(|_window, cx| theme::kind(cx)), ThemeKind::Dark);
    for selector in [
        "settings-close",
        "settings-search",
        "settings-profile-card",
        "settings-logout",
        "settings-density-cozy",
        "settings-font-16",
    ] {
        assert!(
            vcx.debug_bounds(selector).is_some(),
            "expected {selector} to render in Dark theme"
        );
    }

    // Switch to Light mode and verify settings modal re-renders with light tokens.
    view.update_in(vcx, |v, window, cx| v.settings_set_theme(ThemeKind::Light, window, cx));
    vcx.run_until_parked();
    draw(vcx);
    assert_eq!(vcx.update(|_window, cx| theme::kind(cx)), ThemeKind::Light);
    assert_eq!(
        vcx.update(|_window, cx| Theme::current(cx).background_tertiary),
        light.background_tertiary
    );
    for selector in [
        "settings-close",
        "settings-search",
        "settings-profile-card",
        "settings-logout",
        "settings-density-cozy",
        "settings-font-16",
    ] {
        assert!(
            vcx.debug_bounds(selector).is_some(),
            "expected {selector} to render in Light theme"
        );
    }

    drop(rt);
}

#[test]
fn settings_logout_uses_settings_danger_text_mix() {
    // Official 1124 dark: `--settings-danger-text` (status danger 78% + text primary 22%) = #e8605f.
    let c = Theme::preview(ThemeKind::Dark).settings_danger_text.to_rgb();
    let rgb = [(c.r * 255.).round() as u8, (c.g * 255.).round() as u8, (c.b * 255.).round() as u8];
    // sRGB mixing rounds to within one step of the browser's result.
    for (got, want) in rgb.iter().zip([0xE8_u8, 0x60, 0x5F]) {
        assert!(got.abs_diff(want) <= 1, "{rgb:?}");
    }
}

#[gpui_kit::test]
fn advanced_tab_renders_official_rows_and_filters_by_toolbar_search(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    draw(cx);
    let adv_tab = cx.debug_bounds("settings-tab-advanced").expect("advanced tab drawn");
    cx.simulate_click(adv_tab.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    // Rows hidden by the official `isVisible` conditions in the desktop shell are not drawn.
    for hidden in [
        "appearance-show-download-button",
        "appearance-show-help-center-button",
        "appearance-show-plutonium-button",
        "accessibility-middle-click-autoscroll",
    ] {
        assert!(cx.debug_bounds(hidden).is_none(), "{hidden} must stay hidden");
    }
    for shown in [
        "chat-settings-strip-tracking",
        "advanced-pause-screen-share-preview",
        "advanced-hardware-acceleration",
        "client-developer-mode",
        "settings-check-updates",
    ] {
        assert!(cx.debug_bounds(shown).is_some(), "{shown} should be drawn");
    }

    // Clicking a sidebar sub-section selects it; the page scroll itself runs on the next real frame
    // (`ScrollAnchor::scroll_to`), which the headless `window.draw` helper never triggers, so the
    // scroll offset is verified in the live client instead.
    view.update_in(cx, |v, window, cx| {
        v.select_settings_section(SettingsTab::Advanced, "advanced-settings-chat", window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    view.read_with(cx, |v, _| match &v.overlay {
        Overlay::Settings(modal) => {
            assert_eq!(modal.active_section, Some("advanced-settings-chat"));
            assert_eq!(modal.advanced_anchors.len(), SettingsTab::Advanced.sections().len());
        }
        _ => panic!("expected settings overlay"),
    });

    // The toolbar search filters rows and hides the Rust-only updater section.
    view.update_in(cx, |v, window, cx| {
        if let Overlay::Settings(modal) = &v.overlay {
            modal.advanced_search.update(cx, |state, cx| state.set_value("developer", window, cx));
        }
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("client-developer-mode").is_some());
    assert!(cx.debug_bounds("advanced-hardware-acceleration").is_none());
    assert!(cx.debug_bounds("settings-check-updates").is_none());
}

/// Scrolls the Advanced page so `selector` is on screen (the headless frame never runs
/// `ScrollAnchor::scroll_to`), then returns its on-screen bounds.
fn scroll_advanced_row_into_view(
    view: &gpui_kit::Entity<crate::client_view::ClientView>,
    cx: &mut gpui_kit::VisualTestContext,
    selector: &'static str,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} drawn"));
    view.update_in(cx, |v, _window, _cx| {
        if let Overlay::Settings(modal) = &v.overlay {
            let current = modal.content_scroll.offset();
            let shift = gpui_kit::px(260.) - bounds.origin.y;
            modal.content_scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), current.y + shift));
        }
    });
    cx.run_until_parked();
    draw(cx);
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} drawn after scroll"))
}

#[gpui_kit::test]
fn advanced_configure_modal_opens_and_closes(cx: &mut TestAppContext) {
    use crate::ui::settings::AdvancedModalKind;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    draw(cx);
    let adv_tab = cx.debug_bounds("settings-tab-advanced").expect("advanced tab drawn");
    cx.simulate_click(adv_tab.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    let open_kind = |view: &gpui_kit::Entity<crate::client_view::ClientView>, cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| match &v.overlay {
            Overlay::Settings(modal) => modal.advanced_modal,
            _ => panic!("expected settings overlay"),
        })
    };
    assert_eq!(open_kind(&view, cx), None);

    // Each Configure button opens its own modal: the expression autocomplete SwitchGroup first.
    let configure = scroll_advanced_row_into_view(&view, cx, "chat-settings-expression-autocomplete");
    cx.simulate_click(configure.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(open_kind(&view, cx), Some(AdvancedModalKind::ExpressionAutocomplete));
    assert!(cx.debug_bounds("advanced-modal-close").is_some(), "modal header close button drawn");
    assert!(
        cx.debug_bounds("advanced-modal-expression-default-emojis").is_some(),
        "the four expression autocomplete switches are drawn"
    );

    // Escape closes only the modal; the settings overlay stays open.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(open_kind(&view, cx), None);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::Settings(_))));
    assert!(cx.debug_bounds("advanced-modal-close").is_none());

    // The encoder controls button opens a different modal, closed by its header button.
    let configure = scroll_advanced_row_into_view(&view, cx, "voice-video-screen-share-encoder-controls");
    cx.simulate_click(configure.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(open_kind(&view, cx), Some(AdvancedModalKind::EncoderControls));
    assert!(cx.debug_bounds("advanced-encoder-path").is_some(), "encoder path combobox drawn");
    let close = cx.debug_bounds("advanced-modal-close").expect("modal header close button drawn");
    cx.simulate_click(close.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(open_kind(&view, cx), None);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::Settings(_))));

    // The Screen share codec popup opens from its trigger, closes on second click, and Escape closes it.
    let codec = scroll_advanced_row_into_view(&view, cx, "voice-video-screen-share-codec");
    cx.simulate_click(codec.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let popup_open = |view: &gpui_kit::Entity<crate::client_view::ClientView>, cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| match &v.overlay {
            Overlay::Settings(modal) => modal.open_select,
            _ => None,
        })
    };
    assert_eq!(popup_open(&view, cx), Some("voice-video-screen-share-codec"));
    cx.simulate_click(codec.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(popup_open(&view, cx), None, "clicking an open dropdown trigger again closes it");
    cx.simulate_click(codec.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(popup_open(&view, cx), Some("voice-video-screen-share-codec"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(popup_open(&view, cx), None);
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::Settings(_))));

    drop(rt);
}

#[gpui_kit::test]
fn advanced_double_click_setting_drives_real_message_row_and_bounds(cx: &mut TestAppContext) {
    use fluxer_client_core::state::Snowflake;
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Point, Pixels, px, size};
    use crate::parity_probe::test_capture;
    use crate::ui::composer::ComposerMode;
    use crate::view_model::Place;

    let double_click_at = |cx: &mut gpui_kit::VisualTestContext, at: Point<Pixels>| {
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::default(),
                click_count,
            });
        }
        cx.run_until_parked();
        draw(cx);
    };

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    {
        let mut state = backend.state();
        let me = state.current_user_id().expect("fixture current user");
        let channel_id = Snowflake(11);
        let own_dispatch = fluxer_client_core::Dispatch {
            s: 2,
            t: "MESSAGE_CREATE".to_owned(),
            d: serde_json::json!({
                "id": "190000000000000099",
                "channel_id": channel_id.to_string(),
                "author": { "id": me.to_string(), "username": "me", "global_name": "Me" },
                "content": "my own message for double click",
                "timestamp": "2026-11-18T10:21:30.000000+00:00"
            }),
        };
        state.apply(&own_dispatch);
    }
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    view.update(cx, |v, cx| v.select_place(Place::Guild(Snowflake(1)), cx));
    cx.run_until_parked();
    draw(cx);

    let channel_id = view.read_with(cx, |v, _| v.selected_channel.expect("selected channel"));
    let (own_id, other_id) = view.read_with(cx, |v, _| {
        let rows = v.rows.borrow();
        let own = rows.iter().find(|r| r.actions.own && r.actions.sent).map(|r| r.id).expect("fixture own message");
        let other = rows.iter().find(|r| !r.actions.own && r.actions.sent).map(|r| r.id).expect("fixture other message");
        (own, other)
    });
    let own_sel: &'static str = Box::leak(format!("message-{}", own_id.0).into_boxed_str());
    let other_sel: &'static str = Box::leak(format!("message-{}", other_id.0).into_boxed_str());

    // 1. Default OFF: real double-click on either message row does not enter edit/reply.
    assert!(!view.read_with(cx, |v, _| v.prefs.advanced_flag("chat-settings-double-click-message-actions", false)));
    let own_bounds = cx.debug_bounds(own_sel).expect("own message row rendered");
    let other_bounds = cx.debug_bounds(other_sel).expect("other message row rendered");
    double_click_at(cx, own_bounds.center());
    assert!(matches!(view.read_with(cx, |v, _| v.composer_mode.mode().clone()), ComposerMode::Normal));
    double_click_at(cx, other_bounds.center());
    assert!(matches!(view.read_with(cx, |v, _| v.composer_mode.mode().clone()), ComposerMode::Normal));

    // 2. Toggle the real Advanced switch ON through Settings > Advanced.
    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-double-click-message-actions");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.prefs.advanced_flag("chat-settings-double-click-message-actions", false)));

    // 3. While an overlay (Settings) is open, double-click handler must be blocked.
    view.update_in(cx, |v, window, cx| {
        v.handle_message_double_click(channel_id, own_id, true, window, cx);
        v.handle_message_double_click(channel_id, other_id, false, window, cx);
    });
    assert!(matches!(view.read_with(cx, |v, _| v.composer_mode.mode().clone()), ComposerMode::Normal));

    // Close settings and verify real double-click interactions on rendered message rows.
    view.update_in(cx, |v, window, cx| v.close_overlay(window, cx));
    cx.run_until_parked();
    draw(cx);

    // 4. Own message real double-click -> Editing(own_id).
    let own_bounds = cx.debug_bounds(own_sel).expect("own message row rendered");
    double_click_at(cx, own_bounds.center());
    assert!(
        matches!(view.read_with(cx, |v, _| v.composer_mode.mode().clone()), ComposerMode::Editing(ref e) if e.message_id == own_id),
        "expected own message double-click to enter edit mode"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(matches!(view.read_with(cx, |v, _| v.composer_mode.mode().clone()), ComposerMode::Normal));

    // 5. Other message real double-click -> Replying(other_id).
    let other_bounds = cx.debug_bounds(other_sel).expect("other message row rendered");
    double_click_at(cx, other_bounds.center());
    assert!(
        matches!(view.read_with(cx, |v, _| v.composer_mode.mode().clone()), ComposerMode::Replying(ref r) if r.message_id == other_id),
        "expected other message double-click to enter reply mode"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(matches!(view.read_with(cx, |v, _| v.composer_mode.mode().clone()), ComposerMode::Normal));

    // 6. Check sender header and hovered action bar bounds in both cozy and compact modes.
    for (compact, header_flx) in [
        (false, "channel.user-message.message-author-info"),
        (true, "channel.compact-message-layout.compact-author-prefix.compact-author-prefix"),
    ] {
        let mode = if compact { "compact" } else { "cozy" };
        view.update(cx, |v, cx| v.settings_set_compact(compact, cx));
        cx.run_until_parked();
        draw(cx);
        let row_bounds = cx.debug_bounds(other_sel).expect("target message row rendered");
        cx.simulate_mouse_move(row_bounds.center(), None, Modifiers::default());
        cx.run_until_parked();
        let (_, entries) = test_capture(|| draw(cx));

        let header = entries
            .iter()
            .find(|e| e.flx == header_flx && e.w > 0.0 && e.h > 0.0)
            .unwrap_or_else(|| panic!("[{mode}] missing sender header `{header_flx}`"));
        assert!(
            header.w >= 20.0 && header.h >= 12.0 && header.h <= 40.0,
            "[{mode}] sender header bounds abnormal: {}x{}",
            header.w,
            header.h
        );
        let action_bar = entries
            .iter()
            .find(|e| e.flx == "channel.message-action-bar.message-action-bar-core.action-bar" && e.w > 0.0 && e.h > 0.0)
            .unwrap_or_else(|| panic!("[{mode}] missing hovered message action bar"));
        assert!(
            action_bar.w >= 60.0 && action_bar.h >= 24.0 && action_bar.h <= 44.0,
            "[{mode}] action bar bounds abnormal: {}x{}",
            action_bar.w,
            action_bar.h
        );
        assert!(
            action_bar.x >= f32::from(row_bounds.left()) && action_bar.right() <= f32::from(row_bounds.right()) + 2.0,
            "[{mode}] action bar escaped row horizontally: bar=({:.1}..{:.1}) row=({:.1}..{:.1})",
            action_bar.x,
            action_bar.right(),
            f32::from(row_bounds.left()),
            f32::from(row_bounds.right())
        );
    }

    // Verify double-click still works in compact mode as well.
    let own_bounds = cx.debug_bounds(own_sel).expect("own message row in compact mode");
    double_click_at(cx, own_bounds.center());
    assert!(
        matches!(view.read_with(cx, |v, _| v.composer_mode.mode().clone()), ComposerMode::Editing(ref e) if e.message_id == own_id),
        "expected own message double-click to enter edit mode in compact layout"
    );

    drop(rt);
}

#[gpui_kit::test]
fn advanced_auto_send_gifs_switch_persists_restores_and_handles_failed_save(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    // 1. Default state is ON (true).
    assert!(UserSettingsPatch::auto_send_klipy_gifs(&backend.state().user_settings.raw));

    // Open Settings > Advanced and click `chat-settings-auto-send-gifs` against the failing offline REST client.
    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);
    let wait_sent = |cx: &mut gpui_kit::VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if lock_sent(&backend.sent_settings).len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for queued settings patch");
            rt.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            });
        }
    };

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-auto-send-gifs");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    draw(cx);

    // Verify a single synced_preferences patch requesting false was sent with CAS hash.
    let off_snapshot = {
        let sent = lock_sent(&backend.sent_settings);
        assert_eq!(sent.len(), sent_before + 1, "expected exactly one settings patch on switch toggle");
        let patch = sent.last().unwrap();
        assert!(patch.synced_preferences_base_hash.is_some(), "synced_preferences patch must carry CAS hash");
        let encoded = patch.synced_preferences.clone().expect("synced_preferences payload");
        assert!(!UserSettingsPatch::auto_send_klipy_gifs(&json!({ "synced_preferences": &encoded })));
        encoded
    };

    // 2. Failed save (offline REST rejects): wait for the real `UiEvent::ActionFailed` event,
    // assert the error surface reports it, and confirm local synced_preferences stays at prior true state.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if view.read_with(cx, |v, _| {
            v.error.as_deref().is_some_and(|e| e.contains("Could not save settings"))
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for failed settings save UiEvent::ActionFailed (error={:?})",
            view.read_with(cx, |v, _| v.error.clone())
        );
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        });
        cx.run_until_parked();
    }
    draw(cx);
    assert!(
        UserSettingsPatch::auto_send_klipy_gifs(&backend.state().user_settings.raw),
        "failed save must keep previous auto_send_klipy_gifs=true"
    );

    // 3. Server-confirmed USER_SETTINGS_UPDATE transitions state to false, and clicking the switch again sends true.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 20,
        d: json!({ "synced_preferences": &off_snapshot }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    cx.run_until_parked();
    draw(cx);
    assert!(!UserSettingsPatch::auto_send_klipy_gifs(&backend.state().user_settings.raw));

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-auto-send-gifs");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    draw(cx);
    {
        let sent = lock_sent(&backend.sent_settings);
        assert_eq!(sent.len(), sent_before + 1, "expected second patch toggling back to true");
        let encoded = sent.last().unwrap().synced_preferences.as_deref().expect("synced_preferences payload");
        assert!(UserSettingsPatch::auto_send_klipy_gifs(&json!({ "synced_preferences": encoded })));
    }

    // 4. Restoration on fresh session via real READY payload carrying `user_settings.synced_preferences`.
    let (backend2, events2) = crate::backend::Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
    backend2.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-restore-gif-pref",
            "user": { "id": "100", "username": "me" },
            "user_settings": { "synced_preferences": &off_snapshot },
            "guilds": []
        }),
    });
    let (view2, cx2) = open_client(cx, backend2.clone(), events2);
    draw(cx2);
    assert!(
        !UserSettingsPatch::auto_send_klipy_gifs(&view2.read_with(cx2, |v, _| v.backend.state().user_settings.raw.clone())),
        "restored session from READY must read auto_send_klipy_gifs=false"
    );

    drop(rt);
}

#[gpui_kit::test]
fn advanced_strip_tracking_switch_persists_restores_and_handles_failed_save(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    // 1. Default state is OFF.
    assert!(!UserSettingsPatch::sanitize_urls(&backend.state().user_settings.raw));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let wait_sent = |cx: &mut gpui_kit::VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if lock_sent(&backend.sent_settings).len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for queued settings patch");
            rt.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            });
        }
    };

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-strip-tracking");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    draw(cx);

    // 2. A single synced_preferences patch enables sanitize_urls with CAS hash.
    let enabled_snapshot = {
        let sent = lock_sent(&backend.sent_settings);
        assert_eq!(sent.len(), sent_before + 1, "expected exactly one settings patch on switch toggle");
        let patch = sent.last().unwrap();
        assert!(patch.synced_preferences_base_hash.is_some(), "synced_preferences patch must carry CAS hash");
        let encoded = patch.synced_preferences.clone().expect("synced_preferences payload");
        assert!(UserSettingsPatch::sanitize_urls(&json!({ "synced_preferences": &encoded })));
        encoded
    };

    // 3. Failed save keeps the prior OFF state and reports the error.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if view.read_with(cx, |v, _| {
            v.error.as_deref().is_some_and(|e| e.contains("Could not save settings"))
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for failed settings save (error={:?})",
            view.read_with(cx, |v, _| v.error.clone())
        );
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        });
        cx.run_until_parked();
    }
    assert!(
        !UserSettingsPatch::sanitize_urls(&backend.state().user_settings.raw),
        "failed save must keep previous sanitize_urls=false"
    );

    // 4. Server-confirmed USER_SETTINGS_UPDATE enables it and clicking again disables it.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 20,
        d: json!({ "synced_preferences": &enabled_snapshot }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    cx.run_until_parked();
    draw(cx);
    assert!(UserSettingsPatch::sanitize_urls(&backend.state().user_settings.raw));

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-strip-tracking");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    draw(cx);
    {
        let sent = lock_sent(&backend.sent_settings);
        assert_eq!(sent.len(), sent_before + 1, "expected second patch disabling sanitize_urls");
        let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
        assert!(!UserSettingsPatch::sanitize_urls(&json!({ "synced_preferences": encoded })));
    }

    // 5. Restoration on a fresh session via READY carrying user_settings.synced_preferences.
    let (backend2, _events2) = crate::backend::Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
    backend2.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-restore-sanitize",
            "user": { "id": "100", "username": "me" },
            "user_settings": { "synced_preferences": &enabled_snapshot },
            "guilds": []
        }),
    });
    assert!(UserSettingsPatch::sanitize_urls(&backend2.state().user_settings.raw));

    // 6. Account isolation: a different account's READY without the preference falls back to OFF.
    backend2.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 2,
        d: json!({
            "session_id": "sess-other-account",
            "user": { "id": "300", "username": "other" },
            "guilds": []
        }),
    });
    assert!(!UserSettingsPatch::sanitize_urls(&backend2.state().user_settings.raw));

    drop(rt);
}

#[gpui_kit::test]
fn outgoing_messages_strip_tracking_urls_when_enabled(_cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use serde_json::json;

    let rt = runtime();
    let (backend, _events) = backend_with_fixture(&rt);
    let general = fluxer_client_core::state::Snowflake(11);
    let guild = fluxer_client_core::state::Snowflake(1);
    let enabled = UserSettingsPatch::with_sanitize_urls(&json!({}), true)
        .unwrap()
        .synced_preferences
        .unwrap();
    let disabled = UserSettingsPatch::with_sanitize_urls(
        &json!({ "synced_preferences": &enabled }),
        false,
    )
    .unwrap()
    .synced_preferences
    .unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 2,
        d: json!({ "synced_preferences": &enabled }),
    });

    let raw = "look https://example.com/post?utm_source=news&id=7 and `https://example.com/code?utm_source=keep`!";
    assert!(backend.send_message(general, raw.to_owned()));
    {
        let sent = lock_sent(&backend.sent);
        let (_, request) = sent.last().expect("message sent");
        assert_eq!(
            request.content.as_deref(),
            Some("look https://example.com/post?id=7 and `https://example.com/code?utm_source=keep`!")
        );
    }

    let target = crate::tests::msg_id(1);
    assert!(backend.send_reply(general, "reply https://youtu.be/abc?si=trackme&t=5".to_owned(), target, false));
    {
        let sent = lock_sent(&backend.sent);
        let (_, request) = sent.last().expect("reply sent");
        assert_eq!(request.content.as_deref(), Some("reply https://youtu.be/abc?t=5"));
    }

    backend.forward_message(
        1,
        general,
        Some(guild),
        target,
        vec![general],
        Some("comment https://example.com/a?utm_medium=email".to_owned()),
    );
    {
        let sent = lock_sent(&backend.sent);
        let comment = sent
            .iter()
            .rev()
            .find_map(|(_, request)| {
                request
                    .content
                    .as_deref()
                    .filter(|content| content.starts_with("comment "))
                    .map(str::to_owned)
            })
            .expect("forward comment sent");
        assert_eq!(comment, "comment https://example.com/a");
    }

    // Turning the preference off stops sanitizing new messages.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 3,
        d: json!({ "synced_preferences": &disabled }),
    });
    assert!(backend.send_message(general, "plain https://example.com/post?utm_source=news".to_owned()));
    {
        let sent = lock_sent(&backend.sent);
        let (_, request) = sent.last().expect("message sent");
        assert_eq!(request.content.as_deref(), Some("plain https://example.com/post?utm_source=news"));
    }

    drop(rt);
}

#[gpui_kit::test]
fn advanced_save_gif_favorites_switch_persists_bundle_restores_and_handles_failed_save(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::{FavoriteGifEntry, UserSettingsPatch};
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let entry = FavoriteGifEntry {
        url: "https://media.example.test/cat.gif".to_owned(),
        proxy_url: "https://media.example.test/cat_proxy.gif".to_owned(),
        width: 200,
        height: 120,
        ..Default::default()
    };
    let seeded = UserSettingsPatch::with_favorite_gif_added(&json!({}), &entry)
        .unwrap()
        .synced_preferences
        .unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 2,
        d: json!({ "synced_preferences": &seeded }),
    });
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);
    assert!(!UserSettingsPatch::favorite_gifs_save_as_saved_media(&backend.state().user_settings.raw));
    assert!(UserSettingsPatch::has_favorite_gif(&backend.state().user_settings.raw, &entry.url));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let wait_sent = |cx: &mut gpui_kit::VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if lock_sent(&backend.sent_settings).len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for queued settings patch");
            rt.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            });
        }
    };

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-save-gif-favorites");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    let enabled_snapshot = {
        let sent = lock_sent(&backend.sent_settings);
        let patch = sent.last().unwrap();
        assert!(patch.synced_preferences_base_hash.is_some(), "bundle patch must carry CAS hash");
        let encoded = patch.synced_preferences.clone().expect("synced_preferences payload");
        let parsed = UserSettingsPatch::favorite_gifs(&json!({ "synced_preferences": &encoded }));
        assert!(parsed.save_as_saved_media);
        assert_eq!(parsed.entries, vec![entry.clone()], "entry bundle must be preserved");
        encoded
    };

    // Failed save keeps the previous OFF state and reports the error.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if view.read_with(cx, |v, _| {
            v.error.as_deref().is_some_and(|e| e.contains("Could not save settings"))
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for failed settings save");
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        });
        cx.run_until_parked();
    }
    assert!(!UserSettingsPatch::favorite_gifs_save_as_saved_media(&backend.state().user_settings.raw));
    assert!(UserSettingsPatch::has_favorite_gif(&backend.state().user_settings.raw, &entry.url));

    // Confirmed snapshot enables the setting; clicking again disables it while keeping entries.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 3,
        d: json!({ "synced_preferences": &enabled_snapshot }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    cx.run_until_parked();
    draw(cx);
    assert!(UserSettingsPatch::favorite_gifs_save_as_saved_media(&backend.state().user_settings.raw));

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-save-gif-favorites");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    {
        let sent = lock_sent(&backend.sent_settings);
        let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
        let parsed = UserSettingsPatch::favorite_gifs(&json!({ "synced_preferences": encoded }));
        assert!(!parsed.save_as_saved_media);
        assert_eq!(parsed.entries, vec![entry.clone()]);
    }

    // Restoration on a fresh session via READY, then account isolation on another account.
    let (backend2, _events2) = crate::backend::Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
    backend2.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-restore-fav-gif",
            "user": { "id": "100", "username": "me" },
            "user_settings": { "synced_preferences": &enabled_snapshot },
            "guilds": []
        }),
    });
    let restored = UserSettingsPatch::favorite_gifs(&backend2.state().user_settings.raw);
    assert!(restored.save_as_saved_media);
    assert_eq!(restored.entries, vec![entry]);
    backend2.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 2,
        d: json!({
            "session_id": "sess-other-fav-gif",
            "user": { "id": "300", "username": "other" },
            "guilds": []
        }),
    });
    let other = UserSettingsPatch::favorite_gifs(&backend2.state().user_settings.raw);
    assert!(!other.save_as_saved_media);
    assert!(other.entries.is_empty());

    drop(rt);
}

#[gpui_kit::test]
fn advanced_skip_mark_all_as_read_switch_controls_inbox_confirm_dialog(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::state::Snowflake;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let general = Snowflake(11);
    let seed_unread = |seq: u64, delta: u64| {
        let base = backend
            .state()
            .channels
            .get(&general)
            .and_then(|c| c.last_message_id)
            .map_or(100_000, |id| id.0);
        let msg_id = base + delta;
        backend.state().apply(&Dispatch {
            t: "MESSAGE_CREATE".to_owned(),
            s: seq,
            d: json!({
                "id": msg_id.to_string(),
                "channel_id": "11",
                "guild_id": "1",
                "content": format!("unread inbox ping {seq}"),
                "timestamp": "2026-04-01T12:00:00Z",
                "author": { "id": "200", "username": "bob" }
            }),
        });
    };
    seed_unread(30, 10);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(backend.state().channel_unread(general).unread);
    assert!(!view.read_with(cx, |v, _| v.prefs.data.skip_mark_all_as_read_confirmation));

    // Toggle `chat-settings-skip-mark-all-as-read-confirmation` ON via Advanced Settings UI.
    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-skip-mark-all-as-read-confirmation");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.prefs.data.skip_mark_all_as_read_confirmation));

    // Close settings and trigger mark_all_inbox_read: should ack immediately without opening a dialog.
    view.update_in(cx, |v, window, cx| {
        v.close_overlay(window, cx);
        v.mark_all_inbox_read(window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(!backend.state().channel_unread(general).unread);

    // Seed another unread message, toggle switch OFF, and verify dialog opens and blocks until confirmed.
    seed_unread(31, 10);
    assert!(backend.state().channel_unread(general).unread);

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-skip-mark-all-as-read-confirmation");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.prefs.data.skip_mark_all_as_read_confirmation));

    view.update_in(cx, |v, window, cx| {
        v.close_overlay(window, cx);
        v.mark_all_inbox_read(window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(backend.state().channel_unread(general).unread);

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(!backend.state().channel_unread(general).unread);
    // Checkbox was not ticked, so skip preference stays false.
    assert!(!view.read_with(cx, |v, _| v.prefs.data.skip_mark_all_as_read_confirmation));

    drop(rt);
}

#[gpui_kit::test]
fn advanced_trust_all_domains_switch_confirms_persists_handles_failure_and_gates_links(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 2,
        d: json!({ "trusted_domains": ["example.org"] }),
    });
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    // 1. Initial state: example.org trusted, untrusted.test blocked, trust-all OFF.
    assert!(!crate::trusted_domains::is_trust_all(&view.read_with(cx, |v, _| v.effective_trusted_domains())));
    view.update_in(cx, |v, window, cx| v.open_external_url("https://untrusted.test/a", window, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::LinkWarning(m) if m.host == "untrusted.test")));

    // 2. Open Settings > Advanced and click `chat-settings-trust-domains`: opens confirm dialog; Escape cancels.
    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-trust-domains");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(lock_sent(&backend.sent_settings).len(), sent_before, "dialog must not send patch before confirm");

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(lock_sent(&backend.sent_settings).len(), sent_before);
    assert_eq!(view.read_with(cx, |v, _| v.effective_trusted_domains()), vec!["example.org".to_owned()]);

    // 3. Click again and confirm: sends `trusted_domains = ["*"]`, waits for server confirmation.
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-trust-domains");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    draw(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    {
        let sent = lock_sent(&backend.sent_settings);
        assert_eq!(sent.len(), sent_before + 1);
        assert_eq!(
            sent.last(),
            Some(&UserSettingsPatch {
                trusted_domains: Some(vec!["*".to_owned()]),
                ..Default::default()
            })
        );
    }

    // 4. Against failing offline REST: real `UiEvent::ActionFailed` surfaces error AND visible toast over Settings,
    // and NEVER enables `*` or wipes `example.org`.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if view.read_with(cx, |v, _| {
            v.error.as_deref().is_some_and(|e| e.contains("Could not save settings"))
                && v.toast.as_deref().is_some_and(|t| t.contains("Could not save settings"))
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for failed trust-all save error/toast (error={:?}, toast={:?})",
            view.read_with(cx, |v, _| v.error.clone()),
            view.read_with(cx, |v, _| v.toast.clone())
        );
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await; });
        cx.run_until_parked();
    }
    assert_eq!(view.read_with(cx, |v, _| v.effective_trusted_domains()), vec!["example.org".to_owned()]);
    assert_eq!(view.read_with(cx, |v, _| v.prefs.data.trusted_domains.clone()), vec!["example.org".to_owned()]);

    // 5. Server-confirmed `USER_SETTINGS_UPDATE` enables trust-all, clears wildcard from device-shared prefs,
    // shows 0 individual trusted domains (no Clear button) on Privacy tab, and skips external link warning.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 20,
        d: json!({ "trusted_domains": ["*"] }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    cx.run_until_parked();
    draw(cx);
    assert!(crate::trusted_domains::is_trust_all(&view.read_with(cx, |v, _| v.effective_trusted_domains())));
    assert!(
        !crate::trusted_domains::is_trust_all(&view.read_with(cx, |v, _| v.prefs.data.trusted_domains.clone())),
        "device-shared prefs must never store wildcard `*`"
    );

    view.update(cx, |v, cx| v.select_settings_tab(SettingsTab::PrivacySafety, cx));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("settings-privacy-clear-trusted").is_none(),
        "Privacy tab must report 0 individual domains (no Clear button) when trust-all is enabled"
    );

    view.update_in(cx, |v, window, cx| {
        v.close_overlay(window, cx);
        v.open_external_url("https://untrusted.test/b", window, cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(v.overlay, Overlay::None)));
    assert_eq!(view.read_with(cx, |v, _| v.opened_urls.last().cloned()), Some("https://untrusted.test/b".to_owned()));

    // 6. Toggle OFF via Advanced Settings: prompts again, confirms `trusted_domains = []`, and surfaces visible
    // error toast when offline REST fails (keeping trust-all state accurate until server confirms).
    view.update_in(cx, |v, window, cx| {
        v.error = None;
        v.toast = None;
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);
    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-trust-domains");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    {
        let sent = lock_sent(&backend.sent_settings);
        assert_eq!(sent.len(), sent_before + 1);
        assert_eq!(
            sent.last(),
            Some(&UserSettingsPatch {
                trusted_domains: Some(Vec::new()),
                ..Default::default()
            })
        );
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if view.read_with(cx, |v, _| {
            v.toast.as_deref().is_some_and(|t| t.contains("Could not save settings"))
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "expected visible error toast on failed disable");
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await; });
        cx.run_until_parked();
    }
    assert!(crate::trusted_domains::is_trust_all(&view.read_with(cx, |v, _| v.effective_trusted_domains())));

    // After server confirms `[]`, link warnings are restored for previously trusted domains too.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 21,
        d: json!({ "trusted_domains": [] }),
    });
    view.update_in(cx, |v, window, cx| {
        v.refresh(cx);
        v.close_overlay(window, cx);
        v.open_external_url("https://example.org/after-disable", window, cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| matches!(&v.overlay, Overlay::LinkWarning(m) if m.host == "example.org")));

    // 7. Account isolation: even if shared device prefs somehow held `["*"]`, another account whose READY
    // omits `trusted_domains` must NOT inherit trust-all; an account with server `["*"]` restores trust-all.
    let (backend_b, events_b) = crate::backend::Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
    backend_b.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-account-b",
            "user": { "id": "200", "username": "bob" },
            "user_settings": {},
            "guilds": []
        }),
    });
    let (view_b, cx_b) = open_client(cx, backend_b, events_b);
    view_b.update(cx_b, |v, _| v.prefs.set_trusted_domains(vec!["*".to_owned(), "docs.rs".to_owned()]));
    assert!(
        !crate::trusted_domains::is_trust_all(&view_b.read_with(cx_b, |v, _| v.effective_trusted_domains())),
        "account without server-confirmed trusted_domains must never inherit wildcard `*` from shared prefs"
    );

    // Explicit `trusted_domains: null` from server must NOT fall back to shared device prefs' individual domains.
    let (backend_null, events_null) = crate::backend::Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
    backend_null.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-account-null",
            "user": { "id": "201", "username": "carol" },
            "user_settings": { "trusted_domains": null },
            "guilds": []
        }),
    });
    let (view_null, cx_null) = open_client(cx, backend_null, events_null);
    view_null.update(cx_null, |v, _| v.prefs.set_trusted_domains(vec!["docs.rs".to_owned()]));
    assert!(
        view_null.read_with(cx_null, |v, _| v.effective_trusted_domains()).is_empty(),
        "explicit server trusted_domains: null must never fall back to another account's shared prefs domains"
    );

    let (backend2, events2) = crate::backend::Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
    backend2.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-trust-all",
            "user": { "id": "100", "username": "me" },
            "user_settings": { "trusted_domains": ["*"] },
            "guilds": []
        }),
    });
    let (view2, cx2) = open_client(cx, backend2, events2);
    draw(cx2);
    assert!(crate::trusted_domains::is_trust_all(&view2.read_with(cx2, |v, _| v.effective_trusted_domains())));

    drop(rt);
}

#[gpui_kit::test]
fn advanced_hide_muted_channels_switch_confirms_choices_and_surfaces_failure(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(!backend.state().user_settings.default_hide_muted_channels());

    // 1. Open Settings > Advanced and click `chat-settings-hide-muted-channels`:
    // opens confirm dialog with initial focus on Primary; Escape closes without mutating state.
    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let sent_before = lock_sent(&backend.sent_settings).len();
    let sent_guild_before = lock_sent(&backend.sent_guild_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-hide-muted-channels");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(cx.debug_bounds("settings-hide-muted-new-only").is_some());
    assert!(cx.debug_bounds("settings-hide-muted-apply-all").is_some());
    assert_eq!(lock_sent(&backend.sent_settings).len(), sent_before);

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(lock_sent(&backend.sent_settings).len(), sent_before);
    assert!(lock_sent(&backend.sent_default_hide_muted).is_empty());

    // 2. Pressing Enter while Primary is focused dispatches `(true, true)` (`Apply to all communities`).
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-hide-muted-channels");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(
        lock_sent(&backend.sent_default_hide_muted).as_slice(),
        &[(true, true)],
        "Enter on initial primary focus must dispatch apply_to_existing = true"
    );

    // 3. Moving focus to Secondary (`New communities only`) via Shift+Tab and pressing Enter
    // MUST dispatch `(true, false)` rather than apply-all!
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-hide-muted-channels");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(
        lock_sent(&backend.sent_default_hide_muted).as_slice(),
        &[(true, true), (true, false)],
        "Enter while secondary button has focus must dispatch apply_to_existing = false"
    );

    // 4. Moving focus away from both buttons (e.g., to close X) and pressing Enter closes with ZERO dispatch.
    let choices_before = lock_sent(&backend.sent_default_hide_muted).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-hide-muted-channels");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(
        lock_sent(&backend.sent_default_hide_muted).len(),
        choices_before,
        "Enter while close button or dialog shell is focused must not dispatch a mutation"
    );

    // 5. Clicking Secondary ("New communities only"): sends `default_hide_muted_channels: true`,
    // closes dialog, surfaces error toast visibly over open Settings overlay.
    let sent_before_click = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-hide-muted-channels");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let new_only = cx
        .debug_bounds("settings-hide-muted-new-only")
        .expect("new communities only button drawn");
    cx.simulate_click(new_only.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    {
        let sent = lock_sent(&backend.sent_settings);
        assert_eq!(sent.len(), sent_before_click + 1);
        assert_eq!(
            sent.last(),
            Some(&UserSettingsPatch {
                default_hide_muted_channels: Some(true),
                ..Default::default()
            })
        );
    }
    assert_eq!(lock_sent(&backend.sent_guild_settings).len(), sent_guild_before);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if view.read_with(cx, |v, _| {
            v.error.as_deref().is_some_and(|e| e.contains("Could not save settings"))
                && v.toast.as_deref().is_some_and(|t| t.contains("Could not save settings"))
                && v.toast_error
                && v.overlay.is_open()
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "expected visible error toast on offline failure");
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await; });
        cx.run_until_parked();
    }
    draw(cx);
    assert!(cx.debug_bounds("toast").is_some(), "error toast must actually render over Settings overlay");
    assert!(!backend.state().user_settings.default_hide_muted_channels());

    // 6. Server confirms ON -> switch reflects checked -> click to turn OFF -> click "Show in all communities":
    // sends `default_hide_muted_channels: false`, closes dialog, fails cleanly on offline REST without mutating guilds.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 2,
        d: json!({ "default_hide_muted_channels": true }),
    });
    view.update(cx, |v, cx| {
        v.error = None;
        v.toast = None;
        v.refresh(cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(backend.state().user_settings.default_hide_muted_channels());

    let sent_before_off = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-hide-muted-channels");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    let apply_all = cx
        .debug_bounds("settings-hide-muted-apply-all")
        .expect("show in all communities button drawn");
    cx.simulate_click(apply_all.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(lock_sent(&backend.sent_default_hide_muted).last(), Some(&(false, true)));
    {
        let sent = lock_sent(&backend.sent_settings);
        assert_eq!(sent.len(), sent_before_off + 1);
        assert_eq!(
            sent.last(),
            Some(&UserSettingsPatch {
                default_hide_muted_channels: Some(false),
                ..Default::default()
            })
        );
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if view.read_with(cx, |v, _| {
            v.toast.as_deref().is_some_and(|t| t.contains("Could not save settings")) && v.toast_error
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "expected visible error toast on OFF offline failure");
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await; });
        cx.run_until_parked();
    }
    assert!(backend.state().user_settings.default_hide_muted_channels());
    assert_eq!(lock_sent(&backend.sent_guild_settings).len(), sent_guild_before);

    // 6b. v38 P2 #2: queued SessionActionFailed from an older READY generation or after close() is ignored by UI.
    let (user_id, old_ready_gen) = {
        let st = backend.state();
        (st.current_user_id(), st.ready_generation())
    };
    let user_id_str = user_id.expect("logged-in user in fixture").0.to_string();
    view.update(cx, |v, _cx| {
        v.error = None;
        v.toast = None;
    });
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 900,
        d: json!({
            "session_id": "sess-reconnected",
            "user": { "id": user_id_str, "username": "me" },
            "user_settings": { "default_hide_muted_channels": true },
            "guilds": []
        }),
    });
    let new_ready_gen = backend.state().ready_generation();
    assert_eq!(new_ready_gen, old_ready_gen + 1);
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![crate::backend::UiEvent::SessionActionFailed {
                user_id,
                ready_gen: old_ready_gen,
                guild_scopes: Vec::new(),
                error: "stale ready error".to_owned(),
            }],
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| v.error.is_none() && v.toast.is_none()));
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![crate::backend::UiEvent::SessionActionFailed {
                user_id,
                ready_gen: new_ready_gen,
                guild_scopes: Vec::new(),
                error: "current ready error".to_owned(),
            }],
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| {
        v.error.as_deref() == Some("current ready error") && v.toast.as_deref() == Some("current ready error")
    }));
    // v39 P1 & P2 #2: even with overlay closed on Friends view, SessionActionFailed shows a toast
    // and an intervening READY clears that session's error/toast before render.
    view.update(cx, |v, cx| {
        v.overlay = Overlay::None;
        v.error = None;
        v.toast = None;
        v.session_error_scope = None;
        v.select_place(crate::view_model::Place::Home, cx);
        v.selected_channel = None;
        v.handle_events(
            vec![crate::backend::UiEvent::SessionActionFailed {
                user_id,
                ready_gen: new_ready_gen,
                guild_scopes: Vec::new(),
                error: "Could not update hidden channels filter: boom".to_owned(),
            }],
            cx,
        );
    });
    draw(cx);
    assert!(view.read_with(cx, |v, _| {
        !v.overlay.is_open()
            && v.toast.as_deref() == Some("Could not update hidden channels filter: boom")
            && v.toast_error
    }));
    assert!(cx.debug_bounds("toast").is_some(), "error toast must render even with Settings closed on Friends view");
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 901,
        d: json!({
            "session_id": "sess-reconnected-2",
            "user": { "id": user_id_str, "username": "me" },
            "user_settings": { "default_hide_muted_channels": true },
            "guilds": []
        }),
    });
    let latest_ready_gen = backend.state().ready_generation();
    assert_eq!(latest_ready_gen, new_ready_gen + 1);
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.error.is_none() && v.toast.is_none()));
    assert!(cx.debug_bounds("toast").is_none(), "stale session error toast must clear on new READY");
    // v40 P2 #2: non-session ActionFailed with identical 429 text detaches previous SessionActionFailed
    // scope so an intervening READY does not wipe the newer error or toast.
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![
                crate::backend::UiEvent::SessionActionFailed {
                    user_id,
                    ready_gen: latest_ready_gen,
                    guild_scopes: Vec::new(),
                    error: "429 too quickly".to_owned(),
                },
                crate::backend::UiEvent::ActionFailed {
                    error: "429 too quickly".to_owned(),
                },
            ],
            cx,
        );
    });
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 902,
        d: json!({
            "session_id": "sess-reconnected-3",
            "user": { "id": user_id_str, "username": "me" },
            "user_settings": { "default_hide_muted_channels": true },
            "guilds": []
        }),
    });
    let final_ready_gen = backend.state().ready_generation();
    assert_eq!(final_ready_gen, latest_ready_gen + 1);
    draw(cx);
    assert!(
        view.read_with(cx, |v, _| v.error.is_some() && v.toast.is_some()),
        "newer same-text ActionFailed must not be cleared by prior SessionActionFailed scope on READY"
    );
    view.update(cx, |v, _cx| {
        v.error = None;
        v.toast = None;
        v.session_error_scope = None;
        v.session_toast_scope = None;
    });
    // v43 P2 #3: SessionActionFailed scoped to a left guild is dropped by UI even with same user_id & ready_gen.
    backend.state().apply(&Dispatch {
        t: "GUILD_CREATE".to_owned(),
        s: 903,
        d: json!({
            "id": "77",
            "name": "TempGuild"
        }),
    });
    let g77_gen = backend
        .state()
        .guild_membership_gen
        .get(&fluxer_client_core::state::Snowflake(77))
        .copied()
        .unwrap_or(0);
    backend.state().apply(&Dispatch {
        t: "GUILD_DELETE".to_owned(),
        s: 904,
        d: json!({ "id": "77" }),
    });
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![crate::backend::UiEvent::SessionActionFailed {
                user_id,
                ready_gen: final_ready_gen,
                guild_scopes: vec![(fluxer_client_core::state::Snowflake(77), g77_gen)],
                error: "left guild error".to_owned(),
            }],
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| v.error.is_none() && v.toast.is_none()));
    // v45 (v44 P2 #2): multi-guild SessionActionFailed remains visible until all scoped guilds are left.
    backend.state().apply(&Dispatch {
        t: "GUILD_CREATE".to_owned(),
        s: 905,
        d: json!({
            "id": "78",
            "name": "TempGuild78"
        }),
    });
    backend.state().apply(&Dispatch {
        t: "GUILD_CREATE".to_owned(),
        s: 906,
        d: json!({
            "id": "79",
            "name": "TempGuild79"
        }),
    });
    let g78_gen = backend
        .state()
        .guild_membership_gen
        .get(&fluxer_client_core::state::Snowflake(78))
        .copied()
        .unwrap_or(0);
    let g79_gen = backend
        .state()
        .guild_membership_gen
        .get(&fluxer_client_core::state::Snowflake(79))
        .copied()
        .unwrap_or(0);
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![crate::backend::UiEvent::SessionActionFailed {
                user_id,
                ready_gen: final_ready_gen,
                guild_scopes: vec![
                    (fluxer_client_core::state::Snowflake(78), g78_gen),
                    (fluxer_client_core::state::Snowflake(79), g79_gen),
                ],
                error: "bulk 2-guild error".to_owned(),
            }],
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| {
        v.error.as_deref() == Some("bulk 2-guild error") && v.toast.as_deref() == Some("bulk 2-guild error")
    }));
    backend.state().apply(&Dispatch {
        t: "GUILD_DELETE".to_owned(),
        s: 907,
        d: json!({ "id": "78" }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    assert!(view.read_with(cx, |v, _| {
        v.error.as_deref() == Some("bulk 2-guild error") && v.toast.as_deref() == Some("bulk 2-guild error")
    }));
    backend.state().apply(&Dispatch {
        t: "GUILD_DELETE".to_owned(),
        s: 908,
        d: json!({ "id": "79" }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    assert!(view.read_with(cx, |v, _| v.error.is_none() && v.toast.is_none()));
    backend.close();
    view.update(cx, |v, cx| {
        v.handle_events(
            vec![crate::backend::UiEvent::SessionActionFailed {
                user_id,
                ready_gen: final_ready_gen,
                guild_scopes: Vec::new(),
                error: "closed error".to_owned(),
            }],
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| v.error.is_none() && v.toast.is_none()));

    // 7. Signed-out state must not open dialog or send patches.
    let (backend_out, events_out) = crate::backend::Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
    let (view_out, cx_out) = open_client(cx, backend_out.clone(), events_out);
    view_out.update_in(cx_out, |v, window, cx| v.settings_confirm_hide_muted_channels(true, window, cx));
    cx_out.run_until_parked();
    assert!(!cx_out.update(|window, cx| window.has_active_dialog(cx)));
    assert!(lock_sent(&backend_out.sent_settings).is_empty());

    drop(rt);
}

#[gpui_kit::test]
fn advanced_convert_emoticons_switch_persists_restores_and_handles_failed_save(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, VisualTestContext, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    assert!(!UserSettingsPatch::convert_emoticons(&backend.state().user_settings.raw));

    let wait_sent = |cx: &mut VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if lock_sent(&backend.sent_settings).len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for settings patch");
            rt.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            });
        }
    };

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-convert-emoticons");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    draw(cx);

    let enabled_snapshot = {
        let sent = lock_sent(&backend.sent_settings);
        let patch = sent.last().unwrap();
        assert!(patch.synced_preferences_base_hash.is_some(), "synced_preferences patch must carry CAS hash");
        let encoded = patch.synced_preferences.clone().expect("synced_preferences payload");
        assert!(UserSettingsPatch::convert_emoticons(&json!({ "synced_preferences": &encoded })));
        encoded
    };

    // Failed save keeps OFF state and reports error.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if view.read_with(cx, |v, _| {
            v.error.as_deref().is_some_and(|e| e.contains("Could not save settings"))
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for failed save error");
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        });
        cx.run_until_parked();
    }
    assert!(!UserSettingsPatch::convert_emoticons(&backend.state().user_settings.raw));

    // Server-confirmed USER_SETTINGS_UPDATE enables it; second click disables it.
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 20,
        d: json!({ "synced_preferences": &enabled_snapshot }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    cx.run_until_parked();
    draw(cx);
    assert!(UserSettingsPatch::convert_emoticons(&backend.state().user_settings.raw));

    let sent_before = lock_sent(&backend.sent_settings).len();
    let switch_bounds = scroll_advanced_row_into_view(&view, cx, "chat-settings-convert-emoticons");
    cx.simulate_click(switch_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    wait_sent(cx, sent_before + 1);
    draw(cx);
    {
        let sent = lock_sent(&backend.sent_settings);
        let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
        assert!(!UserSettingsPatch::convert_emoticons(&json!({ "synced_preferences": encoded })));
    }

    // Restoration on fresh session READY and account isolation on another account.
    let (backend2, _events2) = crate::backend::Backend::new(rt.handle().clone(), crate::tests::offline_rest(), None);
    backend2.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-restore-emoticons",
            "user": { "id": "100", "username": "me" },
            "user_settings": { "synced_preferences": &enabled_snapshot },
            "guilds": []
        }),
    });
    assert!(UserSettingsPatch::convert_emoticons(&backend2.state().user_settings.raw));
    backend2.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 2,
        d: json!({
            "session_id": "sess-other-account",
            "user": { "id": "300", "username": "other" },
            "guilds": []
        }),
    });
    assert!(!UserSettingsPatch::convert_emoticons(&backend2.state().user_settings.raw));

    drop(rt);
}

#[test]
fn synced_preferences_409_conflict_refetches_and_retries() {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::{ClientIdentity, RestClient, RestConfig, SecretToken, TransportPolicy, UserSettingsPatch};
    use serde_json::json;
    use sha2::{Digest as _, Sha256};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn run_scenario(fail_all_patches: bool) -> (bool, usize, usize, Vec<String>, Vec<crate::backend::UiEvent>) {
        let rt = runtime();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).expect("bind mock");
        let addr = listener.local_addr().expect("local addr");
        let patch_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let get_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen_hashes = Arc::new(Mutex::new(Vec::<String>::new()));

        let remote_snap = UserSettingsPatch::with_sanitize_urls(&json!({}), true)
            .unwrap()
            .synced_preferences
            .unwrap();
        let merged_snap = UserSettingsPatch::with_convert_emoticons(
            &json!({ "synced_preferences": &remote_snap }),
            true,
        )
        .unwrap()
        .synced_preferences
        .unwrap();

        let p_cnt = patch_count.clone();
        let g_cnt = get_count.clone();
        let hashes = seen_hashes.clone();
        let remote_for_srv = remote_snap.clone();
        let merged_for_srv = merged_snap.clone();

        let server = rt.spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { break };
                let mut buf = vec![0u8; 8192];
                let Ok(mut n) = stream.read(&mut buf).await else { break };
                if n == 0 {
                    continue;
                }
                while let Some(header_end) = buf[..n].windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&buf[..header_end]);
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if n >= header_end + 4 + content_len {
                        break;
                    }
                    let Ok(extra) = stream.read(&mut buf[n..]).await else { break };
                    if extra == 0 {
                        break;
                    }
                    n += extra;
                }
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let first_line = req.lines().next().unwrap_or("");
                let body_str = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                let (status, resp_body) = if first_line.starts_with("PATCH ") {
                    let idx = p_cnt.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body_str)
                        && let Some(h) = v.get("synced_preferences_base_hash").and_then(|s| s.as_str())
                    {
                        hashes.lock().unwrap().push(h.to_owned());
                    }
                    if fail_all_patches || idx == 0 {
                        ("409 Conflict", json!({ "code": "CONFLICT", "message": "stale" }).to_string())
                    } else {
                        ("200 OK", json!({ "synced_preferences": merged_for_srv }).to_string())
                    }
                } else if first_line.starts_with("GET ") {
                    g_cnt.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    ("200 OK", json!({ "synced_preferences": remote_for_srv }).to_string())
                } else {
                    ("404 Not Found", "{}".to_owned())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let mut cfg = RestConfig::new(
            &fluxer_client_core::rest::Endpoints {
                api_code_version: 1,
                api: format!("http://{addr}/api"),
                gateway: "wss://fluxer.invalid/gateway".to_owned(),
                media: None,
                static_cdn: None,
                upload_relay: None,
                invite: None,
                webapp: None,
                discovery_url: format!("http://{addr}/.well-known/fluxer"),
                document: json!({}),
            },
            ClientIdentity::default(),
        );
        cfg.policy = TransportPolicy { allow_insecure_loopback: true, ..TransportPolicy::default() };
        let rest = Arc::new(RestClient::new(cfg).expect("rest client"));
        rt.block_on(rest.set_token(Some(SecretToken::new("test-token"))));
        let (backend, mut events) = crate::backend::Backend::new(rt.handle().clone(), rest, None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "sess-409",
                "user": { "id": "100", "username": "me" },
                "user_settings": {},
                "guilds": []
            }),
        });

        backend.update_synced_preferences(|raw| UserSettingsPatch::with_convert_emoticons(raw, true));
        let mut drained = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            rt.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            });
            while let Ok(ev) = events.try_recv() {
                drained.push(ev);
            }
            if (!fail_all_patches && UserSettingsPatch::convert_emoticons(&backend.state().user_settings.raw))
                || (fail_all_patches
                    && drained
                        .iter()
                        .any(|ev| matches!(ev, crate::backend::UiEvent::SessionActionFailed { .. })))
            {
                break;
            }
        }
        server.abort();
        let final_on = UserSettingsPatch::convert_emoticons(&backend.state().user_settings.raw);
        let hashes = seen_hashes.lock().unwrap().clone();
        let expected_remote_hash = format!("{:x}", Sha256::digest(STANDARD.decode(&remote_snap).unwrap()));
        if !fail_all_patches {
            assert_eq!(hashes.last().map(String::as_str), Some(expected_remote_hash.as_str()));
        }
        (
            final_on,
            patch_count.load(std::sync::atomic::Ordering::SeqCst),
            get_count.load(std::sync::atomic::Ordering::SeqCst),
            hashes,
            drained,
        )
    }

    let (ok_on, ok_patches, ok_gets, ok_hashes, _) = run_scenario(false);
    assert!(ok_on, "409 recovery should apply retried server-confirmed snapshot");
    assert_eq!(ok_patches, 2, "expected initial PATCH + 1 retry after 409");
    assert_eq!(ok_gets, 1, "expected 1 GET refetch after 409");
    assert_ne!(ok_hashes[0], ok_hashes[1], "retry PATCH must use the refreshed CAS hash");

    let (fail_on, fail_patches, fail_gets, _, fail_events) = run_scenario(true);
    assert!(!fail_on, "exhausted 409 retries must not enable the flag");
    assert_eq!(fail_patches, 4, "expected 1 initial + 3 retries");
    assert_eq!(fail_gets, 3, "expected 3 refetches before giving up");
    assert!(fail_events.iter().any(|ev| matches!(
        ev,
        crate::backend::UiEvent::SessionActionFailed { error, .. } if error.contains("Could not save settings")
    )));
}

#[gpui_kit::test]
fn accessibility_stay_interactive_unfocused_syncs_preference(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(!UserSettingsPatch::stay_interactive_when_unfocused(&backend.state().user_settings.raw));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Accessibility, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let sent_before = lock_sent(&backend.sent_settings).len();
    let bounds = scroll_advanced_row_into_view(&view, cx, "settings-a11y-stay-interactive-unfocused");
    cx.simulate_click(
        gpui_kit::point(bounds.right() - px(22.0), bounds.center().y),
        Modifiers::default(),
    );
    cx.run_until_parked();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        cx.run_until_parked();
        if lock_sent(&backend.sent_settings).len() > sent_before {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for synced preference patch");
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        });
    }
    let enabled_snapshot = {
        let sent = lock_sent(&backend.sent_settings);
        let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
        assert!(UserSettingsPatch::stay_interactive_when_unfocused(&json!({ "synced_preferences": &encoded })));
        encoded
    };

    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 2,
        d: json!({ "synced_preferences": &enabled_snapshot }),
    });
    assert!(UserSettingsPatch::stay_interactive_when_unfocused(&backend.state().user_settings.raw));

    drop(rt);
}

#[gpui_kit::test]
fn accessibility_confirm_calls_and_animate_gif_picker_sync_and_isolate(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(UserSettingsPatch::confirm_before_starting_calls(&backend.state().user_settings.raw));
    assert!(UserSettingsPatch::animate_gif_picker(&backend.state().user_settings.raw));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Accessibility, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let wait_sent = |cx: &mut gpui_kit::VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if lock_sent(&backend.sent_settings).len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for synced preference patch");
            rt.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            });
        }
    };

    // Toggle confirm-before-starting-calls OFF.
    let sent_before = lock_sent(&backend.sent_settings).len();
    let bounds = scroll_advanced_row_into_view(&view, cx, "settings-a11y-confirm-before-calls");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    wait_sent(cx, sent_before + 1);
    let calls_off = {
        let sent = lock_sent(&backend.sent_settings);
        let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
        assert!(!UserSettingsPatch::confirm_before_starting_calls(&json!({ "synced_preferences": &encoded })));
        encoded
    };
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 2,
        d: json!({ "synced_preferences": &calls_off }),
    });
    view.update(cx, |v, cx| v.refresh(cx));
    draw(cx);

    // Toggle animate-gif-picker OFF.
    let sent_before = lock_sent(&backend.sent_settings).len();
    let bounds = scroll_advanced_row_into_view(&view, cx, "settings-a11y-play-gifs-in-picker");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    wait_sent(cx, sent_before + 1);
    let both_off = {
        let sent = lock_sent(&backend.sent_settings);
        let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
        assert!(!UserSettingsPatch::animate_gif_picker(&json!({ "synced_preferences": &encoded })));
        assert!(!UserSettingsPatch::confirm_before_starting_calls(&json!({ "synced_preferences": &encoded })));
        encoded
    };

    // Fresh READY restores both OFF; a different account READY resets both to default ON.
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 1,
        d: json!({
            "session_id": "sess-restore",
            "user": { "id": "100", "username": "me" },
            "user_settings": { "synced_preferences": &both_off },
            "guilds": []
        }),
    });
    assert!(!UserSettingsPatch::confirm_before_starting_calls(&backend.state().user_settings.raw));
    assert!(!UserSettingsPatch::animate_gif_picker(&backend.state().user_settings.raw));

    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 2,
        d: json!({
            "session_id": "sess-other",
            "user": { "id": "300", "username": "other" },
            "guilds": []
        }),
    });
    assert!(UserSettingsPatch::confirm_before_starting_calls(&backend.state().user_settings.raw));
    assert!(UserSettingsPatch::animate_gif_picker(&backend.state().user_settings.raw));

    drop(rt);
}

#[gpui_kit::test]
fn advanced_disable_automatic_updates_confirms_persists_and_keeps_manual_check(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, px, size};

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(!view.read_with(cx, |v, _| v.prefs.data.disable_automatic_updates));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    // Clicking the switch opens the confirm dialog without changing the pref yet.
    let bounds = scroll_advanced_row_into_view(&view, cx, "advanced-automatic-updates");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.prefs.data.disable_automatic_updates));

    // Dismissing (Cancel / Escape) leaves the preference unchanged.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.prefs.data.disable_automatic_updates));

    // Applying disable persists, clears any background auto-update task, and leaves manual check working.
    view.update(cx, |v, cx| {
        v._auto_update_task = Some(cx.background_executor().spawn(async {}));
        v.set_disable_automatic_updates(true, cx);
    });
    assert!(view.read_with(cx, |v, _| v.prefs.data.disable_automatic_updates));
    assert!(view.read_with(cx, |v, _| v._auto_update_task.is_none()));

    view.update(cx, |v, cx| v.check_for_updates(cx));
    assert!(view.read_with(cx, |v, _| matches!(v.update_status, crate::updater::UpdateStatus::Checking)));

    // Re-enabling persists back to false.
    view.update(cx, |v, cx| v.set_disable_automatic_updates(false, cx));
    assert!(!view.read_with(cx, |v, _| v.prefs.data.disable_automatic_updates));

    drop(rt);
}

#[gpui_kit::test]
fn accessibility_tts_rate_persists_synced_preference_and_maps_nearest(cx: &mut TestAppContext) {
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    assert_eq!(crate::ui::settings::accessibility::nearest_tts_rate_index(0.05), 0);
    assert_eq!(crate::ui::settings::accessibility::nearest_tts_rate_index(0.45), 1);
    assert_eq!(crate::ui::settings::accessibility::nearest_tts_rate_index(1.0), 2);
    assert_eq!(crate::ui::settings::accessibility::nearest_tts_rate_index(1.6), 3);
    assert_eq!(crate::ui::settings::accessibility::nearest_tts_rate_index(2.5), 4);
    assert_eq!(crate::ui::settings::accessibility::nearest_tts_rate_index(f64::NAN), 2);

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!((UserSettingsPatch::tts_rate(&backend.state().user_settings.raw) - 1.0).abs() < f64::EPSILON);

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Accessibility, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let sent_before = lock_sent(&backend.sent_settings).len();
    let trigger = scroll_advanced_row_into_view(&view, cx, "settings-accessibility-tts-rate");
    cx.simulate_click(trigger.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    let option = scroll_advanced_row_into_view(&view, cx, "settings-accessibility-tts-rate-4");
    cx.simulate_click(option.center(), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        cx.run_until_parked();
        if lock_sent(&backend.sent_settings).len() >= sent_before + 1 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for tts_rate patch");
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        });
    }

    let sent = lock_sent(&backend.sent_settings);
    let encoded = sent.last().unwrap().synced_preferences.clone().expect("synced_preferences payload");
    assert!((UserSettingsPatch::tts_rate(&json!({ "synced_preferences": &encoded })) - 2.0).abs() < f64::EPSILON);
    assert!(UserSettingsPatch::auto_send_klipy_gifs(&json!({ "synced_preferences": &encoded })));

    drop(rt);
}

#[gpui_kit::test]
fn advanced_show_new_device_alerts_persists_clears_suggestions_and_hides_notice(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, px, size};

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(view.read_with(cx, |v, _| v.prefs.data.show_new_device_alerts));
    view.update(cx, |v, cx| {
        v.audio_devices.suggestions.push(crate::audio_devices::DeviceSuggestion {
            name: "USB Headset".to_owned(),
            input: true,
        });
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("audio-device-notice").is_some());

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let bounds = scroll_advanced_row_into_view(&view, cx, "voice-video-new-device-alerts");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    assert!(!view.read_with(cx, |v, _| v.prefs.data.show_new_device_alerts));
    assert!(view.read_with(cx, |v, _| v.audio_devices.suggestions.is_empty()));
    assert!(cx.debug_bounds("audio-device-notice").is_none());

    drop(rt);
}

#[gpui_kit::test]
fn accessibility_tts_sample_plays_at_rate_toggles_and_stops_on_rate_change(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let patch = UserSettingsPatch::with_tts_rate(&json!({}), 1.5).unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 2,
        d: json!({ "synced_preferences": patch.synced_preferences.unwrap() }),
    });
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Accessibility, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let sample_btn = scroll_advanced_row_into_view(&view, cx, "settings-accessibility-tts-sample");
    cx.simulate_click(sample_btn.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.tts.is_speaking()));
    assert_eq!(view.read_with(cx, |v, _| v.tts.spoken_rates()), vec![1.5]);

    // Second click silences the sample.
    cx.simulate_click(sample_btn.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(!view.read_with(cx, |v, _| v.tts.is_speaking()));

    // Changing rate while speaking stops playback.
    cx.simulate_click(sample_btn.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.tts.is_speaking()));
    let trigger = scroll_advanced_row_into_view(&view, cx, "settings-accessibility-tts-rate");
    cx.simulate_click(trigger.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    let option = scroll_advanced_row_into_view(&view, cx, "settings-accessibility-tts-rate-4");
    cx.simulate_click(option.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(!view.read_with(cx, |v, _| v.tts.is_speaking()));

    drop(rt);
}

#[gpui_kit::test]
fn appearance_hdr_display_mode_persists_and_isolates_accounts(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::{HdrDisplayMode, UserSettingsPatch};
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert_eq!(UserSettingsPatch::hdr_display_mode(&backend.state().user_settings.raw), HdrDisplayMode::Full);

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Appearance, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let sent_before = lock_sent(&backend.sent_settings).len();
    let std_btn = scroll_advanced_row_into_view(&view, cx, "appearance-hdr-standard");
    cx.simulate_click(std_btn.center(), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        cx.run_until_parked();
        if lock_sent(&backend.sent_settings).len() >= sent_before + 1 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for hdr_display_mode patch");
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await });
    }
    let encoded = lock_sent(&backend.sent_settings)
        .last()
        .unwrap()
        .synced_preferences
        .clone()
        .expect("synced_preferences payload");
    assert_eq!(UserSettingsPatch::hdr_display_mode(&json!({ "synced_preferences": &encoded })), HdrDisplayMode::Standard);
    assert!(UserSettingsPatch::auto_send_klipy_gifs(&json!({ "synced_preferences": &encoded })));

    // Different account READY resets to default Full.
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 2,
        d: json!({
            "session_id": "sess-other",
            "user": { "id": "300", "username": "other" },
            "guilds": []
        }),
    });
    assert_eq!(UserSettingsPatch::hdr_display_mode(&backend.state().user_settings.raw), HdrDisplayMode::Full);

    drop(rt);
}

#[gpui_kit::test]
fn appearance_show_active_now_persists_and_isolates_accounts(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(UserSettingsPatch::show_active_now(&backend.state().user_settings.raw));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Appearance, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let sent_before = lock_sent(&backend.sent_settings).len();
    let bounds = scroll_advanced_row_into_view(&view, cx, "appearance-active-now");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        cx.run_until_parked();
        if lock_sent(&backend.sent_settings).len() >= sent_before + 1 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for show_active_now patch");
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await });
    }
    let encoded = lock_sent(&backend.sent_settings)
        .last()
        .unwrap()
        .synced_preferences
        .clone()
        .expect("synced_preferences payload");
    assert!(!UserSettingsPatch::show_active_now(&json!({ "synced_preferences": &encoded })));

    // Different account READY resets to default true.
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 2,
        d: json!({
            "session_id": "sess-other",
            "user": { "id": "300", "username": "other" },
            "guilds": []
        }),
    });
    assert!(UserSettingsPatch::show_active_now(&backend.state().user_settings.raw));

    drop(rt);
}

#[gpui_kit::test]
fn accessibility_announce_p2p_and_saturation_reset_persist_and_isolate_accounts(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let sat_patch = UserSettingsPatch::with_saturation_factor(&json!({}), 0.5).unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 2,
        d: json!({ "synced_preferences": sat_patch.synced_preferences.unwrap() }),
    });
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Accessibility, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let wait_sent = |cx: &mut gpui_kit::VisualTestContext, target: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if lock_sent(&backend.sent_settings).len() >= target {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for synced preference patch");
            rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await });
        }
    };
    let wait_idle = |cx: &mut gpui_kit::VisualTestContext| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.run_until_parked();
            if !backend.synced_preferences_in_flight() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for synced_preferences_in_flight to clear");
            rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(10)).await });
        }
    };

    // Reset saturation from 50% back to 100%.
    let sent_before = lock_sent(&backend.sent_settings).len();
    let reset_bounds = scroll_advanced_row_into_view(&view, cx, "settings-accessibility-saturation-reset");
    cx.simulate_click(reset_bounds.center(), Modifiers::default());
    wait_sent(cx, sent_before + 1);
    let encoded = lock_sent(&backend.sent_settings).last().unwrap().synced_preferences.clone().unwrap();
    assert!((UserSettingsPatch::saturation_factor(&json!({ "synced_preferences": &encoded })) - 1.0).abs() < f64::EPSILON);
    // Offline REST fails; the RAII guard must clear `synced_preferences_in_flight` so UI sync resumes.
    wait_idle(cx);
    assert!((UserSettingsPatch::saturation_factor(&backend.state().user_settings.raw) - 0.5).abs() < f64::EPSILON);

    // Toggle announce new messages ON.
    let sent_before = lock_sent(&backend.sent_settings).len();
    let ann_bounds = scroll_advanced_row_into_view(&view, cx, "settings-a11y-announce-new-messages");
    cx.simulate_click(gpui_kit::point(ann_bounds.right() - px(22.0), ann_bounds.center().y), Modifiers::default());
    wait_sent(cx, sent_before + 1);
    let encoded = lock_sent(&backend.sent_settings).last().unwrap().synced_preferences.clone().unwrap();
    assert!(UserSettingsPatch::screen_reader_announce_new_messages(&json!({ "synced_preferences": &encoded })));

    // Toggle skip P2P join confirm ON.
    let sent_before = lock_sent(&backend.sent_settings).len();
    let p2p_bounds = scroll_advanced_row_into_view(&view, cx, "settings-a11y-p2p-join-without-asking");
    cx.simulate_click(gpui_kit::point(p2p_bounds.right() - px(22.0), p2p_bounds.center().y), Modifiers::default());
    wait_sent(cx, sent_before + 1);
    let encoded = lock_sent(&backend.sent_settings).last().unwrap().synced_preferences.clone().unwrap();
    assert!(UserSettingsPatch::skip_p2p_join_confirm(&json!({ "synced_preferences": &encoded })));

    // Different account READY resets all three to defaults.
    backend.state().apply(&Dispatch {
        t: "READY".to_owned(),
        s: 2,
        d: json!({
            "session_id": "sess-other",
            "user": { "id": "300", "username": "other" },
            "guilds": []
        }),
    });
    assert!((UserSettingsPatch::saturation_factor(&backend.state().user_settings.raw) - 1.0).abs() < f64::EPSILON);
    assert!(!UserSettingsPatch::screen_reader_announce_new_messages(&backend.state().user_settings.raw));
    assert!(!UserSettingsPatch::skip_p2p_join_confirm(&backend.state().user_settings.raw));

    drop(rt);
}

#[gpui_kit::test]
fn advanced_video_seek_thumbnails_switch_persists_locally(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, px, size};

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(!view.read_with(cx, |v, _| v.prefs.advanced_flag("accessibility-video-seek-thumbnails", false)));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let bounds = scroll_advanced_row_into_view(&view, cx, "accessibility-video-seek-thumbnails");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.prefs.advanced_flag("accessibility-video-seek-thumbnails", false)));
    assert_eq!(
        view.read_with(cx, |v, _| v.prefs.data.advanced_flags.get("accessibility-video-seek-thumbnails").copied()),
        Some(true)
    );

    let bounds = scroll_advanced_row_into_view(&view, cx, "accessibility-video-seek-thumbnails");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    cx.run_until_parked();
    assert!(!view.read_with(cx, |v, _| v.prefs.advanced_flag("accessibility-video-seek-thumbnails", false)));
    assert_eq!(
        view.read_with(cx, |v, _| v.prefs.data.advanced_flags.get("accessibility-video-seek-thumbnails").copied()),
        None
    );

    drop(rt);
}

#[gpui_kit::test]
fn advanced_media_buttons_flags_gate_attachment_overlays(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use gpui_kit::{px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    backend.state().apply(&Dispatch {
        t: "MESSAGE_CREATE".to_owned(),
        s: 2,
        d: json!({
            "id": "5001",
            "channel_id": "11",
            "author": { "id": "100", "username": "me" },
            "content": "look",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "attachments": [{
                "id": "9001",
                "filename": "clip.gif",
                "content_type": "image/gif",
                "url": "https://cdn.example.test/clip.gif",
                "proxy_url": "https://cdn.example.test/clip.gif",
                "width": 240,
                "height": 180,
                "size": 1234,
                "expires_at": "2099-01-01T00:00:00.000Z"
            }]
        }),
    });
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    view.update(cx, |v, cx| {
        v.select_channel(fluxer_client_core::state::Snowflake(11), cx);
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("attachment-gif-badge-5001-0").is_some(), "GIF badge visible by default");
    assert!(cx.debug_bounds("attachment-delete-5001-0").is_some(), "delete button visible for own sent message");
    assert!(cx.debug_bounds("attachment-download-5001-0").is_some(), "download button visible by default");
    assert!(cx.debug_bounds("attachment-favorite-5001-0").is_some(), "favorite button visible by default");
    assert!(cx.debug_bounds("attachment-expiry-footnote").is_some(), "expiry footnote visible by default");

    view.update(cx, |v, cx| {
        v.prefs.set_advanced_flag("advanced-modal-media-gif-indicator", false, true);
        v.prefs.set_advanced_flag("advanced-modal-media-attachment-expiry", false, true);
        v.prefs.set_advanced_flag("advanced-modal-media-delete", false, true);
        v.prefs.set_advanced_flag("advanced-modal-media-download", false, true);
        v.prefs.set_advanced_flag("advanced-modal-media-favorite", false, true);
        v.redraw_messages(cx);
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("attachment-gif-badge-5001-0").is_none(), "GIF badge hidden when disabled");
    assert!(cx.debug_bounds("attachment-delete-5001-0").is_none(), "delete button hidden when disabled");
    assert!(cx.debug_bounds("attachment-download-5001-0").is_none(), "download button hidden when disabled");
    assert!(cx.debug_bounds("attachment-favorite-5001-0").is_none(), "favorite button hidden when disabled");
    assert!(cx.debug_bounds("attachment-expiry-footnote").is_none(), "expiry footnote hidden when disabled");

    drop(rt);
}

#[gpui_kit::test]
fn advanced_desktop_source_maps_switch_persists_locally(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, px, size};

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    draw(cx);

    assert!(!view.read_with(cx, |v, _| v.prefs.advanced_flag("desktop-source-maps", false)));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let bounds = scroll_advanced_row_into_view(&view, cx, "desktop-source-maps");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.prefs.advanced_flag("desktop-source-maps", false)));
    assert_eq!(view.read_with(cx, |v, _| v.prefs.data.advanced_flags.get("desktop-source-maps").copied()), Some(true));

    let bounds = scroll_advanced_row_into_view(&view, cx, "desktop-source-maps");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    cx.run_until_parked();
    assert!(!view.read_with(cx, |v, _| v.prefs.advanced_flag("desktop-source-maps", false)));
    assert_eq!(view.read_with(cx, |v, _| v.prefs.data.advanced_flags.get("desktop-source-maps").copied()), None);

    drop(rt);
}

#[gpui_kit::test]
fn advanced_action_bar_shift_expand_gates_expanded_buttons(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::state::Snowflake;
    use gpui_kit::{px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    backend.state().apply(&Dispatch {
        t: "MESSAGE_CREATE".to_owned(),
        s: 2,
        d: json!({
            "id": "5101",
            "channel_id": "11",
            "author": { "id": "100", "username": "me" },
            "content": "shift test",
            "timestamp": "2026-01-01T00:00:00.000Z"
        }),
    });
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    view.update(cx, |v, cx| {
        v.select_channel(Snowflake(11), cx);
        v.hovered_message = Some(Snowflake(5101));
    });
    cx.run_until_parked();
    draw(cx);

    // Compact bar by default (Shift not held).
    assert!(cx.debug_bounds("msg-action-5101-CopyId").is_none(), "CopyId hidden without Shift");
    assert!(cx.debug_bounds("msg-action-5101-More").is_some(), "More shown without Shift");

    // Holding Shift expands the bar with CopyId and Delete replacing More.
    cx.simulate_modifiers_change(gpui_kit::Modifiers { shift: true, ..Default::default() });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("msg-action-5101-CopyId").is_some(), "CopyId shown when Shift held");
    assert!(cx.debug_bounds("msg-action-5101-Delete").is_some(), "Delete shown when Shift held");
    assert!(cx.debug_bounds("msg-action-5101-More").is_none(), "More replaced by Delete when Shift held");

    // Disabling the flag keeps the bar compact even while Shift is held.
    view.update(cx, |v, cx| {
        v.prefs.set_advanced_flag("advanced-modal-action-bar-shift", false, true);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("msg-action-5101-CopyId").is_none(), "CopyId hidden when shift-expand disabled");
    cx.simulate_modifiers_change(gpui_kit::Modifiers::default());

    drop(rt);
}

#[gpui_kit::test]
fn advanced_media_suppress_embeds_button_follows_flag(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::state::Snowflake;
    use gpui_kit::{px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    backend.state().apply(&Dispatch {
        t: "MESSAGE_CREATE".to_owned(),
        s: 2,
        d: json!({
            "id": "5201",
            "channel_id": "11",
            "author": { "id": "100", "username": "me" },
            "content": "https://example.test",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "embeds": [{
                "type": "link",
                "title": "Example Site",
                "url": "https://example.test",
                "description": "hello"
            }]
        }),
    });
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    view.update(cx, |v, cx| v.select_channel(Snowflake(11), cx));
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("embed-suppress-5201-0").is_some(), "suppress button visible by default");

    view.update(cx, |v, cx| {
        v.prefs.set_advanced_flag("advanced-modal-media-suppress-embeds", false, true);
        v.redraw_messages(cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("embed-suppress-5201-0").is_none(), "suppress button hidden when flag disabled");

    drop(rt);
}

#[gpui_kit::test]
fn message_context_menu_shortcut_badges_follow_synced_preference(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::rest::UserSettingsPatch;
    use fluxer_client_core::state::Snowflake;
    use gpui_kit::{point, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    backend.state().apply(&Dispatch {
        t: "MESSAGE_CREATE".to_owned(),
        s: 2,
        d: json!({
            "id": "5301",
            "channel_id": "11",
            "author": { "id": "100", "username": "me" },
            "content": "shortcuts",
            "timestamp": "2026-01-01T00:00:00.000Z"
        }),
    });
    let target = {
        let st = backend.state();
        let msg = st.messages.message(Snowflake(11), Snowflake(5301)).unwrap();
        crate::ui::message_actions::ActionTarget::of(&st, msg)
    };
    let (view, cx) = open_client(cx, backend.clone(), events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    view.update_in(cx, |v, window, cx| {
        v.select_channel(Snowflake(11), cx);
        v.open_message_menu_at(target.clone(), point(px(300.), px(200.)), window, cx);
    });
    cx.run_until_parked();
    draw(cx);
    // Default is false (hidden).
    assert!(cx.debug_bounds("msg-menu-shortcut-Edit").is_none(), "Edit shortcut badge hidden by default");
    assert!(cx.debug_bounds("msg-menu-shortcut-Reply").is_none(), "Reply shortcut badge hidden by default");

    // Enabling shows shortcut badges.
    let on_patch = UserSettingsPatch::with_show_context_menu_shortcuts(&json!({}), true).unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 3,
        d: json!({ "synced_preferences": on_patch.synced_preferences.unwrap() }),
    });
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("msg-menu-shortcut-Edit").is_some(), "Edit shortcut badge visible when enabled");
    assert!(cx.debug_bounds("msg-menu-shortcut-Reply").is_some(), "Reply shortcut badge visible when enabled");

    // Disabling hides them again.
    let off_patch = UserSettingsPatch::with_show_context_menu_shortcuts(&json!({}), false).unwrap();
    backend.state().apply(&Dispatch {
        t: "USER_SETTINGS_UPDATE".to_owned(),
        s: 4,
        d: json!({ "synced_preferences": off_patch.synced_preferences.unwrap() }),
    });
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("msg-menu-shortcut-Edit").is_none(), "Edit shortcut badge hidden when disabled");
    assert!(cx.debug_bounds("msg-menu-shortcut-Reply").is_none(), "Reply shortcut badge hidden when disabled");

    drop(rt);
}

#[gpui_kit::test]
fn advanced_smooth_scrolling_toggle_updates_flag_and_redraws_cleanly(cx: &mut TestAppContext) {
    use fluxer_client_core::state::Snowflake;
    use gpui_kit::{Modifiers, px, size};

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    view.update(cx, |v, cx| v.select_channel(Snowflake(11), cx));
    cx.run_until_parked();
    draw(cx);

    assert!(view.read_with(cx, |v, _| v.prefs.advanced_flag("accessibility-smooth-scrolling", true)));

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let bounds = scroll_advanced_row_into_view(&view, cx, "accessibility-smooth-scrolling");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.prefs.advanced_flag("accessibility-smooth-scrolling", true)));

    let bounds = scroll_advanced_row_into_view(&view, cx, "accessibility-smooth-scrolling");
    cx.simulate_click(gpui_kit::point(bounds.right() - px(22.0), bounds.center().y), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.prefs.advanced_flag("accessibility-smooth-scrolling", true)));

    drop(rt);
}

#[gpui_kit::test]
fn debug_message_modal_switches_between_json_and_ast_tabs(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::state::Snowflake;
    use gpui_kit::{Modifiers, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    backend.state().apply(&Dispatch {
        t: "MESSAGE_CREATE".to_owned(),
        s: 2,
        d: json!({
            "id": "5401",
            "channel_id": "11",
            "author": { "id": "100", "username": "me" },
            "content": "**hello** world",
            "timestamp": "2026-01-01T00:00:00.000Z"
        }),
    });
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    view.update(cx, |v, cx| {
        v.select_channel(Snowflake(11), cx);
        v.open_message_debug_modal(Snowflake(11), Snowflake(5401), cx);
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("debug-modal-tab-json").is_some(), "JSON tab visible");
    let ast_tab = cx.debug_bounds("debug-modal-tab-ast").expect("AST tab visible");
    cx.simulate_click(ast_tab.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    let (show_ast, ast_body) = view.read_with(cx, |v, _| match &v.overlay {
        crate::ui::overlay::Overlay::ErrorModal(m) => (m.show_ast, m.ast_body.clone()),
        _ => (false, None),
    });
    assert!(show_ast, "clicking AST tab should select AST view");
    assert!(ast_body.is_some_and(|s| s.starts_with("Parse time:") && s.contains("hello")));

    drop(rt);
}

#[gpui_kit::test]
fn advanced_provider_modals_persist_switches_and_filter_translate_submenu(cx: &mut TestAppContext) {
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::state::Snowflake;
    use gpui_kit::{Modifiers, point, px, size};
    use serde_json::json;

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    backend.state().apply(&Dispatch {
        t: "MESSAGE_CREATE".to_owned(),
        s: 2,
        d: json!({
            "id": "5501",
            "channel_id": "11",
            "author": { "id": "100", "username": "me" },
            "content": "hello world",
            "timestamp": "2026-01-01T00:00:00.000Z"
        }),
    });
    let target = {
        let st = backend.state();
        let msg = st.messages.message(Snowflake(11), Snowflake(5501)).unwrap();
        crate::ui::message_actions::ActionTarget::of(&st, msg)
    };
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));

    // Toggle DeepL off in Translators modal.
    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
        v.settings_open_advanced_modal(crate::ui::settings::advanced_modals::AdvancedModalKind::Translators, cx);
    });
    cx.run_until_parked();
    draw(cx);
    let deepl = cx.debug_bounds("advanced-provider-translate-deepl").expect("deepl switch in translators modal");
    cx.simulate_click(gpui_kit::point(deepl.right() - px(22.0), deepl.center().y), Modifiers::default());
    cx.run_until_parked();
    assert!(!view.read_with(cx, |v, _| crate::ui::settings::advanced_modals::translator_enabled(&v.prefs, "deepl")));

    // Translate submenu hides DeepL while keeping Google Translate.
    view.update_in(cx, |v, window, cx| {
        v.close_overlay(window, cx);
        v.select_channel(Snowflake(11), cx);
        v.open_message_menu_at(target.clone(), point(px(300.), px(200.)), window, cx);
        v.set_message_menu_translate_submenu(true, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("translate-provider-google_translate").is_some(), "google_translate stays visible");
    assert!(cx.debug_bounds("translate-provider-deepl").is_none(), "disabled deepl hidden from translate submenu");

    // Reverse image search default updates active provider id.
    view.update(cx, |v, _| {
        v.prefs.set_advanced_choice("advanced-provider-default-reverse", "TinEye", "Google Lens");
    });
    assert_eq!(
        view.read_with(cx, |v, _| crate::ui::settings::advanced_modals::active_reverse_image_provider_id(&v.prefs)),
        "tineye"
    );

    drop(rt);
}

#[gpui_kit::test]
fn screen_share_codec_persists_and_resets_when_opt_in_disabled(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, px, size};

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);
    cx.simulate_resize(size(px(1280.0), px(800.0)));

    let open_codec_popup = |cx: &mut gpui_kit::VisualTestContext| {
        let codec = scroll_advanced_row_into_view(&view, cx, "voice-video-screen-share-codec");
        cx.simulate_click(codec.center(), Modifiers::default());
        cx.run_until_parked();
        draw(cx);
    };

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        v.select_settings_tab(SettingsTab::Advanced, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let current_codec = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.prefs.advanced_choice("voice-video-screen-share-codec", "auto").to_owned())
    };

    // Selecting VP9 persists "vp9".
    open_codec_popup(cx);
    let vp9 = cx
        .debug_bounds("voice-video-screen-share-codec-opt-4")
        .expect("vp9 option bounds")
        .center();
    cx.simulate_click(vp9, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(current_codec(cx), "vp9");

    // AV1 is disabled until opted in.
    open_codec_popup(cx);
    let av1_btn = cx.debug_bounds("voice-video-screen-share-codec-opt-1").expect("av1 option bounds").center();
    cx.simulate_click(av1_btn, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(current_codec(cx), "vp9");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);

    // Enable AV1 opt-in -> selecting AV1 persists "av1".
    let av1_sw = scroll_advanced_row_into_view(&view, cx, "voice-video-screen-share-av1-opt-in");
    cx.simulate_click(gpui_kit::point(av1_sw.right() - px(22.0), av1_sw.center().y), Modifiers::default());
    cx.run_until_parked();
    open_codec_popup(cx);
    let av1_btn = cx.debug_bounds("voice-video-screen-share-codec-opt-1").unwrap().center();
    cx.simulate_click(av1_btn, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(current_codec(cx), "av1");

    // Disabling AV1 opt-in resets stored codec back to "auto".
    let av1_sw = scroll_advanced_row_into_view(&view, cx, "voice-video-screen-share-av1-opt-in");
    cx.simulate_click(gpui_kit::point(av1_sw.right() - px(22.0), av1_sw.center().y), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(current_codec(cx), "auto");

    // Enable H.265 opt-in -> selecting H.265 persists "h265" -> disabling resets to "auto".
    let hevc_sw = scroll_advanced_row_into_view(&view, cx, "voice-video-screen-share-hevc-opt-in");
    cx.simulate_click(gpui_kit::point(hevc_sw.right() - px(22.0), hevc_sw.center().y), Modifiers::default());
    cx.run_until_parked();
    open_codec_popup(cx);
    let hevc_btn = cx.debug_bounds("voice-video-screen-share-codec-opt-2").unwrap().center();
    cx.simulate_click(hevc_btn, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(current_codec(cx), "h265");
    let hevc_sw = scroll_advanced_row_into_view(&view, cx, "voice-video-screen-share-hevc-opt-in");
    cx.simulate_click(gpui_kit::point(hevc_sw.right() - px(22.0), hevc_sw.center().y), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(current_codec(cx), "auto");

    drop(rt);
}

#[gpui_kit::test]
fn keybinds_sync_toggle_persists_across_settings_reopen(cx: &mut TestAppContext) {
    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    view.update_in(cx, |v, window, cx| {
        v.open_settings(window, cx);
        let Overlay::Settings(m) = &v.overlay else { panic!("settings not open") };
        assert!(!m.keybinds_sync_across_devices);
        v.settings_set_sync_keybinds(true, cx);
        v.close_overlay(window, cx);
        v.open_settings(window, cx);
    });
    view.read_with(cx, |v, _| {
        let Overlay::Settings(m) = &v.overlay else { panic!("settings not open") };
        assert!(m.keybinds_sync_across_devices, "keybind sync toggle should persist locally");
    });
    view.update_in(cx, |v, window, cx| {
        v.settings_set_sync_keybinds(false, cx);
        v.close_overlay(window, cx);
        v.open_settings(window, cx);
    });
    view.read_with(cx, |v, _| {
        let Overlay::Settings(m) = &v.overlay else { panic!("settings not open") };
        assert!(!m.keybinds_sync_across_devices);
    });
    drop(rt);
}
