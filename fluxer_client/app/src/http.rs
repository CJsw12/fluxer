//! `gpui::http_client::HttpClient` for `img()` (attachment previews and
//! avatars). Requests run on the tokio runtime with reqwest + rustls
//! (certificates verified); plain http is refused unless the instance was
//! opened with `--allow-insecure-loopback` and the host is loopback.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use gpui_kit::http_client::http::HeaderValue;
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, Response, Url};
use tokio::runtime::Handle;

/// Larger bodies are refused (images only).
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

pub struct ImageHttpClient {
    runtime: Handle,
    client: reqwest::Client,
    allow_insecure_loopback: bool,
}

impl ImageHttpClient {
    pub fn new(runtime: Handle, allow_insecure_loopback: bool) -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("FluxerRust/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() >= MAX_REDIRECTS {
                    attempt.error("too many redirects")
                } else if !url_allowed(attempt.url(), allow_insecure_loopback) {
                    attempt.error("redirect to a disallowed URL")
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .context("could not build the image HTTP client")?;
        Ok(Self { runtime, client, allow_insecure_loopback })
    }
}

/// https anywhere; http only for loopback hosts when explicitly allowed.
pub fn url_allowed(url: &Url, allow_insecure_loopback: bool) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => {
            allow_insecure_loopback
                && match url.host() {
                    Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    None => false,
                }
        }
        _ => false,
    }
}

async fn fetch(client: reqwest::Client, url: Url) -> Result<(u16, Vec<u8>)> {
    let mut response = client.get(url).send().await?;
    let status = response.status().as_u16();
    if response.content_length().is_some_and(|len| len > MAX_BODY_BYTES as u64) {
        bail!("image is larger than {MAX_BODY_BYTES} bytes");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            bail!("image is larger than {MAX_BODY_BYTES} bytes");
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, body))
}

impl HttpClient for ImageHttpClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(&self, req: Request<AsyncBody>) -> Pin<Box<dyn Future<Output = Result<Response<AsyncBody>>> + Send + 'static>> {
        let client = self.client.clone();
        let runtime = self.runtime.clone();
        let allow_insecure_loopback = self.allow_insecure_loopback;
        Box::pin(async move {
            if req.method() != gpui_kit::http_client::Method::GET {
                bail!("only GET is supported");
            }
            let url = Url::parse(&req.uri().to_string()).context("invalid image URL")?;
            if !url_allowed(&url, allow_insecure_loopback) {
                bail!("refusing to load {}: only https is allowed", url.scheme());
            }
            // reqwest needs the tokio reactor; the JoinHandle can be awaited anywhere.
            let (status, body) = runtime
                .spawn(fetch(client, url))
                .await
                .map_err(|err| anyhow!("image request task failed: {err}"))??;
            Ok(Response::builder().status(status).body(AsyncBody::from(body))?)
        })
    }
}

/// Attachment downloads: unlike `img()` loads they stream to disk, so there
/// is no 32 MiB cap; the limit matches the desktop shell (`FileDownloads.ts`).
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const DOWNLOAD_STALL_SECS: u64 = 60;

static DOWNLOADER: std::sync::OnceLock<FileDownloader> = std::sync::OnceLock::new();

/// Streams attachment files to disk on the tokio runtime (https-only, same
/// redirect policy as [`ImageHttpClient`]).
pub struct FileDownloader {
    runtime: Handle,
    client: reqwest::Client,
    allow_insecure_loopback: bool,
}

/// Registers the process-wide downloader used by the media "Download" actions.
pub fn init_downloader(runtime: Handle, allow_insecure_loopback: bool) -> Result<()> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("FluxerRust/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(DOWNLOAD_STALL_SECS))
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if !url_allowed(attempt.url(), allow_insecure_loopback) {
                attempt.error("redirect to a disallowed URL")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .context("could not build the download HTTP client")?;
    let _ = DOWNLOADER.set(FileDownloader { runtime, client, allow_insecure_loopback });
    Ok(())
}

/// Why a download did not produce a file; `Display` is a user-facing sentence.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("The download link has expired or the file was removed.")]
    NotFound,
    #[error("The server refused the download (HTTP {0}).")]
    Status(u16),
    #[error("The file is too large to download (over 512 MB).")]
    TooLarge,
    #[error("Could not reach the server. Check your connection and try again.")]
    Network,
    #[error("Could not save the file: {0}")]
    Disk(String),
    #[error("This link cannot be downloaded.")]
    Refused,
    #[error("Download was cancelled.")]
    Canceled,
}

/// Reads an attachment for in-app preview using the download client's URL policy.
pub async fn preview_bytes(url: String, limit: usize) -> Result<Vec<u8>> {
    let downloader = DOWNLOADER.get().context("attachment HTTP client unavailable")?;
    let url = Url::parse(&url)?;
    if !url_allowed(&url, downloader.allow_insecure_loopback) {
        bail!("attachment URL is not allowed");
    }
    let client = downloader.client.clone();
    downloader.runtime.spawn(async move {
        let mut response = client.get(url).timeout(Duration::from_secs(30)).send().await?.error_for_status()?;
        if response.content_length().is_some_and(|len| len > limit as u64) {
            bail!("attachment exceeds the preview size limit");
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if chunk.len() > limit - body.len() {
                bail!("attachment exceeds the preview size limit");
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }).await?
}

/// Downloads `url` to a fresh file; `open` creates the destination only after
/// the response headers are accepted. A partial file is removed on failure.
pub async fn download_to_file(
    url: String,
    open: impl FnOnce() -> std::io::Result<(std::fs::File, std::path::PathBuf)> + Send + 'static,
) -> std::result::Result<std::path::PathBuf, DownloadError> {
    download_to_file_with_progress(url, open, None, |_, _| {}).await
}

/// Streams `url` to disk while reporting `(received_bytes, total_bytes)` and
/// honoring `cancel` (removing any partial file if cancelled or failed).
pub async fn download_to_file_with_progress(
    url: String,
    open: impl FnOnce() -> std::io::Result<(std::fs::File, std::path::PathBuf)> + Send + 'static,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    on_progress: impl Fn(u64, Option<u64>) + Send + Sync + 'static,
) -> std::result::Result<std::path::PathBuf, DownloadError> {
    use std::io::Write as _;
    use std::sync::atomic::Ordering;
    let Some(downloader) = DOWNLOADER.get() else {
        return Err(DownloadError::Network);
    };
    let parsed = Url::parse(&url).map_err(|_| DownloadError::Refused)?;
    if !url_allowed(&parsed, downloader.allow_insecure_loopback) {
        return Err(DownloadError::Refused);
    }
    let client = downloader.client.clone();
    downloader
        .runtime
        .spawn(async move {
            if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(DownloadError::Canceled);
            }
            let mut response = client.get(parsed).send().await.map_err(|_| DownloadError::Network)?;
            let status = response.status();
            if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::GONE {
                return Err(DownloadError::NotFound);
            }
            if !status.is_success() {
                return Err(DownloadError::Status(status.as_u16()));
            }
            let total = response.content_length();
            if total.is_some_and(|len| len > MAX_DOWNLOAD_BYTES) {
                return Err(DownloadError::TooLarge);
            }
            if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(DownloadError::Canceled);
            }
            let (mut file, path) = open().map_err(|err| DownloadError::Disk(err.to_string()))?;
            let mut received = 0u64;
            on_progress(0, total);
            let result = async {
                while let Some(chunk) = response.chunk().await.map_err(|_| DownloadError::Network)? {
                    if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                        return Err(DownloadError::Canceled);
                    }
                    received += chunk.len() as u64;
                    if received > MAX_DOWNLOAD_BYTES {
                        return Err(DownloadError::TooLarge);
                    }
                    file.write_all(&chunk).map_err(|err| DownloadError::Disk(err.to_string()))?;
                    on_progress(received, total);
                }
                file.flush().map_err(|err| DownloadError::Disk(err.to_string()))
            }
            .await;
            drop(file);
            match result {
                Ok(()) => Ok(path),
                Err(err) => {
                    let _ = std::fs::remove_file(&path);
                    Err(err)
                }
            }
        })
        .await
        .map_err(|_| DownloadError::Network)?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(s: &str, insecure: bool) -> bool {
        url_allowed(&Url::parse(s).expect("url"), insecure)
    }

    #[test]
    fn only_https_unless_loopback_is_allowed() {
        assert!(allowed("https://media.example.com/a.png", false));
        assert!(!allowed("http://media.example.com/a.png", false));
        assert!(!allowed("http://localhost:8080/a.png", false));
        assert!(allowed("http://localhost:8080/a.png", true));
        assert!(allowed("http://127.0.0.1/a.png", true));
        assert!(allowed("http://[::1]/a.png", true));
        assert!(!allowed("http://example.com/a.png", true));
        assert!(!allowed("file:///C:/a.png", true));
    }
}
