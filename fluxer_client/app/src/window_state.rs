use std::time::Duration;

use gpui_kit::{App, Bounds, Context, Pixels, Task, Window, WindowBounds, point, px, size};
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
}

impl SavedBounds {
    #[cfg(test)]
    pub(crate) fn new(x: i32, y: i32, width: i32, height: i32, maximized: bool) -> Self {
        Self { x, y, width, height, maximized }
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
}

pub fn restore(prefs: Option<&Prefs>, cx: &App) -> WindowBounds {
    if let Some(saved) = prefs.filter(|p| p.remember_window_state).and_then(|p| p.window_state)
        && cx.displays().iter().any(|display| saved.fits_on(display.bounds()))
    {
        return if saved.maximized {
            WindowBounds::Maximized(saved.bounds())
        } else {
            WindowBounds::Windowed(saved.bounds())
        };
    }
    WindowBounds::centered(size(px(1280.), px(800.)), cx)
}

pub fn capture(window: &Window) -> Option<SavedBounds> {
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
        let Some(bounds) = capture(window) else { return };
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

    #[test]
    fn detached_monitor_placement_is_rejected() {
        let main = Bounds { origin: point(px(0.), px(0.)), size: size(px(1920.), px(1080.)) };
        let saved = SavedBounds { x: -1000, y: 100, width: 800, height: 600, maximized: true };
        assert!(!saved.fits_on(main));
        let left = Bounds { origin: point(px(-1920.), px(0.)), ..main };
        assert!(saved.fits_on(left));
        assert!(SavedBounds { x: -700, ..saved }.fits_on(main));
        assert!(!SavedBounds { x: 100, width: 0, ..saved }.fits_on(main));
    }
}
