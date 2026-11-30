//! Windows taskbar overlay icon (`WindowsBadge.ts`): the official unread
//! badge icons (`badge-N.ico` / `badge-dark-N.ico`, PNG frames) set through
//! `ITaskbarList3::SetOverlayIcon`. All `unsafe` Win32 calls live here.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, HICON, LR_DEFAULTCOLOR,
};
use windows::core::HSTRING;

macro_rules! badge_icons {
    ($dir:literal, $($n:literal),+) => {
        [$(include_bytes!(concat!("../../../fluxer_desktop/build_resources/icons-stable/badges/", $dir, $n, ".ico")) as &[u8]),+]
    };
}

const BADGES: [&[u8]; 11] = badge_icons!("badge-", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11");
const DARK_BADGES: [&[u8]; 11] = badge_icons!("badge-dark-", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11");

/// Overlay icons are drawn 16 px wide at 100% scale.
const OVERLAY_BASE_SIZE: u32 = 16;
const ICON_HEADER_BYTES: usize = 6;
const ICON_ENTRY_BYTES: usize = 16;
const PNG_SIGNATURE: [u8; 4] = [0x89, 0x50, 0x4e, 0x47];
/// `CreateIconFromResourceEx` version for icon resources.
const ICON_RESOURCE_VERSION: u32 = 0x0003_0000;

static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// The overlay currently set: (icon index, dark), to skip repeated identical calls.
static APPLIED: Mutex<Option<(Option<usize>, bool, String)>> = Mutex::new(None);

/// Remembers the main window the overlay belongs to.
pub fn remember_window(hwnd: HWND) {
    MAIN_WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
}

/// PNG frames of an `.ico` file by edge size.
fn png_frames(ico: &[u8]) -> BTreeMap<u32, &[u8]> {
    let mut frames = BTreeMap::new();
    let le16 = |at: usize| ico.get(at..at + 2).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])));
    let le32 = |at: usize| ico.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if le16(2) != Some(1) {
        return frames;
    }
    for index in 0..le16(4).unwrap_or(0) {
        let entry = ICON_HEADER_BYTES + index * ICON_ENTRY_BYTES;
        let (Some(length), Some(offset)) = (le32(entry + 8), le32(entry + 12)) else { break };
        let size = match ico.get(entry) {
            Some(0) => 256,
            Some(&s) => u32::from(s),
            None => break,
        };
        if let Some(frame) = ico.get(offset..offset + length).filter(|f| f.starts_with(&PNG_SIGNATURE)) {
            frames.insert(size, frame);
        }
    }
    frames
}

/// The smallest frame at least `OVERLAY_BASE_SIZE` scaled by the window DPI, else the largest.
fn pick_frame<'a>(frames: &BTreeMap<u32, &'a [u8]>, dpi: u32) -> Option<(u32, &'a [u8])> {
    let target = (OVERLAY_BASE_SIZE * dpi.max(96)).div_ceil(96);
    frames
        .iter()
        .find(|(size, _)| **size >= target)
        .or_else(|| frames.iter().next_back())
        .map(|(size, frame)| (*size, *frame))
}

fn make_icon(index: usize, dark: bool, dpi: u32) -> Option<HICON> {
    let ico = if dark { DARK_BADGES[index] } else { BADGES[index] };
    let frames = png_frames(ico);
    let (size, png) = pick_frame(&frames, dpi)?;
    let edge = i32::try_from(size).ok()?;
    // SAFETY: `png` is a valid PNG icon resource slice that outlives the call.
    unsafe { CreateIconFromResourceEx(png, true, ICON_RESOURCE_VERSION, edge, edge, LR_DEFAULTCOLOR).ok() }
}

/// Sets (or, with `None`, clears) the taskbar overlay icon of the main window.
pub fn set_overlay(index: Option<usize>, dark: bool, description: &str) {
    let raw = MAIN_WINDOW.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let key = (index, dark && index.is_some(), description.to_owned());
    {
        let mut applied = APPLIED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if applied.as_ref() == Some(&key) {
            return;
        }
        *applied = Some(key);
    }
    let forget = || *APPLIED.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let hwnd = HWND(raw as *mut _);
    // SAFETY: `hwnd` is the live main window handle remembered at startup; COM is initialised on this
    // thread (a repeat initialisation is harmless), and the created icon is released after the call.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let taskbar: ITaskbarList3 = match CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
            Ok(taskbar) => taskbar,
            Err(err) => {
                tracing::warn!(%err, "could not create the taskbar list");
                forget();
                return;
            }
        };
        if let Err(err) = taskbar.HrInit() {
            tracing::warn!(%err, "could not initialise the taskbar list");
            forget();
            return;
        }
        let icon = index.and_then(|i| make_icon(i, dark, GetDpiForWindow(hwnd)));
        let description = HSTRING::from(description);
        let result = taskbar.SetOverlayIcon(hwnd, icon.unwrap_or_default(), &description);
        if let Err(err) = result {
            tracing::warn!(%err, "could not set the taskbar overlay icon");
            forget();
        }
        if let Some(icon) = icon {
            let _ = DestroyIcon(icon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_badge_has_png_frames_and_a_frame_is_picked_per_dpi() {
        for ico in BADGES.iter().chain(DARK_BADGES.iter()) {
            let frames = png_frames(ico);
            assert!(frames.len() >= 4, "frames: {}", frames.len());
            assert_eq!(pick_frame(&frames, 96).map(|f| f.0), Some(16));
            assert_eq!(pick_frame(&frames, 144).map(|f| f.0), Some(24));
            assert_eq!(pick_frame(&frames, 1000).map(|f| f.0), frames.keys().next_back().copied());
        }
    }
}
