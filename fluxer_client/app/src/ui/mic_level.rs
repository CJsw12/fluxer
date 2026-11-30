//! Official `AudioLevelMeter` (20 bars, green to red, bar height 22..100 %) used under "Voice input level".

use gpui_kit::{AnyElement, div, prelude::*, px};

use crate::theme::Theme;

const BARS: usize = 20;
const HEIGHT: f32 = 20.;

/// `level` is the dB-normalised input level (0.0..=1.0, `mic_meter.rs`).
pub(crate) fn mic_level_meter(level: f32, theme: &Theme) -> AnyElement {
    let lit = (level.clamp(0., 1.) * BARS as f32).round() as usize;
    let bars = (0..BARS).map(|i| {
        let t = i as f32 / (BARS - 1) as f32;
        let color = if t < 0.6 {
            theme.status_online
        } else if t < 0.85 {
            theme.status_idle
        } else {
            theme.status_dnd
        };
        let height = HEIGHT * (0.22 + 0.78 * t);
        div().flex_1().h(px(height)).rounded(px(2.)).bg(if i < lit { color } else { theme.background_modifier_accent })
    });
    div()
        .debug_selector(|| "settings-vad-level-meter".to_owned())
        .w_full()
        .h(px(HEIGHT))
        .flex()
        .flex_row()
        .items_end()
        .gap(px(2.))
        .children(bars)
        .into_any_element()
}
