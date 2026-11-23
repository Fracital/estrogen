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
	defineCloakElements,
	getObfuscatedCiphertext,
	holyDecrypt,
	holyDecryptJson,
	linkElementProps,
	registerObfuscatedStrings,
	setCloakKeyProvider,
	setCloakStringMapProvider,
	textElementProps,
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
