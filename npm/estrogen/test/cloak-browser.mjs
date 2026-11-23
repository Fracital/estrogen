// Real-browser smoke for the web component contract. Connect to an existing
// Chrome DevTools Protocol endpoint; do not start another browser process.
// Run with ESTROGEN_CDP=http://127.0.0.1:PORT node test/cloak-browser.mjs.
import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { build } from 'esbuild';
import {
	createEncryptionSession,
	encryptText,
} from '../dist/esm/cloak/server.js';

const endpoint = process.env.ESTROGEN_CDP;
if (!endpoint) {
	console.log(
		'SKIP cloak browser smoke (set ESTROGEN_CDP to an existing CDP endpoint)',
	);
	process.exit(0);
}
if (typeof WebSocket !== 'function') {
	console.log(
		'SKIP cloak browser smoke (this Node version has no WebSocket client)',
	);
	process.exit(0);
}

let target;
let browser;
try {
	const created = await fetch(`${endpoint}/json/new?about:blank`, {
		method: 'PUT',
	});
	assert.equal(created.status, 200, 'CDP must permit a fresh isolated tab');
	target = await created.json();
	browser = new WebSocket(target.webSocketDebuggerUrl);
	await new Promise((resolve, reject) => {
		browser.addEventListener('open', resolve, { once: true });
		browser.addEventListener('error', reject, { once: true });
	});

	let id = 0;
	const pending = new Map();
	browser.addEventListener('message', ({ data }) => {
		const response = JSON.parse(data);
		const request = pending.get(response.id);
		if (!request) return;
		pending.delete(response.id);
		if (response.error)
			request.reject(new Error(JSON.stringify(response.error)));
		else request.resolve(response.result);
	});
	function send(method, params = {}) {
		return new Promise((resolve, reject) => {
			const requestId = ++id;
			pending.set(requestId, { resolve, reject });
			browser.send(JSON.stringify({ id: requestId, method, params }));
		});
	}
	async function evaluate(expression) {
		const result = await send('Runtime.evaluate', {
			expression,
			returnByValue: true,
			awaitPromise: true,
		});
		if (result.exceptionDetails) {
			throw new Error(
				result.exceptionDetails.text + ': ' + JSON.stringify(result.result),
			);
		}
		return result.result.value;
	}

	await send('Page.enable');
	await send('Runtime.enable');
	await send('Page.navigate', {
		url: 'data:text/html,<html><body></body></html>',
	});
	await delay(200);
	// Inspect closed roots only through a test-owned intercept before registration.
	await evaluate(`
		window.__cloakRoots = new WeakMap();
		Object.defineProperty(navigator, 'webdriver', { value: false, configurable: true });
		const oldAttach = Element.prototype.attachShadow;
		Element.prototype.attachShadow = function(options) {
			const root = oldAttach.call(this, options);
			window.__cloakRoots.set(this, root);
			return root;
		};
	`);

	const bundle = await build({
		entryPoints: [new URL('../src/cloak/index.ts', import.meta.url).pathname],
		bundle: true,
		write: false,
		platform: 'browser',
		format: 'iife',
		target: 'es2022',
		globalName: 'EstrogenCloak',
		logLevel: 'silent',
	});
	await evaluate(bundle.outputFiles[0].text);

	const session = createEncryptionSession();
	const textCipher = encryptText('Secret text', session);
	const nextCipher = encryptText('Updated text', session);
	const hrefCipher = encryptText('/hidden/link', session);
	const testResult = await evaluate(`(async () => {
		const key = ${JSON.stringify(session.combinedKeyBase64)};
		const first = ${JSON.stringify(textCipher)};
		const next = ${JSON.stringify(nextCipher)};
		const href = ${JSON.stringify(hrefCipher)};
		document.body.innerHTML = '<div id="eckey" hidden>' + key + '</div>' +
			'<holy-text id="secret" ciphertext="' + first + '">------ ----</holy-text>' +
			'<holy-text id="plain">Original</holy-text>' +
			'<holy-link id="link" href-cipher="' + href + '" target="_blank">Link</holy-link>';
		const secret = document.querySelector('#secret');
		const plain = document.querySelector('#plain');
		const link = document.querySelector('#link');
		const anchor = __cloakRoots.get(link).querySelector('a');
		const initial = __cloakRoots.get(secret).textContent;
		const closed = secret.shadowRoot === null && link.shadowRoot === null;
		secret.setAttribute('data-ectext', next);
		secret.removeAttribute('ciphertext');
		const afterCipher = __cloakRoots.get(secret).textContent;
		plain.textContent = 'Hydrated';
		await new Promise(resolve => setTimeout(resolve, 0));
		const afterHydration = __cloakRoots.get(plain).textContent;
		anchor.dispatchEvent(new PointerEvent('pointerenter'));
		const pointerHref = anchor.getAttribute('href');
		const modified = new MouseEvent('click', { cancelable: true, ctrlKey: true });
		anchor.dispatchEvent(modified);
		const modifierPreserved = !modified.defaultPrevented;
		anchor.dispatchEvent(new Event('blur'));
		const hiddenHref = anchor.getAttribute('href');
		EstrogenCloak.defineCloakElements({ text: 'another-holy-text', link: 'another-holy-link' });
		EstrogenCloak.defineCloakElements({ text: 'another-holy-text', link: 'another-holy-link' });
		return {
			initial, afterCipher, afterHydration, pointerHref,
			modifierPreserved, hiddenHref, closed,
			customTags: !!customElements.get('another-holy-text') && !!customElements.get('another-holy-link')
		};
	})()`);
	assert.deepEqual(testResult, {
		initial: 'Secret text',
		afterCipher: 'Updated text',
		afterHydration: 'Hydrated',
		pointerHref: '/hidden/link',
		modifierPreserved: true,
		hiddenHref: '#',
		closed: true,
		customTags: true,
	});
	// An Astro transition replaces #eckey with a fresh request key. Newly
	// inserted elements must use that key, not a cached previous-page key.
	const nextSession = createEncryptionSession();
	const transitionCipher = encryptText('Second request text', nextSession);
	const transition = await evaluate(`(() => {
			document.querySelector('#eckey').textContent = ${JSON.stringify(nextSession.combinedKeyBase64)};
			const tag = document.createElement('holy-text');
			tag.setAttribute('ciphertext', ${JSON.stringify(transitionCipher)});
			tag.textContent = '------ ------- ----';
			document.body.append(tag);
			document.dispatchEvent(new Event('astro:page-load'));
			return {
				closed: tag.shadowRoot === null,
				text: __cloakRoots.get(tag)?.textContent,
			};
		})()`);
	assert.deepEqual(transition, { closed: true, text: 'Second request text' });
	console.log(
		'PASS cloak browser: closed roots, cipher refresh, hydration, link modifiers, aliases and Astro key rotation',
	);
} finally {
	if (browser) browser.close();
	if (target) {
		await fetch(`${endpoint}/json/close/${target.id}`).catch(() => {});
	}
}
