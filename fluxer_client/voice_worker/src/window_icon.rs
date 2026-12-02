//! Application icons of capturable windows for the screen-share picker cards.
//!
//! LiveKit's desktop capturer identifies a window by the native window handle. The handle is
//! validated against the source title before any icon is read, so a source whose id is not a
//! window handle simply yields no icon (the picker keeps its placeholder glyph).

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    GetDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{
    DI_NORMAL, DestroyIcon, DrawIconEx, GCLP_HICON, GetClassLongPtrW, GetWindowTextW, GetWindowThreadProcessId, HICON,
    ICON_BIG, ICON_SMALL2, IsWindow, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETICON,
};
use windows::core::{PCWSTR, PWSTR};

/// Edge length of the icon bitmap sent to the app (shown at 20px).
pub(super) const ICON_SIZE: u32 = 32;

/// RGBA pixels (`ICON_SIZE` x `ICON_SIZE`) of the icon of the window `id`, when `id` is a window whose
/// title matches `title` and the window exposes an icon.
#[inline(never)]
pub(super) fn window_icon_rgba(id: u64, title: &str) -> Option<Vec<u8>> {
    let hwnd = HWND(usize::try_from(id).ok()? as *mut c_void);
    // SAFETY: `IsWindow` only inspects the handle value and accepts stale or invalid handles.
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() || !title_matches(hwnd, title) {
        return None;
    }
    match window_hicon(hwnd) {
        Some(hicon) => icon_to_rgba(hicon),
        None => executable_icon_rgba(hwnd),
    }
}

/// Fallback for windows that expose neither a window nor a class icon: the first icon of the owning
/// process executable. Every failure yields `None`, which keeps the picker's placeholder glyph.
#[inline(never)]
fn executable_icon_rgba(hwnd: HWND) -> Option<Vec<u8>> {
    let path = window_process_image(hwnd)?;
    if is_frame_host(&path) {
        // Packaged (UWP) windows are owned by the frame host, whose own icon says nothing about the app.
        return None;
    }
    path_icon_rgba(&path)
}

/// First icon of the executable at `path` as `ICON_SIZE` RGBA pixels.
fn path_icon_rgba(path: &str) -> Option<Vec<u8>> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut large = HICON::default();
    // SAFETY: `wide` is NUL-terminated and `large` is a valid out slot for exactly one icon handle.
    let extracted = unsafe { ExtractIconExW(PCWSTR(wide.as_ptr()), 0, Some(&mut large), None, 1) };
    if extracted == 0 || large.is_invalid() {
        return None;
    }
    let rgba = icon_to_rgba(large);
    // SAFETY: `ExtractIconExW` transferred ownership of `large` to this function.
    let _ = unsafe { DestroyIcon(large) };
    rgba
}

/// Win32 path of the executable of the process that owns `hwnd`.
fn window_process_image(hwnd: HWND) -> Option<String> {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer for a window handle that was validated by the caller.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    // SAFETY: opens a limited query handle, which is closed below on every path.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` and `len` describe one writable UTF-16 buffer; `process` is a live handle.
    let queried = unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) };
    // SAFETY: `process` was opened above and is not used afterwards.
    let _ = unsafe { CloseHandle(process) };
    queried.ok()?;
    let path = String::from_utf16_lossy(&buf[..usize::try_from(len).ok()?]);
    (!path.trim().is_empty()).then_some(path)
}

/// True for the executable that hosts packaged-app windows.
fn is_frame_host(path: &str) -> bool {
    path.rsplit(['\\', '/']).next().is_some_and(|name| name.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
}

fn title_matches(hwnd: HWND, title: &str) -> bool {
    let mut buf = [0u16; 512];
    // SAFETY: `buf` is a valid writable buffer for the call.
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let actual = String::from_utf16_lossy(&buf[..usize::try_from(len).unwrap_or(0)]);
    let (actual, title) = (actual.trim(), title.trim());
    !actual.is_empty() && (actual == title || actual.starts_with(title) || title.starts_with(actual))
}

/// Window icon (`WM_GETICON` big, then small), then the class icon. The handles are shared with the
/// owning application and must not be destroyed.
fn window_hicon(hwnd: HWND) -> Option<HICON> {
    for kind in [ICON_BIG, ICON_SMALL2] {
        let mut result = 0usize;
        // SAFETY: plain message with a bounded timeout; `result` is a valid out pointer.
        unsafe {
            SendMessageTimeoutW(hwnd, WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, 100, Some(&mut result));
        }
        if result != 0 {
            return Some(HICON(result as *mut c_void));
        }
    }
    // SAFETY: reads a class attribute of a (validated) window handle.
    let raw = unsafe { GetClassLongPtrW(hwnd, GCLP_HICON) };
    (raw != 0).then(|| HICON(raw as *mut c_void))
}

/// Draws the icon once on black and once on white into a 32-bit DIB and derives the alpha channel from
/// the difference, which is correct for icons with and without an alpha channel.
fn icon_to_rgba(hicon: HICON) -> Option<Vec<u8>> {
    let size = ICON_SIZE as i32;
    let pixels = (ICON_SIZE * ICON_SIZE) as usize;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: every GDI object created below is released before returning; `bits` points into the DIB
    // section, which stays alive until `DeleteObject`, and is only accessed within `pixels * 4` bytes.
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let result = match bitmap {
            Ok(bitmap) if !bits.is_null() => {
                let old = SelectObject(dc, HGDIOBJ(bitmap.0));
                let draw = |fill: u8| -> Option<Vec<u8>> {
                    let buffer = std::slice::from_raw_parts_mut(bits as *mut u8, pixels * 4);
                    buffer.fill(fill);
                    DrawIconEx(dc, 0, 0, hicon, size, size, 0, None, DI_NORMAL).ok()?;
                    Some(buffer.to_vec())
                };
                let composed = draw(0).zip(draw(255)).map(|(black, white)| compose_rgba(&black, &white));
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                composed
            }
            _ => None,
        };
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        result.filter(|rgba| rgba.chunks_exact(4).any(|px| px[3] != 0))
    }
}

/// BGRA renderings of the icon on black and on white -> straight RGBA.
fn compose_rgba(black: &[u8], white: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(black.len());
    for (b, w) in black.chunks_exact(4).zip(white.chunks_exact(4)) {
        // Per channel: white - black = 255 * (1 - alpha).
        let alpha = 255 - (i32::from(w[1]) - i32::from(b[1])).clamp(0, 255);
        let alpha = alpha.clamp(0, 255) as u32;
        if alpha == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let un_premultiply = |value: u8| ((u32::from(value) * 255) / alpha).min(255) as u8;
        out.extend_from_slice(&[un_premultiply(b[2]), un_premultiply(b[1]), un_premultiply(b[0]), alpha as u8]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{compose_rgba, is_frame_host};

    #[test]
    fn frame_host_is_recognised_by_file_name() {
        assert!(is_frame_host(r"C:\Windows\System32\ApplicationFrameHost.exe"));
        assert!(is_frame_host(r"c:\windows\system32\applicationframehost.EXE"));
        assert!(!is_frame_host(r"C:\Windows\System32\notepad.exe"));
        assert!(!is_frame_host(""));
    }

    #[test]
    fn executable_icon_is_extracted_from_a_system_binary() {
        let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let rgba = super::path_icon_rgba(&format!(r"{windir}\explorer.exe")).expect("explorer.exe has an icon");
        assert_eq!(rgba.len(), (super::ICON_SIZE * super::ICON_SIZE * 4) as usize);
        assert!(rgba.chunks_exact(4).any(|px| px[3] != 0));
        assert!(super::path_icon_rgba(r"C:\definitely\missing\app.exe").is_none());
    }

    #[test]
    fn compose_recovers_alpha_and_color() {
        // Opaque red (BGRA 0,0,255), half-transparent white-ish and a fully transparent pixel.
        let black = [0, 0, 255, 255, 128, 128, 128, 255, 0, 0, 0, 255];
        let white = [0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255];
        let rgba = compose_rgba(&black, &white);
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(rgba[7], 128);
        assert_eq!(&rgba[8..12], &[0, 0, 0, 0]);
    }
}
