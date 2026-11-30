// node raf_count.mjs start|stop : counts requestAnimationFrame callbacks of the official page (CDP 9334).
import {Cdp, pageWsUrl} from './lib.mjs';
const cdp = new Cdp(await pageWsUrl(9334));
await cdp.open();
if (process.argv[2] === 'start') {
	await cdp.eval(`(() => { const g = (window.__rafGen = (window.__rafGen || 0) + 1); window.__rafN = 0; const f = () => { if (window.__rafGen !== g) return; window.__rafN++; requestAnimationFrame(f); }; requestAnimationFrame(f); return 1; })()`);
	console.log(0);
} else {
	console.log(await cdp.eval(`(() => { window.__rafGen = (window.__rafGen || 0) + 1; return window.__rafN; })()`));
}
process.exit(0);
