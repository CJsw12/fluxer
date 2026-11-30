#!/usr/bin/env node
// Light health probe of the official (CDP-attached) app between scenarios.
//
//   node tools/parity_lab/official_health.mjs [--attach 9334] [--fix]
//
// Prints one JSON line: {ok, debug, fetch_native, guard, fixed}.
//   debug         window.__FLUXER_DEBUG__ exists (lost when the page is half-reloaded or crashed)
//   fetch_native  window.fetch is the browser's own (the capture tools wrap it in a guard that answers POST with 405)
//   guard         a capture guard marker (__parityGuard/__specGuard) is still set
// --fix removes a leftover guard through the helper its installer left behind. A missing debug global needs a reload
// (env.py heal); this script never reloads.
import {Cdp, pageWsUrl} from './lib.mjs';

const argv = process.argv.slice(2);
const port = Number(argv[argv.indexOf('--attach') + 1] || 9334);
const fix = argv.includes('--fix');

const PROBE = `(() => ({
  debug: typeof window.__FLUXER_DEBUG__ !== 'undefined',
  fetch_native: /\\[native code\\]/.test(Function.prototype.toString.call(window.fetch)),
  guard: Boolean(window.__parityGuard || window.__specGuard),
}))()`;

const UNGUARD = `(() => { try { (window.__parityRestoreGuard || window.__parityUnguard || (() => {}))(); } catch {} window.__parityGuard = false; window.__specGuard = false; return true; })()`;

try {
	const cdp = new Cdp(await pageWsUrl(port));
	await cdp.open();
	let r = await cdp.eval(PROBE);
	let fixed = false;
	if (fix && (r.guard || !r.fetch_native)) {
		await cdp.eval(UNGUARD);
		fixed = true;
		r = await cdp.eval(PROBE);
	}
	console.log(JSON.stringify({ok: r.debug && r.fetch_native && !r.guard, ...r, fixed}));
	cdp.close?.();
	process.exit(0);
} catch (e) {
	console.log(JSON.stringify({ok: false, error: String(e?.message ?? e)}));
	process.exit(0);
}
