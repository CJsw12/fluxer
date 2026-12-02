"""Parallel lane resource table and helpers for Parity Lab and Director orchestration.

Lane 0 is the default legacy environment (100% backward-compatible):
  - worktree: main repository (`E:/orca/projects/fluxer`, branch `desktop-rs`)
  - target: `<main_repo>/target/fc-root`
  - Rust session dir: `%APPDATA%/fluxer_client` (IPC: `instance.ipc`)
  - Official CDP port: 9334 (or `env.json` official_cdp_port), default user-data-dir
  - Accounts: Rust = tester1, Official = tester2

Lane N (1, 2, ...) isolates every mutable resource:
  - worktree: `<main_repo>/../fluxer-lane<N>` (branch `lane<N>`)
  - target: `<main_repo>/target/fc-lane<N>`
  - Rust localappdata: `<base_localappdata>-lane<N>`
  - Rust session dir: `<rust_localappdata>/session` (env `FLUXER_SESSION_DIR`, IPC: `instance.ipc`)
  - Official user-data-dir: `<base_localappdata>/../fluxer_official_lane<N>`
  - Official CDP port: `base_cdp_port + N` (9335, 9336, ...)
  - Accounts: lane 1 = (tester3, tester5), lane 2 = (tester4, tester6),
              lane N>=3 = (tester{2*N+1}, tester{2*N+2})
  - Offscreen window position so lanes 1..N never cover the user's desktop.

Usage:
    python -I tools/parity_lab/lanes.py [--lane N] [--json]
    python -I tools/parity_lab/lanes.py --selftest
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from collections.abc import Mapping
from dataclasses import asdict, dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
CURRENT_REPO = HERE.parents[1]
DEFAULT_BASE_CDP_PORT = 9334
LANE_DIR_RE = re.compile(r"^(?P<base>.+)-lane(?P<num>\d+)$", re.IGNORECASE)

# Explicit mapping for lanes 0..2 matching the project specification.
LANE_ACCOUNTS: dict[int, tuple[str, str]] = {
    0: ("tester1", "tester2"),
    1: ("tester3", "tester5"),
    2: ("tester4", "tester6"),
}


def find_main_repo(start: Path | None = None) -> Path:
    """Returns the main repository root even when invoked from a `fluxer-lane<N>` worktree."""
    root = (start or CURRENT_REPO).resolve()
    m = LANE_DIR_RE.match(root.name)
    if m:
        candidate = root.parent / m.group("base")
        if candidate.is_dir():
            return candidate
    try:
        r = subprocess.run(
            ["git", "rev-parse", "--git-common-dir"],
            cwd=root,
            capture_output=True,
            text=True,
            timeout=5,
        )
        if r.returncode == 0 and r.stdout.strip():
            common = Path(r.stdout.strip())
            if not common.is_absolute():
                common = (root / common).resolve()
            else:
                common = common.resolve()
            if common.name == ".git":
                return common.parent
    except OSError:
        pass
    return root


MAIN_REPO = find_main_repo()


def resolve_lane(explicit: int | str | None = None, environ: Mapping[str, str] | None = None) -> int:
    """Resolves the lane number from explicit CLI arg or FLUXER_LANE env var (default 0)."""
    raw = explicit
    if raw is None:
        env_map = os.environ if environ is None else environ
        raw = env_map.get("FLUXER_LANE", "0")
    if isinstance(raw, str):
        raw = raw.strip()
        if not raw:
            return 0
    try:
        lane = int(raw)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"invalid lane {raw!r}: must be a non-negative integer") from exc
    if lane < 0 or lane > 32:
        raise ValueError(f"invalid lane {lane}: must be in 0..32")
    return lane


def accounts_for_lane(lane: int) -> tuple[str, str]:
    """Returns (rust_account, official_account) for the lane."""
    if lane in LANE_ACCOUNTS:
        return LANE_ACCOUNTS[lane]
    return (f"tester{2 * lane + 1}", f"tester{2 * lane + 2}")


def default_base_localappdata(main_repo: Path = MAIN_REPO) -> Path:
    return main_repo.parent / "Logs" / "fluxer_test_profile"


def default_appdata(environ: Mapping[str, str] | None = None) -> Path:
    env_map = os.environ if environ is None else environ
    return Path(env_map.get("APPDATA", ""))


def sccache_path() -> str | None:
    """Returns sccache executable path when available and not disabled via FLUXER_DISABLE_SCCACHE=1."""
    if os.environ.get("FLUXER_DISABLE_SCCACHE") == "1":
        return None
    return shutil.which("sccache")


def ensure_sccache_server(sc: str) -> bool:
    """Starts the shared sccache daemon detached from the current job so parallel builds do not kill it on exit."""
    try:
        chk = subprocess.run([sc, "--show-stats"], capture_output=True, timeout=3)
        if chk.returncode == 0:
            return True
    except (OSError, subprocess.TimeoutExpired):
        pass
    flags = 0
    if os.name == "nt":
        flags = (
            getattr(subprocess, "DETACHED_PROCESS", 0)
            | getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
            | getattr(subprocess, "CREATE_BREAKAWAY_FROM_JOB", 0)
        )
    try:
        subprocess.run(
            [sc, "--start-server"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            creationflags=flags,
            timeout=10,
        )
        return True
    except (OSError, subprocess.TimeoutExpired):
        return False


def cargo_env(
    lane: int | None = None,
    base: Mapping[str, str] | None = None,
    *,
    main_repo: Path = MAIN_REPO,
) -> dict[str, str]:
    """Builds Cargo environment with lane-specific CARGO_TARGET_DIR and shared sccache if installed."""
    spec = get_lane(lane, main_repo=main_repo, environ=base)
    env = dict(os.environ if base is None else base)
    env["CARGO_TARGET_DIR"] = str(spec.target_dir)
    if not env.get("RUSTC_WRAPPER"):
        sc = sccache_path()
        if sc and ensure_sccache_server(sc):
            env["RUSTC_WRAPPER"] = sc
    return env


# Incremental compilation caches grow without bound (fc-root reached 67 GB on 2026-12-02); above this
# total the next build removes them (only the local crates are recompiled from scratch afterwards).
INCREMENTAL_LIMIT_BYTES = 20 * 1024**3


def incremental_dirs(target_dir: Path) -> list[Path]:
    """`<target>/<profile>/incremental` and `<target>/<triple>/<profile>/incremental` directories."""
    found: list[Path] = []
    for pattern in ("*/incremental", "*/*/incremental"):
        found.extend(path for path in target_dir.glob(pattern) if path.is_dir())
    return found


def dir_size(path: Path, stop_above: int | None = None) -> int:
    """Total file size under `path`; stops early once the sum exceeds `stop_above`."""
    total = 0
    stack = [path]
    while stack:
        try:
            with os.scandir(stack.pop()) as entries:
                for entry in entries:
                    try:
                        if entry.is_dir(follow_symlinks=False):
                            stack.append(Path(entry.path))
                        else:
                            total += entry.stat(follow_symlinks=False).st_size
                    except OSError:
                        continue
        except OSError:
            continue
        if stop_above is not None and total > stop_above:
            return total
    return total


def cargo_target_busy(target_dir: Path) -> bool:
    """True when a cargo process holds a build lock in this target (build/check/test hold the lock files for the whole run).

    Tries to lock byte 0 of every `<target>/**/.cargo-*lock` (`.cargo-lock`, and `.cargo-build-lock` /
    `.cargo-artifact-lock` of newer cargo) without blocking; a lock held by cargo (LockFileEx over the
    whole file, shared or exclusive) makes that fail. Unreadable lock files count as busy to stay on the safe side.
    """
    locks = [*target_dir.glob("*/.cargo-*lock"), *target_dir.glob("*/*/.cargo-*lock")]
    for lock in locks:
        try:
            fd = os.open(str(lock), os.O_RDWR)
        except OSError:
            return True
        try:
            if sys.platform == "win32":
                import msvcrt  # noqa: PLC0415

                try:
                    msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
                except OSError:
                    return True
                msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
            else:
                import fcntl  # noqa: PLC0415

                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except OSError:
                    return True
                fcntl.flock(fd, fcntl.LOCK_UN)
        finally:
            os.close(fd)
    return False


def prune_incremental(target_dir: Path, limit: int = INCREMENTAL_LIMIT_BYTES, log=print) -> int:
    """Deletes the incremental caches of `target_dir` when they exceed `limit` bytes and no cargo uses it.

    Returns the number of bytes removed (0 when under the limit, busy, or nothing to remove) and logs one line.
    """
    dirs = incremental_dirs(target_dir)
    total = 0
    for path in dirs:
        total += dir_size(path, stop_above=limit - total)
        if total > limit:
            break
    if total <= limit:
        return 0
    if cargo_target_busy(target_dir):
        log(f"lanes: incremental caches under {target_dir} exceed {limit / 1024**3:.0f} GB but cargo is using this target; not deleting")
        return 0
    freed = 0
    for path in dirs:
        size = dir_size(path)
        shutil.rmtree(path, ignore_errors=True)
        if not path.exists():
            freed += size
    log(f"lanes: deleted incremental caches under {target_dir} (>{limit / 1024**3:.0f} GB, freed {freed / 1024**3:.1f} GB)")
    return freed


@dataclass(frozen=True)
class LaneSpec:
    lane: int
    main_repo: Path
    worktree: Path
    branch: str
    target_dir: Path
    dist_dir: Path
    cdp_port: int
    rust_account: str
    official_account: str
    rust_localappdata: Path
    rust_session_dir: Path
    ipc_path: Path
    official_user_data_dir: Path | None
    offscreen: bool
    window_pos: str | None

    @property
    def debug_exe(self) -> Path:
        return self.target_dir / "debug" / "fluxer_client.exe"

    @property
    def dist_exe(self) -> Path:
        return self.dist_dir / "fluxer_client.exe"

    def to_dict(self) -> dict:
        d = asdict(self)
        for k, v in list(d.items()):
            if isinstance(v, Path):
                d[k] = str(v)
        return d


def get_lane(
    explicit: int | str | None = None,
    *,
    base_cdp_port: int = DEFAULT_BASE_CDP_PORT,
    base_localappdata: Path | None = None,
    main_repo: Path = MAIN_REPO,
    environ: Mapping[str, str] | None = None,
) -> LaneSpec:
    lane = resolve_lane(explicit, environ)
    base_lap = (base_localappdata or default_base_localappdata(main_repo)).resolve()
    rust_acc, off_acc = accounts_for_lane(lane)
    if lane == 0:
        worktree = main_repo
        branch = "desktop-rs"
        target_dir = main_repo / "target" / "fc-root"
        dist_dir = main_repo / "dist" / "fluxer_client"
        rust_lap = base_lap
        rust_session = default_appdata(environ) / "fluxer_client"
        off_data_dir = None
        offscreen = False
        window_pos = None
    else:
        worktree = main_repo.parent / f"{main_repo.name}-lane{lane}"
        branch = f"lane{lane}"
        target_dir = main_repo / "target" / f"fc-lane{lane}"
        dist_dir = worktree / "dist" / "fluxer_client"
        rust_lap = base_lap.with_name(f"{base_lap.name}-lane{lane}")
        rust_session = rust_lap / "session"
        off_data_dir = base_lap.parent / f"fluxer_official_lane{lane}"
        offscreen = True
        window_pos = f"{-2400 - (lane - 1) * 1400},0"
    return LaneSpec(
        lane=lane,
        main_repo=main_repo,
        worktree=worktree,
        branch=branch,
        target_dir=target_dir,
        dist_dir=dist_dir,
        cdp_port=base_cdp_port + lane,
        rust_account=rust_acc,
        official_account=off_acc,
        rust_localappdata=rust_lap,
        rust_session_dir=rust_session,
        ipc_path=rust_session / "instance.ipc",
        official_user_data_dir=off_data_dir,
        offscreen=offscreen,
        window_pos=window_pos,
    )


def ensure_worktree(lane: int, base_ref: str = "desktop-rs", main_repo: Path = MAIN_REPO) -> Path:
    """Creates the git worktree `<main_repo>/../fluxer-lane<N>` on branch `lane<N>` if missing."""
    spec = get_lane(lane, main_repo=main_repo)
    if lane == 0 or spec.worktree.is_dir():
        return spec.worktree
    # Check if branch already exists
    chk = subprocess.run(
        ["git", "show-ref", "--verify", "--quiet", f"refs/heads/{spec.branch}"],
        cwd=main_repo,
        capture_output=True,
    )
    if chk.returncode == 0:
        cmd = ["git", "worktree", "add", str(spec.worktree), spec.branch]
    else:
        cmd = ["git", "worktree", "add", "-b", spec.branch, str(spec.worktree), base_ref]
    r = subprocess.run(cmd, cwd=main_repo, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if r.returncode != 0:
        raise RuntimeError(f"git worktree add failed: {r.stderr.strip() or r.stdout.strip()}")
    return spec.worktree


def add_lane_arg(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        "--lane",
        type=int,
        default=None,
        metavar="N",
        help="parallel lane index (default: $FLUXER_LANE or 0)",
    )


def selftest() -> None:
    assert resolve_lane(None, {}) == 0
    assert resolve_lane(None, {"FLUXER_LANE": "2"}) == 2
    assert resolve_lane(1, {"FLUXER_LANE": "2"}) == 1
    for bad in (-1, "abc", 99):
        try:
            resolve_lane(bad, {})
        except ValueError:
            pass
        else:
            raise AssertionError(f"expected ValueError for {bad!r}")

    fake_repo = Path("E:/orca/projects/fluxer")
    fake_lap = Path("E:/orca/projects/Logs/fluxer_test_profile")
    fake_env = {"APPDATA": "C:/Users/test/AppData/Roaming"}

    l0 = get_lane(0, base_localappdata=fake_lap, main_repo=fake_repo, environ=fake_env)
    l1 = get_lane(1, base_localappdata=fake_lap, main_repo=fake_repo, environ=fake_env)
    l2 = get_lane(2, base_localappdata=fake_lap, main_repo=fake_repo, environ=fake_env)

    assert l0.worktree == fake_repo and l0.branch == "desktop-rs"
    assert l0.target_dir == fake_repo / "target" / "fc-root"
    assert l0.cdp_port == 9334 and l0.rust_account == "tester1" and l0.official_account == "tester2"
    assert l0.official_user_data_dir is None and not l0.offscreen
    assert l0.ipc_path == Path("C:/Users/test/AppData/Roaming/fluxer_client/instance.ipc")

    assert l1.worktree == Path("E:/orca/projects/fluxer-lane1") and l1.branch == "lane1"
    assert l1.target_dir == fake_repo / "target" / "fc-lane1"
    assert l1.cdp_port == 9335 and l1.rust_account == "tester3" and l1.official_account == "tester5"
    assert l1.rust_localappdata == Path("E:/orca/projects/Logs/fluxer_test_profile-lane1")
    assert l1.rust_session_dir == l1.rust_localappdata / "session"
    assert l1.ipc_path == l1.rust_session_dir / "instance.ipc"
    assert l1.official_user_data_dir == Path("E:/orca/projects/Logs/fluxer_official_lane1")
    assert l1.offscreen and l1.window_pos is not None

    assert l2.worktree == Path("E:/orca/projects/fluxer-lane2") and l2.branch == "lane2"
    assert l2.target_dir == fake_repo / "target" / "fc-lane2"
    assert l2.cdp_port == 9336 and l2.rust_account == "tester4" and l2.official_account == "tester6"
    assert l1.ipc_path != l2.ipc_path and l1.official_user_data_dir != l2.official_user_data_dir
    assert l1.window_pos != l2.window_pos

    import tempfile  # noqa: PLC0415

    with tempfile.TemporaryDirectory() as td:
        target = Path(td) / "fc-test"
        for rel, size in (("debug/incremental/a/blob", 700), ("x86_64-pc-windows-msvc/release/incremental/b/blob", 500), ("debug/deps/keep", 900)):
            blob = target / rel
            blob.parent.mkdir(parents=True)
            blob.write_bytes(b"x" * size)
        assert len(incremental_dirs(target)) == 2
        lines: list[str] = []
        assert prune_incremental(target, limit=2000, log=lines.append) == 0 and not lines, lines  # 1200 B <= limit
        (target / "debug" / ".cargo-lock").write_bytes(b"")
        if sys.platform == "win32":
            import msvcrt  # noqa: PLC0415

            holder = os.open(str(target / "debug" / ".cargo-lock"), os.O_RDWR)
            msvcrt.locking(holder, msvcrt.LK_NBLCK, 1)
            try:
                assert cargo_target_busy(target)
                assert prune_incremental(target, limit=1000, log=lines.append) == 0 and "cargo is using" in lines[-1], lines
                assert (target / "debug" / "incremental" / "a" / "blob").is_file()
            finally:
                msvcrt.locking(holder, msvcrt.LK_UNLCK, 1)
                os.close(holder)
        assert not cargo_target_busy(target)
        assert prune_incremental(target, limit=1000, log=lines.append) == 1200 and "deleted incremental" in lines[-1], lines
        assert not incremental_dirs(target) and (target / "debug" / "deps" / "keep").is_file()

    print("lanes.py selftest ok")


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    p = argparse.ArgumentParser(prog="lanes.py", description="Inspect parallel lane resources.")
    add_lane_arg(p)
    p.add_argument("--json", action="store_true")
    p.add_argument("--all", action="store_true", help="print lanes 0, 1, 2")
    p.add_argument("--selftest", action="store_true")
    args = p.parse_args(argv)
    if args.selftest:
        selftest()
        return 0
    specs = [get_lane(i) for i in (0, 1, 2)] if args.all else [get_lane(args.lane)]
    if args.json:
        print(json.dumps([s.to_dict() for s in specs] if args.all else specs[0].to_dict(), ensure_ascii=False, indent=2))
        return 0
    for s in specs:
        print(
            f"lane={s.lane} branch={s.branch} worktree={s.worktree} target={s.target_dir} "
            f"cdp={s.cdp_port} accounts={s.rust_account}/{s.official_account} ipc={s.ipc_path}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
