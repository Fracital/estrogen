// Trace website2's real browser proxy path with one shared CDP browser.
// The test uses a fresh context per engine so service worker state is isolated.
import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const args = Object.fromEntries(
	process.argv.slice(2).map((entry) => {
		const index = entry.indexOf('=');
		assert.ok(
			entry.startsWith('--') && index > 2,
			`invalid argument: ${entry}`,
		);
		return [entry.slice(2, index), entry.slice(index + 1)];
	}),
);
const origin = new URL(args.origin ?? 'http://127.0.0.1:4472');
assert.equal(origin.protocol, 'http:');
assert.ok(['localhost', '127.0.0.1', '[::1]'].includes(origin.hostname));
const cdp = process.env.ESTROGEN_CDP;
assert.ok(cdp, 'set ESTROGEN_CDP to the existing browser debugger');
const require = createRequire(resolve('../website2/package.json'));
const { chromium } = require('playwright-core');
const browser = await chromium.connectOverCDP(cdp);
const timeout = Number(args.timeout ?? 18000);
const engines = (args.engines ?? 'uv,sj').split(',');
assert.ok(engines.every((engine) => ['uv', 'sj'].includes(engine)));
const results = [];
const proxyRoutesModule = args.bridge
	? await import(
			pathToFileURL(
				resolve(
					args['route-source'] ??
						'target/consumer-integration/website2-parity-next/src/lib/proxyRoutes.js',
				),
			).href
		)
	: null;

try {
	for (const engine of engines) {
		const context = await browser.newContext({ serviceWorkers: 'allow' });
		const page = await context.newPage();
		const record = {
			engine,
			origin: origin.href,
			success: false,
			pageErrors: [],
			pageErrorStacks: [],
			consoleErrors: [],
			consoleDetails: [],
			requests: [],
			websockets: [],
			frames: [],
		};
		results.push(record);
		page.on('pageerror', (error) => {
			record.pageErrors.push(error.message);
			record.pageErrorStacks.push(error.stack);
		});
		page.on('console', (message) => {
			if (message.type() === 'error') {
				record.consoleErrors.push(message.text());
				record.consoleDetails.push({
					text: message.text(),
					location: message.location(),
				});
			}
		});
		page.on('response', (response) => {
			const request = response.request();
			const url = response.url();
			if (url.startsWith(origin.origin)) {
				record.requests.push({
					url: new URL(url).pathname,
					status: response.status(),
					type: request.resourceType(),
				});
			}
		});
		page.on('websocket', (socket) => {
			const recordSocket = {
				url: socket.url(),
				sent: 0,
				received: 0,
				errors: [],
			};
			record.websockets.push(recordSocket);
			socket.on('framesent', () => recordSocket.sent++);
			socket.on('framereceived', () => recordSocket.received++);
			socket.on('socketerror', (error) =>
				recordSocket.errors.push(String(error)),
			);
		});
		try {
			const response = await page.goto(new URL('/' + engine, origin).href, {
				waitUntil: 'domcontentloaded',
				timeout: 20000,
			});
			record.status = response?.status();
			await page.waitForFunction(
				() => typeof window.setServiceSrc === 'function',
				{
					timeout: 15000,
				},
			);
			record.before = await page.evaluate(() => ({
				configDirect: typeof window.__uv$config,
				configGlobals: Object.keys(window).filter((key) =>
					key.endsWith('$config'),
				),
				scripts: Array.from(document.scripts, (script) => ({
					src: script.src,
					type: script.type,
				})).filter((script) => script.src),
				serviceWorkerController:
					navigator.serviceWorker.controller?.scriptURL ?? null,
			}));
			if (proxyRoutesModule) {
				const cookies = await context.cookies(origin.href);
				const seed = cookies.find((cookie) => cookie.name === 're')?.value;
				assert.ok(seed, 'proxy seed cookie must exist for a diagnostic bridge');
				const routes = proxyRoutesModule.getProxyRouteMap(seed);
				const aliases = [
					['__uv$config', proxyRoutesModule.proxyUvConfigGlobal(routes)],
					...[
						'$scramjetController',
						'$scramjet',
						'$scramitize',
						'$scramerr',
						'$scramdbg',
						'Ultraviolet',
						'UVServiceWorker',
					].map((name) => [
						name,
						proxyRoutesModule.proxyGlobalIdentifier(routes, name),
					]),
				];
				record.bridge = await page.evaluate((pairs) => {
					const installed = [];
					for (const [original, hashed] of pairs) {
						if (hashed in window) {
							window[original] = window[hashed];
							installed.push([original, hashed]);
						}
					}
					return installed;
				}, aliases);
			}
			try {
				await page.evaluate(() => window.setServiceSrc('https://example.com/'));
			} catch (error) {
				record.navigationError = error.message;
			}
			const end = Date.now() + timeout;
			while (Date.now() < end && !record.success && !record.navigationError) {
				for (const frame of page.frames()) {
					if (frame === page.mainFrame()) continue;
					try {
						const body = await frame
							.locator('body')
							.innerText({ timeout: 350 });
						record.frames = [{ url: frame.url(), body: body.slice(0, 350) }];
						if (
							body.includes('This domain is for use in documentation examples')
						) {
							record.success = true;
							break;
						}
					} catch {}
				}
				if (!record.success) await page.waitForTimeout(250);
			}
			record.after = await page.evaluate(async () => ({
				configDirect: typeof window.__uv$config,
				configGlobals: Object.keys(window).filter((key) =>
					key.endsWith('$config'),
				),
				embed: document.querySelector('#serviceEmbed')?.getAttribute('src'),
				serviceWorkerController:
					navigator.serviceWorker.controller?.scriptURL ?? null,
				registrations: (await navigator.serviceWorker.getRegistrations()).map(
					(registration) => ({
						scope: registration.scope,
						active: registration.active?.scriptURL ?? null,
					}),
				),
			}));
		} catch (error) {
			record.testError = error.message;
		} finally {
			await context.close();
		}
		console.log(
			JSON.stringify(
				{
					...record,
					requests: record.requests.filter((request) => request.status >= 400),
				},
				null,
				2,
			),
		);
	}
} finally {
	if (args.output)
		await writeFile(resolve(args.output), JSON.stringify(results, null, 2));
}

if (results.some((result) => !result.success || result.pageErrors.length)) {
	process.exitCode = 1;
}
process.exit();
