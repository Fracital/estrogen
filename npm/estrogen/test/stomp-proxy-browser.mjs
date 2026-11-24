// A complete STomp HTTP navigation through a real Wisp relay. The host demo
// must already be running on a loopback port with WISP_ALLOW_LOOPBACK=1.
// This test does not start or change the STomp server or its assets.
//
// Run once with the native serviceWorker.js and once with the VM-transformed
// serviceWorker.js from an isolated STomp demo checkout. Each run uses a new
// browser context and a fresh upstream HTTP fixture on an ephemeral port.
//
// STOMP_TEST_ORIGIN=http://127.0.0.1:8141 STOMP_TEST_REPO=... \
// STOMP_EXPECT_WORKER_SHA256=... STOMP_TEST_SCOPE=/stomp/ \
// ESTROGEN_CDP=http://127.0.0.1:9357 \
// node npm/estrogen/test/stomp-proxy-browser.mjs
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const origin = process.env.STOMP_TEST_ORIGIN;
const cdp = process.env.ESTROGEN_CDP;
if (!origin || !cdp) {
	console.log(
		'SKIP full STomp Wisp test (set STOMP_TEST_ORIGIN and ESTROGEN_CDP)',
	);
	process.exit(0);
}

// The path the demo proxies under. Builds that rename the proxy route set
// STOMP_TEST_SCOPE, for example /d9d402b1/.
const scope = process.env.STOMP_TEST_SCOPE ?? '/stomp/';
const configuredOrigin = new URL(origin);
if (
	configuredOrigin.protocol !== 'http:' ||
	!['127.0.0.1', 'localhost', '[::1]'].includes(configuredOrigin.hostname)
) {
	throw new Error('The STomp Wisp test must use a local HTTP demo origin');
}

const repo = fileURLToPath(new URL('../../../', import.meta.url));
const testRepo = resolve(
	process.env.STOMP_TEST_REPO ?? resolve(repo, '../powerMouse'),
);
const require = createRequire(resolve(testRepo, 'package.json'));
const { chromium } = require('playwright-core');

const requests = [];
const upstream = createServer((request, response) => {
	requests.push(request.url);
	response.setHeader('Cache-Control', 'no-store');
	if (request.url === '/payload') {
		response.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' });
		response.end('wisp-upstream-payload-42');
		return;
	}
	response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
	response.end(`<!doctype html><html lang="en"><head><meta charset="utf-8"><title>STomp Wisp Fixture</title></head><body>
		<h1 id="marker">Wisp real upstream page</h1>
		<script>fetch('/payload').then(r => r.text()).then(t => { window.__wispData = t; }).catch(e => { window.__wispError = String(e); });</script>
	</body></html>`);
});

let context;
let failure;
try {
	await new Promise((ok, fail) => {
		upstream.once('error', fail);
		upstream.listen(0, '127.0.0.1', ok);
	});
	const target = `http://127.0.0.1:${upstream.address().port}/`;
	const workerResponse = await fetch(
		new URL(`${scope}serviceWorker.js`, origin),
	);
	assert.equal(
		workerResponse.status,
		200,
		'the STomp service worker must be served',
	);
	const workerHash = createHash('sha256')
		.update(Buffer.from(await workerResponse.arrayBuffer()))
		.digest('hex');
	if (process.env.STOMP_EXPECT_WORKER_SHA256) {
		assert.equal(
			workerHash,
			process.env.STOMP_EXPECT_WORKER_SHA256,
			'the server must serve the intended native or VM service-worker build',
		);
	}
	const browser = await chromium.connectOverCDP(cdp);
	context = await browser.newContext({ serviceWorkers: 'allow' });
	const page = await context.newPage();
	const exceptions = [];
	const failedRequests = [];
	page.on('pageerror', (error) =>
		exceptions.push((error.stack ?? error.message).slice(0, 5000)),
	);
	page.on('requestfailed', (request) => {
		failedRequests.push({
			url: request.url(),
			reason: request.failure()?.errorText,
		});
	});
	const pageUrl = new URL(origin);
	pageUrl.search = '?wt=0&http3=0&noadblock&notor';
	await page.goto(pageUrl.href, {
		waitUntil: 'domcontentloaded',
		timeout: 30000,
	});
	await page.waitForFunction(
		() =>
			/^(Ready|Error)/.test(
				document.getElementById('logMsg')?.textContent ?? '',
			),
		undefined,
		{ timeout: 45000 },
	);
	const status = await page.locator('#logMsg').textContent();
	assert.match(status ?? '', /^Ready/, 'STomp controller must initialize');
	await page.evaluate((url) => {
		const form = document.getElementById('mainForm');
		form.url.value = url;
		form.requestSubmit();
	}, target);
	let frameResult;
	let frameUrl;
	for (let attempt = 0; attempt < 120; attempt++) {
		for (const frame of page.frames()) {
			if (!frame.url().includes(scope)) continue;
			try {
				const result = await frame.evaluate(() => ({
					title: document.title,
					marker: document.getElementById('marker')?.textContent,
					data: window.__wispData,
					error: window.__wispError,
				}));
				if (result.marker === 'Wisp real upstream page') {
					frameUrl = frame.url();
					frameResult = result;
				}
			} catch {
				// The frame may be navigating while the worker rewrites its response.
			}
		}
		if (frameResult?.data) break;
		if (frameResult?.error) throw new Error(frameResult.error);
		await delay(150);
	}
	if (!frameResult) {
		const pageState = await page.evaluate(() => ({
			status: document.getElementById('logMsg')?.textContent,
			url: location.href,
			text: document.body?.innerText?.slice(0, 900),
		}));
		const frameStates = await Promise.all(
			page.frames().map(async (frame) => {
				try {
					return {
						url: frame.url(),
						text: (
							await frame.locator('body').innerText({ timeout: 1000 })
						).slice(0, 400),
					};
				} catch (error) {
					return { url: frame.url(), error: String(error).slice(0, 120) };
				}
			}),
		);
		console.error(
			'STomp navigation diagnostics:',
			JSON.stringify(
				{ pageState, frameStates, exceptions, failedRequests, requests },
				null,
				2,
			),
		);
	}
	assert.ok(frameResult, 'the upstream page must appear in the STomp frame');
	assert.equal(frameResult.title, 'STomp Wisp Fixture');
	assert.equal(frameResult.data, 'wisp-upstream-payload-42');
	assert.ok(
		frameUrl.includes(scope),
		'navigation must use the proxied worker route',
	);
	assert.ok(
		requests.includes('/'),
		'the Wisp relay must request upstream HTML',
	);
	assert.ok(
		requests.includes('/payload'),
		'the Wisp relay must request the page fetch',
	);
	const workers = await page.evaluate(async () =>
		(await navigator.serviceWorker.getRegistrations()).map((registration) => ({
			scope: registration.scope,
			active: registration.active?.scriptURL,
			state: registration.active?.state,
		})),
	);
	assert.ok(
		workers.some(
			(worker) =>
				worker.active?.endsWith(`${scope}serviceWorker.js`) &&
				worker.state === 'activated',
		),
		'powerMouse service worker must activate',
	);
	assert.deepEqual(exceptions, [], 'no uncaught page errors');
	assert.deepEqual(failedRequests, [], 'no failed browser requests');
	console.log(
		'PASS STomp Wisp: real proxied HTML and follow-up fetch through service worker',
	);
	console.log('serviceWorker SHA256:', workerHash);
	console.log('proxied route:', new URL(frameUrl).pathname);
} catch (error) {
	failure = error;
	console.error(error);
} finally {
	if (context) await context.close().catch(() => {});
	upstream.closeAllConnections();
	await new Promise((resolve) => upstream.close(resolve));
	// The CDP browser belongs to the user and must stay open.
	process.exit(failure ? 1 : 0);
}
