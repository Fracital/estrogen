import assert from 'node:assert/strict';
import { createCipheriv } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { transform } from '@astrojs/compiler';
import {
	auditLightDomLeaks,
	canAttachShadow,
	cloakSubtree,
	defineCloakElements,
	fromBase64,
	getObfuscatedCiphertext,
	getOrCreateClosedShadow,
	holyDecrypt,
	holyDecryptJson,
	installShadowCloak,
	linkElementProps,
	loadDecryptionKey,
	makeDashPlaceholder,
	registerObfuscatedStrings,
	setCloakKeyProvider,
	setCloakRoot,
	setCloakStringMapProvider,
	setupCloakFlash,
	SHADOW_HOST_TAGS,
	textElementProps,
	toBase64,
} from '@sysce/estrogen/cloak';
import {
	buildEncryptedStringMap,
	cloakKeyMarkup,
	cloakLink,
	cloakStringsMarkup,
	cloakText,
	createEncryptionSession,
	createRequestCloak,
	encryptJson,
	encryptText,
} from '@sysce/estrogen/cloak/server';
import React, { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { compile } from 'svelte/compiler';

const require = createRequire(import.meta.url);

test('the npm build API passes explicit module paths and never guesses script scope', () => {
	const { buildArgs } = require('@sysce/estrogen');
	assert.deepEqual(
		buildArgs({
			dirs: 'dist',
			moduleGlobs: ['_astro/*.js', 'assets/modules/*.js'],
		}),
		[
			'--module-glob',
			'_astro/*.js',
			'--module-glob',
			'assets/modules/*.js',
			'dist',
		],
	);
	assert.deepEqual(buildArgs({ dirs: 'dist' }), ['dist']);
});

test('encrypted text round trips through both import and require', () => {
	const session = createEncryptionSession();
	const text = 'hello \u0000 世界 🪿';
	const ciphertext = encryptText(text, session);
	globalThis.__ESTROGEN_CLOAK_KEY__ = session.combinedKeyBase64;
	assert.equal(holyDecrypt(ciphertext), text);
	assert.equal(require('@sysce/estrogen/cloak').holyDecrypt(ciphertext), text);
	delete globalThis.__ESTROGEN_CLOAK_KEY__;
	assert.match(cloakKeyMarkup(session), /^<div id="eckey"/);
	assert.equal(session.key.length, 32);
	assert.equal(session.iv.length, 16);
});

test('ciphertext and 48-byte key match website2 and Fracital node:crypto format', () => {
	const session = createEncryptionSession();
	const text = 'text with spaces 世界';
	const nodeCipher = createCipheriv(
		'aes-256-cbc',
		Buffer.from(session.key),
		Buffer.from(session.iv),
	);
	const expected = Buffer.concat([
		nodeCipher.update(text, 'utf8'),
		nodeCipher.final(),
	]).toString('base64');
	assert.equal(encryptText(text, session), expected);
	assert.equal(
		session.combinedKeyBase64,
		Buffer.concat([Buffer.from(session.iv), Buffer.from(session.key)]).toString(
			'base64',
		),
	);
	globalThis.__ESTROGEN_CLOAK_KEY__ = session.combinedKeyBase64;
	try {
		assert.equal(holyDecrypt(expected), text);
	} finally {
		delete globalThis.__ESTROGEN_CLOAK_KEY__;
	}
});

test('Node session preserves Buffer fields for original site crypto helpers', () => {
	const node = require('@sysce/estrogen/cloak/server');
	const session = node.createEncryptionSession();
	assert.ok(Buffer.isBuffer(session.clientKey));
	assert.ok(Buffer.isBuffer(session.iv));
	assert.deepEqual(session.clientKey, Buffer.from(session.key));
	const cipher = createCipheriv('aes-256-cbc', session.clientKey, session.iv);
	const expected = Buffer.concat([
		cipher.update('compatible', 'utf8'),
		cipher.final(),
	]).toString('base64');
	assert.equal(node.encryptText('compatible', session), expected);
});

test('string registry treats __proto__ as an ordinary key without prototype pollution', () => {
	const map = JSON.parse('{"__proto__":"encrypted", "constructor":"other"}');
	registerObfuscatedStrings(map);
	assert.equal(getObfuscatedCiphertext('__proto__'), 'encrypted');
	assert.equal(getObfuscatedCiphertext('constructor'), 'other');
	assert.equal(getObfuscatedCiphertext('toString'), undefined);
	assert.equal(Object.prototype.encrypted, undefined);
});

test('host-provided key and string registry preserve legacy globals without aliases', () => {
	const session = createEncryptionSession();
	const cipher = encryptText('Legacy page text', session);
	const host = {
		legacyKey: session.combinedKeyBase64,
		legacyStrings: JSON.parse(
			'{"__proto__":"safe-cipher", "Legacy page text":"provided-cipher"}',
		),
	};
	setCloakKeyProvider(() => host.legacyKey);
	setCloakStringMapProvider(() => host.legacyStrings);
	try {
		assert.equal(holyDecrypt(cipher), 'Legacy page text');
		assert.equal(
			getObfuscatedCiphertext('Legacy page text'),
			'provided-cipher',
		);
		assert.equal(getObfuscatedCiphertext('__proto__'), 'safe-cipher');
		assert.equal(getObfuscatedCiphertext('toString'), undefined);
		assert.equal(Object.prototype['safe-cipher'], undefined);
		const nextSession = createEncryptionSession();
		host.legacyKey = nextSession.combinedKeyBase64;
		host.legacyStrings = { 'After navigation': 'rotated-cipher' };
		assert.equal(
			holyDecrypt(encryptText('After navigation', nextSession)),
			'After navigation',
		);
		assert.equal(getObfuscatedCiphertext('After navigation'), 'rotated-cipher');
		assert.equal(getObfuscatedCiphertext('Legacy page text'), undefined);
	} finally {
		setCloakKeyProvider(undefined);
		setCloakStringMapProvider(undefined);
	}
});

test('website2-style request locals and encrypted JSON keep one session per response', async () => {
	const first = createRequestCloak();
	const second = createRequestCloak();
	assert.notEqual(first.clientKey, second.clientKey);
	assert.equal(first.clientKey, first.session.combinedKeyBase64);
	assert.equal(first.keyMarkup(), cloakKeyMarkup(first.session));
	globalThis.__ESTROGEN_CLOAK_KEY__ = first.clientKey;
	assert.equal(
		holyDecrypt(await first.encryptText('website2 request')),
		'website2 request',
	);
	const value = { title: 'Hello 世界', count: 7, items: [true, null] };
	assert.deepEqual(holyDecryptJson(await first.encryptJson(value)), value);
	assert.deepEqual(holyDecryptJson(encryptJson(value, first.session)), value);
	assert.throws(
		() => encryptJson(undefined, first.session),
		/cannot be represented/,
	);
	delete globalThis.__ESTROGEN_CLOAK_KEY__;
});

test('script registry JSON cannot end the containing script', () => {
	const session = createEncryptionSession();
	const dangerous = '</script><script>alert("x")</script>\u2028&';
	const map = buildEncryptedStringMap(session, [
		dangerous,
		'ordinary',
		dangerous,
	]);
	const markup = cloakStringsMarkup(map);
	assert.equal((markup.match(/<script>/g) ?? []).length, 1);
	assert.equal((markup.match(/<\/script>/g) ?? []).length, 1);
	const context = { window: {} };
	runInNewContext(markup.slice(8, -9), context);
	assert.equal(
		context.window.__ESTROGEN_CLOAK_STRINGS__[dangerous],
		map[dangerous],
	);
});

test('plaintext labels and URLs are absent in server cloak markup', () => {
	const session = createEncryptionSession();
	const link = cloakLink('/private/path', 'Private label', session, '_blank');
	assert.doesNotMatch(link, /Private label|private\/path/i);
	assert.match(link, /<holy-text ciphertext="/);
	assert.match(link, /<holy-link href-cipher="/);
	assert.match(cloakText('Secret', session), />------<\/holy-text>/);
});

test('props preserve plaintext fallback but hide registered ciphertext values', () => {
	assert.deepEqual(
		textElementProps({ text: 'Hello world' }).placeholder,
		'Hello world',
	);
	assert.equal(
		textElementProps({ text: 'Hello world', ciphertext: 'a' }).placeholder,
		'----- -----',
	);
	assert.deepEqual(linkElementProps({ href: '/private', hrefCipher: 'b' }), {
		'href-cipher': 'b',
		href: undefined,
		target: undefined,
	});
	assert.doesNotThrow(() => defineCloakElements());
});

test('React SSR renders placeholders and never writes plaintext into attributes', () => {
	const { HolyText, HolyLink } = require('@sysce/estrogen/cloak/react');
	const html = renderToStaticMarkup(
		createElement(
			HolyLink,
			{ href: '/secret', hrefCipher: 'cipher', target: '_blank' },
			createElement(HolyText, { text: 'label secret', ciphertext: 'cipher' }),
		),
	);
	assert.match(html, /<holy-link/);
	assert.match(html, /<holy-text/);
	assert.doesNotMatch(html, /label secret|\/secret/);
	assert.match(html, /----- ------/);
});

test('React native anchor mode retains CSS and native href placeholders', () => {
	const { HolyLink } = require('@sysce/estrogen/cloak/react');
	const html = renderToStaticMarkup(
		createElement(HolyLink, {
			as: 'a',
			className: 'user-link',
			href: '/private/destination',
			encryptedHref: 'cipher',
			text: 'Private label',
			encryptedText: 'cipher',
		}),
	);
	assert.match(html, /^<a /);
	assert.match(html, /href="#"/);
	assert.match(html, /data-eclink="cipher"/);
	assert.match(html, /class="holy-link user-link"/);
	assert.match(html, /class="obfuscated-text"/);
	assert.doesNotMatch(html, /Private label|private\/destination/);
});

test('React migration helpers render legacy DOM hosts, prose and input placeholders', () => {
	const {
		HolyText,
		HolyLink,
		HolyProse,
		HolyInput,
		HolyRich,
		HolyDynamic,
	} = require('@sysce/estrogen/cloak/react');
	const html = renderToStaticMarkup(
		createElement(
			'main',
			null,
			createElement(HolyText, {
				as: 'h1',
				text: 'Secret heading',
				encrypted: 'cipher',
			}),
			createElement(HolyProse, {
				as: 'p',
				text: 'Private policy',
				encrypted: 'cipher',
			}),
			createElement(HolyInput, {
				placeholder: 'Private field',
				'aria-label': 'Secret search',
			}),
			createElement(HolyLink, {
				href: '/private/path',
				encryptedHref: 'cipher',
				text: 'Private link',
				encryptedText: 'cipher',
			}),
			createElement(
				HolyRich,
				null,
				'Visible',
				createElement(HolyDynamic, null, 123),
			),
		),
	);
	assert.match(html, /<h1/);
	assert.match(html, /<input/);
	assert.match(html, /<holy-link/);
	assert.match(html, /<holy-text/);
	assert.doesNotMatch(
		html,
		/Secret heading|Private policy|Private field|Secret search|Private link|private\/path/,
	);
	assert.match(html, /------ -------/);
	assert.match(html, /data-ectext="cipher"/);
	assert.match(html, /class="obfuscated-text"/);
	assert.match(html, /class="holy-prose"/);
	assert.match(html, /class="holy-rich"/);
	assert.match(html, /class="holy-dynamic">123<\/span>/);
});

test('Preact, Vue and Solid adapter entry points resolve without a browser', async () => {
	const preact = await import('@sysce/estrogen/cloak/preact');
	const vnode = preact.HolyText({ text: 'Hidden', ciphertext: 'cipher' });
	assert.equal(vnode.type, 'holy-text');
	assert.equal(vnode.props.children, '------');
	const vue = await import('@sysce/estrogen/cloak/vue');
	assert.equal(typeof vue.HolyLink.setup, 'function');
	const solid = await import('@sysce/estrogen/cloak/solid');
	assert.equal(typeof solid.HolyText, 'function');
});

test('Svelte and Astro component sources compile', async () => {
	const dist = fileURLToPath(new URL('../dist/esm/cloak/', import.meta.url));
	for (const name of ['HolyText', 'HolyLink']) {
		const svelte = resolve(dist, 'svelte', `${name}.svelte`);
		const astro = resolve(dist, 'astro', `${name}.astro`);
		assert.ok(
			compile(readFileSync(svelte, 'utf8'), {
				filename: svelte,
				generate: 'server',
			}).js.code,
		);
		assert.ok(
			(await transform(readFileSync(astro, 'utf8'), { filename: astro })).code,
		);
		assert.ok(readFileSync(`${svelte}.d.ts`, 'utf8').includes('Component'));
		assert.ok(
			readFileSync(`${astro}.d.ts`, 'utf8').includes('AstroComponentFactory'),
		);
	}
});

function createReactHookHarness() {
	const hooks = [];
	let cursor = 0;
	const pendingLayout = [];
	const pendingPassive = [];

	function depsChanged(prev, next) {
		if (!prev || !next || prev.length !== next.length) return true;
		for (let i = 0; i < prev.length; i++) {
			if (!Object.is(prev[i], next[i])) return true;
		}
		return false;
	}

	const dispatcher = {
		useRef(initial) {
			const idx = cursor++;
			if (!(idx in hooks)) hooks[idx] = { current: initial };
			return hooks[idx];
		},
		useMemo(factory, deps) {
			const idx = cursor++;
			const prev = hooks[idx];
			if (!prev || depsChanged(prev.deps, deps)) {
				const value = factory();
				hooks[idx] = { value, deps };
				return value;
			}
			return prev.value;
		},
		useCallback(fn, deps) {
			return dispatcher.useMemo(() => fn, deps);
		},
		useLayoutEffect(effect, deps) {
			const idx = cursor++;
			const prev = hooks[idx];
			if (!prev || depsChanged(prev.deps, deps)) {
				hooks[idx] = { deps, cleanup: prev?.cleanup };
				pendingLayout.push({ idx, effect });
			}
		},
		useEffect(effect, deps) {
			const idx = cursor++;
			const prev = hooks[idx];
			if (!prev || depsChanged(prev.deps, deps)) {
				hooks[idx] = { deps, cleanup: prev?.cleanup };
				pendingPassive.push({ idx, effect });
			}
		},
	};

	const internals =
		React.__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE;

	function render(fn) {
		cursor = 0;
		const prev = internals.H;
		internals.H = dispatcher;
		try {
			return fn();
		} finally {
			internals.H = prev;
		}
	}

	function flushQueue(queue) {
		while (queue.length > 0) {
			const item = queue.shift();
			hooks[item.idx].cleanup?.();
			hooks[item.idx].cleanup = item.effect();
		}
	}

	return {
		render,
		flushLayoutEffects: () => flushQueue(pendingLayout),
		flushEffects: () => flushQueue(pendingPassive),
	};
}

test('holyDecrypt caches key and plaintext and invalidates cache on key change', () => {
	const originalDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
	const sessionA = createEncryptionSession();
	const sessionB = createEncryptionSession();
	const cipherA = encryptText('Alpha secret', sessionA);
	const cipherB = encryptText('Beta secret', sessionB);
	let activeKey = sessionA.combinedKeyBase64;
	let providerCalls = 0;

	try {
		setCloakKeyProvider(() => {
			providerCalls++;
			return activeKey;
		});
		assert.equal(holyDecrypt(cipherA), 'Alpha secret');
		assert.equal(holyDecrypt(cipherA), 'Alpha secret');
		assert.equal(holyDecrypt(cipherA), 'Alpha secret');
		assert.equal(
			providerCalls,
			1,
			'holyDecrypt should not reload the key once cachedKey is loaded',
		);

		// Changing provider clears both cachedKey and decryptCache.
		activeKey = sessionB.combinedKeyBase64;
		setCloakKeyProvider(() => {
			providerCalls++;
			return activeKey;
		});
		assert.equal(
			holyDecrypt(cipherA),
			'',
			'stale plaintext from previous key must not be served after setCloakKeyProvider',
		);
		assert.equal(holyDecrypt(cipherB), 'Beta secret');

		// Reloading a different key via loadDecryptionKey() clears decryptCache.
		setCloakKeyProvider(undefined);
		let domKeyText = sessionA.combinedKeyBase64;
		let getElementCalls = 0;
		const root = {
			getElementById(id) {
				if (id !== 'eckey') return null;
				getElementCalls++;
				return { textContent: domKeyText };
			},
		};
		Object.defineProperty(globalThis, 'document', {
			value: { getElementById: () => null },
			writable: true,
			configurable: true,
			enumerable: true,
		});
		setCloakRoot(() => root);
		assert.equal(holyDecrypt(cipherA), 'Alpha secret');
		assert.equal(holyDecrypt(cipherA), 'Alpha secret');
		assert.equal(
			getElementCalls,
			1,
			'repeated decrypts should not re-query #eckey in the DOM',
		);

		// Mutate #eckey and explicitly reload key: cache must invalidate.
		domKeyText = sessionB.combinedKeyBase64;
		assert.equal(loadDecryptionKey(), true);
		assert.equal(
			holyDecrypt(cipherA),
			'',
			'stale plaintext must not be served after loadDecryptionKey loads a new key',
		);
		assert.equal(holyDecrypt(cipherB), 'Beta secret');

		// Calling setCloakRoot clears the cache even if the same ciphertext is requested.
		setCloakRoot(() => ({
			getElementById: (id) =>
				id === 'eckey' ? { textContent: sessionA.combinedKeyBase64 } : null,
		}));
		assert.equal(
			holyDecrypt(cipherB),
			'',
			'stale plaintext must not be served after setCloakRoot changes the key',
		);
		assert.equal(holyDecrypt(cipherA), 'Alpha secret');
	} finally {
		setCloakKeyProvider(undefined);
		setCloakRoot(undefined);
		if (!originalDoc) delete globalThis.document;
		else Object.defineProperty(globalThis, 'document', originalDoc);
	}
});

test('useHolyAttr applies attributes once on mount and avoids JSON.stringify', async () => {
	const { useHolyAttr } = await import('@sysce/estrogen/cloak/react');
	const session = createEncryptionSession();
	const originalStringify = JSON.stringify;
	let stringifyCalls = 0;
	JSON.stringify = (...args) => {
		stringifyCalls++;
		return originalStringify(...args);
	};

	const setCalls = [];
	const nodeA = {
		attrs: new Map(),
		setAttribute(name, value) {
			setCalls.push([this, name, value]);
			this.attrs.set(name, value);
		},
	};
	const nodeB = {
		attrs: new Map(),
		setAttribute(name, value) {
			setCalls.push([this, name, value]);
			this.attrs.set(name, value);
		},
	};

	try {
		setCloakKeyProvider(() => session.combinedKeyBase64);
		setCloakStringMapProvider(() => ({
			'Search games': encryptText('Search games', session),
			'Filter input': encryptText('Filter input', session),
			'Updated label': encryptText('Updated label', session),
		}));

		const harness = createReactHookHarness();
		const first = harness.render(() =>
			useHolyAttr({
				placeholder: 'Search games',
				'aria-label': 'Filter input',
			}),
		);
		assert.deepEqual(
			{ ...first.placeholder },
			{ placeholder: '------ -----', 'aria-label': '------ -----' },
		);

		// Simulate React mount commit: ref(node) runs, then useLayoutEffect runs.
		first.ref(nodeA);
		harness.flushLayoutEffects();
		assert.equal(
			setCalls.length,
			2,
			'mount should apply each attribute once, not twice',
		);
		assert.equal(nodeA.attrs.get('placeholder'), 'Search games');
		assert.equal(nodeA.attrs.get('aria-label'), 'Filter input');

		// Re-render with a fresh object holding identical values: zero DOM writes.
		const second = harness.render(() =>
			useHolyAttr({
				placeholder: 'Search games',
				'aria-label': 'Filter input',
			}),
		);
		harness.flushLayoutEffects();
		assert.equal(second.ref, first.ref, 'ref callback identity stays stable');
		assert.equal(second.placeholder, first.placeholder);
		assert.equal(setCalls.length, 2);

		// Re-render with changed values on the same node: applies once via layout effect.
		harness.render(() =>
			useHolyAttr({
				placeholder: 'Updated label',
				'aria-label': 'Filter input',
			}),
		);
		harness.flushLayoutEffects();
		assert.equal(setCalls.length, 4);
		assert.equal(nodeA.attrs.get('placeholder'), 'Updated label');

		// Swapping the DOM node applies once to the new node.
		second.ref(null);
		second.ref(nodeB);
		harness.flushLayoutEffects();
		assert.equal(setCalls.length, 6);
		assert.equal(nodeB.attrs.get('placeholder'), 'Updated label');

		assert.equal(
			stringifyCalls,
			0,
			'useHolyAttr should not call JSON.stringify on render',
		);
	} finally {
		JSON.stringify = originalStringify;
		setCloakKeyProvider(undefined);
		setCloakStringMapProvider(undefined);
	}
});

test('HolyDomText reuses ellipsis shadow DOM nodes and components are memoized', async () => {
	const { HolyDomText, HolyText } = await import('@sysce/estrogen/cloak/react');
	assert.equal(HolyDomText.$$typeof, Symbol.for('react.memo'));
	assert.equal(HolyText.$$typeof, Symbol.for('react.memo'));
	assert.equal(makeDashPlaceholder('Hello world'), '----- -----');
	assert.equal(makeDashPlaceholder('Hello world'), '----- -----');

	const originalDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
	const session = createEncryptionSession();
	const cipher1 = encryptText('First ellipsis text', session);
	const cipher2 = encryptText('Second ellipsis text', session);
	const cipher3 = encryptText('Plain shadow text', session);
	const cipher4 = encryptText('Ellipsis restored', session);

	const created = { style: 0, span: 0 };
	const shadow = {
		children: [],
		replaceCalls: 0,
		_textContent: '',
		get textContent() {
			return this._textContent;
		},
		set textContent(value) {
			this._textContent = value;
			this.children = [];
		},
		replaceChildren(...nodes) {
			this.replaceCalls++;
			this.children = nodes;
		},
	};
	let attachCalls = 0;
	const hostNode = {
		attachShadow({ mode }) {
			assert.equal(mode, 'closed');
			attachCalls++;
			return shadow;
		},
	};

	try {
		Object.defineProperty(globalThis, 'document', {
			value: {
				getElementById: () => null,
				createElement(tag) {
					if (tag === 'style') created.style++;
					if (tag === 'span') created.span++;
					return { tagName: tag.toUpperCase(), className: '', textContent: '' };
				},
			},
			writable: true,
			configurable: true,
			enumerable: true,
		});
		setCloakKeyProvider(() => session.combinedKeyBase64);

		const harness = createReactHookHarness();
		const el1 = harness.render(() =>
			HolyDomText.type({
				as: 'span',
				text: 'First ellipsis text',
				ciphertext: cipher1,
				ellipsis: true,
			}),
		);
		el1.props.ref.current = hostNode;
		harness.flushEffects();

		assert.equal(attachCalls, 1);
		assert.equal(created.style, 1);
		assert.equal(created.span, 1);
		assert.equal(shadow.replaceCalls, 1);
		const initialStyle = shadow.children[0];
		const initialSpan = shadow.children[1];
		assert.equal(initialSpan.className, 'holy-ellipsis');
		assert.equal(initialSpan.textContent, 'First ellipsis text');

		// Updating text in ellipsis mode reuses the existing style and span nodes.
		harness.render(() =>
			HolyDomText.type({
				as: 'span',
				text: 'Second ellipsis text',
				ciphertext: cipher2,
				ellipsis: true,
			}),
		);
		harness.flushEffects();

		assert.equal(attachCalls, 1);
		assert.equal(created.style, 1);
		assert.equal(created.span, 1);
		assert.equal(shadow.replaceCalls, 1);
		assert.equal(shadow.children[0], initialStyle);
		assert.equal(shadow.children[1], initialSpan);
		assert.equal(initialSpan.textContent, 'Second ellipsis text');

		// Turning ellipsis off writes directly to shadow.textContent.
		harness.render(() =>
			HolyDomText.type({
				as: 'span',
				text: 'Plain shadow text',
				ciphertext: cipher3,
				ellipsis: false,
			}),
		);
		harness.flushEffects();
		assert.equal(shadow.textContent, 'Plain shadow text');

		// Turning ellipsis back on rebuilds the style and span cleanly.
		harness.render(() =>
			HolyDomText.type({
				as: 'span',
				text: 'Ellipsis restored',
				ciphertext: cipher4,
				ellipsis: true,
			}),
		);
		harness.flushEffects();
		assert.equal(created.style, 2);
		assert.equal(created.span, 2);
		assert.equal(shadow.replaceCalls, 2);
		assert.equal(shadow.children[1].textContent, 'Ellipsis restored');
	} finally {
		setCloakKeyProvider(undefined);
		if (!originalDoc) delete globalThis.document;
		else Object.defineProperty(globalThis, 'document', originalDoc);
	}
});

test('AES-256-CBC decryptor matches node:crypto across block boundaries and caches failures', () => {
	const session = createEncryptionSession();
	let providerCalls = 0;
	setCloakKeyProvider(() => {
		providerCalls++;
		return session.combinedKeyBase64;
	});

	try {
		const samples = [
			'a',
			'123456789012345',
			'1234567890123456',
			'12345678901234567',
			'x'.repeat(32),
			'y'.repeat(48),
			'z'.repeat(1024),
			'hello \u0000 世界 🪿 café',
		];
		for (const sample of samples) {
			const cipher = createCipheriv(
				'aes-256-cbc',
				Buffer.from(session.key),
				Buffer.from(session.iv),
			);
			const expected = Buffer.concat([
				cipher.update(sample, 'utf8'),
				cipher.final(),
			]).toString('base64');
			assert.equal(holyDecrypt(expected), sample);
		}
		assert.equal(
			providerCalls,
			1,
			'all block sizes should reuse the single expanded key schedule',
		);

		// Invalid lengths and corrupt ciphertext fail cleanly and are negatively cached.
		const badCipher = toBase64(new Uint8Array(16));
		const shortCipher = toBase64(new Uint8Array(15));
		assert.equal(holyDecrypt(badCipher), '');
		const callsAfterFirstFailure = providerCalls;
		assert.equal(holyDecrypt(badCipher), '');
		assert.equal(holyDecrypt(badCipher), '');
		assert.equal(
			providerCalls,
			callsAfterFirstFailure,
			'repeated corrupt ciphertext calls must hit the negative cache without reloading the key',
		);
		assert.equal(holyDecrypt(shortCipher), '');
	} finally {
		setCloakKeyProvider(undefined);
	}
});

test('base64 chunked round-trip, Unicode makeDashPlaceholder, and empty-string registry fast path', () => {
	const large = new Uint8Array(20_000);
	for (let i = 0; i < large.length; i++) large[i] = i & 0xff;
	const encoded = toBase64(large);
	assert.deepEqual(fromBase64(encoded), large);

	assert.equal(
		makeDashPlaceholder('hello 世界 🪿\n\t ok'),
		'----- -- -\n\t --',
	);

	let providerCalls = 0;
	setCloakStringMapProvider(() => {
		providerCalls++;
		return { nonEmpty: 'cipher' };
	});
	try {
		assert.equal(getObfuscatedCiphertext(''), undefined);
		assert.equal(
			providerCalls,
			0,
			'empty string should short-circuit before calling stringMapProvider',
		);
		assert.equal(getObfuscatedCiphertext('nonEmpty'), 'cipher');
		assert.equal(providerCalls, 1);
	} finally {
		setCloakStringMapProvider(undefined);
	}
});

test('HolyDomText uses adoptedStyleSheets when supported and all React cloak wrappers are memoized', async () => {
	const {
		HolyDomText,
		HolyText,
		HolyRich,
		HolyDynamic,
		HolyProse,
		HolyInput,
		HolyLink,
		HolyNativeLink,
	} = await import('@sysce/estrogen/cloak/react');
	const memoSymbol = Symbol.for('react.memo');
	for (const component of [
		HolyDomText,
		HolyText,
		HolyRich,
		HolyDynamic,
		HolyProse,
		HolyInput,
		HolyLink,
		HolyNativeLink,
	]) {
		assert.equal(component.$$typeof, memoSymbol);
	}

	const originalDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
	const originalSheet = Object.getOwnPropertyDescriptor(
		globalThis,
		'CSSStyleSheet',
	);
	const session = createEncryptionSession();
	const cipher1 = encryptText('Adopted first', session);
	const cipher2 = encryptText('Adopted second', session);
	const cipher3 = encryptText('Plain text', session);

	let sheetConstructions = 0;
	class FakeStyleSheet {
		constructor() {
			sheetConstructions++;
			this.cssText = '';
		}
		replaceSync(css) {
			this.cssText = css;
		}
	}

	const created = { style: 0, span: 0 };
	const shadow = {
		adoptedStyleSheets: [],
		children: [],
		replaceCalls: 0,
		_textContent: '',
		get textContent() {
			return this._textContent;
		},
		set textContent(value) {
			this._textContent = value;
			this.children = [];
		},
		replaceChildren(...nodes) {
			this.replaceCalls++;
			this.children = nodes;
		},
	};
	const hostNode = {
		attachShadow() {
			return shadow;
		},
	};

	try {
		Object.defineProperty(globalThis, 'CSSStyleSheet', {
			value: FakeStyleSheet,
			writable: true,
			configurable: true,
			enumerable: true,
		});
		Object.defineProperty(globalThis, 'document', {
			value: {
				getElementById: () => null,
				createElement(tag) {
					if (tag === 'style') created.style++;
					if (tag === 'span') created.span++;
					return { tagName: tag.toUpperCase(), className: '', textContent: '' };
				},
			},
			writable: true,
			configurable: true,
			enumerable: true,
		});
		setCloakKeyProvider(() => session.combinedKeyBase64);

		const harness = createReactHookHarness();
		const el1 = harness.render(() =>
			HolyDomText.type({
				as: 'span',
				text: 'Adopted first',
				ciphertext: cipher1,
				ellipsis: true,
			}),
		);
		const el1Again = harness.render(() =>
			HolyDomText.type({
				as: 'span',
				text: 'Adopted first',
				ciphertext: cipher1,
				ellipsis: true,
			}),
		);
		assert.equal(
			el1.props.style,
			el1Again.props.style,
			'ellipsis host style should reuse the frozen constant when no style prop is passed',
		);

		el1.props.ref.current = hostNode;
		harness.flushEffects();
		assert.equal(sheetConstructions, 1);
		assert.equal(created.style, 0, 'adoptedStyleSheets avoids <style> nodes');
		assert.equal(created.span, 1);
		assert.equal(shadow.adoptedStyleSheets.length, 1);
		assert.equal(shadow.replaceCalls, 1);
		assert.equal(shadow.children[0].textContent, 'Adopted first');

		// Updating text reuses the same span and keeps the adopted stylesheet.
		harness.render(() =>
			HolyDomText.type({
				as: 'span',
				text: 'Adopted second',
				ciphertext: cipher2,
				ellipsis: true,
			}),
		);
		harness.flushEffects();
		assert.equal(created.style, 0);
		assert.equal(created.span, 1);
		assert.equal(shadow.replaceCalls, 1);
		assert.equal(shadow.children[0].textContent, 'Adopted second');

		// Leaving ellipsis mode clears adoptedStyleSheets.
		harness.render(() =>
			HolyDomText.type({
				as: 'span',
				text: 'Plain text',
				ciphertext: cipher3,
				ellipsis: false,
			}),
		);
		harness.flushEffects();
		assert.equal(shadow.adoptedStyleSheets.length, 0);
		assert.equal(shadow.textContent, 'Plain text');
	} finally {
		setCloakKeyProvider(undefined);
		if (!originalDoc) delete globalThis.document;
		else Object.defineProperty(globalThis, 'document', originalDoc);
		if (!originalSheet) delete globalThis.CSSStyleSheet;
		else Object.defineProperty(globalThis, 'CSSStyleSheet', originalSheet);
	}
});

test('setupCloakFlash flashes on load and Ctrl+E and dismisses after page ready + delay', async () => {
	const originalDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
	const originalWin = Object.getOwnPropertyDescriptor(globalThis, 'window');
	const listeners = new Map();
	const win = {
		addEventListener(name, fn) {
			const list = listeners.get(name) ?? [];
			list.push(fn);
			listeners.set(name, list);
		},
		removeEventListener(name, fn) {
			const list = listeners.get(name) ?? [];
			listeners.set(
				name,
				list.filter((item) => item !== fn),
			);
		},
	};
	const doc = { readyState: 'loading' };

	try {
		Object.defineProperty(globalThis, 'document', {
			value: doc,
			writable: true,
			configurable: true,
			enumerable: true,
		});
		Object.defineProperty(globalThis, 'window', {
			value: win,
			writable: true,
			configurable: true,
			enumerable: true,
		});

		let shows = 0;
		let hides = 0;
		const el = { hidden: true, style: { display: 'none' } };
		const handle = setupCloakFlash({
			element: el,
			dismissDelayMs: 40,
			onShow: () => shows++,
			onHide: () => hides++,
		});

		// Cloak is immediately visible while the site loads underneath.
		assert.equal(handle.isVisible(), true);
		assert.equal(el.hidden, false);
		assert.equal(shows, 1);
		assert.equal(hides, 0);

		// Fire window load -> cloak stays up for dismissDelayMs, then hides.
		doc.readyState = 'complete';
		for (const fn of listeners.get('load') ?? []) fn();
		assert.equal(handle.isVisible(), true);
		await new Promise((r) => setTimeout(r, 70));
		assert.equal(handle.isVisible(), false);
		assert.equal(el.hidden, true);
		assert.equal(hides, 1);

		// Pressing Ctrl+E flashes the cloak again and dismisses after dismissDelayMs.
		let prevented = false;
		for (const fn of listeners.get('keydown') ?? []) {
			fn({
				key: 'e',
				ctrlKey: true,
				metaKey: false,
				shiftKey: false,
				altKey: false,
				preventDefault() {
					prevented = true;
				},
			});
		}
		assert.equal(prevented, true);
		assert.equal(handle.isVisible(), true);
		assert.equal(shows, 2);
		await new Promise((r) => setTimeout(r, 70));
		assert.equal(handle.isVisible(), false);
		assert.equal(hides, 2);

		handle.destroy();
	} finally {
		if (!originalDoc) delete globalThis.document;
		else Object.defineProperty(globalThis, 'document', originalDoc);
		if (!originalWin) delete globalThis.window;
		else Object.defineProperty(globalThis, 'window', originalWin);
	}
});

test('canAttachShadow and SHADOW_HOST_TAGS match the DOM spec', () => {
	assert.equal(SHADOW_HOST_TAGS.has('span'), true);
	assert.equal(SHADOW_HOST_TAGS.has('div'), true);
	assert.equal(canAttachShadow('SPAN'), true);
	assert.equal(canAttachShadow('h1'), true);
	assert.equal(canAttachShadow('holy-text'), true);
	assert.equal(canAttachShadow('custom-card'), true);
	assert.equal(canAttachShadow('li'), false);
	assert.equal(canAttachShadow('a'), false);
	assert.equal(canAttachShadow('button'), false);
	assert.equal(canAttachShadow('option'), false);
	assert.equal(canAttachShadow('input'), false);
	assert.equal(canAttachShadow('label'), false);
	assert.equal(canAttachShadow('strong'), false);
});

test('HolyDomText wraps non-shadowable tags and reuses cached closed shadow roots', async () => {
	const { HolyDomText } = await import('@sysce/estrogen/cloak/react');
	const liHtml = renderToStaticMarkup(
		createElement(HolyDomText, {
			as: 'li',
			className: 'nav-item',
			text: 'Scramjet',
			ciphertext: 'cipher',
		}),
	);
	assert.match(liHtml, /^<li class="nav-item"><span /);
	assert.match(liHtml, /data-ectext="cipher"/);
	assert.doesNotMatch(liHtml, /Scramjet/);
	assert.match(liHtml, /--------/);

	const btnHtml = renderToStaticMarkup(
		createElement(HolyDomText, {
			as: 'button',
			className: 'engine-btn',
			text: 'Scramjet v3',
			ciphertext: 'cipher2',
		}),
	);
	assert.match(btnHtml, /^<button class="engine-btn"><span /);
	assert.doesNotMatch(btnHtml, /Scramjet/);

	let attachCalls = 0;
	const fakeShadow = { textContent: '' };
	const fakeHost = {
		attachShadow({ mode }) {
			assert.equal(mode, 'closed');
			attachCalls++;
			if (attachCalls > 1) throw new Error('already has shadow root');
			return fakeShadow;
		},
	};
	const first = getOrCreateClosedShadow(fakeHost);
	const second = getOrCreateClosedShadow(fakeHost);
	assert.equal(first, fakeShadow);
	assert.equal(second, fakeShadow);
	assert.equal(attachCalls, 1);

	const throwingHost = {
		attachShadow() {
			throw new Error('NotSupportedError');
		},
	};
	assert.equal(getOrCreateClosedShadow(throwingHost), null);
});

test('HolyProse mode="closed" writes plaintext into a closed shadow root', async () => {
	const { HolyProse } = await import('@sysce/estrogen/cloak/react');
	const session = createEncryptionSession();
	const cipher = encryptText('Scramjet prose secret', session);
	const shadow = { textContent: '' };
	const hostNode = {
		textContent: makeDashPlaceholder('Scramjet prose secret'),
		attachShadow({ mode }) {
			assert.equal(mode, 'closed');
			return shadow;
		},
	};
	try {
		setCloakKeyProvider(() => session.combinedKeyBase64);
		const harness = createReactHookHarness();
		const el = harness.render(() =>
			HolyProse.type({
				as: 'p',
				text: 'Scramjet prose secret',
				ciphertext: cipher,
				mode: 'closed',
			}),
		);
		el.props.ref.current = hostNode;
		harness.flushEffects();
		assert.equal(shadow.textContent, 'Scramjet prose secret');
		assert.equal(hostNode.textContent, '-------- ----- ------');
	} finally {
		setCloakKeyProvider(undefined);
	}
});

test('HolyTextElement scrubs light-DOM plaintext after reveal and re-scrubs on hydration update', async () => {
	const originalHTMLElement = Object.getOwnPropertyDescriptor(
		globalThis,
		'HTMLElement',
	);
	const originalCustomElements = Object.getOwnPropertyDescriptor(
		globalThis,
		'customElements',
	);
	const originalDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
	const originalMO = Object.getOwnPropertyDescriptor(
		globalThis,
		'MutationObserver',
	);
	const originalNav = Object.getOwnPropertyDescriptor(globalThis, 'navigator');

	let observerCb;
	class FakeMutationObserver {
		constructor(cb) {
			observerCb = cb;
		}
		observe() {}
		disconnect() {}
		takeRecords() {
			return [];
		}
	}

	class FakeHTMLElement {
		constructor() {
			this.attrs = new Map();
			this.textContent = '';
			this.isConnected = true;
			this.shadow = null;
		}
		getAttribute(name) {
			return this.attrs.get(name) ?? null;
		}
		hasAttribute(name) {
			return this.attrs.has(name);
		}
		attachShadow({ mode }) {
			assert.equal(mode, 'closed');
			this.shadow = {
				textNode: null,
				adoptedStyleSheets: [],
				get text() {
					return this.textNode ? this.textNode.data : '';
				},
				replaceChildren(node) {
					this.textNode = node;
				},
			};
			return this.shadow;
		}
	}

	try {
		Object.defineProperty(globalThis, 'HTMLElement', {
			value: FakeHTMLElement,
			configurable: true,
			writable: true,
		});
		Object.defineProperty(globalThis, 'customElements', {
			value: {
				get: () => undefined,
				define: () => {},
			},
			configurable: true,
			writable: true,
		});
		Object.defineProperty(globalThis, 'document', {
			value: {
				getElementById: () => null,
				createTextNode(data) {
					return { data };
				},
			},
			configurable: true,
			writable: true,
		});
		Object.defineProperty(globalThis, 'MutationObserver', {
			value: FakeMutationObserver,
			configurable: true,
			writable: true,
		});
		Object.defineProperty(globalThis, 'navigator', {
			value: { webdriver: false },
			configurable: true,
			writable: true,
		});

		const { HolyTextElement } = await import(
			`../dist/esm/cloak/elements.js?scrub=${Date.now()}`
		);
		const el = new HolyTextElement();
		el.textContent = 'Scramjet';
		el.connectedCallback();
		assert.equal(el.shadow.text, 'Scramjet');
		assert.equal(
			el.textContent,
			'--------',
			'light DOM must be scrubbed to dashes after reveal',
		);

		el.textContent = 'Hydrated';
		observerCb();
		assert.equal(el.shadow.text, 'Hydrated');
		assert.equal(el.textContent, '--------');
	} finally {
		if (!originalHTMLElement) delete globalThis.HTMLElement;
		else Object.defineProperty(globalThis, 'HTMLElement', originalHTMLElement);
		if (!originalCustomElements) delete globalThis.customElements;
		else
			Object.defineProperty(
				globalThis,
				'customElements',
				originalCustomElements,
			);
		if (!originalDoc) delete globalThis.document;
		else Object.defineProperty(globalThis, 'document', originalDoc);
		if (!originalMO) delete globalThis.MutationObserver;
		else Object.defineProperty(globalThis, 'MutationObserver', originalMO);
		if (!originalNav) delete globalThis.navigator;
		else Object.defineProperty(globalThis, 'navigator', originalNav);
	}
});

test('cloakSubtree, installShadowCloak, and auditLightDomLeaks scrub leaks safely', () => {
	const originalDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
	const originalMO = Object.getOwnPropertyDescriptor(
		globalThis,
		'MutationObserver',
	);

	class FakeText {
		constructor(data, parent = null) {
			this.nodeType = 3;
			this.data = data;
			this.parentNode = parent;
			this.parentElement = parent;
			this.childNodes = [];
		}
	}

	class FakeElement {
		constructor(tagName, attrs = {}) {
			this.nodeType = 1;
			this.tagName = tagName.toUpperCase();
			this.attrs = new Map(Object.entries(attrs));
			this.childNodes = [];
			this.parentNode = null;
			this.parentElement = null;
			this.shadow = null;
			this.contentEditable = 'inherit';
		}
		hasAttribute(name) {
			return this.attrs.has(name);
		}
		setAttribute(name, value) {
			this.attrs.set(name, value);
		}
		getAttribute(name) {
			return this.attrs.get(name) ?? null;
		}
		appendChild(child) {
			child.parentNode = this;
			child.parentElement = this;
			this.childNodes.push(child);
			return child;
		}
		replaceChild(newChild, oldChild) {
			const idx = this.childNodes.indexOf(oldChild);
			if (idx >= 0) {
				newChild.parentNode = this;
				newChild.parentElement = this;
				this.childNodes[idx] = newChild;
			}
			return oldChild;
		}
		get textContent() {
			return this.childNodes
				.map((c) => (c.nodeType === 3 ? c.data : c.textContent))
				.join('');
		}
		set textContent(value) {
			this.childNodes = [];
			if (value) this.appendChild(new FakeText(value, this));
		}
		attachShadow({ mode }) {
			assert.equal(mode, 'closed');
			this.shadow = {
				textNode: null,
				get text() {
					return this.textNode ? this.textNode.data : '';
				},
				replaceChildren(node) {
					this.textNode = node;
				},
			};
			return this.shadow;
		}
	}

	let observerCb;
	class FakeMO {
		constructor(cb) {
			observerCb = cb;
		}
		observe() {}
		disconnect() {}
		takeRecords() {
			return [];
		}
	}

	const body = new FakeElement('body');
	const span = new FakeElement('span');
	const spanText = new FakeText('Scramjet');
	span.appendChild(spanText);
	body.appendChild(span);

	const button = new FakeElement('button');
	button.appendChild(new FakeText('Scramjet v3'));
	body.appendChild(button);

	const script = new FakeElement('script');
	script.appendChild(new FakeText('const engine = "scramjet";'));
	body.appendChild(script);

	const style = new FakeElement('style');
	style.appendChild(new FakeText('/* scramjet */'));
	body.appendChild(style);

	const option = new FakeElement('option');
	option.appendChild(new FakeText('Scramjet option'));
	body.appendChild(option);

	const optOut = new FakeElement('div', { 'data-estrogen-no-cloak': '' });
	optOut.appendChild(new FakeText('Scramjet optout'));
	body.appendChild(optOut);

	try {
		Object.defineProperty(globalThis, 'document', {
			value: {
				body,
				createElement: (tag) => new FakeElement(tag),
				createTextNode: (data) => new FakeText(data),
			},
			configurable: true,
			writable: true,
		});
		Object.defineProperty(globalThis, 'MutationObserver', {
			value: FakeMO,
			configurable: true,
			writable: true,
		});

		const before = auditLightDomLeaks(body, ['scramjet']);
		assert.equal(before.length, 6);
		assert.equal(before.filter((l) => l.kind === 'script').length, 1);
		assert.equal(before.filter((l) => l.kind === 'style').length, 1);

		const handle = installShadowCloak({ root: body, patterns: ['scramjet'] });
		assert.equal(span.shadow.text, 'Scramjet');
		assert.equal(span.childNodes[0], spanText, 'same Text node stays in place');
		assert.equal(spanText.data, '');

		assert.equal(button.childNodes[0].tagName, 'SPAN');
		assert.equal(
			button.childNodes[0].hasAttribute('data-estrogen-cloaked'),
			true,
		);
		assert.equal(button.childNodes[0].shadow.text, 'Scramjet v3');
		assert.equal(button.textContent, '');

		assert.equal(script.textContent, 'const engine = "scramjet";');
		assert.equal(style.textContent, '/* scramjet */');
		assert.equal(option.textContent, 'Scramjet option');
		assert.equal(optOut.textContent, 'Scramjet optout');

		// Simulate characterData mutation on the in-place text node.
		spanText.data = 'Scramjet updated';
		observerCb([{ type: 'characterData', target: spanText }]);
		assert.equal(span.shadow.text, 'Scramjet updated');
		assert.equal(spanText.data, '');

		assert.equal(cloakSubtree(body, { patterns: ['scramjet'] }), 0);
		handle.disconnect();
	} finally {
		if (!originalDoc) delete globalThis.document;
		else Object.defineProperty(globalThis, 'document', originalDoc);
		if (!originalMO) delete globalThis.MutationObserver;
		else Object.defineProperty(globalThis, 'MutationObserver', originalMO);
	}
});

test('cloakStringsMarkup removes its own script element when document is present', () => {
	const session = createEncryptionSession();
	const map = buildEncryptedStringMap(session, ['Scramjet']);
	const markup = cloakStringsMarkup(map);
	let removed = false;
	const context = {
		window: {},
		document: {
			currentScript: {
				remove() {
					removed = true;
				},
			},
		},
	};
	runInNewContext(markup.slice(8, -9), context);
	assert.equal(
		context.window.__ESTROGEN_CLOAK_STRINGS__.Scramjet,
		map.Scramjet,
	);
	assert.equal(removed, true);
});
