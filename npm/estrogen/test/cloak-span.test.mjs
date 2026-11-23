import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import {
	createEncryptionSession,
	encryptText,
} from '@sysce/estrogen/cloak/server';
import { setupSpanCloak as namedSetupSpanCloak } from '@sysce/estrogen/cloak/span';

const require = createRequire(import.meta.url);

test('span client can be imported as a public ESM and CJS entry', () => {
	assert.equal(typeof namedSetupSpanCloak, 'function');
	assert.equal(
		typeof require('@sysce/estrogen/cloak/span').setupSpanCloak,
		'function',
	);
	assert.equal(
		typeof require('@sysce/estrogen/cloak').refreshSpanCloak,
		'function',
	);
});

class Span {
	constructor(attributes = {}) {
		this.attributes = new Map(Object.entries(attributes));
		this.listeners = new Map();
		this.shadowMode = null;
		this.shadowText = null;
	}
	getAttribute(name) {
		return this.attributes.get(name) ?? null;
	}
	setAttribute(name, value) {
		this.attributes.set(name, value);
	}
	removeAttribute(name) {
		this.attributes.delete(name);
	}
	addEventListener(name, listener) {
		const callbacks = this.listeners.get(name) ?? [];
		callbacks.push(listener);
		this.listeners.set(name, callbacks);
	}
	attachShadow({ mode }) {
		if (this.shadowMode !== null) {
			throw new Error('A closed shadow root is already attached');
		}
		this.shadowMode = mode;
		return {
			replaceChildren: (node) => {
				this.shadowText = node.textContent;
			},
		};
	}
	click(name, options = {}) {
		const event = {
			button: 0,
			ctrlKey: false,
			metaKey: false,
			shiftKey: false,
			defaultPrevented: false,
			preventDefault() {
				this.defaultPrevented = true;
			},
			...options,
		};
		for (const fn of this.listeners.get(name) ?? []) fn(event);
		return event;
	}
}

test('website2 span hosts decrypt once, retain navigation and rotate with Astro keys', async () => {
	const { setupSpanCloak, refreshSpanCloak } =
		await import('../dist/esm/cloak/span.js');
	// Node 24 provides navigator as a configurable getter without a setter.
	// Save the complete descriptors so the test restores Node's own globals.
	const names = ['document', 'window', 'navigator'];
	const original = Object.fromEntries(
		names.map((name) => [
			name,
			Object.getOwnPropertyDescriptor(globalThis, name),
		]),
	);
	const opened = [];
	const navigated = [];
	const listeners = new Map();
	const document = {
		spans: [],
		getElementById() {
			return null;
		},
		querySelectorAll(selector) {
			const name =
				selector === 'span[data-ectext]' ? 'data-ectext' : 'data-eclink';
			return this.spans.filter((item) => item.getAttribute(name) !== null);
		},
		createTextNode(text) {
			return { textContent: text };
		},
		addEventListener(name, callback) {
			const callbacks = listeners.get(name) ?? [];
			callbacks.push(callback);
			listeners.set(name, callbacks);
		},
	};
	const window = {
		open(href, target) {
			opened.push([href, target]);
		},
		location: {
			assign(href) {
				navigated.push(`native:${href}`);
			},
		},
	};
	try {
		for (const [name, value] of Object.entries({
			document,
			window,
			navigator: { webdriver: false },
		})) {
			Object.defineProperty(globalThis, name, {
				value,
				writable: true,
				configurable: true,
				enumerable: true,
			});
		}
		const first = createEncryptionSession();
		globalThis.__ESTROGEN_CLOAK_KEY__ = first.combinedKeyBase64;
		const title = new Span({
			'data-ectext': encryptText('First request secret', first),
		});
		const link = new Span({
			'data-eclink': encryptText('/first/request', first),
		});
		const targeted = new Span({
			'data-eclink': encryptText('/external/target', first),
			'data-target': '_new',
		});
		document.spans = [title, link, targeted];
		setupSpanCloak((href) => navigated.push(href));
		setupSpanCloak();
		assert.equal(listeners.get('astro:page-load').length, 1);
		assert.equal(title.shadowMode, 'closed');
		assert.equal(title.shadowText, 'First request secret');
		assert.equal(title.getAttribute('data-ectext'), null);
		assert.equal(link.getAttribute('data-eclink'), null);
		assert.equal(targeted.getAttribute('data-target'), null);

		assert.equal(link.click('click').defaultPrevented, true);
		assert.deepEqual(navigated, ['/first/request']);
		link.click('click', { ctrlKey: true });
		link.click('click', { metaKey: true });
		link.click('mouseup', { button: 1 });
		assert.deepEqual(opened, [
			['/first/request', '_blank'],
			['/first/request', '_blank'],
			['/first/request', '_blank'],
		]);
		targeted.click('click');
		assert.deepEqual(opened.at(-1), ['/external/target', '_new']);
		refreshSpanCloak();
		assert.equal(
			link.listeners.get('click').length,
			1,
			'do not attach listeners twice',
		);

		const second = createEncryptionSession();
		globalThis.__ESTROGEN_CLOAK_KEY__ = second.combinedKeyBase64;
		// Astro's DOM morph may retain the host nodes while changing their
		// encrypted props. Reuse the closed root and the existing click handler.
		title.setAttribute(
			'data-ectext',
			encryptText('Same host new text', second),
		);
		link.setAttribute(
			'data-eclink',
			encryptText('/same-host/new-route', second),
		);
		document.spans = [title, link];
		refreshSpanCloak();
		assert.equal(title.shadowText, 'Same host new text');
		assert.equal(link.listeners.get('click').length, 1);
		link.click('click');
		assert.equal(navigated.at(-1), '/same-host/new-route');

		const nextTitle = new Span({
			'data-ectext': encryptText('Next page title', second),
		});
		const nextLink = new Span({
			'data-eclink': encryptText('/second/request', second),
		});
		document.spans = [nextTitle, nextLink];
		for (const callback of listeners.get('astro:page-load')) callback();
		assert.equal(nextTitle.shadowText, 'Next page title');
		nextLink.click('click');
		assert.equal(navigated.at(-1), '/second/request');

		globalThis.navigator.webdriver = true;
		const botText = new Span({
			'data-ectext': encryptText('Never reveal to bot', second),
		});
		const botLink = new Span({
			'data-eclink': encryptText('/bot-can-navigate', second),
		});
		document.spans = [botText, botLink];
		refreshSpanCloak();
		assert.equal(botText.shadowMode, null);
		botLink.click('click');
		assert.equal(navigated.at(-1), '/bot-can-navigate');
		globalThis.navigator.webdriver = false;
		refreshSpanCloak();
		assert.equal(botText.shadowText, 'Never reveal to bot');
	} finally {
		delete globalThis.__ESTROGEN_CLOAK_KEY__;
		for (const [name, descriptor] of Object.entries(original)) {
			if (!descriptor) delete globalThis[name];
			else Object.defineProperty(globalThis, name, descriptor);
		}
	}
});
