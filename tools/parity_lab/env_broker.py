#!/usr/bin/env python3
"""Env broker: runs env.py actions on the interactive user desktop on behalf of sandboxed agents.

Agents running on a hidden desktop write a request JSON into target/parity-tmp/env-broker/requests/;
this broker (started at logon on the user desktop) runs `env.py <action>` itself, so GUI processes
appear on the user's visible desktop, and writes responses/<id>.json.

    python -I tools/parity_lab/env_broker.py            # loop (poll ~1 s)
    python -I tools/parity_lab/env_broker.py --once     # process pending requests and exit
    python -I tools/parity_lab/env_broker.py --install [--dry-run] | --uninstall | --status
    python -I tools/parity_lab/env_broker.py --selftest

Only the actions in ALLOWLIST run; args are limited to --json and --config <path>.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
CURRENT_REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
import lanes as _lanes  # noqa: E402

MAIN_REPO = _lanes.MAIN_REPO
REPO = MAIN_REPO
BROKER_DIR = MAIN_REPO / "target" / "parity-tmp" / "env-broker"
MAIN_BROKER_PY = MAIN_REPO / "tools" / "parity_lab" / "env_broker.py"
ENV_PY = HERE / "env.py"
ALLOWLIST = ("restart-client", "up", "heal", "shot", "gate")
GATE_STEPS = ("surface", "state", "user-area")
GATE_TIMEOUT = 900
VERIFY_PY = HERE / "verify_all.py"
SHOT_ROOT = MAIN_REPO / "target" / "parity-tmp"
PROBE_PY = HERE / "rust_probe.py"
MAX_AGE = 600.0
RUN_TIMEOUT = 170
POLL = 1.0
LOG_LIMIT = 1_000_000
TASK_NAME = "FluxerEnvBroker"
HEARTBEAT_STALE = 5.0
WATCHDOG_INTERVAL = 30.0
WATCHDOG_BACKOFF = 120.0
WATCHDOG_FAILS = 2
LANE_WORKTREE_RE = re.compile(rf"^{re.escape(MAIN_REPO.name)}-lane\d+$", re.IGNORECASE)
CLI_ONLY_FLAGS = ("--status", "--selftest", "--install", "--uninstall", "--once", "-h", "--help")


def log(broker_dir: Path, msg: str) -> None:
    try:
        broker_dir.mkdir(parents=True, exist_ok=True)
        path = broker_dir / "broker.log"
        if path.exists() and path.stat().st_size > LOG_LIMIT:
            data = path.read_bytes()[-LOG_LIMIT // 2:]
            path.write_bytes(data)
        with path.open("a", encoding="utf-8") as fh:
            fh.write(f"{time.strftime('%Y-%m-%d %H:%M:%S')} {msg}\n")
    except OSError:
        pass


def _parity_tmp_root_for(resolved: Path) -> Path | None:
    """Returns the allowed `<repo>/target/parity-tmp` root containing `resolved`, else None."""
    main_root = SHOT_ROOT.resolve()
    try:
        resolved.relative_to(main_root)
        return main_root
    except ValueError:
        pass
    parent = MAIN_REPO.parent.resolve()
    try:
        rel = resolved.relative_to(parent)
    except ValueError:
        return None
    if len(rel.parts) >= 3 and LANE_WORKTREE_RE.match(rel.parts[0]) and rel.parts[1].lower() == "target" and rel.parts[2].lower() == "parity-tmp":
        return (parent / rel.parts[0] / "target" / "parity-tmp").resolve()
    return None


def shot_path(raw: str) -> str | None:
    """Resolved output path when raw is a .png inside main or lane `<repo>/target/parity-tmp`, else None."""
    if not raw or raw.startswith("-") or "\x00" in raw or ".." in Path(raw).parts or not raw.lower().endswith(".png"):
        return None
    path = Path(raw)
    try:
        resolved = (path if path.is_absolute() else CURRENT_REPO / path).resolve()
    except OSError:
        return None
    root = _parity_tmp_root_for(resolved)
    if root is None or resolved == root:
        return None
    return str(resolved)


def gate_args(raw: list[str]) -> list[str] | None:
    """Validated verify_all args for `--only surface,state --out <dir under target/parity-tmp>`, else None."""
    if len(raw) != 4 or raw[0] != "--only" or raw[2] != "--out":
        return None
    items = raw[1].split(",")
    if not items or any(i not in GATE_STEPS for i in items) or len(set(items)) != len(items):
        return None
    out = raw[3]
    if not out or out.startswith("-") or "\x00" in out or ".." in Path(out).parts:
        return None
    try:
        resolved = (Path(out) if Path(out).is_absolute() else CURRENT_REPO / out).resolve()
    except OSError:
        return None
    root = _parity_tmp_root_for(resolved)
    if root is None or resolved == root:
        return None
    return ["--only", ",".join(items), "--out", str(resolved)]


def validate(req: object, now: float) -> tuple[str | None, list[str], str | None]:
    """Returns (action, extra_args, error)."""
    if not isinstance(req, dict):
        return None, [], "request is not an object"
    rid = req.get("id")
    if not isinstance(rid, str) or not rid.isalnum():
        return None, [], "bad id"
    action = req.get("action")
    if action not in ALLOWLIST:
        return None, [], f"action not allowed: {str(action)[:40]}"
    created = req.get("created")
    if not isinstance(created, (int, float)) or now - created > MAX_AGE:
        return None, [], "request expired"
    raw = req.get("args", [])
    if not isinstance(raw, list) or not all(isinstance(a, str) for a in raw):
        return None, [], "bad args"
    extra: list[str] = []
    if action == "shot":
        if not raw:
            return None, [], "shot path not allowed"
        target = shot_path(raw[0])
        if not target:
            return None, [], "shot path not allowed"
        shot_extra = [target]
        j = 1
        while j < len(raw):
            if raw[j] == "--lane" and j + 1 < len(raw) and raw[j + 1].isdigit():
                shot_extra += ["--lane", raw[j + 1]]
                j += 2
            elif (
                raw[j] == "--window"
                and j + 1 < len(raw)
                and raw[j + 1]
                and not raw[j + 1].startswith("-")
                and "\x00" not in raw[j + 1]
                and len(raw[j + 1]) <= 120
            ):
                shot_extra += ["--window", raw[j + 1]]
                j += 2
            else:
                return None, [], "shot arg not allowed"
        return action, shot_extra, None
    if action == "gate":
        g = gate_args(raw)
        return (action, g, None) if g else (None, [], "gate args not allowed")
    i = 0
    while i < len(raw):
        if raw[i] == "--json":
            extra.append("--json")
            i += 1
        elif raw[i] in ("--dev", "--no-route") and action == "restart-client":
            extra.append(raw[i])
            i += 1
        elif raw[i] == "--restart-rust-on-presence" and action == "heal":
            extra.append("--restart-rust-on-presence")
            i += 1
        elif raw[i] == "--config" and i + 1 < len(raw) and not raw[i + 1].startswith("-"):
            extra += ["--config", raw[i + 1]]
            i += 2
        elif raw[i] == "--lane" and i + 1 < len(raw) and raw[i + 1].isdigit():
            extra += ["--lane", raw[i + 1]]
            i += 2
        else:
            return None, [], "arg not allowed"
    return action, extra, None


def default_runner(action: str, extra: list[str]) -> tuple[int, str]:
    env = {k: v for k, v in os.environ.items() if k not in ("FLUXER_ENV_FORCE_BROKER", "FLUXER_LANE")}
    timeout = RUN_TIMEOUT
    if action == "shot":
        cmd = [sys.executable, "-I", str(PROBE_PY), "shot", *extra]
    elif action == "gate":
        cmd = [sys.executable, "-I", str(VERIFY_PY), *extra, "--no-heal", "--no-restore-client"]
        timeout = GATE_TIMEOUT
    else:
        cmd = [sys.executable, "-I", str(ENV_PY), action, *extra]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True,
                           encoding="utf-8", errors="replace", timeout=timeout, env=env, cwd=str(REPO),
                           stdin=subprocess.DEVNULL)
        return r.returncode, (r.stdout or "") + (r.stderr or "")
    except subprocess.TimeoutExpired:
        return 124, f"{action} timed out in broker"
    except OSError as exc:
        return 125, f"could not start env.py: {exc}"


def write_json(path: Path, data: dict) -> None:
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
    os.replace(tmp, path)


def process_pending(broker_dir: Path, runner=default_runner, now: float | None = None) -> int:
    req_dir = broker_dir / "requests"
    resp_dir = broker_dir / "responses"
    req_dir.mkdir(parents=True, exist_ok=True)
    resp_dir.mkdir(parents=True, exist_ok=True)
    done = 0
    for path in sorted(req_dir.glob("*.json"), key=lambda p: p.stat().st_mtime):
        now_ts = time.time() if now is None else now
        try:
            req = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            req = None
        try:
            path.unlink()
        except OSError:
            continue
        action, extra, err = validate(req, now_ts)
        rid = req.get("id") if isinstance(req, dict) and isinstance(req.get("id"), str) and req["id"].isalnum() else None
        if err:
            log(broker_dir, f"rejected {path.name}: {err}")
            if rid and err != "request expired":
                write_json(resp_dir / f"{rid}.json", {"id": rid, "exit_code": 2, "output_tail": f"rejected: {err}",
                                                      "finished": time.time()})
            continue
        log(broker_dir, f"run {action} {extra} id={rid}")
        code, out = runner(action or "", extra)
        tail = "\n".join(out.splitlines()[-40:])
        write_json(resp_dir / f"{rid}.json", {"id": rid, "exit_code": code, "output_tail": tail, "finished": time.time()})
        log(broker_dir, f"done {action} exit={code}")
        done += 1
    return done


class Lock:
    """Single-instance lock via an exclusive byte lock on a file."""

    def __init__(self, path: Path):
        self.path = path
        self.fh = None

    def acquire(self, retries: int = 0, delay: float = 0.2) -> bool:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        for attempt in range(max(0, retries) + 1):
            try:
                self.fh = open(self.path, "a+b")
                self.fh.seek(0)
                if os.name == "nt":
                    import msvcrt
                    msvcrt.locking(self.fh.fileno(), msvcrt.LK_NBLCK, 1)
                else:
                    import fcntl
                    fcntl.flock(self.fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                return True
            except OSError:
                if self.fh:
                    self.fh.close()
                    self.fh = None
                if attempt < retries:
                    time.sleep(delay)
        return False

    def release(self) -> None:
        if self.fh:
            self.fh.close()
            self.fh = None


def heartbeat(broker_dir: Path) -> None:
    try:
        (broker_dir / "heartbeat").write_text(str(time.time()), encoding="utf-8")
    except OSError:
        pass


def broker_alive(broker_dir: Path = BROKER_DIR) -> bool:
    try:
        return time.time() - float((broker_dir / "heartbeat").read_text(encoding="utf-8")) < HEARTBEAT_STALE
    except (OSError, ValueError):
        return False


def preferred_broker_script() -> Path:
    """Prefers the main checkout's env_broker.py over a lane worktree copy."""
    return MAIN_BROKER_PY.resolve() if MAIN_BROKER_PY.is_file() else Path(__file__).resolve()


def is_main_checkout(script_path: Path | None = None) -> bool:
    target = (script_path or Path(__file__)).resolve()
    return target == MAIN_BROKER_PY.resolve()


def watched_sources(script_path: Path | None = None) -> list[Path]:
    script = (script_path or Path(__file__)).resolve()
    return [script, (script.parent / "env.py").resolve()]


def source_state(paths: list[Path]) -> dict[str, int]:
    state: dict[str, int] = {}
    for p in paths:
        try:
            state[str(p)] = p.stat().st_mtime_ns
        except OSError:
            state[str(p)] = 0
    return state


def git_short_commit(repo_dir: Path = CURRENT_REPO) -> str:
    try:
        kwargs = {"creationflags": 0x08000000} if os.name == "nt" else {}
        r = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=str(repo_dir),
            capture_output=True,
            text=True,
            timeout=5,
            stdin=subprocess.DEVNULL,
            **kwargs,
        )
        if r.returncode == 0 and r.stdout.strip():
            return r.stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        pass
    return "unknown"


def source_version(paths: list[Path] | None = None, repo_dir: Path | None = None) -> dict:
    src_paths = watched_sources() if paths is None else paths
    st = source_state(src_paths)
    max_ns = max(st.values()) if st else 0
    mtime_iso = datetime.fromtimestamp(max_ns / 1e9).strftime("%Y-%m-%dT%H:%M:%S") if max_ns else "unknown"
    return {
        "commit": git_short_commit(repo_dir or (src_paths[0].parents[2] if src_paths else CURRENT_REPO)),
        "mtime_ns": max_ns,
        "mtime_iso": mtime_iso,
        "files": {Path(k).name: v for k, v in st.items()},
    }


def write_broker_info(broker_dir: Path, script_path: Path, ver: dict) -> None:
    try:
        broker_dir.mkdir(parents=True, exist_ok=True)
        write_json(broker_dir / "broker_info.json", {
            "pid": os.getpid(),
            "script": str(script_path.resolve()),
            "commit": ver["commit"],
            "mtime_ns": ver["mtime_ns"],
            "mtime_iso": ver["mtime_iso"],
            "started": time.time(),
        })
    except OSError:
        pass


def read_broker_info(broker_dir: Path = BROKER_DIR) -> dict | None:
    try:
        data = json.loads((broker_dir / "broker_info.json").read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else None
    except (OSError, ValueError):
        return None


def _is_daemon_cmdline(cmdline: str) -> bool:
    low = cmdline.lower()
    if "env_broker.py" not in low:
        return False
    if "python" not in low:
        return False
    return not any(flag in cmdline for flag in CLI_ONLY_FLAGS)


def find_broker_instances() -> list[dict]:
    """Lists running env_broker.py daemon processes (Windows WMI; empty on other OSes)."""
    if os.name != "nt":
        return []
    ps = (
        "$p = Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -like '*env_broker.py*' } "
        "| Select-Object ProcessId, CommandLine; "
        "if ($null -eq $p) { '[]' } else { @($p) | ConvertTo-Json -Compress }"
    )
    try:
        r = subprocess.run(
            ["powershell", "-NoProfile", "-Command", ps],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=10,
            stdin=subprocess.DEVNULL,
            creationflags=0x08000000,  # CREATE_NO_WINDOW
        )
        if r.returncode != 0 or not r.stdout.strip():
            return []
        raw = json.loads(r.stdout.strip())
        rows = raw if isinstance(raw, list) else [raw]
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return []
    out: list[dict] = []
    for row in rows:
        if not isinstance(row, dict):
            continue
        cmd = str(row.get("CommandLine") or "")
        pid = row.get("ProcessId")
        if not isinstance(pid, int) or not _is_daemon_cmdline(cmd):
            continue
        out.append({"pid": pid, "cmdline": cmd})
    return out


def terminate_pids(pids: list[int]) -> None:
    if os.name != "nt":
        return
    for pid in pids:
        if pid == os.getpid():
            continue
        try:
            subprocess.run(
                ["taskkill", "/PID", str(pid), "/F"],
                capture_output=True,
                timeout=5,
                stdin=subprocess.DEVNULL,
                creationflags=0x08000000,
            )
        except (OSError, subprocess.TimeoutExpired):
            pass


class Watchdog:
    """Restarts the tunnel (env.py up) after consecutive failed TCP checks of its local port."""

    def __init__(self, check, up, logger, interval=WATCHDOG_INTERVAL, backoff=WATCHDOG_BACKOFF, fails=WATCHDOG_FAILS):
        self.check, self.up, self.logger = check, up, logger
        self.interval, self.backoff, self.fails = interval, backoff, fails
        self.next_check = 0.0
        self.failures = 0
        self.backoff_until = 0.0
        self.backoff_logged = False

    def tick(self, now: float, busy: bool = False) -> str:
        """Returns one of: idle, ok, fail, busy, backoff, restarted, restart-failed."""
        if now < self.next_check:
            return "idle"
        if busy:
            return "busy"
        self.next_check = now + self.interval
        if self.check():
            self.failures = 0
            self.backoff_logged = False
            return "ok"
        self.failures += 1
        if self.failures < self.fails:
            return "fail"
        if now < self.backoff_until:
            if not self.backoff_logged:
                self.logger("watchdog: tunnel still down, backing off")
                self.backoff_logged = True
            return "backoff"
        self.logger("watchdog: tunnel down, running env.py up")
        ok = self.up()
        self.failures = 0
        if ok:
            self.logger("watchdog: env.py up finished")
            return "restarted"
        self.backoff_until = now + self.backoff
        self.backoff_logged = False
        self.logger(f"watchdog: env.py up failed, backoff {int(self.backoff)}s")
        return "restart-failed"


def make_watchdog(broker_dir: Path) -> "Watchdog | None":
    import importlib.util
    try:
        spec = importlib.util.spec_from_file_location("fluxer_env_cfg", ENV_PY)
        mod = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = mod
        spec.loader.exec_module(mod)
        cfg = mod.load_config(None, lane=0)
        host, port = mod.split_host_port(cfg.tunnel_local)
    except Exception as exc:  # noqa: BLE001
        log(broker_dir, f"watchdog disabled: config not loadable ({type(exc).__name__})")
        return None

    def check() -> bool:
        return mod.tcp_ok(cfg.tunnel_local, 3.0)

    def up() -> bool:
        code, _ = default_runner("up", [])
        return code == 0

    return Watchdog(check, up, lambda m: log(broker_dir, m))


def run_loop(
    broker_dir: Path,
    once: bool,
    watchdog: bool = True,
    *,
    watched: list[Path] | None = None,
    restart_fn=None,
    poll_s: float = POLL,
    max_loops: int | None = None,
    runner=default_runner,
) -> int:
    script_path = Path(__file__).resolve()
    is_shared_daemon = (not once) and broker_dir.resolve() == BROKER_DIR.resolve()
    if is_shared_daemon and not is_main_checkout(script_path) and MAIN_BROKER_PY.is_file():
        if broker_alive(broker_dir):
            log(broker_dir, f"lane broker pid={os.getpid()} yielding to running broker")
            return 0
        log(broker_dir, f"lane broker pid={os.getpid()} delegating startup to main checkout")
        (restart_fn or (lambda: start_detached(MAIN_BROKER_PY)))()
        return 0

    lock = Lock(broker_dir / "broker.lock")
    if not lock.acquire(retries=0 if once else 15, delay=0.2):
        print("env_broker: another broker is already running")
        return 1
    try:
        if is_shared_daemon and is_main_checkout(script_path):
            extras = [inst["pid"] for inst in find_broker_instances() if inst["pid"] != os.getpid()]
            if extras:
                log(broker_dir, f"terminating duplicate/lane broker pids={extras}")
                terminate_pids(extras)

        watched_paths = watched_sources(script_path) if watched is None else list(watched)
        initial_fp = source_state(watched_paths)
        ver = source_version(watched_paths, repo_dir=CURRENT_REPO)
        write_broker_info(broker_dir, script_path, ver)
        log(broker_dir, f"broker start pid={os.getpid()} once={once} commit={ver['commit']} mtime={ver['mtime_iso']}")
        wd = make_watchdog(broker_dir) if watchdog and not once else None
        loops = 0
        while True:
            heartbeat(broker_dir)
            busy = process_pending(broker_dir, runner=runner) > 0
            if once:
                return 0
            if watched_paths and source_state(watched_paths) != initial_fp:
                log(broker_dir, f"source mtime changed; releasing lock and restarting pid={os.getpid()}")
                lock.release()
                (restart_fn or start_detached)()
                return 0
            if wd is not None:
                wd.tick(time.time(), busy)
                heartbeat(broker_dir)
            loops += 1
            if max_loops is not None and loops >= max_loops:
                return 0
            time.sleep(poll_s)
    finally:
        lock.release()


def broker_interpreter() -> str:
    exe = Path(sys.executable)
    pyw = exe.with_name("pythonw.exe")
    return str(pyw if pyw.exists() else exe)


def startup_dir() -> Path:
    """Per-user Startup folder (no admin needed, unlike an ONLOGON scheduled task)."""
    return Path(os.environ.get("APPDATA", "")) / "Microsoft" / "Windows" / "Start Menu" / "Programs" / "Startup"


def startup_file() -> Path:
    return startup_dir() / f"{TASK_NAME}.cmd"


def startup_script(script: Path | None = None) -> str:
    target = preferred_broker_script() if script is None else script.resolve()
    return f'@start "" "{broker_interpreter()}" -I "{target}"\r\n'


def task_exists() -> bool:
    return startup_file().is_file()


def _start_via_wmi(cmdline: str, cwd: Path) -> int | None:
    """Spawns a detached process via Win32_Process.Create (escapes parent shell Job Objects)."""
    if os.name != "nt":
        return None
    ps = (
        "$cmd = $env:FLUXER_BROKER_SPAWN_CMD; "
        "$cwd = $env:FLUXER_BROKER_SPAWN_CWD; "
        "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create "
        "-Arguments @{ CommandLine = $cmd; CurrentDirectory = $cwd }; "
        "$r | Select-Object ReturnValue, ProcessId | ConvertTo-Json -Compress"
    )
    env = {**os.environ, "FLUXER_BROKER_SPAWN_CMD": cmdline, "FLUXER_BROKER_SPAWN_CWD": str(cwd)}
    try:
        r = subprocess.run(
            ["powershell", "-NoProfile", "-Command", ps],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=15,
            env=env,
            stdin=subprocess.DEVNULL,
            creationflags=0x08000000,  # CREATE_NO_WINDOW
        )
        if r.returncode != 0 or not r.stdout.strip():
            return None
        data = json.loads(r.stdout.strip())
        if isinstance(data, dict) and data.get("ReturnValue") == 0 and isinstance(data.get("ProcessId"), int):
            return int(data["ProcessId"])
    except (OSError, ValueError, subprocess.TimeoutExpired):
        pass
    return None


def start_detached(script: Path | None = None) -> int | None:
    target = preferred_broker_script() if script is None else script.resolve()
    interp = broker_interpreter()
    if os.name == "nt":
        cmdline = f'"{interp}" -I "{target}"'
        pid = _start_via_wmi(cmdline, MAIN_REPO)
        if pid is not None:
            return pid
        for flags in (0x00000008 | 0x00000200 | 0x01000000, 0x00000008 | 0x00000200):
            try:
                p = subprocess.Popen(
                    [interp, "-I", str(target)],
                    cwd=str(MAIN_REPO),
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    creationflags=flags,
                    close_fds=True,
                )
                return p.pid
            except OSError:
                continue
        return None
    p = subprocess.Popen(
        [interp, "-I", str(target)],
        cwd=str(MAIN_REPO),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
        close_fds=True,
    )
    return p.pid


def format_status(
    broker_dir: Path = BROKER_DIR,
    *,
    instances: list[dict] | None = None,
    info: dict | None = None,
    disk_ver: dict | None = None,
    alive: bool | None = None,
    installed: bool | None = None,
) -> str:
    insts = find_broker_instances() if instances is None else instances
    meta = read_broker_info(broker_dir) if info is None else info
    disk = source_version(watched_sources(preferred_broker_script()), repo_dir=MAIN_REPO) if disk_ver is None else disk_ver
    is_alive = broker_alive(broker_dir) if alive is None else alive
    is_installed = task_exists() if installed is None else installed

    parts = [f"instances={len(insts)}"]
    if insts:
        pids = ",".join(str(i["pid"]) for i in insts)
        parts.append(f"pid={pids}")
    if meta:
        parts.append(f"commit={meta.get('commit', 'unknown')}")
        parts.append(f"mtime={meta.get('mtime_iso', 'unknown')}")
        if disk and meta.get("mtime_ns") != disk.get("mtime_ns"):
            parts.append(f"stale(disk_mtime={disk.get('mtime_iso', 'unknown')})")
    else:
        parts.append(f"disk_commit={disk.get('commit', 'unknown')}")
        parts.append(f"disk_mtime={disk.get('mtime_iso', 'unknown')}")
        if is_alive or insts:
            parts.append("legacy(no broker_info.json)")
    return (
        f"task {TASK_NAME}: {'startup launcher installed' if is_installed else 'no startup launcher'}; "
        f"broker: {'alive' if is_alive else 'not running'} ({' '.join(parts)})"
    )


def selftest() -> None:
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        now = time.time()
        assert validate({"id": "a1", "action": "up", "args": ["--json"], "created": now}, now)[2] is None
        assert validate({"id": "a1", "action": "down", "args": [], "created": now}, now)[2]
        assert validate({"id": "a1", "action": "up", "args": ["calc.exe"], "created": now}, now)[2]
        assert validate({"id": "a1", "action": "up", "args": [], "created": now - 700}, now)[2] == "request expired"
        assert validate({"id": "../x", "action": "up", "args": [], "created": now}, now)[2]
        assert validate({"id": "a1", "action": "up", "args": ["--config", "C:/x.json"], "created": now}, now)[1] == ["--config", "C:/x.json"]
        assert validate({"id": "s1", "action": "shot", "args": ["target/parity-tmp/a/x.png"], "created": now}, now)[1] == [
            str((CURRENT_REPO / "target/parity-tmp/a/x.png").resolve())]
        lane_shot = str((MAIN_REPO.parent / f"{MAIN_REPO.name}-lane1" / "target" / "parity-tmp" / "lane1.png").resolve())
        assert validate({"id": "s2", "action": "shot", "args": [lane_shot, "--lane", "1"], "created": now}, now) == (
            "shot", [lane_shot, "--lane", "1"], None)
        for bad in ("target/parity-tmp/../x.png", "target/parity-tmp/x.txt", "C:/Windows/x.png", "/tmp/x.png",
                    "target/other/x.png", "-o.png", "target/parity-tmp",
                    str((MAIN_REPO.parent / f"{MAIN_REPO.name}-evil" / "target" / "parity-tmp" / "x.png").resolve())):
            assert shot_path(bad) is None, bad
        assert validate({"id": "s1", "action": "shot", "args": [], "created": now}, now)[2]
        assert validate({"id": "s1", "action": "shot", "args": ["target/parity-tmp/a.png", "--json"], "created": now}, now)[2]
        g = lambda a: validate({"id": "g9", "action": "gate", "args": a, "created": now}, now)  # noqa: E731
        okout = "target/parity-tmp/verify/x"
        resolved = str((CURRENT_REPO / okout).resolve())
        assert g(["--only", "surface,state", "--out", okout]) == ("gate", ["--only", "surface,state", "--out", resolved], None)
        assert g(["--only", "state", "--out", resolved])[1] == ["--only", "state", "--out", resolved]
        for bad in (["--only", "build", "--out", okout], ["--only", "surface,colors", "--out", okout],
                    ["--only", "surface", "--out", "target/parity-tmp/../x"], ["--only", "surface", "--out", "C:/Windows"],
                    ["--only", "surface", "--out", "-x"], ["--only", "surface", "--out", "target/parity-tmp"],
                    ["--only", "surface", "--out", "target/other"], ["--only", "surface"], ["--only", "", "--out", okout],
                    ["--only", "surface,surface", "--out", okout], ["--out", okout, "--only", "surface"],
                    ["--only", "surface", "--out", okout, "--build"], []):
            assert g(bad)[2], bad
        assert validate({"id": "d1", "action": "restart-client", "args": ["--dev"], "created": now}, now)[1] == ["--dev"]
        assert validate({"id": "d1", "action": "up", "args": ["--dev"], "created": now}, now)[2]
        calls: list = []

        def stub(action, extra):
            calls.append((action, extra))
            return 0, "\n".join(f"line{i}" for i in range(60))

        req = d / "requests"
        req.mkdir()
        (req / "g1.json").write_text(json.dumps({"id": "g1", "action": "restart-client", "args": [], "created": now}))
        (req / "b1.json").write_text(json.dumps({"id": "b1", "action": "rm", "args": [], "created": now}))
        (req / "o1.json").write_text(json.dumps({"id": "o1", "action": "up", "args": [], "created": now - 9999}))
        (req / "junk.json").write_text("{not json")
        assert process_pending(d, stub) == 1
        assert calls == [("restart-client", [])]
        ok = json.loads((d / "responses" / "g1.json").read_text())
        assert ok["exit_code"] == 0 and len(ok["output_tail"].splitlines()) == 40 and ok["output_tail"].endswith("line59")
        assert json.loads((d / "responses" / "b1.json").read_text())["exit_code"] == 2
        assert not (d / "responses" / "o1.json").exists() and not list(req.glob("*.json"))
        first = Lock(d / "l.lock")
        assert first.acquire()
        other = Lock(d / "l.lock")
        assert not other.acquire(retries=1, delay=0.01)
        first.release()
        assert other.acquire(retries=1, delay=0.01)
        other.release()
        assert run_loop(d, True) == 0 and broker_alive(d)
        assert read_broker_info(d) is not None

        # Auto-restart on watched source mtime change: finishes in-flight request, releases lock, then restarts.
        watched_file = d / "fake_broker.py"
        watched_file.write_text("# v1\n", encoding="utf-8")
        (req / "r1.json").write_text(json.dumps({"id": "r1", "action": "up", "args": [], "created": time.time()}))
        restarted: list[bool] = []

        def touch_on_run(action, extra):
            # Simulate source edit arriving while a request is being processed.
            st = watched_file.stat()
            os.utime(watched_file, ns=(st.st_atime_ns, st.st_mtime_ns + 2_000_000_000))
            return 0, "done"

        def on_restart():
            probe_lock = Lock(d / "broker.lock")
            assert probe_lock.acquire(), "lock must be released before restart_fn runs"
            probe_lock.release()
            restarted.append(True)

        rc = run_loop(d, False, watchdog=False, watched=[watched_file], restart_fn=on_restart, poll_s=0.01, max_loops=3, runner=touch_on_run)
        assert rc == 0 and restarted == [True], (rc, restarted)
        assert json.loads((d / "responses" / "r1.json").read_text())["exit_code"] == 0

        # Status formatting includes instance count and version (commit + mtime).
        st_line = format_status(
            d,
            instances=[{"pid": 4242, "cmdline": "pythonw.exe -I env_broker.py"}],
            info={"pid": 4242, "commit": "abc1234", "mtime_ns": 100, "mtime_iso": "2026-12-02T03:00:00"},
            disk_ver={"commit": "abc1234", "mtime_ns": 100, "mtime_iso": "2026-12-02T03:00:00"},
            alive=True,
            installed=True,
        )
        assert "broker: alive" in st_line and "instances=1" in st_line and "commit=abc1234" in st_line and "mtime=2026-12-02T03:00:00" in st_line, st_line
        assert _is_daemon_cmdline('pythonw.exe -I "E:/fluxer/tools/parity_lab/env_broker.py"')
        assert not _is_daemon_cmdline('python.exe -I "E:/fluxer/tools/parity_lab/env_broker.py" --status')

        msgs: list[str] = []
        state = {"up": True, "ups": 0, "result": False}
        def fake_up() -> bool:
            state["ups"] += 1
            return state["result"]
        w = Watchdog(lambda: state["up"], fake_up, msgs.append)
        assert w.tick(0) == "ok" and w.tick(1) == "idle"
        state["up"] = False
        assert w.tick(30, busy=True) == "busy" and state["ups"] == 0
        assert w.tick(31) == "fail" and state["ups"] == 0          # first failure only
        assert w.tick(62) == "restart-failed" and state["ups"] == 1  # second in a row
        assert w.tick(93) == "fail" and w.tick(124) == "backoff" and state["ups"] == 1
        assert w.tick(155) == "backoff" and msgs.count("watchdog: tunnel still down, backing off") == 1
        state["result"] = True
        assert w.tick(200) == "restarted" and state["ups"] == 2 or w.tick(231) == "restarted"
        state["up"] = True
        assert w.tick(500) == "ok" and w.failures == 0
        (d / "broker.log").write_text("x" * (LOG_LIMIT + 10))
        log(d, "trim")
        assert (d / "broker.log").stat().st_size < LOG_LIMIT
        script = startup_script()
        assert script.startswith('@start ""') and "env_broker.py" in script and " -I " in script
        assert startup_file().name == TASK_NAME + ".cmd"
    print("selftest ok (validation allowlist, shot path + lane rules, gate arg rules, once-run, lock, auto-restart, status, log trim, startup script, watchdog rules)")


def main() -> int:
    ap = argparse.ArgumentParser(description="Runs allowlisted env.py actions on the interactive user desktop.")
    ap.add_argument("--once", action="store_true", help="process pending requests then exit")
    ap.add_argument("--install", action="store_true", help="add a launcher to the user Startup folder and start the broker now")
    ap.add_argument("--uninstall", action="store_true", help="remove the Startup launcher")
    ap.add_argument("--status", action="store_true", help="task registered? broker alive? instances and version")
    ap.add_argument("--dry-run", action="store_true", help="with --install: print the launcher only")
    ap.add_argument("--no-watchdog", action="store_true", help="do not auto-restart the tunnel")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        selftest()
        return 0
    if a.install:
        target = startup_file()
        print(f"startup launcher: {target}")
        print(startup_script().strip())
        if a.dry_run:
            return 0
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(startup_script().encode("utf-8"))
        insts = find_broker_instances()
        meta = read_broker_info(BROKER_DIR)
        disk = source_version(watched_sources(preferred_broker_script()), repo_dir=MAIN_REPO)
        need_restart = (
            not broker_alive()
            or len(insts) != 1
            or meta is None
            or meta.get("mtime_ns") != disk.get("mtime_ns")
        )
        if need_restart:
            if insts:
                terminate_pids([i["pid"] for i in insts])
                time.sleep(0.3)
            pid = start_detached()
            print(f"broker started now (detached pid={pid})")
        else:
            print(f"broker already running and up to date (pid={insts[0]['pid']})")
        return 0
    if a.uninstall:
        try:
            startup_file().unlink()
            print("startup launcher removed (a running broker keeps running until logoff)")
        except FileNotFoundError:
            print("startup launcher not installed")
        return 0
    if a.status:
        print(format_status(BROKER_DIR))
        return 0
    return run_loop(BROKER_DIR, a.once, not a.no_watchdog)


if __name__ == "__main__":
    raise SystemExit(main())
