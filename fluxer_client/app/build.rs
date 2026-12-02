//! Embeds the official Fluxer icon and a VERSIONINFO resource into the exe.
//!
//! `embed-resource` is already in the workspace lockfile (it is a build
//! dependency of gpui-pre), so no additional crate is introduced. The resource
//! file intentionally contains no RT_MANIFEST because gpui-pre already embeds
//! one; a second manifest fails the link with CVT1100.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/app.rc");
    println!("cargo:rerun-if-changed=assets/icon/icon.ico");

    embed_git_commit();
    embed_voice_worker();

    // GPUI element trees and debug frames can exceed the 1 MiB MSVC default main-thread stack.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=fluxer_client=/STACK:8388608");
    }

    // `manifest_required` makes a missing rc.exe a build error instead of
    // silently producing an exe without icon or version information.
    if let Err(err) = embed_resource::compile("assets/icon/app.rc", embed_resource::NONE).manifest_required() {
        panic!("could not embed the Windows resources: {err}");
    }
}

/// Exposes the short git commit as `FLUXER_BUILD_COMMIT` for the problem report; absent outside a checkout.
fn embed_git_commit() {
    use std::process::Command;

    fn git(args: &[&str]) -> Option<String> {
        let out = Command::new("git").args(args).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    // Re-run when HEAD or the checked-out branch ref moves (worktree-aware via `--git-path`).
    if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(&["rev-parse", "--git-path", &reference])
    {
        println!("cargo:rerun-if-changed={path}");
    }
    if let Some(commit) = git(&["rev-parse", "--short=9", "HEAD"]) {
        println!("cargo:rustc-env=FLUXER_BUILD_COMMIT={commit}");
    }
}

/// Embeds the voice worker named by `FLUXER_EMBED_VOICE_WORKER` (set by `scripts/package_fluxer_client.ps1
/// -IncludeVoiceWorker`) so a lone `fluxer_client.exe` can still start voice. Without the variable the
/// build has no embedded worker (`embedded_voice_worker` cfg off) and development behaviour is unchanged.
fn embed_voice_worker() {
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;

    println!("cargo:rustc-check-cfg=cfg(embedded_voice_worker)");
    println!("cargo:rerun-if-env-changed=FLUXER_EMBED_VOICE_WORKER");
    let Some(source) = std::env::var_os("FLUXER_EMBED_VOICE_WORKER").filter(|v| !v.is_empty()) else {
        return;
    };
    let source = PathBuf::from(source);
    println!("cargo:rerun-if-changed={}", source.display());
    let bytes = std::fs::read(&source)
        .unwrap_or_else(|err| panic!("could not read the voice worker to embed ({}): {err}", source.display()));
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out_dir.join("embedded_voice_worker.bin"), &bytes)
        .unwrap_or_else(|err| panic!("could not stage the embedded voice worker: {err}"));
    println!("cargo:rustc-cfg=embedded_voice_worker");
    println!("cargo:rustc-env=FLUXER_EMBEDDED_VOICE_WORKER_SHA256={digest}");
}
