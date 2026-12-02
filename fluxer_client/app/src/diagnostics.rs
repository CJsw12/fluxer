//! Local crash logs and the "Report issue" diagnostics text.
//!
//! Nothing here touches the network: the report is plain text the user copies to the clipboard and
//! pastes where they choose. Secrets are scrubbed by [`redact_text`], a hand-written scanner because the
//! app crate carries no regex dependency.

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use crate::platform::{LOG_FILE_NAME, LOG_PREVIOUS_FILE_NAME};

/// Upper bound of the whole report (the clipboard text pasted into chats and issue trackers).
pub(crate) const REPORT_MAX_BYTES: usize = 64 * 1024;
/// How many `crash-*.log` files are kept; older ones are deleted after a new one is written.
pub(crate) const CRASH_LOGS_KEPT: usize = 5;
/// Lines and bytes of the newest crash log quoted in the report.
const CRASH_EXCERPT_LINES: usize = 30;
const CRASH_EXCERPT_MAX_BYTES: usize = 8 * 1024;
/// Room for the section titles that surround the log tails.
const REPORT_LABEL_MARGIN: usize = 256;

const CRASH_PREFIX: &str = "crash-";
const CRASH_SUFFIX: &str = ".log";
const VOICE_WORKER_LOG: &str = "voice_worker.log";
const VOICE_WORKER_PREVIOUS_LOG: &str = "voice_worker.prev.log";
const VOICE_WORKER_LOG_MAX_BYTES: u64 = 256 * 1024;
const VOICE_WORKER_TAIL_BYTES: usize = 8 * 1024;

pub(crate) fn append_voice_worker_log(dir: &Path, event: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    std::fs::create_dir_all(dir)?;
    let path = dir.join(VOICE_WORKER_LOG);
    let entry = format!("{} {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), redact_text(event));
    if std::fs::metadata(&path).is_ok_and(|m| m.len() + entry.len() as u64 > VOICE_WORKER_LOG_MAX_BYTES) {
        let previous = dir.join(VOICE_WORKER_PREVIOUS_LOG);
        if let Err(err) = std::fs::remove_file(&previous)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(err);
        }
        std::fs::rename(&path, previous)?;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(entry.as_bytes())
}

/// Replaces secrets and personal data in `input` with `***`, `[email]` or `[ip]` and keeps the context
/// around them: tokens (`Authorization`, `Bearer`, `token=`, JWT and `flx_` shapes), passwords, `otpauth://`
/// URIs, backup-code shapes, e-mail addresses, IP addresses, Windows user names in paths and message bodies
/// (`content=`/`body=` fields).
pub(crate) fn redact_text(input: &str) -> String {
    let text = redact_otpauth(input);
    let text = redact_bearer(&text);
    let text = redact_keyed_values(&text);
    let text = redact_user_paths(&text);
    let text = redact_emails(&text);
    redact_words(&text)
}

/// Facts the report states about the running client; filled by `ClientView::problem_report_context`.
#[derive(Debug, Clone)]
pub(crate) struct ReportContext {
    pub version: String,
    pub commit: Option<String>,
    pub os: String,
    pub arch: String,
    /// Gateway state in plain English (`Ready`, `Reconnecting (2)`, `Closed: ...`).
    pub gateway: String,
    /// Voice state (`Disconnected`, `Connected`, ...) without channel or user ids.
    pub voice: String,
    /// Where the voice worker was (not) found: one `Found:`/`Tried:` line per place, newline-terminated.
    pub voice_worker: String,
}

impl ReportContext {
    /// A fixed context for the tests.
    #[cfg(test)]
    pub(crate) fn sample() -> Self {
        Self {
            version: "9.9.9".to_owned(),
            commit: Some("abc123def".to_owned()),
            os: "windows".to_owned(),
            arch: "x86_64".to_owned(),
            gateway: "Ready".to_owned(),
            voice: "Disconnected".to_owned(),
            voice_worker: "Found: C:\\Fluxer\\fluxer_voice_worker.exe\nTried: C:\\Fluxer\\fluxer_voice_worker.exe (found)\n".to_owned(),
        }
    }
}

/// Version, commit, OS and architecture on one line (the official "Copy build info" content).
pub(crate) fn build_info_line(ctx: &ReportContext) -> String {
    let mut line = format!("Fluxer {}", ctx.version);
    if let Some(commit) = &ctx.commit {
        let _ = write!(line, " ({commit})");
    }
    let _ = write!(line, " · {} {}", ctx.os, ctx.arch);
    line
}

/// Builds the pasteable report: build info, connection state, the newest crash log excerpt and the tails
/// of the client and voice worker logs from `log_dir`, scrubbed by [`redact_text`] and capped at
/// [`REPORT_MAX_BYTES`].
pub(crate) fn build_problem_report(ctx: &ReportContext, log_dir: &Path) -> String {
    let mut head = String::new();
    let _ = writeln!(head, "Fluxer problem report");
    let _ = writeln!(head, "Generated: {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    let _ = writeln!(head, "Build: {}", build_info_line(ctx));
    let _ = writeln!(head, "Gateway: {}", ctx.gateway);
    let _ = writeln!(head, "Voice: {}", ctx.voice);
    let crashes = crash_log_files(log_dir);
    let _ = writeln!(head, "Crash logs: {}", crashes.len());
    let head = redact_text(&head);
    let voice_worker = redact_text(&ctx.voice_worker);

    let crash = crashes.last().map(|path| crash_excerpt(path)).unwrap_or_default();

    let worker_current = read_log_tail(&log_dir.join(VOICE_WORKER_LOG), VOICE_WORKER_TAIL_BYTES);
    let worker_previous = read_log_tail(
        &log_dir.join(VOICE_WORKER_PREVIOUS_LOG),
        VOICE_WORKER_TAIL_BYTES.saturating_sub(worker_current.len()),
    );
    let worker_text = redact_text(&format!("{worker_previous}{worker_current}"));
    let worker_tail = fit_tail(&worker_text, VOICE_WORKER_TAIL_BYTES);
    let fixed = head.len() + voice_worker.len() + crash.len() + worker_tail.len() + REPORT_LABEL_MARGIN;
    let budget = REPORT_MAX_BYTES.saturating_sub(fixed);
    let current_text = redact_text(&read_log_tail(&log_dir.join(LOG_FILE_NAME), budget));
    let current = fit_tail(&current_text, budget);
    let previous_budget = budget.saturating_sub(current.len());
    let previous = if previous_budget > 512 {
        let text = redact_text(&read_log_tail(&log_dir.join(LOG_PREVIOUS_FILE_NAME), previous_budget));
        fit_tail(&text, previous_budget).to_owned()
    } else {
        String::new()
    };

    let mut report = head;
    let _ = writeln!(report, "\n--- Voice worker lookup ---");
    report.push_str(&voice_worker);
    let _ = writeln!(report, "\n--- {VOICE_WORKER_LOG} (tail) ---");
    if worker_tail.is_empty() {
        let _ = writeln!(report, "No voice worker events recorded.");
    } else {
        let _ = writeln!(report, "{}", worker_tail.trim_end());
    }
    if !crash.is_empty() {
        let _ = write!(report, "\n--- Latest crash log (excerpt) ---\n{crash}");
        if !crash.ends_with('\n') {
            report.push('\n');
        }
    }
    if !previous.is_empty() {
        let _ = write!(report, "\n--- {LOG_PREVIOUS_FILE_NAME} (tail) ---\n{previous}");
        if !previous.ends_with('\n') {
            report.push('\n');
        }
    }
    let _ = write!(report, "\n--- {LOG_FILE_NAME} (tail) ---\n");
    report.push_str(current);
    report
}

/// The last `max_bytes` of the file starting at a line boundary; empty when the file cannot be read.
pub(crate) fn read_log_tail(path: &Path, max_bytes: usize) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let Ok(len) = file.metadata().map(|meta| meta.len()) else {
        return String::new();
    };
    let max = max_bytes as u64;
    let truncated = len > max;
    if truncated && file.seek(SeekFrom::Start(len - max)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::with_capacity(max_bytes.min(len as usize));
    if file.take(max).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if !truncated {
        return text;
    }
    // The first line is probably cut in the middle.
    match text.find('\n') {
        Some(ix) => text[ix + 1..].to_owned(),
        None => String::new(),
    }
}

/// The last `max_bytes` of `text`, starting at a line boundary and a char boundary.
fn fit_tail(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    match text[start..].find('\n') {
        Some(ix) => &text[start + ix + 1..],
        None => "",
    }
}

/// `crash-*.log` files in `dir`, oldest first (the stamped names sort chronologically).
fn crash_log_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(CRASH_PREFIX) && name.ends_with(CRASH_SUFFIX))
        })
        .collect();
    files.sort();
    files
}

/// The file name and the first lines of a crash log, scrubbed.
fn crash_excerpt(path: &Path) -> String {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("crash log");
    let Ok(bytes) = std::fs::read(path) else {
        return format!("{name}: unreadable\n");
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut excerpt = format!("{name}\n");
    for line in text.lines().take(CRASH_EXCERPT_LINES) {
        excerpt.push_str(line);
        excerpt.push('\n');
    }
    let mut excerpt = redact_text(&excerpt);
    if excerpt.len() > CRASH_EXCERPT_MAX_BYTES {
        let mut end = CRASH_EXCERPT_MAX_BYTES;
        while !excerpt.is_char_boundary(end) {
            end -= 1;
        }
        excerpt.truncate(end);
        excerpt.push('\n');
    }
    excerpt
}

/// Text of a crash log: when, where and why, then the backtrace. Scrubbed because panic messages can
/// carry user data and the file may get attached to a bug report by hand.
pub(crate) fn format_crash_log(time: &str, thread: &str, location: &str, message: &str, backtrace: &str) -> String {
    let body = format!(
        "Fluxer crash log\nTime: {time}\nVersion: {} ({}/{})\nThread: {thread}\nLocation: {location}\nMessage: {message}\n\nBacktrace:\n{backtrace}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    redact_text(&body)
}

/// Appends `body` to `crash-<stamp>.log` in `dir` through its own file handle (no logger lock, so a panic
/// while another thread holds the logger cannot lose it) and deletes crash logs beyond [`CRASH_LOGS_KEPT`].
pub(crate) fn write_crash_log(dir: &Path, stamp: &str, body: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{CRASH_PREFIX}{stamp}{CRASH_SUFFIX}"));
    // Append: two threads panicking in the same millisecond end up in one file instead of failing.
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all(body.as_bytes())?;
    file.flush()?;
    prune_crash_logs(dir, CRASH_LOGS_KEPT);
    Ok(path)
}

fn prune_crash_logs(dir: &Path, keep: usize) {
    let files = crash_log_files(dir);
    let excess = files.len().saturating_sub(keep);
    for old in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(old);
    }
}

/// Panic hook body: writes the crash log with a forced backtrace (formatting is expensive, so only here).
pub(crate) fn record_panic(dir: &Path, thread: &str, location: &str, message: &str) -> std::io::Result<PathBuf> {
    let now = chrono::Local::now();
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    let body = format_crash_log(&now.format("%Y-%m-%d %H:%M:%S%.3f").to_string(), thread, location, message, &backtrace);
    write_crash_log(dir, &now.format("%Y%m%d-%H%M%S-%3f").to_string(), &body)
}

// ---------------------------------------------------------------------------------------------------
// Redaction scanners
// ---------------------------------------------------------------------------------------------------

/// Keys whose value is secret or private. A key matches after a non-alphanumeric char (so `access_token`
/// matches `token`) and needs `=` or `:` after it (so `token_type` and `tokens` stay readable).
const SENSITIVE_KEYS: &[&str] = &[
    "authorization",
    "token",
    "password",
    "passwd",
    "secret",
    "ticket",
    "api_key",
    "apikey",
    "backup_code",
    "backup_codes",
    "recovery_code",
    "mfa_code",
    "totp",
    "otp",
    "cookie",
    "content",
    "body",
];

fn is_value_stop(c: char) -> bool {
    c.is_whitespace() || matches!(c, '&' | ',' | ';' | ')' | '}' | ']' | '"' | '\'')
}

/// `otpauth://...` URIs carry the TOTP secret; they run to the next whitespace or quote.
fn redact_otpauth(input: &str) -> String {
    const MARKER: &str = "otpauth://";
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut last = 0;
    let mut from = 0;
    while let Some(pos) = lower[from..].find(MARKER) {
        let start = from + pos;
        let end = input[start..]
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
            .map_or(input.len(), |ix| start + ix);
        out.push_str(&input[last..start]);
        out.push_str("otpauth://[redacted]");
        last = end;
        from = end;
    }
    out.push_str(&input[last..]);
    out
}

/// `Bearer <token>` (HTTP authorization scheme), case-insensitive.
fn redact_bearer(input: &str) -> String {
    const MARKER: &str = "bearer ";
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut last = 0;
    let mut from = 0;
    while let Some(pos) = lower[from..].find(MARKER) {
        let start = from + pos;
        let value_start = start + MARKER.len();
        let boundary_ok = input[..start].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
        let value_end = input[value_start..].find(is_value_stop).map_or(input.len(), |ix| value_start + ix);
        from = value_start;
        if !boundary_ok || value_end == value_start {
            continue;
        }
        out.push_str(&input[last..value_start]);
        out.push_str("***");
        last = value_end;
        from = value_end;
    }
    out.push_str(&input[last..]);
    out
}

/// `key=value`, `key: value`, `key="value with spaces"` and JSON `"key":"value"` for [`SENSITIVE_KEYS`].
fn redact_keyed_values(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut last = 0;
    let mut i = 0;
    while i < input.len() {
        if !input.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let boundary_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let key = if boundary_ok {
            SENSITIVE_KEYS.iter().find(|key| lower[i..].starts_with(**key))
        } else {
            None
        };
        let Some(key) = key else {
            i += 1;
            continue;
        };
        let mut j = i + key.len();
        // Optional closing quote of a JSON key, then spaces, then the delimiter.
        if matches!(bytes.get(j), Some(b'"' | b'\'')) {
            j += 1;
        }
        while matches!(bytes.get(j), Some(b' ' | b'\t')) {
            j += 1;
        }
        if !matches!(bytes.get(j), Some(b'=' | b':')) {
            i += key.len();
            continue;
        }
        j += 1;
        while matches!(bytes.get(j), Some(b' ' | b'\t')) {
            j += 1;
        }
        let (value_start, value_end) = match bytes.get(j) {
            Some(&quote @ (b'"' | b'\'')) => {
                let start = j + 1;
                let end = input[start..]
                    .find(|c: char| c == quote as char || c == '\n')
                    .map_or(input.len(), |ix| start + ix);
                (start, end)
            }
            Some(_) if *key == "authorization" => {
                let end = input[j..].find('\n').map_or(input.len(), |ix| j + ix);
                (j, end)
            }
            Some(_) => {
                let end = input[j..].find(is_value_stop).map_or(input.len(), |ix| j + ix);
                (j, end)
            }
            None => (j, j),
        };
        if value_end <= value_start || &input[value_start..value_end] == "***" {
            i = j.max(i + key.len());
            continue;
        }
        out.push_str(&input[last..value_start]);
        out.push_str("***");
        last = value_end;
        i = value_end;
    }
    out.push_str(&input[last..]);
    out
}

/// `C:\Users\<name>\...` (also `/Users/<name>/` and the doubled backslashes of Debug strings).
fn redact_user_paths(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut last = 0;
    let mut from = 0;
    while from < input.len() {
        let hit = ["\\users\\", "/users/"]
            .iter()
            .filter_map(|marker| lower[from..].find(marker).map(|pos| (from + pos, marker.len())))
            .min_by_key(|(pos, _)| *pos);
        let Some((pos, marker_len)) = hit else {
            break;
        };
        let mut name_start = pos + marker_len;
        while input[name_start..].starts_with('\\') {
            name_start += 1;
        }
        let name_end = input[name_start..]
            .find(|c: char| matches!(c, '\\' | '/' | '"' | '\'') || c.is_whitespace())
            .map_or(input.len(), |ix| name_start + ix);
        from = name_end.max(pos + marker_len);
        let name = &input[name_start..name_end];
        if name.is_empty() || name == "***" || matches!(name.to_ascii_lowercase().as_str(), "public" | "default") {
            continue;
        }
        out.push_str(&input[last..name_start]);
        out.push_str("***");
        last = name_end;
    }
    out.push_str(&input[last..]);
    out
}

fn is_email_local(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

fn is_email_domain(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-')
}

fn redact_emails(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut copied = 0;
    let mut k = 0;
    while k < chars.len() {
        if chars[k] != '@' {
            k += 1;
            continue;
        }
        let mut start = k;
        while start > copied && is_email_local(chars[start - 1]) {
            start -= 1;
        }
        let mut end = k + 1;
        while end < chars.len() && is_email_domain(chars[end]) {
            end += 1;
        }
        while end > k + 1 && matches!(chars[end - 1], '.' | '-') {
            end -= 1;
        }
        let domain: String = chars[k + 1..end].iter().collect();
        let tld_ok = domain
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()));
        if start == k || !domain.contains('.') || !tld_ok {
            k += 1;
            continue;
        }
        out.extend(chars[copied..start].iter());
        out.push_str("[email]");
        copied = end;
        k = end;
    }
    out.extend(chars[copied..].iter());
    out
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | ':')
}

/// Token-shaped words: `flx_` tokens, JWTs, three-part tokens, long random blobs, backup codes and IPs.
fn redact_words(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut word = String::new();
    for c in input.chars() {
        if is_word_char(c) {
            word.push(c);
            continue;
        }
        flush_word(&mut out, &mut word);
        out.push(c);
    }
    flush_word(&mut out, &mut word);
    out
}

fn flush_word(out: &mut String, word: &mut String) {
    if word.is_empty() {
        return;
    }
    // Trailing punctuation belongs to the sentence, not to the word.
    let trimmed_len = word.trim_end_matches(['.', ':', '-']).len();
    let (core, tail) = word.split_at(trimmed_len);
    match classify_word(core) {
        Some(replacement) => out.push_str(replacement),
        None => out.push_str(core),
    }
    out.push_str(tail);
    word.clear();
}

fn classify_word(word: &str) -> Option<&'static str> {
    if word.len() < 4 {
        return None;
    }
    if is_ip_address(word) {
        return Some("[ip]");
    }
    if is_secret_token(word) || is_backup_code(word) {
        return Some("***");
    }
    None
}

fn is_base64url(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn is_secret_token(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    if lower.starts_with("flx_") && word.len() >= 12 {
        return true;
    }
    let dots = word.matches('.').count();
    if word.starts_with("eyJ") && dots >= 2 {
        return true;
    }
    if dots == 2 {
        let parts: Vec<&str> = word.split('.').collect();
        if parts.iter().all(|part| is_base64url(part)) && parts[0].len() >= 20 && parts[1].len() >= 4 && parts[2].len() >= 20 {
            return true;
        }
    }
    // A long random-looking run (API keys, hashes, session ids): digits and letters, no separators.
    word.len() >= 40
        && is_base64url(word)
        && word.chars().any(|c| c.is_ascii_digit())
        && word.chars().any(|c| c.is_ascii_alphabetic())
}

/// Two groups of four letters/digits joined by a dash, at least one digit (`ab12-cd34`).
fn is_backup_code(word: &str) -> bool {
    let Some((left, right)) = word.split_once('-') else {
        return false;
    };
    left.len() == 4
        && right.len() == 4
        && left.chars().chain(right.chars()).all(|c| c.is_ascii_alphanumeric())
        && left.chars().chain(right.chars()).any(|c| c.is_ascii_digit())
}

fn is_ip_address(word: &str) -> bool {
    // `1.2.3.4` or `1.2.3.4:443`.
    let host = match word.split_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) && !port.contains(':') => host,
        _ => word,
    };
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n <= 255))
    {
        return true;
    }
    is_ipv6_address(word)
}

fn is_ipv6_address(word: &str) -> bool {
    let colons = word.matches(':').count();
    if colons < 2 || word.len() < 3 || !word.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
        return false;
    }
    if !word.split(':').all(|group| group.len() <= 4) {
        return false;
    }
    if word.contains("::") {
        // `std::fmt` style paths are not hex-only, but `dead::beef` would be: require a digit.
        return word.chars().any(|c| c.is_ascii_digit());
    }
    colons >= 5
}
