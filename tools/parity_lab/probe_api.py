"""Code-mode API of the parity lab: drive the Rust client, the test server and the spec tools from one script.

Everything a worker needs in a single import, so several steps run in one process and only a summary is
printed (instead of one CLI round trip per step):

    import sys; sys.path.insert(0, "tools/parity_lab")
    import probe_api as p

    p.open_channel("general")                      # deep link + wait until the header shows the channel
    p.set_text("안녕 ✓"); p.submit()                 # tester1 (Rust client) types and sends
    rest = p.rest()                                # tester2 REST (official app session, CDP 9334)
    last = rest.get(f"/channels/{p.channel_id('general')}/messages?limit=1").json[0]
    p.wait(lambda: p.texts("channel.user-message.message-text"), 5)
    p.click("channel.message-action-bar.button.click", 0); p.key("escape")
    p.shot("target/parity-tmp/x.png")              # Rust window screenshot
    print(p.state(channels=[p.channel_id("general")]))   # app state readout (probe_app IPC)
    print(p.spec_query("baseline"))                # spec_query.py / spec_delta.py CLI wrappers

IPC functions (`inspect`, `click`, `hover`, `key`, `link`, `shot`, `resize`, `app`, `state`, `set_text`,
`submit`, `attach`, `reconnect`, `focus`) use the same single-instance channel as `rust_probe.py` (probe
mode only). `rest()` calls the test server as tester2 from inside the official app's page; the token is
observed there, kept in the helper process and never printed or stored. Test server and test accounts only.

`rest_as("tester1")` (any other test account, e.g. tester3..tester6) logs that account in through the same
helper with the credentials from the out-of-repo env config. When the login answers CAPTCHA_REQUIRED, the
helper solves the ALTCHA proof of work (`altcha_solve.mjs`, own test server only) and retries, so one line
gives REST access: `p.rest_as("tester1").post("/guilds/<id>/channels", {"name": "x", "type": 0})`.
CLI: `python -I tools/parity_lab/probe_api.py rest-as tester1 GET /users/@me` (see `--help`).
"""

from __future__ import annotations

import base64
import json
import re
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import lanes as _lanes  # noqa: E402
import rust_probe as _rp  # noqa: E402

# ---------------------------------------------------------------------------------------------- Rust IPC


def send(action: str, **fields: Any) -> dict:
    return _rp.send(action, **fields)


def inspect() -> list[dict]:
    """Current frame's tagged elements: [{flx,x,y,w,h,text,...}]."""
    r = send("probe_inspect")
    return r.get("elements", []) if r.get("ok") else []


def _target(flx: str, index: int) -> dict:
    return {"flx": flx, **({"index": index} if index else {})}


def click(flx: str, index: int = 0) -> dict:
    return send("probe_click", **_target(flx, index))


def scroll(flx: str, dy: float, *, unit: str = "lines", count: int = 1, interval_ms: int = 60) -> dict:
    return send("probe_scroll", flx=flx, dy=dy, unit=unit, count=count, interval_ms=interval_ms)


def scroll_into_view(flx: str, index: int = 0) -> dict:
    return send("probe_scroll_into_view", **_target(flx, index))


def drop_files(paths: list, flx: str | None = None, index: int = 0, *, x: float | None = None, y: float | None = None) -> dict:
    """OS file drop on an element (or window point): the gpui FileDrop events (enter, over, submit) the Windows drop target forwards."""
    target = _target(flx, index) if flx else {"x": x, "y": y}
    return send("probe_drop", paths=[str(p) for p in paths], **target)


def click_el(el: dict) -> dict:
    """Clicks the center of one inspect() element (pick the right one when a flx tag repeats)."""
    x, y, w, h = el["rect"]
    return send("probe_click", x=x + w / 2, y=y + h / 2)


def elements(flx: str) -> list[dict]:
    """All inspect() elements with exactly this flx tag, in snapshot order."""
    return [e for e in inspect() if e["flx"] == flx]


def right_click(flx: str, index: int = 0) -> dict:
    return send("probe_right_click", **_target(flx, index))


def hover(flx: str, index: int = 0) -> dict:
    return send("probe_hover", **_target(flx, index))


def key(keystroke: str) -> dict:
    return send("probe_key", keystroke=keystroke)


def resize(w: float, h: float) -> dict:
    return send("probe_resize", w=float(w), h=float(h))


def link(url: str) -> dict:
    return _rp.deep_link(url)


def shot(path: str | Path) -> dict:
    out = Path(path)
    out.parent.mkdir(parents=True, exist_ok=True)
    return _rp.shot(out)


def texts(flx_prefix: str, *, exact: bool = False) -> list[str]:
    """Texts of the visible elements whose flx tag starts with (or equals) `flx_prefix`."""
    return [
        e.get("text") or ""
        for e in inspect()
        if (e["flx"] == flx_prefix if exact else e["flx"].startswith(flx_prefix))
    ]


def wait(pred: Callable[[], Any], timeout: float = 8.0, interval: float = 0.25) -> Any:
    """Polls `pred` until it returns something truthy (returned) or `timeout` passes (returns None/falsy)."""
    end = time.monotonic() + timeout
    while True:
        try:
            val = pred()
        except Exception:  # noqa: BLE001 - polling tolerates transient IPC errors
            val = None
        if val or time.monotonic() >= end:
            return val
        time.sleep(interval)


def wait_text(text: str, timeout: float = 8.0, flx_prefix: str = "") -> bool:
    """True once any visible tagged element (under `flx_prefix`) contains `text`."""
    return bool(
        wait(
            lambda: any(text in (e.get("text") or "") for e in inspect() if e["flx"].startswith(flx_prefix)),
            timeout,
        )
    )


# ----------------------------------------------------------------------------------- app-level (probe_app)


def app(cmd: str, **args: Any) -> dict:
    """App-level probe command (needs the live view): state, set_text, submit, attach, reconnect, focus."""
    return send("probe_app", cmd=cmd, args=args)


def state(channels: list[str] | None = None) -> dict:
    return app("state", channels=channels or [])


def set_text(text: str) -> dict:
    return app("set_text", text=text)


def submit() -> dict:
    return app("submit")


def attach(paths: list[str | Path]) -> dict:
    return app("attach", paths=[str(Path(x).resolve()) for x in paths])


def reconnect(hold_ms: int = 0) -> dict:
    """Drops the gateway socket; `hold_ms` keeps it offline that long first (simulated outage, max 60 s)."""
    return app("reconnect", hold_ms=hold_ms)


def focus(on: bool | None) -> dict:
    """Pins the notification focus state (False = window counts as inactive); None releases the pin."""
    return app("focus", on=on)


# --------------------------------------------------------------------------------------------- test server


@dataclass
class Reply:
    ok: bool
    status: int | None
    json: Any
    error: str | None = None


class Rest:
    """REST as the lane's official account through a `cdp_rest.mjs` helper process (line protocol)."""

    def __init__(self, port: int | None = None) -> None:
        if port is None:
            port = _lanes.get_lane().cdp_port
        self._proc = subprocess.Popen(
            ["node", str(HERE / "cdp_rest.mjs"), "--attach", str(port)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            encoding="utf-8",
            cwd=str(ROOT),
        )
        self._lock = threading.Lock()
        self._seq = 0
        ready = self._proc.stdout.readline()
        if '"ready"' not in ready:
            raise RuntimeError("cdp_rest helper did not start (official app on CDP port?)")

    def request(
        self,
        method: str,
        path: str,
        body: Any = None,
        files: list[dict] | None = None,
        account: str | None = None,
    ) -> Reply:
        import env

        path = env.restore_msys_path(path)  # Git Bash turned "/users/@me" into "C:/Program Files/Git/users/@me"
        with self._lock:
            self._seq += 1
            req: dict[str, Any] = {"id": self._seq, "method": method, "path": path, "body": body, "files": files}
            if account:
                req["account"] = account
            self._proc.stdin.write(json.dumps(req) + "\n")
            self._proc.stdin.flush()
            line = self._proc.stdout.readline()
        if not line:
            return Reply(False, None, None, "helper exited")
        d = json.loads(line)
        return Reply(bool(d.get("ok")), d.get("status"), d.get("json"), d.get("error") or d.get("text"))

    def _op(self, payload: dict[str, Any]) -> Reply:
        with self._lock:
            self._seq += 1
            req = {"id": self._seq, **payload}
            self._proc.stdin.write(json.dumps(req) + "\n")
            self._proc.stdin.flush()
            line = self._proc.stdout.readline()
        if not line:
            return Reply(False, None, None, "helper exited")
        d = json.loads(line)
        return Reply(bool(d.get("ok")), d.get("status"), d.get("json"), d.get("error") or d.get("text"))

    def auth_account(self, account: str) -> None:
        """Authenticates a named test account inside the helper process without exposing secrets."""
        import env

        creds = env.load_account_credentials(account)
        if creds.get("token"):
            r = self._op({"op": "set_token", "account": account, "token": creds["token"]})
        elif creds.get("email") and creds.get("password"):
            import time

            for attempt in range(4):  # login 429 (RATE_LIMITED): back off instead of failing the whole script
                r = self._op({"op": "login", "account": account, "email": creds["email"], "password": creds["password"]})
                if r.ok or r.status != 429 or attempt == 3:
                    break
                time.sleep(15 * (attempt + 1))
        else:
            raise RuntimeError(f"test account {account!r} has neither token nor email+password")
        if not r.ok:
            raise RuntimeError(f"auth_account({account!r}) failed: HTTP {r.status} {r.error}")

    def get(self, path: str) -> Reply:
        return self.request("GET", path)

    def post(self, path: str, body: Any = None, files: list[dict] | None = None) -> Reply:
        return self.request("POST", path, body, files)

    def put(self, path: str, body: Any = None) -> Reply:
        return self.request("PUT", path, body)

    def patch(self, path: str, body: Any = None) -> Reply:
        return self.request("PATCH", path, body)

    def delete(self, path: str) -> Reply:
        return self.request("DELETE", path)

    def close(self) -> None:
        try:
            self._proc.stdin.close()
            self._proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            self._proc.kill()


class AccountRest:
    """REST client bound to a named test account (e.g. tester1, tester3)."""

    def __init__(self, base: Rest, account: str) -> None:
        self._base = base
        self.account = account

    def request(self, method: str, path: str, body: Any = None, files: list[dict] | None = None) -> Reply:
        return self._base.request(method, path, body, files, account=self.account)

    def get(self, path: str) -> Reply:
        return self.request("GET", path)

    def post(self, path: str, body: Any = None, files: list[dict] | None = None) -> Reply:
        return self.request("POST", path, body, files)

    def put(self, path: str, body: Any = None) -> Reply:
        return self.request("PUT", path, body)

    def patch(self, path: str, body: Any = None) -> Reply:
        return self.request("PATCH", path, body)

    def delete(self, path: str) -> Reply:
        return self.request("DELETE", path)


_REST: Rest | None = None
_ACCOUNT_AUTHED: set[str] = set()


def rest() -> Rest:
    global _REST, _ACCOUNT_AUTHED
    if _REST is None or _REST._proc.poll() is not None:
        import env

        _REST = Rest(env.load_config().official_cdp_port)
        _ACCOUNT_AUTHED = set()
    return _REST


_ACCOUNT_VERIFIED: set[str] = set()


def _verify_account(client: "Rest | AccountRest", account: str) -> None:
    """Fails loudly when the authenticated session is not the requested account (core77: tester2 acted as tester1)."""
    key = account.strip().lower()
    if key in _ACCOUNT_VERIFIED:
        return
    r = client.get("/users/@me")
    username = str((r.json or {}).get("username", "")) if r.ok and isinstance(r.json, dict) else ""
    if not r.ok:
        raise RuntimeError(f"rest_as({account!r}): /users/@me failed: HTTP {r.status}")
    if username.lower() != key:
        raise RuntimeError(f"rest_as({account!r}) is authenticated as {username!r}; refusing to act as the wrong account")
    _ACCOUNT_VERIFIED.add(key)


def rest_as(account: str) -> Rest | AccountRest:
    """Returns a REST client for the named test account (`tester1`, `tester2`, `tester3`, ...).

    Tokens stay in the helper process memory (one login per account per process, 429-friendly) and the first
    use of each account checks `/users/@me` so a mis-bound session cannot act as another account.
    """
    if account.strip().lower() == _lanes.get_lane().official_account.lower():
        client: Rest | AccountRest = rest()
    else:
        base = rest()
        if account not in _ACCOUNT_AUTHED:
            base.auth_account(account)
            _ACCOUNT_AUTHED.add(account)
        client = AccountRest(base, account)
    _verify_account(client, account)
    return client


def file_part(path: str | Path, mime: str) -> dict:
    p = Path(path)
    return {"name": p.name, "type": mime, "b64": base64.b64encode(p.read_bytes()).decode()}


def guild_id() -> str:
    import env

    m = re.match(r"/channels/(\d+)/(\d+)", env.load_config().markdown_route)
    if not m:
        raise RuntimeError("markdown_route has no guild id")
    return m.group(1)


_CHANNELS: dict[str, dict] = {}


def channel(name: str) -> dict:
    """Guild channel by name via REST (cached): {id, name, type}."""
    if not _CHANNELS:
        r = rest().get(f"/guilds/{guild_id()}/channels")
        if not r.ok or not isinstance(r.json, list):
            raise RuntimeError(f"channel list failed: {r.status} {r.error}")
        for c in r.json:
            _CHANNELS.setdefault(c["name"], c)
    return _CHANNELS[name]


def channel_id(name: str) -> str:
    return channel(name)["id"]


def open_channel(name: str, timeout: float = 10.0) -> bool:
    """Opens `#name` of the test guild in the Rust client and waits for the header."""
    link(f"fluxer://channels/{guild_id()}/{channel_id(name)}")
    return wait_text(name, timeout, "channel.channel-header.channel-name")


# ------------------------------------------------------------------------------------------- spec tools


def _run(script: str, *args: str, timeout: float = 120.0) -> str:
    r = subprocess.run(
        [sys.executable, "-I", str(HERE / script), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=timeout,
        cwd=str(ROOT),
    )
    return (r.stdout + r.stderr).strip()


def spec_query(*args: str) -> str:
    """`spec_query.py baseline [scene] | spec <S.json> --flx <re> | delta <path>` output."""
    return _run("spec_query.py", *args)


def spec_delta(*args: str) -> str:
    """`spec_delta.py <S.json> --live [--scope <flx>]` output."""
    return _run("spec_delta.py", *args, timeout=300.0)


def _selftest() -> int:
    """Offline: a Git Bash converted path reaches the helper as the original `/` path."""
    import io

    sent: list[dict] = []

    class _Stdin(io.StringIO):
        def write(self, text: str) -> int:
            sent.append(json.loads(text))
            return len(text)

    class _Proc:
        stdin = _Stdin()
        stdout = io.StringIO(json.dumps({"id": 1, "ok": True, "status": 200, "json": {}}) + chr(10))

    client = Rest.__new__(Rest)
    client._proc, client._lock, client._seq = _Proc(), threading.Lock(), 0
    assert client.get("C:/Program Files/Git/users/@me").ok
    assert sent[0]["path"] == "/users/@me", sent
    print("probe_api selftest ok")
    return 0


def _cli(argv: list[str]) -> int:
    import argparse

    ap = argparse.ArgumentParser(
        prog="probe_api.py",
        description="Code-mode API of the parity lab (import it: `import probe_api as p`). The CLI runs one "
        "test-server REST call as a named test account; credentials come from the out-of-repo env config "
        "and are never printed. ALTCHA captchas (CAPTCHA_REQUIRED) on login are solved automatically, "
        "own test server only. In Git Bash set MSYS_NO_PATHCONV=1 so /users/@me is not rewritten into a Windows path.",
    )
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("rest-as", help="REST call as a test account, e.g. rest-as tester1 GET /users/@me")
    r.add_argument("account", help="tester1..tester6 (the lane's official account reuses the app session)")
    r.add_argument("method", choices=["GET", "POST", "PUT", "PATCH", "DELETE"])
    r.add_argument("path", help="API path such as /users/@me")
    r.add_argument("--body", help="JSON request body")
    r.add_argument("--max-chars", type=int, default=1500, help="truncate printed JSON (default 1500)")
    sub.add_parser("selftest", help="offline checks of the REST path guard (no app needed)")
    args = ap.parse_args(argv)
    if args.cmd == "selftest":
        return _selftest()
    client = rest_as(args.account)
    reply = client.request(args.method, args.path, json.loads(args.body) if args.body else None)
    text = json.dumps(reply.json, ensure_ascii=False) if reply.json is not None else str(reply.error)
    print(f"{'OK' if reply.ok else 'FAIL'} {reply.status} {text[: args.max_chars]}")
    return 0 if reply.ok else 1


if __name__ == "__main__":
    raise SystemExit(_cli(sys.argv[1:]))
