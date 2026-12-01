// Extracts a per-element machine-readable spec of the official app's current screen: geometry,
// resolved style, paint order, floating state, matched CSS-module rules (raw values, var() kept)
// and icon path signature for every [data-flx] element. Consumed by spec_delta.py.
// Single-screen mode is strictly read-only: no clicks, navigation or storage writes. --scenes mode
// opens read-only states (popouts, modals, pickers) with real CDP input, captures each into
// <out-dir>/<slug>.spec.json and closes it again (write guard + deny-label list). :hover forced via
// CSS.forcePseudoState is always reverted (also on error).
//   node spec_official.mjs --attach 9334 --out <spec.json> [--hover <flx>]... [--viewport 1280x800]
import {mkdirSync, readdirSync, readFileSync, statSync, writeFileSync} from 'node:fs';
import {createHash} from 'node:crypto';
import {dirname, join, relative, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {Cdp, clientInfo, helpers, navigate, pageWsUrl, sleep} from './lib.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(HERE, '../..');
const BASELINE_PATH = join(HERE, 'spec_baseline.json');
const RECAPTURE = 'See docs/PARITY_LAB.md §10.1 to restore the pinned build or recapture for a new build.';
const argv = process.argv.slice(2);
const opts = {attach: null, lane: null, out: null, viewport: null, hover: [], scenes: null, outDir: null, expectedWebBuild: null, timeoutSec: 0};
for (let i = 0; i < argv.length; i++) {
	const a = argv[i];
	if (a === '--attach') opts.attach = Number(argv[++i]);
	else if (a === '--lane') opts.lane = Number(argv[++i]);
	else if (a === '--out') opts.out = argv[++i];
	else if (a === '--viewport') opts.viewport = argv[++i];
	else if (a === '--hover') opts.hover.push(argv[++i]);
	else if (a === '--scenes') opts.scenes = argv[++i];
	else if (a === '--out-dir') opts.outDir = argv[++i];
	else if (a === '--expected-web-build') opts.expectedWebBuild = argv[++i];
	else if (a === '--only') opts.only = new Set(argv[++i].split(','));
	else if (a === '--scene-bundles') opts.bundles = true;
	else if (a === '--skip-captured') opts.skipCaptured = true;
	else if (a === '--timeout-sec') opts.timeoutSec = Number(argv[++i]) || 0;
}
if (!opts.attach) {
	const laneVal = opts.lane !== null ? opts.lane : (process.env.FLUXER_LANE ? Number(process.env.FLUXER_LANE) : null);
	if (laneVal !== null && Number.isInteger(laneVal) && laneVal >= 0) {
		opts.attach = 9334 + laneVal;
	}
}
if (!opts.attach || !(opts.out || (opts.scenes && opts.outDir))) {
	console.error('usage: node spec_official.mjs --attach <port> --out <spec.json> [--hover <flx>]... [--viewport 1280x800] [--expected-web-build <ver>]');
	console.error('   or: node spec_official.mjs --attach <port> --scenes <scenes.json> --out-dir <dir> [--viewport 1280x800] [--expected-web-build <ver>] [--only slug,...] [--scene-bundles] [--skip-captured] [--timeout-sec <sec>]');
	process.exit(2);
}

function ts() {
	const d = new Date();
	const p = (n, w = 2) => String(n).padStart(w, '0');
	return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`;
}

function fmtSec(ms) {
	return `${(ms / 1000).toFixed(2)}s`;
}

let cachedExpectedWebBuild = null;
function resolveExpectedWebBuild() {
	if (cachedExpectedWebBuild) return cachedExpectedWebBuild;
	if (opts.expectedWebBuild) {
		cachedExpectedWebBuild = opts.expectedWebBuild.trim();
		return cachedExpectedWebBuild;
	}
	const baseline = JSON.parse(readFileSync(BASELINE_PATH, 'utf8'));
	const build = extractWebBuild(baseline.official_client);
	if (!build) throw new Error(`Missing or invalid official_client in ${BASELINE_PATH}. ${RECAPTURE}`);
	cachedExpectedWebBuild = build;
	return build;
}

function extractWebBuild(info) {
	if (typeof info !== 'string') return null;
	const m = info.match(/Web\s+(\d{4}\.\d+(?:\.\d+)?)/i);
	return m ? `Web ${m[1]}` : null;
}

function checkVersionWarning(clientInfoStr, expectedRaw) {
	const actualWeb = extractWebBuild(clientInfoStr);
	const expectedWeb = extractWebBuild(expectedRaw) ?? (expectedRaw ? `Web ${expectedRaw.replace(/^Web\s+/i, '').trim()}` : null);
	if (actualWeb === expectedWeb || actualWeb?.startsWith(`${expectedWeb}.`)) return null;
	return {
		expected: expectedWeb,
		actual: actualWeb,
		client_info: clientInfoStr,
		message: `official web build mismatch: expected ${expectedWeb}, got ${actualWeb ?? 'unavailable'} (${clientInfoStr ?? 'no client_info'}).`,
	};
}

const PROPS = [
	'display', 'position', 'zIndex', 'flexDirection', 'alignItems', 'justifyContent', 'rowGap', 'columnGap',
	'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft',
	'borderTopWidth', 'borderRightWidth', 'borderBottomWidth', 'borderLeftWidth',
	'borderTopColor', 'borderRightColor', 'borderBottomColor', 'borderLeftColor',
	'borderTopLeftRadius', 'borderTopRightRadius', 'borderBottomRightRadius', 'borderBottomLeftRadius',
	'backgroundColor', 'color', 'fontSize', 'fontWeight', 'lineHeight', 'letterSpacing', 'textTransform', 'opacity',
	'boxShadow', 'outline', 'outlineWidth', 'outlineColor', 'overflowX', 'overflowY', 'transform',
];

// Page side: every [data-flx] in document order. `rendered` = has a layout box; idx counts rendered
// elements per flx only so it lines up with what the Rust probe registers.
function pageSpec(props) {
	const norm = (d) => d.replace(/\s+/g, ' ').trim();
	const all = [...document.querySelectorAll('[data-flx]')];
	const counts = new Map();
	const info = new Map();
	const rows = all.map((el, order) => {
		const flx = el.getAttribute('data-flx');
		const cs = getComputedStyle(el);
		const r = el.getBoundingClientRect();
		// scenes with `drop_hidden` (hover bars exist hidden on every message) skip visibility:hidden subtrees
		const rendered = el.getClientRects().length > 0 && cs.display !== 'none' && !(window.__dropHidden && cs.visibility === 'hidden');
		let idx = null;
		if (rendered) {
			idx = counts.get(flx) ?? 0;
			counts.set(flx, idx + 1);
		}
		const computed = {};
		for (const p of props) computed[p] = cs[p];
		const parent = el.parentElement ? el.parentElement.closest('[data-flx]') : null;
		let zEff = 0;
		for (let a = el; a; a = a.parentElement) {
			const z = parseInt(getComputedStyle(a).zIndex, 10);
			if (!Number.isNaN(z)) {
				zEff = z;
				break;
			}
		}
		info.set(el, {zEff});
		let icon = null;
		const svg = el.matches('svg') ? el : [...el.querySelectorAll('svg')].find((s) => s.closest('[data-flx]') === el);
		if (svg) {
			icon = {
				viewBox: svg.getAttribute('viewBox'),
				d: [...svg.querySelectorAll('path')].map((p) => norm(p.getAttribute('d') || '')).join('|'),
			};
		}
		const pr = parent ? parent.getBoundingClientRect() : null;
		const pz = parent ? (info.get(parent)?.zEff ?? 0) : 0;
		const pos = cs.position;
		let floating = false;
		let reason = null;
		if (pos === 'absolute' || pos === 'fixed') {
			floating = true;
			reason = pos;
		} else if (parent && pos !== 'static' && cs.zIndex !== 'auto' && zEff > pz) {
			floating = true;
			reason = 'stacking';
		}
		return {
			flx,
			idx,
			order,
			rendered,
			tag: el.tagName.toLowerCase(),
			rect: [r.x, r.y, r.width, r.height],
			rel: pr ? [r.x - pr.x, r.y - pr.y] : null,
			parent_flx: parent ? parent.getAttribute('data-flx') : null,
			in_viewport: rendered && r.right > 0 && r.bottom > 0 && r.left < innerWidth && r.top < innerHeight,
			computed,
			floating,
			floating_reason: reason,
			icon,
		};
	});
	return {rows, theme: document.documentElement.className, viewport: [innerWidth, innerHeight]};
}

// Computed props of the flx elements inside `this` (the hover root) and itself, keyed by order.
function pageProps(props) {
	const out = {};
	const all = [...document.querySelectorAll('[data-flx]')];
	all.forEach((el, order) => {
		if (el !== this && !this.contains(el)) return;
		const cs = getComputedStyle(el);
		const r = el.getBoundingClientRect();
		const o = {};
		for (const p of props) o[p] = cs[p];
		o.rect = [r.x, r.y, r.width, r.height].map((v) => Math.round(v * 100) / 100).join(',');
		out[order] = o;
	});
	return out;
}

function indexModules() {
	const map = new Map();
	const walk = (dir) => {
		let names = [];
		try {
			names = readdirSync(dir);
		} catch {
			return;
		}
		for (const n of names) {
			if (n === 'node_modules' || n.startsWith('.')) continue;
			const p = join(dir, n);
			let st;
			try {
				st = statSync(p);
			} catch {
				continue;
			}
			if (st.isDirectory()) walk(p);
			else if (n.endsWith('.module.css') && !map.has(n)) map.set(n, relative(REPO, p).split('\\').join('/'));
		}
	};
	walk(join(REPO, 'fluxer_app/src'));
	return map;
}

const MODULE_RE = /([A-Za-z0-9_-]+)\.module__([A-Za-z0-9_-]+?)___[A-Za-z0-9_-]+/g;
const STATE_RE = /:(hover|focus-visible|focus-within|focus|active|disabled|checked|visited)/;

function moduleRules(matched, modules) {
	const out = [];
	for (const m of matched.matchedCSSRules ?? []) {
		const rule = m.rule;
		if (rule.origin !== 'regular') continue;
		const sels = rule.selectorList?.selectors ?? [];
		for (const si of m.matchingSelectors ?? []) {
			const text = (sels[si]?.text ?? '').split('\\').join('');
			let last = null;
			for (const mm of text.matchAll(MODULE_RE)) last = mm;
			if (!last) continue;
			const state = (text.slice(last.index + last[0].length).match(STATE_RE) ?? [])[1] ?? null;
			const file = `${last[1]}.module.css`;
			const props = {};
			for (const p of rule.style?.cssProperties ?? []) {
				if (p.disabled || p.implicit || p.parsedOk === false || !p.name) continue;
				props[p.name] = p.value;
			}
			out.push({
				file: modules.get(file) ?? file,
				class: last[2],
				selector: text,
				state,
				media: rule.media?.length ? rule.media.map((x) => x.text).join(', ') : null,
				props,
			});
		}
	}
	const inline = {};
	for (const p of matched.inlineStyle?.cssProperties ?? []) if (p.name && p.value && !p.disabled) inline[p.name] = p.value;
	if (Object.keys(inline).length) out.push({file: '(inline)', class: null, selector: 'style=""', state: null, media: null, props: inline});
	return out;
}

const cdp = new Cdp(await pageWsUrl(opts.attach));
await cdp.open();
// Re-applied by navigate() when the renderer target is replaced and the socket reconnects.
cdp.onReconnect = async (c) => {
	await c.send('Page.enable').catch(() => {});
	await c.send('Page.addScriptToEvaluateOnNewDocument', {source: WRITE_GUARD}).catch(() => {});
	if (opts.viewport) {
		const [w, h] = opts.viewport.split('x').map(Number);
		await c.send('Emulation.setDeviceMetricsOverride', {width: w, height: h, deviceScaleFactor: 1, mobile: false});
	}
	await c.send('DOM.enable');
	await c.send('CSS.enable');
};
const forced = new Set();
let exitCode = 0;
const modules = indexModules();

// In-page CSS-module rule matcher: indexes document.styleSheets once per (sheetCount, viewport)
// and matches rendered [data-flx] elements locally instead of issuing 1000+ CDP round-trips.
function pageCssModuleRules() {
	const MODULE_RE = /([A-Za-z0-9_-]+)\.module__([A-Za-z0-9_-]+?)___[A-Za-z0-9_-]+/g;
	const STATE_RE = /:(hover|focus-visible|focus-within|focus|active|disabled|checked|visited)/;
	const splitSelectors = (s) => {
		const out = [];
		let cur = '', depth = 0, q = '';
		for (let i = 0; i < s.length; i++) {
			const ch = s[i];
			if (q) {
				cur += ch;
				if (ch === '\\' && i + 1 < s.length) cur += s[++i];
				else if (ch === q) q = '';
				continue;
			}
			if (ch === '"' || ch === "'") { q = ch; cur += ch; }
			else if (ch === '(' || ch === '[') { depth++; cur += ch; }
			else if (ch === ')' || ch === ']') { depth = Math.max(0, depth - 1); cur += ch; }
			else if (ch === ',' && depth === 0) { if (cur.trim()) out.push(cur.trim()); cur = ''; }
			else cur += ch;
		}
		if (cur.trim()) out.push(cur.trim());
		return out;
	};
	const stripGroups = (s) => {
		let out = '', depth = 0;
		for (let i = 0; i < s.length; i++) {
			const ch = s[i];
			if (ch === '(' || ch === '[') { depth++; continue; }
			if (ch === ')' || ch === ']') { depth = Math.max(0, depth - 1); continue; }
			if (depth === 0) out += ch;
		}
		return out;
	};
	const parseDecls = (cssText) => {
		const open = cssText.indexOf('{');
		const close = cssText.lastIndexOf('}');
		if (open < 0 || close <= open) return {};
		const body = cssText.slice(open + 1, close);
		const props = {};
		let cur = '', depth = 0, q = '';
		const commit = (raw) => {
			const colon = raw.indexOf(':');
			if (colon <= 0) return;
			const name = raw.slice(0, colon).trim();
			const val = raw.slice(colon + 1).trim();
			if (name && val) props[name] = val;
		};
		for (let i = 0; i < body.length; i++) {
			const ch = body[i];
			if (q) {
				cur += ch;
				if (ch === '\\' && i + 1 < body.length) cur += body[++i];
				else if (ch === q) q = '';
				continue;
			}
			if (ch === '"' || ch === "'") { q = ch; cur += ch; }
			else if (ch === '(') { depth++; cur += ch; }
			else if (ch === ')') { depth = Math.max(0, depth - 1); cur += ch; }
			else if (ch === ';' && depth === 0) { commit(cur); cur = ''; }
			else cur += ch;
		}
		if (cur.trim()) commit(cur);
		return props;
	};

	const cacheKey = `${document.styleSheets.length}|${innerWidth}x${innerHeight}|${document.documentElement.className}`;
	let idx = window.__specCssIdx;
	if (!idx || idx.key !== cacheKey) {
		const byClass = new Map();
		const fallback = [];
		let order = 0;
		const visitRules = (rules, mediaList) => {
			for (const rule of rules) {
				if (rule.type === CSSRule.MEDIA_RULE) {
					if (window.matchMedia(rule.conditionText || rule.media.mediaText).matches) {
						visitRules(rule.cssRules, [...mediaList, rule.media.mediaText]);
					}
					continue;
				}
				if (rule.type === CSSRule.SUPPORTS_RULE) {
					if (CSS.supports(rule.conditionText)) visitRules(rule.cssRules, mediaList);
					continue;
				}
				if (rule.type === CSSRule.LAYER_BLOCK_RULE || (rule.cssRules && !rule.selectorText)) {
					visitRules(rule.cssRules, mediaList);
					continue;
				}
				if (rule.type !== CSSRule.STYLE_RULE || !rule.selectorText) continue;
				const sels = splitSelectors(rule.selectorText);
				let props = null;
				for (const rawSel of sels) {
					const text = rawSel.split('\\').join('');
					let last = null;
					for (const mm of text.matchAll(MODULE_RE)) last = mm;
					if (!last) continue;
					if (!props) props = parseDecls(rule.cssText);
					const state = (text.slice(last.index + last[0].length).match(STATE_RE) ?? [])[1] ?? null;
					const entry = {
						order: order++,
						rawSel,
						file: `${last[1]}.module.css`,
						class: last[2],
						selector: text,
						state,
						media: mediaList.length ? mediaList.join(', ') : null,
						props,
					};
					const tail = stripGroups(rawSel).split(/[\s>+~]+/).pop() || '';
					const tailUnesc = tail.split('\\').join('');
					const clsMatches = [...tailUnesc.matchAll(/\.([A-Za-z0-9_-]+(?:\.module__[A-Za-z0-9_-]+___[A-Za-z0-9_-]+)?)/g)];
					if (clsMatches.length) {
						const key = clsMatches[clsMatches.length - 1][1];
						let arr = byClass.get(key);
						if (!arr) { arr = []; byClass.set(key, arr); }
						arr.push(entry);
					} else {
						fallback.push(entry);
					}
				}
			}
		};
		for (const sheet of document.styleSheets) {
			try { visitRules(sheet.cssRules, []); } catch {}
		}
		idx = {key: cacheKey, byClass, fallback};
		window.__specCssIdx = idx;
	}

	const all = [...document.querySelectorAll('[data-flx]')];
	const out = new Array(all.length);
	for (let i = 0; i < all.length; i++) {
		const el = all[i];
		const cs = getComputedStyle(el);
		const rendered = el.getClientRects().length > 0 && cs.display !== 'none' && !(window.__dropHidden && cs.visibility === 'hidden');
		if (!rendered) { out[i] = null; continue; }
		const cands = [];
		for (const c of el.classList) {
			const arr = idx.byClass.get(c);
			if (arr) for (const e of arr) cands.push(e);
		}
		for (const e of idx.fallback) cands.push(e);
		cands.sort((a, b) => a.order - b.order);
		const rules = [];
		for (const e of cands) {
			try {
				if (el.matches(e.rawSel)) {
					rules.push({file: e.file, class: e.class, selector: e.selector, state: e.state, media: e.media, props: e.props});
				}
			} catch {}
		}
		if (el.style && el.style.length) {
			const inline = {};
			for (let j = 0; j < el.style.length; j++) {
				const name = el.style[j];
				const val = el.style.getPropertyValue(name);
				if (name && val) inline[name] = val;
			}
			if (Object.keys(inline).length) {
				rules.push({file: '(inline)', class: null, selector: 'style=""', state: null, media: null, props: inline});
			}
		}
		out[i] = rules;
	}
	return out;
}

async function capture(hoverList, includeRules = true) {
	const page = await cdp.eval(`(${pageSpec.toString()})(${JSON.stringify(PROPS)})`);
	const rows = page.rows;

	// Paint order: snapshot layout nodes carrying data-flx, joined by (flx, occurrence).
	const snap = await cdp.send('DOMSnapshot.captureSnapshot', {computedStyles: [], includePaintOrder: true, includeDOMRects: false});
	const doc = snap.documents[0];
	const str = (i) => (i >= 0 ? snap.strings[i] : null);
	const flxOf = new Map();
	doc.nodes.attributes.forEach((attrs, ni) => {
		for (let k = 0; k + 1 < attrs.length; k += 2) if (str(attrs[k]) === 'data-flx') flxOf.set(ni, str(attrs[k + 1]));
	});
	const paint = new Map();
	const seen = new Map();
	doc.layout.nodeIndex.forEach((ni, li) => {
		const f = flxOf.get(ni);
		if (f === undefined) return;
		const n = seen.get(f) ?? 0;
		seen.set(f, n + 1);
		paint.set(`${f}|${n}`, doc.layout.paintOrders?.[li] ?? null);
	});

	let rulesByRow = [];
	if (includeRules) {
		rulesByRow = await cdp.eval(`(${pageCssModuleRules.toString()})()`);
		if (!Array.isArray(rulesByRow) || rulesByRow.length !== rows.length) {
			throw new Error(`DOM/page flx count mismatch ${rulesByRow?.length} vs ${rows.length}`);
		}
	}

	const elements = [];
	const orderOf = [];
	rows.forEach((r, i) => {
		if (!r.rendered) return;
		const rawRules = rulesByRow[i] ?? [];
		const cssRules = rawRules.map((rule) => (
			rule.file === '(inline)' ? rule : {...rule, file: modules.get(rule.file) ?? rule.file}
		));
		orderOf.push(i);
		elements.push({
			flx: r.flx,
			idx: r.idx,
			tag: r.tag,
			parent_flx: r.parent_flx,
			rect: r.rect.map((v) => Math.round(v * 100) / 100),
			rel: r.rel ? r.rel.map((v) => Math.round(v * 100) / 100) : null,
			in_viewport: r.in_viewport,
			paint_order: paint.get(`${r.flx}|${r.idx}`) ?? null,
			floating: r.floating,
			floating_reason: r.floating_reason,
			computed: r.computed,
			css_rules: cssRules,
			icon: r.icon,
		});
	});

	// Hover: force :hover on the first element with that flx and 3 ancestors, diff computed props.
	const hovers = {};
	const nodeFor = async (expr) => {
		const ev = await cdp.send('Runtime.evaluate', {expression: expr, returnByValue: false});
		if (!ev.result.objectId) return null;
		const rn = await cdp.send('DOM.requestNode', {objectId: ev.result.objectId});
		return {nodeId: rn.nodeId, objectId: ev.result.objectId};
	};
	const callProps = async (objectId) => {
		const r = await cdp.send('Runtime.callFunctionOn', {
			objectId,
			functionDeclaration: `function(){ return (${pageProps.toString()}).call(this, ${JSON.stringify(PROPS)}); }`,
			returnByValue: true,
		});
		return r.result.value ?? {};
	};
	for (const flx of hoverList) {
		const q1 = JSON.stringify(flx);
		const chain = [];
		for (let up = 0; up <= 3; up++) {
			const n = await nodeFor(
				`(() => { let e = [...document.querySelectorAll('[data-flx]')].find((x) => x.getAttribute('data-flx') === ${q1}); for (let i = 0; e && i < ${up}; i++) e = e.parentElement; return e && e !== document.documentElement && e !== document.body ? e : null; })()`,
			);
			if (n) chain.push(n);
		}
		if (!chain.length) {
			hovers[flx] = {error: 'not found'};
			continue;
		}
		const top = chain[chain.length - 1];
		const before = await callProps(top.objectId);
		try {
			for (const n of chain) {
				forced.add(n.nodeId);
				await cdp.send('CSS.forcePseudoState', {nodeId: n.nodeId, forcedPseudoClasses: ['hover']});
			}
			await new Promise((r) => setTimeout(r, 400)); // let transitions settle
			const after = await callProps(top.objectId);
			const deltas = [];
			for (const [order, a] of Object.entries(after)) {
				const b = before[order];
				if (!b) continue;
				const changed = {};
				for (const [k, v] of Object.entries(a)) if (b[k] !== v) changed[k] = {from: b[k], to: v};
				if (Object.keys(changed).length) {
					const row = rows[Number(order)];
					deltas.push({flx: row.flx, idx: row.idx, changed});
				}
			}
			hovers[flx] = {forced_levels: chain.length, deltas};
		} finally {
			for (const n of chain) {
				await cdp.send('CSS.forcePseudoState', {nodeId: n.nodeId, forcedPseudoClasses: []}).catch(() => {});
				forced.delete(n.nodeId);
			}
		}
	}
	for (const e of elements) {
		const hd = {};
		for (const [flx, h] of Object.entries(hovers)) {
			const hit = (h.deltas ?? []).find((d) => d.flx === e.flx && d.idx === e.idx);
			if (hit) hd[flx] = hit.changed;
		}
		if (Object.keys(hd).length) e.hover_delta = hd;
	}

	const client = await clientInfo(cdp);
	const expectedWebBuild = resolveExpectedWebBuild();
	const versionWarning = checkVersionWarning(client, expectedWebBuild);
	if (versionWarning) console.error(`WARN: ${versionWarning.message}`);

	const spec = {
		version: 1,
		client_info: client,
		expected_web_build: expectedWebBuild,
		...(versionWarning ? {version_warning: versionWarning} : {}),
		theme_class: page.theme,
		viewport: page.viewport,
		hover_requests: hoverList,
		hover_errors: Object.fromEntries(Object.entries(hovers).filter(([, h]) => h.error).map(([k, h]) => [k, h.error])),
		elements,
	};
	return spec;
}

// ---- scene mode helpers
const DENY = /\b(delete|leave|remove|ban|kick|mute|pin|unpin|report|block|send|favorite|favourite|logout|log-out|sign-out)\b/i;
const WRITE_GUARD = `(() => {
  if (window.__specGuard) return; window.__specGuard = true; window.__specBlocked = [];
  const isApi = (u) => String(u).includes('/api/') || String(u).includes('%2Fapi');
  const deny = (m, u) => { window.__specBlocked.push(m + ' ' + String(u).slice(-80)); return new TypeError('parity write guard'); };
  const f = window.fetch, open = XMLHttpRequest.prototype.open, send = XMLHttpRequest.prototype.send, beacon = navigator.sendBeacon;
  window.__parityUnguard = () => { window.fetch = f; XMLHttpRequest.prototype.open = open; XMLHttpRequest.prototype.send = send; if (beacon) navigator.sendBeacon = beacon; window.__specGuard = false; };
  window.fetch = function (input, init) {
    const url = typeof input === 'string' ? input : input && input.url;
    const method = ((init && init.method) || (input && input.method) || 'GET').toUpperCase();
    if (isApi(url) && !['GET', 'HEAD', 'OPTIONS'].includes(method)) return Promise.reject(deny(method, url));
    return f.apply(this, arguments);
  };
  XMLHttpRequest.prototype.open = function (m, u) { this.__pm = String(m).toUpperCase(); this.__pu = u; return open.apply(this, arguments); };
  XMLHttpRequest.prototype.send = function () {
    if (isApi(this.__pu) && !['GET', 'HEAD', 'OPTIONS'].includes(this.__pm)) { deny(this.__pm, this.__pu); throw new TypeError('parity write guard'); }
    return send.apply(this, arguments);
  };
  if (navigator.sendBeacon) navigator.sendBeacon = (u) => { if (isApi(u)) { deny('BEACON', u); return false; } return true; };
})()`;

async function runScenes() {
	const allScenes = JSON.parse(readFileSync(opts.scenes, 'utf8'));
	const scenes = allScenes.filter((sc) => !opts.only || opts.only.has(sc.slug));
	if (!scenes.length || (opts.only && scenes.length !== opts.only.size)) throw new Error('unknown or empty scene selection');
	const actualBuild = extractWebBuild(await clientInfo(cdp));
	if (opts.bundles && !opts.viewport) throw new Error('scene bundles require --viewport');
	if (opts.bundles) {
		const warning = checkVersionWarning(actualBuild, resolveExpectedWebBuild());
		if (warning) throw new Error(`${warning.message} Baseline: ${BASELINE_PATH}. ${RECAPTURE}`);
	}
	if (opts.skipCaptured && !opts.bundles) throw new Error('--skip-captured requires --scene-bundles');
	const {realClickExpr, realClick, pressKey, waitFor, clickText} = helpers(cdp);
	await cdp.send('Page.enable').catch(() => {});
	const guardDoc = await cdp.send('Page.addScriptToEvaluateOnNewDocument', {source: WRITE_GUARD}).catch(() => null);
	await cdp.eval(WRITE_GUARD);
	const shown = (flx) => `[...document.querySelectorAll('[data-flx]')].some((e) => e.getAttribute('data-flx') === ${JSON.stringify(flx)} && e.getClientRects().length > 0)`;
	const route = () => cdp.eval('location.pathname + location.search');
	const baseRoute = await route();
	const baseOrigin = await cdp.eval('location.origin');
	const MUTE_SEL = '[data-flx="app.user-area.user-area-inner.control-button.mute"]';
	const DEAFEN_SEL = '[data-flx="app.user-area.user-area-inner.control-button.deafen"]';
	const VOICE_CONN_SEL = '[data-flx="app.user-area.user-area-inner.voice-connection-wrapper"]';
	const getAria = (sel) => cdp.eval(`document.querySelector(${JSON.stringify(sel)})?.getAttribute('aria-label') ?? null`).catch(() => null);
	const initialMicLabel = await getAria(MUTE_SEL);
	const initialDeafenLabel = await getAria(DEAFEN_SEL);
	const initialThemeDark = await cdp.eval(`document.documentElement.classList.contains('theme-dark')`);
	const initiallyInVoice = await cdp.eval(`!!document.querySelector(${JSON.stringify(VOICE_CONN_SEL)})`);
	const blockedWrites = [];
	const navigateTo = async (targetRoute, dismissPrompt = true) => {
		const prevBlocked = await cdp.eval('window.__specBlocked || []').catch(() => []);
		blockedWrites.push(...prevBlocked);
		const dest = targetRoute === '__BASE__' ? baseRoute : targetRoute;
		const url = /^https?:|^fluxer-app:/i.test(dest) ? dest : `${baseOrigin}${dest.startsWith('/') ? '' : '/'}${dest}`;
		await navigate(cdp, opts.attach, url, {selector: '[data-flx]'});
		await waitFor(`document.readyState === 'complete' && document.querySelectorAll('[data-flx]').length > 10`, 20000);
		await sleep(1500);
		await cdp.eval(WRITE_GUARD).catch(() => {});
		if (dismissPrompt) await clickText('^Not now$').catch(() => false);
	};
	const ensureMicMuted = async () => {
		await waitFor(`!!document.querySelector('[data-flx="voice.voice-control-bar.voice-control-bar-inner.container"]')`, 8000);
		const lbl = await getAria(MUTE_SEL);
		if (lbl && /^Mute/i.test(lbl)) {
			await realClick(MUTE_SEL);
			await sleep(350);
		}
	};
	const restoreAudioAndVoice = async () => {
		if (!initiallyInVoice) {
			const inVoice = await cdp.eval(`!!document.querySelector(${JSON.stringify(VOICE_CONN_SEL)})`).catch(() => false);
			if (inVoice) {
				await realClick('[data-flx="voice.voice-control-bar.voice-control-bar-inner.button.disconnect"]').catch(() => false);
				if (await cdp.eval(`!!document.querySelector(${JSON.stringify(VOICE_CONN_SEL)})`).catch(() => false)) {
					await realClick('[data-flx="voice.voice-connection-status.voice-connection-status-inner.control-button"]').catch(() => false);
					await clickText('^Disconnect$').catch(() => false);
				}
				await waitFor(`!document.querySelector(${JSON.stringify(VOICE_CONN_SEL)})`, 5000);
			}
		}
		const curDeaf = await getAria(DEAFEN_SEL);
		if (initialDeafenLabel && curDeaf && /^Deafen/i.test(initialDeafenLabel) !== /^Deafen/i.test(curDeaf)) {
			await realClick(DEAFEN_SEL).catch(() => false);
			await sleep(350);
		}
		const curMic = await getAria(MUTE_SEL);
		if (initialMicLabel && curMic && /^Mute/i.test(initialMicLabel) !== /^Mute/i.test(curMic)) {
			await realClick(MUTE_SEL).catch(() => false);
			await sleep(350);
		}
	};
	const restoreThemeIfNeeded = async () => {
		if (!initialThemeDark) return;
		const isDark = await cdp.eval(`document.documentElement.classList.contains('theme-dark')`).catch(() => true);
		if (isDark) return;
		await realClick('[data-flx="app.user-area.user-area-inner.control-button.settings-click"]').catch(() => false);
		await sleep(400);
		await realClickExpr(`[...document.querySelectorAll('[data-flx="app.settings-modal-layout.settings-modal-sidebar-item.button"],[data-flx="app.settings-modal-layout.settings-modal-sidebar-item.button--2"]')].find((e) => e.innerText.trim().split('\\n')[0] === 'Themes')`).catch(() => false);
		await sleep(400);
		await realClick('[data-flx="user.appearance-tab.theme.theme-button.radio.click.button"][aria-label="Dark theme"]').catch(() => false);
		await sleep(400);
		for (let k = 0; k < 3 && (await cdp.eval(shown('user.user-settings-modal.modal-root')).catch(() => false)); k++) {
			await pressKey('Escape', 27);
			await sleep(300);
		}
	};
	const OVERLAY_EXPR = `(() => {
		const sels = [
			'[data-flx="user.user-settings-modal.modal-root"]',
			'[data-flx*="modal-root"]',
			'[data-flx="ui.popover.popouts.popouts"] > *',
			'[role="dialog"]',
			'[role="menu"]'
		];
		for (const s of sels) {
			for (const el of document.querySelectorAll(s)) {
				const r = el.getBoundingClientRect();
				if (r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== 'hidden') return true;
			}
		}
		return false;
	})()`;
	const waitClosed = async (expr, maxMs = 400) => {
		const end = Date.now() + maxMs;
		while (Date.now() < end) {
			const open = await cdp.eval(expr).catch(() => false);
			if (!open) return true;
			await sleep(50);
		}
		return !(await cdp.eval(expr).catch(() => false));
	};
	const closeOverlays = async (maxEsc = 6) => {
		await cdp.send('Input.dispatchMouseEvent', {type: 'mouseMoved', x: 640, y: 4}).catch(() => {});
		for (let k = 0; k < maxEsc; k++) {
			const hasOverlay = await cdp.eval(OVERLAY_EXPR).catch(() => false);
			if (!hasOverlay) return true;
			await pressKey('Escape', 27).catch(() => {});
			if (await waitClosed(OVERLAY_EXPR, 350)) return true;
		}
		return !(await cdp.eval(OVERLAY_EXPR).catch(() => false));
	};
	mkdirSync(resolve(opts.outDir), {recursive: true});
	const report = [];
	const flush = () => writeFileSync(join(resolve(opts.outDir), 'scenes.report.json'), JSON.stringify({base_route: baseRoute, blocked_writes: blockedWrites, scenes: report}, null, 1), 'utf8');

	let abortReason = null;
	let cleanupPromise = null;
	const cleanupOfficialApp = (reason) => {
		if (cleanupPromise) return cleanupPromise;
		cleanupPromise = (async () => {
			try {
				if (cdp.closed || cdp.ws.readyState !== 1) await cdp.reconnect(opts.attach, 5).catch(() => {});
				for (const id of forced) {
					await cdp.send('CSS.forcePseudoState', {nodeId: id, forcedPseudoClasses: []}).catch(() => {});
					forced.delete(id);
				}
				await closeOverlays(6);
				await restoreAudioAndVoice().catch(() => {});
				await restoreThemeIfNeeded().catch(() => {});
				await closeOverlays(4);
				const curRoute = await route().catch(() => baseRoute);
				if (curRoute !== baseRoute) {
					await navigateTo(baseRoute, true).catch(() => {});
					await closeOverlays(3);
				}
				const tailBlocked = await cdp.eval('window.__specBlocked || []').catch(() => []);
				blockedWrites.push(...tailBlocked);
				await cdp.eval('window.__parityUnguard && window.__parityUnguard()').catch(() => {});
				if (guardDoc?.identifier) {
					await cdp.send('Page.removeScriptToEvaluateOnNewDocument', {identifier: guardDoc.identifier}).catch(() => {});
				}
				if (opts.viewport) await cdp.send('Emulation.clearDeviceMetricsOverride').catch(() => {});
				const modalClosed = !(await cdp.eval(OVERLAY_EXPR).catch(() => false));
				const isDark = !initialThemeDark || (await cdp.eval(`document.documentElement.classList.contains('theme-dark')`).catch(() => false));
				const routeOk = (await route().catch(() => '')) === baseRoute;
				console.log(`[${ts()}] cleanup(${reason}): modal_closed=${modalClosed} dark=${isDark} route_ok=${routeOk}`);
			} catch (err) {
				console.error(`[${ts()}] cleanup(${reason}) error: ${err?.message ?? err}`);
			}
		})();
		return cleanupPromise;
	};

	const onAbort = (reason, code) => {
		if (abortReason) return;
		abortReason = reason;
		console.error(`[${ts()}] abort(${reason}): restoring official app...`);
		Promise.race([cleanupOfficialApp(reason), sleep(10000)])
			.finally(() => {
				try { flush(); } catch {}
				process.exit(code);
			});
	};
	const onSigInt = () => onAbort('SIGINT', 130);
	const onSigTerm = () => onAbort('SIGTERM', 143);
	const onSigBreak = () => onAbort('SIGBREAK', 130);
	process.on('SIGINT', onSigInt);
	process.on('SIGTERM', onSigTerm);
	process.on('SIGBREAK', onSigBreak);
	let timeoutHandle = null;
	if (opts.timeoutSec > 0) {
		timeoutHandle = setTimeout(() => onAbort(`timeout(${opts.timeoutSec}s)`, 124), opts.timeoutSec * 1000);
		timeoutHandle.unref?.();
	}

	const totalScenes = scenes.length;
	try {
		for (let idx = 0; idx < scenes.length; idx++) {
			if (abortReason) break;
			const sc = scenes[idx];
			const tag = `${idx + 1}/${totalScenes}`;
			const sceneStart = Date.now();
			const timings = {nav_ms: 0, wait_ms: 0, shot_ms: 0, spec_ms: 0, restore_ms: 0, total_ms: 0};
			const rec = {slug: sc.slug, status: 'ok', error: null, elements: 0, timings};
			const outDir = opts.bundles ? join(resolve(opts.outDir), sc.slug) : resolve(opts.outDir);
			const specPath = join(outDir, `${sc.slug}.spec.json`);
			const pngPath = join(outDir, `${sc.slug}.png`);
			const metaPath = join(outDir, `${sc.slug}.meta.json`);
			const sceneHash = createHash('sha256').update(JSON.stringify(sc)).digest('hex');
			const theme = sc.expect_theme ?? (initialThemeDark ? 'theme-dark' : 'theme-light');
			if (opts.skipCaptured) {
				try {
					const meta = JSON.parse(readFileSync(metaPath, 'utf8'));
					if (meta.build === actualBuild && meta.scene_hash === sceneHash && meta.viewport.join('x') === opts.viewport &&
						meta.theme === theme && statSync(specPath).size > 0 && statSync(pngPath).size > 0) {
						report.push({...rec, status: 'skipped', elements: meta.elements});
						flush();
						console.log(`[${ts()}] skip   ${tag} ${sc.slug} (matching capture)`);
						continue;
					}
				} catch {}
			}
			console.log(`[${ts()}] start  ${tag} ${sc.slug}`);
			let stage = 'actions';
			try {
				const tNav = Date.now();
				for (const act of sc.official ?? []) {
					if (abortReason) throw new Error(`aborted (${abortReason})`);
					if (act.if_not_flx && (await cdp.eval(shown(act.if_not_flx)))) continue;
					if (act.click || act.context) {
						const sel = act.click ?? act.context;
						const nth = Number(act.index ?? 0);
						const label = await cdp.eval(`(() => { const e = document.querySelectorAll(${JSON.stringify(sel)})[${nth}]; return e ? [e.getAttribute('aria-label'), e.innerText, e.getAttribute('data-flx')].filter(Boolean).join(' ') : null; })()`);
						if (label === null) {
							if (act.optional) continue;
							throw new Error(`target not found: ${sel}`);
						}
						if (DENY.test(label)) throw new Error(`write-guard deny label: ${label.slice(0, 60)}`);
						const ok = await realClickExpr(`document.querySelectorAll(${JSON.stringify(sel)})[${nth}]`, act.context ? 'right' : 'left');
						if (!ok) throw new Error(`click failed: ${sel}`);
					} else if (act.hover) {
						// real CDP mouseMoved to the element centre (kept through capture); `index` picks the nth match
						const pt = await cdp.eval(`(() => { const e = document.querySelectorAll(${JSON.stringify(act.hover)})[${Number(act.index ?? 0)}];
						  if (!e) return null; e.scrollIntoView({block: 'nearest'}); const r = e.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
						if (!pt) throw new Error(`hover target not found: ${act.hover}`);
						await cdp.send('Input.dispatchMouseEvent', {type: 'mouseMoved', x: pt[0] - 1, y: pt[1] - 1});
						await cdp.send('Input.dispatchMouseEvent', {type: 'mouseMoved', x: pt[0], y: pt[1]});
					} else if (act.click_text) {
						// click the element matching `within` (or body leaf) whose text matches `click_text` (same deny list)
						if (DENY.test(act.click_text)) throw new Error(`write-guard deny label: ${act.click_text}`);
						const ok = act.within
							? await realClickExpr(`[...document.querySelectorAll(${JSON.stringify(act.within)})].find((e) => e.innerText.trim().split('\\n')[0] === ${JSON.stringify(act.click_text)})`, 'left')
							: await clickText(act.click_text);
						if (!ok && !act.optional) throw new Error(`click_text failed: ${act.click_text}`);
					} else if (act.navigate) {
						if (sc.auto && (await route()) === act.navigate) continue;
						await navigateTo(act.navigate, !sc.auto);
						continue;
					} else if (act.voice_mute) {
						await ensureMicMuted();
					} else if (act.key) {
						await pressKey(act.key, {Escape: 27, Enter: 13}[act.key] ?? 0);
					} else if (act.wait_ms) {
						await sleep(act.wait_ms);
						continue;
					} else throw new Error(`unknown action ${JSON.stringify(act)}`);
					await sleep(150);
				}
				timings.nav_ms = Date.now() - tNav;
				const tWait = Date.now();
				if (sc.expect_flx && !(await waitFor(shown(sc.expect_flx), 4000))) throw new Error(`expect_flx not shown: ${sc.expect_flx}`);
				if (sc.expect_theme && !(await waitFor(`document.documentElement.classList.contains(${JSON.stringify(sc.expect_theme)})`, 4000))) {
					throw new Error(`expect_theme not active: ${sc.expect_theme}`);
				}
				await sleep(300); // let open animations settle
				await cdp.eval(`window.__dropHidden = ${sc.drop_hidden ? 'true' : 'false'}`);
				timings.wait_ms = Date.now() - tWait;
				stage = 'screenshot';
				const tShot = Date.now();
				const screenshot = opts.bundles
					? await cdp.send('Page.captureScreenshot', {format: 'png', fromSurface: false})
					: null;
				timings.shot_ms = Date.now() - tShot;
				stage = 'spec';
				const tSpec = Date.now();
				const spec = await capture([], !sc.auto);
				timings.spec_ms = Date.now() - tSpec;
				spec.scene = sc.slug;
				rec.elements = spec.elements.length;
				if (opts.bundles) {
					const build = extractWebBuild(spec.client_info);
					if (build !== actualBuild) {
						throw new Error(`official web build changed during capture: expected ${actualBuild}, got ${build ?? 'unavailable'}. ${RECAPTURE}`);
					}
					if (spec.viewport.join('x') !== opts.viewport || !spec.theme_class.split(/\s+/).includes(theme)) {
						throw new Error('captured viewport or theme changed');
					}
					const png = Buffer.from(screenshot.data, 'base64');
					if (png.length < 24 || [png.readUInt32BE(16), png.readUInt32BE(20)].join('x') !== opts.viewport) {
						throw new Error('captured PNG does not match the viewport');
					}
					mkdirSync(outDir, {recursive: true});
					writeFileSync(pngPath, png);
					writeFileSync(specPath, JSON.stringify(spec, null, 1), 'utf8');
					writeFileSync(metaPath, JSON.stringify({build, scene_hash: sceneHash, viewport: spec.viewport, theme,
						offset: [0, 0], provenance: 'official-scene', captured_at: new Date().toISOString(), elements: rec.elements}, null, 1), 'utf8');
				} else {
					writeFileSync(specPath, JSON.stringify(spec, null, 1), 'utf8');
				}
			} catch (e) {
				rec.status = 'failed';
				rec.error = `${stage}: ${e?.message ?? e}`;
			}
			const tRestore = Date.now();
			try {
				const isBaseHeader = sc.expect_flx === 'channel.channel-header.header-wrapper';
				const stillOpen = () => (sc.expect_flx && !isBaseHeader ? cdp.eval(shown(sc.expect_flx)) : false);
				// restore: optional scene-specific actions (e.g. leave a DM, disconnect voice, restore dark theme), then Escape
				for (const act of sc.official_restore ?? []) {
					try {
						if (act.click) await realClickExpr(`document.querySelectorAll(${JSON.stringify(act.click)})[${Number(act.index ?? 0)}]`, 'left');
						else if (act.click_text) {
							if (act.within) await realClickExpr(`[...document.querySelectorAll(${JSON.stringify(act.within)})].find((e) => e.innerText.trim().split('\\n')[0] === ${JSON.stringify(act.click_text)})`, 'left');
							else await clickText(act.click_text);
						} else if (act.navigate) {
							if (sc.auto && (await route()) === baseRoute && act.navigate === '__BASE__') continue;
							await navigateTo(act.navigate, !sc.auto);
							continue;
						} else if (act.key) {
							await pressKey(act.key, {Escape: 27, Enter: 13}[act.key] ?? 0);
							if (act.key === 'Escape' && sc.expect_flx && !isBaseHeader) {
								await waitClosed(shown(sc.expect_flx), act.wait_ms ?? 700);
								continue;
							}
						} else if (act.wait_ms) {
							await sleep(act.wait_ms);
							continue;
						}
						await sleep(act.wait_ms ?? 300);
					} catch (error) {
						throw new Error(`restore action failed: ${error?.message ?? error}`);
					}
				}
				await restoreAudioAndVoice().catch(() => {});
				await restoreThemeIfNeeded().catch(() => {});
				if ((sc.official ?? []).some((a) => a.hover)) await cdp.send('Input.dispatchMouseEvent', {type: 'mouseMoved', x: 640, y: 4}).catch(() => {});
				// restore: Escape until the state is gone, then verify the base route
				for (let k = 0; k < 3 && (await stillOpen()); k++) {
					await pressKey('Escape', 27);
					await waitClosed(shown(sc.expect_flx), 400);
				}
				if (await stillOpen()) {
					rec.status = 'failed';
					rec.error = (rec.error ? rec.error + '; ' : '') + 'state did not close';
				}
				if (sc.expect_theme && initialThemeDark && !(await cdp.eval(`document.documentElement.classList.contains('theme-dark')`))) {
					rec.status = 'failed';
					rec.error = (rec.error ? rec.error + '; ' : '') + 'dark theme did not restore';
				}
				const r = await route();
				if (r !== baseRoute) {
					rec.status = 'failed';
					rec.error = (rec.error ? rec.error + '; ' : '') + 'restore: route changed';
					await navigateTo(baseRoute, !sc.auto);
				}
			} catch (error) {
				rec.status = 'failed';
				rec.error = (rec.error ? rec.error + '; ' : '') + `restore: ${error?.message ?? error}`;
				throw error;
			} finally {
				timings.restore_ms = Date.now() - tRestore;
				timings.total_ms = Date.now() - sceneStart;
				report.push(rec);
				flush();
				if (opts.bundles) {
					mkdirSync(outDir, {recursive: true});
					writeFileSync(join(outDir, `${sc.slug}.report.json`), JSON.stringify(rec, null, 1));
				}
				console.log(
					`[${ts()}] ${rec.status.padEnd(6)} ${tag} ${sc.slug} (${rec.elements} elements) ` +
					`total=${fmtSec(timings.total_ms)} (nav=${fmtSec(timings.nav_ms)} wait=${fmtSec(timings.wait_ms)} ` +
					`shot=${fmtSec(timings.shot_ms)} spec=${fmtSec(timings.spec_ms)} restore=${fmtSec(timings.restore_ms)})` +
					`${rec.error ? ' - ' + rec.error : ''}`,
				);
			}
		}
	} finally {
		if (timeoutHandle) clearTimeout(timeoutHandle);
		process.off('SIGINT', onSigInt);
		process.off('SIGTERM', onSigTerm);
		process.off('SIGBREAK', onSigBreak);
		await cleanupOfficialApp(abortReason ?? 'done');
	}
	flush();
	if (blockedWrites.length) console.log(`blocked writes: ${blockedWrites.length} (details in scenes.report.json)`);
	if (report.some((r) => r.status === 'failed')) exitCode = 1;
}

try {
	if (opts.viewport) {
		const [w, h] = opts.viewport.split('x').map(Number);
		await cdp.send('Emulation.setDeviceMetricsOverride', {width: w, height: h, deviceScaleFactor: 1, mobile: false});
	}
	await cdp.send('DOM.enable');
	await cdp.send('CSS.enable');
	if (opts.scenes) await runScenes();
	else {
		const spec = await capture(opts.hover);
		mkdirSync(dirname(resolve(opts.out)), {recursive: true});
		writeFileSync(opts.out, JSON.stringify(spec, null, 1), 'utf8');
		console.log(`spec: ${spec.elements.length} elements -> ${opts.out}`);
	}
} catch (e) {
	console.error(String(e?.stack ?? e));
	exitCode = opts.scenes ? 2 : 1;
} finally {
	for (const id of forced) await cdp.send('CSS.forcePseudoState', {nodeId: id, forcedPseudoClasses: []}).catch(() => {});
	if (opts.viewport) await cdp.send('Emulation.clearDeviceMetricsOverride').catch(() => {});
}
process.exit(exitCode);
