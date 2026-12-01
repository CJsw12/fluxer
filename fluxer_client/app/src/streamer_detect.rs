//! Streamer mode auto detection (official `StreamerModeProcessDetection.ts` + `StreamerMode.ts`):
//! reports whether a capture app (OBS, XSplit) is running. The enumeration runs on a background
//! executor every [`POLL_INTERVAL`]; render code only reads the cached flag via [`detected`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Official `POLL_INTERVAL_MS` in `StreamerMode.ts`.
pub const POLL_INTERVAL: Duration = Duration::from_secs(15);

static DETECTED: AtomicBool = AtomicBool::new(false);

/// Process image names that count as a capture app (lower case, official `MATCHED_PROCESS_NAMES`).
const CAPTURE_PROCESS_NAMES: &[&str] = &[
    "obs",
    "obs.exe",
    "obs32.exe",
    "obs64.exe",
    "obs-studio",
    "obs-studio.exe",
    "xsplit",
    "xsplit.exe",
    "xsplit.core.exe",
    "xsplit.broadcaster.exe",
];

/// Last result of [`refresh`]; false until the first poll finishes.
pub fn detected() -> bool {
    DETECTED.load(Ordering::Relaxed)
}

/// Stores a poll result; returns true when it differs from the previous one.
pub fn set_detected(value: bool) -> bool {
    DETECTED.swap(value, Ordering::Relaxed) != value
}

/// True when `image_name` is a known capture app process (path and case are ignored).
pub fn is_capture_app_process(image_name: &str) -> bool {
    let trimmed = image_name.trim().trim_matches('"');
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed).to_ascii_lowercase();
    CAPTURE_PROCESS_NAMES.contains(&base.as_str())
}

/// Scans a `tasklist /fo csv /nh` listing (first CSV cell is the image name).
pub fn tasklist_has_capture_app(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        let first = line.trim_start().strip_prefix('"').and_then(|rest| rest.split('"').next());
        first.is_some_and(is_capture_app_process)
    })
}

/// Enumerates running processes and reports whether a capture app is among them. Blocking: call it
/// from a background executor, never from render code. Errors count as "not detected".
pub fn scan_running_processes() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("tasklist")
            .args(["/fo", "csv", "/nh"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        match output {
            Ok(out) => tasklist_has_capture_app(&String::from_utf8_lossy(&out.stdout)),
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        let output = std::process::Command::new("ps")
            .args(["-A", "-o", "comm="])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        match output {
            Ok(out) => String::from_utf8_lossy(&out.stdout).lines().any(is_capture_app_process),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_official_capture_process_names() {
        assert!(is_capture_app_process("obs64.exe"));
        assert!(is_capture_app_process("OBS64.EXE"));
        assert!(is_capture_app_process("\"C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe\""));
        assert!(is_capture_app_process("/usr/bin/obs"));
        assert!(is_capture_app_process("XSplit.Core.exe"));
        assert!(!is_capture_app_process("obsidian.exe"));
        assert!(!is_capture_app_process("chrome.exe"));
    }

    #[test]
    fn scans_tasklist_csv_first_cell() {
        let listing = "\"System\",\"4\",\"Services\",\"0\",\"148 K\"\r\n\"obs64.exe\",\"1234\",\"Console\",\"1\",\"200,000 K\"\r\n";
        assert!(tasklist_has_capture_app(listing));
        // An image name only matching in a later cell does not count.
        assert!(!tasklist_has_capture_app("\"notepad.exe\",\"9\",\"obs64.exe\"\r\n"));
        assert!(!tasklist_has_capture_app(""));
    }
}
