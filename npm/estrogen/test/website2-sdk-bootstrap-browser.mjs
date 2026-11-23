import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const fixture = resolve(
	process.env.WEBSITE2_SDK_FIXTURE ??
		'target/consumer-integration/website2-vendor-audit-sdk',
);
const require = createRequire(
	resolve(
		process.env.WEBSITE2_TEST_REPO ??
			'target/consumer-integration/website2-parity-next',
		'package.json',
	),
);
const { chromium } = require('playwright-core');
const original = readFileSync(
	resolve(fixture, 'sdk/dist/browser/index.js'),
	'utf8',
);
const protectedVm = readFileSync(
	resolve(fixture, 'estrogen-vm/index.js'),
	'utf8',
);
assert.ok(protectedVm.includes('JSON.parse('), 'VM bytecode required');
const routes = {
	queryPath: '/cdn/query',
	gamePath: '/cdn/game',
	playPath: '/cdn/play',
	webretroPath: '/cdn/webretro',
	assetPrefix: '/cdn/asset/',
	imagePrefix: '/cdn/image/',
};
const categories = [{ id: 'arcade', name: 'Arcade' }];
const types = ['embed', 'flash'];
const mapping = {
	__HU_ROUTES__: routes,
	__HU_CATEGORIES__: categories,
	__HU_TYPES__: types,
};
const nativeSource = Object.entries(mapping).reduce(
	(text, [name, value]) => text.replaceAll(name, JSON.stringify(value)),
	original,
);
const vmPrelude = `Object.assign(globalThis, ${JSON.stringify(mapping)});`;
const cdp = process.env.ESTROGEN_CDP;
assert.ok(cdp, 'ESTROGEN_CDP must point to an existing shared Chrome debugger');
const browser = await chromium.connectOverCDP(cdp);

async function scenario(kind) {
	const requests = [];
	const server = createServer(async (req, res) => {
		const url = new URL(req.url, `http://${req.headers.host}`);
		if (url.pathname === '/') {
			res.setHeader('content-type', 'text/html; charset=utf-8');
			res.end(
				`<!doctype html><title>HU ${kind}</title>${kind === 'vm' ? `<script>${vmPrelude}</script>` : ''}<script src="/cdn/index.js"></script>`,
			);
			return;
		}
		if (url.pathname === '/cdn/index.js') {
			res.setHeader('content-type', 'application/javascript; charset=utf-8');
			res.end(kind === 'vm' ? protectedVm : nativeSource);
			return;
		}
		let body = '';
		for await (const part of req) body += part;
		requests.push({
			path: url.pathname,
			query: url.search,
			method: req.method,
			body,
		});
		res.setHeader('content-type', 'application/json; charset=utf-8');
		if (url.pathname === routes.queryPath) {
			res.end(
				JSON.stringify({
					entries: [{ id: 'game-1', name: 'Game 1' }],
					total: 1,
				}),
			);
			return;
		}
		if (url.pathname === routes.gamePath) {
			res.end(
				JSON.stringify({
					id: 'game-1',
					name: 'Game 1',
					type: 'embed',
					src: './games/game-1/',
				}),
			);
			return;
		}
		res.end('{}');
	});
	await new Promise((resolve, reject) =>
		server.listen(0, '127.0.0.1', (error) =>
			error ? reject(error) : resolve(),
		),
	);
	const origin = `http://127.0.0.1:${server.address().port}`;
	const context = await browser.newContext({ serviceWorkers: 'block' });
	const page = await context.newPage();
	const errors = [];
	page.on('pageerror', (error) => errors.push(error.stack || error.message));
	try {
		const response = await page.goto(origin, { waitUntil: 'load' });
		assert.equal(response.status(), 200);
		await page.waitForFunction(() => Boolean(window.HU), null, {
			timeout: 12000,
		});
		const result = await page.evaluate(async () => {
			const games = await window.HU.query({ q: 'test string' });
			const game = await window.HU.getGame('game-1');
			return {
				type: typeof window.HU,
				methods: Object.keys(window.HU).sort(),
				categories: window.HU.categories,
				types: window.HU.types,
				frozenCategories: Object.isFrozen(window.HU.categories),
				games,
				game: { id: game.id, name: game.name, launchType: game.launch.type },
				imagePath: new URL(window.HU.getImageUrl('game-1')).pathname,
			};
		});
		assert.deepEqual(errors, [], `${kind}: uncaught errors`);
		return { kind, result, requests, errors };
	} finally {
		await context.close();
		await new Promise((resolve) => server.close(resolve));
	}
}

try {
	const native = await scenario('native');
	const vm = await scenario('vm');
	assert.deepEqual(vm.result, native.result);
	assert.deepEqual(vm.requests, native.requests);
	writeFileSync(
		resolve(fixture, 'bootstrap-chrome-parity.json'),
		JSON.stringify({ native, vm }, null, 2),
	);
	console.log(
		'PASS Holy Unblocker browser SDK VM bootstrap: native/VM metadata, HTTP catalog and game lookup parity',
	);
} finally {
	await browser.close();
}
