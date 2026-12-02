"""P0 core-feature scenario runner: drives the Rust client (tester1) and the test server (tester2) end to end.

    python -I tools/parity_lab/scenario.py --list
    python -I tools/parity_lab/scenario.py run message            # one scenario
    python -I tools/parity_lab/scenario.py run all [--timeout 90]  # every scenario, one table line each
    python -I tools/parity_lab/scenario.py run --suite smoke       # release smoke: voice, message, screen-share

Rust side (tester1) uses the probe IPC (`probe_api.py`, client started by `env.py`/`cycle.py` with the probe on);
the other account (tester2) and server state go through the official app's session (`cdp_rest.mjs`, CDP 9334).
Test server and test accounts only. Messages land in the test guild's `#general` and `Voice Room`.

Output: one `name STATUS sec detail` line per scenario and `target/parity-tmp/scenario/<time>/summary.json`
(`{total_sec, longest_step, head, steps:[{name,status,first_status,detail,sec,evidence}]}`) plus screenshots.
Afterwards the client is restored (dark theme, `#markdown`, voice left, forced focus released).
"""

from __future__ import annotations

import argparse
import json
import struct
import subprocess
import sys
import threading
import time
import zlib
from collections.abc import Callable
from contextlib import contextmanager
from datetime import datetime
from pathlib import Path
from urllib.parse import quote

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import probe_api as p  # noqa: E402

TEXT_CHANNEL = "general"
VOICE_CHANNEL = "Voice Room"
THUMB_UP = "\U0001f44d"

# Account names of the selected lane (lane 0: tester1 on Rust, tester2 on the official app; lane 2: tester4/tester6).
RUST_USER = "tester1"
OFFICIAL_USER = "tester2"


def apply_lane() -> None:
    global RUST_USER, OFFICIAL_USER
    import lanes as _lanes  # noqa: PLC0415

    lane = _lanes.get_lane()
    RUST_USER, OFFICIAL_USER = lane.rust_account, lane.official_account


class Skip(Exception):
    """Scenario cannot be judged here (reason is the detail)."""


class Ctx:
    def __init__(self, out: Path) -> None:
        self.out = out
        self.evidence: dict = {}
        self.notes: list[str] = []
        self._tester1: str | None = None

    def shot(self, name: str) -> str:
        path = self.out / f"{self.current}_{name}.png"
        p.shot(path)
        self.evidence.setdefault("shots", []).append(path.name)
        return path.name

    @property
    def rest(self) -> p.Rest:
        return p.rest()

    @property
    def tester1_id(self) -> str:
        if self._tester1 is None:
            r = self.rest.get(f"/guilds/{p.guild_id()}/members?limit=100")
            if r.ok and isinstance(r.json, list):
                for m in r.json:
                    if m.get("user", {}).get("username") == RUST_USER:
                        self._tester1 = m["user"]["id"]
            if self._tester1 is None:
                raise Skip("tester1 user id not found via REST")
        return self._tester1

    current = ""


def marker(tag: str) -> str:
    return f"[scn-{tag}-{datetime.now():%H%M%S}]"


def server_messages(ctx: Ctx, channel: str, limit: int = 15) -> list[dict]:
    r = ctx.rest.get(f"/channels/{p.channel_id(channel)}/messages?limit={limit}")
    return r.json if r.ok and isinstance(r.json, list) else []


def find_server(ctx: Ctx, channel: str, needle: str, author: str | None = None) -> dict | None:
    for m in server_messages(ctx, channel):
        if needle in (m.get("content") or "") and (author is None or m["author"]["username"] == author):
            return m
    return None


def client_msgs(last: int = 12) -> list[dict]:
    r = p.app("state", channels=[], last=last)
    return r.get("messages", []) if r.get("ok") else []


def find_client(needle: str) -> dict | None:
    return next((m for m in client_msgs() if needle in m["content"]), None)


def tester2_post(ctx: Ctx, channel: str, content: str) -> dict:
    r = ctx.rest.post(f"/channels/{p.channel_id(channel)}/messages", {"content": content})
    if not r.ok:
        raise AssertionError(f"tester2 POST failed: HTTP {r.status} {r.error}")
    return r.json


def must(cond: object, why: str) -> None:
    if not cond:
        raise AssertionError(why)


def message_text_elements() -> int:
    return len(p.elements("channel.user-message.message-text"))


# --------------------------------------------------------------------------------------------- scenarios


def sc_message(ctx: Ctx) -> str:
    """1. Korean message tester1 -> server (REST), tester2 message -> live in the Rust view."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    mk = marker("msg")
    text = f"{mk} 한글 전송 테스트 ✓"
    p.set_text(text)
    must(p.state().get("composer_text") == text, "composer text IPC mismatch")
    p.submit()
    srv = p.wait(lambda: find_server(ctx, TEXT_CHANNEL, mk, RUST_USER), 10)
    must(srv, "tester1 message not found on the server")
    must(srv["content"] == text, f"server content differs: {srv['content']!r}")
    own = p.wait(lambda: find_client(mk), 5)
    must(own, "own message missing in the client view model")
    t2 = f"{mk} 수신 확인 ✓ tester2"
    tester2_post(ctx, TEXT_CHANNEL, t2)
    live = p.wait(lambda: find_client("수신 확인 ✓ tester2"), 8)
    must(live, "tester2 message did not arrive live in the Rust client")
    time.sleep(0.4)
    n = message_text_elements()
    must(n >= 2, f"only {n} rendered message-text elements")
    ctx.shot("after")
    ctx.evidence["rest"] = ["GET /channels/{c}/messages", "POST /channels/{c}/messages (tester2)"]
    ctx.evidence["flx"] = ["channel.user-message.message-text"]
    return f"서버 REST 수신 일치(한글), tester2 실시간 수신 표시(message-text {n}개)"


def sc_reaction(ctx: Ctx) -> str:
    """2a. Reaction added by tester2 shows as a pill; tester1 toggles it on and off through the pill."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    mk = marker("react")
    msg = tester2_post(ctx, TEXT_CHANNEL, f"{mk} reaction target")
    mid, cid = msg["id"], p.channel_id(TEXT_CHANNEL)
    must(p.wait(lambda: find_client(mk), 8), "target message not shown")
    emoji_path = f"/channels/{cid}/messages/{mid}/reactions/{quote(THUMB_UP)}/@me"
    must(ctx.rest.put(emoji_path).ok, "tester2 PUT reaction failed")

    def reaction() -> dict | None:
        m = find_client(mk)
        return next((r for r in (m or {}).get("reactions", []) if r["emoji"] == THUMB_UP), None)

    must(p.wait(reaction, 8), "tester2 reaction did not arrive live")
    time.sleep(0.5)
    pills = p.elements("channel.message-reactions.message-reaction-item.reaction-button.click")
    must(pills, "no reaction pill rendered")
    ctx.shot("pill")
    pill = max(pills, key=lambda e: e["rect"][1])  # newest message is lowest
    p.click_el(pill)
    r = p.wait(lambda: (x := reaction()) and x["me"] and x["count"] == 2 and x, 8)
    must(r, f"toggle on failed (state={reaction()})")
    srv = ctx.rest.get(f"/channels/{cid}/messages/{mid}").json or {}
    srv_count = next((x["count"] for x in srv.get("reactions", []) if x["emoji"]["name"] == THUMB_UP), 0)
    must(srv_count == 2, f"server reaction count {srv_count} after tester1 toggle on")
    pill = max(p.elements("channel.message-reactions.message-reaction-item.reaction-button.click"), key=lambda e: e["rect"][1])
    p.click_el(pill)
    r = p.wait(lambda: (x := reaction()) and not x["me"] and x["count"] == 1 and x, 8)
    must(r, f"toggle off failed (state={reaction()})")
    ctx.rest.delete(emoji_path)
    ctx.evidence["rest"] = ["PUT/DELETE .../reactions/{emoji}/@me (tester2)", "GET .../messages/{m}"]
    return "tester2 반응 실시간 pill 표시, tester1 pill 클릭 토글 on(2)/off(1) 서버 일치"


def sc_mention(ctx: Ctx) -> str:
    """2b. A mention received in a channel that is not open raises the unread/mention counters."""
    must(p.open_channel("announcements"), "could not open #announcements")
    cid = p.channel_id(TEXT_CHANNEL)
    base = p.state(channels=[cid])
    base_total = base["mention_total"]
    mk = marker("mention")
    tester2_post(ctx, TEXT_CHANNEL, f"<@{ctx.tester1_id}> {mk} 멘션 알림 테스트")

    def got() -> dict | None:
        s = p.state(channels=[cid])
        c = s["channels"][0]
        return s if c["mentions"] >= 1 and s["mention_total"] > base_total else None

    s = p.wait(got, 10)
    must(s, f"no mention badge in state (mentions={p.state(channels=[cid])['channels']})")
    time.sleep(0.4)
    ctx.shot("badge")
    mentions = s["channels"][0]["mentions"]
    p.open_channel(TEXT_CHANNEL)
    cleared = p.wait(lambda: p.state(channels=[cid])["channels"][0]["mentions"] == 0, 8)
    ctx.evidence["state"] = ["channels[].mentions", "mention_total"]
    return f"#general 멘션 배지 {mentions}개·합계 {s['mention_total']} 표시, 채널 열면 {'해제' if cleared else '해제 지연(미확인)'}"


def tiny_png(path: Path, size: int = 64) -> None:
    raw = b"".join(
        b"\x00" + b"".join(bytes((x * 4 % 256, y * 4 % 256, 160)) for x in range(size)) for y in range(size)
    )

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


def sc_attach(ctx: Ctx) -> str:
    """3. An image and a text file queue in the tray, upload with a message and exist on the server."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    mk = marker("attach")
    tag = mk.strip("[]")
    png, txt = ctx.out / f"{tag}.png", ctx.out / f"{tag}.txt"
    tiny_png(png)
    txt.write_text("scenario attachment 한글\n", encoding="utf-8")
    r = p.attach([png, txt])
    must(r.get("ok") and r.get("queued") == 2, f"tray did not queue 2 files: {r}")
    time.sleep(0.5)
    must(p.elements("channel.channel-attachment-area.sortable-attachment-item"), "no tray items rendered")
    ctx.shot("tray")
    p.set_text(f"{mk} 첨부 업로드")
    p.submit()
    names = {png.name, txt.name}
    srv = p.wait(lambda: find_server(ctx, TEXT_CHANNEL, mk, RUST_USER), 15)
    must(srv, "uploaded message not found on the server")
    got = {a["filename"] for a in srv.get("attachments", [])}
    must(names <= got, f"server attachments {sorted(got)} lack {sorted(names - got)}")
    shown = p.wait(lambda: (m := find_client(mk)) and set(m["attachments"]) >= names and m, 8)
    must(shown, "attachments not shown in the client view model")
    time.sleep(0.6)
    ctx.shot("sent")
    ctx.evidence["rest"] = ["POST /channels/{c}/messages (multipart)", "GET /channels/{c}/messages"]
    return f"트레이 2개 대기 → 업로드 → 서버 첨부 {sorted(got)} 확인, 화면 반영"


def sc_paste(ctx: Ctx) -> str:
    """3b. Clipboard image pasted with Ctrl+V into the composer queues as an attachment."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    mk = marker("paste")
    png = ctx.out / "paste.png"
    tiny_png(png, 96)
    ps = (
        "Add-Type -AssemblyName System.Windows.Forms,System.Drawing;"
        f"[System.Windows.Forms.Clipboard]::SetImage([System.Drawing.Image]::FromFile('{png}'))"
    )
    r = subprocess.run(["powershell", "-NoProfile", "-STA", "-Command", ps], capture_output=True, text=True, timeout=30)
    if r.returncode != 0:
        raise Skip(f"clipboard image could not be set: {r.stderr.strip()[:120]}")
    comp = p.elements("channel.lexical-channel-textarea-content.flx-channel-textarea-composer")
    must(comp, "composer not found")
    p.click_el(comp[0])
    p.key("ctrl-v")
    ok = p.wait(lambda: p.state().get("attachments", 0) >= 1, 6)
    must(ok, "pasted image did not queue as an attachment")
    ctx.shot("tray")
    p.set_text(f"{mk} 붙여넣기 업로드")
    p.submit()
    srv = p.wait(lambda: find_server(ctx, TEXT_CHANNEL, mk, RUST_USER), 15)
    must(srv and srv.get("attachments"), "pasted upload not on the server")
    atts = srv["attachments"]
    # The Windows clipboard holds a bitmap; the official client uploads it as PNG.
    bad = [a for a in atts if not a["filename"].lower().endswith(".png") or (a.get("content_type") or "image/png") != "image/png"]
    must(not bad, f"pasted image was not uploaded as PNG: {[(a['filename'], a.get('content_type')) for a in bad]}")
    return f"클립보드 이미지 Ctrl+V → 트레이 → 서버 첨부 {[a['filename'] for a in atts]} (PNG 판정 통과)"


def sc_reconnect(ctx: Ctx) -> str:
    """4. Forced gateway reconnect, then messages flow both ways."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    before = p.state()
    r = p.reconnect()
    must(r.get("ok"), f"reconnect IPC failed: {r}")

    def back() -> dict | None:
        s = p.state()
        return s if s["gateway_reconnects"] > before["gateway_reconnects"] and s["connection"] == "Online" and s["gateway_readies"] > before["gateway_readies"] else None

    s = p.wait(back, 40, interval=0.5)
    must(s, f"gateway did not reconnect (state={ {k: p.state()[k] for k in ('connection', 'gateway_reconnects', 'gateway_readies')} })")
    mk = marker("reconn")
    tester2_post(ctx, TEXT_CHANNEL, f"{mk} after reconnect tester2")
    must(p.wait(lambda: find_client("after reconnect tester2"), 10), "tester2 message not received after reconnect")
    p.set_text(f"{mk} after reconnect tester1")
    p.submit()
    must(p.wait(lambda: find_server(ctx, TEXT_CHANNEL, mk + " after reconnect tester1", RUST_USER), 10), "tester1 message not on server after reconnect")
    ctx.evidence["state"] = ["gateway_reconnects", "gateway_readies", "connection"]
    return f"강제 재연결 후 Online 복구(reconnects +{s['gateway_reconnects'] - before['gateway_reconnects']}, ready +{s['gateway_readies'] - before['gateway_readies']}), 양방향 송수신 정상"


def sc_voice(ctx: Ctx) -> str:
    """5. Join and leave a voice channel; microphone device state is recorded (no real audio checked)."""
    vid, gid = p.channel_id(VOICE_CHANNEL), p.guild_id()
    before = p.state()
    muted_before = before["voice"]["self_mute"]
    p.link(f"fluxer://scene/voice/{gid}/{vid}")
    joined = p.wait(lambda: (s := p.state())["voice"]["state"] == "Connected" and s["voice"]["channel_id"] == vid and s, 25, 0.5)
    must(joined, f"voice did not connect (state={p.state()['voice']})")
    ctx.shot("joined")
    p.link("fluxer://scene/settings/voice")
    time.sleep(1.0)
    dev_rows = [e for e in p.inspect() if "voice" in e["flx"] and ("device" in e["flx"] or "select" in e["flx"])]
    ctx.shot("settings")
    p.link("fluxer://scene/close-overlays")
    s_in = p.state()
    p.link("fluxer://scene/voice-leave")
    left = p.wait(lambda: p.state()["voice"]["state"] == "Disconnected", 10)
    must(left, "voice did not disconnect")
    after = p.state()
    must(after["voice"]["self_mute"] == muted_before, "mute state not restored after leaving")
    ctx.evidence["state"] = ["voice.state", "voice.channel_id", "voice_input_device"]
    ctx.notes.append("실제 음성 송수신(소리)은 이 러너에서 확인하지 않음")
    dev = s_in["voice_input_device"] or "시스템 기본"
    return f"입장(Connected)→설정 장치 행 {len(dev_rows)}개 확인→퇴장(Disconnected), 마이크 장치={dev}, 소리 확인은 SKIP 범위"


def sc_toast(ctx: Ctx) -> str:
    """6. Mention while the window counts as inactive records a toast; an active, viewed channel does not."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    t1 = ctx.tester1_id
    detail = []
    p.focus(None)
    if p.state()["window_active"]:
        mk = marker("toastctl")
        tester2_post(ctx, TEXT_CHANNEL, f"<@{t1}> {mk} control")
        p.wait(lambda: find_client(mk), 8)
        time.sleep(1.0)
        recs = [n for n in p.state()["notifications"] if mk in n["body"] and n["outcome"] == "Toast"]
        must(not recs, "toast fired although the window is active and the channel is open")
        detail.append("활성+열린 채널은 토스트 없음")
    else:
        detail.append("창이 비활성이라 대조(활성) 생략")
    try:
        p.focus(False)
        must(not p.state()["window_active"], "focus override did not take")
        mk = marker("toast")
        tester2_post(ctx, TEXT_CHANNEL, f"<@{t1}> {mk} 토스트 알림")

        def rec() -> dict | None:
            return next((n for n in p.state()["notifications"] if mk in n["body"]), None)

        n = p.wait(rec, 10)
        must(n, "no notification record for the mention while inactive")
        must(n["outcome"] == "Toast", f"outcome is {n['outcome']}, expected Toast")
        detail.append(f"비활성 멘션 → 토스트 기록 title={n['title']!r}")
    finally:
        p.focus(None)
    ctx.evidence["state"] = ["notifications[]"]
    ctx.notes.append("OS 토스트 자체는 확인 불가: 클라이언트 내부 알림 기록(outcome=Toast)으로 판정")
    return "; ".join(detail)


# ------------------------------------------------------------------------- core2: social / server management

SCN_CH = "scn-core2-ch"
SCN_CH_EDIT = "scn-core2-ch-edit"
SCN_TOPIC = {SCN_CH: "scn-core2 topic A", SCN_CH_EDIT: "scn-core2 topic B"}


def overlay() -> str:
    return p.state().get("overlay", "?")


def click_text(prefix: str, text: str) -> None:
    """Clicks the first visible element under flx `prefix` whose text contains `text`."""
    for e in p.inspect():
        if e["flx"].startswith(prefix) and text in (e.get("text") or ""):
            p.click_el(e)
            return
    raise AssertionError(f"no element under {prefix!r} with text {text!r}")


def close_overlays() -> None:
    p.link("fluxer://scene/close-overlays")
    p.key("escape")
    time.sleep(0.3)


def guild_menu(item: str) -> None:
    """Opens the guild header popout in the markdown channel and clicks `item`."""
    must(p.open_channel("markdown"), "could not open #markdown")
    close_overlays()
    p.click("app.guild-header-shell.button.context-menu-wrapper")
    must(
        p.wait(lambda: any(e["flx"].startswith("guild.guild-header-popout.container") for e in p.inspect()), 5),
        "guild popout did not open",
    )
    click_text("guild.guild-header-popout.guild-header-popout-item.item-title", item)
    time.sleep(0.4)


def guild_channels() -> list[dict]:
    return p.state()["guilds"].get(p.guild_id(), {}).get("channels", [])


def client_channel(name: str) -> dict | None:
    return next((c for c in guild_channels() if c["name"] == name), None)


def server_channel(ctx: Ctx, cid: str) -> dict:
    r = ctx.rest.get(f"/channels/{cid}")
    must(r.ok and isinstance(r.json, dict), f"tester2 GET /channels/{cid} failed: {r.status}")
    return r.json


def ensure_scn_channel(ctx: Ctx) -> tuple[dict, bool]:
    """(channel in the client model, created_now). Creates `scn-core2-ch` through the modal if neither name exists."""
    for n in (SCN_CH, SCN_CH_EDIT):
        if c := client_channel(n):
            return c, False
    guild_menu("Create channel")
    must(p.wait(lambda: overlay() == "CreateChannel", 5), f"create-channel modal did not open (overlay={overlay()})")
    must(p.app("modal_set", field="name", text=SCN_CH).get("ok"), "modal_set name failed")
    ctx.shot("create_modal")
    must(p.app("modal_submit").get("ok"), "modal_submit failed")
    made = p.wait(lambda: client_channel(SCN_CH), 10)
    must(made, f"created channel not in the client model (overlay_info={p.state().get('overlay_info')})")
    must(p.wait(lambda: overlay() == "None", 5), f"modal did not close after create (overlay={overlay()})")
    return made, True


def sc_dm_open(ctx: Ctx) -> str:
    """7. Open the existing DM with tester2 from the DM list, exchange messages both ways."""
    t2 = ctx.rest.get("/users/@me")
    must(t2.ok, "tester2 GET /users/@me failed")
    t2_id = t2.json["id"]
    close_overlays()
    p.link("fluxer://friends")
    time.sleep(0.8)
    dms = p.state()["dms"]
    dm = next((d for d in dms if d["type"] == "Dm" and any(r["id"] == t2_id for r in d["recipients"])), None)
    must(dm, f"no DM with tester2 in the client model (dms={dms})")
    name = next(
        (
            e
            for e in p.inspect()
            if e["flx"].startswith("channel.direct-message.dm-list-item.dm-item-name-text") and e.get("text") == OFFICIAL_USER
        ),
        None,
    )
    must(name, "DM list row for tester2 not rendered")
    p.click_el(name)
    must(
        p.wait(lambda: p.state()["channel_id"] == dm["channel_id"] and p.state()["channel_kind"] == "Dm", 8),
        f"DM not opened (state channel={p.state()['channel_id']})",
    )
    must(p.wait_text(OFFICIAL_USER, 6, "channel.channel-header"), "DM header does not show tester2")
    srv_ids = {c["id"] for c in (ctx.rest.get("/users/@me/channels").json or [])}
    must(dm["channel_id"] in srv_ids, "tester2 does not list the same DM channel")
    mk = marker("dm")
    r = ctx.rest.post(f"/channels/{dm['channel_id']}/messages", {"content": f"{mk} DM 수신 tester2"})
    must(r.ok, f"tester2 DM POST failed: {r.status}")
    must(p.wait(lambda: find_client(f"{mk} DM 수신 tester2"), 8), "tester2 DM message did not arrive live")
    p.set_text(f"{mk} DM 전송 tester1")
    p.submit()

    def sent() -> bool:
        msgs = ctx.rest.get(f"/channels/{dm['channel_id']}/messages?limit=10").json or []
        return any(f"{mk} DM 전송 tester1" in m.get("content", "") and m["author"]["username"] == RUST_USER for m in msgs)

    must(p.wait(sent, 10), "tester1 DM message not on the server")
    time.sleep(0.4)
    ctx.shot("dm")
    ctx.evidence["state"] = ["dms[]", "channel_id", "channel_kind"]
    ctx.evidence["rest"] = ["GET /users/@me", "GET /users/@me/channels", "POST/GET /channels/{dm}/messages"]
    return "DM 행 클릭→열림(Dm, 헤더 tester2), 기존 DM 채널 재사용, 양방향 송수신 정상"


def sc_invite_create(ctx: Ctx) -> str:
    """8. Guild menu > Invite members generates a link that tester2 can resolve through the API."""
    guild_menu("Invite members")
    must(p.wait(lambda: overlay() == "InviteMembers", 5), f"invite modal did not open (overlay={overlay()})")
    info = p.wait(lambda: (i := p.state().get("overlay_info")) and i.get("code") and i, 10)
    must(info, f"invite code not generated (overlay_info={p.state().get('overlay_info')})")
    time.sleep(0.4)
    ctx.shot("modal")
    code = info["code"]
    r = ctx.rest.get(f"/invites/{code}")
    must(r.ok and isinstance(r.json, dict), f"tester2 GET /invites/<code> failed: {r.status}")
    inv = r.json
    gid = (inv.get("guild") or {}).get("id") or inv.get("guild_id")
    cid = (inv.get("channel") or {}).get("id") or inv.get("channel_id")
    must(gid == p.guild_id(), f"invite guild {gid} != test guild")
    must(cid == info["channel_id"], f"invite channel {cid} != modal channel {info['channel_id']}")
    close_overlays()
    ctx.evidence["rest"] = ["GET /invites/{code} (tester2)"]
    ctx.notes.append("초대는 앱 기본(7일·무제한)으로 생성되며 삭제하지 않음(초대 취소는 T3)")
    return "초대 모달 열림→링크 자동 생성→tester2 GET /invites/{code} 200, 길드·채널 일치"


def sc_invite_preview(ctx: Ctx) -> str:
    """9. Invite deep link opens the join dialog with the guild preview; the actual join is SKIPped (both accounts are members)."""
    gid, cid = p.guild_id(), p.channel_id("general")
    r = ctx.rest.post(f"/channels/{cid}/invites", {"max_age": 1800, "max_uses": 1})
    if not r.ok:
        raise Skip(f"tester2 cannot create an invite (HTTP {r.status}); join dialog not exercised")
    code = r.json["code"]
    close_overlays()
    p.link(f"fluxer://invite/{code}")
    must(p.wait(lambda: overlay() == "JoinGuild", 6), f"join dialog did not open (overlay={overlay()})")
    info = p.wait(lambda: (i := p.state().get("overlay_info")) and i.get("preview_guild") and i, 10)
    must(info, f"no guild preview in the join dialog (overlay_info={p.state().get('overlay_info')})")
    must(info["preview_guild_id"] == gid, f"preview guild {info['preview_guild_id']} != test guild")
    ctx.shot("preview")
    close_overlays()
    ctx.notes.append("실제 참가(POST /invites/{code})는 시험 계정 2개가 이미 멤버라 SKIP, 길드 탈퇴는 T3")
    return f"초대 딥링크→참가 대화상자에 길드 미리보기 '{info['preview_guild']}' 표시(참가 실행은 SKIP)"


def sc_channel_create(ctx: Ctx) -> str:
    """10. Create channel `scn-core2-ch` through the modal (reused if it already exists)."""
    existing = client_channel(SCN_CH) or client_channel(SCN_CH_EDIT)
    if existing:
        guild_menu("Create channel")
        must(p.wait(lambda: overlay() == "CreateChannel", 5), f"create-channel modal did not open (overlay={overlay()})")
        ctx.shot("modal")
        close_overlays()
        ch, created = existing, False
    else:
        ch, created = ensure_scn_channel(ctx)
    srv = server_channel(ctx, ch["id"])
    must(
        srv["name"] in (SCN_CH, SCN_CH_EDIT) and srv["type"] == 0,
        f"server channel mismatch: {srv.get('name')} type={srv.get('type')}",
    )
    p.open_channel("markdown")
    names = p.texts("app.channel-item-content.channel-name")
    must(ch["name"] in names, f"sidebar does not list {ch['name']} (rows={names})")
    ctx.shot("sidebar")
    ctx.evidence["state"] = ["guilds{}.channels[]", "overlay", "overlay_info"]
    ctx.evidence["rest"] = ["GET /channels/{c} (tester2)"]
    how = "모달→이름 입력→생성" if created else "이미 있음(재사용), 생성 모달 열림 확인"
    return f"{how}: '{ch['name']}' 서버(type 0)·사이드바 표시"


def sc_channel_edit(ctx: Ctx) -> str:
    """11. Edit name and topic through the edit modal, toggling between `scn-core2-ch` and `scn-core2-ch-edit`."""
    ch, _ = ensure_scn_channel(ctx)
    new_name = SCN_CH_EDIT if ch["name"] == SCN_CH else SCN_CH
    new_topic = SCN_TOPIC[new_name]
    close_overlays()
    p.link(f"fluxer://scene/channel-settings/{p.guild_id()}/{ch['id']}/overview")
    must(p.wait(lambda: overlay() == "EditChannel", 6), f"edit modal did not open (overlay={overlay()})")
    ctx.shot("modal")
    must(p.app("modal_set", field="name", text=new_name).get("ok"), "modal_set name failed")
    must(p.app("modal_set", field="topic", text=new_topic).get("ok"), "modal_set topic failed")
    must(p.app("modal_submit").get("ok"), "modal_submit failed")

    def done() -> dict | None:
        c = client_channel(new_name)
        return c if c and c["topic"] == new_topic and overlay() == "None" else None

    must(
        p.wait(done, 10),
        f"edit not reflected (client={client_channel(new_name)}, overlay={overlay()}, info={p.state().get('overlay_info')})",
    )
    srv = server_channel(ctx, ch["id"])
    must(srv["name"] == new_name and srv.get("topic") == new_topic, f"server has name={srv['name']!r} topic={srv.get('topic')!r}")
    p.open_channel("markdown")
    must(new_name in p.texts("app.channel-item-content.channel-name"), "sidebar did not show the new name")
    ctx.shot("sidebar")
    ctx.evidence["rest"] = ["GET /channels/{c} (tester2)"]
    return f"'{ch['name']}'→'{new_name}', 주제 '{new_topic}' 저장→서버·클라이언트·사이드바 일치"


def sc_roles_view(ctx: Ctx) -> str:
    """12. The guild roles modal opens (view only, nothing is saved) and the client roles match the server's."""
    gid = p.guild_id()
    close_overlays()
    p.link(f"fluxer://scene/guild-settings/{gid}/roles")
    must(p.wait(lambda: overlay() == "Access", 6), f"roles modal did not open (overlay={overlay()})")
    time.sleep(0.6)
    ctx.shot("roles")
    roles = p.state()["guilds"][gid]["roles"]
    srv = ctx.rest.get(f"/guilds/{gid}/roles")
    must(srv.ok and isinstance(srv.json, list), f"tester2 GET /guilds/{{g}}/roles failed: {srv.status}")
    c_names, s_names = sorted(r["name"] for r in roles), sorted(r["name"] for r in srv.json)
    must(c_names == s_names, f"client roles {c_names} != server roles {s_names}")
    must(any(r["id"] == gid for r in roles), "@everyone role (id == guild id) missing")
    close_overlays()
    ctx.evidence["state"] = ["guilds{}.roles[]", "overlay"]
    ctx.notes.append("역할 생성·권한 저장은 T3라 실행하지 않음(모달 열림·목록 일치까지)")
    return f"역할 모달 열림, 클라이언트 역할 {c_names} = 서버 역할 목록"


def sc_channel_permissions_view(ctx: Ctx) -> str:
    """13. The channel permissions tab opens (view only) and the overwrite count matches the server."""
    gid, cid = p.guild_id(), p.channel_id("markdown")
    close_overlays()
    p.link(f"fluxer://scene/channel-settings/{gid}/{cid}/permissions")
    must(p.wait(lambda: overlay() == "Access", 6), f"permissions modal did not open (overlay={overlay()})")
    time.sleep(0.6)
    ctx.shot("permissions")
    c = next(x for x in p.state()["guilds"][gid]["channels"] if x["id"] == cid)
    srv = server_channel(ctx, cid)
    n_srv = len(srv.get("permission_overwrites") or [])
    must(c["overwrites"] == n_srv, f"overwrites client {c['overwrites']} != server {n_srv}")
    close_overlays()
    ctx.evidence["state"] = ["guilds{}.channels[].overwrites", "overlay"]
    ctx.notes.append("권한 스위치 변경·저장은 T3라 실행하지 않음")
    return f"권한 모달 열림(overlay=Access), overwrite {n_srv}개 서버와 일치"


def sc_friends_view(ctx: Ctx) -> str:
    """14. Friends screen renders its tabs and the client relationship set equals the server's (no request is sent)."""
    close_overlays()
    p.link("fluxer://friends")
    time.sleep(0.8)
    tabs = [e for e in p.inspect() if e["flx"].startswith("channel.direct-message.dm-friends-view.tab-button")]
    must(len(tabs) >= 4, f"expected >= 4 friends tabs, found {len(tabs)}")
    srv = ctx.rest.get("/users/@me/relationships")
    must(srv.ok and isinstance(srv.json, list), f"tester2 GET relationships failed: {srv.status}")
    mine = {f["id"]: f["type"] for f in p.state()["friends"]}
    t2 = ctx.rest.get("/users/@me").json["id"]
    theirs = {x["user"]["id"]: x["type"] for x in srv.json}  # tester2's view of tester1
    seen_by_t2 = theirs.get(ctx.tester1_id)
    got = mine.get(t2)
    # friend <-> friend; incoming request (3) on one side is outgoing (4) on the other; blocked (2) is one-sided.
    mirror = {None: None, 1: 1, 3: 4, 4: 3, 2: None}
    must(mirror.get(seen_by_t2) == got, f"relationship mismatch: tester2 sees {seen_by_t2}, client has {got}")
    ctx.shot("friends")
    ctx.evidence["state"] = ["friends[]"]
    ctx.notes.append("친구 요청·수락은 한 번 하면 되돌릴 수 없어(관계 삭제 T3) 기본 실행에서 제외")
    return f"친구 화면 탭 {len(tabs)}개, 관계 {len(mine)}건(tester2 쪽과 일치)"


def sc_group_dm(ctx: Ctx) -> str:
    """15. The create-group-DM dialog opens from the DM list; creating one needs a third account (SKIP)."""
    close_overlays()
    p.link("fluxer://friends")
    time.sleep(0.8)
    btn = "channel.direct-message.dm-list.dm-create-button.open-create-dm-modal"
    must(p.elements(btn), "create-DM button not rendered")
    p.click(btn)
    ok = p.wait(lambda: overlay() == "CreateGroupDm", 5)
    ctx.shot("modal")
    close_overlays()
    must(ok, f"create group DM dialog did not open (overlay={overlay()})")
    raise Skip("생성 대화상자 열림 확인까지 PASS, 생성은 3인째 시험 계정이 없어 SKIP(수신자 제거·나가기는 T3)")


# ------------------------------------------------------------------------- core3: OS toast, voice sound, devices, tray


def fullscreen_shot(ctx: Ctx, name: str) -> str:
    """Whole virtual desktop (the OS toast lives outside the client window); kept under target/parity-tmp only."""
    from PIL import ImageGrab

    path = ctx.out / f"{ctx.current}_{name}.png"
    ImageGrab.grab(all_screens=True).save(path)
    ctx.evidence.setdefault("shots", []).append(path.name)
    return path.name


def user_id(ctx: Ctx, username: str) -> str:
    r = ctx.rest.get(f"/guilds/{p.guild_id()}/members?limit=100")
    if r.ok and isinstance(r.json, list):
        for m in r.json:
            if m.get("user", {}).get("username") == username:
                return m["user"]["id"]
    raise Skip(f"{username} user id not found via REST")


def official_tone(*args: str) -> dict:
    r = subprocess.run(
        ["node", str(HERE / "voice_tone.mjs"), "--attach", str(_lane_cdp_port()), *args],
        capture_output=True, text=True, encoding="utf-8", timeout=200,
    )
    line = (r.stdout.strip().splitlines() or ["{}"])[-1]
    try:
        return json.loads(line)
    except json.JSONDecodeError:
        return {"error": (r.stderr or r.stdout)[-300:]}


def os_toast_added_time() -> int:
    """Windows stamps `LastNotificationAddedTime` under the AUMID's notification settings when a toast reaches the OS."""
    r = subprocess.run(
        ["reg", "query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\Fluxer.Client.Rust", "/v", "LastNotificationAddedTime"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    for ln in r.stdout.splitlines():
        if "REG_QWORD" in ln:
            return int(ln.split("REG_QWORD")[1].strip(), 16)
    return 0


def sc_toast_os(ctx: Ctx) -> str:
    """16. Mention while the window counts as inactive: notify-rust `show()` succeeds (`os_ok`) and a whole-desktop capture is kept for the visual check."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    t1 = ctx.tester1_id
    stamp0 = os_toast_added_time()
    try:
        p.focus(False)
        mk = marker("toastos")
        tester2_post(ctx, TEXT_CHANNEL, f"<@{t1}> {mk} OS 토스트")

        def rec() -> dict | None:
            n = next((n for n in p.state()["notifications"] if mk in n["body"]), None)
            return n if n and n.get("os_ok") is not None else None

        n = p.wait(rec, 12, 0.2)
        must(n, "no notification record with an OS show() result")
        shot = fullscreen_shot(ctx, "desktop")
        time.sleep(1.2)
        fullscreen_shot(ctx, "desktop2")
        must(n["outcome"] == "Toast", f"outcome is {n['outcome']}, expected Toast")
        must(n["os_ok"] is True, f"notify-rust show() failed: {n.get('os_error')}")
        stamp1 = p.wait(lambda: (t := os_toast_added_time()) > stamp0 and t, 5, 0.3)
        must(stamp1, "Windows did not record a new notification for Fluxer.Client.Rust (LastNotificationAddedTime unchanged)")
    finally:
        p.focus(None)
    ctx.evidence["state"] = ["notifications[].os_ok", "notifications[].os_error"]
    ctx.notes.append("os_ok=알림 API 호출 성공. OS 측 증거=AUMID 알림 설정 키 LastNotificationAddedTime 갱신. 배너 육안은 desktop*.png(포커스 지원·방해 금지면 배너 없이 알림 센터로 감)")
    return f"토스트 outcome=Toast, notify-rust show() 성공(os_ok=true), Windows 알림 기록(LastNotificationAddedTime) 갱신, 전체 화면 캡처 {shot}"


def window_handle():
    import csv
    import ctypes
    import io
    from ctypes import wintypes

    out = subprocess.run(["tasklist", "/FI", "IMAGENAME eq fluxer_client.exe", "/FO", "CSV", "/NH"], capture_output=True, text=True).stdout
    pids = {int(r[1]) for r in csv.reader(io.StringIO(out)) if len(r) > 1 and r[0].lower() == "fluxer_client.exe"}
    user32 = ctypes.windll.user32
    found: list[int] = []
    cb_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def enum(hwnd: int, _: int) -> bool:
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if pid.value in pids and user32.GetWindowTextLengthW(hwnd) > 0 and not user32.GetWindow(hwnd, 4):
            found.append(hwnd)
        return True

    user32.EnumWindows(cb_type(enum), 0)
    if not found:
        raise AssertionError("fluxer_client window not found")
    return found[0], user32


def run_value(name: str = "Fluxer.Client.Rust") -> str | None:
    r = subprocess.run(
        ["reg", "query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", name],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if r.returncode != 0:
        return None
    return next((ln.split("REG_SZ", 1)[1].strip() for ln in r.stdout.splitlines() if "REG_SZ" in ln), "")


def sc_tray(ctx: Ctx) -> str:
    """17. Tray is installed, the close button minimizes instead of quitting, the tray `ShowWindow` call restores, and the autostart switch writes/removes the HKCU Run value."""
    s = p.state()
    tray = s["tray"]
    must(tray["active"], "tray icon is not installed (tray.active=false; see client.log 'could not install the system tray icon')")
    must(tray["close_to_tray"] and tray["intercepts_close"], f"close does not go to the tray: {tray}")
    hwnd, user32 = window_handle()
    detail = [f"트레이 설치됨(active), 닫기 가로채기={tray['intercepts_close']}"]
    # Close button path: WM_CLOSE == CloseMainWindow -> on_window_should_close -> minimize.
    must(not user32.IsIconic(hwnd), "window is already minimized before the test")
    user32.PostMessageW(hwnd, 0x0010, 0, 0)
    gone = p.wait(lambda: user32.IsIconic(hwnd), 5, 0.2)
    must(gone, "close (WM_CLOSE) did not minimize the window")
    must(p.state().get("ok"), "client stopped answering after close")
    detail.append("닫기(WM_CLOSE) → 최소화·프로세스 유지")
    r = p.app("window_show")
    must(r.get("ok"), f"window_show failed: {r}")
    shown = p.wait(lambda: not user32.IsIconic(hwnd), 5, 0.2)
    must(shown, "tray ShowWindow (activate_window) did not restore the minimized window")
    detail.append("트레이 ShowWindow 호출 → 창 복원")
    p.app("window_minimize")
    must(p.wait(lambda: user32.IsIconic(hwnd), 5, 0.2), "window_minimize did not minimize")
    p.app("window_show")
    must(p.wait(lambda: not user32.IsIconic(hwnd), 5, 0.2), "restore after window_minimize failed")
    ctx.shot("restored")
    # Autostart: the original state is restored at the end either way.
    original = run_value()
    try:
        r = p.app("autostart", on=True)
        must(r.get("ok") and not r.get("error"), f"autostart on failed: {r}")
        val = run_value()
        must(val and "--autostart" in val, f"HKCU Run value not created: {val!r}")
        detail.append("자동 시작 ON → HKCU Run 값 생성(--autostart)")
        r = p.app("autostart", on=False)
        must(r.get("ok") and not r.get("error"), f"autostart off failed: {r}")
        must(run_value() is None, "HKCU Run value was not removed")
        detail.append("OFF → Run 값 삭제")
    finally:
        p.app("autostart", on=original is not None)
    ctx.evidence["state"] = ["tray", "autostart"]
    ctx.notes.append("측정 클라이언트는 --no-os-integration이라 자동 시작 스위치는 probe `autostart`가 통합을 잠시 켜 같은 경로를 실행. 트레이 아이콘 표시는 tray.active(생성 성공)로 판정")
    return "; ".join(detail)


def sc_voice_audio(ctx: Ctx) -> str:
    """18. Both accounts in the voice channel: tracks are published/subscribed and a quiet test tone from tester2 raises Rust's received audio level."""
    vid, gid = p.channel_id(VOICE_CHANNEL), p.guild_id()
    t1, t2 = ctx.tester1_id, user_id(ctx, OFFICIAL_USER)
    muted_before = p.state()["voice"]["self_mute"]
    mute_flx = "app.user-area.user-area-inner.control-button.mute"
    toggled = False
    detail: list[str] = []
    try:
        if muted_before:
            p.click(mute_flx)
            toggled = bool(p.wait(lambda: not p.state()["voice"]["self_mute"], 3))
            must(toggled, "could not unmute the microphone")
        p.link(f"fluxer://scene/voice/{gid}/{vid}")
        must(p.wait(lambda: p.state()["voice"]["state"] == "Connected", 25, 0.5), "Rust did not connect to voice")
        j = official_tone("join", "--guild", gid, "--channel", vid)
        must(j.get("in_voice"), f"official app did not join voice: {j}")

        def tracks() -> dict | None:
            v = p.state()["voice"]
            sub = [t for t in v["subscribed"] if t2 in t["identity"]]
            pub = [t for t in v["published"] if t1 in t["identity"] or t["source"].startswith("Mic")]
            return {"sub": sub, "pub": pub, "v": v} if sub else None

        tr = p.wait(tracks, 25, 0.5)
        must(tr, f"Rust has no subscribed track from tester2 ({p.state()['voice']['subscribed']})")
        detail.append(f"Rust 구독 트랙 {len(tr['sub'])}개({tr['sub'][0]['source']}), 발행 트랙 {len(tr['pub'])}개")
        must(tr["pub"], f"Rust published no microphone track ({tr['v']['published']})")
        lv = official_tone("levels")
        live = [x for x in lv.get("levels", []) if x.get("live")]
        must(live, f"official app received no live audio track from Rust ({lv})")
        detail.append(f"공식 앱 수신 live 오디오 {len(live)}개(rms={max(x['rms'] for x in live):.4f}, Rust 마이크 입력 레벨)")
        official_tone("tone", "--gain", "0.03")
        peak, speakers = 0, False
        end = time.monotonic() + 7
        while time.monotonic() < end:
            v = p.state()["voice"]
            peak = max(peak, v["audio_levels"].get(t2, 0))
            speakers = speakers or t2 in v["active_speakers"]
            if peak > 0 and speakers:
                break
            time.sleep(0.25)
        official_tone("tone", "--gain", "0")
        must(speakers and peak > 0, f"tester2 tone not seen on Rust (active={speakers}, peak={peak})")
        detail.append(f"tester2 테스트 톤 → Rust active_speakers 포함, audio_level 최대 {peak}/1000")
        ctx.shot("voice")
    finally:
        try:
            official_tone("tone", "--gain", "0")
            official_tone("leave")
            subprocess.run(
                ["node", str(HERE / "voice_official.mjs"), "--attach", str(_lane_cdp_port()), "restore", "--guild", gid, "--channel", p.channel_id("markdown")],
                capture_output=True, text=True, timeout=60,
            )
        except Exception:  # noqa: BLE001
            pass
        p.link("fluxer://scene/voice-leave")
        p.wait(lambda: p.state()["voice"]["state"] == "Disconnected", 10)
        if toggled:
            p.click(mute_flx)
    ctx.evidence["state"] = ["voice.subscribed", "voice.published", "voice.active_speakers", "voice.audio_levels"]
    ctx.notes.append("tester2 마이크는 getUserMedia를 오실레이터(440Hz, gain 0.03)로 바꿔 대체. Rust 쪽은 실제 마이크라 레벨은 방 소음에 의존")
    return "; ".join(detail)


def pick_device(flx: str, steps: int, up: bool = False) -> None:
    """Opens a settings device dropdown and moves `steps` entries from the highlighted one, then confirms."""
    p.click(flx)
    time.sleep(0.5)
    for _ in range(steps):
        p.key("up" if up else "down")
        time.sleep(0.15)
    p.key("enter")
    time.sleep(0.6)


def sc_audio_device(ctx: Ctx) -> str:
    """19. Voice settings list the OS devices; picking an input and an output device updates the saved choice (also while connected to voice), then System default is restored."""
    gid, vid = p.guild_id(), p.channel_id(VOICE_CHANNEL)
    in_flx = "user.voice-tab.select.input-device-change"
    out_flx = "user.voice-tab.select.update"
    detail: list[str] = []
    orig_in, orig_out = p.state()["voice_input_device"], p.state()["voice_output_device"]
    must(orig_in is None and orig_out is None, f"expected System default at start, got {orig_in!r}/{orig_out!r}")
    try:
        time.sleep(4)  # a rejoin right after another scenario's leave can be refused by the voice server
        p.link(f"fluxer://scene/voice/{gid}/{vid}")
        must(p.wait(lambda: p.state()["voice"]["state"] == "Connected", 35, 0.5), "Rust did not connect to voice")
        p.link("fluxer://scene/settings/voice")
        time.sleep(1.2)
        devs = p.state()["audio_devices"]
        must(devs["input"] and devs["output"], f"no OS audio devices listed: {devs}")
        detail.append(f"장치 목록 입력 {len(devs['input'])}·출력 {len(devs['output'])}개")
        pick_device(in_flx, 1)
        must(p.state()["voice_input_device"] == devs["input"][0], f"input device not saved: {p.state()['voice_input_device']!r}")
        detail.append("입력 장치 선택 → 저장")
        out_index = len(devs["output"])  # the last entry, away from the default entry
        pick_device(out_flx, out_index)
        must(p.state()["voice_output_device"] == devs["output"][-1], f"output device not saved: {p.state()['voice_output_device']!r}")
        detail.append("출력 장치 선택 → 저장")
        ctx.shot("selected")
        time.sleep(1.5)
        must(p.state()["voice"]["state"] == "Connected", "voice dropped after the device change")
        detail.append("연결 중 변경 후 음성 유지(Connected)")
    finally:
        p.link("fluxer://scene/settings/voice")
        time.sleep(1.0)
        s = p.state()
        if s["voice_input_device"] is not None:
            pick_device(in_flx, 1, up=True)
        if s["voice_output_device"] is not None:
            pick_device(out_flx, len(s["audio_devices"]["output"]), up=True)
        p.link("fluxer://scene/close-overlays")
        p.link("fluxer://scene/voice-leave")
        p.wait(lambda: p.state()["voice"]["state"] == "Disconnected", 10)
    after = p.state()
    must(after["voice_input_device"] is None and after["voice_output_device"] is None, f"System default not restored: {after['voice_input_device']!r}/{after['voice_output_device']!r}")
    detail.append("System default 복원")
    ctx.evidence["state"] = ["audio_devices", "voice_input_device", "voice_output_device"]
    ctx.notes.append("마이크 테스트 미터는 실레벨이 아니라 입력 볼륨 값(voice_video.rs meter_fill): 실레벨 연결은 voice_worker 이벤트 신설이 필요해 parked")
    return "; ".join(detail)


# ------------------------------------------------------------------------- core4: P0 reliability (reconnect, unread, sound, drop)


def post_retry(ctx: Ctx, channel: str, content: str, tries: int = 6) -> dict:
    """tester2 POST that waits out the message rate limit (HTTP 429)."""
    for _ in range(tries):
        r = ctx.rest.post(f"/channels/{p.channel_id(channel)}/messages", {"content": content})
        if r.ok:
            return r.json
        if r.status != 429:
            break
        time.sleep(1.6)
    raise AssertionError(f"tester2 POST failed: HTTP {r.status} {r.error}")


def client_has(needle: str, last: int = 30) -> bool:
    return any(needle in m["content"] for m in client_msgs(last))


def sc_reconnect_outage(ctx: Ctx) -> str:
    """4b. Gateway held offline for 6 s: status text shows, a tester2 message sent meanwhile arrives after reconnect."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    before = p.state()
    r = p.reconnect(hold_ms=6000)
    must(r.get("ok"), f"reconnect IPC failed: {r}")
    t0 = time.monotonic()
    down = p.wait(lambda: p.state()["connection"] != "Online" and p.state(), 5, 0.2)
    must(down, "client still Online right after the forced disconnect")
    mk = marker("outage")
    msg = tester2_post(ctx, TEXT_CHANNEL, f"{mk} sent while tester1 was offline")
    time.sleep(1.0)
    mid = p.state()
    still_down = mid["connection"] != "Online"
    seen_early = client_has(mk)
    ctx.shot("offline")
    # the status text sits in the composer rail and the user area (no flx tag), so the screenshot is the evidence
    back = p.wait(lambda: (s := p.state())["connection"] == "Online" and s["gateway_readies"] > before["gateway_readies"] and s, 30, 0.4)
    must(back, f"gateway did not come back (state={ {k: p.state()[k] for k in ('connection', 'gateway_reconnects', 'gateway_readies')} })")
    offline_sec = time.monotonic() - t0
    got = p.wait(lambda: client_has(mk), 15)
    must(got, "message sent during the outage never appeared after reconnect")
    must(p.wait(lambda: find_client(mk) and find_client(mk)["id"] == msg["id"], 3), "outage message id mismatch")
    time.sleep(0.5)
    ctx.shot("recovered")
    p.set_text(f"{mk} tester1 after outage")
    p.submit()
    must(p.wait(lambda: find_server(ctx, TEXT_CHANNEL, mk + " tester1 after outage", RUST_USER), 10), "tester1 message not on server after outage")
    ctx.evidence["state"] = ["connection", "gateway_reconnects", "gateway_readies", "messages[]"]
    return (
        f"끊김 {offline_sec:.1f}s(Connecting, 재연결 시도 표시) 동안 tester2가 보낸 메시지가 재연결 뒤 표시(끊긴 중 수신={'예' if seen_early else '아니오'}, "
        f"끊김 유지={'예' if still_down else '아니오'}), reconnects +{back['gateway_reconnects'] - before['gateway_reconnects']}, 이후 송신 정상"
    )


def process_memory_mb(name: str = "fluxer_client.exe") -> float | None:
    """Private bytes (MB) of the newest process with this image name, via PowerShell."""
    stem = name.removesuffix(".exe")
    r = subprocess.run(
        ["powershell", "-NoProfile", "-Command", f"(Get-Process {stem} -ErrorAction SilentlyContinue | Sort-Object StartTime | Select-Object -Last 1).PrivateMemorySize64"],
        capture_output=True,
        text=True,
        timeout=30,
    )
    out = r.stdout.strip()
    return round(int(out) / 1048576, 1) if out.isdigit() else None


IDLE_SECONDS = 600


def sc_reconnect_idle(ctx: Ctx) -> str:
    """4c. 10 minutes idle (state polled once a minute): no unplanned reconnect, then a message arrives; memory delta."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    before = p.state()
    mem0 = process_memory_mb()
    end = time.monotonic() + IDLE_SECONDS
    dropped = 0
    while time.monotonic() < end:
        time.sleep(60)
        s = p.state()
        if s["connection"] != "Online":
            dropped += 1
    after = p.state()
    mk = marker("idle")
    tester2_post(ctx, TEXT_CHANNEL, f"{mk} after idle")
    got = p.wait(lambda: client_has(mk), 15)
    must(got, "message sent after the idle period was not received")
    mem1 = process_memory_mb()
    extra = after["gateway_reconnects"] - before["gateway_reconnects"]
    ctx.evidence["state"] = ["connection", "gateway_reconnects", "gateway_readies"]
    delta = f"{mem1 - mem0:+.1f}MB ({mem0}→{mem1}MB)" if mem0 is not None and mem1 is not None else "측정 불가"
    return f"{IDLE_SECONDS // 60}분 유휴: 재연결 {extra}회(끊김 관측 {dropped}회), 이후 tester2 메시지 수신, 메모리 {delta}"


def sc_unread_mention(ctx: Ctx) -> str:
    """2c. Plain + mention messages in another channel raise unread/mention markers; opening clears them; the bar jumps."""
    p.resize(1280, 800)
    gen = p.channel_id(TEXT_CHANNEL)
    # start from a read #general so the first unread is the first message posted below
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    must(p.wait(lambda: not p.state(channels=[gen])["channels"][0]["unread"], 6), "#general did not become read")
    time.sleep(0.5)
    must(p.open_channel("announcements"), "could not open #announcements")
    base = p.state(channels=[gen])
    base_total = base["mention_total"]
    mk = marker("unread")
    first_id = None
    for i in range(9):
        m = post_retry(ctx, TEXT_CHANNEL, f"{mk} plain {i}\nline 2\nline 3")
        first_id = first_id or m["id"]
    post_retry(ctx, TEXT_CHANNEL, f"<@{ctx.tester1_id}> {mk} mention\nline 2\nline 3")

    def marked() -> dict | None:
        s = p.state(channels=[gen])
        c = s["channels"][0]
        return s if c["unread"] and c["mentions"] >= 1 and s["mention_total"] > base_total else None

    s = p.wait(marked, 12)
    must(s, f"no unread/mention marker in state ({p.state(channels=[gen])['channels']})")
    mentions = s["channels"][0]["mentions"]
    time.sleep(0.5)
    ctx.shot("list-badge")
    p.open_channel(TEXT_CHANNEL)
    cleared = p.wait(lambda: (c := p.state(channels=[gen])["channels"][0]) and not c["unread"] and c["mentions"] == 0 and p.state()["mention_total"] <= base_total, 8)
    must(cleared, f"unread/mention not cleared after opening ({p.state(channels=[gen])['channels']})")
    bar = p.wait(lambda: p.state()["unread_bar"], 5)
    must(bar, "unread bar not shown after opening the channel")
    time.sleep(0.8)
    ctx.shot("bar")
    must(p.state()["following_tail"], "list is not at the tail before the jump (jump not distinguishable)")
    # jump button is the bar's left half (debug_selector only, no flx): the click point follows the channel header
    head = p.elements("channel.channel-header.header-left-section")
    must(head, "channel header not found")
    left = head[0]["rect"][0]
    bar_y = head[0]["rect"][1] + head[0]["rect"][3] + 33
    p.send("probe_click", x=left + 100, y=bar_y)
    ok = p.wait(lambda: first_id in p.state()["scroll_top_ids"], 8)
    must(ok, f"jump did not scroll the first unread's group to the top (top ids={p.state()['scroll_top_ids']}, first={first_id})")
    must(not p.state()["following_tail"], "list still follows the tail after the jump")
    hl = p.state()["highlighted_message"]
    must(hl and hl["message_id"] == first_id, f"jump target is not the first unread (highlighted={hl}, first={first_id})")
    time.sleep(0.5)
    ctx.shot("jumped")
    mark_x = left + 540
    p.send("probe_click", x=mark_x, y=bar_y)
    gone = p.wait(lambda: not p.state()["unread_bar"], 5)
    must(gone, "unread bar still shown after Mark as read")
    ctx.evidence["state"] = ["channels[].unread/mentions", "mention_total", "unread_bar", "highlighted_message"]
    return f"#general 안읽음·멘션({mentions}) 배지 표시(합계 {s['mention_total']}), 열면 해제, '새 메시지' 바 표시 → 첫 안읽음 점프(화면 진입·강조 일치) → 읽음 처리로 바 닫힘"


def sc_notify_sound(ctx: Ctx) -> str:
    """3b. Message/mention notifications call the sound path; the desktop-notification switch off silences it."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    detail: list[str] = []
    try:
        p.focus(True)
        must(p.state()["window_active"], "focus pin did not take")
        s0 = p.state()["sounds"]
        must(s0["enabled"], "notification sounds are disabled in settings (cannot judge)")
        mk = marker("snd-a")
        tester2_post(ctx, TEXT_CHANNEL, f"{mk} 열린 채널 일반 메시지")
        a = p.wait(lambda: (s := p.state()["sounds"]) and s["requested"] > s0["requested"] and s, 10)
        must(a, f"no sound request for a message in the open channel ({p.state()['sounds']})")
        must(a["last"] == "SameChannel", f"expected SameChannel sound, got {a['last']}")
        detail.append("열린 채널 메시지 → SameChannel 소리 요청")
        # other channel: mention -> Message sound + toast
        must(p.open_channel("announcements"), "could not open #announcements")
        s1 = p.state()["sounds"]
        mk = marker("snd-b")
        tester2_post(ctx, TEXT_CHANNEL, f"<@{ctx.tester1_id}> {mk} 다른 채널 멘션")
        b = p.wait(lambda: (s := p.state()["sounds"]) and s["requested"] > s1["requested"] and s, 10)
        must(b, f"no sound request for a mention in another channel ({p.state()['sounds']})")
        must(b["last"] == "Message", f"expected Message sound, got {b['last']}")
        rec = p.wait(lambda: next((n for n in p.state()["notifications"] if mk in n["body"]), None), 5)
        must(rec and rec["outcome"] == "Toast", f"mention outcome {rec and rec['outcome']}, expected Toast")
        detail.append("다른 채널 멘션 → Message 소리 요청+토스트")
        os_req = b["os"]["requested"] - s1["os"]["requested"] if b.get("os") and s1.get("os") else None
        must(os_req is None or os_req >= 1, "real player was not asked to play")
        done = p.wait(
            lambda: (o := p.state()["sounds"]["os"]) and (o["played"] + o["failed"]) > (s0["os"]["played"] + s0["os"]["failed"]) and o,
            8,
            0.5,
        )
        if done:
            detail.append(f"재생기 결과 played={done['played']} failed={done['failed']}" + (f" ({done['last_error']})" if done["failed"] else ""))
        # desktop notifications off (settings switch, UI click path) -> no sound, no toast
        p.link("fluxer://scene/settings/notifications")
        time.sleep(1.2)
        sw = p.elements("user.notifications-tab.notifications.switches-container")
        must(sw, "notification settings tab not shown")
        x0, y0, w0, _ = sw[0]["rect"]
        p.send("probe_click", x=x0 + w0 - 20, y=y0 + 36)
        off = p.wait(lambda: not p.state()["notifications_enabled"], 5)
        must(off, "desktop notification switch did not turn off")
        ctx.shot("switch-off")
        p.link("fluxer://scene/close-overlays")
        s2 = p.state()
        n2 = len(s2["notifications"])
        mk = marker("snd-c")
        tester2_post(ctx, TEXT_CHANNEL, f"<@{ctx.tester1_id}> {mk} 알림 꺼짐 멘션")
        p.wait(lambda: any(mk in n["body"] for n in p.state()["notifications"]), 6)
        time.sleep(1.5)
        s3 = p.state()
        silent = s3["sounds"]["requested"] == s2["sounds"]["requested"]
        rec = next((n for n in s3["notifications"] if mk in n["body"]), None)
        must(silent, f"sound requested although notifications are off ({s2['sounds']['requested']}→{s3['sounds']['requested']})")
        must(not rec or rec["outcome"] != "Toast", "toast recorded although notifications are off")
        detail.append(f"알림 스위치 끔 → 소리 요청 0·토스트 없음(outcome={rec['outcome'] if rec else '기록 없음'})")
    finally:
        try:
            if not p.state()["notifications_enabled"]:
                p.link("fluxer://scene/settings/notifications")
                time.sleep(1.2)
                sw = p.elements("user.notifications-tab.notifications.switches-container")
                if sw:
                    x0, y0, w0, _ = sw[0]["rect"]
                    p.send("probe_click", x=x0 + w0 - 20, y=y0 + 36)
                    p.wait(lambda: p.state()["notifications_enabled"], 5)
            p.link("fluxer://scene/close-overlays")
        finally:
            p.focus(None)
    must(p.state()["notifications_enabled"], "could not restore the desktop notification switch")
    ctx.evidence["state"] = ["sounds{requested,last,os}", "notifications[]", "notifications_enabled"]
    ctx.notes.append("실청취 없음: 알림 판정 → 소리 요청 카운터(Notifier)와 재생기 결과 카운터(RodioPlayer)로 판정. 설정 'Disable all notification sounds'는 스크롤 불가라 단위 테스트 범위")
    return "; ".join(detail)


def sc_drag_upload(ctx: Ctx) -> str:
    """3c. OS file drop (gpui FileDrop events at a window point) queues files in the tray, upload reaches the server."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    mk = marker("drop")
    tag = mk.strip("[]")
    png, txt = ctx.out / f"{tag}.png", ctx.out / f"{tag}.txt"
    tiny_png(png)
    txt.write_text("scenario drop 한글\n", encoding="utf-8")
    pane = p.elements("channel.channel-header.header-left-section")
    must(pane, "channel header not found")
    hx, hy, _, hh = pane[0]["rect"]
    r = p.drop_files([png, txt], x=hx + 200, y=hy + hh + 200)
    must(r.get("ok"), f"drop IPC failed: {r}")
    queued = p.wait(lambda: (n := p.state()["attachments"]) == 2 and n, 6)
    must(queued, f"dropped files not queued in the tray (attachments={p.state()['attachments']})")
    time.sleep(0.5)
    must(p.elements("channel.channel-attachment-area.sortable-attachment-item"), "no tray items rendered after the drop")
    ctx.shot("tray")
    p.set_text(f"{mk} 드롭 업로드")
    p.submit()
    names = {png.name, txt.name}
    srv = p.wait(lambda: find_server(ctx, TEXT_CHANNEL, mk, RUST_USER), 15)
    must(srv, "dropped upload message not found on the server")
    got = {a["filename"] for a in srv.get("attachments", [])}
    must(names <= got, f"server attachments {sorted(got)} lack {sorted(names - got)}")
    ctx.evidence["state"] = ["attachments"]
    ctx.notes.append("OS 드래그 원본(탐색기 OLE)은 재현하지 않고 Windows 드롭 대상이 gpui에 넘기는 FileDrop 이벤트(Entered·Pending·Submit)를 같은 경로로 주입")
    return f"FileDrop 이벤트 → 트레이 2개 대기 → 업로드 → 서버 첨부 {sorted(got)} 확인"


def sc_mic_meter(ctx: Ctx) -> str:
    """5b. Settings voice tab mic test: real input capture drives the meter, stops on Stop and when settings close."""
    p.link("fluxer://scene/settings/voice")
    time.sleep(1.2)
    try:
        must(p.app("mic_test", on=True).get("active"), "mic test did not start")
        s0 = p.state()["mic_test"]
        ok = p.wait(lambda: (m := p.state()["mic_test"]) and (m["error"] or m["callbacks"] >= 5) and m, 6, 0.3)
        must(ok, f"no input callbacks within 6 s ({p.state()['mic_test']})")
        if ok["error"]:
            raise Skip(f"input device unavailable: {ok['error']}")
        levels = []
        for _ in range(10):
            time.sleep(0.2)
            levels.append(p.state()["mic_test"]["level"])
        ctx.shot("running")
        peak = max(levels)
        p.app("mic_test", on=False)
        stopped = p.state()["mic_test"]
        must(not stopped["active"], "mic test still active after stop")
        time.sleep(0.4)
        must(p.state()["mic_test"]["level"] == 0.0, "meter level not reset after stop")
        # closing the settings modal must end an active test (the capture does not keep running in the background)
        p.app("mic_test", on=True)
        must(p.wait(lambda: p.state()["mic_test"]["callbacks"] >= 3, 5), "second run produced no callbacks")
        p.link("fluxer://scene/close-overlays")
        ended = p.wait(lambda: not p.state()["mic_test"]["active"], 4)
        must(ended, "mic test kept running after the settings modal closed")
    finally:
        p.app("mic_test", on=False)
        p.link("fluxer://scene/close-overlays")
    ctx.evidence["state"] = ["mic_test{active,level,callbacks,error}"]
    ctx.notes.append("레벨 값은 방 소음에 따라 달라 callbacks(장치가 오디오를 전달함)와 오류 없음으로 판정, 0..1 dB 스케일은 단위 테스트")
    return f"마이크 테스트 시작 → 입력 콜백 {ok['callbacks']}+회 수신(오류 없음), 관측 최대 레벨 {peak:.2f}, 정지 시 0 복귀, 설정 닫으면 자동 종료"


# ------------------------------------------------------------------------- core5: friends tabs, channel mute, role edit, invite join

FRIEND_TABS = [("", "Online"), ("--2", "All"), ("--3", "Pending"), ("--4", "AddFriend")]
FRIEND_TAB_BTN = "channel.direct-message.dm-friends-view.tab-button.set-active-tab"


def sc_friends_tabs(ctx: Ctx) -> str:
    """16. The four friends tabs switch (state tab + row counts follow the relationship set); no request is sent."""
    close_overlays()
    p.link("fluxer://friends")
    must(p.wait(lambda: p.elements(FRIEND_TAB_BTN), 6), "friends tab buttons not rendered")
    rel = p.state()["friends"]
    friends = [f for f in rel if f["type"] == 1]
    pending = [f for f in rel if f["type"] in (3, 4)]
    seen: list[str] = []
    for suffix, tab in FRIEND_TABS:
        p.click(FRIEND_TAB_BTN + suffix)
        s = p.wait(lambda: (st := p.state()) and st["friends_tab"] == tab and st, 4)
        must(s, f"tab {tab}: client stayed on {p.state()['friends_tab']}")
        time.sleep(0.3)
        rows = s["friend_rows"]
        if tab == "All":
            must(rows == len(friends), f"All tab shows {rows} rows, relationship set has {len(friends)} friends")
        elif tab == "Pending":
            must(rows == len(pending), f"Pending tab shows {rows} rows, relationship set has {len(pending)} requests")
        elif tab == "Online":
            must(rows <= len(friends), f"Online tab shows {rows} rows > {len(friends)} friends")
        ctx.shot(f"tab-{tab.lower()}")
        seen.append(f"{tab}={rows}")
    p.click(FRIEND_TAB_BTN)
    must(p.wait(lambda: p.state()["friends_tab"] == "Online", 4), "could not return to the Online tab")
    ctx.evidence["state"] = ["friends_tab", "friend_rows", "friends[]"]
    ctx.notes.append("시험 계정 둘이 친구가 아니라(관계 0건) 온라인 표시·행 렌더는 미확인, 친구 요청·수락은 되돌릴 수 없어 실행하지 않음")
    return f"탭 4개 전환 확인({', '.join(seen)}), 행 수가 관계 목록과 일치(관계 {len(rel)}건)"


NOTIF_BTN = "channel.channel-header-components.channel-notification-settings-button"


def open_notification_popout() -> None:
    must(
        p.wait(lambda: any(NOTIF_BTN in e["flx"] for e in p.inspect()), 5),
        "channel header notification button not rendered",
    )
    close_overlays()
    btn = next(e for e in p.inspect() if NOTIF_BTN in e["flx"] and e["flx"].endswith(".click"))
    p.click_el(btn)
    must(
        p.wait(lambda: any(e["flx"].startswith("ui.action-menu.context-menu.sub-menu.trigger") for e in p.inspect()), 5),
        "notification popout did not open",
    )


def channel_muted(cid: str) -> bool:
    return bool(p.state(channels=[cid])["channels"][0]["muted"])


def notif_time_left(deadline: float, limit: float) -> float:
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError("알림 override 시나리오 제한 시간이 지났습니다.")
    return min(limit, remaining)


def notif_rest(guild: str, action: str, **args):
    must(p.app("notification_rest", guild=guild, action=action, **args).get("ok"),
         "tester1이 소유한 시험 길드의 알림 REST 요청을 시작하지 못했습니다.")
    reply = p.wait(lambda: (reply := p.app("notification_rest_result")) and not reply.get("pending") and reply, 35)
    must(reply and reply.get("ok"), (reply or {}).get("error", "tester1 알림 REST 응답 시간이 지났습니다."))
    return reply["value"]


def read_notif_settings(guild: str, scope: str) -> dict:
    value = notif_rest(guild, scope)
    must(
        isinstance(value, dict) and "channel_overrides" in value
        and (value["channel_overrides"] is None or isinstance(value["channel_overrides"], dict)),
        "빈 알림 설정 PATCH에서 전체 override 맵을 받지 못했습니다.",
    )
    return {key: item for key, item in value.items() if key != "version"}


def notif_write_finished(guild: str, scope: str) -> bool:
    reply = p.app("notification_write_pending", guild=guild if scope == "guild" else None)
    return reply.get("ok") and reply.get("pending") is False


def notif_restore_map(scope: str, baseline: dict):
    overrides = baseline["channel_overrides"]
    if scope == "guild" and overrides is not None:
        # Omitting flags keeps the current bits; zero restores an absent field.
        return {cid: {"flags": 0, **entry} for cid, entry in overrides.items()}
    return overrides


@contextmanager
def restore_notif_settings(ctx: Ctx, guild: str, scope: str, baseline: dict):
    evidence = ctx.evidence.setdefault("rest", {})[scope] = {"start": baseline}
    snapshot = ctx.out / f"notif-override-{scope}-start.json"
    snapshot.write_text(json.dumps(baseline, ensure_ascii=False, indent=2), encoding="utf-8")
    try:
        yield evidence
    finally:
        must(p.wait(lambda: notif_write_finished(guild, scope), 45),
             f"{scope} 알림 저장이 끝나지 않았습니다. 원복용 시작 값은 {snapshot.name}에 있습니다.")
        must(p.wait(lambda: not p.app("notification_rest_result").get("pending"), 35),
             f"{scope} 이전 REST 요청이 끝나지 않았습니다. 원복용 시작 값은 {snapshot.name}에 있습니다.")
        try:
            notif_rest(guild, scope, overrides=notif_restore_map(scope, baseline))
        finally:
            evidence["restored"] = read_notif_settings(guild, scope)
        must(evidence["restored"] == baseline, f"{scope} 복원 뒤 REST 값이 시작 값과 다릅니다.")


def sc_notif_override(ctx: Ctx, timeout: float) -> str:
    deadline = time.monotonic() + timeout
    guild = p.guild_id()
    channels = notif_rest(guild, "guild_channels")
    notif_time_left(deadline, timeout)
    guild_start = read_notif_settings(guild, "guild")
    overrides = guild_start["channel_overrides"] or {}
    forum = next((c["id"] for c in channels if c["type"] == 15), None)
    texts = [c["id"] for c in channels if c["type"] == 0]
    target = next((cid for cid in texts if cid not in overrides), None)
    sibling = next((cid for cid in texts if cid != target), None)
    if not target or not sibling:
        raise Skip("시험 길드에 형제 텍스트 채널과 기존 override가 없는 텍스트 채널이 필요합니다.")
    if not forum:
        notif_time_left(deadline, timeout)
        fixture_channel = notif_rest(guild, "create_forum_fixture")
        must(fixture_channel.get("type") == 15 and fixture_channel.get("id"), "시험 포럼을 만들지 못했습니다.")
        forum = fixture_channel["id"]
        ctx.notes.append("재사용할 scn-notif-forum 시험 채널을 만들었습니다.")

    def verify_change(scope: str, cid: str, route: str, start: dict, evidence: dict) -> None:
        p.link(f"fluxer://channels/{route}/{cid}")
        must(p.wait(lambda: p.state()["channel_id"] == cid, notif_time_left(deadline, 8)),
             f"시험 채널 {scope}를 열지 못했습니다.")
        if scope == "guild":
            open_notification_popout()
            trigger = next(e for e in p.inspect() if e["flx"].startswith("ui.action-menu.context-menu.sub-menu.trigger"))
            p.hover(trigger["flx"])
            must(p.wait(lambda: p.elements("mute-duration-15m"), notif_time_left(deadline, 4)),
                 "15분 음소거 메뉴가 열리지 않았습니다.")
            ctx.shot("guild-mute-menu")
        notif_time_left(deadline, timeout)
        must(p.state()["channel_id"] == cid, f"{scope} 변경 직전에 다른 채널이 열렸습니다.")
        reply = p.click("mute-duration-15m") if scope == "guild" else p.app("mute_dm_15m", channel_id=cid)
        must(reply.get("ok"), f"{scope} 15분 음소거 실행에 실패했습니다.")
        must(p.wait(lambda: channel_muted(cid), notif_time_left(deadline, 8)), f"{scope} 화면에서 음소거를 확인하지 못했습니다.")

        must(p.wait(lambda: notif_write_finished(guild, scope), notif_time_left(deadline, 35)),
             f"{scope} 알림 저장이 끝나지 않았습니다.")
        updated = read_notif_settings(guild, scope)
        evidence["changed"] = updated
        entry = (updated["channel_overrides"] or {}).get(cid, {})
        config = entry.get("mute_config") or {}
        must(entry.get("muted") and config.get("selected_time_window") == 900_000 and config.get("end_time"),
             f"{scope} 15분 음소거를 REST에서 확인하지 못했습니다.")
        siblings = dict(updated["channel_overrides"])
        siblings.pop(cid)
        must(siblings == (start["channel_overrides"] or {}), f"{scope} 포럼 또는 형제 override 값이 바뀌었습니다.")
        ready = p.state()["gateway_readies"]
        must(p.reconnect().get("ok"), "게이트웨이 재접속을 시작하지 못했습니다.")
        must(p.wait(lambda: p.state()["gateway_readies"] > ready, notif_time_left(deadline, 15)), "새 READY를 받지 못했습니다.")
        notif_time_left(deadline, timeout)
        must(channel_muted(cid) and read_notif_settings(guild, scope) == updated,
             f"{scope} 재접속 뒤 음소거가 유지되지 않았습니다.")
        notif_time_left(deadline, timeout)

    notif_time_left(deadline, timeout)
    with restore_notif_settings(ctx, guild, "guild", guild_start) as evidence:
        evidence.update({"target": target, "forum": forum, "sibling": sibling})
        fixture = dict(overrides)
        for cid, badges, flags in ((forum, 1, 1 << 14), (sibling, 0, 1 << 13)):
            entry = fixture.get(cid, {"collapsed": False, "muted": False, "message_notifications": 3})
            fixture[cid] = {
                **entry,
                "unread_badges": badges if entry.get("unread_badges") is None else entry["unread_badges"],
                "flags": entry.get("flags") or flags,
            }
        if fixture != overrides:
            notif_rest(guild, "guild", overrides=fixture)
        seeded = read_notif_settings(guild, "guild")
        for cid in (forum, sibling):
            entry = (seeded["channel_overrides"] or {}).get(cid, {})
            must(entry.get("unread_badges") is not None and entry.get("flags"), "시험용 unread_badges·flags가 저장되지 않았습니다.")
        evidence["before_change"] = seeded
        # The normal client needs the fixture in its gateway view before replacing the visible map.
        ready = p.state()["gateway_readies"]
        must(p.reconnect().get("ok"), "시험값 로드를 시작하지 못했습니다.")
        must(p.wait(lambda: p.state()["gateway_readies"] > ready, notif_time_left(deadline, 15)), "시험값 로드 READY를 받지 못했습니다.")
        verify_change("guild", target, guild, seeded, evidence)

    notif_time_left(deadline, timeout)
    direct_channels = notif_rest(guild, "dm_channels")
    dm = next((c["id"] for c in direct_channels if c["type"] == 1
               and any(u.get("username") == OFFICIAL_USER for u in c.get("recipients", []))), None)
    if dm:
        dm_start = read_notif_settings(guild, "dm")
        if dm not in (dm_start["channel_overrides"] or {}):
            with restore_notif_settings(ctx, guild, "dm", dm_start) as evidence:
                evidence["target"] = dm
                verify_change("dm", dm, "@me", dm_start, evidence)
            return "길드·DM 음소거 저장 및 재접속 유지, 포럼·형제 override 보존, 두 범위 REST 원복 일치를 확인했습니다."
    ctx.notes.append("기존 override가 없는 tester2 DM이 없어 DM 실기를 생략했습니다.")
    return "길드 음소거 저장 및 재접속 유지, 포럼·형제 override 보존, REST 원복 일치를 확인했습니다."


def sc_channel_mute(ctx: Ctx) -> str:
    """17. Mute #general through the header popout (15 minutes): mentions stop notifying, unmute restores them."""
    gen = p.channel_id(TEXT_CHANNEL)
    detail: list[str] = []
    close_overlays()
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    if channel_muted(gen):
        open_notification_popout()
        p.click("ui.action-menu.context-menu.sub-menu.trigger")
        must(p.wait(lambda: not channel_muted(gen), 6), "could not clear a leftover mute")
    try:
        p.focus(True)
        must(p.open_channel("announcements"), "could not open #announcements")
        # control: an unmuted channel notifies on a mention
        mk = marker("mute-a")
        tester2_post(ctx, TEXT_CHANNEL, f"<@{ctx.tester1_id}> {mk} 음소거 전 멘션")
        rec = p.wait(lambda: next((n for n in p.state()["notifications"] if mk in n["body"]), None), 8)
        must(rec and rec["outcome"] == "Toast", f"unmuted control mention outcome {rec and rec['outcome']}, expected Toast")
        detail.append("음소거 전 멘션 → 토스트")
        # mute from #general's header popout: hover the trigger, pick 15 minutes
        must(p.open_channel(TEXT_CHANNEL), "could not open #general")
        open_notification_popout()
        ctx.shot("popout")
        trig = next(e for e in p.inspect() if e["flx"].startswith("ui.action-menu.context-menu.sub-menu.trigger"))
        p.hover(trig["flx"])
        must(p.wait(lambda: p.elements("mute-channel-submenu"), 4), "duration submenu did not open on hover")
        ctx.shot("submenu")
        p.click("mute-duration-15m")
        must(p.wait(lambda: channel_muted(gen), 6), "client model does not show #general as muted")
        time.sleep(2.5)  # a failed PATCH rolls the mute back
        must(channel_muted(gen), "mute was rolled back (server PATCH rejected?)")
        detail.append("헤더 팝오버 → 15분 음소거 적용·유지")
        # muted: no notification, no sound
        must(p.open_channel("announcements"), "could not open #announcements")
        s0 = p.state()
        mk = marker("mute-b")
        tester2_post(ctx, TEXT_CHANNEL, f"<@{ctx.tester1_id}> {mk} 음소거 중 멘션")
        arrived = p.wait(lambda: p.state(channels=[gen])["channels"][0]["mentions"] > 0, 8)
        time.sleep(1.5)
        s1 = p.state()
        silent = not any(mk in n["body"] for n in s1["notifications"]) and s1["sounds"]["requested"] == s0["sounds"]["requested"]
        ctx.shot("muted-sidebar")
        must(arrived, "mention did not reach the client while muted (read state not updated)")
        must(silent, "notification or sound fired for a muted channel")
        detail.append("음소거 중 멘션 → 알림·소리 없음(읽기 상태는 갱신)")
        # unmute through the same popout
        must(p.open_channel(TEXT_CHANNEL), "could not open #general")
        open_notification_popout()
        p.click("ui.action-menu.context-menu.sub-menu.trigger")
        must(p.wait(lambda: not channel_muted(gen), 6), "client model still shows #general as muted after Unmute")
        detail.append("'Unmute channel' → 해제")
        must(p.open_channel("announcements"), "could not open #announcements")
        mk = marker("mute-c")
        tester2_post(ctx, TEXT_CHANNEL, f"<@{ctx.tester1_id}> {mk} 해제 후 멘션")
        rec = p.wait(lambda: next((n for n in p.state()["notifications"] if mk in n["body"]), None), 8)
        must(rec and rec["outcome"] == "Toast", f"after unmute mention outcome {rec and rec['outcome']}, expected Toast")
        detail.append("해제 후 멘션 → 토스트 복원")
    finally:
        try:
            close_overlays()
            if channel_muted(gen):
                p.open_channel(TEXT_CHANNEL)
                open_notification_popout()
                p.click("ui.action-menu.context-menu.sub-menu.trigger")
                p.wait(lambda: not channel_muted(gen), 6)
            close_overlays()
        finally:
            p.focus(None)
    must(not channel_muted(gen), "could not restore #general (still muted)")
    ctx.evidence["state"] = ["channels[].muted/mentions", "notifications[]", "sounds.requested"]
    ctx.notes.append("서버 저장은 PATCH 실패 시 롤백되는 클라이언트 상태(2.5초 유지)로 판정, 읽기 상태 파일은 확인하지 않음")
    return "; ".join(detail)


ROLE_NAME = "scn-role"
ROLE_PERM_Y = {"Manage nicknames": 627}  # permission row y in the 1280x800 role editor (switch at x=1081)


def role_by_name(gid: str, name: str) -> dict | None:
    return next((r for r in p.state()["guilds"][gid]["roles"] if r["name"] == name), None)


def sc_role_edit(ctx: Ctx) -> str:
    """18. Create the test role `scn-role` (reused when present), toggle one permission, save, verify on the server, restore."""
    gid = p.guild_id()
    p.resize(1280, 800)
    close_overlays()
    p.link(f"fluxer://scene/guild-settings/{gid}/roles")
    must(p.wait(lambda: overlay() == "Access", 6), f"roles modal did not open (overlay={overlay()})")
    time.sleep(0.5)
    detail: list[str] = []
    role = role_by_name(gid, ROLE_NAME)
    if not role:
        must(p.click("probe.roles.create").get("ok"), "could not click Create role")
        time.sleep(0.6)
        must(p.app("modal_set", field="name", text=ROLE_NAME).get("ok"), "modal_set name failed")
        ctx.shot("create")
        must(p.click("probe.roles.save").get("ok"), "could not click Save for the new role")
        role = p.wait(lambda: role_by_name(gid, ROLE_NAME), 10)
        must(role, "created role not in the client model")
        srv = ctx.rest.get(f"/guilds/{gid}/roles")
        must(srv.ok and any(r["name"] == ROLE_NAME for r in srv.json), "created role not on the server")
        detail.append(f"역할 '{ROLE_NAME}' 생성(서버 확인)")
    else:
        detail.append(f"역할 '{ROLE_NAME}' 재사용")

    def server_perm() -> int:
        r = ctx.rest.get(f"/guilds/{gid}/roles")
        must(r.ok and isinstance(r.json, list), f"tester2 GET roles failed: {r.status}")
        return int(next(x for x in r.json if x["id"] == role["id"])["permissions"])

    def open_role() -> None:
        close_overlays()
        p.link(f"fluxer://scene/guild-settings/{gid}/roles")
        must(p.wait(lambda: overlay() == "Access", 6), "roles modal did not reopen")
        time.sleep(0.6)
        rows = sorted((r for r in p.state()["guilds"][gid]["roles"] if r["id"] != gid), key=lambda r: -r["position"])
        idx = next(i for i, r in enumerate(rows) if r["id"] == role["id"])
        must(p.click("probe.roles.role", idx).get("ok"), "could not select the test role")
        time.sleep(0.8)

    orig = server_perm()
    toggle_y = ROLE_PERM_Y["Manage nicknames"]
    try:
        open_role()
        must(p.click("probe.roles.change-nickname").get("ok"), "could not toggle Change nickname")
        time.sleep(0.4)
        ctx.shot("toggled")
        must(p.click("probe.roles.save").get("ok"), "could not click Save")
        changed = p.wait(lambda: (r := role_by_name(gid, ROLE_NAME)) and int(r["permissions"]) != orig and r, 8)
        must(changed, "client role permissions did not change after Save")
        new = server_perm()
        must(new == int(changed["permissions"]) and new != orig, f"server permissions {new} != client {changed['permissions']} (orig {orig})")
        detail.append(f"권한 비트 {orig}→{new} 저장, 서버와 일치")
    finally:
        # restore the original permission bits through the same UI (idempotent when nothing changed)
        cur = server_perm()
        if cur != orig:
            open_role()
            must(p.click("probe.roles.change-nickname").get("ok"), "could not toggle Change nickname")
            time.sleep(0.4)
            must(p.click("probe.roles.save").get("ok"), "could not click Save")
            p.wait(lambda: server_perm() == orig, 8)
        close_overlays()
    must(server_perm() == orig, f"could not restore role permissions (now {server_perm()}, original {orig})")
    detail.append("원래 값으로 복원")
    ctx.evidence["state"] = ["guilds{}.roles[].permissions", "overlay"]
    ctx.evidence["rest"] = ["GET /guilds/{g}/roles (tester2)"]
    ctx.notes.append("'scn-role'은 멤버가 없는 시험 역할이며 삭제하지 않고 재사용(삭제 T3). 모달 버튼은 probe.roles.* flx 태그로 클릭(좌표 의존 제거)")
    return "; ".join(detail)


def danger_rest(action: str, **args):
    started = p.app("danger_rest", guild=p.guild_id(), action=action, **args)
    must(started.get("ok"), f"{action}: owner test probe unavailable: {started}")

    def completed():
        result = p.app("danger_rest_result")
        return None if result.get("pending") else result

    result = p.wait(completed, 65 if action == "restore-default-role" else 35)
    must(result and result.get("ok"), f"{action}: REST failed: {result}")
    return result["value"]


def sc_default_role_edit(ctx: Ctx) -> str:
    gid = p.guild_id()
    path = f"/guilds/{gid}/roles"
    change_nickname = 1 << 26

    def permissions() -> int:
        reply = ctx.rest.get(path)
        must(reply.ok and isinstance(reply.json, list), f"GET roles failed: {reply.status}")
        return int(next(role["permissions"] for role in reply.json if role["id"] == gid))

    original = permissions()
    expected = original ^ change_nickname
    ctx.evidence["permissions"] = {"original": str(original)}
    must(danger_rest("default-role") == str(original), "owner and observer disagree on @everyone permissions")
    close_overlays()
    p.resize(1280, 800)
    p.link(f"fluxer://scene/guild-settings/{gid}/roles")
    must(p.wait(lambda: overlay() == "Access", 8), "roles settings did not open")
    must(p.click("probe.roles.everyone").get("ok"), "could not select @everyone")
    must(p.click("probe.roles.change-nickname").get("ok"), "could not toggle Change nickname")
    ctx.shot("toggled")
    try:
        must(p.click("probe.roles.save").get("ok"), "could not save @everyone")
        must(p.wait(lambda: permissions() == expected, 40, 0.75), "REST did not show the expected single-bit change")
        ctx.evidence["permissions"]["saved"] = str(expected)
    finally:
        try:
            danger_rest("restore-default-role", original=str(original))
            must(permissions() == original, "REST did not confirm @everyone rollback")
            ctx.evidence["permissions"]["restored"] = str(original)
        finally:
            close_overlays()
    return f"@everyone Change nickname {original} → {expected} → {original} (REST 확인)"


def sc_danger_confirm(ctx: Ctx) -> str:
    gid, cid = p.guild_id(), p.channel_id("markdown")
    tester1, tester2 = ctx.tester1_id, user_id(ctx, OFFICIAL_USER)
    guild = ctx.rest.get(f"/guilds/{gid}")
    must(guild.ok and isinstance(guild.json, dict), f"GET guild failed: {guild.status}")

    def member(uid: str) -> dict:
        path = f"/guilds/{gid}/members/{uid}"
        reply = ctx.rest.get(path)
        must(reply.ok and isinstance(reply.json, dict), f"GET guild member failed: {reply.status}")
        return reply.json

    def dismiss(confirm_open: Callable[[], bool], shot: str) -> None:
        must(p.wait(confirm_open, 5), "confirmation UI did not open")
        ctx.shot(shot)
        p.key("escape")
        must(p.wait(lambda: not confirm_open(), 5), "Escape did not cancel confirmation")

    def channel_delete() -> None:
        baseline = server_channel(ctx, cid)
        p.link(f"fluxer://scene/channel-settings/{gid}/{cid}/overview")
        must(p.wait(lambda: overlay() == "EditChannel", 6), "channel settings did not open")
        delete = "app.desktop-channel-settings-view.settings-modal-sidebar-item.delete-channel"
        must(p.click(delete).get("ok"), "could not open channel delete confirmation")
        dismiss(lambda: bool(p.elements("channel.channel-delete-modal.modal-root")), "channel_delete")
        must(server_channel(ctx, cid) == baseline, "channel REST state changed")

    def guild_leave() -> None:
        if guild.json.get("owner_id") == tester1:
            raise Skip("시험 길드 소유자 tester1에게 탈퇴 메뉴가 표시되지 않음")
        baseline = member(tester1)
        guild_menu("Leave community")
        dismiss(lambda: overlay() == "LeaveGuild", "guild_leave")
        must(member(tester1) == baseline, "guild membership REST state changed")

    def open_test_profile() -> None:
        must(p.open_channel("markdown"), "could not open #markdown")
        for index in range(len(p.elements(MEMBER_ROW))):
            p.click(MEMBER_ROW, index)
            info = p.wait(lambda: p.state().get("overlay_info"), 4)
            if info and info.get("user_id") == tester2:
                return
            close_overlays()
        raise AssertionError("tester2 profile did not open")

    def moderate(action: str) -> None:
        baseline = member(tester2)
        bans = danger_rest("bans") if action == "ban" else None
        open_test_profile()
        must(p.click(f"probe.profile.{action}").get("ok"), f"{action} action unavailable")
        dismiss(lambda: overlay() == "MemberModeration", action)
        must(member(tester2) == baseline, "moderated member REST state changed")
        if bans is not None:
            must(sorted(danger_rest("bans")) == sorted(bans), "ban list REST state changed")

    def block() -> None:
        def relationships() -> list[tuple]:
            return sorted(tuple(row) for row in danger_rest("relationships"))

        baseline = relationships()
        if (tester2, 2) in baseline:
            raise Skip("tester2가 이미 차단되어 있음")
        open_test_profile()
        must(p.click("probe.profile.block").get("ok"), "Block action unavailable")
        dismiss(dialog_open, "block")
        must(relationships() == baseline, "relationship REST state changed")

    steps = {
        "channel-delete": channel_delete,
        "guild-leave": guild_leave,
        "member-kick": lambda: moderate("kick"),
        "member-ban": lambda: moderate("ban"),
        "user-block": block,
    }
    outcomes: dict[str, str] = {}
    ctx.evidence["steps"] = outcomes
    for name, action in steps.items():
        try:
            close_overlays()
            action()
            outcomes[name] = "PASS"
        except Skip as exc:
            outcomes[name] = f"parked: {exc}"
        except Exception as exc:
            outcomes[name] = f"FAIL: {exc}"
        finally:
            try:
                close_overlays()
            except Exception as exc:
                outcomes[name] = f"FAIL: {outcomes.get(name, 'interrupted')}; cleanup: {exc}"

    detail = ", ".join(f"{name} {result}" for name, result in outcomes.items())
    must(not any(result.startswith("FAIL") for result in outcomes.values()), detail)
    if any(result.startswith("parked") for result in outcomes.values()):
        raise Skip(detail)
    return detail


def sc_invite_join(ctx: Ctx) -> str:
    """19. Confirming a fresh invite for a guild the account already joined: the dialog resolves without error or a duplicate guild."""
    p.resize(1280, 800)
    gid, cid = p.guild_id(), p.channel_id("general")
    r = ctx.rest.post(f"/channels/{cid}/invites", {"max_age": 1800, "max_uses": 5})
    if not r.ok:
        raise Skip(f"tester2 cannot create an invite (HTTP {r.status})")
    code = r.json["code"]
    close_overlays()
    guilds_before = sorted(p.state()["guilds"])
    p.link(f"fluxer://invite/{code}")
    must(p.wait(lambda: overlay() == "JoinGuild", 6), f"join dialog did not open (overlay={overlay()})")
    info = p.wait(lambda: (i := p.state().get("overlay_info")) and i.get("preview_guild") and i, 10)
    must(info and info["preview_guild_id"] == gid, f"preview missing or wrong guild ({info})")
    ctx.shot("preview")
    p.send("probe_click", x=822, y=380)  # "Join" (debug_selector only, no flx; 1280x800 layout)
    time.sleep(2.5)
    ov, info2 = overlay(), p.state().get("overlay_info") or {}
    ctx.shot("after-submit")
    guilds_after = sorted(p.state()["guilds"])
    must(guilds_after == guilds_before, f"guild list changed after joining an already joined guild ({guilds_before}→{guilds_after})")
    close_overlays()
    ctx.evidence["state"] = ["overlay", "overlay_info{loading,error,preview_guild}", "guilds{}"]
    ctx.notes.append("새 계정 생성 없이 이미 참가한 계정으로만 확인(신규 참가 경로는 미확인)")
    return f"초대 확인 → overlay={ov}, error={info2.get('error')!r}, 길드 목록 변화 없음({len(guilds_after)}개)"



# ------------------------------------------------------------------------------------------ core6: bulk scroll

SCROLL_FLX = "channel.messages.scroller"
BULK_MIXED = "scn-scroll"  # 320 numbered messages: bursts of 3 by tester2 then 1 by tester1 (many short groups)
BULK_SINGLE = "scn-bulk"  # 320 numbered messages by tester2 only (one long same-author run)
BULK_COUNT = 320


def bulk_seq(content: str) -> int | None:
    parts = content.split()
    return int(parts[1]) if len(parts) > 1 and parts[0] == "bulk" and parts[1].isdigit() else None


def create_channel_modal(ctx: Ctx, name: str) -> dict:
    p.open_channel("markdown")
    guild_menu("Create channel")
    must(p.wait(lambda: overlay() == "CreateChannel", 5), f"create-channel modal did not open (overlay={overlay()})")
    must(p.app("modal_set", field="name", text=name).get("ok"), "modal_set name failed")
    must(p.app("modal_submit").get("ok"), "modal_submit failed")
    made = p.wait(lambda: client_channel(name), 10)
    must(made, f"created channel {name} not in the client model")
    p.wait(lambda: overlay() == "None", 5)
    return made


def seed_bulk(ctx: Ctx, name: str, mixed: bool) -> str:
    """Creates `name` (tester1 owns the guild) and posts BULK_COUNT numbered messages (~2.5 min). Returns the channel id."""
    ch = client_channel(name) or create_channel_modal(ctx, name)
    cid = ch["id"]
    p.link(f"fluxer://channels/{p.guild_id()}/{cid}")
    must(p.wait(lambda: p.state().get("channel_id") == cid, 8), "seed channel did not open")
    last = ctx.rest.get(f"/channels/{cid}/messages?limit=1").json or []
    n = (bulk_seq(last[0]["content"]) or 0) if last else 0

    def post(i: int) -> None:
        for _ in range(12):
            r = ctx.rest.post(f"/channels/{cid}/messages", {"content": f"bulk {i:04d} {name} 메시지 번호 {i}"})
            if r.ok:
                return
            if r.status != 429:
                break
            time.sleep(1.2)
        raise AssertionError(f"seed POST failed: HTTP {r.status} {r.error}")

    while n < BULK_COUNT:
        if mixed and n % 4 == 3:
            n += 1
            p.set_text(f"bulk {n:04d} {name} 메시지 번호 {n}")
            p.submit()
            p.wait(lambda: any((bulk_seq(m["content"]) == n) and m["author"] == RUST_USER for m in client_msgs(10)), 15)
        else:
            n += 1
            post(n)
    return cid


def bulk_channel(ctx: Ctx, name: str, mixed: bool) -> str:
    ch = client_channel(name)
    if ch:
        # a leftover non-bulk message (a scenario's reply) at the end must not trigger a duplicate seeding
        tail = ctx.rest.get(f"/channels/{ch['id']}/messages?limit=10").json or []
        if max((bulk_seq(m["content"]) or 0 for m in tail), default=0) >= BULK_COUNT:
            return ch["id"]
    return seed_bulk(ctx, name, mixed)


def frame_stats(frames: list[dict]) -> tuple[float, float, int]:
    ms = [f["ms"] for f in frames]
    deltas = sorted(b - a for a, b in zip(ms, ms[1:]))
    if not deltas:
        return 0.0, 0.0, len(ms)
    return round(deltas[int(len(deltas) * 0.95)], 1), round(deltas[-1], 1), len(ms)


def scroll_bulk_channel(ctx: Ctx, name: str, mixed: bool) -> dict:
    cid = bulk_channel(ctx, name, mixed)
    latest = ctx.rest.get(f"/channels/{cid}/messages?limit=1").json[0]
    p.link(f"fluxer://channels/{p.guild_id()}/{cid}")
    must(p.wait(lambda: p.state().get("channel_id") == cid and p.state().get("window"), 8), f"{name} did not open")
    time.sleep(1.0)
    seen: set[int] = set()
    frames: list[dict] = []
    stats = {"loads": 0, "jumps": [], "dups": 0, "gaps": 0, "ticks_up": 0, "ticks_down": 0, "max_len": 0}

    def snap() -> tuple[dict, list[tuple[str, int | None]]]:
        s = p.app("state", channels=[], last=400)
        win = [(m["id"], bulk_seq(m["content"])) for m in s["messages"]]
        ids = [i for i, _ in win]
        seqs = [q for _, q in win if q is not None]
        if len(set(ids)) != len(ids):
            stats["dups"] += 1
        # the set must be a contiguous run (the server itself orders a few neighbours 1 apart, so compare sorted)
        if seqs and sorted(seqs) != list(range(min(seqs), min(seqs) + len(seqs))):
            stats["gaps"] += 1
        seen.update(seqs)
        stats["max_len"] = max(stats["max_len"], len(win))
        return s, win

    def top_seq(s: dict, win: list) -> int | None:
        ids = s.get("scroll_top_ids") or []
        by_id = dict(win)
        return by_id.get(ids[0]) if ids else None

    def tick(dy: float) -> tuple[dict, list]:
        r = p.send("probe_scroll", flx=SCROLL_FLX, dy=dy, unit="pixels", count=1, interval_ms=20)
        # a page load or a long jump leaves no row shared between two frames: the scroll still happened, only the trace is dropped
        must(r.get("ok") or "no shared row" in str(r.get("error")), f"probe_scroll failed: {r}")
        frames.extend(r.get("frames", []))
        time.sleep(0.15)
        return snap()

    s, win = snap()
    prev_top, prev_oldest = top_seq(s, win), win[0][0] if win else None
    prev_info = None
    # up to the first message (older pages load on the way)
    for _ in range(260):
        s, win = tick(-250)
        stats["ticks_up"] += 1
        cur = top_seq(s, win)
        if win and win[0][0] != prev_oldest:
            stats["loads"] += 1
            prev_oldest = win[0][0]
        if mixed and prev_top is not None and cur is not None and abs(cur - prev_top) > 20:
            stats["jumps"].append(("up", prev_top, cur, win[0][1], win[-1][1], s["scroll_top"], prev_info))
        prev_top = cur if cur is not None else prev_top
        prev_info = (win[0][1], win[-1][1], s["scroll_top"], s["window"]["pinned_to_end"], s["following_tail"])
        w = s["window"]
        if w and not w["has_more_before"] and win and win[0][1] in (1, 2) and s["scroll_top"]["item"] == 0 and s["scroll_top"]["offset"] < 2:
            break
    must(1 in seen, f"{name}: never reached message 1 in {stats['ticks_up']} ticks (seen {min(seen) if seen else None}..)")
    ctx.shot(f"{name}_top")
    # back down to the newest message (newer pages reload on the way)
    for _ in range(300):
        s, win = tick(250)
        stats["ticks_down"] += 1
        cur = top_seq(s, win)
        if mixed and prev_top is not None and cur is not None and abs(cur - prev_top) > 20:
            stats["jumps"].append(("down", prev_top, cur, win[0][1], win[-1][1], s["scroll_top"], prev_info))
        prev_top = cur if cur is not None else prev_top
        prev_info = (win[0][1], win[-1][1], s["scroll_top"], s["window"]["pinned_to_end"], s["following_tail"])
        w = s["window"]
        if w and not w["has_more_after"] and s["following_tail"] and win and win[-1][0] == latest["id"]:
            break
    s, win = snap()
    w = s["window"]
    at_bottom = bool(w and not w["has_more_after"] and win and win[-1][0] == latest["id"])
    ctx.shot(f"{name}_bottom")
    missing = [q for q in range(1, BULK_COUNT + 1) if q not in seen]
    p95, mx, n = frame_stats(frames)
    stats.update(missing=len(missing), p95=p95, max=mx, frames=n, at_bottom=at_bottom, following_tail=s["following_tail"])
    stats["missing_list"] = missing[:10]
    return stats


def sc_scroll_bulk(ctx: Ctx) -> str:
    """core6-1. 320 messages: scroll to the first message and back, pages load without gaps/duplicates/position jumps."""
    out = []
    for name, mixed in ((BULK_MIXED, True), (BULK_SINGLE, False)):
        st = scroll_bulk_channel(ctx, name, mixed)
        ctx.evidence.setdefault("scroll_bulk", {})[name] = {k: v for k, v in st.items() if k != "jumps"} | {"jumps": st["jumps"][:5]}
        must(st["missing"] == 0, f"{name}: {st['missing']} messages never shown ({st['missing_list']})")
        must(st["dups"] == 0, f"{name}: duplicate message ids in the loaded window ({st['dups']} snapshots)")
        must(st["gaps"] == 0, f"{name}: non-contiguous window ({st['gaps']} snapshots)")
        must(not st["jumps"], f"{name}: reading position jumped {st['jumps'][:3]} (phase, top seq before, after, window first/last seq, scroll_top)")
        must(st["at_bottom"] and st["following_tail"], f"{name}: did not return to the newest message with tail following ({st})")
        must(st["max"] < 1500, f"{name}: frame gap {st['max']}ms")
        out.append(
            f"{name}: 위 {st['ticks_up']}틱·아래 {st['ticks_down']}틱, 페이지 로드 {st['loads']}회, 누락 0·중복 0·튐 0, "
            f"프레임 p95 {st['p95']}ms max {st['max']}ms({st['frames']}프레임), 창 최대 {st['max_len']}건"
        )
    return " | ".join(out)



# ---------------------------------------------------------------------------------------- core6: presence

STATUS_DOT = "ui.base-avatar.status-indicator-svg.svg"


def official_members() -> dict:
    """Member list of the official app (tester2's view): {"members": {username: data-flx-status}, "groups": [...]}."""
    r = subprocess.run(
        ["node", str(HERE / "presence_official.mjs")], capture_output=True, text=True, encoding="utf-8", timeout=40, cwd=str(ROOT)
    )
    try:
        return json.loads(r.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError):
        return {"members": {}, "groups": [], "error": (r.stderr or r.stdout).strip()[:120]}


def own_status() -> str:
    return p.state()["presence"]["own"]


def click_status_dot() -> None:
    """The user-area dot cycles online → idle → dnd → invisible → online (the dot lowest on screen is the user panel)."""
    dots = [e for e in p.elements(STATUS_DOT) if e["rect"][0] < 400]
    must(dots, "status dot not found in the user area")
    p.click_el(max(dots, key=lambda e: e["rect"][1]))


def set_own_status(want: str) -> float:
    """Clicks the dot until the Rust client shows `want`; returns the seconds the last click took to show."""
    for _ in range(5):
        if own_status() == want:
            return 0.0
        t0 = time.monotonic()
        click_status_dot()
        if p.wait(lambda: own_status() == want, 1.2, 0.1):
            return round(time.monotonic() - t0, 2)
    raise AssertionError(f"own status never became {want} (is {own_status()})")


def official_sees(user: str, want: str, timeout: float = 12.0) -> float:
    t0 = time.monotonic()
    ok = p.wait(lambda: official_members()["members"].get(user, "offline") == want, timeout, 0.5)
    must(ok, f"official app shows {user} as {official_members()['members'].get(user, 'offline')}, expected {want}")
    return round(time.monotonic() - t0, 1)


def rust_sees(user: str, want: str, timeout: float = 12.0) -> float:
    t0 = time.monotonic()
    ok = p.wait(lambda: p.state()["presence"]["others"].get(user, "offline") == want, timeout, 0.3)
    must(ok, f"Rust shows {user} as {p.state()['presence']['others'].get(user, 'offline')}, expected {want}")
    return round(time.monotonic() - t0, 1)


def sc_presence(ctx: Ctx) -> str:
    """core6-2. tester1 status online→idle→dnd→invisible→online shows in tester2's member list; tester2's changes reach the Rust list."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    must(p.wait(lambda: OFFICIAL_USER in p.state()["presence"]["others"] or p.state()["presence"]["others"], 5), "no presence data in the Rust client")
    out = []
    try:
        set_own_status("online")
        official_sees(RUST_USER, "online")
        for want in ("idle", "dnd", "invisible", "online"):
            shown = set_own_status(want)
            lat = official_sees(RUST_USER, "offline" if want == "invisible" else want)
            if want == "idle":
                ctx.shot("tester1_idle")
            out.append(f"{want} {lat}s")
        # tester2 → Rust: settings PATCH (the official client's status change path) reaches the Rust member list
        t2 = []
        for want in ("idle", "dnd", "online"):
            r = ctx.rest.request("PATCH", "/users/@me/settings", {"status": want})
            must(r.ok, f"tester2 settings PATCH {want} failed: HTTP {r.status} {r.error}")
            lat = rust_sees(OFFICIAL_USER, want)
            if want == "dnd":
                ctx.shot("tester2_dnd")
            t2.append(f"{want} {lat}s")
    finally:
        try:
            ctx.rest.request("PATCH", "/users/@me/settings", {"status": "online"})
            set_own_status("online")
        except Exception as exc:  # noqa: BLE001
            ctx.notes.append(f"presence restore failed: {exc}")
    must(official_sees(RUST_USER, "online") is not None and rust_sees(OFFICIAL_USER, "online") is not None, "status not restored")
    ctx.evidence["state"] = ["presence.own", "presence.others"]
    return f"tester1→tester2 화면(공식 멤버 목록 data-flx-status): {', '.join(out)} / tester2→Rust 멤버 상태: {', '.join(t2)} / 온라인 복원"



# ------------------------------------------------------------------------------- core6: search / jump to message


def search_state() -> dict | None:
    return p.state().get("search")


def open_search_panel() -> None:
    if search_state() is None:
        p.key("ctrl-f")
    must(p.wait(lambda: search_state() is not None, 5), "ctrl-f did not open the search panel")
    time.sleep(0.3)


def close_search_panel() -> None:
    if search_state() is not None:
        p.key("escape")
        if not p.wait(lambda: search_state() is None, 3):
            p.key("ctrl-f")
            p.wait(lambda: search_state() is None, 3)


def run_search(text: str, want_id: str | None = None, deadline: float = 75.0) -> dict:
    """Fills the search panel input (IPC `search_set`) and presses Enter and submits (again every 5 s while the index is catching up)."""
    open_search_panel()
    must(p.app("search_set", text=text).get("ok"), "search_set failed")
    must(p.wait(lambda: (search_state() or {}).get("query") == text, 5), f"query not set: {(search_state() or {}).get('query')!r}")
    end = time.monotonic() + deadline
    while True:
        p.key("enter")
        done = p.wait(lambda: (st := search_state()) and st["has_searched"] and not st["loading"] and st, 8, 0.3)
        if done and (want_id is None and done["hits"] or want_id and any(h["message_id"] == want_id for h in done["hits"])):
            return done
        if time.monotonic() > end:
            raise AssertionError(f"search for {text!r} found no matching hit in {deadline:.0f}s (last: total={done and done['total']}, indexing={done and done['indexing']}, error={done and done['error']})")
        time.sleep(4)


def sc_search(ctx: Ctx) -> str:
    """core6-3. Unique message from tester2 is found by the Rust search panel (index delay retried), hit shows author and channel."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    close_search_panel()
    token = f"scnsearch{datetime.now():%H%M%S}"
    t0 = time.monotonic()
    msg = tester2_post(ctx, TEXT_CHANNEL, f"{token} 검색 시험 메시지")
    try:
        st = run_search(token, msg["id"])
        waited = time.monotonic() - t0
        hit = next(h for h in st["hits"] if h["message_id"] == msg["id"])
        ctx.shot("results")
        must(hit["author"] == OFFICIAL_USER, f"hit author is {hit['author']!r}, expected tester2")
        must(token in hit["excerpt"], f"hit excerpt lacks the token: {hit['excerpt']!r}")
        must(hit["jumpable"], "hit is not jumpable")
    finally:
        close_search_panel()
    ctx.evidence["state"] = ["search.query", "search.hits[]", "search.total"]
    return f"검색어 {token} → 결과 {st['total']}건 중 tester2 메시지(#{hit['channel_label'].lstrip('#') or TEXT_CHANNEL}) 표시, 전송~결과 {waited:.1f}s(색인 대기 포함)"


def jumped_to(message_id: str, channel_id: str, timeout: float = 12.0) -> dict:
    """True state once the message is highlighted, inside the loaded window and in the top group of the viewport."""

    def check() -> dict | None:
        s = p.app("state", channels=[], last=400)
        hl = s.get("highlighted_message") or {}
        in_window = any(m["id"] == message_id for m in s["messages"])
        if hl.get("message_id") == message_id and s.get("channel_id") == channel_id and in_window and message_id in (s.get("scroll_top_ids") or []):
            return s
        return None

    s = p.wait(check, timeout, 0.4)
    must(s, f"jump to {message_id} not reached (state: {({k: p.state().get(k) for k in ('channel_id', 'highlighted_message', 'scroll_top_ids')})})")
    return s


def sc_jump_to_message(ctx: Ctx) -> str:
    """core6-4. An old message (outside the loaded window) opens via a search result and via a deep link: window reloads around it, it is highlighted and at the viewport top."""
    cid = bulk_channel(ctx, BULK_SINGLE, False)
    p.link(f"fluxer://channels/{p.guild_id()}/{cid}")
    must(p.wait(lambda: p.state().get("channel_id") == cid and p.state().get("window"), 8), "scn-bulk did not open")
    close_search_panel()
    time.sleep(1.0)
    if p.state()["window"]["has_more_after"]:  # a window left historical by an earlier run keeps its slice (official behaviour)
        p.app("jump_to_present")
        p.wait(lambda: not p.state()["window"]["has_more_after"], 10)
        time.sleep(1.0)
    before = p.state()
    must(not before["window"]["has_more_after"], f"channel not at its newest end: {before['window']}")
    # 1. search result → jump (query is the zero-padded number; matches the old message only)
    st = run_search("0005")
    hit_ix = next((i for i, h in enumerate(st["hits"]) if "bulk 0005" in h["excerpt"] and h["channel_id"] == cid), None)
    must(hit_ix is not None, f"search for 0005 did not return message 5: {[h['excerpt'][:30] for h in st['hits']]}")
    target = st["hits"][hit_ix]["message_id"]
    ctx.shot("search_hit")
    r = p.app("search_jump", index=hit_ix)
    must(r.get("ok"), f"search_jump failed: {r}")
    s = jumped_to(target, cid)
    ctx.shot("after_search_jump")
    w1 = s["window"]
    must(w1["has_more_after"], "window around an old message must have newer pages left")
    close_search_panel()
    # 2. deep link to another old message (number 150 of the same channel)
    pick, cursor = None, None
    for _ in range(6):  # REST pages (newest first) until message 150 turns up
        page = ctx.rest.get(f"/channels/{cid}/messages?limit=100" + (f"&before={cursor}" if cursor else "")).json or []
        pick = next((m for m in page if bulk_seq(m["content"]) == 150), None)
        if pick or not page:
            break
        cursor = page[-1]["id"]
    must(pick, "message 150 not found via REST")
    p.link(f"fluxer://channels/{p.guild_id()}/{cid}/{pick['id']}")
    s2 = jumped_to(pick["id"], cid)
    ctx.shot("after_deep_link_jump")
    # 3. back to the newest end through the jump-to-present path
    p.app("jump_to_present")
    back = p.wait(lambda: (x := p.state())["window"] and not x["window"]["has_more_after"] and x["following_tail"] and x, 12, 0.5)
    must(back, f"newest end not restored after the jumps: {p.state()['window']}")
    ctx.evidence["state"] = ["highlighted_message", "scroll_top_ids", "window", "search.hits[]"]
    return (
        f"검색 결과(번호 5)→이동: 강조·뷰포트 최상단·창 {w1['len']}건(newer 남음), 딥링크(번호 150)→이동 성공, 최신 끝 복귀 확인"
        f" (검색 결과 카드 클릭은 flx가 없어 IPC search_jump로 같은 jump_to_channel_message 호출, 답장 원문·핀 클릭은 미검증)"
    )


def bulk_message(ctx: Ctx, cid: str, number: int) -> dict:
    """REST pages (newest first) of the seeded scn-bulk channel until message `number` turns up."""
    cursor = None
    for _ in range(6):
        page = ctx.rest.get(f"/channels/{cid}/messages?limit=100" + (f"&before={cursor}" if cursor else "")).json or []
        hit = next((m for m in page if bulk_seq(m["content"]) == number), None)
        if hit or not page:
            break
        cursor = page[-1]["id"]
    must(hit, f"bulk message {number} not found via REST")
    return hit


def sc_jump_reply_pin(ctx: Ctx) -> str:
    """core8-1. A reply row's original-message preview and a pin list entry's Jump button both open the old message (window reload, highlight, viewport top)."""
    cid = bulk_channel(ctx, BULK_SINGLE, False)
    p.link(f"fluxer://channels/{p.guild_id()}/{cid}")
    must(p.wait(lambda: p.state().get("channel_id") == cid and p.state().get("window"), 8), "scn-bulk did not open")
    close_search_panel()
    p.app("jump_to_present")
    p.wait(lambda: not p.state()["window"]["has_more_after"], 10)
    time.sleep(1.0)
    old = bulk_message(ctx, cid, 7)
    pinned = bulk_message(ctx, cid, 150)
    detail: list[str] = []
    reply_id = None
    try:
        # 1. a fresh reply (newest message) to an old one: click the original-message preview
        r = ctx.rest.post(
            f"/channels/{cid}/messages",
            {"content": f"scn-reply-{int(time.time())}", "message_reference": {"message_id": old["id"], "channel_id": cid, "type": 0}},
        )
        must(r.ok, f"reply POST failed: {r.status} {r.error}")
        reply_id = r.json["id"]
        jump_flx = "channel.reply-preview.replied-text-preview.jump-to-replied-message.button"
        found = p.wait(lambda: p.elements(jump_flx) or None, 6, 0.4)
        if not found:  # the view was not following the tail: scroll to the newest end like the "Jump to present" bar
            p.app("jump_to_present")
            found = p.wait(lambda: p.elements(jump_flx) or None, 8, 0.4)
        must(found, f"reply preview button not shown on the newest message (state: {({k: p.state().get(k) for k in ('channel_id', 'following_tail')})})")
        ctx.shot("reply_row")
        p.click(jump_flx, len(found) - 1)
        s = jumped_to(old["id"], cid)
        ctx.shot("after_reply_jump")
        detail.append(f"답장 원문(번호 7) 클릭 → 강조·뷰포트 최상단·창 {s['window']['len']}건")
        # 2. a pinned old message: header Pins popout → Jump
        p.app("jump_to_present")
        p.wait(lambda: not p.state()["window"]["has_more_after"], 12)
        time.sleep(1.0)
        # pin through the Rust client (the guild owner; tester2 lacks Manage Messages): the message must be loaded first
        p.link(f"fluxer://channels/{p.guild_id()}/{cid}/{pinned['id']}")
        jumped_to(pinned["id"], cid)
        pr = p.app("toggle_pin", message_id=pinned["id"], pin=True)
        must(pr.get("ok") and pr.get("changed"), f"toggle_pin failed: {pr}")
        must(p.wait(lambda: any(i["message"]["id"] == pinned["id"] for i in (ctx.rest.get(f"/channels/{cid}/messages/pins").json or {}).get("items", [])), 10, 0.5), "pin not on the server")
        p.app("jump_to_present")
        p.wait(lambda: not p.state()["window"]["has_more_after"], 12)
        time.sleep(1.0)
        p.click("channel.channel-header-components.channel-pins-button.channel-header-icon")
        pin_flx = "channel.pins-popout.pin-jump"
        pins = p.wait(lambda: p.elements(pin_flx) or None, 12, 0.4)
        must(pins, "pins popout shows no Jump button")
        ctx.shot("pins_popout")
        p.click(pin_flx, 0)
        s2 = jumped_to(pinned["id"], cid)
        ctx.shot("after_pin_jump")
        must(overlay() in (None, "None"), f"pins popout still open after the jump: {overlay()}")
        detail.append(f"핀 목록 Jump(번호 150) → 강조·뷰포트 최상단, 팝아웃 닫힘")
    finally:
        try:
            p.key("escape")
            p.link(f"fluxer://channels/{p.guild_id()}/{cid}/{pinned['id']}")
            jumped_to(pinned["id"], cid)
            p.app("toggle_pin", message_id=pinned["id"], pin=False)
            time.sleep(1.0)
            if reply_id:
                ctx.rest.delete(f"/channels/{cid}/messages/{reply_id}")
        except Exception:  # noqa: BLE001
            pass
        p.key("escape")
        p.app("jump_to_present")
        p.wait(lambda: (x := p.state())["window"] and not x["window"]["has_more_after"], 12)
    ctx.evidence["state"] = ["highlighted_message", "scroll_top_ids", "window"]
    return "; ".join(detail)


def sc_search_filters(ctx: Ctx) -> str:
    """core8-2. `from:tester2` and `in:<channel>` filters resolve to author/channel ids and narrow the search; an unknown name is ignored like the official parser."""
    cid = bulk_channel(ctx, BULK_SINGLE, False)
    gid = p.guild_id()
    p.link(f"fluxer://channels/{gid}/{cid}")
    must(p.wait(lambda: p.state().get("channel_id") == cid, 8), "scn-bulk did not open")
    close_search_panel()
    detail: list[str] = []
    # tester2 wrote every bulk message: from:tester2 keeps them, from:tester1 (a different author) must not.
    st = run_search(f"from:{OFFICIAL_USER} 0005")
    must(any("bulk 0005" in h["excerpt"] for h in st["hits"]), f"from:tester2 0005 lost the bulk message: {[h['excerpt'][:30] for h in st['hits']]}")
    a2 = next(h["author"] for h in st["hits"] if "bulk 0005" in h["excerpt"])
    must(all(h["author"] == a2 for h in st["hits"]), f"from:tester2 returned another author: {[h['author'] for h in st['hits']]}")
    detail.append(f"from:tester2 0005 → {st['total']}건, 모두 '{a2}'")
    close_search_panel()
    open_search_panel()
    must(p.app("search_set", text=f"from:{RUST_USER} 0005").get("ok"), "search_set failed")
    p.key("enter")
    done = p.wait(lambda: (x := search_state()) and x["has_searched"] and not x["loading"] and x, 12, 0.3)
    must(done, "from:tester1 search did not finish")
    must(not any("bulk 0005" in h["excerpt"] for h in done["hits"]), "from:tester1 still returned the tester2 bulk message")
    must(all(h["author"] != a2 for h in done["hits"]), "from:tester1 returned the tester2 author")
    detail.append(f"from:tester1 0005 → {done['total']}건(tester2 메시지 제외)")
    close_search_panel()
    # in: restricts to a channel by name regardless of the scope; the bulk message lives only in scn-bulk
    st = run_search(f"in:{BULK_SINGLE} 0005")
    must(any("bulk 0005" in h["excerpt"] and h["channel_id"] == cid for h in st["hits"]), "in:scn-bulk lost the bulk message")
    must(all(h["channel_id"] == cid for h in st["hits"]), "in:scn-bulk returned another channel")
    detail.append(f"in:{BULK_SINGLE} 0005 → {st['total']}건, 모두 해당 채널")
    close_search_panel()
    p.app("search_set", text="")
    ctx.evidence["state"] = ["search.query", "search.hits[]", "search.total"]
    return "; ".join(detail)


ACTION_BAR_BTN = "channel.message-action-bar.message-action-bar-button.button.click"


def newest_message_index() -> int:
    els = p.elements("channel.user-message.message-text")
    must(els, "no message-text elements rendered")
    return els.index(max(els, key=lambda e: e["rect"][1]))


def dialog_open() -> bool:
    return bool(p.state().get("dialog_open"))


def sc_delete_modal(ctx: Ctx) -> str:
    """core9-1. Own message: Edit → empty text → submit opens the delete confirm dialog; Escape cancels and the message stays (no real delete)."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    mk = marker("del")
    p.set_text(f"{mk} delete-modal target")
    p.submit()
    mine = p.wait(lambda: find_server(ctx, TEXT_CHANNEL, mk, RUST_USER), 10)
    must(mine, "own message not on the server")
    must(p.wait(lambda: find_client(mk), 5), "own message not in the client view model")
    p.app("jump_to_present")
    time.sleep(0.6)

    def hovered() -> list | None:
        p.hover("channel.user-message.message-text", newest_message_index())
        time.sleep(0.4)
        return p.elements(ACTION_BAR_BTN) or None

    must(p.wait(hovered, 6, 0.3), "action bar did not appear on hover")
    p.click(ACTION_BAR_BTN, 1)  # Edit (own message: React, Edit, Reply, Forward, More)
    must(p.wait(lambda: mk in (p.state().get("composer_text") or ""), 4), "Edit did not load the message into the composer")
    p.app("set_text", text="")
    time.sleep(0.3)
    p.app("submit")
    must(p.wait(dialog_open, 4), "empty edit submit did not open the delete confirm dialog")
    ctx.shot("modal")
    must(overlay() in (None, "None"), f"unexpected app overlay with the dialog open: {overlay()}")
    p.key("escape")
    must(p.wait(lambda: not dialog_open(), 4), "Escape did not close the delete dialog")
    must(find_client(mk), "message vanished from the client after cancel")
    time.sleep(0.8)
    srv = ctx.rest.get(f"/channels/{p.channel_id(TEXT_CHANNEL)}/messages/{mine['id']}")
    must(srv.ok, f"message gone on the server after cancel: HTTP {srv.status}")
    p.key("escape")  # leave edit mode
    time.sleep(0.3)
    p.set_text("")
    ctx.shot("after_cancel")
    ctx.evidence["state"] = ["dialog_open", "messages[]"]
    return "빈 편집 제출 → 삭제 확인 모달 열림, Escape 취소 후 클라이언트·서버에 메시지 유지(삭제 실행 없음)"


EMOJI_TOGGLE = "channel.textarea.textarea-buttons.textarea-button.expression-picker-toggle--4"
REACTION_PILL = "channel.message-reactions.message-reaction-item.reaction-button.click"


def picker_info() -> dict:
    s = p.state()
    return {"overlay": s.get("overlay"), "info": s.get("overlay_info") or {}, "composer": s.get("composer_text") or ""}


def sc_emoji_picker(ctx: Ctx) -> str:
    """core9-2. Emoji picker: composer insert (Enter closes, Shift+Enter keeps open), search results, reaction add/remove on a message."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    p.app("jump_to_present")
    p.set_text("")
    detail: list[str] = []
    # 1. composer insert
    p.click(EMOJI_TOGGLE)
    must(p.wait(lambda: picker_info()["overlay"] == "EmojiPicker", 4), "emoji toggle button did not open the picker")
    info = picker_info()["info"]
    must(info.get("target") == "Composer", f"picker target {info.get('target')}")
    must(info.get("choices", 0) > 0, "picker lists no emoji")
    ctx.shot("picker")
    p.key("enter")
    must(p.wait(lambda: picker_info()["overlay"] in ("None", None), 3), "Enter did not close the picker")
    one = picker_info()["composer"]
    must(one.strip(), "Enter did not insert an emoji into the composer")
    p.click(EMOJI_TOGGLE)
    must(p.wait(lambda: picker_info()["overlay"] == "EmojiPicker", 4), "picker did not reopen")
    p.key("shift-enter")
    time.sleep(0.5)
    two = picker_info()
    must(two["overlay"] == "EmojiPicker", "Shift+Enter closed the picker (should stay open)")
    must(len(two["composer"]) > len(one), "Shift+Enter did not insert a second emoji")
    detail.append(f"composer 삽입 Enter(닫힘)·Shift+Enter(유지) '{two['composer'].strip()}'")
    # 2. search
    must(p.app("emoji_search", text="pizza").get("ok"), "emoji_search IPC failed")
    found = p.wait(lambda: (i := picker_info()["info"]) and i.get("searching") and i.get("choices", 0) > 0 and i, 4)
    must(found, f"search 'pizza' returned no results: {picker_info()['info']}")
    must(any("pizza" in c for c in found["first"]), f"first result is not pizza: {found['first']}")
    ctx.shot("search")
    n_hit = found["choices"]
    p.app("emoji_search", text="zzzqqxx")
    none = p.wait(lambda: (i := picker_info()["info"]) and i.get("searching") and i.get("choices") == 0 and i, 4)
    must(none, f"nonsense query still has results: {picker_info()['info']}")
    p.app("emoji_search", text="")
    back = p.wait(lambda: (i := picker_info()["info"]) and not i.get("searching") and i.get("choices", 0) > 0 and i, 4)
    must(back, "clearing the query did not restore the sections")
    detail.append(f"검색 pizza {n_hit}건·무의미 0건·지우면 섹션 복원")
    p.key("escape")
    must(p.wait(lambda: picker_info()["overlay"] in ("None", None), 3), "Escape did not close the picker")
    p.set_text("")
    # 3. reaction add / remove on own fresh message
    mk = marker("emoji")
    p.set_text(f"{mk} reaction target")
    p.submit()
    mine = p.wait(lambda: find_server(ctx, TEXT_CHANNEL, mk, RUST_USER), 10)
    must(mine, "reaction target message not on the server")
    must(p.wait(lambda: find_client(mk), 5), "reaction target not in the client")
    p.app("jump_to_present")
    time.sleep(0.6)

    def hovered() -> list | None:
        p.hover("channel.user-message.message-text", newest_message_index())
        time.sleep(0.4)
        return p.elements(ACTION_BAR_BTN) or None

    must(p.wait(hovered, 6, 0.3), "action bar did not appear on hover")
    p.click(ACTION_BAR_BTN, 0)  # React: swaps the bar for the quick-reaction row, whose last button "+" opens the full picker
    bar = p.wait(lambda: next(iter(p.elements("channel.message-action-bar.message-action-bar-core.action-bar-container")), None), 4)
    must(bar, "React button did not show the quick-reaction row")
    ctx.shot("quick_row")
    bx, by, bw, bh = bar["rect"]
    # The quick-reaction buttons carry only debug selectors (no flx): "+" sits 27px left of the container's right edge.
    r = p.send("probe_click", x=bx + bw - 27, y=by + bh / 2)
    must(r.get("ok"), f"coordinate click on '+' failed: {r}")
    must(p.wait(lambda: picker_info()["overlay"] == "EmojiPicker", 4), "the quick row's '+' did not open the full picker")
    target = picker_info()["info"].get("target", "")
    must(target.startswith("Reaction"), f"picker target {target} (expected Reaction)")
    ctx.shot("reaction_picker")
    p.key("enter")
    cid = p.channel_id(TEXT_CHANNEL)

    def reaction() -> dict | None:
        m = find_client(mk)
        return next(iter((m or {}).get("reactions", [])), None)

    r = p.wait(lambda: (x := reaction()) and x["me"] and x, 8)
    must(r, f"reaction not added in the client (state={reaction()})")
    srv = p.wait(lambda: (ctx.rest.get(f"/channels/{cid}/messages/{mine['id']}").json or {}).get("reactions") or None, 6)
    must(srv, "reaction not on the server")
    glyph = r["emoji"]
    time.sleep(0.6)
    ctx.shot("reaction_added")
    pills = p.elements(REACTION_PILL)
    must(pills, "no reaction pill rendered")
    p.click_el(max(pills, key=lambda e: e["rect"][1]))
    gone = p.wait(lambda: not reaction() or not reaction()["me"], 8)
    must(gone, f"reaction not removed (state={reaction()})")
    srv2 = p.wait(lambda: not (ctx.rest.get(f"/channels/{cid}/messages/{mine['id']}").json or {}).get("reactions"), 6)
    must(srv2, "reaction still on the server after removal")
    detail.append(f"반응 추가({glyph})·pill 클릭 제거 서버 일치")
    ctx.evidence["state"] = ["overlay", "overlay_info", "composer_text", "messages[].reactions"]
    return "; ".join(detail)


def sc_trusted_domain(ctx: Ctx) -> str:
    """core9-3. Clicking an untrusted external link opens the warning modal (host + URL); Escape cancels without opening a browser or saving trust."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    host = "example.invalid"
    url = f"https://{host}/scn-trusted-domain"
    before = (ctx.rest.get("/users/@me/settings").json or {}).get("trusted_domains")
    mk = marker("link")
    # the link first so its start sits at the row's left edge (the click point does not depend on text metrics)
    tester2_post(ctx, TEXT_CHANNEL, f"{url} {mk}")
    must(p.wait(lambda: find_client(mk), 8), "link message did not arrive")
    p.app("jump_to_present")
    time.sleep(0.8)
    el = p.elements("channel.user-message.message-text")
    must(el, "no message-text rendered")
    x, y, w, h = max(el, key=lambda e: e["rect"][1])["rect"]
    # negative control: a click on the empty right part of the row opens nothing
    p.send("probe_click", x=x + w - 20, y=y + h / 2)
    time.sleep(0.5)
    must(overlay() in (None, "None"), f"click beside the link opened {overlay()}")
    r = p.send("probe_click", x=x + 40, y=y + h / 2)
    must(r.get("ok"), f"link click failed: {r}")
    must(p.wait(lambda: overlay() == "LinkWarning", 4), f"link click did not open the warning modal (overlay={overlay()})")
    ctx.shot("warning")
    p.key("escape")
    must(p.wait(lambda: overlay() in (None, "None"), 3), "Escape did not close the link warning")
    after = (ctx.rest.get("/users/@me/settings").json or {}).get("trusted_domains")
    must(after == before, f"trusted_domains changed: {before} -> {after}")
    ctx.shot("after_cancel")
    ctx.evidence["state"] = ["overlay"]
    ctx.evidence["rest"] = ["GET /users/@me/settings (trusted_domains unchanged)"]
    return f"미신뢰 링크({host}) 클릭 → 경고 모달, 링크 밖 클릭은 무반응, Escape 취소·trusted_domains 불변·브라우저 미실행"


MEMBER_ROW = "channel.member-list-item.focus-ring-wrapper"


def sc_profile_popout(ctx: Ctx) -> str:
    """core9-4. A member list click opens the profile popout: name, username, banner/actions/mutual-communities blocks, role count equals the server."""
    must(p.open_channel(TEXT_CHANNEL), "could not open #general")
    gid = p.guild_id()
    members = ctx.rest.get(f"/guilds/{gid}/members?limit=100")
    must(members.ok and isinstance(members.json, list), "member list REST failed")
    by_name = {m["user"]["username"]: m for m in members.json}
    rows = p.elements(MEMBER_ROW)
    must(len(rows) >= 2, f"member list shows {len(rows)} rows")
    seen: list[str] = []
    for i in range(len(rows)):
        p.click(MEMBER_ROW, i)
        must(p.wait(lambda: overlay() == "Profile", 4), f"member row {i} did not open the profile popout")
        info = p.wait(lambda: (x := p.state().get("overlay_info")) and x.get("display_name") and x, 6)
        must(info, "profile card never loaded a name")
        time.sleep(1.0)
        info = p.state().get("overlay_info") or info  # the REST profile (mutual guilds, badges) lands after the cached card
        user = next((m for m in members.json if m["user"]["id"] == info["user_id"]), None)
        must(user, f"profile user {info['user_id']} not in the guild member list")
        name = user["user"].get("global_name") or user["user"]["username"]
        must(info["display_name"] in (name, user.get("nick") or name), f"profile name {info['display_name']!r} != server {name!r}")
        must(len(user.get("roles", [])) == info["roles"], f"roles {info['roles']} != server {len(user.get('roles', []))}")
        flx_blocks = {e["flx"] for e in p.inspect()}
        for need in (
            "user.profile.profile-card.profile-card-banner.banner-wrapper.banner-context-menu",
            "user.profile.profile-card.profile-card-user-info.display-name-tooltip",
        ):
            must(need in flx_blocks, f"profile popout lacks {need}")
        if not info["is_self"] and info["mutual_guilds"]:  # the own card has no mutual-communities list
            must("user.user-profile-modal.mutual-guild-item.button.click" in flx_blocks, "profile popout lacks the mutual-guild row")
        ctx.shot(f"popout_{user['user']['username']}")
        seen.append(f"{user['user']['username']}(역할 {info['roles']}·배지 {info['badges']}·연결 {info['connected_accounts']}·공동 서버 {info['mutual_guilds']})")
        p.key("escape")
        must(p.wait(lambda: overlay() in (None, "None"), 3), "Escape did not close the profile popout")
        time.sleep(0.3)
    ctx.evidence["state"] = ["overlay", "overlay_info"]
    ctx.evidence["rest"] = ["GET /guilds/{g}/members"]
    return "프로필 팝아웃 열림·닫힘, 이름·역할 수 서버 일치, 배너·이름·공동 서버 블록 표시: " + ", ".join(seen)


# ----------------------------------------------------------------------- verify1: account, settings and voice UI

SIGN_OUT_FLX = "app.settings-modal-layout.settings-modal-sidebar-item.button--2"
LOGOUT_CANCEL_FLX = "app.desktop-settings-view.logout-confirm.cancel"
TWO_FACTOR_FLX = "user.account-security-tab.security-tab.security-tab-content.button.push--2"
ADD_PASSKEY_FLX = "user.account-security-tab.security-tab.security-tab-content.button.add-passkey"


def settings_open(tab: str) -> None:
    """Opens a settings tab by deep link at 1280x800 and waits for the Settings overlay."""
    close_overlays()
    p.resize(1280, 800)
    p.link(f"fluxer://scene/settings/{tab}")
    must(p.wait(lambda: overlay() == "Settings", 6), f"settings did not open (overlay={overlay()})")
    time.sleep(0.6)


def rust_account_rest() -> p.Rest:
    return p.rest_as(RUST_USER)


def sc_logout_confirm(ctx: Ctx) -> str:
    """verify1-2. Settings sidebar Sign out opens the confirm panel; Stay signed in closes it and the session stays (no real logout)."""
    me_before = rust_account_rest().get("/users/@me")
    must(me_before.ok, f"GET /users/@me failed before: {me_before.status}")
    settings_open("account")
    try:
        must(p.click(SIGN_OUT_FLX).get("ok"), "could not click the sidebar Sign out item")
        must(p.wait(lambda: p.elements(LOGOUT_CANCEL_FLX), 4), "Sign out confirm panel did not open")
        ctx.shot("confirm")
        must(p.click(LOGOUT_CANCEL_FLX).get("ok"), "could not click Stay signed in")
        must(p.wait(lambda: not p.elements(LOGOUT_CANCEL_FLX), 4), "confirm panel stayed open after Stay signed in")
        # Second round: the panel opens again and is not left stuck.
        must(p.click(SIGN_OUT_FLX).get("ok"), "could not reopen the Sign out confirm")
        must(p.wait(lambda: p.elements(LOGOUT_CANCEL_FLX), 4), "Sign out confirm panel did not reopen")
        p.click(LOGOUT_CANCEL_FLX)
        must(p.wait(lambda: not p.elements(LOGOUT_CANCEL_FLX), 4), "confirm panel stayed open after the second cancel")
        ctx.shot("after_cancel")
    finally:
        close_overlays()
    s = p.state()
    must(s["connection"] == "Online", f"Rust connection is {s['connection']!r} after cancelling the sign-out")
    me_after = rust_account_rest().get("/users/@me")
    must(me_after.ok and me_after.json["id"] == me_before.json["id"], "account session changed")
    ctx.evidence["logout"] = {"panel": True, "cancel": True, "session": "kept", "connection": s["connection"]}
    return "Sign out 클릭 → 확인 패널(Stay signed in 버튼) 열림, 두 번 취소 후 패널 닫힘·세션 유지(Online, /users/@me 200) — 실제 로그아웃 없음"


def sc_totp_card(ctx: Ctx) -> str:
    """verify1-1/3. Account tab shows the two-factor and passkey cards; no button is pressed and mfa/session state is unchanged (T3)."""
    before = rust_account_rest().get("/users/@me")
    must(before.ok and isinstance(before.json, dict), f"GET /users/@me failed: {before.status}")
    settings_open("account")
    try:
        two = p.elements(TWO_FACTOR_FLX)
        must(two, "two-factor card button not rendered")
        passkey = p.elements(ADD_PASSKEY_FLX)
        must(passkey, "Add passkey button not rendered")
        ctx.shot("security")
    finally:
        close_overlays()
    after = rust_account_rest().get("/users/@me")
    must(after.ok and after.json.get("mfa_enabled") == before.json.get("mfa_enabled"), "mfa_enabled changed")
    ctx.evidence["security"] = {
        "two_factor_button_rect": [round(v) for v in two[0]["rect"]],
        "passkey_button_rect": [round(v) for v in passkey[0]["rect"]],
        "mfa_enabled": before.json.get("mfa_enabled"),
        "mfa_unchanged": True,
    }
    ctx.notes.append("TOTP 설정 모달은 미구현(TODO)이고 패스키 등록은 Windows 보안 키 프롬프트가 필요해 카드·버튼 표시까지만 확인(T3)")
    return f"2FA 카드(Set up 버튼)·패스키 카드(Add passkey 버튼) 표시, mfa_enabled={before.json.get('mfa_enabled')!r} 불변(클릭 없음)"


def sc_ptt_gate(ctx: Ctx) -> str:
    """verify1-22. Push-to-talk mode closes the microphone gate until the (simulated) key is held; global hook installs for a bound key; everything is restored."""
    gid, vid = p.guild_id(), p.channel_id(VOICE_CHANNEL)
    orig_mode = bool(p.state()["voice"]["ptt"]["mode"])
    must(not orig_mode, "expected push-to-talk off at the start")
    detail: list[str] = []
    try:
        time.sleep(4)
        p.link(f"fluxer://scene/voice/{gid}/{vid}")
        must(p.wait(lambda: p.state()["voice"]["state"] == "Connected", 35, 0.5), "Rust did not connect to voice")
        must(not p.state()["voice"]["self_mute"], "microphone muted before the PTT check")
        on = p.app("voice_ptt", mode=True)
        must(on.get("ok") and on.get("mode") is True and on.get("held") is False, f"enable PTT failed: {on}")
        gated = p.app("voice_ptm")
        must(gated.get("mic_gated_off") is True, f"PTT on but microphone not gated off: {gated}")
        detail.append("PTT 켬 → 키를 누르기 전 마이크 게이트 닫힘")
        ctx.shot("gate_closed")
        held = p.app("voice_ptt", held=True)
        must(held.get("held") is True, f"PTT hold failed: {held}")
        open_gate = p.app("voice_ptm")
        must(open_gate.get("mic_gated_off") is False, f"PTT held but microphone still gated off: {open_gate}")
        must(p.state()["voice"]["ptt"] == {"mode": True, "held": True}, f"state ptt mismatch: {p.state()['voice']['ptt']}")
        detail.append("키 누름(시뮬레이션) → 게이트 열림·state 일치")
        ctx.shot("gate_open")
        released = p.app("voice_ptt", held=False)
        must(released.get("held") is False, f"PTT release failed: {released}")
        must(p.app("voice_ptm").get("mic_gated_off") is True, "gate did not close after release")
        detail.append("키 뗌 → 게이트 다시 닫힘")
        hooked = p.app("voice_ptt", combo="F13")  # unused key: the hook intercepts nothing the user types
        must(hooked.get("global_hook") is True, f"global hook not installed for a bound key: {hooked}")
        detail.append("바인딩 있음 → 전역 훅 설치(IPC 응답, 실제 키 입력 없음)")
    finally:
        p.app("voice_ptt", combo="")
        off = p.app("voice_ptt", mode=orig_mode, held=False)
        p.link("fluxer://scene/voice-leave")
        p.wait(lambda: p.state()["voice"]["state"] == "Disconnected", 10)
    final = p.state()["voice"]
    must(final["ptt"] == {"mode": orig_mode, "held": False}, f"PTT state not restored: {final['ptt']}")
    must(off.get("global_hook") is False, f"global hook stayed installed after restore: {off}")
    detail.append("모드 원복·훅 제거·음성 퇴장")
    ctx.evidence["ptt"] = {"mode_restored": orig_mode, "hook_removed": True}
    ctx.notes.append("실제 전역 키 입력·마이크 오디오 송출은 확인하지 않음(키 주입 금지·하드웨어)")
    return "; ".join(detail)


MOTION_NOTE_FLX = "user.accessibility-tab.animation-tab.animation-tab-content.reduced-motion-note"
SWITCH_ROOT_FLX = "ui.form.switch.switch-root"


def motion_pref() -> str:
    return str(p.state()["reduced_motion"])


def click_motion_switch(which: int) -> None:
    """Clicks one switch of the Motion section (the last section of the Accessibility tab): 0 sync with system, 1 Reduce motion."""
    roots = p.elements(SWITCH_ROOT_FLX)
    must(len(roots) >= 3, f"Motion switches not rendered ({len(roots)} switch roots)")
    index = len(roots) - 3 + which
    p.scroll_into_view(SWITCH_ROOT_FLX, index)
    time.sleep(0.4)
    must(p.click(SWITCH_ROOT_FLX, index).get("ok"), f"could not click Motion switch {which}")
    time.sleep(0.5)


def sc_accessibility_motion(ctx: Ctx) -> str:
    """verify1-18. Motion settings: Sync with system / Reduce motion switches change the stored choice (probe state + reduced-motion note), survive closing and reopening settings, then restore."""
    settings_open("accessibility")
    detail: list[str] = []
    orig = motion_pref()
    ctx.evidence["motion"] = {"initial": orig}
    try:
        if orig != "system":
            click_motion_switch(0)
            must(motion_pref() == "system", f"Sync with system did not store 'system' (now {motion_pref()!r})")
        click_motion_switch(0)
        must(motion_pref() == "off", f"unsync did not store 'off' (now {motion_pref()!r})")
        must(not p.elements(MOTION_NOTE_FLX), "reduced-motion note shown while Reduce motion is off")
        detail.append("동기화 끔 → off 저장")
        click_motion_switch(1)
        must(motion_pref() == "on", f"Reduce motion did not store 'on' (now {motion_pref()!r})")
        must(p.wait(lambda: p.elements(MOTION_NOTE_FLX), 3), "reduced-motion note did not appear")
        detail.append("Reduce motion 켬 → on 저장·모션 감소 안내 표시")
        ctx.shot("reduced")
        close_overlays()
        settings_open("accessibility")
        must(motion_pref() == "on" and p.elements(MOTION_NOTE_FLX), f"choice not kept after reopening settings ({motion_pref()!r})")
        detail.append("설정을 닫았다 열어도 유지")
        click_motion_switch(1)
        must(motion_pref() == "off", f"Reduce motion off did not store 'off' (now {motion_pref()!r})")
        detail.append("Reduce motion 끔 → off")
        ctx.evidence["motion"]["sequence"] = ["system", "off", "on", "on(reopened)", "off"]
    finally:
        try:
            settings_open("accessibility")
            if orig == "system" and motion_pref() != "system":
                click_motion_switch(0)
            elif orig == "on" and motion_pref() != "on":
                if motion_pref() == "system":
                    click_motion_switch(0)
                click_motion_switch(1)
            elif orig == "off" and motion_pref() != "off":
                if motion_pref() == "system":
                    click_motion_switch(0)
                else:
                    click_motion_switch(1)
        finally:
            close_overlays()
    must(motion_pref() == orig, f"motion setting not restored: {motion_pref()!r} vs {orig!r}")
    ctx.evidence["motion"]["restored"] = motion_pref()
    detail.append(f"원래 값 '{orig}'로 복원")
    ctx.notes.append("디스크 저장은 prefs 단위 테스트(reduced_motion_pref_parses_and_falls_back_to_system)가 덮고, 실행 중 재시작은 이 시나리오 범위 밖")
    return "; ".join(detail)


def sc_group_dm_create(ctx: Ctx) -> str:
    """verify1-11. Create a group DM with two friends (tester3 + the official account) from the DM list; the server and the other member list it. Reuses an existing identical group DM."""
    mine = rust_account_rest()
    rel = mine.get("/users/@me/relationships")
    must(rel.ok and isinstance(rel.json, list), f"GET relationships failed: {rel.status}")
    friends = {x["user"]["username"]: x["user"]["id"] for x in rel.json if x["type"] == 1}
    third = "tester3"
    if third not in friends or OFFICIAL_USER not in friends:
        raise Skip(f"{RUST_USER}와 {third}/{OFFICIAL_USER}의 친구 관계가 없어 그룹 DM을 만들 수 없음(지시 세션이 시험 계정 친구 관계 필요)")
    want = {friends[third], friends[OFFICIAL_USER]}

    def group_dm() -> dict | None:
        r = mine.get("/users/@me/channels")
        must(r.ok and isinstance(r.json, list), f"GET channels failed: {r.status}")
        return next((c for c in r.json if c["type"] == 3 and {u["id"] for u in c.get("recipients", [])} == want), None)

    existing = group_dm()
    close_overlays()
    p.link("fluxer://friends")
    time.sleep(0.8)
    btn = "channel.direct-message.dm-list.dm-create-button.open-create-dm-modal"
    created = False
    if existing is None:
        must(p.elements(btn), "create-DM button not rendered")
        p.click(btn)
        must(p.wait(lambda: overlay() == "CreateGroupDm", 5), "create group DM dialog did not open")
        must(p.app("gdm_pick", user_id=friends[third]).get("ok"), "could not pick the first recipient")
        ctx.shot("picked")
        # The second pick and Create share one IPC call (a pick toggles the row, `submit` presses Create).
        must(p.app("gdm_pick", user_id=friends[OFFICIAL_USER], submit=True).get("ok"), "could not pick the second recipient and submit Create")
        created = True
        found = p.wait(group_dm, 15)
        must(found, "group DM not on the server after Create")
        existing = found
    cid = existing["id"]
    dm = p.wait(lambda: next((d for d in p.state()["dms"] if d["channel_id"] == cid), None), 10)
    must(dm, "group DM not in the Rust client model")
    must(dm["type"] != "Dm", f"group DM has the one-to-one type {dm['type']!r}")
    theirs = ctx.rest.get("/users/@me/channels")
    must(theirs.ok and any(c["id"] == cid for c in theirs.json), "official account does not list the group DM")
    close_overlays()
    p.link(f"fluxer://channels/@me/{cid}")
    opened = p.wait(lambda: p.state().get("channel_id") == cid, 8)
    ctx.shot("opened")
    must(opened, "group DM did not open in the Rust client")
    p.link("fluxer://friends")
    ctx.evidence["group_dm"] = {"channel_id": cid, "created_now": created, "recipients": sorted(u["username"] for u in existing["recipients"]), "type": dm["type"]}
    ctx.notes.append("수신자 제거·나가기는 T3라 실행하지 않아 시험 그룹 DM이 남음(다음 실행은 재사용)")
    return f"그룹 DM {'생성' if created else '재사용'}: 수신자 {sorted(u['username'] for u in existing['recipients'])}, 서버·공식 계정·Rust 모델 모두 표시, 열림"


SHARE_BTN = "voice.voice-control-bar.voice-control-bar-inner.button.undefined--4"
PICKER_TAB = "ui.tabs.tab.button"
PICKER_PREFIX = "voice.screen-share-picker-modal"


def sc_voice_picker(ctx: Ctx) -> str:
    """verify1-23. In voice, the screen share button opens the picker with its three tabs (Applications, Screens, Devices); each tab renders; Escape closes it without streaming."""
    gid, vid = p.guild_id(), p.channel_id(VOICE_CHANNEL)
    p.resize(1280, 800)
    detail: list[str] = []
    tabs_seen: dict[str, dict] = {}
    try:
        time.sleep(4)
        p.link(f"fluxer://scene/voice/{gid}/{vid}")
        must(p.wait(lambda: p.state()["voice"]["state"] == "Connected", 35, 0.5), "Rust did not connect to voice")
        time.sleep(1.5)
        must(p.click(SHARE_BTN).get("ok"), "could not click the screen share button")
        must(p.wait(lambda: overlay() == "ScreenSharePicker", 6), f"screen share picker did not open (overlay={overlay()})")
        time.sleep(1.0)
        tabs = p.elements(PICKER_TAB)
        must(len(tabs) == 3, f"expected 3 picker tabs, got {len(tabs)}")
        for index, name in enumerate(("Applications", "Screens", "Devices")):
            must(p.click(PICKER_TAB, index).get("ok"), f"could not click the {name} tab")
            time.sleep(1.2)
            must(overlay() == "ScreenSharePicker", f"picker closed after the {name} tab click")
            under = [e for e in p.inspect() if e["flx"].startswith(PICKER_PREFIX)]
            grid = [e for e in under if e["flx"] == f"{PICKER_PREFIX}.grid"]
            must(grid, f"{name} tab renders no grid")
            tabs_seen[name] = {"elements": len(under), "grid": [round(v) for v in grid[0]["rect"]]}
            ctx.shot(f"tab_{name.lower()}")
        detail.append("탭 3개(Applications·Screens·Devices) 전환·각 탭 그리드 렌더: " + ", ".join(f"{k} {v['elements']}개 요소" for k, v in tabs_seen.items()))
        must(not p.state()["voice"]["stream"].get("self_stream"), f"a stream started while only browsing the picker: {p.state()['voice']['stream']}")
        p.key("escape")
        must(p.wait(lambda: overlay() != "ScreenSharePicker", 4), "Escape did not close the picker")
        detail.append("Escape로 닫힘·송출 시작 없음")
    finally:
        close_overlays()
        p.link("fluxer://scene/voice-leave")
        p.wait(lambda: p.state()["voice"]["state"] == "Disconnected", 10)
    ctx.evidence["picker"] = tabs_seen
    ctx.notes.append("썸네일 내용·실제 송출은 캡처 장치(하드웨어)와 사람 눈이 필요해 확인하지 않음")
    return "; ".join(detail)


def sc_screen_share(ctx: Ctx) -> str:
    """tool3-T1 smoke. In voice, picking the first picker source starts a self stream and the share button stops it (Rust state only; the two-way video check stays in share_check.py)."""
    gid, vid = p.guild_id(), p.channel_id(VOICE_CHANNEL)
    p.resize(1280, 800)
    detail: list[str] = []
    try:
        time.sleep(4)
        p.link(f"fluxer://scene/voice/{gid}/{vid}")
        must(p.wait(lambda: p.state()["voice"]["state"] == "Connected", 35, 0.5), "Rust did not connect to voice")
        time.sleep(1.5)
        must(p.click(SHARE_BTN).get("ok"), "could not click the screen share button")
        must(p.wait(lambda: overlay() == "ScreenSharePicker", 6), f"screen share picker did not open (overlay={overlay()})")
        time.sleep(1.0)
        must(p.click(PICKER_TAB, 1).get("ok"), "could not click the Screens tab")
        time.sleep(1.2)
        cards = p.elements(f"{PICKER_PREFIX}.card.button")
        must(cards, "Screens tab lists no source card")
        must(p.click(f"{PICKER_PREFIX}.card.button", 0).get("ok"), "could not click the first source card")
        must(p.wait(lambda: p.state()["voice"]["stream"].get("self_stream"), 25, 0.5), f"stream did not start: {p.state()['voice']['stream']}")
        detail.append("첫 화면 소스 선택으로 송출 시작(self_stream)")
        time.sleep(3)
        ctx.shot("screen_share_on")
        must(p.click(SHARE_BTN).get("ok"), "could not click the share button to stop")
        must(p.wait(lambda: not p.state()["voice"]["stream"].get("self_stream"), 15, 0.5), f"stream did not stop: {p.state()['voice']['stream']}")
        detail.append("공유 버튼으로 송출 종료")
    finally:
        try:
            if p.state()["voice"]["stream"].get("self_stream") and p.click(SHARE_BTN).get("ok"):
                p.wait(lambda: not p.state()["voice"]["stream"].get("self_stream"), 10, 0.5)
        except Exception:
            pass
        close_overlays()
        p.link("fluxer://scene/voice-leave")
        p.wait(lambda: p.state()["voice"]["state"] == "Disconnected", 10)
    ctx.notes.append("영상 수신·색 확인은 share_check.py 담당(릴리스+워커 필요)")
    return "; ".join(detail)


SCENARIOS: dict[str, tuple[Callable[[Ctx], str], str]] = {
    "profile-popout": (sc_profile_popout, "멤버 클릭 프로필 팝아웃 열림·이름·역할 수 서버 일치·닫힘"),
    "trusted-domain": (sc_trusted_domain, "외부 링크 신뢰 도메인 경고 모달 열림·취소(신뢰 저장 없음)"),
    "emoji-picker": (sc_emoji_picker, "이모지 피커 composer 삽입·검색·반응 추가/제거"),
    "delete-modal": (sc_delete_modal, "자기 메시지 삭제 확인 모달 열림·취소(실삭제 없음)"),
    "message": (sc_message, "메시지 전송(한글)·tester2 실시간 수신"),
    "reaction": (sc_reaction, "반응 pill 표시·토글"),
    "mention": (sc_mention, "멘션 수신 시 안읽음·멘션 배지"),
    "attach": (sc_attach, "이미지·파일 첨부 업로드"),
    "paste": (sc_paste, "클립보드 이미지 붙여넣기 업로드"),
    "reconnect": (sc_reconnect, "게이트웨이 강제 재연결 후 송수신"),
    "voice": (sc_voice, "음성 채널 입장·퇴장·마이크 장치 상태"),
    "toast": (sc_toast, "비활성 창 멘션 토스트(내부 기록)"),
    "dm-open": (sc_dm_open, "DM 열기·재사용·양방향 송수신"),
    "invite-create": (sc_invite_create, "초대 링크 생성·tester2 API 확인"),
    "invite-preview": (sc_invite_preview, "초대 딥링크 참가 대화상자 미리보기"),
    "channel-create": (sc_channel_create, "채널 생성(모달)·서버·사이드바"),
    "channel-edit": (sc_channel_edit, "채널 이름·주제 편집·서버 일치"),
    "roles-view": (sc_roles_view, "역할 모달 열림·역할 목록 일치(보기만)"),
    "channel-permissions-view": (sc_channel_permissions_view, "채널 권한 탭 열림·overwrite 일치(보기만)"),
    "friends-view": (sc_friends_view, "친구 화면 탭·관계 목록 일치(요청 없음)"),
    "group-dm": (sc_group_dm, "그룹 DM 생성 대화상자 열림(생성은 SKIP)"),
    "toast-os": (sc_toast_os, "OS 토스트 show() 성공·전체 화면 캡처"),
    "tray": (sc_tray, "트레이 설치·닫기→최소화·복원·자동 시작 Run 값"),
    "voice-audio": (sc_voice_audio, "음성 송수신 트랙·tester2 테스트 톤 레벨"),
    "audio-device": (sc_audio_device, "오디오 장치 목록·입출력 선택 저장·복원"),
    "reconnect-outage": (sc_reconnect_outage, "게이트웨이 6초 끊김 중 tester2 메시지가 재연결 뒤 표시"),
    "reconnect-idle": (sc_reconnect_idle, "10분 유휴 후 수신·메모리 증가(긴 시나리오, all 제외, --timeout 800)"),
    "unread-mention": (sc_unread_mention, "다른 채널 안읽음·멘션 배지·해제·첫 안읽음 점프·읽음 처리"),
    "notify-sound": (sc_notify_sound, "메시지·멘션 소리 재생 경로 호출·알림 끔 시 무음"),
    "mic-meter": (sc_mic_meter, "설정 음성 탭 마이크 테스트 미터 실입력 레벨·정지·설정 닫으면 종료"),
    "drag-upload": (sc_drag_upload, "파일 드롭(FileDrop 이벤트) 트레이 대기·업로드"),
    "friends-tabs": (sc_friends_tabs, "친구 탭 4개 전환·행 수가 관계 목록과 일치(요청 없음)"),
    "channel-mute": (sc_channel_mute, "채널 15분 음소거 → 멘션 알림·소리 억제 → 해제 복원"),
    "notif-override": (sc_notif_override, "길드·DM 알림 override REST 저장 확인 및 원복"),
    "role-edit": (sc_role_edit, "시험 역할 scn-role 생성·권한 토글 저장·서버 일치·복원"),
    "default-role-edit": (sc_default_role_edit, "@everyone 권한 하나 저장·REST PATCH 원복 확인"),
    "danger-confirm": (sc_danger_confirm, "삭제·탈퇴·킥·밴·차단 확인창 취소와 REST 상태 유지"),
    "invite-join": (sc_invite_join, "이미 참가한 길드 초대 확인 경로(오류·중복 없음)"),
    "scroll-bulk": (sc_scroll_bulk, "메시지 320개 끝까지 위로·아래로 스크롤: 페이지 로드 누락·중복·위치 튐·프레임 간격(--timeout 400)"),
    "presence": (sc_presence, "상태 online→idle→dnd→invisible→online 공식 멤버 목록 반영·tester2 상태 변경 Rust 반영·복원"),
    "search": (sc_search, "고유 메시지 전송 후 Rust 검색 패널 결과 표시(색인 지연 재시도)"),
    "jump-reply-pin": (sc_jump_reply_pin, "답장 원문 클릭·핀 목록 Jump로 오래된 메시지 이동(강조·뷰포트·팝아웃 닫힘)"),
    "search-filters": (sc_search_filters, "검색 from:·in: 필터가 작성자·채널로 해석돼 결과를 좁힘"),
    "jump-to-message": (sc_jump_to_message, "오래된 메시지로 검색 결과·딥링크 이동(강조·뷰포트·창 재로드)"),
    "voice-picker": (sc_voice_picker, "음성 중 화면 공유 선택기 열림·탭 3개 전환·Escape 닫힘(송출 없음)"),
    "group-dm-create": (sc_group_dm_create, "tester3·공식 계정과 그룹 DM 생성(재사용 가능)·서버·양쪽 계정 표시·열림"),
    "accessibility-motion": (sc_accessibility_motion, "접근성 Motion 설정: 동기화·Reduce motion 변경 유지·원복"),
    "logout-confirm": (sc_logout_confirm, "설정 Sign out 확인 패널 열림·취소·세션 유지(실제 로그아웃 없음)"),
    "totp-card": (sc_totp_card, "계정 탭 2FA·패스키 카드 표시·mfa_enabled 불변(클릭 없음, T3)"),
    "ptt-gate": (sc_ptt_gate, "푸시투토크 켬 → 마이크 게이트 닫힘·키 누름 시 열림·전역 훅 설치·원복"),
    "screen-share": (sc_screen_share, "음성 중 화면 소스 선택으로 송출 시작·공유 버튼으로 종료(Rust 상태, 스모크용)"),
}

# Named scenario suites (`run --suite smoke`): the release gate in scripts/publish_github_release.ps1.
SUITES: dict[str, list[str]] = {
    "smoke": ["voice", "message", "screen-share"],
}

# Scenarios that run for minutes: skipped by `run all`, named explicitly (`run reconnect-idle --timeout 800`).
LONG = {"reconnect-idle", "notif-override"}
# Scenarios that need extra time for rate limits, independent steps, or rollback.
MIN_TIMEOUT = {"scroll-bulk": 400.0, "default-role-edit": 240.0, "danger-confirm": 240.0}


# ------------------------------------------------------------------------------------------------ runner


def restore() -> list[str]:
    notes = []
    try:
        p.focus(None)
        s = p.state()
        if s["voice"]["state"] != "Disconnected":
            p.link("fluxer://scene/voice-leave")
            time.sleep(1.5)
        p.link("fluxer://scene/close-overlays")
        p.set_text("")
        p.link("fluxer://scene/theme/dark")
        import env

        p.link("fluxer://" + env.load_config().markdown_route.lstrip("/"))
        ok = p.wait_text("markdown", 10, "channel.channel-header.channel-name")
        notes.append("restored #markdown/dark" if ok else "restore: #markdown header not confirmed")
    except Exception as exc:  # noqa: BLE001
        notes.append(f"restore failed: {exc}")
    return notes


def official_guard() -> str:
    """Between scenarios: check the official app (CDP globals, fetch guard, REST GET) and repair it once.

    A scenario (voice-audio, core7) once left the official page without `__FLUXER_DEBUG__` and with a capture guard that
    answers POST with 405, so the next eleven scenarios failed one after another. A leftover guard is removed in place;
    anything else gets a single `env.py heal` (CDP reload). Returns a note when something was repaired, else "".
    """

    def probe(fix: bool) -> dict:
        args = ["node", str(HERE / "official_health.mjs"), "--attach", str(_lane_cdp_port())] + (["--fix"] if fix else [])
        try:
            r = subprocess.run(args, capture_output=True, text=True, timeout=30, cwd=ROOT)
            return json.loads(r.stdout.strip().splitlines()[-1])
        except Exception as exc:  # noqa: BLE001
            return {"ok": False, "error": f"{type(exc).__name__}: {exc}"}

    def rest_ok() -> bool:
        try:
            return bool(p.rest().get("/users/@me").ok)
        except Exception:  # noqa: BLE001
            return False

    h = probe(True)
    note = "removed leftover fetch guard; " if h.get("fixed") else ""
    if h.get("ok") and rest_ok():
        return note.rstrip("; ")
    why = h.get("error") or f"debug={h.get('debug')} fetch_native={h.get('fetch_native')} guard={h.get('guard')}"
    r = subprocess.run(
        [sys.executable, "-I", str(HERE / "env.py"), "heal"], capture_output=True, text=True, timeout=300, cwd=ROOT
    )
    if p._REST is not None:
        p._REST.close()
        p._REST = None
    time.sleep(3)
    h2 = probe(True)
    ok = bool(h2.get("ok")) and rest_ok()
    return f"{note}official unhealthy ({why}) -> env.py heal rc={r.returncode}, now {'healthy' if ok else 'STILL UNHEALTHY'}"


def run_one(name: str, ctx: Ctx, timeout: float) -> dict:
    fn, title = SCENARIOS[name]
    ctx.current, ctx.evidence, ctx.notes = name, {}, []
    box: dict = {}

    def target() -> None:
        try:
            detail = sc_notif_override(ctx, timeout) if name == "notif-override" else fn(ctx)
            box["status"], box["detail"] = "PASS", detail
        except Skip as exc:
            box["status"], box["detail"] = "SKIP", str(exc)
        except AssertionError as exc:
            box["status"], box["detail"] = "FAIL", str(exc)
        except Exception as exc:  # noqa: BLE001
            box["status"], box["detail"] = "FAIL", f"{type(exc).__name__}: {exc}"

    started = time.monotonic()
    if name == "notif-override":
        # A cooperative deadline keeps the rollback on the same thread.
        target()
    else:
        th = threading.Thread(target=target, daemon=True)
        th.start()
        th.join(timeout)
        if th.is_alive():
            box["status"], box["detail"] = "FAIL", f"timeout after {timeout:.0f}s"
    sec = round(time.monotonic() - started, 1)
    ev = dict(ctx.evidence)
    if ctx.notes:
        ev["notes"] = list(ctx.notes)
    return {
        "name": name,
        "title": title,
        "status": box["status"],
        "first_status": box["status"],
        "detail": box["detail"],
        "sec": sec,
        "evidence": ev,
    }


def head_sha() -> str:
    r = subprocess.run(["git", "rev-parse", "--short=9", "HEAD"], capture_output=True, text=True, cwd=ROOT)
    return r.stdout.strip()


def _lane_cdp_port() -> int:
    sys.path.insert(0, str(HERE))
    import lanes as _lanes  # noqa: PLC0415

    return _lanes.get_lane().cdp_port


def main(argv: list[str]) -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--list", action="store_true", help="list scenarios")
    ap.add_argument("--timeout", type=float, default=90.0, help="per-scenario time limit in seconds")
    ap.add_argument("--out", type=Path, help="output directory (default target/parity-tmp/scenario/<time>)")
    ap.add_argument("--lane", type=int, default=None, metavar="N", help="parallel lane index (default: $FLUXER_LANE or 0)")
    sub = ap.add_subparsers(dest="cmd")
    run = sub.add_parser("run")
    run.add_argument("names", nargs="*", help="scenario names or `all`")
    run.add_argument("--suite", choices=sorted(SUITES), help="run a named suite (smoke = voice, message, screen-share)")
    args = ap.parse_args(argv)
    if args.lane is not None:
        import os  # noqa: PLC0415
        sys.path.insert(0, str(HERE))
        import lanes as _lanes  # noqa: PLC0415

        os.environ["FLUXER_LANE"] = str(_lanes.resolve_lane(args.lane))
    apply_lane()
    if args.list or not args.cmd:
        for n, (_, title) in SCENARIOS.items():
            print(f"{n:24} {title}")
        return 0
    if args.suite:
        args.names = [*SUITES[args.suite], *args.names]
    if not args.names:
        print("run needs scenario names, `all`, or --suite")
        return 2
    names = [n for n in SCENARIOS if n not in LONG] if "all" in args.names else args.names
    unknown = [n for n in names if n not in SCENARIOS]
    if unknown:
        print(f"unknown scenario(s): {unknown}; see --list")
        return 2
    out = args.out or ROOT / "target" / "parity-tmp" / "scenario" / datetime.now().strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True, exist_ok=True)
    ctx = Ctx(out)
    t0 = time.monotonic()
    steps = []
    try:
        for i, n in enumerate(names):
            step = run_one(n, ctx, max(args.timeout, MIN_TIMEOUT.get(n, 0.0)))
            if i + 1 < len(names):
                heal_note = official_guard()
                if heal_note:
                    step["heal"] = heal_note
                    print(f"{'':24} heal  {heal_note}", flush=True)
            steps.append(step)
            print(f"{n:24} {step['status']:5} {step['sec']:6.1f}s  {step['detail']}", flush=True)
    finally:
        notes = restore()
        if p._REST is not None:
            p._REST.close()
    total = round(time.monotonic() - t0, 1)
    longest = max(steps, key=lambda s: s["sec"])["name"] if steps else ""
    summary = {"total_sec": total, "longest_step": longest, "head": head_sha(), "steps": steps, "restore": notes}
    (out / "summary.json").write_text(json.dumps(summary, ensure_ascii=False, indent=1), encoding="utf-8")
    counts = {k: sum(1 for s in steps if s["status"] == k) for k in ("PASS", "FAIL", "SKIP")}
    print(f"scenario: {counts['PASS']} PASS, {counts['FAIL']} FAIL, {counts['SKIP']} SKIP -> {out / 'summary.json'}")
    return 1 if counts["FAIL"] else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
