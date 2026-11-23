// Exercise compiled Astro output in Chrome with a real request key, not just
// component compilation. Uses an existing CDP endpoint and a temporary HTTP
// server. The Astro fixture is rebuilt before navigation.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, resolve, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import {
	createEncryptionSession,
	encryptText,
} from '../dist/esm/cloak/server.node.js';

const endpoint = process.env.ESTROGEN_CDP;
if (!endpoint || typeof WebSocket !== 'function') {
	console.log(
		'SKIP Astro browser smoke (set ESTROGEN_CDP and use Node with WebSocket)',
	);
	process.exit(0);
}

const pkg = fileURLToPath(new URL('../', import.meta.url));
execFileSync(
	fileURLToPath(new URL('../node_modules/astro/astro.js', import.meta.url)),
	['build', '--root', './test/fixtures/astro'],
	{ cwd: pkg, stdio: 'pipe' },
);

const output = resolve(pkg, 'test/fixtures/astro/dist');
const html = readFileSync(resolve(output, 'index.html'), 'utf8');
assert.match(html, /id="eckey"/);
for (const value of [
	'Private title',
	'/private/route',
	'Open page',
	'Public title',
	'Request-local secret',
	'/private/auto',
	'Auto encrypted label',
]) {
	assert.equal(
		html.includes(value),
		false,
		`plaintext leaked into Astro output: ${value}`,
	);
}
assert.match(html, /id="direct-title"/);
assert.match(html, /Direct website title/);
assert.match(html, /id="direct-link"/);

let server;
let socket;
let target;
try {
	server = createServer((request, response) => {
		const pathname = decodeURIComponent(
			new URL(request.url, 'http://localhost').pathname,
		);
		const path = resolve(
			output,
			'.' + (pathname === '/' ? '/index.html' : pathname),
		);
		if (!path.startsWith(output + sep)) {
			response.writeHead(403).end();
			return;
		}
		try {
			const bytes = readFileSync(path);
			response.writeHead(200, {
				'content-type':
					{
						'.js': 'text/javascript',
						'.html': 'text/html',
						'.css': 'text/css',
					}[extname(path)] ?? 'application/octet-stream',
			});
			response.end(bytes);
		} catch {
			response.writeHead(404).end();
		}
	});
	await new Promise((success, failure) => {
		server.once('error', failure);
		server.listen(0, '127.0.0.1', success);
	});
	const base = `http://127.0.0.1:${server.address().port}`;
	const created = await fetch(`${endpoint}/json/new?about:blank`, {
		method: 'PUT',
	});
	assert.equal(created.status, 200);
	target = await created.json();
	socket = new WebSocket(target.webSocketDebuggerUrl);
	await new Promise((success, failure) => {
		socket.addEventListener('open', success, { once: true });
		socket.addEventListener('error', failure, { once: true });
	});
	let id = 0;
	const pending = new Map();
	socket.addEventListener('message', ({ data }) => {
		const response = JSON.parse(data);
		const callback = pending.get(response.id);
		if (!callback) return;
		pending.delete(response.id);
		if (response.error)
			callback.reject(new Error(JSON.stringify(response.error)));
		else callback.resolve(response.result);
	});
	const send = (method, params = {}) =>
		new Promise((success, failure) => {
			const requestId = ++id;
			pending.set(requestId, { resolve: success, reject: failure });
			socket.send(JSON.stringify({ id: requestId, method, params }));
		});
	const evaluate = async (expression) => {
		const response = await send('Runtime.evaluate', {
			expression,
			returnByValue: true,
			awaitPromise: true,
		});
		if (response.exceptionDetails)
			throw new Error(
				response.exceptionDetails.text + JSON.stringify(response.result),
			);
		return response.result.value;
	};
	await send('Page.enable');
	await send('Runtime.enable');
	await send('Page.addScriptToEvaluateOnNewDocument', {
		source: `
			window.__astroRoots = new WeakMap();
			Object.defineProperty(navigator, 'webdriver', {value:false,configurable:true});
			const attach = Element.prototype.attachShadow;
			Element.prototype.attachShadow = function(options) {
				const root = attach.call(this, options);
				__astroRoots.set(this, root);
				return root;
			};
		`,
	});
	await send('Page.navigate', { url: base + '/index.html' });
	let result;
	for (let attempt = 0; attempt < 60; attempt++) {
		result = await evaluate(`(() => {
			const texts = Array.from(document.querySelectorAll('holy-text'));
			const link = document.querySelector('holy-link');
			const autoLink = document.querySelector('#auto-link');
			if (texts.length !== 5 || !link || !autoLink || !window.__astroRoots) return null;
			return {
				texts: texts.map(el => __astroRoots.get(el)?.textContent),
				closed: texts.every(el => el.shadowRoot === null) && link.shadowRoot === null && autoLink.shadowRoot === null,
				linkCipher: !!link.getAttribute('href-cipher'),
				linkData: link.getAttribute('data-route'),
				spanText: __astroRoots.get(document.querySelector('#span-text'))?.textContent,
				spanTextClosed: document.querySelector('#span-text')?.shadowRoot === null,
				spanCipherGone: !document.querySelector('#span-text')?.hasAttribute('data-ectext'),
				spanLinkCipherGone: !document.querySelector('#span-link')?.hasAttribute('data-eclink'),
				spanLinkTargetGone: !document.querySelector('#span-link')?.hasAttribute('data-target'),
				spanLinkLabel: __astroRoots.get(document.querySelector('#span-link span'))?.textContent,
				wrappedTitle: __astroRoots.get(document.querySelector('#wrapped-text'))?.textContent,
				wrappedLabel: __astroRoots.get(document.querySelector('#wrapped-link span'))?.textContent,
				wrappedSlotLabel: __astroRoots.get(document.querySelector('#wrapped-slot b span'))?.textContent,
				autoTextClass: document.querySelector('#auto-text')?.className,
				autoLinkCipher: !!autoLink.getAttribute('href-cipher'),
				autoLinkPlain: autoLink.hasAttribute('href'),
				autoLinkData: autoLink.getAttribute('data-mode'),
				plainTitle: document.querySelector('#direct-title')?.textContent,
				plainTitleClass: document.querySelector('#direct-title')?.className,
				plainHref: document.querySelector('#direct-link')?.getAttribute('href'),
				plainLabel: document.querySelector('#direct-link')?.textContent,
				plainLinkClass: document.querySelector('#direct-link')?.className,
			};
		})()`);
		if (
			result?.texts?.includes('Private title') &&
			result.spanText === 'Span secret title' &&
			result.wrappedSlotLabel === 'Website2 slotted label'
		)
			break;
		await delay(100);
	}
	assert.deepEqual(result, {
		texts: [
			'Public title',
			'Private title',
			'Open page',
			'Request-local secret',
			'Auto encrypted label',
		],
		closed: true,
		linkCipher: true,
		linkData: 'private',
		spanText: 'Span secret title',
		spanTextClosed: true,
		spanCipherGone: true,
		spanLinkCipherGone: true,
		spanLinkTargetGone: true,
		spanLinkLabel: 'Span secret label',
		wrappedTitle: 'Website2 wrapper title',
		wrappedLabel: 'Website2 wrapper label',
		wrappedSlotLabel: 'Website2 slotted label',
		autoTextClass: 'auto-text',
		autoLinkCipher: true,
		autoLinkPlain: false,
		autoLinkData: 'implicit',
		plainTitle: 'Direct website title',
		plainTitleClass: 'public-label',
		plainHref: '/public',
		plainLabel: 'Direct link',
		plainLinkClass: 'public-nav',
	});
	const url = await evaluate(`(() => {
		const link = document.querySelector('holy-link');
		const anchor = __astroRoots.get(link).querySelector('a');
		const hidden = anchor.getAttribute('href');
		anchor.dispatchEvent(new PointerEvent('pointerenter'));
		const open = anchor.getAttribute('href');
		return {hidden, open};
	})()`);
	assert.deepEqual(url, { hidden: '#', open: '/private/route' });
	const autoUrl = await evaluate(`(() => {
		const link = document.querySelector('#auto-link');
		const anchor = __astroRoots.get(link)?.querySelector('a');
		const hidden = anchor?.getAttribute('href');
		anchor?.dispatchEvent(new PointerEvent('pointerenter'));
		return {hidden, open: anchor?.getAttribute('href')};
	})()`);
	assert.deepEqual(autoUrl, { hidden: '#', open: '/private/auto' });
	const native = await evaluate(`(() => {
		const link = document.querySelector('#span-link');
		const opened = [];
		const oldOpen = window.open;
		window.open = (href,target) => { opened.push([href,target]); return null; };
		try {
			const ordinary = new MouseEvent('click',{button:0,bubbles:true,cancelable:true});
			const ctrl = new MouseEvent('click',{button:0,ctrlKey:true,bubbles:true,cancelable:true});
			const middle = new MouseEvent('mouseup',{button:1,bubbles:true,cancelable:true});
			link.dispatchEvent(ordinary);
			link.dispatchEvent(ctrl);
			link.dispatchEvent(middle);
			return { opened, ordinaryPrevented: ordinary.defaultPrevented, ctrlPrevented: ctrl.defaultPrevented, middlePrevented: middle.defaultPrevented };
		} finally { window.open = oldOpen; }
	})()`);
	assert.deepEqual(native, {
		opened: [
			['/span/route', '_blank'],
			['/span/route', '_blank'],
			['/span/route', '_blank'],
		],
		ordinaryPrevented: true,
		ctrlPrevented: true,
		middlePrevented: true,
	});
	const rotated = createEncryptionSession();
	const morphed = await evaluate(`(() => {
		const text = document.querySelector('#span-text');
		const link = document.querySelector('#span-link');
		const originalOpen = window.open;
		const opened = [];
		window.open = (href,target) => {opened.push([href,target]);return null;};
		try {
			document.getElementById('eckey').textContent = ${JSON.stringify(rotated.combinedKeyBase64)};
			text.textContent = '---------- ----';
			text.setAttribute('data-ectext', ${JSON.stringify(encryptText('DOM morph title', rotated))});
			link.setAttribute('data-eclink', ${JSON.stringify(encryptText('/morph/updated', rotated))});
			link.setAttribute('data-target', '_new');
			document.dispatchEvent(new Event('astro:page-load'));
			const click = new MouseEvent('click',{button:0,bubbles:true,cancelable:true});
			link.dispatchEvent(click);
			return {
				text: __astroRoots.get(text)?.textContent,
				closed: text.shadowRoot === null,
				textCipherGone: !text.hasAttribute('data-ectext'),
				linkCipherGone: !link.hasAttribute('data-eclink'),
				opened, prevented: click.defaultPrevented,
			};
		} finally { window.open = originalOpen; }
	})()`);
	assert.deepEqual(morphed, {
		text: 'DOM morph title',
		closed: true,
		textCipherGone: true,
		linkCipherGone: true,
		opened: [['/morph/updated', '_new']],
		prevented: true,
	});
	await send('Page.navigate', { url: base + '/main/index.html' });
	let main;
	for (let attempt = 0; attempt < 60; attempt++) {
		main = await evaluate(`(() => {
			const forced = document.querySelector('#forced-cloak-text');
			if (!forced || !window.__astroRoots) return null;
			return {
				plainTitle: document.querySelector('#plain-auto-title')?.textContent,
				plainTag: document.querySelector('#plain-auto-title')?.tagName,
				plainLink: document.querySelector('#plain-auto-link')?.getAttribute('href'),
				spanHostOnPlain: document.querySelector('#plain-with-span-host')?.tagName,
				forced: __astroRoots.get(forced)?.textContent,
				forcedClosed: forced.shadowRoot === null,
			};
		})()`);
		if (main?.forced === 'Forced encrypted title') break;
		await delay(100);
	}
	assert.deepEqual(main, {
		plainTitle: 'Main site visible title',
		plainTag: 'SPAN',
		plainLink: '/main/link',
		spanHostOnPlain: 'A',
		forced: 'Forced encrypted title',
		forcedClosed: true,
	});
	console.log(
		'PASS Astro browser: custom and native hosts, request keys, links and main-domain branch',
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
