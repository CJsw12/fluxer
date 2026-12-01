//! System-wide voice hold key detection (`WH_KEYBOARD_LL`).
//!
//! The GPUI key handlers only see keys while the app window has focus. When
//! a voice hold shortcut is configured, one dedicated thread owns a low-level
//! keyboard hook so the key also works in a game. The hook never swallows keys
//! (it always calls `CallNextHookEx`), ignores injected input, and skips keys
//! while this process owns the foreground window (the GPUI path handles them,
//! so nothing fires twice). The decision logic is the pure [`HookState`].

#![cfg_attr(test, allow(dead_code))]

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::prefs::Prefs;
use crate::shortcuts;

/// Push-to-talk transition reported to the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PttEvent {
    Down,
    Up,
    MuteDown,
    MuteUp,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Mods {
    pub(crate) ctrl: bool,
    pub(crate) shift: bool,
    pub(crate) alt: bool,
    pub(crate) meta: bool,
}

/// One enabled push-to-talk keybind: virtual-key code plus the exact modifier set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PttBinding {
    pub(crate) vk: u32,
    pub(crate) mods: Mods,
}

/// One keyboard transition as seen by the hook.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyInput {
    pub(crate) vk: u32,
    pub(crate) down: bool,
    pub(crate) mods: Mods,
    pub(crate) injected: bool,
    pub(crate) app_foreground: bool,
}

/// Hook-side state machine: which bindings exist and which key we reported as held.
#[derive(Debug, Default)]
pub(crate) struct HookState {
    bindings: Vec<PttBinding>,
    /// Key whose `Down` was reported and whose release has not been reported yet.
    held: Option<u32>,
    mute_mode: bool,
}

impl HookState {
    pub(crate) fn set_bindings(&mut self, bindings: Vec<PttBinding>) {
        self.bindings = bindings;
        self.held = None;
    }

    pub(crate) fn process(&mut self, key: KeyInput) -> Option<PttEvent> {
        if key.injected {
            return None;
        }
        if key.down {
            // Key repeat, or the window path owns the key.
            if self.held.is_some() || (key.app_foreground && !self.mute_mode) {
                return None;
            }
            let hit = self.bindings.iter().any(|b| b.vk == key.vk && b.mods == key.mods);
            if hit {
                self.held = Some(key.vk);
                if !key.app_foreground {
                    return Some(if self.mute_mode { PttEvent::MuteDown } else { PttEvent::Down });
                }
            }
            return None;
        }
        if self.held == Some(key.vk) {
            self.held = None;
            return Some(if self.mute_mode { PttEvent::MuteUp } else { PttEvent::Up });
        }
        // Pressed in the app window, released after switching away: the UI side
        // ignores the release when the gate is not held.
        if !self.mute_mode && self.held.is_none() && !key.app_foreground && self.bindings.iter().any(|b| b.vk == key.vk) {
            return Some(PttEvent::Up);
        }
        None
    }
}

/// Windows virtual-key code for a canonical key token (`shortcuts::canonical_key_token`).
pub(crate) fn vk_for_token(token: &str) -> Option<u32> {
    let mut chars = token.chars();
    let first = chars.next()?;
    if chars.next().is_none() {
        return match first {
            'a'..='z' => Some(0x41 + (first as u32 - 'a' as u32)),
            '0'..='9' => Some(0x30 + (first as u32 - '0' as u32)),
            ';' => Some(0xBA),
            '=' => Some(0xBB),
            ',' => Some(0xBC),
            '-' => Some(0xBD),
            '.' => Some(0xBE),
            '/' => Some(0xBF),
            '`' => Some(0xC0),
            '[' => Some(0xDB),
            '\\' => Some(0xDC),
            ']' => Some(0xDD),
            '\'' => Some(0xDE),
            _ => None,
        };
    }
    if let Some(n) = token.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then(|| 0x70 + n - 1);
    }
    match token {
        "backspace" => Some(0x08),
        "tab" => Some(0x09),
        "enter" => Some(0x0D),
        "escape" => Some(0x1B),
        "space" => Some(0x20),
        "pageup" => Some(0x21),
        "pagedown" => Some(0x22),
        "end" => Some(0x23),
        "home" => Some(0x24),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        "insert" => Some(0x2D),
        "delete" => Some(0x2E),
        _ => None,
    }
}

/// Enabled push-to-talk keybinds (same entries the window-focus path matches on).
pub(crate) fn bindings_from_prefs(prefs: &Prefs) -> Vec<PttBinding> {
    let mut out = Vec::new();
    for entry in &prefs.custom_keybinds {
        let is_ptt = if prefs.voice_push_to_talk {
            matches!(entry.action.as_deref(), Some("voice_push_to_talk" | "voice_push_to_talk_priority"))
        } else {
            entry.action.as_deref() == Some("voice_push_to_mute")
        };
        if !entry.enabled || !is_ptt {
            continue;
        }
        let normalized = shortcuts::normalize_combo(&entry.combo);
        let Some(main) = shortcuts::combo_main_key(&entry.combo) else { continue };
        let Some(vk) = vk_for_token(&main) else { continue };
        let prefix = normalized.strip_suffix(main.as_str()).unwrap_or("");
        let tokens: HashSet<&str> = prefix.split('-').filter(|t| !t.is_empty()).collect();
        let binding = PttBinding {
            vk,
            mods: Mods {
                ctrl: tokens.contains("ctrl"),
                shift: tokens.contains("shift"),
                alt: tokens.contains("alt"),
                meta: tokens.contains("meta"),
            },
        };
        if !out.contains(&binding) {
            out.push(binding);
        }
    }
    out
}

static STATE: Mutex<HookState> = Mutex::new(HookState { bindings: Vec::new(), held: None, mute_mode: false });
static SENDER: Mutex<Option<UnboundedSender<PttEvent>>> = Mutex::new(None);

/// Creates the event stream the UI thread drains. Call once; later calls replace the stream.
pub(crate) fn take_events() -> UnboundedReceiver<PttEvent> {
    let (tx, rx) = unbounded();
    *SENDER.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
    rx
}

fn emit(event: PttEvent) {
    if let Some(tx) = SENDER.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        let _ = tx.unbounded_send(event);
    }
}

/// Whether the system-wide hook thread is currently installed (probe/diagnostics).
pub(crate) fn is_installed() -> bool {
    #[cfg(all(windows, not(test)))]
    {
        imp::is_installed()
    }
    #[cfg(not(all(windows, not(test))))]
    {
        false
    }
}

/// Installs or refreshes the hook while there are usable bindings. A no-op under test.
/// Returns whether the bindings changed.
pub(crate) fn configure(bindings: Vec<PttBinding>, mute_mode: bool) -> bool {
    #[cfg(test)]
    {
        let _ = (bindings, mute_mode);
        false
    }
    #[cfg(not(test))]
    {
        let install = !bindings.is_empty();
        let changed = {
            let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
            let changed = state.bindings != bindings || state.mute_mode != mute_mode;
            if changed {
                state.set_bindings(bindings);
                state.mute_mode = mute_mode;
            }
            changed
        };
        if install {
            imp::install();
        } else {
            imp::uninstall();
        }
        changed
    }
}

#[cfg(all(windows, not(test)))]
mod imp {
    use std::sync::{Mutex, PoisonError};
    use std::thread::JoinHandle;

    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HC_ACTION, KBDLLHOOKSTRUCT,
        LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
        WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    use super::{KeyInput, Mods, STATE, emit};

    struct HookThread {
        thread_id: u32,
        join: JoinHandle<()>,
    }

    static THREAD: Mutex<Option<HookThread>> = Mutex::new(None);

    pub(super) fn install() {
        let mut slot = THREAD.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Option<u32>>();
        let spawned = std::thread::Builder::new().name("global-ptt-hook".into()).spawn(move || run_hook_thread(&ready_tx));
        let Ok(join) = spawned else {
            tracing::warn!("global push-to-talk: could not spawn the hook thread");
            return;
        };
        match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Some(thread_id)) => {
                tracing::info!("global push-to-talk hook installed");
                *slot = Some(HookThread { thread_id, join });
            }
            _ => {
                tracing::warn!("global push-to-talk: keyboard hook could not be installed");
                let _ = join.join();
            }
        }
    }

    pub(super) fn is_installed() -> bool {
        THREAD.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    pub(super) fn uninstall() {
        let Some(hook) = THREAD.lock().unwrap_or_else(PoisonError::into_inner).take() else { return };
        // SAFETY: plain Win32 call posting WM_QUIT to a thread that owns a message queue.
        let _ = unsafe { PostThreadMessageW(hook.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        let _ = hook.join.join();
        tracing::info!("global push-to-talk hook removed");
    }

    fn run_hook_thread(ready: &std::sync::mpsc::Sender<Option<u32>>) {
        // SAFETY: Win32 hook setup and message pump on this thread only; the hook
        // procedure is a plain function that touches statics behind mutexes.
        unsafe {
            let module = GetModuleHandleW(None).ok().map(Into::into);
            let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), module, 0) {
                Ok(hook) => hook,
                Err(err) => {
                    tracing::warn!(%err, "SetWindowsHookExW(WH_KEYBOARD_LL) failed");
                    let _ = ready.send(None);
                    return;
                }
            };
            // Create the thread message queue so WM_QUIT can be posted to it.
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            let _ = ready.send(Some(GetCurrentThreadId()));
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
            let _ = UnhookWindowsHookEx(hook);
        }
    }

    fn mods_now() -> Mods {
        let down = |vk: i32| {
            // SAFETY: GetAsyncKeyState only reads the keyboard state.
            let state = unsafe { GetAsyncKeyState(vk) };
            state < 0
        };
        Mods {
            ctrl: down(0x11),
            shift: down(0x10),
            alt: down(0x12),
            meta: down(0x5B) || down(0x5C),
        }
    }

    fn app_is_foreground() -> bool {
        // SAFETY: read-only Win32 queries.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            pid == std::process::id()
        }
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 && lparam.0 != 0 {
            let message = wparam.0 as u32;
            let down = match message {
                WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
                WM_KEYUP | WM_SYSKEYUP => Some(false),
                _ => None,
            };
            if let Some(down) = down {
                // SAFETY: for WH_KEYBOARD_LL with HC_ACTION, lParam points at a KBDLLHOOKSTRUCT.
                let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
                let input = KeyInput {
                    vk: info.vkCode,
                    down,
                    mods: mods_now(),
                    injected: info.flags.0 & LLKHF_INJECTED.0 != 0,
                    app_foreground: app_is_foreground(),
                };
                let event = STATE.lock().unwrap_or_else(PoisonError::into_inner).process(input);
                if let Some(event) = event {
                    emit(event);
                }
            }
        }
        // SAFETY: always pass the event on; push-to-talk never swallows keys.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

#[cfg(all(not(windows), not(test)))]
mod imp {
    pub(super) fn install() {}
    pub(super) fn uninstall() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: u32 = 0x56;
    const T: u32 = 0x54;

    fn ctrl() -> Mods {
        Mods { ctrl: true, ..Mods::default() }
    }

    fn key(vk: u32, down: bool, mods: Mods) -> KeyInput {
        KeyInput { vk, down, mods, injected: false, app_foreground: false }
    }

    fn state(bindings: &[PttBinding]) -> HookState {
        let mut s = HookState::default();
        s.set_bindings(bindings.to_vec());
        s
    }

    #[test]
    fn down_matches_exact_modifiers_and_repeat_is_suppressed() {
        let mut s = state(&[PttBinding { vk: V, mods: ctrl() }]);
        assert_eq!(s.process(key(V, true, Mods::default())), None, "modifiers must match exactly");
        assert_eq!(s.process(key(T, true, ctrl())), None, "other key");
        assert_eq!(s.process(key(V, true, ctrl())), Some(PttEvent::Down));
        assert_eq!(s.process(key(V, true, ctrl())), None, "auto-repeat while held");
        assert_eq!(s.process(key(V, false, ctrl())), Some(PttEvent::Up));
        assert_eq!(s.process(key(V, true, ctrl())), Some(PttEvent::Down), "pressing again re-opens");
    }

    #[test]
    fn up_is_reported_even_when_modifiers_are_released_first() {
        let mut s = state(&[PttBinding { vk: V, mods: ctrl() }]);
        assert_eq!(s.process(key(V, true, ctrl())), Some(PttEvent::Down));
        assert_eq!(s.process(key(V, false, Mods::default())), Some(PttEvent::Up));
    }

    #[test]
    fn window_focus_defers_to_the_gpui_path() {
        let mut s = state(&[PttBinding { vk: V, mods: ctrl() }]);
        let mut input = key(V, true, ctrl());
        input.app_foreground = true;
        assert_eq!(s.process(input), None);
        input.down = false;
        assert_eq!(s.process(input), None, "in-app press and release stay with GPUI");

        // Held from outside, then the app gains focus: the release still arrives once.
        assert_eq!(s.process(key(V, true, ctrl())), Some(PttEvent::Down));
        let mut up = key(V, false, ctrl());
        up.app_foreground = true;
        assert_eq!(s.process(up), Some(PttEvent::Up));
    }

    #[test]
    fn key_pressed_in_app_and_released_outside_reports_up() {
        let mut s = state(&[PttBinding { vk: V, mods: ctrl() }]);
        assert_eq!(s.process(key(V, false, Mods::default())), Some(PttEvent::Up));
        assert_eq!(s.process(key(T, false, Mods::default())), None, "unrelated key");
    }

    #[test]
    fn push_to_mute_tracks_the_exact_key_across_focus_changes() {
        let mut s = state(&[PttBinding { vk: V, mods: ctrl() }, PttBinding { vk: T, mods: ctrl() }]);
        s.mute_mode = true;
        let mut app_down = key(V, true, ctrl());
        app_down.app_foreground = true;
        assert_eq!(s.process(app_down), None);
        assert_eq!(s.process(key(T, false, ctrl())), None);
        assert_eq!(s.process(key(V, false, Mods::default())), Some(PttEvent::MuteUp));
        assert_eq!(s.process(key(T, true, ctrl())), Some(PttEvent::MuteDown));
        assert_eq!(s.process(key(V, false, ctrl())), None);
        assert_eq!(s.process(key(T, false, ctrl())), Some(PttEvent::MuteUp));
    }

    #[test]
    fn injected_input_and_empty_bindings_are_ignored() {
        let mut s = state(&[PttBinding { vk: V, mods: ctrl() }]);
        let mut input = key(V, true, ctrl());
        input.injected = true;
        assert_eq!(s.process(input), None);
        let mut empty = HookState::default();
        assert_eq!(empty.process(key(V, true, ctrl())), None);
        s.set_bindings(Vec::new());
        assert_eq!(s.process(key(V, true, ctrl())), None);
    }

    #[test]
    fn rebinding_clears_a_stale_held_key() {
        let mut s = state(&[PttBinding { vk: V, mods: Mods::default() }]);
        assert_eq!(s.process(key(V, true, Mods::default())), Some(PttEvent::Down));
        s.set_bindings(vec![PttBinding { vk: T, mods: Mods::default() }]);
        assert_eq!(s.process(key(V, false, Mods::default())), None);
    }

    #[test]
    fn token_to_virtual_key_table() {
        assert_eq!(vk_for_token("v"), Some(0x56));
        assert_eq!(vk_for_token("0"), Some(0x30));
        assert_eq!(vk_for_token("f1"), Some(0x70));
        assert_eq!(vk_for_token("f24"), Some(0x87));
        assert_eq!(vk_for_token("f25"), None);
        assert_eq!(vk_for_token("space"), Some(0x20));
        assert_eq!(vk_for_token("`"), Some(0xC0));
        assert_eq!(vk_for_token("-"), Some(0xBD));
        assert_eq!(vk_for_token("pagedown"), Some(0x22));
        assert_eq!(vk_for_token("nonsense"), None);
    }

    #[test]
    fn bindings_come_from_enabled_ptt_entries_only() {
        use crate::prefs::{CustomKeybindEntry, Prefs};
        let entry = |id: &str, action: &str, combo: &str, enabled: bool| CustomKeybindEntry {
            id: id.to_owned(),
            action: Some(action.to_owned()),
            combo: combo.to_owned(),
            enabled,
        };
        let mut prefs = Prefs::default();
        prefs.voice_push_to_talk = true;
        prefs.custom_keybinds = vec![
            entry("a", "voice_push_to_talk", "ctrl-shift-t", true),
            entry("b", "voice_push_to_talk_priority", "f9", true),
            entry("c", "voice_push_to_talk", "v", false),
            entry("d", "nav_quick_switcher", "ctrl-k", true),
            entry("e", "voice_push_to_talk", "ctrl--", true),
            entry("f", "voice_push_to_talk", "", true),
            entry("g", "voice_push_to_talk", "ctrl-shift-t", true),
        ];
        let got = bindings_from_prefs(&prefs);
        assert_eq!(
            got,
            vec![
                PttBinding { vk: 0x54, mods: Mods { ctrl: true, shift: true, ..Mods::default() } },
                PttBinding { vk: 0x78, mods: Mods::default() },
                PttBinding { vk: 0xBD, mods: ctrl() },
            ]
        );
    }
}
