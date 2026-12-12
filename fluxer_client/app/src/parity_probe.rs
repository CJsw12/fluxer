//! Release-safe parity probe. Active only when `FLUXER_PARITY_PROBE=1`; an
//! external harness joins Rust element geometry with the official app's DOM
//! `data-flx` ids (via the authenticated single-instance IPC) and drives the
//! window without OS input. When disabled every hook is a no-op and adds no
//! elements.
//!
//! Geometry is recorded from `canvas` prepaint callbacks (no app/view state is
//! mutated and `cx.notify()` is never called while rendering).

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::Location;
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui_kit::{
    App, Bounds, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, OperatingSystem, ParentElement, Pixels, PlatformInput, Styled, Window,
    AbsoluteLength, Div, ExternalPaths, FileDropEvent, Point, ScrollDelta, ScrollEvent, ScrollHandle, ScrollSource, StyleRefinement, TouchPhase, canvas, point, px, size,
};
use serde_json::{Value, json};

static ENABLED: OnceLock<bool> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static TEST_CAPTURE_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static TEST_BUILDING: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static TEST_LAST: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

/// True when `FLUXER_PARITY_PROBE=1` (read once), or inside a thread-local `test_capture` block.
pub fn enabled() -> bool {
    #[cfg(test)]
    if TEST_CAPTURE_ACTIVE.with(Cell::get) {
        return true;
    }
    *ENABLED.get_or_init(|| std::env::var("FLUXER_PARITY_PROBE").is_ok_and(|v| v == "1"))
}

/// Thread-isolated headless probe capture for parallel `cargo test` layout invariants.
/// Activates `.flx(...)` geometry recording on the current thread only (panic-safe).
#[cfg(test)]
pub fn test_capture<R>(f: impl FnOnce() -> R) -> (R, Vec<Entry>) {
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            TEST_CAPTURE_ACTIVE.with(|c| c.set(false));
            TEST_BUILDING.with(|b| b.borrow_mut().clear());
            TEST_LAST.with(|l| l.borrow_mut().clear());
        }
    }
    let _guard = ResetGuard;
    TEST_BUILDING.with(|b| b.borrow_mut().clear());
    TEST_LAST.with(|l| l.borrow_mut().clear());
    TEST_CAPTURE_ACTIVE.with(|c| c.set(true));
    let result = f();
    let entries = TEST_BUILDING.with(|b| {
        let cur = std::mem::take(&mut *b.borrow_mut());
        if !cur.is_empty() {
            cur
        } else {
            TEST_LAST.with(|l| std::mem::take(&mut *l.borrow_mut()))
        }
    });
    (result, entries)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub flx: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    clip: Bounds<Pixels>,
    pub text: Option<String>,
    /// `file:line` of the `.flx` call (repo-relative when possible).
    pub src: Option<String>,
    /// Declared (non-hover) style, only the fields that are set.
    pub style: Option<Value>,
    /// Prepaint scope of the tagged element itself (`Some` only for a `Div`,
    /// whose prepaint hooks bracket its children). Not serialized.
    pub scope: Option<u64>,
    /// Open prepaint scopes around the element, outermost first, excluding its
    /// own. Not serialized; resolved to `parent_flx`/`parent_idx` on inspect.
    pub ancestors: Vec<u64>,
}

#[cfg(test)]
impl Entry {
    /// Fraction `[0.0, 1.0]` of this element's bounds visible inside its active clip rect.
    pub fn visible_fraction(&self) -> f32 {
        let area = self.w.max(0.0) * self.h.max(0.0);
        if area <= 0.0 || !area.is_finite() {
            return 0.0;
        }
        let cx0 = f32::from(self.clip.origin.x);
        let cy0 = f32::from(self.clip.origin.y);
        let cx1 = cx0 + f32::from(self.clip.size.width);
        let cy1 = cy0 + f32::from(self.clip.size.height);
        let ix0 = self.x.max(cx0);
        let iy0 = self.y.max(cy0);
        let ix1 = (self.x + self.w).min(cx1);
        let iy1 = (self.y + self.h).min(cy1);
        let inter = (ix1 - ix0).max(0.0) * (iy1 - iy0).max(0.0);
        (inter / area).clamp(0.0, 1.0)
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioControls {
    pub mic_label: String,
    pub mic_muted: bool,
    pub speaker_label: String,
    pub speaker_deafened: bool,
}

#[derive(Default)]
struct Registry {
    building: Vec<Entry>,
    last: Vec<Entry>,
    building_audio: Option<AudioControls>,
    last_audio: Option<AudioControls>,
}

impl Registry {
    fn begin_frame(&mut self) {
        self.last = std::mem::take(&mut self.building);
        if self.building_audio.is_some() {
            self.last_audio = self.building_audio.take();
        }
    }
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    building: Vec::new(),
    last: Vec::new(),
    building_audio: None,
    last_audio: None,
});

thread_local! {
    /// Prepaint scopes of tagged `Div`s currently being prepainted (GPUI
    /// prepaint is a synchronous depth-first walk on the UI thread).
    static SCOPES: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    static NEXT_SCOPE: Cell<u64> = const { Cell::new(1) };
    /// Largest child count seen per `.flx` call site; bounds the identity
    /// prepaint order (every child index must be listed or it is skipped).
    static CHILD_MAX: RefCell<HashMap<&'static Location<'static>, usize>> = RefCell::new(HashMap::new());
}

/// Finishes the previous frame (its entries become the inspectable snapshot).
pub fn begin_frame() {
    SCOPES.with(|s| s.borrow_mut().clear());
    SCROLL_TARGETS.with_borrow_mut(HashMap::clear);
    SCROLL_HANDLES.with_borrow_mut(HashMap::clear);
    #[cfg(test)]
    if TEST_CAPTURE_ACTIVE.with(Cell::get) {
        TEST_BUILDING.with(|b| {
            let prev = std::mem::take(&mut *b.borrow_mut());
            TEST_LAST.with(|l| *l.borrow_mut() = prev);
        });
        return;
    }
    if let Ok(mut reg) = REGISTRY.lock() {
        reg.begin_frame();
    }
}

/// Child-index bound for the identity prepaint order of a call site.
fn order_len(site: &'static Location<'static>) -> usize {
    CHILD_MAX.with(|m| m.borrow().get(site).map_or(4096, |&n| (n * 2).max(n + 256)))
}

/// Brackets a tagged `Div`'s children with a prepaint scope: the dynamic
/// prepaint order (identity, run before the children) opens it and the
/// children-prepainted listener (run after them) closes it. Layout, paint and
/// rects are untouched. Other element types are left as is (`false`).
fn install_scope<T: Any>(el: &mut T, site: &'static Location<'static>) -> bool {
    let Some(div) = (el as &mut dyn Any).downcast_mut::<Div>() else {
        return false;
    };
    let d = std::mem::replace(div, gpui_kit::div());
    *div = d
        .with_dynamic_prepaint_order(move |_, _| {
            let id = NEXT_SCOPE.with(|n| {
                let id = n.get();
                n.set(id.wrapping_add(1));
                id
            });
            SCOPES.with(|s| s.borrow_mut().push(id));
            (0..order_len(site)).collect()
        })
        .on_children_prepainted(move |children, _, _| {
            SCOPES.with(|s| {
                s.borrow_mut().pop();
            });
            CHILD_MAX.with(|m| {
                let mut m = m.borrow_mut();
                let e = m.entry(site).or_insert(0);
                *e = (*e).max(children.len());
            });
        });
    true
}

fn record(flx: &str, bounds: Bounds<Pixels>, clip: Bounds<Pixels>, text: Option<&str>, src: &str, style: &Option<Value>, hooked: bool) {
    let mut ancestors = SCOPES.with(|s| s.borrow().clone());
    // A hooked element's canvas is its direct child, so the innermost open
    // scope is its own.
    let scope = if hooked { ancestors.pop() } else { None };
    let entry = Entry {
        flx: flx.to_owned(),
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        w: f32::from(bounds.size.width),
        h: f32::from(bounds.size.height),
        clip,
        text: text.map(str::to_owned),
        src: Some(src.to_owned()),
        style: style.clone(),
        scope,
        ancestors,
    };
    #[cfg(test)]
    if TEST_CAPTURE_ACTIVE.with(Cell::get) {
        TEST_BUILDING.with(|b| b.borrow_mut().push(entry));
        return;
    }
    if let Ok(mut reg) = REGISTRY.lock() {
        reg.building.push(entry);
    }
}

/// Records the current user-area microphone/speaker control state for release-safe
/// probe inspection (AccessKit's `debug_a11y_tree_json` is debug-only).
pub fn record_audio_controls(mic_label: &str, mic_muted: bool, speaker_label: &str, speaker_deafened: bool) {
    if !enabled() {
        return;
    }
    if let Ok(mut reg) = REGISTRY.lock() {
        reg.building_audio = Some(AudioControls {
            mic_label: mic_label.to_owned(),
            mic_muted,
            speaker_label: speaker_label.to_owned(),
            speaker_deafened,
        });
    }
}

/// Latest recorded audio control state.
pub fn audio_snapshot() -> Option<AudioControls> {
    REGISTRY
        .lock()
        .ok()
        .and_then(|r| r.building_audio.clone().or_else(|| r.last_audio.clone()))
}

/// Entries of the latest completed frame.
pub fn snapshot() -> Vec<Entry> {
    REGISTRY
        .lock()
        .map(|r| if !r.building.is_empty() { r.building.clone() } else { r.last.clone() })
        .unwrap_or_default()
}

/// First child of the root element: its prepaint (which runs before every
/// later sibling's) starts a new frame, independent of which views re-render.
pub fn frame_marker() -> impl IntoElement {
    canvas(
        |_, _, _| {
            begin_frame();
            SCROLL_TRACE.with_borrow_mut(|trace| {
                if let Some(trace) = trace {
                    trace.anchors.clear();
                }
            });
        },
        |_, (), _, _| SCROLL_TRACE.with_borrow_mut(|trace| {
            if let Some(trace) = trace {
                trace.record_frame();
            }
        }),
    )
    .absolute()
    .size_0()
}

thread_local! {
    static SCROLL_TRACE: RefCell<Option<ScrollTrace>> = const { RefCell::new(None) };
    static SCROLL_TARGETS: RefCell<HashMap<&'static str, (f32, f32)>> = RefCell::new(HashMap::new());
    static SCROLL_HANDLES: RefCell<HashMap<u64, ScrollHandle>> = RefCell::new(HashMap::new());
}

fn inspect_enabled() -> bool {
    enabled() && SCROLL_TRACE.with_borrow(Option::is_none)
}

#[derive(Default)]
struct ScrollTrace {
    target: String,
    started: Option<Instant>,
    inputs: Vec<f64>,
    frames: Vec<ScrollFrame>,
    anchors: HashMap<usize, f32>,
    last_anchors: HashMap<usize, f32>,
    offset: f32,
    disconnected: bool,
}

#[derive(serde::Serialize)]
struct ScrollFrame {
    ms: f64,
    offset: f32,
}

impl ScrollTrace {
    fn record_frame(&mut self) {
        // A virtual list has no global pixel offset. Stitch consecutive frames
        // using one shared row and reject traces that jump beyond the overlap.
        if self.anchors.is_empty() {
            return;
        }
        if !self.last_anchors.is_empty() {
            if let Some((_, before, after)) = self.anchors.iter().filter_map(|(id, after)| {
                self.last_anchors.get(id).map(|before| (id, before, after))
            }).min_by_key(|(id, _, _)| *id) {
                self.offset += before - after;
            } else {
                self.disconnected = true;
            }
        }
        std::mem::swap(&mut self.anchors, &mut self.last_anchors);
        if self.started.is_some() && let Some(frame) = self.frames.last_mut() {
            frame.offset = self.offset;
        }
    }
}

fn sample_scroll_frames(window: &Window) {
    window.on_next_frame(|window, _| {
        let active = SCROLL_TRACE.with_borrow_mut(|trace| {
            let Some(trace) = trace.as_mut() else { return false };
            let Some(started) = trace.started else { return false };
            trace.frames.push(ScrollFrame {
                ms: started.elapsed().as_secs_f64() * 1000.0,
                offset: trace.offset,
            });
            true
        });
        if active {
            sample_scroll_frames(window);
        }
    });
}

static RENDERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Counts one `ClientView::render` (idle redraw measurement: the probe state reports the total).
pub fn count_render() {
    RENDERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn render_count() -> u64 {
    RENDERS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn scroll_anchor(target: &'static str, row: usize) -> Option<impl IntoElement> {
    enabled().then(|| {
        canvas(
            move |bounds, _, _| SCROLL_TRACE.with_borrow_mut(|trace| {
                if let Some(trace) = trace.as_mut().filter(|trace| trace.target == target) {
                    trace.anchors.insert(row, bounds.origin.y.as_f32());
                }
            }),
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .size_0()
    })
}

/// A scroll viewport without a geometry tag in the screenshot contract.
pub fn scroll_viewport(target: &'static str) -> Option<impl IntoElement> {
    enabled().then(|| {
        canvas(
            move |bounds, _, _| {
                let center = bounds.center();
                SCROLL_TARGETS.with_borrow_mut(|targets| {
                    targets.insert(target, (center.x.as_f32(), center.y.as_f32()));
                });
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    })
}

/// Registers the scroll handle for the enclosing tagged prepaint scope.
pub fn scroll_handle(handle: &ScrollHandle) -> Option<impl IntoElement> {
    enabled().then(|| {
        let handle = handle.clone();
        canvas(
            move |_, _, _| {
                if let Some(scope) = SCOPES.with_borrow(|scopes| scopes.last().copied()) {
                    SCROLL_HANDLES.with_borrow_mut(|handles| handles.insert(scope, handle));
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_0()
    })
}

/// Repo-relative forward-slash path of a `Location::caller()` file plus line.
fn format_src(file: &str, line: u32) -> String {
    let f = file.replace('\\', "/");
    let f = match f.find("fluxer_client/") {
        Some(i) => f[i..].to_owned(),
        None => f,
    };
    format!("{f}:{line}")
}

/// Serializes only the set fields of a declared style. Hover/active/focus
/// styles are `pub(crate)` in gpui and cannot be read, so they are skipped.
fn style_json(style: &impl serde::Serialize) -> Option<Value> {
    let v = serde_json::to_value(style).ok()?;
    prune(v)
}

/// Drops nulls and empty objects/arrays recursively.
fn prune(v: Value) -> Option<Value> {
    match v {
        Value::Null => None,
        Value::Object(m) => {
            let m: serde_json::Map<String, Value> =
                m.into_iter().filter_map(|(k, v)| prune(v).map(|v| (k, v))).collect();
            if m.is_empty() { None } else { Some(Value::Object(m)) }
        }
        Value::Array(a) if a.is_empty() => None,
        other => Some(other),
    }
}

/// Declared border widths `[top, right, bottom, left]` in px (rem = 16px).
/// An absolutely positioned child is laid out against the padding box, so the
/// recording canvas is pushed out by these amounts to measure the border box
/// like the official DOM rects. Borders set after `.flx(..)` in the builder
/// chain are not seen (same limit as the serialized style).
fn border_px(style: &StyleRefinement) -> [f32; 4] {
    let len = |l: &Option<AbsoluteLength>| match l {
        Some(AbsoluteLength::Pixels(p)) => f32::from(*p),
        Some(AbsoluteLength::Rems(r)) => r.0 * 16.0,
        None => 0.0,
    };
    let b = &style.border_widths;
    [len(&b.top), len(&b.right), len(&b.bottom), len(&b.left)]
}

/// Tags an element with an official `data-flx` id. Every method does nothing
/// unless the probe is enabled, so Location capture (free, compile-time
/// constant), serialization and allocation only happen with the probe on.
pub trait FlxExt: ParentElement + Styled + Sized + 'static {
    /// Records the color of a border supplied by a custom paint layer.
    #[track_caller]
    fn flx_painted_border(mut self, id: &'static str, color: gpui_kit::Hsla) -> Self {
        let native_color = self.style().border_color;
        self = self.border_color(color).flx(id);
        self.style().border_color = native_color;
        self
    }

    #[track_caller]
    fn flx(mut self, id: &'static str) -> Self {
        if !inspect_enabled() {
            return self;
        }
        let loc = std::panic::Location::caller();
        let src = format_src(loc.file(), loc.line());
        let [bt, br, bb, bl] = border_px(self.style());
        let style = style_json(self.style());
        let hooked = install_scope(&mut self, loc);
        self.child(
            canvas(move |bounds, window, _| record(id, bounds, window.content_mask().bounds, None, &src, &style, hooked), |_, (), _, _| {})
                .absolute()
                .top(px(-bt))
                .right(px(-br))
                .bottom(px(-bb))
                .left(px(-bl)),
        )
    }

    #[track_caller]
    fn flx_text(mut self, id: &'static str, text: impl Into<String>) -> Self {
        if !inspect_enabled() {
            return self;
        }
        let loc = std::panic::Location::caller();
        let src = format_src(loc.file(), loc.line());
        let [bt, br, bb, bl] = border_px(self.style());
        let style = style_json(self.style());
        let text: String = text.into();
        let hooked = install_scope(&mut self, loc);
        self.child(
            canvas(move |bounds, window, _| record(id, bounds, window.content_mask().bounds, Some(&text), &src, &style, hooked), |_, (), _, _| {})
                .absolute()
                .top(px(-bt))
                .right(px(-br))
                .bottom(px(-bb))
                .left(px(-bl)),
        )
    }
}

impl<T: ParentElement + Styled + Sized + 'static> FlxExt for T {}

fn entry_json(e: Entry, parent: Option<(String, usize)>) -> Value {
    let (parent_flx, parent_idx) = parent.map_or((None, None), |(f, i)| (Some(f), Some(i)));
    json!({
        "flx": e.flx, "rect": [e.x, e.y, e.w, e.h], "text": e.text, "src": e.src, "style": e.style,
        "parent_flx": parent_flx, "parent_idx": parent_idx,
    })
}

/// Nearest tagged ancestor `(flx, occurrence among that flx)` of every entry,
/// like the official `parentElement.closest('[data-flx]')`. `None` when there
/// is none or it is ambiguous: an element tagged without a scope (not a `Div`,
/// e.g. after `.id(..)`) inside a scope on the chain may itself be the nearest
/// ancestor, so such chains are not resolved.
fn resolve_parents(entries: &[Entry]) -> Vec<Option<(String, usize)>> {
    let mut occurrence = Vec::with_capacity(entries.len());
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut by_scope: HashMap<u64, usize> = HashMap::new();
    let mut unscoped_in: HashMap<u64, usize> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        let n = seen.entry(e.flx.as_str()).or_insert(0);
        occurrence.push(*n);
        *n += 1;
        match e.scope {
            // The last tag recorded for a scope stands for it.
            Some(s) => {
                by_scope.insert(s, i);
            }
            None => {
                if let Some(&top) = e.ancestors.last() {
                    *unscoped_in.entry(top).or_insert(0) += 1;
                }
            }
        }
    }
    entries
        .iter()
        .map(|e| {
            for (depth, s) in e.ancestors.iter().enumerate().rev() {
                let own = usize::from(e.scope.is_none() && depth + 1 == e.ancestors.len());
                if unscoped_in.get(s).copied().unwrap_or(0) > own {
                    return None;
                }
                if let Some(&p) = by_scope.get(s) {
                    return Some((entries[p].flx.clone(), occurrence[p]));
                }
            }
            None
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Flx { flx: String, index: usize },
    Point { x: f32, y: f32 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProbeRequest {
    Inspect,
    Resize { w: f32, h: f32 },
    Click(Target),
    RightClick(Target),
    DoubleClick(Target),
    Drag { from: Target, to: (f32, f32), steps: usize },
    Scroll { flx: String, dy: f32, pixels: bool, count: u32, interval_ms: u64 },
    ScrollIntoView(Target),
    Hover(Target),
    /// OS file drop at a point: the gpui `FileDrop` events the Windows OLE drop target forwards.
    Drop { paths: Vec<std::path::PathBuf>, at: Target },
    Key(String),
    /// App-level command run on the view by `ClientView::probe_app` (routed in `single_instance`).
    App { cmd: String, args: Value },
}

fn parse_target(val: &Value) -> Option<Target> {
    if let Some(flx) = val.get("flx").and_then(Value::as_str) {
        let index = val.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok()).unwrap_or(0);
        return Some(Target::Flx { flx: flx.to_owned(), index });
    }
    let x = val.get("x").and_then(Value::as_f64)? as f32;
    let y = val.get("y").and_then(Value::as_f64)? as f32;
    (x.is_finite() && y.is_finite()).then_some(Target::Point { x, y })
}

/// Parses a `probe_*` IPC action. `None` means unknown or malformed.
pub fn parse_request(action: &str, val: &Value) -> Option<ProbeRequest> {
    match action {
        "probe_inspect" => Some(ProbeRequest::Inspect),
        "probe_resize" => {
            let w = val.get("w").and_then(Value::as_f64)? as f32;
            let h = val.get("h").and_then(Value::as_f64)? as f32;
            ((200.0..=8192.0).contains(&w) && (200.0..=8192.0).contains(&h)).then_some(ProbeRequest::Resize { w, h })
        }
        "probe_click" => parse_target(val).map(ProbeRequest::Click),
        "probe_scroll_into_view" => match parse_target(val)? {
            target @ Target::Flx { .. } => Some(ProbeRequest::ScrollIntoView(target)),
            Target::Point { .. } => None,
        },
        "probe_right_click" => parse_target(val).map(ProbeRequest::RightClick),
        "probe_dblclick" => parse_target(val).map(ProbeRequest::DoubleClick),
        "probe_drag" => {
            let from = val.get("from").and_then(parse_target).or_else(|| parse_target(val))?;
            let to_x = val.get("to_x").and_then(Value::as_f64)? as f32;
            let to_y = val.get("to_y").and_then(Value::as_f64)? as f32;
            let steps = val
                .get("steps")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(8)
                .clamp(1, 30);
            (to_x.is_finite() && to_y.is_finite()).then_some(ProbeRequest::Drag {
                from,
                to: (to_x, to_y),
                steps,
            })
        }
        "probe_hover" => parse_target(val).map(ProbeRequest::Hover),
        "probe_drop" => {
            let paths: Vec<std::path::PathBuf> = val
                .get("paths")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(std::path::PathBuf::from)
                .collect();
            (!paths.is_empty() && paths.len() <= 16).then_some(())?;
            parse_target(val).map(|at| ProbeRequest::Drop { paths, at })
        }
        "probe_scroll" => {
            let flx = val.get("flx")?.as_str()?.to_owned();
            let dy = val.get("dy")?.as_f64()? as f32;
            let pixels = match val.get("unit").and_then(Value::as_str).unwrap_or("lines") {
                "lines" => false,
                "pixels" => true,
                _ => return None,
            };
            let count = val.get("count").map(Value::as_u64).unwrap_or(Some(1))?;
            let interval_ms = val.get("interval_ms").map(Value::as_u64).unwrap_or(Some(60))?;
            (dy.is_finite()
                && dy != 0.0
                && (1..=30).contains(&count)
                && interval_ms <= 1200
                && (count - 1) * interval_ms <= 1200)
                .then_some(ProbeRequest::Scroll { flx, dy, pixels, count: count as u32, interval_ms })
        }
        "probe_key" => {
            let k = val.get("keystroke").and_then(Value::as_str)?;
            (!k.is_empty() && k.len() <= 64).then(|| ProbeRequest::Key(k.to_owned()))
        }
        "probe_app" => {
            let cmd = val.get("cmd").and_then(Value::as_str)?;
            (!cmd.is_empty() && cmd.len() <= 32)
                .then(|| ProbeRequest::App { cmd: cmd.to_owned(), args: val.get("args").cloned().unwrap_or(Value::Null) })
        }
        _ => None,
    }
}

fn target_entry(target: &Target) -> Option<Entry> {
    let Target::Flx { flx, index } = target else { return None };
    snapshot().into_iter().filter(|e| &e.flx == flx).nth(*index)
}

fn entry_center(entry: &Entry) -> Point<Pixels> {
    point(px(entry.x + entry.w / 2.), px(entry.y + entry.h / 2.))
}

fn resolve(target: &Target) -> Option<(f32, f32)> {
    match target {
        Target::Point { x, y } => Some((*x, *y)),
        Target::Flx { .. } => target_entry(target).map(|e| (e.x + e.w / 2.0, e.y + e.h / 2.0)),
    }
}

fn viewport_json(window: &Window) -> Value {
    let vp = window.viewport_size();
    json!([f32::from(vp.width), f32::from(vp.height)])
}

fn error_reply(msg: &str) -> String {
    json!({ "ok": false, "error": msg }).to_string()
}

fn reveal(
    target: Target,
    window: &mut Window,
    cx: &mut App,
    reply: Sender<String>,
    action: impl FnOnce(&mut Window, &mut App, Sender<String>, f32, f32) + 'static,
) {
    let Some(entry) = target_entry(&target) else {
        let _ = reply.send(error_reply("element not found"));
        return;
    };
    let center = entry_center(&entry);
    if entry.clip.contains(&center) {
        action(window, cx, reply, center.x.as_f32(), center.y.as_f32());
        return;
    }
    let handle = SCROLL_HANDLES.with_borrow(|handles| {
        entry.ancestors.iter().rev().find_map(|scope| handles.get(scope).cloned())
    });
    let clip_center = entry.clip.center();
    let delta = clip_center - center;
    if let Some(handle) = handle {
        handle.set_offset(handle.offset() + delta);
    } else if entry.clip.size.width > px(0.) && entry.clip.size.height > px(0.) {
        dispatch_move(window, cx, clip_center.x.as_f32(), clip_center.y.as_f32());
        window.dispatch_event(PlatformInput::Scroll(ScrollEvent {
            position: clip_center,
            delta: ScrollDelta::Pixels(delta),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        }), cx);
    }
    window.refresh();
    window.on_next_frame(move |window, _| {
        window.on_next_frame(move |window, cx| {
            if let Some(entry) = target_entry(&target).filter(|e| e.clip.contains(&entry_center(e))) {
                let center = entry_center(&entry);
                action(window, cx, reply, center.x.as_f32(), center.y.as_f32());
            } else {
                let _ = reply.send(error_reply("element is outside its visible scroll area"));
            }
        });
    });
}

/// Runs a probe request on the UI thread. The reply is sent to `reply` (after
/// the next frame for input/resize requests, immediately for inspect).
pub fn execute(req: ProbeRequest, window: &mut Window, cx: &mut App, reply: Sender<String>) {
    match req {
        ProbeRequest::Scroll { flx, dy, pixels, count, interval_ms } => {
            let viewport = SCROLL_TARGETS.with_borrow(|targets| targets.get(flx.as_str()).copied());
            let Some((x, y)) = viewport.or_else(|| resolve(&Target::Flx { flx: flx.clone(), index: 0 })) else {
                let _ = reply.send(error_reply("scroll viewport not found"));
                return;
            };
            let installed = SCROLL_TRACE.with_borrow_mut(|trace| {
                if trace.is_some() {
                    return false;
                }
                *trace = Some(ScrollTrace { target: flx, ..Default::default() });
                true
            });
            if !installed {
                let _ = reply.send(error_reply("scroll probe already running"));
                return;
            }
            dispatch_move(window, cx, x, y);
            window.refresh();
            window.spawn(cx, async move |cx| {
                let executor = cx.background_executor().clone();
                executor.timer(Duration::from_millis(80)).await;
                let started = Instant::now();
                let ready = SCROLL_TRACE.with_borrow_mut(|trace| {
                    let Some(trace) = trace.as_mut().filter(|trace| !trace.last_anchors.is_empty()) else {
                        return false;
                    };
                    trace.started = Some(started);
                    trace.frames.push(ScrollFrame { ms: 0.0, offset: trace.offset });
                    true
                });
                if !ready {
                    SCROLL_TRACE.take();
                    let _ = cx.update(|window, _| window.refresh());
                    let _ = reply.send(error_reply("scroll viewport has no measurement anchors"));
                    return;
                }
                let delta = if pixels {
                    ScrollDelta::Pixels(point(px(0.0), px(-dy)))
                } else {
                    ScrollDelta::Lines(point(0.0, -dy))
                };
                for index in 0..count {
                    if index > 0 {
                        let deadline = started + Duration::from_millis(u64::from(index) * interval_ms);
                        executor.timer(deadline.saturating_duration_since(Instant::now())).await;
                    }
                    if cx.update(|window, cx| {
                        SCROLL_TRACE.with_borrow_mut(|trace| {
                            if let Some(trace) = trace {
                                trace.inputs.push(started.elapsed().as_secs_f64() * 1000.0);
                            }
                        });
                        window.dispatch_event(PlatformInput::Scroll(ScrollEvent {
                            position: point(px(x), px(y)),
                            delta,
                            // Real wheel events are Pointer-sourced; smooth_wheel ignores other sources.
                            source: ScrollSource::Pointer,
                            touch_phase: TouchPhase::Moved,
                            ..Default::default()
                        }), cx);
                        if index == 0 {
                            sample_scroll_frames(window);
                        }
                    }).is_err() {
                        break;
                    }
                }
                executor.timer(Duration::from_millis(650)).await;
                let response = match SCROLL_TRACE.take() {
                    Some(trace) if !trace.disconnected => json!({
                        "ok": true, "at": [x, y], "input_ms": trace.inputs, "frames": trace.frames,
                    }).to_string(),
                    _ => error_reply("consecutive scroll frames have no shared row"),
                };
                // Restore geometry before acknowledging so the next probe sees the real tree.
                let _ = cx.update(|window, _| {
                    window.refresh();
                    window.on_next_frame(move |window, _| {
                        window.on_next_frame(move |_, _| {
                            let _ = reply.send(response);
                        });
                    });
                });
            }).detach();
        }
        ProbeRequest::Inspect => {
            let entries = snapshot();
            let parents = resolve_parents(&entries);
            let elements: Vec<Value> = entries.into_iter().zip(parents).map(|(e, p)| entry_json(e, p)).collect();
            let a11y = window
                .debug_a11y_tree_json()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or(Value::Null);
            let audio = audio_snapshot().map_or(Value::Null, |a| {
                json!({
                    "mic_label": a.mic_label,
                    "mic_muted": a.mic_muted,
                    "speaker_label": a.speaker_label,
                    "speaker_deafened": a.speaker_deafened,
                })
            });
            let out = json!({
                "ok": true,
                "viewport": viewport_json(window),
                "scale": window.scale_factor(),
                "elements": elements,
                "a11y": a11y,
                "audio": audio,
            });
            let _ = reply.send(out.to_string());
        }
        ProbeRequest::Resize { w, h } => {
            window.resize(size(px(w), px(h)));
            window.on_next_frame(move |window, _| {
                let out = json!({ "ok": true, "viewport": viewport_json(window) });
                let _ = reply.send(out.to_string());
            });
        }
        ProbeRequest::Hover(target) => {
            let Some((x, y)) = resolve(&target) else {
                let _ = reply.send(error_reply("element not found"));
                return;
            };
            dispatch_move(window, cx, x, y);
            ack_next_frame(window, reply, x, y);
        }
        ProbeRequest::Drop { paths, at } => {
            let Some((x, y)) = resolve(&at) else {
                let _ = reply.send(error_reply("element not found"));
                return;
            };
            let position = point(px(x), px(y));
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Entered { position, paths: ExternalPaths(paths.into_iter().collect()) }),
                cx,
            );
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Pending { position }), cx);
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Submit { position }), cx);
            ack_next_frame(window, reply, x, y);
        }
        ProbeRequest::Click(Target::Point { x, y }) => click_at(window, cx, reply, x, y),
        ProbeRequest::ScrollIntoView(target) => reveal(target, window, cx, reply, |_, _, reply, x, y| {
            let _ = reply.send(json!({"ok": true, "at": [x, y]}).to_string());
        }),
        ProbeRequest::Click(target) => reveal(target, window, cx, reply, click_at),
        ProbeRequest::RightClick(target) => {
            let Some((x, y)) = resolve(&target) else {
                let _ = reply.send(error_reply("element not found"));
                return;
            };
            dispatch_move(window, cx, x, y);
            let position = point(px(x), px(y));
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Right,
                    position,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Right,
                    position,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                }),
                cx,
            );
            ack_next_frame(window, reply, x, y);
        }
        ProbeRequest::DoubleClick(target) => {
            let Some((x, y)) = resolve(&target) else {
                let _ = reply.send(error_reply("element not found"));
                return;
            };
            dispatch_move(window, cx, x, y);
            let position = point(px(x), px(y));
            for click_count in [1, 2] {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Modifiers::none(),
                        click_count,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Modifiers::none(),
                        click_count,
                    }),
                    cx,
                );
            }
            ack_next_frame(window, reply, x, y);
        }
        ProbeRequest::Drag {
            from,
            to: (to_x, to_y),
            steps,
        } => {
            let Some((x1, y1)) = resolve(&from) else {
                let _ = reply.send(error_reply("element not found"));
                return;
            };
            dispatch_move(window, cx, x1, y1);
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(px(x1), px(y1)),
                    modifiers: Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.on_next_frame(move |window, cx| {
                for step in 1..=steps {
                    let t = step as f32 / steps as f32;
                    let x = x1 + (to_x - x1) * t;
                    let y = y1 + (to_y - y1) * t;
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: point(px(x), px(y)),
                            pressed_button: Some(MouseButton::Left),
                            modifiers: Modifiers::none(),
                        }),
                        cx,
                    );
                }
                window.on_next_frame(move |window, cx| {
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position: point(px(to_x), px(to_y)),
                            modifiers: Modifiers::none(),
                            click_count: 1,
                        }),
                        cx,
                    );
                    window.on_next_frame(move |_, _| {
                        let _ = reply.send(json!({ "ok": true, "from": [x1, y1], "to": [to_x, to_y] }).to_string());
                    });
                });
            });
        }
        ProbeRequest::App { .. } => {
            let _ = reply.send(error_reply("probe_app needs the app root"));
        }
        ProbeRequest::Key(spec) => {
            let Ok(keystroke) = Keystroke::parse_with_os(&spec, OperatingSystem::Windows) else {
                let _ = reply.send(error_reply("invalid keystroke"));
                return;
            };
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            window.on_next_frame(move |_, _| {
                let _ = reply.send(json!({ "ok": true }).to_string());
            });
        }
    }
}

fn dispatch_move(window: &mut Window, cx: &mut App, x: f32, y: f32) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: None,
            modifiers: Modifiers::none(),
        }),
        cx,
    );
}

fn click_at(window: &mut Window, cx: &mut App, reply: Sender<String>, x: f32, y: f32) {
    dispatch_move(window, cx, x, y);
    let position = point(px(x), px(y));
    window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }), cx);
    window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
    }), cx);
    ack_next_frame(window, reply, x, y);
}

fn ack_next_frame(window: &mut Window, reply: Sender<String>, x: f32, y: f32) {
    window.on_next_frame(move |_, _| {
        let _ = reply.send(json!({ "ok": true, "at": [x, y] }).to_string());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(flx: &str) -> Entry {
        Entry {
            flx: flx.to_owned(),
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
            clip: Bounds::default(),
            text: None,
            src: None,
            style: None,
            scope: None,
            ancestors: Vec::new(),
        }
    }

    fn scoped(flx: &str, scope: Option<u64>, ancestors: &[u64]) -> Entry {
        Entry { scope, ancestors: ancestors.to_vec(), ..entry(flx) }
    }

    #[test]
    fn parents_resolve_nearest_tagged_scope() {
        // wrap(1) > list(2) > [row(3) > label, row(4) > label]
        let es = vec![
            scoped("wrap", Some(1), &[]),
            scoped("list", Some(2), &[1]),
            scoped("row", Some(3), &[1, 2]),
            scoped("label", Some(5), &[1, 2, 3]),
            scoped("row", Some(4), &[1, 2]),
            scoped("label", Some(6), &[1, 2, 4]),
        ];
        let p = resolve_parents(&es);
        assert_eq!(p[0], None);
        assert_eq!(p[1], Some(("wrap".to_owned(), 0)));
        assert_eq!(p[2], Some(("list".to_owned(), 0)));
        assert_eq!(p[3], Some(("row".to_owned(), 0)));
        assert_eq!(p[4], Some(("list".to_owned(), 0)));
        assert_eq!(p[5], Some(("row".to_owned(), 1)));
    }

    #[test]
    fn unscoped_tag_on_chain_is_ambiguous() {
        // `btn` has no scope (tagged after `.id(..)`): its descendants cannot
        // tell it apart from `list`, so they stay unresolved; `btn` itself
        // still resolves to `list`.
        let es = vec![
            scoped("list", Some(2), &[]),
            scoped("btn", None, &[2]),
            scoped("label", Some(7), &[2]),
        ];
        let p = resolve_parents(&es);
        assert_eq!(p[1], Some(("list".to_owned(), 0)));
        assert_eq!(p[2], None);
    }

    #[test]
    fn frame_swap_replaces_previous_entries() {
        let mut reg = Registry::default();
        reg.building.push(entry("a"));
        reg.begin_frame();
        assert_eq!(reg.last, vec![entry("a")]);
        assert!(reg.building.is_empty());
        reg.building.push(entry("b"));
        reg.building.push(entry("b"));
        reg.begin_frame();
        assert_eq!(reg.last.len(), 2);
        assert!(reg.last.iter().all(|e| e.flx == "b"));
    }

    #[test]
    fn style_serializes_only_set_fields() {
        let mut d = gpui_kit::div().p(px(4.0)).gap(px(2.0)).bg(gpui_kit::rgb(0x112233));
        let v = style_json(d.style()).unwrap_or(Value::Null);
        let keys: Vec<&String> = v.as_object().map(|m| m.keys().collect()).unwrap_or_default();
        eprintln!("style = {v}");
        assert!(keys.iter().all(|k| ["padding", "gap", "background"].contains(&k.as_str())), "{keys:?}");
        assert!(keys.contains(&&"padding".to_owned()) && keys.contains(&&"gap".to_owned()));
        assert!(style_json(gpui_kit::div().style()).is_none());
    }

    #[test]
    fn entry_json_shape_with_src_and_style() {
        let e = Entry {
            src: Some(format_src("C:\\x\\fluxer_client\\app\\src\\ui\\x.rs", 123)),
            style: Some(json!({ "gap": { "width": { "Definite": 2.0 } } })),
            ..entry("a.b")
        };
        let v = entry_json(e, None);
        eprintln!("entry = {v}");
        assert_eq!(v["flx"], "a.b");
        assert_eq!(v["rect"], json!([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(v["src"], "fluxer_client/app/src/ui/x.rs:123");
        assert!(v["style"]["gap"].is_object());
        assert!(v["text"].is_null());
        assert!(v["parent_flx"].is_null() && v["parent_idx"].is_null());
        let v = entry_json(entry("a.c"), Some(("a.b".to_owned(), 2)));
        assert_eq!(v["parent_flx"], "a.b");
        assert_eq!(v["parent_idx"], 2);
    }

    #[test]
    fn disabled_is_noop() {
        // The test environment never sets FLUXER_PARITY_PROBE.
        if enabled() {
            return;
        }
        let div = gpui_kit::div().flx("x.y").flx_text("x.z", "t");
        drop(div);
        assert!(snapshot().is_empty());
    }

    #[test]
    fn parses_requests() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap_or(Value::Null);
        assert_eq!(parse_request("probe_inspect", &v("{}")), Some(ProbeRequest::Inspect));
        assert_eq!(
            parse_request("probe_resize", &v(r#"{"w":1280,"h":800}"#)),
            Some(ProbeRequest::Resize { w: 1280.0, h: 800.0 })
        );
        assert_eq!(parse_request("probe_resize", &v(r#"{"w":10,"h":800}"#)), None);
        assert_eq!(
            parse_request("probe_click", &v(r#"{"flx":"a.b","index":2}"#)),
            Some(ProbeRequest::Click(Target::Flx { flx: "a.b".into(), index: 2 }))
        );
        assert_eq!(
            parse_request("probe_right_click", &v(r#"{"flx":"a.b","index":1}"#)),
            Some(ProbeRequest::RightClick(Target::Flx { flx: "a.b".into(), index: 1 }))
        );
        assert_eq!(
            parse_request("probe_right_click", &v(r#"{"x":10,"y":20}"#)),
            Some(ProbeRequest::RightClick(Target::Point { x: 10.0, y: 20.0 }))
        );
        assert_eq!(
            parse_request("probe_dblclick", &v(r#"{"flx":"a.b"}"#)),
            Some(ProbeRequest::DoubleClick(Target::Flx { flx: "a.b".into(), index: 0 }))
        );
        assert_eq!(
            parse_request("probe_drag", &v(r#"{"flx":"h.b","to_x":250,"to_y":400,"steps":12}"#)),
            Some(ProbeRequest::Drag {
                from: Target::Flx { flx: "h.b".into(), index: 0 },
                to: (250.0, 400.0),
                steps: 12,
            })
        );
        assert_eq!(parse_request("probe_drag", &v(r#"{"flx":"h.b"}"#)), None);
        assert_eq!(
            parse_request("probe_hover", &v(r#"{"x":5,"y":6}"#)),
            Some(ProbeRequest::Hover(Target::Point { x: 5.0, y: 6.0 }))
        );
        assert_eq!(parse_request("probe_click", &v("{}")), None);
        assert_eq!(
            parse_request("probe_scroll_into_view", &v(r#"{"flx":"a.b","index":2}"#)),
            Some(ProbeRequest::ScrollIntoView(Target::Flx { flx: "a.b".into(), index: 2 })),
        );
        assert_eq!(
            parse_request("probe_key", &v(r#"{"keystroke":"escape"}"#)),
            Some(ProbeRequest::Key("escape".into()))
        );
        assert_eq!(parse_request("probe_nope", &v("{}")), None);
    }
}
