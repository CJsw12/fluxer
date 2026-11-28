// Measure the official test client's wheel handling through CDP.
import {deepStrictEqual} from 'node:assert/strict';
import {readFile} from 'node:fs/promises';

import {Cdp, pageWsUrl, sleep} from './lib.mjs';

// Windows Chromium's default three-line mouse-wheel step is 100 CSS pixels.
const PIXELS_PER_LINE = 100 / 3;

function summarize(inputs, frames) {
	const firstInput = inputs[0];
	const lastInput = inputs.at(-1);
	const active = frames.filter(({ms}) => ms >= firstInput);
	const start = frames.findLast(({ms}) => ms < firstInput)?.offset;
	const moved = active.filter(({offset}, i) => offset !== (active[i - 1]?.offset ?? start));
	const first = moved[0];
	const last = moved.at(-1);
	const scrolling = active.filter(({ms}) => ms <= last?.ms);
	const gaps = scrolling
		.slice(1)
		.map(({ms}, i) => ms - scrolling[i].ms)
		.sort((a, b) => a - b);
	const percentile = (p) => gaps[Math.ceil(p * gaps.length) - 1] ?? null;
	return {
		first_movement_ms: first ? first.ms - firstInput : null,
		distance_px: last && start != null ? last.offset - start : 0,
		settle_ms: last ? Math.max(0, last.ms - lastInput) : null,
		p50_ms: percentile(0.5),
		p95_ms: percentile(0.95),
		frames_over_33ms: gaps.filter((ms) => ms > 33).length,
	};
}

async function measure(cdp, selector, dy, unit, count, interval) {
	const key = 'fluxerParityScrollTrace';
	const at = await cdp.eval(`(async () => {
		const el = document.querySelector(${JSON.stringify(selector)});
		if (!el || !el.clientHeight) throw new Error('scroll viewport not visible');
		if (!['auto', 'scroll', 'overlay'].includes(getComputedStyle(el).overflowY))
			throw new Error('selector must identify the element that owns scrollTop');
		const rect = el.getBoundingClientRect();
		const x = Math.floor(rect.left + rect.width / 2);
		const y = Math.floor(rect.top + rect.height / 2);
		if (!el.contains(document.elementFromPoint(x, y))) throw new Error('scroll viewport center is covered');
		const previous = globalThis.${key};
		if (previous) cancelAnimationFrame(previous.raf);
		const trace = globalThis.${key} = {frames: []};
		function frame() {
			trace.frames.push({ms: performance.now(), offset: el.scrollTop});
			if (trace.frames.length < 600) trace.raf = requestAnimationFrame(frame);
		}
		await new Promise(resolve => requestAnimationFrame(() => { frame(); resolve(); }));
		return {x, y, time_origin: performance.timeOrigin, extent: el.scrollHeight - el.clientHeight};
	})()`);
	try {
		await cdp.send('Input.dispatchMouseEvent', {type: 'mouseMoved', x: at.x, y: at.y});
		const inputs = [];
		const first = performance.now();
		for (let i = 0; i < count; i++) {
			if (i) await sleep(Math.max(0, first + i * interval - performance.now()));
			const timestamp = Date.now();
			inputs.push(timestamp - at.time_origin);
			const event = {type: 'mouseWheel', x: at.x, y: at.y, deltaX: 0, timestamp: timestamp / 1000};
			if (unit === 'lines') {
				// This CDP command leaves the wheel granularity at its non-precise default.
				await cdp.send('Input.emulateTouchFromMouseEvent', {...event, button: 'none', deltaY: -dy * PIXELS_PER_LINE});
			} else {
				await cdp.send('Input.dispatchMouseEvent', {...event, deltaY: dy});
			}
		}
		await sleep(650);
		const frames = await cdp.eval(`globalThis.${key}.frames`);
		return {extent_px: at.extent, at: [at.x, at.y], input_ms: inputs, frames, metrics: summarize(inputs, frames)};
	} finally {
		await cdp.eval(`cancelAnimationFrame(globalThis.${key}?.raf); delete globalThis.${key}`);
	}
}

const [selector, rawDy, unit = 'lines', rawCount = '1', rawInterval = '60', rawPort = '9334'] = process.argv.slice(2);
if (selector === '--self-check') {
	deepStrictEqual(summarize([5], [
		{ms: 0, offset: 50}, {ms: 16, offset: 55}, {ms: 32, offset: 60},
		{ms: 68, offset: 62}, {ms: 84, offset: 62},
	]), {first_movement_ms: 11, distance_px: 12, settle_ms: 63, p50_ms: 16, p95_ms: 36, frames_over_33ms: 1});
} else if (selector === '--summarize') {
	const {input_ms: inputs, frames} = JSON.parse((await readFile(rawDy, 'utf8')).replace(/^\uFEFF/, ''));
	console.log(JSON.stringify(summarize(inputs, frames)));
} else {
	const [dy, count, interval, port] = [rawDy, rawCount, rawInterval, rawPort].map(Number);
	if (!selector || !Number.isFinite(dy) || !dy || !['lines', 'pixels'].includes(unit)
		|| !Number.isInteger(count) || count < 1 || count > 30
		|| !Number.isInteger(interval) || interval < 0 || interval > 1200 || (count - 1) * interval > 1200
		|| !Number.isInteger(port) || port < 1 || port > 65535) {
		console.error('usage: node tools/parity_lab/scroll_official.mjs <CSS selector> <dy> [lines|pixels] [count] [interval_ms] [CDP port]');
		process.exit(2);
	}
	const cdp = new Cdp(await pageWsUrl(port, 4), {timeoutMs: 5000});
	try {
		await cdp.open();
		console.log(JSON.stringify(await measure(cdp, selector, dy, unit, count, interval)));
	} finally {
		cdp.ws.close();
	}
}
