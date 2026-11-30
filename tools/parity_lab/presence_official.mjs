#!/usr/bin/env node
// Read-only presence readout of the official (CDP-attached) app's member list.
//
//   node tools/parity_lab/presence_official.mjs [--attach 9334]
//
// Prints `{"members": {"<username>": "<status>"}, "groups": ["Online", ...]}` as JSON, where status is the
// `data-flx-status` of each member row avatar (online, idle, dnd, offline). Never clicks, types or writes.
// Exits 2 when the CDP endpoint is not reachable or the member list is not shown.

import {Cdp, pageWsUrl} from './lib.mjs';

const attachIx = process.argv.indexOf('--attach');
const port = attachIx > 0 ? Number(process.argv[attachIx + 1]) : 9334;
if (!Number.isInteger(port) || port <= 0 || port > 65535) {
	console.error('presence_official: invalid --attach port');
	process.exit(2);
}

let cdp = null;
try {
	cdp = new Cdp(await pageWsUrl(port, 30), {timeoutMs: 8000});
	await cdp.open();
	const result = await cdp.eval(`(() => {
		const members = {};
		for (const row of document.querySelectorAll('[data-flx="channel.member-list-item.grid"]')) {
			const avatar = row.querySelector('[data-flx-user-username]');
			if (avatar) members[avatar.getAttribute('data-flx-user-username')] = avatar.getAttribute('data-flx-status') || 'none';
		}
		const groups = [...document.querySelectorAll('[data-flx="channel.member-list-group-header"]')].map((g) => g.textContent);
		return {members, groups};
	})()`);
	console.log(JSON.stringify(result));
	cdp.ws.close();
	process.exit(Object.keys(result?.members ?? {}).length ? 0 : 2);
} catch (err) {
	console.error(`presence_official: ${err && err.message ? err.message : err}`);
	try {
		cdp?.ws?.close();
	} catch {}
	process.exit(2);
}
