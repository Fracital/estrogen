// Ordered classic-script global tests for the pinned STomp 2048/Tetris fixture.
// The browser half uses the shared CDP session with fresh contexts only.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { createContext, runInContext } from 'node:vm';

const fixture = resolve('target/consumer-integration/stomp-classic-globals');
const source = resolve('target/consumer-integration/powermouse/dist');
const candidate = resolve(fixture, 'serve/candidate');
const names = [
	['keyboard_input_manager.js', 'KeyboardInputManager'],
	['html_actuator.js', 'HTMLActuator'],
	['grid.js', 'Grid'],
	['tile.js', 'Tile'],
	['local_storage_manager.js', 'LocalStorageManager'],
	['game_manager.js', 'GameManager'],
];

function sameJson(actual, expected, label) {
	assert.deepEqual(
		JSON.parse(JSON.stringify(actual)),
		JSON.parse(JSON.stringify(expected)),
		label,
	);
}

function inspectBindings(context, loaded) {
	return runInContext(
		`[${loaded.map((name) => JSON.stringify(name)).join(',')}].map(name => {
			const fn = globalThis[name];
			const desc = Object.getOwnPropertyDescriptor(globalThis, name);
			return {name, type: typeof fn, functionName: fn?.name,
				prototype: typeof fn?.prototype,
				descriptor: {configurable:desc.configurable,writable:desc.writable,
					enumerable:desc.enumerable}};
		})`,
		context,
		{ timeout: 10000 },
	);
}

function runOrdered(root) {
	const context = createContext({ atob, btoa, Uint8Array, TextDecoder });
	runInContext('globalThis.window = globalThis;', context);
	const observations = [];
	const loaded = [];
	for (const [file, name] of names) {
		const code = readFileSync(
			resolve(root, 'vibeos/appfiles/2048/js', file),
			'utf8',
		);
		runInContext(code, context, { timeout: 12000, filename: file });
		loaded.push(name);
		observations.push(inspectBindings(context, loaded));
	}
	const constructorBehavior = runInContext(
		`(() => {
			const g = new Grid(4), tile = new Tile({x:1,y:2},4);
			g.insertTile(tile);
			const s = new LocalStorageManager();
			s.setGameState({saved:true});
			const original = Grid;
			Grid = function Replacement() {};
			const assignment = globalThis.Grid === Grid && Grid !== original;
			Grid = original;
			return {tile:g.cellContent({x:1,y:2}).value,
				cells:g.cellsAvailable(), state:s.getGameState(),assignment,
				bareDelete:delete Grid,propertyDelete:delete globalThis.Grid,
				restored:globalThis.Grid===original};
		})()`,
		context,
		{ timeout: 10000 },
	);
	const stats = readFileSync(
		resolve(root, 'vibeos/appfiles/tetris/stats.js'),
		'utf8',
	);
	const statsContext = createContext({ atob, btoa, Uint8Array, TextDecoder });
	runInContext(stats, statsContext, { timeout: 12000, filename: 'stats.js' });
	const statsBinding = inspectBindings(statsContext, ['Stats']);
	return { observations, constructorBehavior, statsBinding };
}

const native = runOrdered(source);
const protectedResult = runOrdered(candidate);

// Node's vm synthetic global reports configurable=true for a top-level
// function declaration. Chromium correctly reports false. VM-side property
// definition uses configurable=false, as Chromium does. Compare every other
// field here and keep the browser's descriptor check as the strict authority.
function normalizeNodeGlobalDescriptors(observed) {
	const value = JSON.parse(JSON.stringify(observed));
	for (const bindings of value.observations)
		for (const item of bindings) delete item.descriptor.configurable;
	for (const item of value.statsBinding) delete item.descriptor.configurable;
	return value;
}
sameJson(
	normalizeNodeGlobalDescriptors(protectedResult),
	normalizeNodeGlobalDescriptors(native),
	'native versus VM across ordered classic scripts',
);
for (const bindings of protectedResult.observations) {
	for (const binding of bindings) {
		assert.equal(binding.type, 'function');
		assert.equal(binding.functionName, binding.name);
		assert.equal(
			binding.descriptor.configurable,
			false,
			'VM property must match browser global descriptor',
		);
	}
}
assert.equal(protectedResult.constructorBehavior.tile, 4);
assert.equal(protectedResult.constructorBehavior.assignment, true);
assert.equal(protectedResult.constructorBehavior.restored, true);
console.log(
	'PASS Node native/VM: six ordered constructors, prototype calls, global writes, deletes and Stats binding',
);

for (const mode of ['native', 'candidate']) {
	const root = mode === 'native' ? source : candidate;
	const context = createContext({ atob, btoa, Uint8Array, TextDecoder });
	runInContext(
		`globalThis.window = globalThis;
		Object.defineProperty(window, 'fakeStorage', {
			configurable: true,
			set(value) {
				globalThis.__seenDuringFirstStatement = typeof LocalStorageManager;
			}
		});`,
		context,
	);
	runInContext(
		readFileSync(
			resolve(root, 'vibeos/appfiles/2048/js/local_storage_manager.js'),
			'utf8',
		),
		context,
		{ timeout: 10000 },
	);
	assert.equal(
		context.__seenDuringFirstStatement,
		'function',
		`${mode}: function declaration must be hoisted`,
	);
}

for (const conflicting of ['value', 'accessor']) {
	const context = createContext({ atob, btoa, Uint8Array, TextDecoder });
	if (conflicting === 'value') {
		runInContext('globalThis.Grid = function ExistingGrid() {};', context);
	} else {
		runInContext(
			'Object.defineProperty(globalThis, "Grid", { configurable: true, get() { return undefined; } });',
			context,
		);
	}
	assert.throws(
		() =>
			runInContext(
				readFileSync(
					resolve(candidate, 'vibeos/appfiles/2048/js/grid.js'),
					'utf8',
				),
				context,
				{ timeout: 10000 },
			),
		/STOMP_CLASSIC_GLOBAL_UNSAFE: Grid/,
		`${conflicting}: conflicting host global must fail closed`,
	);
}
console.log(
	'PASS Node classic hoisting and fail-closed prior-value/accessor guards',
);

// A global lexical binding is not a property of globalThis. The general VM
// wrapper cannot currently read one from a separate preceding script.
const lexicalSource = resolve(fixture, 'lexical-probe');
mkdirSync(lexicalSource, { recursive: true });
const lexicalReader = resolve(lexicalSource, 'read.js');
writeFileSync(lexicalReader, 'globalThis.__lexicalResult = sharedLexical + 2;');
const nativeLexicalContext = createContext({});
runInContext('let sharedLexical = 40;', nativeLexicalContext);
runInContext(
	'globalThis.__lexicalResult = sharedLexical + 2;',
	nativeLexicalContext,
);
assert.equal(nativeLexicalContext.__lexicalResult, 42);
execFileSync(
	resolve(process.env.ESTROGEN_BIN || 'target/debug/estrogen'),
	['-j', '1', lexicalSource],
	{
		stdio: 'pipe',
		timeout: 120000,
	},
);
const lexicalVm = readFileSync(lexicalReader, 'utf8');
assert.ok(
	lexicalVm.includes('JSON.parse('),
	'lexical probe must be VM bytecode',
);
const compiledLexicalContext = createContext({ atob, Uint8Array, TextDecoder });
runInContext('let sharedLexical = 40;', compiledLexicalContext);
let lexicalVmOutcome = 'ok';
try {
	runInContext(lexicalVm, compiledLexicalContext, { timeout: 10000 });
} catch (error) {
	lexicalVmOutcome = `${error.name}: ${error.message}`;
}
const result = compiledLexicalContext.__lexicalResult;
console.log(
	`Cross-script lexical read: native=42, VM=${result ?? lexicalVmOutcome}`,
);
if (result !== 42) {
	console.log(
		'UNSUPPORTED global lexical binding: require native fallback for dependent classic scripts',
	);
}

const cdp = process.env.ESTROGEN_CDP;
const nativeOrigin = process.env.STOMP_CLASSIC_NATIVE_ORIGIN;
const candidateOrigin = process.env.STOMP_CLASSIC_CANDIDATE_ORIGIN;
if (!cdp || !nativeOrigin || !candidateOrigin) {
	console.log(
		'SKIP Chrome classic-global checks (set CDP and two local origins)',
	);
	process.exit(0);
}
for (const origin of [nativeOrigin, candidateOrigin]) {
	const url = new URL(origin);
	assert.equal(url.protocol, 'http:');
	assert.ok(['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname));
}

const require = createRequire(
	resolve('target/consumer-integration/stomp-full-vm-repo/package.json'),
);
const { chromium } = require('playwright-core');
const browser = await chromium.connectOverCDP(cdp);
const context = await browser.newContext({ serviceWorkers: 'block' });
const browserResult = [];
let browserFailure;
try {
	for (const [label, origin] of [
		['native', nativeOrigin],
		['candidate', candidateOrigin],
	]) {
		const page = await context.newPage();
		const prefix =
			label === 'candidate'
				? (process.env.STOMP_CLASSIC_CANDIDATE_PREFIX ?? '')
				: (process.env.STOMP_CLASSIC_NATIVE_PREFIX ?? '');
		const errors = [];
		page.on('pageerror', (error) => errors.push(error.message));
		try {
			await page.goto(
				new URL(`${prefix}/vibeos/appfiles/2048/index.html`, origin).href,
				{
					waitUntil: 'load',
				},
			);
			await page.waitForFunction(
				() => document.querySelectorAll('.tile').length >= 2,
			);
			const bindings = await page.evaluate(
				(globals) =>
					globals.map((name) => {
						const original = window[name];
						const desc = Object.getOwnPropertyDescriptor(window, name);
						const deleted = Reflect.deleteProperty(window, name);
						const replacement = function Replacement() {};
						// A bare global write in another classic script has to reach
						// the global binding, not a private VM-wrapper local.
						new Function('next', `${name} = next;`)(replacement);
						const changed = window[name] === replacement;
						new Function('next', `${name} = next;`)(original);
						return {
							name,
							functionName: original.name,
							type: typeof original,
							writable: desc.writable,
							enumerable: desc.enumerable,
							configurable: desc.configurable,
							deleted,
							changed,
							restored: window[name] === original,
						};
					}),
				names.map(([, name]) => name),
			);
			for (const binding of bindings) {
				assert.equal(binding.type, 'function');
				assert.equal(binding.functionName, binding.name);
				assert.equal(
					binding.configurable,
					false,
					`${label}: ${binding.name} must not be deletable`,
				);
				assert.equal(binding.writable, true);
				assert.equal(binding.enumerable, true);
				assert.equal(binding.deleted, false);
				assert.equal(binding.changed, true);
				assert.equal(binding.restored, true);
			}
			await page.keyboard.press('ArrowLeft');
			await page.keyboard.press('ArrowUp');
			await page.keyboard.press('ArrowRight');
			await page.keyboard.press('ArrowDown');
			await page.waitForTimeout(230);
			const tiles = await page.locator('.tile-container .tile').count();
			assert.ok(tiles >= 3, `${label}: moves must add tiles`);
			const savedState = await page.evaluate(() =>
				JSON.parse(localStorage.getItem('gameState') || 'null'),
			);
			assert.equal(savedState?.grid?.size, 4, `${label}: persistent grid size`);
			await page.locator('.restart-button').click();
			await page.waitForFunction(
				() => document.querySelectorAll('.tile-container .tile').length === 2,
			);

			await page.goto(
				new URL(`${prefix}/vibeos/appfiles/tetris/index.html`, origin).href,
				{
					waitUntil: 'load',
				},
			);
			const stats = await page.evaluate(() => {
				const d = Object.getOwnPropertyDescriptor(window, 'Stats');
				return {
					// estrogen-disable-next-line no-undef
					name: Stats.name,
					type: typeof Stats,
					writable: d.writable,
					enumerable: d.enumerable,
					configurable: d.configurable,
					deleted: Reflect.deleteProperty(window, 'Stats'),
				};
			});
			assert.equal(stats.name, 'Stats');
			assert.equal(stats.type, 'function');
			assert.equal(stats.writable, true);
			assert.equal(stats.enumerable, true);
			assert.equal(stats.configurable, false);
			assert.equal(stats.deleted, false);
			await page.keyboard.press('Space');
			await page.waitForFunction(() => window.playing === true);
			for (const key of ['ArrowLeft', 'ArrowUp', 'ArrowRight', 'ArrowDown'])
				await page.keyboard.press(key);
			await page.waitForTimeout(350);
			const tetrisRuntime = await page.evaluate(() => ({
				// estrogen-disable-next-line no-undef
				active: playing === true,
				// estrogen-disable-next-line no-undef
				piece: !!current,
				stats: typeof stats.update,
				canvas: !!document.getElementById('canvas')?.getContext('2d'),
			}));
			assert.deepEqual(tetrisRuntime, {
				active: true,
				piece: true,
				stats: 'function',
				canvas: true,
			});

			// Global lexical declarations remain native and retain TDZ semantics.
			await page.addScriptTag({
				content:
					'window.__tdz = (() => { try { return hiddenBeforeInit; } catch (error) { return error.name; } let hiddenBeforeInit = 4; })(); let sharedNativeLexical = 40;',
			});
			await page.addScriptTag({
				content: 'window.__lexicalRead = sharedNativeLexical + 2;',
			});
			const lexical = await page.evaluate(() => ({
				tdz: window.__tdz,
				read: window.__lexicalRead,
				property: Object.hasOwn(window, 'sharedNativeLexical'),
			}));
			assert.deepEqual(lexical, {
				tdz: 'ReferenceError',
				read: 42,
				property: false,
			});
			assert.deepEqual(errors, [], `${label}: browser errors`);
			browserResult.push({ label, bindings, tiles, stats, lexical });
			console.log(
				`PASS Chrome ${label}: globals nonconfigurable, writes/deletes, 2048 moves, Tetris starts, lexical TDZ`,
			);
		} finally {
			await page.close();
		}
	}
	sameJson(
		browserResult.map(({ bindings, stats, lexical }) => ({
			bindings,
			stats,
			lexical,
		})),
		[browserResult[0], browserResult[0]].map(
			({ bindings, stats, lexical }) => ({ bindings, stats, lexical }),
		),
		'browser native versus VM property descriptors and lexical behavior',
	);
	console.log(
		'PASS STomp classic VM/native multi-script parity and real gameplay',
	);
} catch (error) {
	browserFailure = error;
	console.error(error);
} finally {
	await context.close();
	// Never close the shared Chrome process.
	process.exit(browserFailure ? 1 : 0);
}
