// Browser check for an isolated Fracital protected build and a real decoy
// Astro build. Does not start a browser or change either consumer checkout.
//
// FRACITAL_TEST_ROOT=target/consumer-integration/fracital
// FRACITAL_TEST_URL=http://127.0.0.1:8137
// FRACITAL_TEST_HOST=catamounthealth.org
// ESTROGEN_CDP=http://127.0.0.1:9357 node npm/estrogen/test/consumer-fracital-browser.mjs
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const root = resolve(
	process.env.FRACITAL_TEST_ROOT ?? 'target/consumer-integration/fracital',
);
const base = process.env.FRACITAL_TEST_URL ?? 'http://127.0.0.1:8137';
const host = process.env.FRACITAL_TEST_HOST ?? 'catamounthealth.org';
const cloaksDir = resolve(
	process.env.FRACITAL_TEST_CLOAKS_DIR ??
		'target/consumer-integration/cloaks-fracital',
);
if (!/^[a-z0-9-]+(?:\.[a-z0-9-]+)+$/.test(host)) {
	throw new Error('Invalid decoy host for local browser test');
}
const expectedSourceHtml = readFileSync(
	resolve(cloaksDir, host, 'dist/index.html'),
	'utf8',
);
const cdp = process.env.ESTROGEN_CDP;
if (!cdp) {
	console.log('SKIP Fracital decoy browser: supply ESTROGEN_CDP');
	process.exit(0);
}

const configuredBase = new URL(base);
if (
	configuredBase.protocol !== 'http:' ||
	!['127.0.0.1', 'localhost', '[::1]'].includes(configuredBase.hostname)
) {
	throw new Error('The Fracital test must run against a local HTTP server');
}

const require = createRequire(resolve(root, 'package.json'));
const { chromium } = require('playwright-core');
const browser = await chromium.connectOverCDP(cdp);
let context;
let directContext;
let failure;
try {
	context = await browser.newContext({
		extraHTTPHeaders: { 'x-forwarded-host': host },
		serviceWorkers: 'allow',
	});
	await context.addInitScript(() => {
		window.__testClosedRoots = new WeakMap();
		const attach = Element.prototype.attachShadow;
		Element.prototype.attachShadow = function (options) {
			const root = attach.call(this, options);
			window.__testClosedRoots.set(this, root);
			return root;
		};
	});
	const page = await context.newPage();
	const errors = [];
	const requestPaths = [];
	const failedRequests = [];
	page.on('pageerror', (error) => errors.push(error.message));
	page.on('requestfailed', (request) =>
		failedRequests.push({
			url: request.url(),
			reason: request.failure()?.errorText,
		}),
	);
	page.on('request', (request) => {
		if (request.url().startsWith(base))
			requestPaths.push(new URL(request.url()).pathname);
	});
	const response = await page.goto(base + '/', {
		waitUntil: 'load',
		timeout: 30000,
	});
	assert.equal(response?.status(), 200);
	const before = await page.evaluate(() => ({
		title: document.title,
		body: document.body.textContent || '',
		appPresent: !!document.getElementById('__frx_host__'),
		configPresent: typeof window.__FRX_CFG__ !== 'undefined',
	}));
	const expectedTitle = await page.evaluate(
		(html) => new DOMParser().parseFromString(html, 'text/html').title,
		expectedSourceHtml,
	);
	assert.equal(
		before.title,
		expectedTitle,
		'decoy page must keep its built source title',
	);
	assert.equal(before.appPresent, false);
	assert.equal(before.configPresent, false);
	assert.equal(before.body.includes('Fracital'), false);
	const token = (kind) =>
		createHash('sha256').update(`${host}:${kind}`).digest('hex').slice(0, 8);
	const theme = /health|care|well|life/i.test(host)
		? 'analytics'
		: /learn|study|academy|college/i.test(host)
			? 'insights'
			: 'metrics';
	const loaderPath = `/${theme}/t${token('l')}.js`;
	const appPath = `/assets/a${token('a')}.html`;
	assert.ok(
		requestPaths.includes(loaderPath),
		'decoy should request only its domain-specific loader',
	);
	assert.equal(
		requestPaths.includes(appPath),
		false,
		'decoy must not request app before Ctrl+E',
	);
	await page.keyboard.press('Control+KeyE');
	await page.waitForFunction(
		() =>
			!!document.getElementById('__frx_host__') &&
			typeof window.scramjetReady !== 'undefined' &&
			typeof window.__FRX_CFG__ !== 'undefined',
		undefined,
		{ timeout: 25000 },
	);
	// The app sets its own title some time after Ctrl+E (0.2 to 3 s after the
	// ready signal on a loaded host) and the uncloak script puts the decoy
	// title back every 500 ms, so a single read races them. Waiting only for
	// the decoy title returned at once while the app had not yet set its own
	// (bug 10). Wait for the app's title first; if it never shows, the app set
	// it before the ready signal and the uncloak already restored it. Then
	// wait for the decoy title, which fails the test if it never comes back.
	await page
		.waitForFunction((title) => document.title !== title, before.title, {
			polling: 50,
			timeout: 8000,
		})
		.catch(() => {});
	await page
		.waitForFunction((title) => document.title === title, before.title, {
			polling: 50,
			timeout: 5000,
		})
		.catch(() => {});
	const after = await page.evaluate(() => {
		const appHost = document.getElementById('__frx_host__');
		const shadow = window.__testClosedRoots?.get(appHost);
		return {
			title: document.title,
			appPresent: !!appHost,
			closed: appHost?.shadowRoot === null,
			shadowAppPresent: !!shadow?.querySelector('#root'),
			shadowTextSize: (shadow?.textContent || '').length,
			appCodeRan: typeof window.scramjetReady !== 'undefined',
			configPresent: typeof window.__FRX_CFG__ !== 'undefined',
			handoffConsumed: !globalThis.__frx_sr__,
		};
	});
	assert.equal(after.title, before.title, 'uncloak must keep the decoy title');
	assert.ok(after.appPresent);
	assert.equal(after.closed, true);
	assert.equal(after.shadowAppPresent, true);
	assert.ok(
		after.shadowTextSize > 200,
		'closed root should contain app content',
	);
	assert.equal(after.appCodeRan, true);
	assert.equal(after.configPresent, true);
	assert.equal(after.handoffConsumed, true);
	assert.ok(
		requestPaths.includes(appPath),
		'uncloak must use per-host app URL',
	);
	const unexpectedErrors = errors.filter(
		(error) => error !== 'Failed to fetch',
	);
	const sameOriginFailures = failedRequests.filter(
		(entry) => new URL(entry.url).origin === new URL(base).origin,
	);
	if (failedRequests.length || errors.length) {
		console.log('Page exceptions:', errors);
		console.log('Failed requests:', failedRequests.slice(0, 10));
	}
	assert.deepEqual(
		sameOriginFailures,
		[],
		'protected app assets must not fail to load',
	);
	assert.deepEqual(
		unexpectedErrors,
		[],
		'no unexpected page exceptions in the protected app',
	);
	console.log(
		`PASS Fracital: ${host} decoy stays isolated until Ctrl+E, protected app boots in closed root`,
	);
	console.log('Validated paths:', loaderPath, appPath);

	// The direct host must still serve the real app without a decoy page.
	// Use another isolated context to keep forwarded-host routing and service
	// worker state independent of the Catamount test.
	directContext = await browser.newContext({
		extraHTTPHeaders: { 'x-forwarded-host': 'fracital.dev' },
		serviceWorkers: 'allow',
	});
	await directContext.addInitScript(() => {
		Object.defineProperty(navigator, 'webdriver', {
			get: () => false,
			configurable: true,
		});
	});
	const directPage = await directContext.newPage();
	const directErrors = [];
	directPage.on('pageerror', (error) => directErrors.push(error.message));
	const directResponse = await directPage.goto(base + '/', {
		waitUntil: 'load',
		timeout: 30000,
	});
	assert.equal(directResponse?.status(), 200);
	await directPage.waitForFunction(
		() =>
			document.querySelectorAll('.obfuscated-text').length > 0 &&
			document.querySelector('#root')?.innerHTML.length > 2000,
		undefined,
		{ timeout: 20000 },
	);
	const direct = await directPage.evaluate(() => {
		const nativeLink = document.querySelector('a.holy-link');
		return {
			title: document.title,
			rootSize: document.querySelector('#root')?.innerHTML.length,
			cloakedHosts: document.querySelectorAll('.obfuscated-text').length,
			nativeLink: !!nativeLink,
			configPresent: typeof window.__FRX_CFG__ !== 'undefined',
		};
	});
	assert.equal(direct.title, 'Fracital');
	assert.ok(direct.rootSize > 2000);
	assert.ok(direct.cloakedHosts > 0);
	assert.equal(direct.nativeLink, true);
	assert.equal(direct.configPresent, true);
	const nativeLink = directPage.locator('a.holy-link').first();
	await directPage.mouse.move(0, 0);
	const hiddenHref = await nativeLink.getAttribute('href');
	await nativeLink.hover();
	await nativeLink.evaluate((link) =>
		link.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })),
	);
	const revealedHref = await nativeLink.getAttribute('href');
	await directPage.mouse.move(0, 0);
	const hiddenAfterLeave = await nativeLink.getAttribute('href');
	assert.equal(hiddenHref, '#');
	assert.notEqual(revealedHref, '#');
	assert.equal(hiddenAfterLeave, '#');
	const directSession = await directContext.newCDPSession(directPage);
	const accessibility = await directSession.send('Accessibility.getFullAXTree');
	assert.ok(
		accessibility.nodes.some(
			(node) =>
				!node.ignored && String(node.name?.value ?? '').includes('Fracital'),
		),
		'decrypted direct-host text must reach the accessibility tree',
	);
	assert.deepEqual(directErrors, [], 'direct host must not throw page errors');
	console.log(
		'PASS Fracital: direct host loads native cloak hosts and accessible text, and reveals links on interaction',
	);
} catch (error) {
	failure = error;
	console.error(error);
} finally {
	if (directContext)
		await directContext
			.close()
			.catch((error) => console.error('direct context close:', error));
	if (context)
		await context
			.close()
			.catch((error) => console.error('context close:', error));
	// A connected CDP browser is shared. Exit the test process rather than
	// invoking browser.close(), which may terminate the host browser.
	process.exit(failure ? 1 : 0);
}
