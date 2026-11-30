// Calls the test server's REST API as the official-app account (tester2) from inside its page.
//
//   node cdp_rest.mjs --attach 9334        (line protocol: one JSON request per stdin line, one JSON reply per line)
//
// Request:  {"id":1,"method":"GET","path":"/channels/<c>/messages?limit=5","body":{...}|null,
//            "files":[{"name":"a.png","type":"image/png","b64":"..."}]|null}
//           `files` sends multipart (`payload_json` + `files[n]`, same shape as the Rust client's upload).
// Reply:    {"id":1,"ok":true,"status":200,"json":...}  or  {"id":1,"ok":false,"error":"..."}
//
// The account token is never read from disk and never printed: it is observed on one of the page's own
// authenticated requests (CDP `requestWillBeSent` headers; a harmless typing indicator is provoked when none happens)
// and stays in this process; requests run through the page's own fetch so TLS/CORS match the app.
import {Cdp, pageWsUrl, sleep} from './lib.mjs';
import readline from 'node:readline';

const argv = process.argv.slice(2);
const PORT = Number(argv[argv.indexOf('--attach') + 1] || 9334);
const cdp = new Cdp(await pageWsUrl(PORT));
await cdp.open();
await cdp.send('Network.enable');

let token = null;
let apiBase = null;
cdp.on('Network.requestWillBeSent', (p) => {
	if (process.env.CDP_REST_DEBUG) console.error('req', JSON.stringify(p.request?.url).replace(/[0-9]{8,}/g,'#'));
	const m = /^(\S+?)\/(?:channels|users|guilds|read-states)/.exec(p.request?.url ?? '');
	if (!m) return;
	apiBase = m[1];
	if (process.env.CDP_REST_DEBUG) console.error('base set');
	for (const [k, v] of Object.entries(p.request.headers ?? {})) {
		if (k.toLowerCase() === 'authorization' && v) { token = v; if (process.env.CDP_REST_DEBUG) console.error('token set'); }
	}
});

async function waitToken(ms) {
	const end = Date.now() + ms;
	while ((!token || !apiBase) && Date.now() < end) await sleep(100);
	return Boolean(token && apiBase);
}

// Provoke an authenticated request: type one character into the message composer, then remove it.
async function provoke() {
	const ok = await cdp.eval(`(() => { const el = document.querySelector('[role="textbox"][contenteditable="true"]') ?? document.querySelector('[data-flx*="composer"] [contenteditable]');
	  if (!el) return false; el.focus(); return true; })()`);
	if (!ok) return false;
	await cdp.send('Input.insertText', {text: 'x'});
	await sleep(3500);
	for (const type of ['keyDown', 'keyUp']) {
		await cdp.send('Input.dispatchKeyEvent', {type, key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8});
	}
	return true;
}

async function ensureAuth() {
	if (token && apiBase) return true;
	if (await waitToken(1500)) return true;
	await provoke();
	return waitToken(13000);
}

async function call(req) {
	if (!(await ensureAuth())) return {ok: false, error: 'official page auth not observed'};
	const url = apiBase + req.path;
	const expr = `(async () => {
	  const init = {method: ${JSON.stringify(req.method ?? 'GET')}, headers: {Authorization: ${JSON.stringify(token)}}};
	  const files = ${JSON.stringify(req.files ?? null)};
	  const body = ${JSON.stringify(req.body ?? null)};
	  if (files) {
	    const fd = new FormData();
	    fd.append('payload_json', JSON.stringify({...(body ?? {}), attachments: files.map((f, i) => ({id: i, filename: f.name}))}));
	    files.forEach((f, i) => {
	      const bin = Uint8Array.from(atob(f.b64), (c) => c.charCodeAt(0));
	      fd.append('files[' + i + ']', new Blob([bin], {type: f.type}), f.name);
	    });
	    init.body = fd;
	  } else if (body !== null) {
	    init.headers['Content-Type'] = 'application/json';
	    init.body = JSON.stringify(body);
	  }
	  const r = await fetch(${JSON.stringify(url)}, init);
	  const text = await r.text();
	  let json = null; try { json = JSON.parse(text); } catch {}
	  return {ok: r.ok, status: r.status, json, text: json === null ? text.slice(0, 300) : undefined};
	})()`;
	try {
		return await cdp.eval(expr, 60000);
	} catch (e) {
		return {ok: false, error: String(e.message ?? e).replaceAll(token, '<token>')};
	}
}

const rl = readline.createInterface({input: process.stdin});
console.log(JSON.stringify({ready: true}));
for await (const line of rl) {
	if (!line.trim()) continue;
	let req;
	try {
		req = JSON.parse(line);
	} catch {
		console.log(JSON.stringify({ok: false, error: 'bad json'}));
		continue;
	}
	const res = await call(req);
	console.log(JSON.stringify({id: req.id, ...res}));
}
process.exit(0);
