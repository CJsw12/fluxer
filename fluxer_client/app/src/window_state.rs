use std::time::Duration;

use gpui_kit::{App, Bounds, Context, DisplayId, Pixels, Task, Window, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

use crate::prefs::Prefs;
use crate::root::{AppRoot, Screen};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SavedBounds {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    #[serde(default)]
    maximized: bool,
    /// Stable id (`PlatformDisplay::uuid` as two `u64`) of the monitor the window was on. The
    /// coordinates above are logical pixels of that monitor's own scale, so they can only be
    /// restored onto it. Absent in files written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    monitor: Option<[u64; 2]>,
}

/// What `restore` needs to know about one monitor.
#[derive(Clone, Copy, Debug)]
struct MonitorInfo {
    id: DisplayId,
    uuid: Option<[u64; 2]>,
    /// Full monitor rectangle in the monitor's own logical pixels.
    bounds: Bounds<Pixels>,
    /// Work area (without the taskbar) in the same logical pixels.
    visible: Bounds<Pixels>,
}

fn monitor_key(display: &dyn gpui_kit::PlatformDisplay) -> Option<[u64; 2]> {
    display.uuid().ok().map(|uuid| {
        let (hi, lo) = uuid.as_u64_pair();
        [hi, lo]
    })
}

impl SavedBounds {
    #[cfg(test)]
    pub(crate) fn new(x: i32, y: i32, width: i32, height: i32, maximized: bool) -> Self {
        Self { x, y, width, height, maximized, monitor: None }
    }

    fn bounds(self) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(self.x as f32), px(self.y as f32)),
            size: size(px(self.width as f32), px(self.height as f32)),
        }
    }

    fn fits_on(self, display: Bounds<Pixels>) -> bool {
        let bounds = self.bounds();
        let overlap_width = (bounds.origin.x + bounds.size.width)
            .min(display.origin.x + display.size.width) - bounds.origin.x.max(display.origin.x);
        let overlap_height = (bounds.origin.y + bounds.size.height)
            .min(display.origin.y + display.size.height) - bounds.origin.y.max(display.origin.y);
        self.width >= 64 && self.height >= 64 && overlap_width >= px(64.) && overlap_height >= px(64.)
    }

    /// The monitor to open on and the placement to ask for, or `None` when the saved placement
    /// is unusable (monitor unplugged, placement off every screen, degenerate size).
    fn place(self, monitors: &[MonitorInfo]) -> Option<(DisplayId, WindowBounds)> {
        let monitor = match self.monitor {
            // The window sits in this monitor's logical space: only that monitor can take it back.
            Some(key) => monitors.iter().find(|m| m.uuid == Some(key)).filter(|m| self.fits_on(m.visible))?,
            // Old files carry no monitor: take the first one the rectangle overlaps.
            None => monitors.iter().find(|m| self.fits_on(m.bounds))?,
        };
        let mut bounds = self.bounds();
        // A monitor with a smaller work area than before must not push the window off screen.
        bounds.size.width = bounds.size.width.min(monitor.visible.size.width);
        bounds.size.height = bounds.size.height.min(monitor.visible.size.height);
        let placement = if self.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) };
        Some((monitor.id, placement))
    }
}

/// The saved placement and the monitor it belongs to, or the centered default on the primary
/// monitor (`None` display) when it cannot be restored.
pub fn restore(prefs: Option<&Prefs>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    if let Some(saved) = prefs.filter(|p| p.remember_window_state).and_then(|p| p.window_state) {
        let monitors: Vec<MonitorInfo> = cx
            .displays()
            .iter()
            .map(|display| MonitorInfo {
                id: display.id(),
                uuid: monitor_key(display.as_ref()),
                bounds: display.bounds(),
                visible: display.visible_bounds(),
            })
            .collect();
        if let Some((display, placement)) = saved.place(&monitors) {
            return (placement, Some(display));
        }
    }
    (WindowBounds::centered(size(px(1280.), px(800.)), cx), None)
}

pub fn capture(window: &Window, cx: &App) -> Option<SavedBounds> {
    if !window.visibility().is_visible() {
        return None;
    }
    let placement = window.window_bounds();
    if matches!(placement, WindowBounds::Fullscreen(_)) {
        return None;
    }
    let bounds = placement.get_bounds();
    Some(SavedBounds {
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        width: f32::from(bounds.size.width).round() as i32,
        height: f32::from(bounds.size.height).round() as i32,
        maximized: matches!(placement, WindowBounds::Maximized(_)),
        monitor: window.display(cx).and_then(|display| monitor_key(display.as_ref())),
    })
}

pub fn save(root: &mut AppRoot, bounds: SavedBounds, cx: &mut Context<AppRoot>) {
    if let Screen::Client(view) = &root.screen {
        view.update(cx, |view, _| view.prefs.set_window_state(bounds));
    }
    // Login and connection screens keep no loaded prefs; re-opening the file there could
    // overwrite every setting with defaults after a transient read failure, so skip saving.
}

pub fn install(window: &mut Window, cx: &mut Context<AppRoot>) {
    let mut pending: Option<Task<()>> = None;
    cx.observe_window_bounds(window, move |_, window, cx| {
        let Some(bounds) = capture(window, cx) else { return };
        let timer = cx.background_executor().timer(Duration::from_millis(500));
        drop(pending.replace(cx.spawn(async move |root, cx| {
            timer.await;
            let _ = root.update(cx, |root, cx| save(root, bounds, cx));
        })));
    }).detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    fn monitor(id: u64, uuid: u64, bounds: Bounds<Pixels>, visible: Bounds<Pixels>) -> MonitorInfo {
        MonitorInfo { id: DisplayId::new(id), uuid: Some([0, uuid]), bounds, visible }
    }

    /// 1920x1080 at 100% (primary) plus 3840x2160 at 150% to its right: the second monitor's
    /// logical origin is 1920 / 1.5 = 1280 and its logical size 2560x1440.
    fn two_monitors() -> Vec<MonitorInfo> {
        vec![
            monitor(1, 11, rect(0., 0., 1920., 1080.), rect(0., 0., 1920., 1040.)),
            monitor(2, 22, rect(1280., 0., 2560., 1440.), rect(1280., 0., 2560., 1400.)),
        ]
    }

    fn saved_on(x: i32, y: i32, monitor: Option<u64>) -> SavedBounds {
        SavedBounds { x, y, width: 1280, height: 800, maximized: false, monitor: monitor.map(|m| [0, m]) }
    }

    #[test]
    fn window_closed_on_a_scaled_monitor_reopens_there() {
        let (display, placement) = saved_on(1500, 200, Some(22)).place(&two_monitors()).unwrap();
        assert_eq!(display, DisplayId::new(2), "the saved monitor, not the primary one, gets the window");
        // The logical rectangle is handed over untouched: the platform converts it with the
        // chosen monitor's own scale factor.
        assert_eq!(placement, WindowBounds::Windowed(rect(1500., 200., 1280., 800.)));
    }

    #[test]
    fn unplugged_monitor_or_off_screen_placement_falls_back() {
        let monitors = two_monitors();
        assert!(saved_on(1500, 200, Some(33)).place(&monitors).is_none(), "monitor gone -> default on primary");
        assert!(saved_on(1500, 200, Some(22)).place(&monitors[..1]).is_none(), "second monitor removed");
        assert!(saved_on(-30000, -30000, Some(11)).place(&monitors).is_none(), "off every screen");
        // The saved monitor exists but the window would sit outside its own work area.
        assert!(saved_on(-5000, 200, Some(22)).place(&monitors).is_none());
        // A taskbar-only sliver of overlap is not visible enough.
        assert!(saved_on(100, 1030, Some(11)).place(&monitors).is_none());
    }

    #[test]
    fn old_files_without_a_monitor_still_restore() {
        let old: SavedBounds = serde_json::from_str(r#"{"x":-30,"y":40,"width":1280,"height":800,"maximized":true}"#).unwrap();
        assert_eq!(old.monitor, None);
        let (display, placement) = old.place(&two_monitors()).unwrap();
        assert_eq!(display, DisplayId::new(1));
        assert_eq!(placement, WindowBounds::Maximized(rect(-30., 40., 1280., 800.)));
        // Round trip keeps the new field and omits it when absent (older builds read the same file).
        let json = serde_json::to_string(&saved_on(1500, 200, Some(22))).unwrap();
        assert_eq!(serde_json::from_str::<SavedBounds>(&json).unwrap(), saved_on(1500, 200, Some(22)));
        assert!(!serde_json::to_string(&old).unwrap().contains("monitor"));
    }

    #[test]
    fn oversized_window_shrinks_to_a_smaller_work_area() {
        let small = vec![monitor(1, 11, rect(0., 0., 1024., 768.), rect(0., 0., 1024., 728.))];
        let (_, placement) = saved_on(0, 0, Some(11)).place(&small).unwrap();
        assert_eq!(placement, WindowBounds::Windowed(rect(0., 0., 1024., 728.)));
    }

    #[test]
    fn detached_monitor_placement_is_rejected() {
        let main = Bounds { origin: point(px(0.), px(0.)), size: size(px(1920.), px(1080.)) };
        let saved = SavedBounds { x: -1000, y: 100, width: 800, height: 600, maximized: true, monitor: None };
        assert!(!saved.fits_on(main));
        let left = Bounds { origin: point(px(-1920.), px(0.)), ..main };
        assert!(saved.fits_on(left));
        assert!(SavedBounds { x: -700, ..saved }.fits_on(main));
        assert!(!SavedBounds { x: 100, width: 0, ..saved }.fits_on(main));
    }
}
