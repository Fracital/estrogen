// Load website2's transformed Ruffle bundle and construct a real browser player.
// The source-built Astro preview must serve the protected dist/client tree.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const cdp = process.env.ESTROGEN_CDP ?? process.env.WEBSITE2_CDP;
assert.ok(cdp, 'set ESTROGEN_CDP to the existing Chromium debugger');
const origin = process.env.WEBSITE2_TEST_URL ?? 'http://127.0.0.1:4452';
const sourceRepo = resolve(process.env.WEBSITE2_TEST_REPO ?? '../website2');
const require = createRequire(resolve(sourceRepo, 'package.json'));
const { chromium } = require('playwright-core');
const browser = await chromium.connectOverCDP(cdp);
const context = await browser.newContext();
let failure;
try {
	const page = await context.newPage();
	const errors = [];
	page.on('pageerror', (error) => errors.push(error.message));
	const response = await page.goto(new URL('/uv', origin).href, {
		waitUntil: 'domcontentloaded',
		timeout: 15000,
	});
	assert.equal(response?.status(), 200);
	await page.addScriptTag({
		url: new URL('/ruffle/ruffle.js', origin).href,
		timeout: 20000,
	});
	const player = await page.evaluate(() => {
		const api = window.RufflePlayer?.newest?.();
		if (!api) return null;
		const instance = api.createPlayer();
		document.body.append(instance);
		return {
			tag: instance.tagName,
			attached: instance.isConnected,
			interfaceType: typeof instance.ruffle,
		};
	});
	assert.deepEqual(player, {
		tag: 'RUFFLE-PLAYER',
		attached: true,
		interfaceType: 'function',
	});
	assert.deepEqual(errors, [], 'VM Ruffle must not throw while initializing');
	console.log(
		'PASS Holy Unblocker VM Ruffle: script, newest(), player and DOM attach',
	);
} catch (error) {
	failure = error;
	console.error(error);
} finally {
	await context.close();
	// This browser session belongs to the existing CDP instance.
	process.exit(failure ? 1 : 0);
}
