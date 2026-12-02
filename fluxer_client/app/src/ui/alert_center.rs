//! Vertical centering for gpui-kit alert dialogs (confirm modals).
//!
//! The official confirm modal is centered in the layer below the 32px title bar (measured on the
//! official app: `app.modal.layer` rect 0,32,1280,768, modal center y=416 at 1280x800), while the
//! gpui-kit alert dialog defaults to `margin_top = viewport_height / 10`. The dialog has no
//! "center" mode, so callers pass the estimated dialog height to `alert_margin_top`.

use gpui_kit::{Pixels, Window, px};

/// Title bar height; the official modal layer starts below it.
const TITLEBAR_HEIGHT: f32 = 32.0;
/// Dialog height without description text (padding + title + footer), calibrated on the
/// two-line "Delete Attachment" dialog (151px = base + 2 lines).
const ALERT_BASE_HEIGHT: f32 = 103.0;
const ALERT_LINE_HEIGHT: f32 = 24.0;
/// Description wrap width (448px dialog minus horizontal padding).
const ALERT_TEXT_WIDTH: f32 = 416.0;

/// Rough number of wrapped description lines (ASCII ~7px, wide glyphs ~14px per char at 14px).
fn estimated_lines(description: &str) -> f32 {
    description
        .split('\n')
        .map(|paragraph| {
            let width: f32 = paragraph.chars().map(|c| if c.is_ascii() { 7.0 } else { 14.0 }).sum();
            (width / ALERT_TEXT_WIDTH).ceil().max(1.0)
        })
        .sum()
}

/// `margin_top` that vertically centers an alert dialog with the given description in the area
/// below the title bar. `extra_height` covers content beyond the text lines (input, preview).
pub fn alert_margin_top(window: &Window, description: &str, extra_height: f32) -> Pixels {
    alert_margin_top_min(window, description, extra_height, 0.0)
}

/// Like `alert_margin_top` for a dialog with a minimum height (official small ConfirmModal: 200px).
pub fn alert_margin_top_min(window: &Window, description: &str, extra_height: f32, min_height: f32) -> Pixels {
    let height = (ALERT_BASE_HEIGHT + ALERT_LINE_HEIGHT * estimated_lines(description) + extra_height).max(min_height);
    let viewport = f32::from(window.viewport_size().height);
    let center = TITLEBAR_HEIGHT + (viewport - TITLEBAR_HEIGHT) / 2.0;
    px((center - height / 2.0).max(TITLEBAR_HEIGHT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_estimate_matches_measured_delete_attachment_dialog() {
        let text = "Are you sure you want to delete this attachment? This action cannot be undone.";
        assert_eq!(estimated_lines(text), 2.0);
        assert_eq!(estimated_lines("Unpin this message?"), 1.0);
        assert_eq!(estimated_lines("a\nb"), 2.0);
    }
}
