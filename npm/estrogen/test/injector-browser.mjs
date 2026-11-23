// End-to-end CLI and Chrome check for the opt-in injector. The browser endpoint
// must already exist; the test owns only its CDP tab and a temporary HTTP port.
// Run after `cargo build -p estrogen-cli` with ESTROGEN_CDP=http://127.0.0.1:PORT.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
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
import { build } from 'esbuild';

const endpoint = process.env.ESTROGEN_CDP;
if (!endpoint || typeof WebSocket !== 'function') {
	console.log(
		'SKIP injector browser smoke (set ESTROGEN_CDP and use Node with WebSocket)',
	);
	process.exit(0);
}

const binary = fileURLToPath(
	new URL('../../../target/debug/estrogen', import.meta.url),
);
const temp = mkdtempSync(join(tmpdir(), 'estrogen-live-browser-'));
const dist = join(temp, 'dist');
const frontend = join(temp, 'frontend build');
const second = join(temp, 'alternate page.html');
const reactFrontend = join(temp, 'React frontend');
mkdirSync(join(dist, 'nested'), { recursive: true });
mkdirSync(join(frontend, 'assets'), { recursive: true });
mkdirSync(join(reactFrontend, 'assets'), { recursive: true });
writeFileSync(
	join(dist, 'nested/index.html'),
	'<html><head><script>window.decoyReady=true</script></head><body><header id="chrome">decoy chrome</header><main id="decoy">decoy visible</main></body></html>',
);
writeFileSync(
	join(frontend, 'index.html'),
	'<html><head><link rel="stylesheet" href="./assets/style.css"></head><body><main id="app">waiting</main><script type="module" src="./assets/main.js"></script></body></html>',
);
writeFileSync(join(frontend, 'assets/style.css'), '#app{color:rgb(1, 2, 3)}');
writeFileSync(join(frontend, 'assets/extra.js'), 'export const number = 42;');
writeFileSync(
	join(frontend, 'assets/main.js'),
	"import { number } from './extra.js';document.querySelector('#app').textContent='cloak ready '+number;",
);
writeFileSync(
	second,
	'<html><body><main id="alternative">alternate frontend</main></body></html>',
);
writeFileSync(
	join(reactFrontend, 'index.html'),
	'<html><body><div id="react-root"></div><script type="module" src="./assets/react.js"></script></body></html>',
);
// Compile a real React application and exercise its resulting bundle in Chrome.
await build({
	stdin: {
		contents: `import React from 'react';
import { createRoot } from 'react-dom/client';
createRoot(document.getElementById('react-root')).render(React.createElement('strong', { id: 'react-message' }, 'React ready 7'));`,
		resolveDir: fileURLToPath(new URL('..', import.meta.url)),
		sourcefile: 'react-smoke.jsx',
		loader: 'jsx',
	},
	bundle: true,
	format: 'esm',
	platform: 'browser',
	outfile: join(reactFrontend, 'assets/react.js'),
	logLevel: 'silent',
});

let target;
let socket;
let server;
try {
	execFileSync(
		binary,
		[
			'--no-vm',
			'--no-minify-html',
			'--cloak-target',
			'nested/index.html',
			'--cloak-mount',
			'#decoy',
			'--cloaks',
			frontend,
			'--cloaks',
			second,
			'--cloaks',
			reactFrontend,
			'--cloak-api',
			'siteOverlay',
			dist,
		],
		{ stdio: 'pipe' },
	);
	const html = readFileSync(join(dist, 'nested/index.html'), 'utf8');
	const loaders = [
		...html.matchAll(
			/<script src="\.\.\/(_[0-9a-f]{8})\/([0-9a-f]{8}\.js)"><\/script>/g,
		),
	];
	assert.equal(loaders.length, 1, html);
	const [, servedDir, runtimeFile] = loaders[0];
	const runtime = readFileSync(join(dist, servedDir, runtimeFile), 'utf8');
	// Nothing the decoy page serves names the tool that built it.
	for (const text of [html, runtime])
		assert.equal(/estrogen/i.test(text), false, text);
	assert.match(
		readFileSync(join(dist, servedDir, '0/assets/main.js'), 'utf8'),
		/cloak ready/,
	);

	server = createServer((request, response) => {
		const pathname = decodeURIComponent(
			new URL(request.url, 'http://localhost').pathname,
		);
		const path = resolve(dist, '.' + pathname);
		if (path !== dist && !path.startsWith(dist + sep)) {
			response.writeHead(403).end();
			return;
		}
		const contentType =
			{
				'.js': 'text/javascript',
				'.css': 'text/css',
				'.html': 'text/html',
			}[extname(path)] ?? 'application/octet-stream';
		try {
			const content = readFileSync(path);
			response.writeHead(200, { 'content-type': contentType });
			response.end(content);
		} catch {
			response.writeHead(404).end();
		}
	});
	await new Promise((resolve, reject) => {
		server.once('error', reject);
		server.listen(0, '127.0.0.1', resolve);
	});
	const base = `http://127.0.0.1:${server.address().port}`;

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
	socket.addEventListener('message', ({ data }) => {
		const response = JSON.parse(data);
		const promise = pending.get(response.id);
		if (!promise) return;
		pending.delete(response.id);
		if (response.error)
			promise.reject(new Error(JSON.stringify(response.error)));
		else promise.resolve(response.result);
	});
	const send = (method, params = {}) =>
		new Promise((resolve, reject) => {
			const requestId = ++id;
			pending.set(requestId, { resolve, reject });
			socket.send(JSON.stringify({ id: requestId, method, params }));
		});
	const evaluate = async (expression) => {
		const result = await send('Runtime.evaluate', {
			expression,
			returnByValue: true,
			awaitPromise: true,
		});
		if (result.exceptionDetails) throw new Error(result.exceptionDetails.text);
		return result.result.value;
	};
	const until = async (expression) => {
		for (let attempt = 0; attempt < 50; attempt++) {
			const result = await evaluate(expression);
			if (result) return result;
			await delay(100);
		}
		throw new Error(`timed out: ${expression}`);
	};
	await send('Page.enable');
	await send('Runtime.enable');
	await send('Page.addScriptToEvaluateOnNewDocument', {
		source: `
			window.__liveRoots = new WeakMap();
			window.__liveHosts = [];
			const attach = Element.prototype.attachShadow;
			Element.prototype.attachShadow = function(options) {
				const root = attach.call(this, options);
				window.__liveRoots.set(this, root);
				window.__liveHosts.push(this);
				return root;
			};
		`,
	});
	await send('Page.navigate', { url: `${base}/nested/index.html` });
	await until('window.decoyReady && !!window.siteOverlay');
	assert.equal(
		await evaluate('document.querySelector("#decoy").textContent'),
		'decoy visible',
	);
	assert.equal(
		await evaluate('document.querySelector("#chrome").textContent'),
		'decoy chrome',
	);
	assert.equal(await evaluate('__liveHosts[0].isConnected'), false);
	assert.equal(await evaluate('typeof window.estrogenInjector'), 'undefined');

	const fire = `window.dispatchEvent(new KeyboardEvent('keydown', { key:'e', ctrlKey:true, bubbles:true, cancelable:true }))`;
	await evaluate(fire);
	await until(`(() => {
		const host = __liveHosts[0];
		const frame = host && __liveRoots.get(host)?.querySelector('iframe');
		return frame?.contentDocument?.querySelector('#app')?.textContent === 'cloak ready 42';
	})()`);
	const result = await evaluate(`(() => {
		const host = __liveHosts[0];
		const frame = __liveRoots.get(host).querySelector('iframe');
		const app = frame.contentDocument.querySelector('#app');
		return {
			closed: host.shadowRoot === null,
			mountedInsideDecoy: host.parentElement.id === 'decoy',
			chromeVisible: document.querySelector('#chrome').getBoundingClientRect().height > 0,
			position: getComputedStyle(host).position,
			shown: getComputedStyle(host).display !== 'none',
			module: app.textContent,
			css: getComputedStyle(app).color,
			pages: window.siteOverlay.pages.length,
		};
	})()`);
	assert.deepEqual(result, {
		closed: true,
		mountedInsideDecoy: true,
		chromeVisible: true,
		position: 'absolute',
		shown: true,
		module: 'cloak ready 42',
		css: 'rgb(1, 2, 3)',
		pages: 3,
	});
	await evaluate(`(() => {
		const host = __liveHosts[0];
		const frame = __liveRoots.get(host).querySelector('iframe');
		frame.contentWindow.dispatchEvent(new KeyboardEvent('keydown', { key:'e', ctrlKey:true, bubbles:true, cancelable:true }));
	})()`);
	assert.equal(
		await evaluate('getComputedStyle(__liveHosts[0]).display'),
		'none',
	);
	await evaluate('window.siteOverlay.select(1)');
	await until(`(() => {
		const host = __liveHosts[0];
		const frame = __liveRoots.get(host).querySelector('iframe');
		return frame?.contentDocument?.querySelector('#alternative')?.textContent === 'alternate frontend';
	})()`);
	await evaluate('window.siteOverlay.select(2)');
	await until(`(() => {
			const host = __liveHosts[0];
			const frame = __liveRoots.get(host).querySelector('iframe');
			return frame?.contentDocument?.querySelector('#react-message')?.textContent === 'React ready 7';
		})()`);
	console.log(
		'PASS injector browser: nested shell, shortcut in frame, closed root, modules, styles, page selection and bundled React app',
	);
} finally {
	if (socket) socket.close();
	if (target)
		await fetch(`${endpoint}/json/close/${target.id}`).catch(() => {});
	if (server) {
		server.closeAllConnections();
		await new Promise((resolve) => server.close(resolve));
	}
	rmSync(temp, { recursive: true, force: true });
}
