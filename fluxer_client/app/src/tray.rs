//! System tray icon, context menu, and close-to-tray policy (Windows).

use std::sync::atomic::{AtomicBool, Ordering};

static CLOSE_TO_TRAY: AtomicBool = AtomicBool::new(true);
static MINIMIZE_TO_TRAY: AtomicBool = AtomicBool::new(false);
static TRAY_ACTIVE: AtomicBool = AtomicBool::new(false);
static QUITTING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayTone {
    #[default]
    Auto,
    White,
    Black,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayAppearance {
    Colored,
    White,
    Black,
}

fn appearance(colored: bool, tone: TrayTone, light_taskbar: bool) -> TrayAppearance {
    if colored {
        return TrayAppearance::Colored;
    }
    match tone {
        TrayTone::Auto if light_taskbar => TrayAppearance::Black,
        TrayTone::Auto | TrayTone::White => TrayAppearance::White,
        TrayTone::Black => TrayAppearance::Black,
    }
}

pub fn set_close_to_tray(enabled: bool) {
    CLOSE_TO_TRAY.store(enabled, Ordering::SeqCst);
}

pub fn close_to_tray() -> bool {
    CLOSE_TO_TRAY.load(Ordering::SeqCst)
}

pub fn set_minimize_to_tray(enabled: bool) {
    MINIMIZE_TO_TRAY.store(enabled, Ordering::SeqCst);
}

pub fn should_start_hidden(autostart_launch: bool, start_minimized: bool) -> bool {
    cfg!(windows) && autostart_launch && start_minimized
}

pub fn is_active() -> bool {
    TRAY_ACTIVE.load(Ordering::SeqCst)
}

pub fn request_quit() {
    QUITTING.store(true, Ordering::SeqCst);
}

pub fn is_quitting() -> bool {
    QUITTING.load(Ordering::SeqCst)
}

/// Whether `on_window_should_close` should allow the window to close (`true`)
/// or minimize to tray and keep the process alive (`false`).
pub fn should_allow_window_close(close_to_tray: bool, tray_active: bool, quitting: bool) -> bool {
    quitting || !close_to_tray || !tray_active
}

pub fn should_intercept_close() -> bool {
    !should_allow_window_close(close_to_tray(), is_active(), is_quitting())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    OpenSettings,
    ToggleNotifications,
    Quit,
}

/// Maps a clicked tray menu item ID to its corresponding [`TrayAction`].
pub fn map_menu_action<Id: PartialEq>(
    clicked_id: &Id,
    open_id: &Id,
    settings_id: &Id,
    mute_id: &Id,
    quit_id: &Id,
) -> Option<TrayAction> {
    if clicked_id == open_id {
        Some(TrayAction::ShowWindow)
    } else if clicked_id == settings_id {
        Some(TrayAction::OpenSettings)
    } else if clicked_id == mute_id {
        Some(TrayAction::ToggleNotifications)
    } else if clicked_id == quit_id {
        Some(TrayAction::Quit)
    } else {
        None
    }
}

/// `TrayIconImage.ts` `paintTrayIndicatorDot`: cuts a gap and paints a red unread dot into the
/// top-right corner of an RGBA image.
pub fn paint_indicator_dot(rgba: &mut [u8], width: u32, height: u32) {
    const DOT_RADIUS_RATIO: f32 = 0.22;
    const DOT_GAP_RATIO: f32 = 0.0625;
    const SUBSAMPLES: u32 = 4;
    const DOT_RGB: [u8; 3] = [0xdd, 0x00, 0x00];
    let (w, h) = (width as usize, height as usize);
    if rgba.len() != w * h * 4 || w == 0 || h == 0 {
        return;
    }
    let size = width.min(height) as f32;
    let radius = size * DOT_RADIUS_RATIO;
    let cut_radius = radius + size * DOT_GAP_RATIO;
    let (center_x, center_y) = (width as f32 - radius, radius);
    let coverage = |x: usize, y: usize, r: f32| -> f32 {
        let mut hits = 0;
        for sy in 0..SUBSAMPLES {
            let dy = y as f32 + (sy as f32 + 0.5) / SUBSAMPLES as f32 - center_y;
            for sx in 0..SUBSAMPLES {
                let dx = x as f32 + (sx as f32 + 0.5) / SUBSAMPLES as f32 - center_x;
                if dx * dx + dy * dy <= r * r {
                    hits += 1;
                }
            }
        }
        hits as f32 / (SUBSAMPLES * SUBSAMPLES) as f32
    };
    let min_x = (center_x - cut_radius).floor().max(0.0) as usize;
    let max_y = ((center_y + cut_radius).ceil().max(0.0) as usize).min(h);
    for y in 0..max_y {
        for x in min_x..w {
            let cut = coverage(x, y, cut_radius);
            if cut == 0.0 {
                continue;
            }
            let dot = coverage(x, y, radius);
            let at = (y * w + x) * 4;
            for channel in 0..3 {
                rgba[at + channel] = (f32::from(rgba[at + channel]) * (1.0 - cut) + f32::from(DOT_RGB[channel]) * dot).round() as u8;
            }
            rgba[at + 3] = (f32::from(rgba[at + 3]) * (1.0 - cut) + 255.0 * dot).round() as u8;
        }
    }
}

/// Computes the next desktop notification enabled state when toggled from the tray.
pub fn toggle_notifications_state(currently_enabled: bool) -> bool {
    !currently_enabled
}

/// Generates a 32x32 RGBA fallback icon (`#4641D9` Fluxer brand circle) when
/// no embedded Win32 icon resource is available (e.g., dev runs or non-res exe).
pub fn fallback_rgba_icon() -> (Vec<u8>, u32, u32) {
    const SIZE: u32 = 32;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as i32 - 16;
            let dy = y as i32 - 16;
            if dx * dx + dy * dy <= 14 * 14 {
                rgba.extend_from_slice(&[0x46, 0x41, 0xd9, 0xff]);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    (rgba, SIZE, SIZE)
}

#[cfg(target_os = "windows")]
mod imp {
    use std::sync::atomic::Ordering;

    use gpui_kit::{AnyWindowHandle, App, AsyncApp, Global, WeakEntity};
    use gpui_kit::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use tokio::sync::mpsc;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible, SW_HIDE, ShowWindowAsync};

    use super::{TRAY_ACTIVE, TrayAction, TrayAppearance, appearance, fallback_rgba_icon, request_quit};
    use crate::platform;
    use crate::prefs::Prefs;
    use crate::root::{AppRoot, Screen};
    use crate::ui::l10n;
    use crate::ui::overlay::Overlay;

    struct HeldTray {
        tray: Option<TrayIcon>,
        menu: Menu,
        appearance: Option<TrayAppearance>,
        /// The app badge the tray icon and tooltip currently show.
        badge: i32,
        /// What the tray image was last built from: appearance and unread indicator.
        applied: Option<(TrayAppearance, bool)>,
    }
    impl Global for HeldTray {}

    fn load_icon(appearance: TrayAppearance, indicator: bool) -> Option<Icon> {
        const COLORED: &[u8] = include_bytes!("../../../fluxer_desktop/build_resources/icons-stable/16x16.png");
        const MONO: &[u8] = include_bytes!("../../../fluxer_desktop/build_resources/icons-stable/FluxerTrayTemplate.png");
        let (mut rgba, width, height) = match image::load_from_memory(if appearance == TrayAppearance::Colored { COLORED } else { MONO }) {
            Ok(image) => {
                let image = image.into_rgba8();
                let (width, height) = image.dimensions();
                (image.into_raw(), width, height)
            }
            Err(err) => {
                tracing::warn!(%err, "could not decode the tray icon");
                fallback_rgba_icon()
            }
        };
        if appearance != TrayAppearance::Colored {
            let tone = if appearance == TrayAppearance::White { 255 } else { 0 };
            for pixel in rgba.chunks_exact_mut(4) {
                pixel[..3].fill(tone);
            }
        }
        if indicator {
            super::paint_indicator_dot(&mut rgba, width, height);
        }
        Icon::from_rgba(rgba, width, height).ok()
    }

    pub fn apply(prefs: &Prefs, cx: &mut App) {
        if cx.try_global::<HeldTray>().is_none() {
            return;
        }
        let held = cx.global_mut::<HeldTray>();
        if !prefs.show_tray_icon {
            held.tray = None;
            held.appearance = None;
            held.applied = None;
            TRAY_ACTIVE.store(false, Ordering::SeqCst);
            return;
        }
        let light_taskbar = windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|key| key.get_u32("SystemUsesLightTheme"))
            .is_ok_and(|value| value != 0);
        let appearance = appearance(prefs.colored_tray_icon, prefs.tray_icon_tone, light_taskbar);
        let indicator = held.badge != 0;
        if held.applied == Some((appearance, indicator)) && held.tray.is_some() {
            return;
        }
        let Some(icon) = load_icon(appearance, indicator) else { return };
        let result = match &held.tray {
            Some(tray) => tray
                .set_icon(Some(icon))
                .and_then(|()| tray.set_tooltip(Some(crate::badge::tooltip(platform::APP_DISPLAY_NAME, held.badge)))),
            None => TrayIconBuilder::new()
                .with_tooltip(crate::badge::tooltip(platform::APP_DISPLAY_NAME, held.badge))
                .with_icon(icon)
                .with_menu(Box::new(held.menu.clone()))
                .with_menu_on_left_click(false)
                .build()
                .map(|tray| held.tray = Some(tray)),
        };
        match result {
            Ok(()) => {
                held.appearance = Some(appearance);
                held.applied = Some((appearance, indicator));
                TRAY_ACTIVE.store(true, Ordering::SeqCst);
            }
            Err(err) => tracing::warn!(%err, "could not apply the system tray icon"),
        }
    }

    /// Shows the app badge on the tray icon (red dot, tooltip) and the taskbar button (overlay icon).
    pub fn set_unread_badge(badge: i32, prefs: &Prefs, cx: &mut App) {
        crate::taskbar_badge::set_overlay(
            crate::badge::overlay_index(badge),
            prefs.dark_taskbar_badge,
            &crate::badge::describe(badge).unwrap_or_else(|| l10n::tr("No Notifications")),
        );
        let Some(held) = cx.try_global::<HeldTray>() else { return };
        if held.badge == badge {
            return;
        }
        cx.global_mut::<HeldTray>().badge = badge;
        apply(prefs, cx);
    }

    pub fn current_appearance(cx: &App) -> Option<TrayAppearance> {
        cx.try_global::<HeldTray>().and_then(|held| held.appearance)
    }

    fn native_handle(window: &Window) -> Option<HWND> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { return None };
        Some(HWND(handle.hwnd.get() as *mut _))
    }

    pub fn window_shown(window: &Window) -> bool {
        native_handle(window).is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
    }

    pub fn observe_minimize(window: &mut Window) {
        if let Some(hwnd) = native_handle(window) {
            crate::taskbar_badge::remember_window(hwnd);
        }
        window.observe_window_visibility(|visibility, window, _| {
            if visibility.is_visible()
                || !super::MINIMIZE_TO_TRAY.load(Ordering::SeqCst)
                || !super::is_active()
            {
                return;
            }
            let Some(hwnd) = native_handle(window) else { return };
            // A newly created window can also be hidden.
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindowAsync(hwnd, SW_HIDE);
                }
            }
        }).detach();
    }

    pub fn install(window_handle: AnyWindowHandle, root: WeakEntity<AppRoot>, prefs: &Prefs, cx: &mut App) {
        if cx.try_global::<HeldTray>().is_some() {
            return;
        }
        let menu = Menu::new();
        let open_item = MenuItem::new(
            l10n::tr_args("Open {productName}", &[("productName", platform::APP_DISPLAY_NAME)]),
            true,
            None,
        );
        let settings_item = MenuItem::new(l10n::tr("Settings"), true, None);
        let mute_item = MenuItem::new(l10n::tr("Mute notifications"), true, None);
        let quit_item = MenuItem::new(
            l10n::tr_args("Quit {appName}", &[("appName", platform::APP_DISPLAY_NAME)]),
            true,
            None,
        );

        let open_id = open_item.id().clone();
        let settings_id = settings_item.id().clone();
        let mute_id = mute_item.id().clone();
        let quit_id = quit_item.id().clone();

        if let Err(err) = menu
            .append(&open_item)
            .and_then(|()| menu.append(&settings_item))
            .and_then(|()| menu.append(&mute_item))
            .and_then(|()| menu.append(&PredefinedMenuItem::separator()))
            .and_then(|()| menu.append(&quit_item))
        {
            tracing::warn!(%err, "could not build the tray context menu");
            return;
        }

        cx.set_global(HeldTray { tray: None, menu, appearance: None, badge: 0, applied: None });
        apply(prefs, cx);

        let (tx, mut rx) = mpsc::unbounded_channel::<TrayAction>();
        let click_tx = tx.clone();
        TrayIconEvent::set_event_handler(Some(move |event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => {
                let _ = click_tx.send(TrayAction::ShowWindow);
            }
            _ => {}
        }));

        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(action) = super::map_menu_action(&event.id, &open_id, &settings_id, &mute_id, &quit_id) {
                let _ = tx.send(action);
            }
        }));

        cx.spawn(async move |cx: &mut AsyncApp| {
            while let Some(action) = rx.recv().await {
                handle_action(action, window_handle, &root, cx);
            }
        })
        .detach();
    }

    fn handle_action(
        action: TrayAction,
        window_handle: AnyWindowHandle,
        root: &WeakEntity<AppRoot>,
        cx: &mut AsyncApp,
    ) {
        match action {
            TrayAction::ShowWindow => {
                let _ = window_handle.update(cx, |_, window, _| window.activate_window());
            }
            TrayAction::OpenSettings => {
                let _ = window_handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    let _ = root.update(cx, |app_root, cx| {
                        if let Screen::Client(client) = &app_root.screen {
                            client.update(cx, |view, cx| {
                                if !matches!(view.overlay, Overlay::Settings(_)) {
                                    view.open_settings(window, cx);
                                }
                            });
                        }
                    });
                });
            }
            TrayAction::ToggleNotifications => {
                let _ = cx.update(|cx| {
                    let _ = root.update(cx, |app_root, cx| {
                        if let Screen::Client(client) = &app_root.screen {
                            client.update(cx, |view, cx| {
                                let next = super::toggle_notifications_state(view.notifier.enabled);
                                view.settings_set_notifications(next, cx);
                            });
                        }
                    });
                });
            }
            TrayAction::Quit => {
                request_quit();
                let _ = cx.update(|cx| cx.quit());
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{apply, current_appearance, install, observe_minimize, set_unread_badge, window_shown};

#[cfg(not(target_os = "windows"))]
pub fn apply(_prefs: &crate::prefs::Prefs, _cx: &mut gpui_kit::App) {}

#[cfg(not(target_os = "windows"))]
pub fn current_appearance(_cx: &gpui_kit::App) -> Option<TrayAppearance> { None }

#[cfg(not(target_os = "windows"))]
pub fn set_unread_badge(_badge: i32, _prefs: &crate::prefs::Prefs, _cx: &mut gpui_kit::App) {}

#[cfg(not(target_os = "windows"))]
pub fn observe_minimize(_window: &mut gpui_kit::Window) {}

#[cfg(not(target_os = "windows"))]
pub fn window_shown(window: &gpui_kit::Window) -> bool {
    window.visibility().is_visible()
}

#[cfg(not(target_os = "windows"))]
pub fn install(
    _window_handle: gpui_kit::AnyWindowHandle,
    _root: gpui_kit::WeakEntity<crate::root::AppRoot>,
    _prefs: &crate::prefs::Prefs,
    _cx: &mut gpui_kit::App,
) {
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colored_and_manual_tones_override_auto_taskbar_tone() {
        assert_eq!(appearance(true, TrayTone::Black, true), TrayAppearance::Colored);
        assert_eq!(appearance(false, TrayTone::Auto, true), TrayAppearance::Black);
        assert_eq!(appearance(false, TrayTone::Auto, false), TrayAppearance::White);
        assert_eq!(appearance(false, TrayTone::Black, false), TrayAppearance::Black);
        assert_eq!(appearance(false, TrayTone::White, true), TrayAppearance::White);
    }

    #[test]
    fn only_login_launch_with_start_minimized_starts_hidden() {
        assert!(!should_start_hidden(false, false));
        assert!(!should_start_hidden(false, true));
        assert!(!should_start_hidden(true, false));
        assert_eq!(should_start_hidden(true, true), cfg!(windows));
    }

    #[test]
    fn close_policy_respects_quit_flag_and_tray_state() {
        for (close_to_tray, tray_active, quitting, expected) in [
            (false, false, false, true),
            (false, true, false, true),
            (true, false, false, true),
            (true, true, false, false),
            (false, false, true, true),
            (false, true, true, true),
            (true, false, true, true),
            (true, true, true, true),
        ] {
            assert_eq!(
                should_allow_window_close(close_to_tray, tray_active, quitting),
                expected,
                "close_to_tray={close_to_tray}, tray_active={tray_active}, quitting={quitting}"
            );
        }
    }

    #[test]
    fn fallback_rgba_icon_has_expected_dimensions_and_circle() {
        let (rgba, width, height) = fallback_rgba_icon();
        assert_eq!((width, height), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Center pixel (16, 16) is opaque Fluxer brand indigo (#4641D9).
        let center = (16 * 32 + 16) * 4;
        assert_eq!(&rgba[center..center + 4], &[0x46, 0x41, 0xd9, 0xff]);
        // Corner pixel (0, 0) is transparent.
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn menu_id_mapping_resolves_all_actions_and_ignores_unknown() {
        let open = "open";
        let settings = "settings";
        let mute = "mute";
        let quit = "quit";

        assert_eq!(
            map_menu_action(&"open", &open, &settings, &mute, &quit),
            Some(TrayAction::ShowWindow)
        );
        assert_eq!(
            map_menu_action(&"settings", &open, &settings, &mute, &quit),
            Some(TrayAction::OpenSettings)
        );
        assert_eq!(
            map_menu_action(&"mute", &open, &settings, &mute, &quit),
            Some(TrayAction::ToggleNotifications)
        );
        assert_eq!(
            map_menu_action(&"quit", &open, &settings, &mute, &quit),
            Some(TrayAction::Quit)
        );
        assert_eq!(map_menu_action(&"other", &open, &settings, &mute, &quit), None);
    }

    #[test]
    fn notification_toggle_flips_enabled_state() {
        assert!(!toggle_notifications_state(true));
        assert!(toggle_notifications_state(false));
    }

    #[test]
    fn tray_action_variants_are_distinct() {
        let actions = [
            TrayAction::ShowWindow,
            TrayAction::OpenSettings,
            TrayAction::ToggleNotifications,
            TrayAction::Quit,
        ];
        for (i, a) in actions.iter().enumerate() {
            for (j, b) in actions.iter().enumerate() {
                assert_eq!(i == j, a == b);
            }
        }
    }
}
