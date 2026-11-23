// Exercise a real proxied upstream navigation from the website2 UI, not just
// Astro text, link and key-rotation behavior. Requires the full local Node
// server (which hosts Wisp), not astro preview.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const cdp = process.env.ESTROGEN_CDP;
assert.ok(cdp, 'set ESTROGEN_CDP to an existing browser debugger');
const origin = new URL(
	process.env.WEBSITE2_TEST_URL ?? 'http://127.0.0.1:4460',
);
assert.equal(origin.protocol, 'http:');
assert.ok(['localhost', '127.0.0.1', '[::1]'].includes(origin.hostname));
const require = createRequire(resolve('../website2/package.json'));
const { chromium } = require('playwright-core');
const browser = await chromium.connectOverCDP(cdp);
const context = await browser.newContext({ serviceWorkers: 'allow' });
let failure;
try {
	for (const engine of ['uv', 'sj']) {
		const page = await context.newPage();
		const pageErrors = [];
		page.on('pageerror', (err) =>
			pageErrors.push((err.stack ?? err.message).slice(0, 1500)),
		);
		page.setDefaultTimeout(15000);
		const response = await page.goto(new URL('/' + engine, origin).href, {
			waitUntil: 'domcontentloaded',
			timeout: 20000,
		});
		assert.equal(response?.status(), 200, 'proxy page renders');
		await page.waitForFunction(
			() => typeof window.setServiceSrc === 'function',
			{
				timeout: 25000,
			},
		);
		await page.evaluate(() => window.setServiceSrc('https://example.com/'));
		let success = false;
		let finalUrl = '';
		let snippet = '';
		for (let i = 0; i < 70; i++) {
			for (const frame of page.frames()) {
				if (frame === page.mainFrame()) continue;
				try {
					const title = await frame.title();
					const text = await frame.locator('body').innerText({ timeout: 250 });
					finalUrl = frame.url();
					snippet = text.slice(0, 200);
					if (
						frame.url().startsWith(origin.href) &&
						text.includes('This domain is for use in documentation examples')
					) {
						success = true;
						break;
					}
				} catch {}
			}
			if (success) break;
			await page.waitForTimeout(300);
		}
		if (!success) {
			const summary = await page.evaluate(() => ({
				status: document.body?.innerText?.slice(0, 500),
				embed: document.querySelector('#serviceEmbed')?.getAttribute('src'),
				engine: document
					.querySelector('#omnibox')
					?.getAttribute('data-proxy-engine'),
			}));
			console.error(
				'PROXY DIAGNOSTIC',
				JSON.stringify({ engine, summary, finalUrl, snippet, pageErrors }),
			);
		}
		assert.ok(success, engine + ' must render upstream Example Domain');
		assert.deepEqual(
			pageErrors,
			[],
			engine + ' must not throw uncaught errors',
		);
		console.log(
			'PASS website2 ' +
				engine +
				': real upstream Example Domain proxied from UI',
		);
		await page.close();
	}
} catch (error) {
	failure = error;
	console.error(error);
} finally {
	await context.close();
	process.exit(failure ? 1 : 0);
}
