// Cold page load cost of the estrogen VM build against the native build.
//
// Each load runs in a new browser context on the shared CDP Chromium, with the
// HTTP cache disabled, so every script is fetched and compiled from scratch.
// Native and VM loads alternate to spread machine noise over both.
//
// Serve a native build (astro build alone) and an estrogen build (npm run
// build) of website2 on two loopback ports, then:
//
//   ESTROGEN_CDP=http://127.0.0.1:9357 node bench/website2-load.mjs \
//     --native=http://127.0.0.1:4831 --vm=http://127.0.0.1:4830 \
//     [--app=../website2] [--runs=5] [--output=load-metrics.json]
//
// --app is a website2 checkout with playwright-core installed; the default is
// the current directory.
//
// Scenarios:
//   home   GET /, wait for load and 1.5 s of network quiet.
//   proxy  GET /uv, call setServiceSrc('https://example.com/'), wait until the
//          proxied frame shows Example Domain, then 1 s of network quiet.
//
// Performance.getMetrics reads the page target, which covers the main frame
// and same-origin iframes (the proxied frame). The service worker runs in its
// own target and its script time is not in ScriptDuration; it shows up in
// proxyReadyMs. JS bytes count every script response the context saw, worker
// and service worker fetches included, as encoded body plus headers.
import assert from 'node:assert/strict';
import { writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const args = Object.fromEntries(
	process.argv.slice(2).map((arg) => {
		const i = arg.indexOf('=');
		assert.ok(arg.startsWith('--') && i > 2, `invalid argument: ${arg}`);
		return [arg.slice(2, i), arg.slice(i + 1)];
	}),
);
const cdp = process.env.ESTROGEN_CDP;
assert.ok(cdp, 'set ESTROGEN_CDP to the shared browser debugger');
const targets = { native: args.native, vm: args.vm };
assert.ok(targets.native && targets.vm, '--native and --vm origins required');
for (const origin of Object.values(targets))
	assert.equal(new URL(origin).hostname, '127.0.0.1');
const runs = Number(args.runs ?? 5);
const scenarios = (args.scenarios ?? 'home,proxy').split(',');
const require = createRequire(resolve(args.app ?? '.', 'package.json'));
const { chromium } = require('playwright-core');

const isJs = (response) => {
	const type = response.headers()['content-type'] ?? '';
	return (
		/javascript|ecmascript/.test(type) ||
		/\.m?js(?:$|\?)/.test(new URL(response.url()).pathname)
	);
};

async function quiet(page, inflight, ms, limit) {
	const end = Date.now() + limit;
	let since = Date.now();
	while (Date.now() < end) {
		if (inflight.size) since = Date.now();
		else if (Date.now() - since >= ms) return;
		await page.waitForTimeout(100);
	}
}

async function load(browser, kind, scenario) {
	const origin = targets[kind];
	const context = await browser.newContext({ serviceWorkers: 'allow' });
	const record = {
		kind,
		scenario,
		jsResponses: 0,
		jsBytes: 0,
		jsBodyBytes: 0,
		serviceWorkerJsResponses: 0,
		pageErrors: [],
		consoleErrors: [],
	};
	const inflight = new Set();
	const sized = [];
	context.on('request', (request) => inflight.add(request));
	context.on('requestfailed', (request) => inflight.delete(request));
	context.on('requestfinished', (request) => {
		inflight.delete(request);
		sized.push(
			(async () => {
				const response = await request.response();
				if (!response || !isJs(response)) return;
				const sizes = await request.sizes();
				record.jsResponses += 1;
				record.jsBodyBytes += sizes.responseBodySize;
				record.jsBytes += sizes.responseBodySize + sizes.responseHeadersSize;
				if (request.serviceWorker()) record.serviceWorkerJsResponses += 1;
			})().catch(() => {}),
		);
	});
	try {
		const page = await context.newPage();
		page.on('pageerror', (error) => record.pageErrors.push(error.message));
		page.on('console', (message) => {
			if (message.type() === 'error') record.consoleErrors.push(message.text());
		});
		const session = await context.newCDPSession(page);
		await session.send('Network.enable');
		await session.send('Network.setCacheDisabled', { cacheDisabled: true });
		await session.send('Performance.enable', { timeDomain: 'timeTicks' });
		const path = scenario === 'home' ? '/' : '/uv';
		const started = Date.now();
		const response = await page.goto(new URL(path, origin).href, {
			waitUntil: 'load',
			timeout: 30000,
		});
		record.status = response?.status();
		if (scenario === 'home') {
			await quiet(page, inflight, 1500, 15000);
		} else {
			await page.waitForFunction(
				() => typeof window.setServiceSrc === 'function',
				null,
				{ timeout: 25000 },
			);
			const requested = Date.now();
			await page.evaluate(() => window.setServiceSrc('https://example.com/'));
			let frame;
			const end = Date.now() + 30000;
			while (!frame && Date.now() < end) {
				for (const candidate of page.frames()) {
					if (candidate === page.mainFrame()) continue;
					const text = await candidate
						.evaluate(() => document.body?.innerText ?? '')
						.catch(() => '');
					if (text.includes('This domain is for use in documentation')) {
						frame = candidate;
						break;
					}
				}
				if (!frame) await page.waitForTimeout(50);
			}
			assert.ok(frame, `${kind}: proxied Example Domain never rendered`);
			record.proxyReadyMs = Date.now() - requested;
			record.proxyFrameUrl = frame.url();
			await quiet(page, inflight, 1000, 15000);
		}
		record.wallMs = Date.now() - started;
		const { metrics } = await session.send('Performance.getMetrics');
		const metric = Object.fromEntries(metrics.map((m) => [m.name, m.value]));
		record.scriptDurationMs = metric.ScriptDuration * 1000;
		record.taskDurationMs = metric.TaskDuration * 1000;
		record.jsHeapUsedBytes = metric.JSHeapUsedSize;
		Object.assign(
			record,
			await page.evaluate(() => {
				const [nav] = performance.getEntriesByType('navigation');
				return {
					domContentLoadedMs: nav.domContentLoadedEventEnd,
					loadMs: nav.loadEventEnd,
				};
			}),
		);
		await Promise.all(sized);
	} finally {
		await context.close();
	}
	return record;
}

const median = (values) => {
	const sorted = [...values].sort((a, b) => a - b);
	const mid = sorted.length >> 1;
	return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
};
const fields = [
	'scriptDurationMs',
	'taskDurationMs',
	'jsHeapUsedBytes',
	'domContentLoadedMs',
	'loadMs',
	'jsBytes',
	'jsBodyBytes',
	'jsResponses',
	'proxyReadyMs',
];

const browser = await chromium.connectOverCDP(cdp);
const loads = [];
try {
	for (const scenario of scenarios) {
		// One warm-up per server, discarded, so server start-up work and the
		// native server's first per-request templating are not in run 1.
		for (const kind of ['native', 'vm']) await load(browser, kind, scenario);
		for (let i = 0; i < runs; i++) {
			for (const kind of i % 2 ? ['vm', 'native'] : ['native', 'vm']) {
				const record = await load(browser, kind, scenario);
				record.run = i + 1;
				loads.push(record);
				console.error(
					`${scenario} ${kind} #${i + 1}: script ${record.scriptDurationMs.toFixed(0)} ms, ` +
						`task ${record.taskDurationMs.toFixed(0)} ms, load ${record.loadMs.toFixed(0)} ms` +
						(record.proxyReadyMs ? `, proxy ${record.proxyReadyMs} ms` : ''),
				);
			}
		}
	}
} finally {
	// Disconnects only; the shared browser keeps running.
	await browser.close();
}

const medians = {};
for (const scenario of scenarios) {
	medians[scenario] = {};
	for (const field of fields) {
		const value = (kind) => {
			const values = loads
				.filter((l) => l.scenario === scenario && l.kind === kind)
				.map((l) => l[field])
				.filter((v) => typeof v === 'number');
			return values.length ? median(values) : undefined;
		};
		const native = value('native');
		const vm = value('vm');
		if (native === undefined) continue;
		medians[scenario][field] = {
			native,
			vm,
			ratio: native ? Number((vm / native).toFixed(3)) : null,
		};
	}
}
const report = {
	cdp,
	targets,
	runs,
	date: new Date().toISOString(),
	medians,
	errors: loads
		.filter((l) => l.pageErrors.length || l.consoleErrors.length)
		.map(({ kind, scenario, run, pageErrors, consoleErrors }) => ({
			kind,
			scenario,
			run,
			pageErrors,
			consoleErrors,
		})),
	loads,
};
if (args.output)
	writeFileSync(resolve(args.output), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ medians, errors: report.errors }, null, 2));
