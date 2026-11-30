// Official-app (tester2) side of the core3 voice audio check: a quiet test tone instead of a real microphone.
//
//   node voice_tone.mjs --attach 9334 join --guild G --channel C   (joins voice with a tone-backed microphone, mic left ON, tone silent)
//   node voice_tone.mjs --attach 9334 tone [--gain 0.03]            (tone on; `--gain 0` = silent again)
//   node voice_tone.mjs --attach 9334 levels                        (RMS of every received <audio> stream over ~1 s, plus mic state)
//   node voice_tone.mjs --attach 9334 leave                         (Disconnect)
// The tone is a getUserMedia override installed before the join click (page-local, gone after a reload).
// Every command prints one JSON line.
import {Cdp, helpers, navigate, pageWsUrl, sleep} from './lib.mjs';

const argv = process.argv.slice(2);
const opt = (k) => {
	const i = argv.indexOf(`--${k}`);
	return i >= 0 ? argv[i + 1] : undefined;
};
const cmd = argv.find((a, i) => !a.startsWith('--') && !(i > 0 && argv[i - 1].startsWith('--')));
const PORT = Number(opt('attach') ?? 9334);
const cdp = new Cdp(await pageWsUrl(PORT));
await cdp.open();
const h = helpers(cdp);
cdp.onReconnect = (c) => c.send('Emulation.setDeviceMetricsOverride', {width: 1280, height: 800, deviceScaleFactor: 1, mobile: false});
await cdp.send('Emulation.setDeviceMetricsOverride', {width: 1280, height: 800, deviceScaleFactor: 1, mobile: false});
const MUTE = '[data-flx="app.user-area.user-area-inner.control-button.mute"]';
const out = {};

const INSTALL = `(() => {
  if (window.__toneInstalled) return 'already';
  window.__toneWanted = 0;
  const build = async () => {
    // Created inside getUserMedia, i.e. after the join click gave the page user activation.
    const ctx = new AudioContext();
    const osc = ctx.createOscillator();
    osc.frequency.value = 440;
    const gain = ctx.createGain();
    gain.gain.value = window.__toneWanted;
    const dest = ctx.createMediaStreamDestination();
    osc.connect(gain).connect(dest);
    osc.start();
    await Promise.race([ctx.resume(), new Promise((r) => setTimeout(r, 1500))]);
    window.__toneCtx = ctx;
    window.__toneGain = gain;
    return dest.stream;
  };
  const orig = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
  navigator.mediaDevices.getUserMedia = async (c) => {
    if (c && c.audio) return (window.__toneStream ??= await build());
    return orig(c);
  };
  window.__toneInstalled = true;
  return 'installed';
})()`;

if (cmd === 'join') {
	await navigate(cdp, PORT, `fluxer-app://app/channels/${opt('guild')}/${opt('channel')}`, {selector: '[data-flx]'});
	// The gateway needs ~20 s after the navigation; a join click before that is dropped silently.
	const inVoice = `[...document.querySelectorAll('button')].some(b => /^Share your screen$/i.test(b.getAttribute('aria-label') || ''))`;
	for (let attempt = 0; attempt < 2 && !out.in_voice; attempt++) {
		await sleep(attempt === 0 ? 30000 : 10000);
		out.install = argv.includes('--no-install') ? 'skipped' : await cdp.eval(INSTALL);
		out.joined = await h.realClickExpr(`[...document.querySelectorAll('button')].find(b => /^Join voice channel$/.test((b.innerText||'').trim()))`);
		for (let i = 0; i < 10 && !out.in_voice; i++) {
			await sleep(1000);
			out.in_voice = await cdp.eval(inVoice);
		}
		out.attempts = attempt + 1;
	}
	const label = await cdp.eval(`document.querySelector('${MUTE}')?.getAttribute('aria-label')`);
	if (label && /^Unmute/i.test(label)) {
		await h.realClick(MUTE);
		await sleep(600);
	}
	out.mic = await cdp.eval(`document.querySelector('${MUTE}')?.getAttribute('aria-label')`);
} else if (cmd === 'tone') {
	out.gain = Number(opt('gain') ?? 0.03);
	out.set = await cdp.eval(`(() => { window.__toneWanted = ${out.gain}; if (window.__toneGain) window.__toneGain.gain.value = ${out.gain}; return {ctx: window.__toneCtx?.state ?? null}; })()`);
} else if (cmd === 'levels') {
	out.levels = await cdp.eval(`(async () => {
	  const ctx = new AudioContext();
	  const res = [];
	  for (const a of document.querySelectorAll('audio')) {
	    const s = a.srcObject;
	    if (!s || !s.getAudioTracks || !s.getAudioTracks().length) { res.push({live: false}); continue; }
	    const src = ctx.createMediaStreamSource(s);
	    const an = ctx.createAnalyser();
	    an.fftSize = 2048;
	    src.connect(an);
	    let peak = 0, sum = 0, n = 0;
	    const buf = new Float32Array(an.fftSize);
	    for (let i = 0; i < 10; i++) {
	      await new Promise((r) => setTimeout(r, 100));
	      an.getFloatTimeDomainData(buf);
	      for (const v of buf) { sum += v * v; n++; peak = Math.max(peak, Math.abs(v)); }
	    }
	    src.disconnect();
	    res.push({live: s.getAudioTracks().some((t) => t.readyState === 'live'), rms: Math.sqrt(sum / Math.max(n, 1)), peak});
	  }
	  await ctx.close();
	  return res;
	})()`);
	out.mic = await cdp.eval(`document.querySelector('${MUTE}')?.getAttribute('aria-label')`);
} else if (cmd === 'leave') {
	out.clicked = await h.realClickExpr(`[...document.querySelectorAll('button')].find(b => /^Disconnect$/i.test(b.getAttribute('aria-label') || ''))`);
	await sleep(1500);
	const label = await cdp.eval(`document.querySelector('${MUTE}')?.getAttribute('aria-label')`);
	if (label && /^Unmute/i.test(label)) await h.realClick(MUTE);
	await sleep(400);
	out.mic = await cdp.eval(`document.querySelector('${MUTE}')?.getAttribute('aria-label')`);
}
console.log(JSON.stringify({cmd, ...out}));
await cdp.send('Emulation.clearDeviceMetricsOverride');
process.exit(0);
