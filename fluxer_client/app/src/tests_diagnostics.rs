//! core86: secret redaction, the problem report limits and the local crash log writer.

use std::path::Path;

use crate::diagnostics::{
    CRASH_LOGS_KEPT, REPORT_MAX_BYTES, ReportContext, build_info_line, build_problem_report, format_crash_log, read_log_tail,
    append_voice_worker_log, record_panic, redact_text, write_crash_log,
};
use crate::platform::{LOG_FILE_NAME, LOG_PREVIOUS_FILE_NAME};

const JWT: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dGVzdHNpZ25hdHVyZV9ub3RyZWFs";

fn assert_hidden(redacted: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!redacted.contains(secret), "{secret:?} still visible in {redacted:?}");
    }
}

#[test]
fn redacts_authorization_and_bearer_headers() {
    let out = redact_text("request failed Authorization: Bearer abc.def-SECRETVALUE next line\nok");
    assert_hidden(&out, &["SECRETVALUE"]);
    assert!(out.contains("Authorization: ***"), "{out}");
    assert!(out.contains("ok"), "context after the line is kept: {out}");
    let out = redact_text("sent bearer SECRETVALUE2, retrying");
    assert_hidden(&out, &["SECRETVALUE2"]);
    assert!(out.contains("retrying"), "{out}");
}

#[test]
fn redacts_keyed_tokens_passwords_and_json_values() {
    let out = redact_text("GET /x?token=TOKVAL123&page=2 password=hunter2 access_token: ACCVAL ticket=\"two words\"");
    assert_hidden(&out, &["TOKVAL123", "hunter2", "ACCVAL", "two words"]);
    assert!(out.contains("page=2"), "unrelated query values stay: {out}");
    let out = redact_text(r#"{"token":"JSONSECRET","user":"visible","password":"pw 1"}"#);
    assert_hidden(&out, &["JSONSECRET", "pw 1"]);
    assert!(out.contains("visible"), "{out}");
    // Similar words without a delimiter stay readable.
    let out = redact_text("token_type=access tokens=5 the password was wrong");
    assert!(out.contains("tokens=5") && out.contains("the password was wrong"), "{out}");
}

#[test]
fn redacts_jwt_flx_and_discord_shaped_tokens() {
    let flx = "flx_AbCdEf0123456789xyz";
    // Assembled at runtime so secret scanners do not flag the test source.
    let three = ["MTIzNDU2Nzg5MDEyMzQ1Njc4", "GAbCdE", "abcdefghijklmnopqrstuvwxyz0123"].join(".");
    let blob = "0123456789abcdef0123456789abcdef0123456789abcdef";
    let out = redact_text(&format!("a {JWT} b {flx} c {three} d {blob} e"));
    assert_hidden(&out, &[JWT, flx, &three, blob]);
    assert!(out.starts_with("a ") && out.ends_with(" e"), "{out}");
}

#[test]
fn redacts_otpauth_uris_and_backup_code_shapes() {
    let out = redact_text("uri=otpauth://totp/Fluxer:me?secret=JBSWY3DPEHPK3PXP&issuer=Fluxer done");
    assert_hidden(&out, &["JBSWY3DPEHPK3PXP", "totp/Fluxer"]);
    assert!(out.contains("done"), "{out}");
    let out = redact_text("codes: ab12-cd34 and wxyz-1234 but peer-info stays");
    assert_hidden(&out, &["ab12-cd34", "wxyz-1234"]);
    assert!(out.contains("peer-info"), "{out}");
}

#[test]
fn redacts_emails_ips_and_user_paths() {
    let out = redact_text(r#"login mail=me.name+tag@example.co.kr ip 203.0.113.77:443 v6 2001:db8::1 path C:\Users\RealName\AppData\x "C:\\Users\\Other Person\\y""#);
    assert_hidden(&out, &["me.name", "example.co.kr", "203.0.113.77", "2001:db8", "RealName"]);
    assert!(out.contains("[email]") || out.contains("mail=***"), "{out}");
    assert!(out.contains(r"C:\Users\***\AppData"), "{out}");
    assert!(!out.contains("Other"), "{out}");
    // Timestamps, versions and Rust paths are not addresses.
    let plain = "2026-12-02 12:34:56.789 INFO fluxer_client_app::backend: connected v0.1.5 attempt=3";
    assert_eq!(redact_text(plain), plain);
}

#[test]
fn redacts_message_bodies_in_debug_fields() {
    let out = redact_text(r#"event=MESSAGE_CREATE content="meet me at 5pm, my number is 010-1234-5678" channel=1"#);
    assert_hidden(&out, &["meet me", "010-1234"]);
    assert!(out.contains("channel=1"), "{out}");
}

#[test]
fn problem_report_has_build_info_state_and_no_secrets_in_the_log_tail() {
    let dir = tempfile::tempdir().expect("temp dir");
    let secrets = ["TOKVAL123", "hunter2", "me@example.com", "198.51.100.9", "SECRETBEARER"];
    let mut log = String::from("2026-12-02 10:00:00.000 INFO app: start\n");
    log.push_str("2026-12-02 10:00:01.000 WARN http: GET https://x/api?token=TOKVAL123 failed password=hunter2\n");
    log.push_str("2026-12-02 10:00:02.000 ERROR login: mail me@example.com from 198.51.100.9 Authorization: Bearer SECRETBEARER\n");
    std::fs::write(dir.path().join(LOG_FILE_NAME), &log).expect("write log");
    std::fs::write(dir.path().join(LOG_PREVIOUS_FILE_NAME), "2026-12-01 09:00:00.000 INFO app: previous session\n").expect("write prev");

    let ctx = ReportContext::sample();
    let report = build_problem_report(&ctx, dir.path());
    assert!(report.contains("Fluxer 9.9.9 (abc123def)"), "{report}");
    assert!(report.contains("windows x86_64"), "{report}");
    assert!(report.contains("Gateway: Ready") && report.contains("Voice: Disconnected"), "{report}");
    assert!(report.contains("previous session") && report.contains("app: start"), "{report}");
    assert!(report.contains("Crash logs: 0"), "{report}");
    assert_hidden(&report, &secrets);
    assert_eq!(build_info_line(&ctx), "Fluxer 9.9.9 (abc123def) · windows x86_64");
}

#[test]
fn problem_report_is_capped_and_keeps_the_newest_lines() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut current = String::new();
    for n in 0..4000 {
        current.push_str(&format!("2026-12-02 10:00:00.000 INFO app: current line {n:05} padding padding padding\n"));
    }
    let mut previous = String::new();
    for n in 0..4000 {
        previous.push_str(&format!("2026-12-01 10:00:00.000 INFO app: previous line {n:05} padding padding padding\n"));
    }
    std::fs::write(dir.path().join(LOG_FILE_NAME), &current).expect("write log");
    std::fs::write(dir.path().join(LOG_PREVIOUS_FILE_NAME), &previous).expect("write prev");
    // Crash logs add to the budget too.
    write_crash_log(dir.path(), "20261202-100000-000", &"crash line\n".repeat(4000)).expect("crash log");

    let report = build_problem_report(&ReportContext::sample(), dir.path());
    assert!(report.len() <= REPORT_MAX_BYTES, "report is {} bytes", report.len());
    assert!(report.contains("current line 03999"), "newest log line is present");
    assert!(!report.contains("current line 00000"), "the oldest lines are cut");
    assert!(report.contains("Crash logs: 1") && report.contains("--- Latest crash log (excerpt) ---"), "{report}");
    assert!(report.matches("crash line").count() <= 30, "the crash excerpt is limited to 30 lines");
}

#[test]
fn voice_worker_log_rotates_and_report_scrubs_both_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let current = dir.path().join("voice_worker.log");
    let previous = dir.path().join("voice_worker.prev.log");
    let full = "old padding\n".repeat(256 * 1024 / 12) + "token=PRIVATE_ROTATED latest old event\n";
    std::fs::write(&current, &full).expect("seed full worker log");
    append_voice_worker_log(dir.path(), "password=PRIVATE_NEW connected").expect("record worker event");
    assert_eq!(std::fs::metadata(&previous).unwrap().len(), full.len() as u64);
    let report = build_problem_report(&ReportContext::sample(), dir.path());
    assert!(report.contains("--- voice_worker.log (tail) ---"));
    assert!(report.contains("latest old event") && report.contains("connected"));
    assert_hidden(&report, &["PRIVATE_ROTATED", "PRIVATE_NEW"]);
}

#[test]
fn read_log_tail_cuts_at_a_line_boundary() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("t.log");
    std::fs::write(&path, "first line\nsecond line\nthird line\n").expect("write");
    assert_eq!(read_log_tail(&path, 1000), "first line\nsecond line\nthird line\n");
    let tail = read_log_tail(&path, 15);
    assert_eq!(tail, "third line\n", "the partial `line` fragment is dropped");
    assert_eq!(read_log_tail(&dir.path().join("missing.log"), 100), "");
}

#[test]
fn crash_log_writer_records_redacted_details_and_keeps_five_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut last = Path::new("").to_path_buf();
    for n in 0..8 {
        let body = format_crash_log(
            "2026-12-02 10:00:00.000",
            "main",
            "src/x.rs:1",
            "boom password=hunter2 for me@example.com",
            &format!("frame {n} at C:\\Users\\RealName\\src\\x.rs"),
        );
        last = write_crash_log(dir.path(), &format!("20261202-10000{n}-000"), &body).expect("crash log");
    }
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), CRASH_LOGS_KEPT, "{names:?}");
    assert!(!names.iter().any(|name| name.contains("100000")), "the oldest files are deleted: {names:?}");
    let text = std::fs::read_to_string(&last).expect("read newest");
    assert!(text.contains("Thread: main") && text.contains("Location: src/x.rs:1") && text.contains("Backtrace:"), "{text}");
    assert!(text.contains("boom"), "the message is kept: {text}");
    assert_hidden(&text, &["hunter2", "me@example.com", "RealName"]);

    // The hook body (`record_panic`) writes a real backtrace into a crash log with the same shape.
    let path = record_panic(dir.path(), "worker", "a.rs:2", "called `Option::unwrap()` on a `None` value").expect("record panic");
    let name = path.file_name().and_then(|n| n.to_str()).expect("name");
    assert!(name.starts_with("crash-") && name.ends_with(".log"), "{name}");
    let text = std::fs::read_to_string(&path).expect("read panic log");
    assert!(text.contains("Thread: worker") && text.contains("Option::unwrap()"), "{text}");
    assert_eq!(std::fs::read_dir(dir.path()).expect("read dir").count(), CRASH_LOGS_KEPT);
    // The newest crash log is the one the report quotes.
    let report = build_problem_report(&ReportContext::sample(), dir.path());
    assert!(report.contains("Thread: worker"), "{report}");
}

#[gpui_kit::test]
fn advanced_tab_report_issue_button_copies_the_report_and_shows_the_copied_toast(cx: &mut gpui_kit::TestAppContext) {
    use crate::tests::{backend_with_fixture, draw, focus_composer, open_client, runtime};

    let rt = runtime();
    let (backend, events) = backend_with_fixture(&rt);
    let (view, cx) = open_client(cx, backend, events);

    focus_composer(&view, cx);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    draw(cx);
    let tab = cx.debug_bounds("settings-tab-advanced").expect("advanced tab drawn");
    cx.simulate_click(tab.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    draw(cx);

    // The section sits below the fold of the test window, so the click handler's body is called directly.
    assert!(cx.debug_bounds("settings-report-problem").is_some(), "report issue button drawn");
    view.update(cx, |v, cx| v.copy_problem_report(cx));
    cx.run_until_parked();
    draw(cx);

    let copied = cx.read_from_clipboard().and_then(|item| item.text()).expect("report copied");
    assert!(copied.starts_with("Fluxer problem report"), "{copied}");
    assert!(copied.contains("Gateway:") && copied.contains("Build: Fluxer "), "{copied}");
    assert!(copied.len() <= REPORT_MAX_BYTES);
    assert_eq!(view.read_with(cx, |v, _| v.toast.as_ref().map(|t| t.to_string())).as_deref(), Some("Copied"));
}
