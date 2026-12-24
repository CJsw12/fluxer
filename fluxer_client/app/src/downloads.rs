//! Saving attachments to the user's Downloads folder and tracking session
//! downloads (`DownloadsStore` / `NativeDownloads`). Files go straight to
//! `Downloads` with Windows-style ` (1)`, ` (2)`, ... deduplication.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gpui_kit::Context;

use crate::client_view::ClientView;
use crate::http::{self, DownloadError};
use crate::ui::l10n;
use crate::ui::media_context_menu::{MediaContextMenuTarget, clipboard_file_name, copy_candidate_urls};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    Started,
    Progressing,
    Completed,
    Failed,
    Canceled,
}

impl DownloadState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Started | Self::Progressing)
    }
}

#[derive(Clone)]
pub struct DownloadItem {
    pub id: u64,
    pub file_name: String,
    pub path: Option<PathBuf>,
    pub state: DownloadState,
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub file_exists: bool,
    cancel: Option<Arc<AtomicBool>>,
}

impl DownloadItem {
    pub fn can_open(&self) -> bool {
        self.state == DownloadState::Completed && self.file_exists && self.path.is_some()
    }

    pub fn status_label(&self) -> String {
        match self.state {
            DownloadState::Started => l10n::tr("Starting"),
            DownloadState::Progressing => match self.total_bytes.filter(|&t| t > 0) {
                Some(total) => {
                    let pct = ((self.received_bytes.min(total) as f64 / total as f64) * 100.0).round() as u32;
                    format!("{pct}% of {}", format_bytes(total))
                }
                None => format_bytes(self.received_bytes),
            },
            DownloadState::Completed => {
                if self.file_exists {
                    l10n::tr("Completed")
                } else {
                    l10n::tr("The file was moved or deleted.")
                }
            }
            DownloadState::Failed => l10n::tr("Failed"),
            DownloadState::Canceled => l10n::tr("Cancelled. The partial file was deleted."),
        }
    }
}

#[derive(Default)]
pub struct DownloadStore {
    items: Vec<DownloadItem>,
    next_id: u64,
}

impl DownloadStore {
    pub fn items(&self) -> &[DownloadItem] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn active_count(&self) -> usize {
        self.items.iter().filter(|item| item.state.is_active()).count()
    }

    pub fn has_clearable(&self) -> bool {
        self.items.iter().any(|item| !item.state.is_active())
    }

    pub fn start(&mut self, file_name: String) -> (u64, Arc<AtomicBool>) {
        self.next_id += 1;
        let id = self.next_id;
        let cancel = Arc::new(AtomicBool::new(false));
        self.items.insert(
            0,
            DownloadItem {
                id,
                file_name,
                path: None,
                state: DownloadState::Started,
                received_bytes: 0,
                total_bytes: None,
                file_exists: false,
                cancel: Some(cancel.clone()),
            },
        );
        (id, cancel)
    }

    pub fn update_progress(&mut self, id: u64, received: u64, total: Option<u64>) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id)
            && item.state.is_active()
        {
            item.state = DownloadState::Progressing;
            item.received_bytes = received;
            item.total_bytes = total;
        }
    }

    pub fn complete(&mut self, id: u64, file_name: String, path: PathBuf) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.file_name = file_name;
            item.file_exists = path.exists();
            item.path = Some(path);
            item.state = DownloadState::Completed;
            item.cancel = None;
        }
    }

    pub fn fail(&mut self, id: u64) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            if item.state != DownloadState::Canceled {
                item.state = DownloadState::Failed;
            }
            item.cancel = None;
        }
    }

    pub fn mark_canceled(&mut self, id: u64) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.state = DownloadState::Canceled;
            item.file_exists = false;
            item.cancel = None;
        }
    }

    pub fn cancel_or_remove(&mut self, id: u64) {
        if let Some(pos) = self.items.iter().position(|i| i.id == id) {
            if self.items[pos].state.is_active() {
                if let Some(cancel) = self.items[pos].cancel.take() {
                    cancel.store(true, Ordering::Relaxed);
                }
                self.items[pos].state = DownloadState::Canceled;
                self.items[pos].file_exists = false;
            } else {
                self.items.remove(pos);
            }
        }
    }

    pub fn clear_completed(&mut self) {
        self.items.retain(|item| item.state.is_active());
    }

    pub fn refresh_file_exists(&mut self) {
        for item in &mut self.items {
            if item.state == DownloadState::Completed {
                item.file_exists = item.path.as_ref().is_some_and(|p| p.exists());
            }
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Extensions that execute code or trigger Windows shell execution when opened directly.
pub fn is_dangerous_executable_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "exe"
            | "msi"
            | "msp"
            | "bat"
            | "cmd"
            | "com"
            | "scr"
            | "pif"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "ps1"
            | "psm1"
            | "hta"
            | "lnk"
            | "cpl"
            | "msc"
            | "reg"
            | "jar"
            | "dll"
            | "ocx"
            | "sys"
            | "appref-ms"
            | "url"
    )
}

/// Tags a downloaded file with Windows Mark-of-the-Web (`ZoneId=3`, Internet zone).
pub(crate) fn write_mark_of_the_web(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let mut ads = path.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        std::fs::write(PathBuf::from(ads), b"[ZoneTransfer]\r\nZoneId=3\r\n")
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Ok(())
    }
}

/// Opens a downloaded file with the OS default handler (`shell.openPath`).
/// Dangerous executable types are revealed in Explorer instead of launched directly.
pub fn open_downloaded_file(path: &Path) {
    if is_dangerous_executable_extension(path) {
        tracing::info!(path = %path.display(), "revealing executable download instead of opening directly");
        crate::platform::reveal_in_folder(path);
        return;
    }
    #[cfg(all(target_os = "windows", not(test)))]
    {
        if let Err(err) = std::process::Command::new("explorer.exe").arg(path).spawn() {
            tracing::warn!("could not open downloaded file: {err}");
        }
    }
    #[cfg(not(all(target_os = "windows", not(test))))]
    {
        let _ = path;
    }
}

/// File name for a download: the attachment's own name, else the decoded last
/// URL segment; made safe as one Windows path component.
pub fn download_file_name(default_name: Option<&str>, url: &str) -> String {
    let from_url = url
        .split(['?', '#'])
        .next()
        .and_then(|u| u.rsplit('/').next())
        .map(percent_decode)
        .unwrap_or_default();
    let name = clipboard_file_name(default_name.or(Some(from_url.as_str())), url);
    let stem = name.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if reserved { format!("_{name}") } else { name }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = input.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `name`, then `stem (1).ext`, `stem (2).ext`, ... for the first candidate
/// that does not exist yet.
pub fn numbered_name(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    match name.rfind('.').filter(|&dot| dot > 0) {
        Some(dot) => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({n})"),
    }
}

/// Atomically creates the first free file in `dir` (never overwrites).
pub fn create_unique(dir: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    std::fs::create_dir_all(dir)?;
    for n in 0..10_000 {
        let path = dir.join(numbered_name(name, n));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "too many files with the same name"))
}

impl ClientView {
    /// Saves the target to the Downloads folder without opening a browser,
    /// tracks progress in `self.downloads`, and reports the result with a toast.
    pub(crate) fn download_media(&mut self, target: &MediaContextMenuTarget, cx: &mut Context<Self>) {
        let mut urls = copy_candidate_urls(target);
        if urls.is_empty() {
            return;
        }
        // The attachment's own URL carries the original file name.
        let name = download_file_name(target.default_name.as_deref(), target.url.as_ref());
        let Some(dir) = crate::platform::downloads_dir() else {
            self.show_error_toast(l10n::tr("Could not find the Downloads folder."), cx);
            return;
        };
        let (download_id, cancel) = self.downloads.start(name.clone());
        cx.notify();

        let file_name = name.clone();
        let last_reported = Arc::new(AtomicU64::new(0));
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<(u64, Option<u64>)>();
        cx.spawn(async move |this, cx| {
            while let Some((received, total)) = progress_rx.recv().await {
                let updated = this.update(cx, |view, cx| {
                    view.downloads.update_progress(download_id, received, total);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let mut last = DownloadError::Refused;
            let mut saved = None;
            let mut canceled = false;
            for url in urls.drain(..) {
                let (dir, name) = (dir.clone(), name.clone());
                let cancel_flag = cancel.clone();
                let tx = progress_tx.clone();
                let throttle = last_reported.clone();
                let res = http::download_to_file_with_progress(
                    url,
                    move || create_unique(&dir, &name),
                    Some(cancel_flag),
                    move |received, total| {
                        let prev = throttle.load(Ordering::Relaxed);
                        if received == 0 || received.saturating_sub(prev) >= 64 * 1024 || total == Some(received) {
                            throttle.store(received, Ordering::Relaxed);
                            let _ = tx.send((received, total));
                        }
                    },
                )
                .await;
                match res {
                    Ok(path) => {
                        if let Err(err) = write_mark_of_the_web(&path) {
                            tracing::warn!(path = %path.display(), %err, "could not write Zone.Identifier");
                        }
                        saved = Some(path);
                        break;
                    }
                    Err(DownloadError::Canceled) => {
                        canceled = true;
                        break;
                    }
                    Err(err) => last = err,
                }
            }
            let _ = this.update(cx, |view, cx| match saved {
                Some(path) => {
                    let shown = path.file_name().and_then(|n| n.to_str()).unwrap_or(&file_name).to_owned();
                    view.downloads.complete(download_id, shown.clone(), path.clone());
                    view.show_saved_toast(shown, path, cx);
                }
                None if canceled => {
                    view.downloads.mark_canceled(download_id);
                    cx.notify();
                }
                None => {
                    tracing::warn!("attachment download failed: {last}");
                    view.downloads.fail(download_id);
                    view.show_error_toast(l10n::tr(&last.to_string()), cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn clear_completed_downloads(&mut self, cx: &mut Context<Self>) {
        self.downloads.clear_completed();
        if self.downloads.is_empty() {
            self.downloads_panel_open = false;
        }
        cx.notify();
    }

    pub(crate) fn cancel_or_remove_download(&mut self, id: u64, cx: &mut Context<Self>) {
        self.downloads.cancel_or_remove(id);
        if self.downloads.is_empty() {
            self.downloads_panel_open = false;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_decode_and_avoid_reserved_words() {
        assert_eq!(download_file_name(None, "https://cdn.example/attachments/1/2/my%20photo.png?x=1"), "my photo.png");
        assert_eq!(download_file_name(Some("a:b.txt"), "https://cdn.example/x"), "a_b.txt");
        assert_eq!(download_file_name(None, "https://cdn.example/CON.txt"), "_CON.txt");
        assert_eq!(download_file_name(None, "https://cdn.example/"), "media");
    }

    #[test]
    fn duplicate_names_get_numbers_before_the_extension() {
        assert_eq!(numbered_name("a.png", 0), "a.png");
        assert_eq!(numbered_name("a.png", 2), "a (2).png");
        assert_eq!(numbered_name("README", 1), "README (1)");
        assert_eq!(numbered_name(".env", 1), ".env (1)");
    }

    #[test]
    fn create_unique_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("fluxer_dl_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (_f1, p1) = create_unique(&dir, "a.png").expect("first");
        let (_f2, p2) = create_unique(&dir, "a.png").expect("second");
        assert_eq!(p1.file_name().and_then(|n| n.to_str()), Some("a.png"));
        assert_eq!(p2.file_name().and_then(|n| n.to_str()), Some("a (1).png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_store_tracks_lifecycle_cancel_and_clear() {
        let mut store = DownloadStore::default();
        assert!(store.is_empty());
        assert_eq!(store.active_count(), 0);

        let (id1, cancel1) = store.start("photo.png".into());
        assert_eq!(store.active_count(), 1);
        assert_eq!(store.items()[0].status_label(), "Starting");

        store.update_progress(id1, 420, Some(1000));
        assert_eq!(store.items()[0].status_label(), "42% of 1000 B");

        let (id2, cancel2) = store.start("clip.mp4".into());
        assert_eq!(store.active_count(), 2);

        store.cancel_or_remove(id2);
        assert!(cancel2.load(Ordering::Relaxed));
        assert_eq!(store.items()[0].state, DownloadState::Canceled);
        assert_eq!(store.items()[0].status_label(), "Cancelled. The partial file was deleted.");
        assert_eq!(store.active_count(), 1);
        assert!(!cancel1.load(Ordering::Relaxed));

        let tmp = std::env::temp_dir().join(format!("fluxer_dl_item_{}.png", std::process::id()));
        std::fs::write(&tmp, b"ok").expect("write tmp");
        store.complete(id1, "photo.png".into(), tmp.clone());
        assert_eq!(store.active_count(), 0);
        let completed = store.items().iter().find(|i| i.id == id1).unwrap();
        assert!(completed.can_open());
        assert_eq!(completed.status_label(), "Completed");

        let _ = std::fs::remove_file(&tmp);
        store.refresh_file_exists();
        let completed = store.items().iter().find(|i| i.id == id1).unwrap();
        assert!(!completed.can_open());
        assert_eq!(completed.status_label(), "The file was moved or deleted.");

        assert!(store.has_clearable());
        store.clear_completed();
        assert!(store.is_empty());
    }

    #[test]
    fn dangerous_executable_extensions_are_detected() {
        for name in [
            "setup.exe",
            "install.MSI",
            "script.ps1",
            "dropper.bat",
            "shortcut.lnk",
            "macro.vbs",
            "link.url",
            "app.appref-ms",
        ] {
            assert!(is_dangerous_executable_extension(Path::new(name)), "expected dangerous: {name}");
        }
        for name in ["photo.png", "clip.mp4", "report.pdf", "archive.zip", "README"] {
            assert!(!is_dangerous_executable_extension(Path::new(name)), "expected safe: {name}");
        }
    }

    #[test]
    fn download_names_strip_bidi_and_guard_reserved_words() {
        assert_eq!(download_file_name(Some("invoice\u{202E}fdp.exe"), "https://cdn.example/a"), "invoicefdp.exe");
        assert_eq!(download_file_name(Some("com1.png"), "https://cdn.example/a"), "_com1.png");
        assert_eq!(download_file_name(Some("lpt0.txt"), "https://cdn.example/a"), "_lpt0.txt");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn mark_of_the_web_writes_internet_zone_stream() {
        let dir = std::env::temp_dir().join(format!("fluxer_motw_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("payload.bin");
        std::fs::write(&file, b"hello").expect("write temp file");
        write_mark_of_the_web(&file).expect("write Zone.Identifier");
        let mut ads = file.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        let content = std::fs::read_to_string(PathBuf::from(ads)).expect("read Zone.Identifier");
        assert_eq!(content, "[ZoneTransfer]\r\nZoneId=3\r\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
