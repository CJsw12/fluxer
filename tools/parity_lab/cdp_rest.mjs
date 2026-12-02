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
import {Cdp, pageWsUrl, sleep, navigate} from './lib.mjs';
import readline from 'node:readline';
import {readAltchaChallenge, solveAltcha} from './altcha_solve.mjs';

const argv = process.argv.slice(2);
const PORT = Number(argv[argv.indexOf('--attach') + 1] || 9334);
const cdp = new Cdp(await pageWsUrl(PORT));
await cdp.open();
await cdp.send('Network.enable');
// After a page reload / renderer target swap the socket is replaced (lib.mjs reconnect): re-register Network events.
cdp.onReconnect = async (c) => { await c.send('Network.enable').catch(() => {}); };

let token = null;
let apiBase = null;
const accountTokens = new Map();
cdp.on('Network.requestWillBeSent', (p) => {
	if (process.env.CDP_REST_DEBUG) console.error('req', JSON.stringify(p.request?.url).replace(/[0-9]{8,}/g,'#'));
	const m = /^(\S+?)\/(?:channels|users|guilds|read-states)/.exec(p.request?.url ?? '');
	if (!m) return;
	apiBase = m[1];
	if (process.env.CDP_REST_DEBUG) console.error('base set');
	for (const [k, v] of Object.entries(p.request.headers ?? {})) {
		if (k.toLowerCase() === 'authorization' && v && ![...accountTokens.values()].includes(v)) { token = v; /* ignore this helper's own account fetches (core77: tester1 token overwrote the page token) */ if (process.env.CDP_REST_DEBUG) console.error('token set'); }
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

// Re-attaches to the (re-resolved) page target and re-enables Network observation; true when connected.
async function reattach() {
	try {
		await cdp.reconnect(PORT, 30);
		await cdp.send('Network.enable');
		return true;
	} catch {
		return false;
	}
}

async function waitComposer(ms) {
	const end = Date.now() + ms;
	while (Date.now() < end) {
		try {
			if (await cdp.eval(`Boolean(document.querySelector('[role="textbox"][contenteditable="true"]') ?? document.querySelector('[data-flx*="composer"] [contenteditable]'))`)) return true;
		} catch (e) {
			if (cdp.closed && !(await reattach())) return false;
		}
		await sleep(500);
	}
	return false;
}

// Page without a composer (after a voice join/leave the official app shows none and sends no authenticated request):
// re-open the current route with Page.navigate once so the app boots and its own requests reveal the token again.
let recovered = false;
async function recoverAuth() {
	if (recovered) return false;
	recovered = true;
	try {
		if (cdp.closed) await reattach();
		const href = await cdp.eval('location.href');
		if (typeof href !== 'string' || !href) return false;
		if (process.env.CDP_REST_DEBUG) console.error('recover: navigate to current route');
		await navigate(cdp, PORT, href, {selector: '[data-flx], [role="textbox"][contenteditable="true"]', overallMs: 45000});
		return await waitToken(15000);
	} catch {
		if (cdp.closed) await reattach();
		return Boolean(token && apiBase);
	}
}

// Observe the page token; survives reload (socket swap) by reconnecting and retrying the provoke up to 3 times.
async function ensureAuth() {
	if (token && apiBase) return true;
	if (cdp.closed) await reattach();
	if (await waitToken(1500)) return true;
	for (let attempt = 0; attempt < 3; attempt++) {
		if (await waitComposer(attempt === 0 ? 6000 : 15000)) {
			try { await provoke(); } catch { if (cdp.closed) await reattach(); }
		} else if (await recoverAuth()) {
			return true;
		}
		if (await waitToken(attempt === 2 ? 13000 : 6000)) return true;
		if (cdp.closed) await reattach();
	}
	return false;
}

const isSocketError = (e) => /CDP (socket|reconnecting)|not open/.test(String(e?.message ?? e));

async function call(req, retried = false) {
	if (!(await ensureAuth())) return {ok: false, error: 'official page auth not observed'};
	if (req.op === 'set_token') {
		if (!req.account || !req.token) return {ok: false, error: 'account and token required'};
		accountTokens.set(String(req.account), String(req.token));
		return {ok: true, status: 200};
	}
	if (req.op === 'login') {
		if (!req.account || !req.email || !req.password) return {ok: false, error: 'account, email and password required'};
		const loginUrl = apiBase + '/auth/login';
		// Test-server-only: on CAPTCHA_REQUIRED / INVALID_CAPTCHA solve the ALTCHA proof of work in this
		// helper process and retry with X-Captcha-Token (at most 2 solves, like CaptchaInterceptor.ts).
		const attempt = async (captchaToken) => {
			const expr = `(async () => {
			  const headers = {'Content-Type': 'application/json'};
			  if (${JSON.stringify(captchaToken)}) headers['X-Captcha-Token'] = ${JSON.stringify(captchaToken)};
			  const r = await fetch(${JSON.stringify(loginUrl)}, {
			    method: 'POST', headers,
			    body: JSON.stringify({email: ${JSON.stringify(req.email)}, password: ${JSON.stringify(req.password)}})
			  });
			  const text = await r.text();
			  let json = null; try { json = JSON.parse(text); } catch {}
			  const captcha = json && (json.code === 'CAPTCHA_REQUIRED' || json.code === 'INVALID_CAPTCHA') ? json : null;
			  return {ok: r.ok, status: r.status, token: json?.token ?? null, code: json?.code ?? null, captcha};
			})()`;
			return cdp.eval(expr, 60000);
		};
		try {
			let res = await attempt(null);
			for (let solves = 0; solves < 2 && !res?.ok && res?.captcha; solves++) {
				const challenge = readAltchaChallenge(res.captcha);
				if (!challenge) return {ok: false, status: res.status, error: `${res.code} (no ALTCHA challenge)`};
				res = await attempt(solveAltcha(challenge));
			}
			if (res?.ok && res?.token) {
				accountTokens.set(String(req.account), String(res.token));
				return {ok: true, status: res.status};
			}
			return {ok: false, status: res?.status ?? 0, error: res?.code ? String(res.code) : 'login failed'};
		} catch (e) {
			return {ok: false, error: String(e.message ?? e)};
		}
	}
	const activeToken = req.account ? accountTokens.get(String(req.account)) : token;
	if (!activeToken) return {ok: false, error: `no token for account ${req.account}`};
	const url = apiBase + req.path;
	const expr = `(async () => {
	  const init = {method: ${JSON.stringify(req.method ?? 'GET')}, headers: {Authorization: ${JSON.stringify(activeToken)}}};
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
		const res = await cdp.eval(expr, 60000);
		if (res?.status === 401 && !retried && !req.account) { token = null; return call(req, true); } // stale token: observe again
		return res;
	} catch (e) {
		if (!retried && (isSocketError(e) || cdp.closed) && await reattach()) return call(req, true);
		return {ok: false, error: activeToken ? String(e.message ?? e).replaceAll(activeToken, '<token>') : String(e.message ?? e)};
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
