// Run a protected Fracital distribution through its real local Node/Wisp backend.
// This covers proxy data-plane navigation, not only app hydration or WS upgrade.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const origin = process.env.FRACITAL_PROXY_ORIGIN;
const cdp = process.env.ESTROGEN_CDP;
assert.ok(origin, 'FRACITAL_PROXY_ORIGIN must point to the local Node backend');
assert.ok(cdp, 'ESTROGEN_CDP must point to the existing Chrome debugger');
const base = new URL(origin);
assert.equal(base.protocol, 'http:');
assert.ok(
	['127.0.0.1', 'localhost', '[::1]'].includes(base.hostname),
	'proxy test backend must run locally',
);

const fixture = resolve(
	process.env.FRACITAL_TEST_REPO ??
		'target/consumer-integration/fracital-full-vm/legacy-site',
);
const require = createRequire(resolve(fixture, 'package.json'));
const { chromium } = require('playwright-core');
const browser = await chromium.connectOverCDP(cdp);
const results = [];

async function checkEngine(engine) {
	const context = await browser.newContext({ serviceWorkers: 'allow' });
	const page = await context.newPage();
	const errors = [];
	const sockets = [];
	page.on('pageerror', (error) => errors.push(error.stack ?? error.message));
	page.on('websocket', (socket) => {
		const record = { url: socket.url(), sent: 0, received: 0, errors: [] };
		sockets.push(record);
		socket.on('framesent', () => record.sent++);
		socket.on('framereceived', () => record.received++);
		socket.on('socketerror', (error) => record.errors.push(String(error)));
	});
	try {
		const response = await page.goto(base.href, {
			waitUntil: 'domcontentloaded',
			timeout: 30000,
		});
		assert.equal(response?.status(), 200, 'Fracital index must load');
		await page.waitForFunction(() => Boolean(window.fr?.fs?.promises), null, {
			timeout: 15000,
		});
		await page.waitForFunction(
			async () => {
				try {
					await window.fr.fs.promises.readFile('/settings.json', 'utf8');
					return true;
				} catch {
					return false;
				}
			},
			null,
			{ timeout: 20000, polling: 250 },
		);
		await page.waitForTimeout(2500);
		const configured = await page.evaluate(async (selected) => {
			const file = '/settings.json';
			const current = JSON.parse(
				await window.fr.fs.promises.readFile(file, 'utf8'),
			);
			current.proxy = selected;
			await window.fr.fs.promises.writeFile(
				file,
				JSON.stringify(current),
				'utf8',
			);
			return JSON.parse(await window.fr.fs.promises.readFile(file, 'utf8'))
				.proxy;
		}, engine);
		assert.equal(configured, engine, 'Filer must persist proxy setting');
		await page.reload({ waitUntil: 'domcontentloaded' });
		const input = page.locator(
			'input[aria-label="Search or type a web address"]',
		);
		await input.waitFor({ timeout: 15000 });
		await input.fill('https://example.com/');
		await input.press('Enter');

		const proxyPath = engine === 'uv' ? '/~/v/' : '/~/sj/';
		let proxied = null;
		const deadline = Date.now() + 25000;
		while (Date.now() < deadline) {
			const candidate = page
				.frames()
				.find((frame) => frame.url().startsWith(base.origin + proxyPath));
			if (candidate) {
				const text = await candidate
					.locator('body')
					.innerText({ timeout: 1500 })
					.catch(() => '');
				if (text.includes('documentation examples')) {
					proxied = { url: candidate.url(), text: text.slice(0, 230) };
					break;
				}
			}
			await page.waitForTimeout(350);
		}
		assert.ok(proxied, `${engine}: Example Domain must render inside proxy`);
		const relay = sockets.find((socket) => socket.url.startsWith('ws:'));
		assert.ok(relay, `${engine}: Wisp websocket must open`);
		assert.ok(relay.sent > 0 && relay.received > 0, `${engine}: Wisp data`);
		assert.deepEqual(relay.errors, [], `${engine}: Wisp socket errors`);
		assert.deepEqual(errors, [], `${engine}: JavaScript errors`);
		const serviceWorker = await page.evaluate(
			() => navigator.serviceWorker.controller?.scriptURL ?? null,
		);
		assert.ok(serviceWorker?.endsWith('/sw.js'), `${engine}: active worker`);
		const record = { engine, proxied, serviceWorker, relay, errors };
		results.push(record);
		console.log(`PASS Fracital ${engine}: Example Domain over Wisp`);
	} finally {
		await context.close();
	}
}

try {
	for (const engine of ['sj', 'uv']) await checkEngine(engine);
	console.log(JSON.stringify(results, null, 2));
} finally {
	// Disconnect from shared CDP without closing the browser process.
	await browser.close();
}
