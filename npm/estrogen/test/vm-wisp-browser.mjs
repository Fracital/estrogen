// Exercise actual Wisp TCP traffic through a browser with powerMouse's native
// and VM-transformed service workers controlling their respective pages.
// The page owns the WebSocket (service workers cannot construct WebSockets);
// this tests the live relay and bytecode interpreter, not STomp's fetch router.
// Uses one existing Chrome CDP browser, never launches another.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { createServer as createTcpServer } from 'node:net';
import { tmpdir } from 'node:os';
import { extname, join, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const endpoint = process.env.ESTROGEN_CDP;
if (!endpoint) {
	console.log('SKIP Wisp browser parity (set ESTROGEN_CDP)');
	process.exit(0);
}

// WISP_TEST_DEPS names the package that has holywisp and playwright-core
// installed, WISP_TEST_WORKER the powerMouse service worker, and
// ESTROGEN_BINARY the CLI. The defaults are sibling checkouts and the debug
// build.
const repo = fileURLToPath(new URL('../../../', import.meta.url));
const require = createRequire(
	resolve(
		process.env.WISP_TEST_DEPS ?? resolve(repo, '../Fracital'),
		'package.json',
	),
);
const workerSource = resolve(
	process.env.WISP_TEST_WORKER ??
		resolve(repo, '../powerMouse/dist/serviceWorker.js'),
);
const cli = resolve(
	process.env.ESTROGEN_BINARY ?? resolve(repo, 'target/debug/estrogen'),
);
let holyWispPath;
try {
	holyWispPath = require.resolve('holywisp');
	require.resolve('playwright-core');
} catch {
	console.log(
		'SKIP Wisp browser parity (Fracital holywisp/Playwright not installed)',
	);
	process.exit(0);
}
if (!existsSync(cli) || !existsSync(workerSource)) {
	console.log(
		'SKIP Wisp browser parity (build estrogen CLI and powerMouse first)',
	);
	process.exit(0);
}

const { holyWisp } = await import(pathToFileURL(holyWispPath).href);
const { chromium } = require('playwright-core');

// The same bytecode-backed client code runs in the native and transformed
// pages. Each creates a Wisp TCP stream to a local echo server and sends data.
const clientSource = `
globalThis.__wispRoundtrip = async (url, port) => {
	const ws = new WebSocket(url);
	ws.binaryType = 'arraybuffer';
	const packet = (type, id, body) => {
		const out = new Uint8Array(5 + body.length);
		out[0] = type;
		new DataView(out.buffer).setUint32(1, id, true);
		out.set(body, 5);
		return out;
	};
	try {
		return await new Promise((resolve, reject) => {
			const timer = setTimeout(() => reject(new Error('Wisp reply timeout')), 6000);
			ws.onerror = () => { clearTimeout(timer); reject(new Error('Wisp socket error')); };
			ws.onclose = () => { clearTimeout(timer); reject(new Error('Wisp closed without data')); };
			ws.onopen = () => {
				const host = new TextEncoder().encode('127.0.0.1');
				const head = new Uint8Array(3 + host.length);
				head[0] = 1;
				new DataView(head.buffer).setUint16(1, port, true);
				head.set(host, 3);
				ws.send(packet(1, 1, head));
				setTimeout(() => ws.send(packet(2, 1, new TextEncoder().encode('wisp-echo-42'))), 80);
			};
			ws.onmessage = ({data}) => {
				const bytes = new Uint8Array(data);
				const id = new DataView(data).getUint32(1, true);
				if (bytes[0] === 4 && id === 1) {
					clearTimeout(timer);
					reject(new Error('Wisp stream closed'));
				} else if (bytes[0] === 2 && id === 1) {
					clearTimeout(timer);
					resolve(new TextDecoder().decode(bytes.slice(5)));
				}
			};
		});
	} finally {
		ws.close();
	}
};
`;

const temp = mkdtempSync(join(tmpdir(), 'estrogen-wisp-cdp-'));
let browser;
let context;
let server;
let echo;
let relay;
let failure;
try {
	for (const version of ['native', 'vm']) {
		const directory = join(temp, version);
		mkdirSync(directory, { recursive: true });
		writeFileSync(join(directory, 'client.js'), clientSource);
		writeFileSync(
			join(directory, 'serviceWorker.js'),
			readFileSync(workerSource),
		);
		writeFileSync(join(directory, 'probe.txt'), 'controlled worker fetch');
		writeFileSync(
			join(directory, 'index.html'),
			'<html><head><script src="./client.js"></script></head><body>Wisp VM test</body></html>',
		);
	}
	const compiled = join(temp, 'vm');
	execFileSync(cli, ['--no-minify', '--no-minify-html', compiled], {
		stdio: 'pipe',
	});
	const output = readFileSync(join(compiled, 'client.js'), 'utf8');
	assert.notEqual(
		output,
		clientSource,
		'VM client must change after compilation',
	);
	assert.match(
		output,
		/JSON\.parse\(/,
		'Wisp client must compile to VM, not only a literal-pool fallback',
	);

	echo = createTcpServer((socket) =>
		// The relay resets the TCP stream when a page closes; without a
		// handler that ECONNRESET crashes the test.
		socket.on('data', (bytes) => socket.write(bytes)).on('error', () => {}),
	);
	const listen = (instance) =>
		new Promise((ok, fail) => {
			instance.once('error', fail);
			instance.listen(0, '127.0.0.1', () => ok(instance.address().port));
		});
	const echoPort = await listen(echo);
	// Local test only. Do not enable private/loopback egress on a public relay.
	relay = new holyWisp({
		port: 0,
		allowTCP: true,
		allowDirectIP: true,
		allowPrivateIPs: true,
		allowLoopbackIPs: true,
		autoRestart: false,
		logLevel: 'warn',
	});
	await relay.start(1);
	server = createServer((request, response) => {
		const pathname = decodeURIComponent(
			new URL(request.url, 'http://localhost').pathname,
		);
		const file = resolve(temp, '.' + pathname);
		if (!file.startsWith(temp + sep)) {
			response.writeHead(403).end();
			return;
		}
		try {
			const data = readFileSync(file);
			response.writeHead(200, {
				'content-type':
					{
						'.js': 'text/javascript',
						'.html': 'text/html',
						'.txt': 'text/plain',
					}[extname(file)] ?? 'application/octet-stream',
				'service-worker-allowed': '/',
			});
			response.end(data);
		} catch {
			response.writeHead(404).end();
		}
	});
	server.on('upgrade', (request, socket, head) => {
		if (request.url === '/wisp/') relay.route(request, socket, head);
		else socket.destroy();
	});
	const serverPort = await listen(server);
	const base = `http://127.0.0.1:${serverPort}`;
	browser = await chromium.connectOverCDP(endpoint);
	context = await browser.newContext({ serviceWorkers: 'allow' });
	const results = {};
	for (const version of ['native', 'vm']) {
		const page = await context.newPage();
		const errors = [];
		page.on('pageerror', (error) => errors.push(error.message));
		await page.goto(`${base}/${version}/index.html`, { waitUntil: 'load' });
		results[version] = await page.evaluate(
			async ({ echoPort }) => {
				const registration = await navigator.serviceWorker.register(
					'./serviceWorker.js',
					{ scope: './' },
				);
				await navigator.serviceWorker.ready;
				for (let n = 0; n < 50 && !navigator.serviceWorker.controller; n++)
					await new Promise((resolve) => setTimeout(resolve, 100));
				const controlled = Boolean(navigator.serviceWorker.controller);
				const fetchResponse = await fetch('./probe.txt', { cache: 'no-store' });
				const fetched = await fetchResponse.text();
				const wisp = await window.__wispRoundtrip(
					location.origin.replace(/^http/, 'ws') + '/wisp/',
					echoPort,
				);
				return { registered: Boolean(registration), controlled, fetched, wisp };
			},
			{ echoPort },
		);
		assert.deepEqual(errors, [], `${version} page JavaScript exceptions`);
		await page.close();
	}
	console.log('Wisp browser parity:', JSON.stringify(results));
	assert.deepEqual(
		results.native,
		results.vm,
		'native and VM browser Wisp behavior',
	);
	assert.deepEqual(results.vm, {
		registered: true,
		controlled: true,
		fetched: 'controlled worker fetch',
		wisp: 'wisp-echo-42',
	});
	console.log(
		'PASS VM Wisp: real TCP echo through holyWisp with native and VM service workers active',
	);
} catch (error) {
	failure = error;
	console.error(error);
} finally {
	if (context) await context.close().catch(() => {});
	if (server) {
		server.closeAllConnections();
		await new Promise((resolve) => server.close(resolve));
	}
	if (echo) await new Promise((resolve) => echo.close(resolve));
	if (relay) await relay.stop();
	rmSync(temp, { recursive: true, force: true });
	// Closing a connected browser object could terminate shared Chrome.
	process.exit(failure ? 1 : 0);
}
