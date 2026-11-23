// Run against a Chrome instance that is already open for remote debugging.
// This test reads, but never modifies, the sibling Fracital/powerMouse trees.
// ESTROGEN_CDP=http://127.0.0.1:PORT node test/vm-browser-compat.mjs
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
	copyFileSync,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { extname, join, resolve, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const endpoint = process.env.ESTROGEN_CDP;
if (!endpoint || typeof WebSocket !== 'function') {
	console.log('SKIP VM browser compatibility (set ESTROGEN_CDP)');
	process.exit(0);
}

const repo = fileURLToPath(new URL('../../../', import.meta.url));
const sources = {
	filer: resolve(repo, '../Fracital/public/libs/filer.min.js'),
	serviceWorker: resolve(repo, '../powerMouse/dist/serviceWorker.js'),
};
if (!Object.values(sources).every((p) => existsSync(p))) {
	console.log('SKIP VM browser compatibility (related build artifacts absent)');
	process.exit(0);
}

const temp = mkdtempSync(join(tmpdir(), 'estrogen-vm-cdp-'));
const original = join(temp, 'native');
const compiled = join(temp, 'vm');
for (const directory of [original, compiled]) {
	mkdirSync(directory, { recursive: true });
	copyFileSync(sources.filer, join(directory, 'filer.min.js'));
	copyFileSync(sources.serviceWorker, join(directory, 'serviceWorker.js'));
	writeFileSync(
		join(directory, 'index.html'),
		'<html><head><script src="./filer.min.js"></script></head><body><main id="probe">test</main></body></html>',
	);
	writeFileSync(join(directory, 'probe.txt'), 'service worker fetch fixture');
}

let server;
let socket;
let target;
try {
	execFileSync(
		join(repo, 'target/debug/estrogen'),
		['--no-minify', '--no-minify-html', compiled],
		{ stdio: 'pipe' },
	);
	assert.notEqual(
		readFileSync(join(compiled, 'filer.min.js'), 'utf8'),
		readFileSync(join(original, 'filer.min.js'), 'utf8'),
	);
	assert.notEqual(
		readFileSync(join(compiled, 'serviceWorker.js'), 'utf8'),
		readFileSync(join(original, 'serviceWorker.js'), 'utf8'),
	);

	server = createServer((request, response) => {
		const pathname = decodeURIComponent(
			new URL(request.url, 'http://localhost').pathname,
		);
		const filepath = resolve(temp, '.' + pathname);
		if (!filepath.startsWith(temp + sep)) {
			response.writeHead(403).end();
			return;
		}
		try {
			const content = readFileSync(filepath);
			response.writeHead(200, {
				'content-type':
					extname(filepath) === '.js' ? 'text/javascript' : 'text/html',
				'service-worker-allowed': '/',
			});
			response.end(content);
		} catch {
			response.writeHead(404).end();
		}
	});
	await new Promise((ok, fail) => {
		server.once('error', fail);
		server.listen(0, '127.0.0.1', ok);
	});
	const base = `http://127.0.0.1:${server.address().port}`;

	const response = await fetch(`${endpoint}/json/new?about:blank`, {
		method: 'PUT',
	});
	assert.equal(response.status, 200);
	target = await response.json();
	socket = new WebSocket(target.webSocketDebuggerUrl);
	await new Promise((ok, fail) => {
		socket.addEventListener('open', ok, { once: true });
		socket.addEventListener('error', fail, { once: true });
	});
	const requests = new Map();
	let id = 0;
	socket.addEventListener('message', ({ data }) => {
		const response = JSON.parse(data);
		const pending = requests.get(response.id);
		if (!pending) return;
		requests.delete(response.id);
		if (response.error)
			pending.reject(new Error(JSON.stringify(response.error)));
		else pending.resolve(response.result);
	});
	const send = (method, params = {}) =>
		new Promise((ok, fail) => {
			const requestId = ++id;
			requests.set(requestId, { resolve: ok, reject: fail });
			socket.send(JSON.stringify({ id: requestId, method, params }));
		});
	const evaluate = async (expression) => {
		const value = await send('Runtime.evaluate', {
			expression,
			awaitPromise: true,
			returnByValue: true,
		});
		if (value.exceptionDetails) {
			throw new Error(JSON.stringify(value.exceptionDetails));
		}
		return value.result.value;
	};
	const until = async (expression, attempts = 50) => {
		for (let i = 0; i < attempts; i++) {
			const value = await evaluate(expression);
			if (value) return value;
			await delay(100);
		}
		throw new Error(`browser did not satisfy: ${expression}`);
	};
	await send('Page.enable');
	await send('Runtime.enable');
	const outcomes = {};
	for (const version of ['native', 'vm']) {
		await send('Page.navigate', { url: `${base}/${version}/index.html` });
		await until(
			`location.pathname === '/${version}/index.html' && document.readyState === 'complete'`,
		);
		outcomes[version] = {
			filer: await evaluate(`(() => ({
				type: typeof window.Filer,
				keys: window.Filer ? Object.keys(window.Filer).sort() : [],
			}))()`),
		};
		// Startup parity is insufficient for the Fracital desktop: its file
		// manager uses Filer.fs for real reads and writes. Exercise both paths.
		outcomes[version].filerIO = await evaluate(`(async () => {
			const fs = window.Filer?.fs;
			if (!fs?.writeFile || !fs?.readFile || !fs?.unlink) {
				return { ready: false };
			}
			const path = '/estrogen-vm-compat-${version}.txt';
			const run = (method, ...args) => new Promise((resolve, reject) => {
				fs[method](...args, (error, value) => error ? reject(error) : resolve(value));
			});
			try {
				await run('writeFile', path, 'Filer smoke 42', 'utf8');
				const read = await run('readFile', path, 'utf8');
				const stat = await run('stat', path);
				return { ready: true, read, size: stat.size, isFile: stat.isFile() };
			} catch (error) {
				return { ready: false, name: error.name, message: error.message };
			} finally {
				try { await run('unlink', path); } catch {}
			}
		})()`);
		outcomes[version].serviceWorker = await evaluate(`(async () => {
			try {
				const reg = await navigator.serviceWorker.register('./serviceWorker.js', { scope: './' });
				const status = await Promise.race([
					navigator.serviceWorker.ready.then(() => 'active'),
					new Promise(resolve => setTimeout(() => resolve('timeout'), 5000)),
				]);
				return { registered: Boolean(reg), status };
			} catch (error) {
				return { registered: false, name: error.name, message: error.message };
			}
		})()`);
		outcomes[version].fetch = await evaluate(`(async () => {
			for (let attempt = 0; attempt < 40 && !navigator.serviceWorker.controller; attempt++) {
				await new Promise(resolve => setTimeout(resolve, 100));
			}
			const controlled = Boolean(navigator.serviceWorker.controller);
			const response = await fetch('./probe.txt', { cache: 'no-store' });
			return { controlled, status: response.status, text: await response.text() };
		})()`);
	}
	console.log('VM browser parity observations:', JSON.stringify(outcomes));
	assert.deepEqual(
		outcomes.vm.filer,
		outcomes.native.filer,
		'Filer browser global parity',
	);
	assert.equal(
		outcomes.vm.filer.type,
		'object',
		'Filer exposes its global object',
	);
	assert.deepEqual(
		outcomes.vm.filerIO,
		outcomes.native.filerIO,
		'Filer write/read/stat parity',
	);
	assert.deepEqual(outcomes.vm.filerIO, {
		ready: true,
		read: 'Filer smoke 42',
		size: 14,
		isFile: true,
	});
	assert.deepEqual(
		outcomes.vm.serviceWorker,
		outcomes.native.serviceWorker,
		'service worker installation parity',
	);
	assert.deepEqual(outcomes.vm.serviceWorker, {
		registered: true,
		status: 'active',
	});
	assert.deepEqual(
		outcomes.vm.fetch,
		outcomes.native.fetch,
		'service worker fetch parity',
	);
	assert.deepEqual(outcomes.vm.fetch, {
		controlled: true,
		status: 200,
		text: 'service worker fetch fixture',
	});
	await evaluate(`(async () => {
			const registrations = await navigator.serviceWorker.getRegistrations();
			await Promise.all(registrations.map(registration => registration.unregister()));
			return true;
		})()`);
	console.log(
		'PASS VM browser: Fracital filer global and powerMouse serviceWorker install',
	);
} finally {
	if (socket) socket.close();
	if (target)
		await fetch(`${endpoint}/json/close/${target.id}`).catch(() => {});
	if (server) {
		server.closeAllConnections();
		await new Promise((ok) => server.close(ok));
	}
	rmSync(temp, { recursive: true, force: true });
}
