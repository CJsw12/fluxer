"""Capture Rust settings scenes and compare them to a clean commit's screenshots."""

import argparse
from collections import Counter
from datetime import datetime, timezone
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import sys
import time

from PIL import Image, ImageChops

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PARITY = ROOT / "target/parity-tmp"
sys.path.insert(0, str(HERE))
from compare import _crop_metrics, _safe_flx_name
import rust_probe as rp
from shots_cache import commit_key, source_dir, worktree_key
from spec_delta import BASE_LINK, _exec_rust_action, _flx_set, tooltip_visible
from visual_masks import FLX, TEXT, bounds, build, crop_panel

SIZE = (1280, 800)
MUTE = "app.user-area.user-area-inner.control-button.mute"
CHANNEL_HEADER = "channel.channel-header.header-wrapper"
SIDEBAR = "app.settings-modal-layout.settings-modal-desktop-sidebar.desktop-sidebar"


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def write(path, value):
    path.write_text(json.dumps(value, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True, timeout=10).strip()


def _mic_state(frame):
    """Return 'on' (Mute microphone shown), 'off' (Unmute shown) or None while the user area is unsettled."""
    a11y = json.dumps(frame.get("a11y", {}))
    if "Unmute microphone" in a11y:
        return "off"
    if "Mute microphone" in a11y:
        return "on"
    return None


def restore(attempts=3):
    """Return to dark #markdown with the microphone on, retrying while the UI settles after a restart."""
    last = "#markdown did not restore"
    for attempt in range(attempts):
        if attempt:
            time.sleep(1.5)
        rp.send("probe_key", keystroke="escape")
        rp.deep_link("fluxer://scene/voice-leave")
        rp.deep_link("fluxer://scene/theme/dark")
        rp.deep_link(BASE_LINK)
        frame = rp.inspect_until(rp.markdown_ready, 6)
        if not rp.markdown_ready(frame):
            last = "#markdown did not restore"
            continue
        # The user area can render after the channel header; wait for either mic label before judging.
        frame = rp.inspect_until(lambda f: _mic_state(f) is not None, 4)
        state = _mic_state(frame)
        if state == "off":
            rp.send("probe_click", flx=MUTE)
            frame = rp.inspect_until(lambda f: _mic_state(f) == "on", 4)
            state = _mic_state(frame)
        if state == "on":
            return
        last = f"could not confirm Rust microphone restore (state={state}, attempt {attempt + 1}/{attempts})"
    raise RuntimeError(last)


def capture(scene, folder):
    slug = scene["slug"]
    first = rp.send("probe_inspect")
    for act in scene["rust"]:
        _exec_rust_action(rp, act, time)
    time.sleep(scene.get("wait_ms", 600) / 1000)
    expected = scene.get("rust_expect_flx", scene.get("expect_flx", SIDEBAR))
    frame = rp.inspect_until(lambda f: not expected or expected in _flx_set(f["elements"]), 4)
    if expected and expected not in _flx_set(frame["elements"]):
        raise RuntimeError(f"Rust scene did not open: {expected}")
    if not expected and frame["elements"] == first["elements"]:
        raise RuntimeError("Rust interaction did not change the inspected scene")
    if not any("hover" in act for act in scene["rust"]):
        # The route may replace the hit-test tree after the initial deep-link acknowledgement.
        parked = rp.send("probe_hover", x=-1.0, y=-1.0)
        if not parked.get("ok") or parked.get("at") != [-1.0, -1.0]:
            raise RuntimeError(f"could not clear hover before capture: {parked}")
        frame = rp.inspect_until(lambda f: not tooltip_visible(f), 1.5)
        if not frame.get("ok") or tooltip_visible(frame):
            raise RuntimeError("hover tooltip remained after parking the pointer")
    if not any("key" in act or "click" in act for act in scene["rust"]):
        a11y = frame.get("a11y") or {}
        if not {"gpui_focus", "active_descendant_focus"} <= a11y.keys():
            raise RuntimeError("could not inspect scene focus before capture")
        if a11y["gpui_focus"] is not None or a11y["active_descendant_focus"] is not None:
            raise RuntimeError("unexpected focus before capture")
    png = folder / f"{slug}.png"
    response = rp.shot(png)
    if not response.get("ok"):
        raise RuntimeError(response.get("error", "screenshot failed"))
    with Image.open(png) as image:
        if image.size != SIZE:
            raise RuntimeError(f"unexpected screenshot size: {image.size}")
        if all(low == high for low, high in image.convert("RGB").getextrema()):
            raise RuntimeError("screenshot has no visible content")
    write(folder / f"{slug}.inspect.json", frame)


def scene_delta(scene, before, after, allowed):
    a, prev = before
    b, curr = after
    added_masks = [e["rect"] for rows in (prev, curr) for e in rows if e["flx"] in allowed]
    mask = build({**scene, "masks": [*scene.get("masks", []), *added_masks]}, prev, curr, a.size)
    for im in (a, b):
        im.paste((0, 0, 0), (0, 0, *im.size), mask)
    usable = a.width * a.height - mask.histogram()[255]
    changed = ImageChops.difference(a, b).split()
    added = ImageChops.add(ImageChops.add(changed[0], changed[1]), changed[2])
    ratio = sum(added.histogram()[73:]) / max(usable, 1)
    _, ssim = _crop_metrics(a, b)
    row = dict(slug=scene["slug"], mean_ssim=ssim, ssim_delta=1 - ssim, changed_ratio=ratio, regions=[])
    regions = row["regions"]
    if (1 - ssim >= 0.0015 or ratio >= 0.0015) and "__scene__" not in allowed:
        regions.append(dict(flx="__scene__", kind="scene", severity="FAIL", score=ratio,
                            ssim=ssim, box=(0, 0, *a.size)))

    def keyed(rows):
        seen = Counter()
        keys = {}
        for element in rows:
            flx = element["flx"]
            index = seen[flx]
            seen[flx] += 1
            box = bounds(element["rect"], a.size)
            if box[2] > box[0] and box[3] > box[1]:
                keys[flx, index] = (element["rect"], box)
        return keys

    def area(box):
        return max(0, box[2] - box[0]) * max(0, box[3] - box[1])

    old, new = keyed(prev), keyed(curr)
    for key in sorted(old.keys() | new.keys()):
        flx, _ = key
        if flx in allowed:
            continue
        _, box = new[key] if key in new else old[key]
        effective = area(box) - mask.crop(box).histogram()[255]
        severity = None
        score, element_ssim = 0.0, 1.0
        if key not in new and effective >= 2000:
            kind, severity, score, element_ssim = "missing", "FAIL", 0.75 * effective, 0.0
        elif key not in old and effective >= 4000:
            overlap = any(
                area((max(box[0], prev_box[0]), max(box[1], prev_box[1]),
                      min(box[2], prev_box[2]), min(box[3], prev_box[3]))) >= 0.5 * area(box)
                for _, prev_box in old.values()
            )
            kind, severity, score, element_ssim = "new", "FAIL" if overlap else "WARN", 0.35 * effective, 0.0
        elif key in old and key in new and effective >= 900:
            max_shift = max(abs(x - y) for x, y in zip(old[key][0], new[key][0]))
            _, element_ssim = _crop_metrics(a.crop(box), b.crop(box))
            score = (1 - element_ssim) * effective
            if max_shift >= 8 and effective >= 10000:
                kind, severity = "moved", "FAIL"
            elif score >= 0.30 and element_ssim < 0.97:
                kind, severity = "pixel", "FAIL"
            elif max_shift >= 2 and effective >= 10000:
                kind, severity = "moved", "WARN"
        if severity:
            regions.append(dict(flx=flx, index=key[1], kind=kind, severity=severity,
                                score=score, ssim=element_ssim, box=box))
    return row


def outcome(rows):
    scenes_failed = sum(any(i["severity"] == "FAIL" and i["kind"] == "scene" for i in s["regions"])
                        or s.get("status") == "capture_error" for s in rows)
    elements_failed = sum(i["severity"] == "FAIL" and i["kind"] != "scene" for s in rows for i in s["regions"])
    warned = sum(i["severity"] == "WARN" for s in rows for i in s["regions"])
    result = "FAIL" if scenes_failed or elements_failed >= 2 else "WARN" if warned or elements_failed else "PASS"
    return result, dict(scene_failures=scenes_failed, element_failures=elements_failed, warnings=warned)


def bundle(folder, slug):
    return load_rgb(folder / f"{slug}.png"), read(folder / f"{slug}.inspect.json")["elements"]


def load_rgb(path):
    if not path.is_file():
        raise ValueError(f"screenshot missing: {path} (capture the official scene first, see docs/PARITY_LAB.md)")
    with Image.open(path) as image:
        rgb = image.convert("RGB")
    if rgb.size != SIZE:
        raise ValueError(f"invalid screenshot viewport: {path}")
    return rgb


def compare_scene(scene, before, after, allowed, official=None):
    if official is None:
        return scene_delta(scene, before, after, allowed)
    old, new = before[0], after[0]
    if official.size != old.size or official.size != new.size:
        raise ValueError("official and Rust screenshots have different viewports")
    if all(low == high for low, high in official.getextrema()):
        raise ValueError("official screenshot has no visible content")
    before_mae, _ = _crop_metrics(official, old)
    after_mae, _ = _crop_metrics(official, new)
    regions = []
    if after_mae > before_mae:
        regions.append(dict(flx="__scene__", kind="scene", severity="FAIL"))
    return dict(slug=scene["slug"], official_mae=dict(before=before_mae, after=after_mae),
                regions=regions)


def resolve_official_shot(base_dir: Path, slug: str) -> Path:
    """Resolve official screenshot path supporting <dir>/<slug>, <dir>/more/<slug>, and redundant trailing more/."""
    cleaned = Path(str(base_dir).strip().replace("\\", "/")).expanduser()
    if not cleaned.is_absolute():
        if (Path.cwd() / cleaned).exists():
            cleaned = (Path.cwd() / cleaned).resolve()
        elif (ROOT / cleaned).exists():
            cleaned = (ROOT / cleaned).resolve()
        elif (PARITY / cleaned).exists():
            cleaned = (PARITY / cleaned).resolve()
        else:
            cleaned = (ROOT / cleaned).resolve(strict=False)
    candidates = [
        cleaned / slug / f"{slug}.png",
        cleaned / "more" / slug / f"{slug}.png",
    ]
    if cleaned.name.lower() == "more":
        candidates.append(cleaned.parent / slug / f"{slug}.png")
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return candidates[0]


def locate_baseline(cache, baseline, manifest, repo_key=None):
    """Find a compatible capture for a baseline commit: exact SHA first, then identical client sources."""
    keyed = source_dir(cache, repo_key or commit_key(baseline))
    for label, path in (("sha", cache / baseline), ("source", keyed)):
        manifest_path = path / "manifest.json"
        if manifest_path.is_file():
            old = read(manifest_path)
            if all(old.get(k) == v for k, v in manifest.items()):
                return path, label
    return None, None


def changed_scene_hint(rows, expected):
    """Tell the worker what to pass to --expect-changed when scenes changed without being declared."""
    changed = sorted(f"more/{r['slug']}" for r in rows
                     if r.get("status") in ("FAIL", "WARN") and f"more/{r['slug']}" not in expected)
    if not changed:
        return ""
    return (f"changed scenes: {', '.join(changed)}. If the change is intended, rerun with "
            f"--expect-changed {','.join(changed)} (needs official captures in --shots-official-dir; MAE must not rise). "
            "If the batch only touched screens outside shot_scenes.json, no scene may change: treat these as regressions.")


def selftest():
    from tempfile import TemporaryDirectory
    from unittest.mock import patch

    row = {"flx": "sidebar", "rect": [0, 0, 40, 40]}
    scene = {"slug": "synthetic"}
    a = Image.new("RGB", (40, 40), "black")
    b = Image.new("RGB", (40, 40), "white")
    assert outcome([scene_delta(scene, (a.copy(), [row]), (a.copy(), [row]), set())])[0] == "PASS"
    assert outcome([scene_delta(scene, (a.copy(), [row]), (b.copy(), [row]), set())])[0] == "FAIL"
    assert outcome([scene_delta(scene, (a.copy(), [row]), (b.copy(), [row]), {"__scene__"})])[0] == "WARN"
    official = Image.new("RGB", (40, 40), "white")
    official.putpixel((0, 0), (0, 0, 0))
    before, after = (a.copy(), [row]), (b.copy(), [row])
    assert outcome([compare_scene(scene, before, after, set(), official)])[0] == "PASS"
    assert outcome([compare_scene(scene, after, before, set(), official)])[0] == "FAIL"
    assert outcome([compare_scene(scene, before, after, set())])[0] == "FAIL"
    assert outcome([scene_delta({**scene, "masks": [row["rect"]]}, (a, [row]), (b, [row]), set())])[0] == "PASS"
    frame = {"ok": True, "elements": [{"flx": SIDEBAR}],
             "a11y": {"gpui_focus": None, "active_descendant_focus": None}}
    events = []

    def shot(path):
        events.append("shot")
        image = Image.new("RGB", SIZE)
        image.putpixel((0, 0), (255, 255, 255))
        image.save(path)
        return {"ok": True}

    def send(action, **fields):
        events.append((action, fields))
        return {"ok": True, "at": [fields["x"], fields["y"]]} if action == "probe_hover" else frame

    def inspect_until(ready, _timeout):
        assert ready(frame)
        events.append("ready")
        return frame

    with (
        TemporaryDirectory() as folder, patch.object(rp, "send", send),
        patch.object(rp, "inspect_until", inspect_until), patch.object(rp, "shot", shot),
    ):
        capture({**scene, "rust": [], "wait_ms": 0}, Path(folder))
    assert events[-4:] == [
        "ready", ("probe_hover", {"x": -1.0, "y": -1.0}), "ready", "shot",
    ]
    with TemporaryDirectory() as folder:
        root = Path(folder)
        nested = root / "nested" / "more" / "settings-chat" / "settings-chat.png"
        nested.parent.mkdir(parents=True)
        nested.write_bytes(b"png")
        assert resolve_official_shot(root / "nested", "settings-chat") == nested
        assert resolve_official_shot(root / "nested" / "more", "settings-chat") == nested
        flat = root / "flat" / "settings-chat" / "settings-chat.png"
        flat.parent.mkdir(parents=True)
        flat.write_bytes(b"png")
        assert resolve_official_shot(root / "flat" / "more", "settings-chat") == flat
    with TemporaryDirectory() as folder:
        cache = Path(folder)
        manifest = dict(version=2, theme="dark")
        assert locate_baseline(cache, "abc", manifest, "key1") == (None, None)
        keyed = source_dir(cache, "key1")
        keyed.mkdir()
        write(keyed / "manifest.json", manifest)
        assert locate_baseline(cache, "abc", manifest, "key1") == (keyed, "source")
        assert locate_baseline(cache, "abc", {**manifest, "version": 3}, "key1") == (None, None)
        (cache / "abc").mkdir()
        write(cache / "abc" / "manifest.json", manifest)
        assert locate_baseline(cache, "abc", manifest, "key1") == (cache / "abc", "sha")
    rows = [dict(slug="a", status="FAIL"), dict(slug="b", status="PASS"), dict(slug="c", status="WARN")]
    assert "--expect-changed more/a,more/c" in changed_scene_hint(rows, set())
    assert changed_scene_hint(rows, {"more/a", "more/c"}) == ""
    print("shot_regress selftest PASS")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--out", type=Path, default=PARITY / "shots")
    p.add_argument("--shots-baseline", default="HEAD")
    p.add_argument("--refresh-shots", action="store_true")
    p.add_argument("--expect-changed", metavar="MORE/SCENE,...")
    p.add_argument("--shots-official-dir", type=Path, default=PARITY / "shots_official")
    p.add_argument("--selftest", action="store_true")
    p.add_argument("--probe-baseline", action="store_true",
                   help="print whether a compatible baseline capture exists (exit 0 yes, 3 no) without touching the client")
    p.add_argument("--seed-sha", metavar="SHA",
                   help="capture the running client as the cache for SHA (caller guarantees it is a build of SHA)")
    p.add_argument("--save-source-key", metavar="KEY",
                   help="the running client was built from working-tree sources with this key (shots_cache.py); "
                        "save the capture so the commit made from them is a ready baseline")
    args = p.parse_args()
    if args.selftest:
        selftest()
        return 0
    by_slug = {s["slug"]: s for s in read(HERE / "spec_scenes_more.json")}
    scenes = [{**by_slug[s["slug"]], **s} for s in read(HERE / "shot_scenes.json")]
    expected = set(args.expect_changed.split(",")) if args.expect_changed is not None else set()
    valid = {f"more/{s['slug']}" for s in scenes}
    unknown = expected - valid
    if unknown:
        p.error(f"unknown --expect-changed scenes: {', '.join(sorted(unknown))}. Shots scenes: {', '.join(sorted(valid))}. "
                "A screen that is not a shots scene needs no --expect-changed: omit it and every scene must stay unchanged.")
    if expected and (args.refresh_shots or args.seed_sha):
        p.error("--expect-changed requires an existing baseline and cannot refresh it")
    manifest = dict(viewport=list(SIZE), theme="dark", version=2,
                    scenes_hash=sha256(json.dumps(scenes, sort_keys=True).encode()).hexdigest(),
                    masks_hash=sha256((FLX.pattern + TEXT.pattern).encode()).hexdigest())
    head = git("rev-parse", "HEAD")
    baseline = git("rev-parse", "--verify", "--end-of-options", (args.seed_sha or args.shots_baseline) + "^{commit}")
    dirty = bool(git("status", "--porcelain", "--untracked-files=all"))
    stamp = datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S-%f")
    cache = PARITY / "shots_cache"
    base = cache / baseline
    output = cache / f"wip-{stamp}"
    crop_dir = PARITY / "shots" / stamp / "worst"
    args.out.mkdir(parents=True, exist_ok=True)
    found, how = locate_baseline(cache, baseline, manifest)
    same_sources = found is None and commit_key(baseline) == worktree_key()
    if args.probe_baseline:
        print(f"BASELINE {'OK ' + how if found else 'MISSING'} sha={baseline[:12]} same_sources={int(same_sources)}")
        return 0 if found else 3
    has_baseline = found is not None and not args.seed_sha
    base = found or base
    if expected and not has_baseline:
        p.error(f"--expect-changed requires a compatible baseline capture for {baseline[:12]}; "
                "verify_all.py --build seeds it automatically (shots_seed.py --sha REF to do it by hand)")
    compare_live = has_baseline and not (args.refresh_shots and not dirty and baseline == head)
    output.mkdir(parents=True)
    allowed = HERE / "shots_allow.json"
    allow = read(allowed) if allowed.is_file() else []
    rows = []
    try:
        rp.send("probe_resize", w=SIZE[0], h=SIZE[1])
        restore()
        # The channel deep link can leave the composer focused after restart.
        if not rp.send("probe_click", flx=CHANNEL_HEADER).get("ok"):
            raise RuntimeError("could not clear channel focus before screenshots")
        for scene in scenes:
            slug = scene["slug"]
            try:
                capture(scene, output)
                if not compare_live:
                    rows.append(dict(slug=slug, status="SEEDED", regions=[]))
                    continue
                before, after = bundle(base, slug), bundle(output, slug)
                names = {r["flx"] for r in allow if r["sha"] == head and r["slug"] == slug and r["reason"].strip()}
                official_path = resolve_official_shot(args.shots_official_dir, slug)
                official = load_rgb(official_path) if f"more/{slug}" in expected else None
                row = compare_scene(scene, before, after, names, official)
                row["status"] = outcome([row])[0]
                if official is not None:
                    row["official_image"] = str(official_path)
                    rows.append(row)
                    continue
                regions = sorted(row["regions"], key=lambda i: -i["score"])
                for index, item in enumerate(regions, 1):
                    path = crop_dir / slug / f"{index:02d}_{_safe_flx_name(item['flx'])}.png"
                    crop_panel(before[0], after[0], item["box"], path)
                    item["crop"] = str(path)
                    print(f"{item['severity']} [{slug}] {item['flx']} score 0→{item['score']:.4f} "
                          f"ssim 1→{item['ssim']:.6f} crop={path}")
                rows.append(row)
            except (KeyError, OSError, RuntimeError, ValueError) as error:
                rows.append(dict(slug=slug, status="capture_error", regions=[], error=str(error)))
                print(f"FAIL [{slug}] {error}")
            finally:
                rp.send("probe_key", keystroke="escape")
    except (OSError, RuntimeError, ValueError) as error:
        rows.append(dict(slug="__setup__", status="capture_error", regions=[], error=str(error)))
    finally:
        try:
            restore()
        except (OSError, RuntimeError, ValueError) as error:
            rows.append(dict(slug="__restore__", status="capture_error", regions=[], error=str(error)))
    status, summary = outcome(rows)
    captured = not any(r["status"] == "capture_error" for r in rows)
    trusted = bool(args.save_source_key) and captured and worktree_key() == args.save_source_key
    notes = []
    if trusted:
        dest = source_dir(cache, args.save_source_key)
        shutil.rmtree(dest, ignore_errors=True)
        shutil.copytree(output, dest)
        write(dest / "manifest.json", {**manifest, "source_key": args.save_source_key, "base_sha": head,
                                       "captured_at": stamp})
        notes.append(f"saved source cache {dest.name}")
    elif args.save_source_key and captured:
        notes.append("working-tree sources changed during the run; source cache not saved")
    if args.seed_sha and captured:
        dest = cache / baseline
        shutil.rmtree(dest, ignore_errors=True)
        shutil.copytree(output, dest)
        write(dest / "manifest.json", {**manifest, "sha": baseline, "captured_at": stamp})
        notes.append(f"seeded {baseline[:12]}")
    still_clean = not git("status", "--porcelain", "--untracked-files=all") and git("rev-parse", "HEAD") == head
    if status == "PASS" and not dirty and still_clean and not expected and not args.seed_sha:
        head_cache = cache / head
        head_cache.mkdir(exist_ok=True)
        for path in output.iterdir():
            path.replace(head_cache / path.name)
        write(head_cache / "manifest.json", {**manifest, "sha": head, "captured_at": stamp})
        output.rmdir()
        output = head_cache
    identical = False
    if status == "PASS" and not compare_live:
        # Same client sources as the baseline commit: no visual change is possible, so a trusted capture is the result.
        identical = same_sources and trusted and not args.seed_sha
        if not identical:
            status = "SEEDED"
    hint = changed_scene_hint(rows, expected) if compare_live and not args.seed_sha else ""
    summary.update(status=status, seeded=sum(s["status"] == "SEEDED" for s in rows),
                   identical_sources=identical, hint=hint)
    summary["expected_changes"] = [
        dict(scene=f"more/{row['slug']}", status=row["status"],
             **({"mae": row["official_mae"]} if "official_mae" in row else {"error": row.get("error")}))
        for row in rows if f"more/{row['slug']}" in expected
    ]
    write(args.out / "shots.json", dict(baseline_sha=baseline, current_sha=head, dirty=dirty,
                                      scenes=rows, summary=summary, capture_dir=str(output)))
    detail = f"scenes={len(scenes)} regressions={summary['scene_failures'] + summary['element_failures']}"
    for entry in summary["expected_changes"]:
        mae = entry.get("mae")
        metrics = f"{mae['before']:.6f}→{mae['after']:.6f}" if mae else "unavailable"
        detail += f" {entry['scene']}={entry['status']}(official MAE {metrics})"
    if identical:
        detail += " (client sources identical to baseline; nothing to compare)"
    if notes:
        detail += f" ({'; '.join(notes)})"
    if hint:
        print(f"HINT {hint}")
    if status == "SEEDED" and args.seed_sha:
        detail += f" (baseline {baseline[:12]} seeded)" if captured else " (capture failed; baseline not seeded)"
    elif status == "SEEDED":
        if args.refresh_shots and not dirty:
            detail += f" (refreshed {output.name}); rerun to compare"
        else:
            detail += " (no comparison; use --shots-baseline REF or seed clean HEAD and rerun)"
    print(f"SHOTS {status} {detail}")
    return int(status == "FAIL")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    raise SystemExit(main())
