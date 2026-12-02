// ALTCHA v2 proof-of-work solver for the self-hosted test server only (CAPTCHA_REQUIRED / INVALID_CAPTCHA).
// Port of fluxer_client/core/src/rest/altcha.rs (which ports AltchaSolver.ts / altcha-lib solveChallenge v2):
// find the lowest counter whose PBKDF2(nonce || u32_be(counter), salt, cost, keyLength) starts with keyPrefix,
// then send base64 JSON {challenge: {parameters, signature}, solution: {counter, derivedKey, time}} as the
// X-Captcha-Token header. `parameters` are echoed verbatim because the server verifies its HMAC over them.
//
// Library: `import {solveAltcha} from './altcha_solve.mjs'`. CLI: `node altcha_solve.mjs --selftest`.
// Never use this against servers other than our own test server (project rule: ALTCHA solving is allowed
// only for self-hosted test server login automation).
import {pbkdf2Sync} from 'node:crypto';
import {fileURLToPath} from 'node:url';

const DIGESTS = {'PBKDF2/SHA-256': 'sha256', 'PBKDF2/SHA-384': 'sha384', 'PBKDF2/SHA-512': 'sha512'};
const MAX_COUNTER = 100_000; // server counters stay <= 20000 (5x margin, same as altcha.rs)
const MAX_COST = 20_000 * 64;
const MAX_TOKEN_LENGTH = 4096;

const hex = (s) => {
	if (typeof s !== 'string' || s.length % 2 || !/^[0-9a-fA-F]*$/.test(s) || s.length > 128) throw new Error('invalid hex field');
	return Buffer.from(s, 'hex');
};

/** `body` is the parsed CAPTCHA_REQUIRED error body; returns its altcha challenge or null. */
export function readAltchaChallenge(body) {
	if (body?.captcha_provider !== 'altcha') return null;
	const c = body.altcha_challenge;
	return c && typeof c.parameters === 'object' && c.parameters && typeof c.signature === 'string' ? c : null;
}

/** Solves `{parameters, signature}` and returns the X-Captcha-Token value (base64). */
export function solveAltcha(challenge, {timeoutMs = 60_000, maxCounter = MAX_COUNTER} = {}) {
	const {parameters, signature} = challenge ?? {};
	const digest = DIGESTS[parameters?.algorithm];
	if (!digest || typeof signature !== 'string') throw new Error('unsupported or malformed ALTCHA challenge');
	const expires = parameters.expiresAt;
	if (expires && Number(expires) < Date.now() / 1000) throw new Error('ALTCHA challenge expired');
	const nonce = hex(parameters.nonce);
	const salt = hex(parameters.salt);
	const cost = Number(parameters.cost);
	if (!Number.isInteger(cost) || cost < 1 || cost > MAX_COST) throw new Error('invalid ALTCHA cost');
	const keyLength = parameters.keyLength == null ? 32 : Number(parameters.keyLength);
	const prefix = String(parameters.keyPrefix ?? '').toLowerCase();
	if (!Number.isInteger(keyLength) || keyLength < 1 || keyLength > 32) throw new Error('invalid ALTCHA keyLength');
	if (!prefix || prefix.length >= keyLength * 2 || !/^[0-9a-f]+$/.test(prefix)) throw new Error('invalid ALTCHA keyPrefix');
	const started = performance.now();
	const password = Buffer.concat([nonce, Buffer.alloc(4)]);
	for (let counter = 0; counter <= maxCounter; counter++) {
		if (performance.now() - started > timeoutMs) throw new Error('ALTCHA solve timed out');
		password.writeUInt32BE(counter, nonce.length);
		const key = pbkdf2Sync(password, salt, cost, keyLength, digest);
		if (key.toString('hex').startsWith(prefix)) {
			const time = Math.floor((performance.now() - started) * 10) / 10;
			const token = Buffer.from(JSON.stringify({
				challenge: {parameters, signature},
				solution: {counter, derivedKey: key.toString('hex'), time},
			})).toString('base64');
			if (token.length > MAX_TOKEN_LENGTH) throw new Error('ALTCHA token exceeds the server limit');
			return token;
		}
	}
	throw new Error('no ALTCHA solution within the counter bounds');
}

function selftest() {
	// Build a challenge whose answer is known (counter 1234), then check the solver finds it.
	const nonce = Buffer.from('00112233445566778899aabbccddeeff', 'hex');
	const salt = Buffer.from('a1b2c3d4e5f60718', 'hex');
	const password = Buffer.concat([nonce, Buffer.alloc(4)]);
	password.writeUInt32BE(1234, nonce.length);
	const derived = pbkdf2Sync(password, salt, 1000, 32, 'sha256').toString('hex');
	const parameters = {algorithm: 'PBKDF2/SHA-256', nonce: nonce.toString('hex'), salt: salt.toString('hex'), cost: 1000, keyLength: 32, keyPrefix: derived.slice(0, 4)};
	const token = solveAltcha({parameters, signature: 'test-only'});
	const decoded = JSON.parse(Buffer.from(token, 'base64').toString('utf8'));
	const ok = decoded.solution.counter <= 1234 && decoded.solution.derivedKey.startsWith(parameters.keyPrefix)
		&& JSON.stringify(decoded.challenge.parameters) === JSON.stringify(parameters);
	let rejected = false;
	try { solveAltcha({parameters: {...parameters, algorithm: 'SHA-1'}, signature: 's'}); } catch { rejected = true; }
	if (!ok || !rejected) throw new Error('altcha selftest failed');
	console.log(`altcha selftest ok (counter ${decoded.solution.counter})`);
}

if (process.argv[1] === fileURLToPath(import.meta.url) && process.argv.includes('--selftest')) selftest();
