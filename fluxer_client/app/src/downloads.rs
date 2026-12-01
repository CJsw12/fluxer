//! Saving attachments to the user's Downloads folder (official desktop
//! `download-file`, but without the save dialog: the file goes straight to
//! `Downloads` and a duplicate name gets ` (1)`, ` (2)`, ... like Windows).

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use gpui_kit::Context;

use crate::client_view::ClientView;
use crate::http::{self, DownloadError};
use crate::ui::l10n;
use crate::ui::media_context_menu::{MediaContextMenuTarget, clipboard_file_name, copy_candidate_urls};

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
    /// Saves the target to the Downloads folder without opening a browser and
    /// reports the result with a toast ("Show in folder" on success).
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
        let file_name = name.clone();
        cx.spawn(async move |this, cx| {
            let mut last = DownloadError::Refused;
            let mut saved = None;
            for url in urls.drain(..) {
                let (dir, name) = (dir.clone(), name.clone());
                match http::download_to_file(url, move || create_unique(&dir, &name)).await {
                    Ok(path) => {
                        saved = Some(path);
                        break;
                    }
                    Err(err) => last = err,
                }
            }
            let _ = this.update(cx, |view, cx| match saved {
                Some(path) => {
                    let shown = path.file_name().and_then(|n| n.to_str()).unwrap_or(&file_name).to_owned();
                    view.show_saved_toast(shown, path, cx);
                }
                None => {
                    tracing::warn!("attachment download failed: {last}");
                    view.show_error_toast(l10n::tr(&last.to_string()), cx);
                }
            });
        })
        .detach();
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
}
