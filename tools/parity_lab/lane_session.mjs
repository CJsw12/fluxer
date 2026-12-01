// Bootstraps isolated parity profiles through the desktop app's normal storage API.
import {readFileSync} from 'node:fs';
import {Cdp, pageWsUrl, sleep} from './lib.mjs';

const [port, action] = process.argv.slice(2);
let cdp;
try {
	const input = JSON.parse(readFileSync(0, 'utf8'));
	cdp = new Cdp(await pageWsUrl(Number(port), 8), {timeoutMs: 8000});
	await cdp.open();
	const ready = "location.origin === 'fluxer-app://app' && typeof window.__FLUXER_DEBUG__?.getClientInfo === 'function'";
	for (let tries = 0; tries < 20; tries++) {
		if (await cdp.eval(ready).catch(() => false)) break;
		await sleep(250);
	}
	const result = await cdp.eval(String.raw`(async (action, input) => {
		if (location.origin !== 'fluxer-app://app' || !(await window.electron.getDesktopInfo()).portable) return null;
		const {desktopAccounts, desktopStorage} = window.electron;
		const accounts = await desktopAccounts.getAll();
		if (action === 'instance') {
			const account = accounts.find(({record}) => record.userData?.username === 'tester2');
			return account ? {key: account.storageKey.split('::')[0], instance: account.record.instance} : null;
		}
		if (!/^\/channels\/\d+\/\d+$/.test(input.route)) return null;
		if (accounts.some(({record}) => record.userId !== input.user.id)) return null;
		if (action === 'login' && location.pathname === '/login') {
			const {key, instance, user, token} = input;
			const userId = user.id;
			const storageKey = key + '::' + userId;
			await desktopAccounts.upsert({storageKey, record: {
				storageKey, userId, token, instance, isValid: true, lastActive: Date.now(),
				userData: {username: user.username, discriminator: user.discriminator ?? '0', avatar: user.avatar ?? null},
				localStorageData: {}, managedStorageData: {},
			}});
			await desktopStorage.set('global', 'userId', userId);
			await desktopStorage.set('global', 'token', token);
			await desktopStorage.set('global', 'fluxer:auth:active-account-key', storageKey);
			// These portable test profiles have no legacy account inventory to migrate.
			await desktopStorage.setMarker('legacy_import.v1', JSON.stringify({version: 1, phase: 'done', updatedAt: Date.now()}));
			await desktopStorage.setMarker('legacy_import.authority', 'committed.v1');
			return 'navigate';
		}
		if (action !== 'login' || !accounts.length) return null;
		return location.pathname === input.route ? 'ready' : 'navigate';
	})(${JSON.stringify(action)}, ${JSON.stringify(input)})`);
	if (result === 'navigate') {
		await cdp.send('Page.navigate', {url: 'fluxer-app://app' + input.route});
	}
	console.log(JSON.stringify(result));
} catch {
	process.exitCode = 1;
} finally {
	cdp?.ws.close();
}
