"""Client for the Rust app's parity probe (single-instance IPC, `FLUXER_PARITY_PROBE=1` only).

    python -I tools/parity_lab/rust_probe.py inspect > out.json
    python -I tools/parity_lab/rust_probe.py resize 1280 800
    python -I tools/parity_lab/rust_probe.py click <flx> [index]
    python -I tools/parity_lab/rust_probe.py right-click <flx> [index]
    python -I tools/parity_lab/rust_probe.py dblclick <flx> [index]
    python -I tools/parity_lab/rust_probe.py drag <flx> <to_x> <to_y> [index] [steps]
    python -I tools/parity_lab/rust_probe.py scroll <flx> <dy> [lines|pixels] [count] [interval_ms]
    python -I tools/parity_lab/rust_probe.py scroll-into-view <flx> [index]
    python -I tools/parity_lab/rust_probe.py key escape
    python -I tools/parity_lab/rust_probe.py type "<text>"   # open picker / search panel, else the composer (no real keyboard)
    python -I tools/parity_lab/rust_probe.py link fluxer://channels/<g>/<c>
    python -I tools/parity_lab/rust_probe.py shot out.png

The IPC file (`instance.ipc`: port, token, pid) lives in the client's session directory
(`%APPDATA%/fluxer_client` on Windows unless `--ipc` points elsewhere). The token is read from
that file and never printed.
"""

from __future__ import annotations

import json
import os
import socket
import sys
import time
from collections.abc import Callable
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lanes as _lanes  # noqa: E402

DEFAULT_IPC = Path(os.environ.get("APPDATA", "")) / "fluxer_client" / "instance.ipc"


def default_ipc(lane: int | None = None) -> Path:
    return _lanes.get_lane(lane).ipc_path


def _ipc(path: Path | None = None) -> dict:
    p = default_ipc() if path is None else path
    return json.loads(p.read_text(encoding="utf-8"))


def send(action: str, ipc_path: Path | None = None, timeout: float = 8.0, **fields) -> dict:
    p = default_ipc() if ipc_path is None else ipc_path
    result = _send(action, p, timeout, **fields)
    if action != "probe_resize" or not result.get("ok") or not result.get("viewport"):
        return result
    width, height = fields["w"], fields["h"]
    actual_width, actual_height = result["viewport"]
    if (actual_width, actual_height) == (width, height):
        return result
    # GPUI can resize the outer bounds while the probe reports the client area.
    corrected = (2 * width - actual_width, 2 * height - actual_height)
    if all(200 <= axis <= 8192 for axis in corrected):
        result = _send(action, p, timeout, w=corrected[0], h=corrected[1])
        if result.get("ok") and result.get("viewport") == [width, height]:
            return result
    return {**result, "ok": False, "error": f"could not resize client area to {width:g}x{height:g}"}


def _send(action: str, ipc_path: Path, timeout: float, **fields) -> dict:
    info = _ipc(ipc_path)
    payload = {"token": info["token"], "action": action, **fields}
    with socket.create_connection(("127.0.0.1", int(info["port"])), timeout=timeout) as s:
        s.sendall((json.dumps(payload) + "\n").encode("utf-8"))
        buf = b""
        while not buf.endswith(b"\n"):
            chunk = s.recv(1 << 20)
            if not chunk:
                break
            buf += chunk
    text = buf.decode("utf-8", "replace").strip()
    if text == "ok":
        return {"ok": True}
    if not text:
        return {"ok": False, "error": "no reply (probe disabled or request rejected)"}
    return json.loads(text)


def deep_link(url: str, ipc_path: Path | None = None) -> dict:
    return send("deep_link", ipc_path, url=url)


def inspect_until(ready: Callable[[dict], bool], timeout: float, ipc_path: Path | None = None) -> dict:
    """Return the first ready frame, or the last observed frame at the deadline."""
    deadline = time.monotonic() + timeout
    while True:
        data = send("probe_inspect", ipc_path)
        remaining = deadline - time.monotonic()
        if (data.get("ok") and ready(data)) or remaining <= 0:
            return data
        time.sleep(min(0.075, remaining))


def markdown_ready(data: dict) -> bool:
    return any(
        e["flx"].startswith("channel.channel-header.channel-name") and e.get("text") == "markdown"
        for e in data.get("elements", [])
    )


def pid(ipc_path: Path | None = None) -> int:
    return int(_ipc(ipc_path)["pid"])


def _enum_pid_windows(target_pid: int) -> list[tuple[int, int, str]]:
    """Returns [(area, hwnd, title)] for visible top-level windows of target_pid, largest first."""
    import ctypes  # noqa: PLC0415
    import ctypes.wintypes as wt  # noqa: PLC0415

    user32 = ctypes.windll.user32
    found: list[tuple[int, int, str]] = []

    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def _enum_cb(hwnd: int, _lparam: int) -> bool:
        if not user32.IsWindowVisible(hwnd):
            return True
        wpid = wt.DWORD(0)
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(wpid))
        if wpid.value == target_pid:
            rect = wt.RECT()
            if user32.GetWindowRect(hwnd, ctypes.byref(rect)):
                area = max(0, rect.right - rect.left) * max(0, rect.bottom - rect.top)
                if area > 10_000:
                    length = user32.GetWindowTextLengthW(hwnd)
                    buf = ctypes.create_unicode_buffer(length + 1)
                    if length > 0:
                        user32.GetWindowTextW(hwnd, buf, length + 1)
                    found.append((area, hwnd, buf.value))
        return True

    user32.EnumWindows(_enum_cb, 0)
    found.sort(key=lambda item: item[0], reverse=True)
    return found


def _select_window_hwnd(windows: list[tuple[int, int, str]], window: str | None) -> int | None:
    if not windows:
        return None
    if not window:
        return windows[0][1]
    needle = window.strip().lower()
    if needle == "popout":
        aux = windows[1:]
        if not aux:
            return None
        for _area, hwnd, title in aux:
            low = title.lower()
            if any(k in low for k in ("popout", "voice", "video", "stream", "call")):
                return hwnd
        return aux[0][1]
    for _area, hwnd, title in windows:
        if needle in title.lower():
            return hwnd
    return None


def _find_window_for_pid(target_pid: int, window: str | None = None, timeout_s: float = 5.0) -> int:
    deadline = time.monotonic() + timeout_s
    last_titles: list[str] = []
    while time.monotonic() < deadline:
        windows = _enum_pid_windows(target_pid)
        last_titles = [t for _, _, t in windows]
        hwnd = _select_window_hwnd(windows, window)
        if hwnd is not None:
            return hwnd
        time.sleep(0.05)
    if window:
        raise RuntimeError(f"No visible window matching {window!r} for PID {target_pid} (found: {last_titles})")
    raise RuntimeError(f"No visible top-level window found for PID {target_pid}")


def _capture_hwnd_to_png(hwnd: int, out_path: Path) -> tuple[int, int]:
    import ctypes  # noqa: PLC0415
    import ctypes.wintypes as wt  # noqa: PLC0415
    from PIL import Image  # noqa: PLC0415

    pw_render_full_content = 0x00000002
    dib_rgb_colors = 0
    bi_rgb = 0
    srccopy = 0x00CC0020

    class BitmapInfoHeader(ctypes.Structure):
        _fields_ = [
            ("biSize", wt.DWORD),
            ("biWidth", wt.LONG),
            ("biHeight", wt.LONG),
            ("biPlanes", wt.WORD),
            ("biBitCount", wt.WORD),
            ("biCompression", wt.DWORD),
            ("biSizeImage", wt.DWORD),
            ("biXPelsPerMeter", wt.LONG),
            ("biYPelsPerMeter", wt.LONG),
            ("biClrUsed", wt.DWORD),
            ("biClrImportant", wt.DWORD),
        ]

    class BitmapInfo(ctypes.Structure):
        _fields_ = [("bmiHeader", BitmapInfoHeader), ("bmiColors", wt.DWORD * 3)]

    user32 = ctypes.windll.user32
    gdi32 = ctypes.windll.gdi32
    try:
        user32.SetProcessDPIAware()
    except Exception:
        pass

    rect = wt.RECT()
    if not user32.GetWindowRect(hwnd, ctypes.byref(rect)):
        raise RuntimeError(f"GetWindowRect failed for HWND {hwnd}")
    width = rect.right - rect.left
    height = rect.bottom - rect.top
    if width <= 0 or height <= 0:
        raise RuntimeError(f"Invalid window rect {width}x{height} for HWND {hwnd}")

    hwnd_dc = user32.GetWindowDC(hwnd)
    mem_dc = gdi32.CreateCompatibleDC(hwnd_dc)
    bmp = gdi32.CreateCompatibleBitmap(hwnd_dc, width, height)
    old_bmp = gdi32.SelectObject(mem_dc, bmp)
    try:
        ok = user32.PrintWindow(hwnd, mem_dc, pw_render_full_content)
        if not ok:
            gdi32.BitBlt(mem_dc, 0, 0, width, height, hwnd_dc, 0, 0, srccopy)

        bmi = BitmapInfo()
        bmi.bmiHeader.biSize = ctypes.sizeof(BitmapInfoHeader)
        bmi.bmiHeader.biWidth = width
        bmi.bmiHeader.biHeight = -height  # top-down DIB
        bmi.bmiHeader.biPlanes = 1
        bmi.bmiHeader.biBitCount = 32
        bmi.bmiHeader.biCompression = bi_rgb

        buf = ctypes.create_string_buffer(width * height * 4)
        rows = gdi32.GetDIBits(mem_dc, bmp, 0, height, buf, ctypes.byref(bmi), dib_rgb_colors)
        if rows != height:
            raise RuntimeError(f"GetDIBits returned {rows} rows, expected {height}")

        img = Image.frombuffer("RGBA", (width, height), buf.raw, "raw", "BGRA", 0, 1).convert("RGB")
        client_rect = wt.RECT()
        pt = wt.POINT(0, 0)
        if user32.GetClientRect(hwnd, ctypes.byref(client_rect)) and user32.ClientToScreen(
            hwnd, ctypes.byref(pt)
        ):
            cl = max(0, pt.x - rect.left)
            ct = max(0, pt.y - rect.top)
            cr = min(width, cl + (client_rect.right - client_rect.left))
            cb = min(height, ct + (client_rect.bottom - client_rect.top))
            if cr > cl and cb > ct:
                img = img.crop((cl, ct, cr, cb))
                width, height = img.size
        out_path.parent.mkdir(parents=True, exist_ok=True)
        img.save(out_path, format="PNG")
        return width, height
    finally:
        gdi32.SelectObject(mem_dc, old_bmp)
        gdi32.DeleteObject(bmp)
        gdi32.DeleteDC(mem_dc)
        user32.ReleaseDC(hwnd, hwnd_dc)


def screenshot(out: Path, ipc_path: Path | None = None, window: str | None = None) -> Path:
    """Captures the Rust window client area via PrintWindow (works while occluded)."""
    hwnd = _find_window_for_pid(pid(ipc_path), window=window, timeout_s=5.0)
    _capture_hwnd_to_png(hwnd, out)
    return out


def shot_via_broker(out: Path, lane: int | None = None, window: str | None = None) -> dict:
    """Off the interactive desktop EnumWindows cannot see the client; ask the user-desktop broker."""
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import env  # noqa: PLC0415

    out = out if out.is_absolute() else Path.cwd() / out
    extra = [str(out)]
    resolved_lane = _lanes.resolve_lane(lane)
    if resolved_lane:
        extra += ["--lane", str(resolved_lane)]
    if window:
        extra += ["--window", window]
    code, text = env.submit_broker_request("shot", extra)
    if code == 0 and out.is_file():
        return {"ok": True, "file": str(out)}
    return {"ok": False, "error": f"broker shot failed (exit {code}): {text[-300:]}"}


def shot(out: Path, ipc_path: Path | None = None, window: str | None = None) -> dict:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import env  # noqa: PLC0415

    lane = _lanes.resolve_lane()
    if ipc_path is None and (os.environ.get("FLUXER_ENV_FORCE_BROKER") == "1" or not env.on_interactive_desktop()):
        return shot_via_broker(out, lane=lane, window=window)
    try:
        return {"ok": True, "file": str(screenshot(out, ipc_path, window=window))}
    except RuntimeError as exc:
        return {"ok": False, "error": str(exc)}


def wake_a11y(ipc_path: Path | None = None) -> bool:
    """Send WM_GETOBJECT (UiaRootObjectId) so AccessKit activates on hidden desktops."""
    if sys.platform != "win32":
        return False
    try:
        import ctypes  # noqa: PLC0415

        hwnd = _find_window_for_pid(pid(ipc_path), timeout_s=3.0)
        res = ctypes.c_size_t(0)
        ok = ctypes.windll.user32.SendMessageTimeoutW(
            ctypes.c_void_p(hwnd),
            0x003D,  # WM_GETOBJECT
            ctypes.c_size_t(0),
            ctypes.c_ssize_t(-25),  # UiaRootObjectId
            2,  # SMTO_ABORTIFHUNG
            2000,
            ctypes.byref(res),
        )
        return bool(ok)
    except Exception:
        return False


def main(argv: list[str]) -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    ipc_override: Path | None = None
    cleaned: list[str] = []
    i = 0
    while i < len(argv):
        if argv[i] == "--lane" and i + 1 < len(argv):
            os.environ["FLUXER_LANE"] = str(_lanes.resolve_lane(argv[i + 1]))
            i += 2
        elif argv[i] == "--ipc" and i + 1 < len(argv):
            ipc_override = Path(argv[i + 1])
            i += 2
        else:
            cleaned.append(argv[i])
            i += 1
    if not cleaned:
        print(__doc__)
        return 2
    cmd, rest = cleaned[0], cleaned[1:]
    if cmd == "inspect":
        r = send("probe_inspect", ipc_override)
    elif cmd == "resize":
        r = send("probe_resize", ipc_override, w=float(rest[0]), h=float(rest[1]))
    elif cmd == "click":
        r = send("probe_click", ipc_override, flx=rest[0], **({"index": int(rest[1])} if len(rest) > 1 else {}))
    elif cmd in ("right-click", "rclick"):
        r = send("probe_right_click", ipc_override, flx=rest[0], **({"index": int(rest[1])} if len(rest) > 1 else {}))
    elif cmd == "dblclick":
        r = send("probe_dblclick", ipc_override, flx=rest[0], **({"index": int(rest[1])} if len(rest) > 1 else {}))
    elif cmd == "drag":
        r = send(
            "probe_drag",
            ipc_override,
            flx=rest[0],
            to_x=float(rest[1]),
            to_y=float(rest[2]),
            **({"index": int(rest[3])} if len(rest) > 3 else {}),
            **({"steps": int(rest[4])} if len(rest) > 4 else {}),
        )
    elif cmd == "hover":
        r = send("probe_hover", ipc_override, flx=rest[0], **({"index": int(rest[1])} if len(rest) > 1 else {}))
    elif cmd == "scroll-into-view" and 1 <= len(rest) <= 2:
        r = send("probe_scroll_into_view", ipc_override, flx=rest[0], index=int(rest[1]) if len(rest) > 1 else 0)
    elif cmd == "scroll" and 2 <= len(rest) <= 5:
        r = send(
            "probe_scroll",
            ipc_override,
            flx=rest[0],
            dy=float(rest[1]),
            unit=rest[2] if len(rest) > 2 else "lines",
            count=int(rest[3]) if len(rest) > 3 else 1,
            interval_ms=int(rest[4]) if len(rest) > 4 else 60,
        )
    elif cmd == "key":
        r = send("probe_key", ipc_override, keystroke=rest[0])
    elif cmd == "type" and len(rest) == 1:
        r = send("probe_app", ipc_override, cmd="type", args={"text": rest[0]})
    elif cmd == "link":
        r = deep_link(rest[0], ipc_override)
    elif cmd == "shot":
        win_filter: str | None = None
        shot_out: str | None = None
        j = 0
        while j < len(rest):
            if rest[j] == "--window" and j + 1 < len(rest):
                win_filter = rest[j + 1]
                j += 2
            elif shot_out is None:
                shot_out = rest[j]
                j += 1
            else:
                print(__doc__)
                return 2
        if not shot_out:
            print(__doc__)
            return 2
        r = shot(Path(shot_out), ipc_override, window=win_filter)
    else:
        print(__doc__)
        return 2
    print(json.dumps(r, ensure_ascii=False, indent=1))
    return 0 if r.get("ok") else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
