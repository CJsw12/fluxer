"""Seed the shots cache for a baseline commit without touching the shared checkout.

The commit's client sources are exported with `git archive` into target/seed-wt (a separate directory,
no git state shared with the working tree), built with the shared target/fc-root (parity profile), launched through the configured dist exe and captured with
shot_regress.py --seed-sha. The shared working tree is never stashed or reset; only the mtimes of the
files that differ from the baseline are bumped afterwards so cargo cannot mistake the baseline
artifacts for a fresh build of the working tree.
"""

import argparse
import os
import shutil
import subprocess
import sys
import tarfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
from shots_cache import SOURCE_PATHS  # noqa: E402

TARGET = ROOT / "target" / "fc-root"
WT_ROOT = ROOT / "target" / "seed-wt"
DIST_EXE = ROOT / "dist" / "fluxer_client" / "fluxer_client.exe"
BUILD_TIMEOUT = 900
CAPTURE_TIMEOUT = 600


def git(*args, cwd=ROOT, check=True):
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True, encoding="utf-8",
                          errors="replace", timeout=300, check=check).stdout.strip()


def say(message):
    print(f"[seed {time.strftime('%H:%M:%S')}] {message}", flush=True)


def build_env():
    env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET))
    linker = "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER"
    if sys.platform == "win32" and not env.get(linker) and not shutil.which("rust-lld.exe"):
        lib = subprocess.run(["rustc", "--print", "target-libdir", "--target", "x86_64-pc-windows-msvc"],
                             capture_output=True, text=True, timeout=10)
        if lib.returncode == 0 and not (Path(lib.stdout.strip()).parent / "bin" / "rust-lld.exe").is_file():
            env[linker] = "link.exe"
    return env


def touch_changed(baseline):
    """Bump mtimes of files that differ from the baseline so the next cargo build recompiles them."""
    names = set(git("diff", "--name-only", baseline, check=False).splitlines())
    names |= set(git("ls-files", "--others", "--exclude-standard", check=False).splitlines())
    touched = 0
    for name in names:
        try:
            os.utime(ROOT / name, None)
            touched += 1
        except OSError:
            pass  # deleted files make cargo rebuild on their own
    return touched


def export_sources(sha, dest):
    """Export the source paths of a commit into dest (no checkout, no index, no shared git state)."""
    archive = dest.with_suffix(".tar")
    subprocess.run(["git", "archive", "--format=tar", "-o", str(archive), sha, "--", *SOURCE_PATHS],
                   cwd=ROOT, check=True, timeout=300)
    try:
        with tarfile.open(archive) as tar:
            tar.extractall(dest, filter="data")
    finally:
        archive.unlink(missing_ok=True)


def seed(sha, out):
    import rust_probe as rp  # noqa: PLC0415

    sha = git("rev-parse", "--verify", "--end-of-options", f"{sha}^{{commit}}")
    wt = WT_ROOT / sha[:12]
    started = time.monotonic()
    shutil.rmtree(wt, ignore_errors=True)
    WT_ROOT.mkdir(parents=True, exist_ok=True)
    try:
        say(f"exporting {sha[:12]} sources to {wt.relative_to(ROOT)}")
        export_sources(sha, wt)
        say("cargo build (parity profile, shared target/fc-root)")
        t_build = time.monotonic()
        built = subprocess.run(
            ["cargo", "build", "--profile", "parity", "-p", "fluxer_client_app", "--bin", "fluxer_client", "--jobs", "4"],
            cwd=wt / "fluxer_client", env=build_env(), capture_output=True, text=True, encoding="utf-8",
            errors="replace", timeout=BUILD_TIMEOUT, stdin=subprocess.DEVNULL)
        if built.returncode:
            out.mkdir(parents=True, exist_ok=True)
            (out / "seed-build.log").write_text(built.stderr, encoding="utf-8")
            lines = built.stderr.splitlines()
            errors = [ln for ln in lines if ln.startswith("error") or ln.lstrip().startswith("--> ")]
            say(f"FAIL baseline build (full stderr: {out / 'seed-build.log'}):\n"
                + "\n".join(errors[:20] + (["..."] if errors else []) + lines[-6:]))
            return 1
        build_s = time.monotonic() - t_build
        exe = TARGET / "parity" / "fluxer_client.exe"
        for image in ("fluxer_client.exe", "fluxer_voice_worker.exe"):
            subprocess.run(["taskkill", "/F", "/IM", image], capture_output=True)
        DIST_EXE.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(exe, DIST_EXE)
        say(f"built in {build_s:.0f}s; restarting client from the baseline build")
        restart = subprocess.run([sys.executable, "-I", str(HERE / "env.py"), "restart-client"], cwd=ROOT,
                                 capture_output=True, text=True, encoding="utf-8", errors="replace",
                                 timeout=240, stdin=subprocess.DEVNULL)
        if restart.returncode:
            say("FAIL restart-client:\n" + "\n".join((restart.stdout + restart.stderr).splitlines()[-6:]))
            return 1
        rp.wake_a11y()
        frame = rp.inspect_until(rp.markdown_ready, 15)
        if not rp.markdown_ready(frame):
            say("FAIL baseline client did not reach #markdown")
            return 1
        out.mkdir(parents=True, exist_ok=True)
        t_cap = time.monotonic()
        shots = subprocess.run(
            [sys.executable, "-I", str(HERE / "shot_regress.py"), "--out", str(out), "--seed-sha", sha],
            cwd=ROOT, capture_output=True, text=True, encoding="utf-8", errors="replace",
            timeout=CAPTURE_TIMEOUT, stdin=subprocess.DEVNULL)
        text = shots.stdout + shots.stderr
        (out / "seed-shots.log").write_text(text, encoding="utf-8")
        line = next((ln for ln in text.splitlines() if ln.startswith("SHOTS ")), "")
        if shots.returncode or not line.startswith("SHOTS SEEDED") or "capture failed" in line:
            say(f"FAIL baseline capture: {line or text.strip().splitlines()[-1:]}")
            return 1
        say(f"SEEDED {sha[:12]} in {time.monotonic() - started:.0f}s (build {build_s:.0f}s, capture {time.monotonic() - t_cap:.0f}s)")
        return 0
    finally:
        shutil.rmtree(wt, ignore_errors=True)
        say(f"bumped mtimes of {touch_changed(sha)} changed file(s) so the working tree rebuilds")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--sha", default="HEAD", metavar="REF", help="baseline commit to seed (default: HEAD)")
    p.add_argument("--out", type=Path, default=ROOT / "target" / "parity-tmp" / "shots_seed")
    args = p.parse_args()
    return seed(args.sha, args.out)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    raise SystemExit(main())
