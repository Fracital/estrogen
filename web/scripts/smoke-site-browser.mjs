// Smoke the production dist (including the VM-built app) in an existing
// Chrome instance. Only an isolated CDP tab and local HTTP server are owned.
// ESTROGEN_CDP=http://127.0.0.1:9357 node scripts/smoke-site-browser.mjs
import assert from 'node:assert/strict';
import { readFileSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, resolve, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const endpoint = process.env.ESTROGEN_CDP;
if (!endpoint || typeof WebSocket !== 'function') {
	console.log(
		'SKIP site browser (set ESTROGEN_CDP and use Node with WebSocket)',
	);
	process.exit(0);
}

const dist = resolve(fileURLToPath(new URL('../dist/', import.meta.url)));
const mime = {
	'.html': 'text/html',
	'.js': 'text/javascript',
	'.css': 'text/css',
	'.wasm': 'application/wasm',
	'.svg': 'image/svg+xml',
	'.png': 'image/png',
	'.webp': 'image/webp',
	'.woff2': 'font/woff2',
	'.json': 'application/json',
};
let server;
let target;
let socket;
try {
	server = createServer((request, response) => {
		const pathname = decodeURIComponent(
			new URL(request.url, 'http://localhost').pathname,
		);
		const path = resolve(
			dist,
			`.${pathname === '/' ? '/index.html' : pathname}`,
		);
		if (path !== dist && !path.startsWith(dist + sep)) {
			response.writeHead(403).end();
			return;
		}
		try {
			if (!statSync(path).isFile()) throw new Error('not a regular file');
			const bytes = readFileSync(path);
			response.writeHead(200, {
				'content-type': mime[extname(path)] ?? 'application/octet-stream',
				'cache-control': 'no-store',
			});
			response.end(bytes);
		} catch {
			response.writeHead(404).end();
		}
	});
	await new Promise((resolve, reject) => {
		server.once('error', reject);
		server.listen(0, '127.0.0.1', resolve);
	});
	const base = `http://127.0.0.1:${server.address().port}`;
	const selfTest = await fetch(base);
	assert.equal(selfTest.status, 200, `local HTTP server failed at ${base}`);
	const created = await fetch(`${endpoint}/json/new?about:blank`, {
		method: 'PUT',
	});
	assert.equal(created.status, 200);
	target = await created.json();
	socket = new WebSocket(target.webSocketDebuggerUrl);
	await new Promise((resolve, reject) => {
		socket.addEventListener('open', resolve, { once: true });
		socket.addEventListener('error', reject, { once: true });
	});
	let id = 0;
	const pending = new Map();
	const errors = [];
	socket.addEventListener('message', ({ data }) => {
		const msg = JSON.parse(data);
		if (msg.method === 'Runtime.exceptionThrown') {
			errors.push(msg.params?.exceptionDetails?.text ?? 'runtime exception');
			return;
		}
		const callbacks = pending.get(msg.id);
		if (!callbacks) return;
		pending.delete(msg.id);
		if (msg.error) callbacks.reject(new Error(JSON.stringify(msg.error)));
		else callbacks.resolve(msg.result);
	});
	const send = (method, params = {}) =>
		new Promise((resolve, reject) => {
			const requestId = ++id;
			pending.set(requestId, { resolve, reject });
			socket.send(JSON.stringify({ id: requestId, method, params }));
		});
	const evaluate = async (expression) => {
		const reply = await send('Runtime.evaluate', {
			expression,
			returnByValue: true,
			awaitPromise: true,
		});
		if (reply.exceptionDetails)
			throw new Error(JSON.stringify(reply.exceptionDetails));
		return reply.result.value;
	};
	const until = async (expression) => {
		for (let attempt = 0; attempt < 120; attempt++) {
			if (await evaluate(expression)) return;
			await delay(100);
		}
		const snapshot = await evaluate(
			`({url:location.href,ready:document.readyState,body:document.body?.textContent.slice(0,350),html:document.documentElement?.outerHTML.slice(0,350)})`,
		);
		throw new Error(
			`browser did not satisfy: ${expression}. ${JSON.stringify(snapshot)}; errors: ${JSON.stringify(errors)}`,
		);
	};
	await send('Page.enable');
	await send('Runtime.enable');
	await send('Page.navigate', { url: base });
	await until(
		`document.readyState === 'complete' && !!document.querySelector('#obfuscateBtn')`,
	);
	await until(`(() => {
		const btn = document.querySelector('#obfuscateBtn');
		return btn && btn.textContent !== 'engine failed'
			&& document.querySelector('.CodeMirror')
			&& document.querySelector('#editor');
	})()`);
	await until(`document.querySelector('#buildAgo')?.textContent.length > 0`);
	const state = await evaluate(`(() => ({
		hasEditor: !!document.querySelector('.CodeMirror'),
		tabs: [...document.querySelectorAll('[data-tab]')].map(el => el.dataset.tab),
		vmOn: document.querySelector('#vmToggle').checked,
		topLevelOn: document.querySelector('#topLevelToggle').checked,
		headerOn: document.querySelector('#headerToggle').checked,
		engineError: document.querySelector('#obfuscateBtn').textContent === 'engine failed',
		builtAgo: document.querySelector('#buildAgo').textContent,
	}))()`);
	assert.equal(state.hasEditor, true);
	assert.deepEqual(state.tabs, ['code', 'upload', 'output']);
	assert.equal(state.vmOn, true);
	assert.equal(state.topLevelOn, true);
	assert.equal(state.headerOn, true);
	assert.equal(state.engineError, false);
	assert.ok(state.builtAgo.length);
	// The button silently returns until wasm initialization completes. Poll
	// through the actual click and result, rather than reading a private flag.
	for (let attempt = 0; attempt < 100; attempt++) {
		await evaluate(`document.querySelector('#obfuscateBtn').click()`);
		const result = await evaluate(`({
			text: document.querySelector('#runSummary').textContent,
			output: document.querySelector('#output').value,
			active: document.querySelector('[data-pane="output"]').classList.contains('active'),
		})`);
		if (result.text.startsWith('1 file,')) {
			assert.equal(result.active, true);
			assert.ok(result.output.length > 30, 'VM output was empty');
			assert.match(
				result.output,
				/^\/\* generated by https:\/\/estro\.help \*\//,
			);
			// With the VM toggle on, the default sample must come out as a VM
			// chunk, and the summary must say so. A literal-pool fallback here
			// once shipped unnoticed on the live site.
			assert.match(result.text, /^1 file, 1 obfuscated, VM, 0 skipped$/);
			assert.match(result.output, /Reflect\.apply/, 'sample is not a VM chunk');
			break;
		}
		if (result.text.startsWith('error:')) throw new Error(result.text);
		if (attempt === 99) throw new Error('wasm engine did not handle Obfuscate');
		await delay(100);
	}
	// The header toggle must reach the wasm engine. Keep the VM on and compare
	// against the header-bearing result from the first run.
	await evaluate(`(() => {
		const toggle = document.querySelector('#headerToggle');
		toggle.checked = false;
		toggle.dispatchEvent(new Event('change', { bubbles: true }));
	})()`);
	let headerless = false;
	for (let attempt = 0; attempt < 100; attempt++) {
		await evaluate(`document.querySelector('#obfuscateBtn').click()`);
		const result = await evaluate(`({
			text: document.querySelector('#runSummary').textContent,
			output: document.querySelector('#output').value,
		})`);
		if (result.text.startsWith('error:')) throw new Error(result.text);
		if (
			result.text === '1 file, 1 obfuscated, VM, 0 skipped'
			&& !result.output.startsWith('/* generated by https://estro.help */')
			&& result.output.includes('Reflect.apply')
		) {
			headerless = true;
			break;
		}
		if (attempt === 99) throw new Error('header toggle left the generated comment');
		await delay(100);
	}
	assert.equal(headerless, true);
	// Feeding that output back in must report a skipped file, not a literal-pool
	// fallback, and must return the same bytes.
	const protectedOutput = await evaluate(
		`document.querySelector('#output').value`,
	);
	await evaluate(
		`document.querySelector('.CodeMirror').CodeMirror.setValue(${JSON.stringify(protectedOutput)})`,
	);
	await evaluate(`document.querySelector('#obfuscateBtn').click()`);
	await until(
		`document.querySelector('#runSummary').textContent === '1 file, 0 obfuscated, 1 skipped'`,
	);
	assert.equal(
		await evaluate(`document.querySelector('#output').value`),
		protectedOutput,
	);
	assert.deepEqual(errors, [], 'page raised uncaught JS exceptions');
	console.log(
		'PASS site browser: VM-built app loads, wasm, CodeMirror, Obfuscate, the header toggle and repeat-input reporting run',
	);
} finally {
	if (socket) socket.close();
	if (target)
		await fetch(`${endpoint}/json/close/${target.id}`).catch(() => {});
	if (server) {
		server.closeAllConnections();
		await new Promise((resolve) => server.close(resolve));
	}
}
