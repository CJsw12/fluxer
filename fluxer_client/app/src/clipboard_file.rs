//! Puts a local file on the OS clipboard as a file drop (`CF_HDROP`), so a
//! pasted GIF, video or audio lands in Explorer or another app as a file
//! (the desktop shell's `clipboardWriteFile`). GPUI's clipboard writer only
//! knows text and images, hence the direct Win32 call.

use std::path::Path;

use anyhow::{Result, bail};

#[cfg(windows)]
pub fn write_file(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt as _;

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::UI::Shell::DROPFILES;

    let full = std::fs::canonicalize(path)?;
    let mut wide: Vec<u16> = full.as_os_str().encode_wide().collect();
    // `canonicalize` yields a `\\?\` path, which Explorer's drop target does not take.
    if wide.starts_with(&[92, 92, 63, 92]) {
        wide.drain(..4);
    }
    // File list: the path and a final empty entry, both NUL-terminated.
    wide.extend([0, 0]);
    let header = std::mem::size_of::<DROPFILES>();
    let total = header + wide.len() * 2;
    // SAFETY: the block is allocated, locked and filled only within this
    // block. Ownership passes to the clipboard when `SetClipboardData`
    // succeeds; otherwise it is freed here.
    unsafe {
        let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total)?;
        let ptr = GlobalLock(mem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(mem));
            bail!("GlobalLock failed");
        }
        let drop_files = ptr as *mut DROPFILES;
        (*drop_files).pFiles = header as u32;
        (*drop_files).fWide = true.into();
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr.add(header), wide.len() * 2);
        let _ = GlobalUnlock(mem);
        if let Err(err) = OpenClipboard(None) {
            let _ = GlobalFree(Some(mem));
            return Err(err.into());
        }
        let result = EmptyClipboard().and_then(|()| SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(mem.0))));
        let _ = CloseClipboard();
        if let Err(err) = result {
            let _ = GlobalFree(Some(mem));
            return Err(err.into());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn write_file(_path: &Path) -> Result<()> {
    bail!("file clipboard is only implemented on Windows")
}
