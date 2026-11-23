// Compare native SystemYA and Estrogen's isolated output in the same browser.
// The static fixture lacks SystemYA's API and edge proxy backend.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const cdp = process.env.ESTROGEN_CDP;
const nativeOrigin = process.env.SYSTEMYA_NATIVE_ORIGIN;
const protectedOrigin = process.env.SYSTEMYA_PROTECTED_ORIGIN;
assert.ok(cdp, 'ESTROGEN_CDP must point to an existing Chrome debugger');
assert.ok(nativeOrigin, 'SYSTEMYA_NATIVE_ORIGIN is required');
assert.ok(protectedOrigin, 'SYSTEMYA_PROTECTED_ORIGIN is required');

for (const origin of [nativeOrigin, protectedOrigin]) {
	const url = new URL(origin);
	assert.equal(url.protocol, 'http:');
	assert.ok(
		['localhost', '127.0.0.1', '[::1]'].includes(url.hostname),
		'SystemYA browser fixtures must use local origins',
	);
}

const require = createRequire(resolve('../website2/package.json'));
const { chromium } = require('playwright-core');
const browser = await chromium.connectOverCDP(cdp);
const routes = [
	['/', 'home', 0],
	['/?2', 'app', 1],
	['/?9', 'app', 1],
	['/player.html', 'app', 1],
	['/theatre.html', 'theatre', 0],
];

async function testBuild(kind, origin) {
	const context = await browser.newContext({ serviceWorkers: 'block' });
	const page = await context.newPage();
	const errors = [];
	const records = [];
	page.on('pageerror', (error) => errors.push(error.stack ?? error.message));
	try {
		for (const [route, expectedPage, expectedFrames] of routes) {
			const startErrorCount = errors.length;
			const response = await page.goto(new URL(route, origin).href, {
				waitUntil: 'load',
				timeout: 20000,
			});
			await page.waitForTimeout(1300);
			const state = await page.evaluate(() => ({
				title: document.title,
				page: document.querySelector('#root')?.dataset.page,
				rootBytes: document.querySelector('#root')?.innerHTML.length ?? 0,
				iframes: document.querySelectorAll('iframe').length,
			}));
			const record = {
				kind,
				route,
				status: response?.status(),
				...state,
				errors: errors.slice(startErrorCount),
			};
			records.push(record);
			assert.equal(record.status, 200, `${kind} ${route}: HTML`);
			assert.equal(record.page, expectedPage, `${kind} ${route}: route`);
			assert.equal(record.iframes, expectedFrames, `${kind} ${route}: frames`);
			assert.ok(record.rootBytes > 1000, `${kind} ${route}: root must render`);
			assert.deepEqual(
				record.errors,
				[],
				`${kind} ${route}: JavaScript errors`,
			);
		}
		return records;
	} finally {
		await context.close();
	}
}

try {
	const native = await testBuild('native', nativeOrigin);
	const protectedRecords = await testBuild('protected', protectedOrigin);
	assert.deepEqual(
		protectedRecords.map(({ route, page, iframes }) => ({
			route,
			page,
			iframes,
		})),
		native.map(({ route, page, iframes }) => ({ route, page, iframes })),
	);
	console.log(JSON.stringify({ native, protected: protectedRecords }, null, 2));
	console.log(
		'PASS SystemYA static Chrome parity: five routes and no page errors',
	);
} finally {
	// CDP browser belongs to other tests. Close only our own contexts.
	await browser.close();
}
