// Test classic browser-script globals that cannot yet execute inside the VM.
// The games load several ordered scripts that depend on top-level functions.
// Compare native and protected builds in the same Chrome instance.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const cdp = process.env.ESTROGEN_CDP;
const nativeOrigin = process.env.STOMP_LEGACY_NATIVE_ORIGIN;
const protectedOrigin = process.env.STOMP_LEGACY_PROTECTED_ORIGIN;
if (!cdp || !nativeOrigin || !protectedOrigin) {
	console.log(
		'SKIP STomp legacy games browser test (set ESTROGEN_CDP, STOMP_LEGACY_NATIVE_ORIGIN and STOMP_LEGACY_PROTECTED_ORIGIN)',
	);
	process.exit(0);
}
for (const value of [nativeOrigin, protectedOrigin]) {
	const origin = new URL(value);
	assert.equal(origin.protocol, 'http:');
	assert.ok(
		['127.0.0.1', 'localhost', '[::1]'].includes(origin.hostname),
		'legacy game servers must run locally',
	);
}

const testRepo = resolve(
	process.env.STOMP_TEST_REPO ??
		'target/consumer-integration/stomp-full-vm-repo',
);
const require = createRequire(resolve(testRepo, 'package.json'));
const { chromium } = require('playwright-core');
const browser = await chromium.connectOverCDP(cdp);
const context = await browser.newContext({ serviceWorkers: 'block' });
const results = [];
let failure;

try {
	for (const [kind, origin] of [
		['native', nativeOrigin],
		['protected', protectedOrigin],
	]) {
		const page = await context.newPage();
		const errors = [];
		page.on('pageerror', (error) => errors.push(error.message));
		const gameRoot = '/vibe' + 'os/appfiles/';
		try {
			const response = await page.goto(
				new URL(gameRoot + '2048/index.html', origin).href,
				{ waitUntil: 'load' },
			);
			assert.equal(response?.status(), 200, `${kind}: 2048 must load`);
			await page.waitForFunction(
				() => document.querySelectorAll('.tile-container .tile').length >= 2,
			);
			const before = await page.evaluate(() => ({
				globals: [
					'GameManager',
					'Grid',
					'Tile',
					'KeyboardInputManager',
					'HTMLActuator',
					'LocalStorageManager',
				].map((name) => typeof window[name]),
				tiles: document.querySelectorAll('.tile-container .tile').length,
			}));
			assert.deepEqual(before.globals, Array(6).fill('function'));
			for (const key of ['ArrowLeft', 'ArrowUp', 'ArrowRight', 'ArrowDown']) {
				await page.keyboard.press(key);
				await page.waitForTimeout(110);
			}
			const tileCount = await page.locator('.tile-container .tile').count();
			assert.ok(tileCount >= 3, `${kind}: arrow moves must spawn new tiles`);
			assert.deepEqual(errors, [], `${kind}: 2048 must not throw`);
			await page.goto(new URL(gameRoot + 'tetris/index.html', origin).href, {
				waitUntil: 'load',
			});
			assert.equal(
				await page.evaluate(() => typeof window.Stats),
				'function',
				`${kind}: Tetris Stats must be a page global`,
			);
			await page.keyboard.press('Space');
			await page.waitForFunction(() => window.playing === true);
			assert.equal(
				await page.evaluate(
					() => !!document.getElementById('canvas').getContext('2d'),
				),
				true,
			);
			assert.deepEqual(errors, [], `${kind}: Tetris must not throw`);
			results.push({ kind, tileCount, tetrisPlaying: true });
			console.log(`PASS STomp legacy games: ${kind}`);
		} finally {
			await page.close();
		}
	}
	assert.deepEqual(
		results.map(({ kind, tetrisPlaying }) => ({ kind, tetrisPlaying })),
		[
			{ kind: 'native', tetrisPlaying: true },
			{ kind: 'protected', tetrisPlaying: true },
		],
	);
	console.log('PASS STomp classic global parity: 2048 and Tetris');
} catch (error) {
	failure = error;
	console.error(error);
} finally {
	await context.close();
	// The CDP browser is shared with other test suites.
	process.exit(failure ? 1 : 0);
}
