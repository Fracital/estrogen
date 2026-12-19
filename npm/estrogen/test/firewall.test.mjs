import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';
import {
	detectBot,
	evaluateSignals,
	FIREWALL_PAGE_CSS,
	FIREWALL_WIDGET_CSS,
	generateRayId,
	isValidRayId,
	renderInterstitialMarkup,
	renderWidgetMarkup,
	sha256Hex,
	solvePow,
	verifyPow,
} from '@sysce/estrogen/firewall';
import {
	createFirewall,
	isBlockedUserAgent,
} from '@sysce/estrogen/firewall/server';

const require = createRequire(import.meta.url);

test('firewall ESM and CJS entry points resolve and generate valid 16-hex Ray IDs', () => {
	const cjs = require('@sysce/estrogen/firewall');
	const cjsServer = require('@sysce/estrogen/firewall/server');
	assert.equal(typeof cjs.generateRayId, 'function');
	assert.equal(typeof cjsServer.createFirewall, 'function');

	const a = generateRayId();
	const b = generateRayId();
	assert.ok(isValidRayId(a), `expected 16-hex ray id, got ${a}`);
	assert.ok(isValidRayId(b));
	assert.notEqual(a, b);
	assert.equal(isValidRayId('not-a-ray-id'), false);
	assert.equal(isValidRayId('A6693DF82E9D150B'), false);
});

test('pure-JS SHA-256 matches node:crypto and PoW solver verifies cleanly', async () => {
	for (const sample of [
		'',
		'abc',
		'a6693df82e9d150b:nonce:42',
		'x'.repeat(55),
		'x'.repeat(56),
		'x'.repeat(64),
		'hello 世界 🪿 '.repeat(20),
	]) {
		const expected = createHash('sha256').update(sample, 'utf8').digest('hex');
		assert.equal(sha256Hex(sample), expected);
	}

	const rayId = generateRayId();
	const nonce = generateRayId();
	const solution = await solvePow(rayId, nonce, 10);
	assert.equal(verifyPow(rayId, nonce, solution.counter, 10), true);
	assert.equal(verifyPow(rayId, nonce, -1, 10), false);
	assert.equal(
		verifyPow(rayId, '0000000000000000', solution.counter, 10),
		false,
	);
});

test('bot detection scores hard automation, spoofing, and soft environment signals', async () => {
	const clean = evaluateSignals([
		{ id: 'webdriver', weight: 100, hard: true, triggered: false },
		{ id: 'software-webgl', weight: 25, triggered: true },
	]);
	assert.equal(clean.verdict, 'human');
	assert.equal(clean.score, 25);
	assert.equal(clean.hardFail, false);

	const suspect = evaluateSignals([
		{ id: 'zero-outer-dims', weight: 45, triggered: true },
	]);
	assert.equal(suspect.verdict, 'suspect');
	assert.equal(suspect.hardFail, false);

	const hardBot = evaluateSignals([
		{ id: 'webdriver', weight: 100, hard: true, triggered: true },
	]);
	assert.equal(hardBot.verdict, 'bot');
	assert.equal(hardBot.hardFail, true);

	// Test live detectBot() against mocked globals for Playwright and untrusted clicks.
	const origNav = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
	try {
		globalThis.__playwright__binding__ = () => {};
		const pw = await detectBot();
		assert.equal(pw.verdict, 'bot');
		assert.equal(pw.hardFail, true);
		assert.ok(
			pw.signals.some((s) => s.id === 'automation-global' && s.triggered),
		);
	} finally {
		delete globalThis.__playwright__binding__;
		if (origNav) Object.defineProperty(globalThis, 'navigator', origNav);
	}

	const untrusted = await detectBot({
		interaction: {
			trusted: false,
			elapsedMs: 500,
			pointerMoves: 10,
			keyboard: false,
			clientX: 120,
			clientY: 220,
		},
	});
	assert.equal(untrusted.verdict, 'bot');
	assert.ok(
		untrusted.signals.some(
			(s) => s.id === 'untrusted-interaction' && s.triggered,
		),
	);
});

test('server firewall issues signed challenges, verifies PoW, rejects replays, and validates clearance cookies', async () => {
	const fw = createFirewall({
		secret: 'super-secret-firewall-signing-key-32b',
		difficulty: 8,
		siteName: 'fracital.example',
		brandName: 'Estrogen',
	});

	const ua =
		'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36';
	const challenge = await fw.issueChallenge();
	assert.ok(isValidRayId(challenge.rayId));
	assert.ok(isValidRayId(challenge.nonce));
	assert.equal(challenge.difficulty, 8);

	const sol = await solvePow(
		challenge.rayId,
		challenge.nonce,
		challenge.difficulty,
	);

	// Tampered signature rejected.
	const badSig = await fw.verifySubmission(
		{
			...challenge,
			signature: '0'.repeat(64),
			counter: sol.counter,
			verdict: 'human',
			score: 0,
			trusted: true,
		},
		ua,
	);
	assert.equal(badSig.ok, false);
	assert.match(badSig.reason, /signature/);

	// Bot verdict rejected (use a fresh challenge so nonce is unconsumed).
	const botChallenge = await fw.issueChallenge();
	const botSol = await solvePow(
		botChallenge.rayId,
		botChallenge.nonce,
		botChallenge.difficulty,
	);
	const botRes = await fw.verifySubmission(
		{
			...botChallenge,
			counter: botSol.counter,
			verdict: 'bot',
			score: 100,
			trusted: true,
		},
		ua,
	);
	assert.equal(botRes.ok, false);
	assert.match(botRes.reason, /bot detection/);

	// Valid submission succeeds and issues a UA-bound HttpOnly clearance cookie.
	const ok = await fw.verifySubmission(
		{
			...challenge,
			counter: sol.counter,
			verdict: 'human',
			score: 0,
			trusted: true,
		},
		ua,
	);
	assert.equal(ok.ok, true);
	assert.equal(ok.rayId, challenge.rayId);
	assert.match(ok.setCookie, /^__estrogen_fw=/);
	assert.match(ok.setCookie, /HttpOnly/);
	assert.match(ok.setCookie, /Secure/);

	const cookiePair = ok.setCookie.split(';')[0];
	assert.equal(await fw.hasClearance(cookiePair, ua), true);
	assert.equal(await fw.hasClearance(cookiePair, 'Other-UA/1.0'), false);
	assert.equal(await fw.hasClearance(`${cookiePair}tampered`, ua), false);
	assert.equal(await fw.hasClearance(undefined, ua), false);

	// Replaying the same challenge nonce is rejected.
	const replay = await fw.verifySubmission(
		{
			...challenge,
			counter: sol.counter,
			verdict: 'human',
			score: 0,
			trusted: true,
		},
		ua,
	);
	assert.equal(replay.ok, false);
	assert.match(replay.reason, /replay/);
});

test('interstitial HTML obfuscates challenge copy/script by default and uses site favicon', async () => {
	const fw = createFirewall({
		secret: 'another-secret-firewall-signing-key-32b',
		difficulty: 10,
	});
	const { html, rayId } = await fw.renderInterstitialHtml({
		siteName: 'fracit.al<script>alert(1)</script>',
		brandName: 'Estrogen',
		theme: 'dark',
		mode: 'interactive',
	});

	assert.ok(isValidRayId(rayId));
	assert.match(html, /<title>Just a moment\.\.\.<\/title>/);
	assert.match(html, /Enable JavaScript and cookies to continue/);
	// Shipped HTML must not leak plaintext challenge copy or bot-detection keywords.
	assert.doesNotMatch(html, /Performing security verification/);
	assert.doesNotMatch(html, /Verify you are human/);
	assert.doesNotMatch(html, /navigator\.webdriver/);
	assert.doesNotMatch(html, /HeadlessChrome/);
	assert.doesNotMatch(html, /fracit\.al/);

	// Executing the obfuscated inline loader decodes the full 1:1 interstitial.
	const scriptMatch = html.match(/<script>([\s\S]*)<\/script>/);
	assert.ok(scriptMatch, 'expected inline obfuscated loader script');
	const appendedStyles = [];
	const mockDoc = {
		head: {
			appendChild(el) {
				appendedStyles.push(el.textContent);
			},
		},
		body: { innerHTML: '' },
		currentScript: null,
		createElement() {
			return { textContent: '' };
		},
		addEventListener() {},
		querySelector() {
			return null;
		},
	};
	runInNewContext(scriptMatch[1], {
		document: mockDoc,
		window: {},
		navigator: { userAgent: 'Mozilla/5.0', languages: ['en-US'] },
		screen: { width: 1440, height: 900, colorDepth: 24 },
		atob,
		TextDecoder,
		TextEncoder,
		Uint8Array,
		Uint32Array,
		DataView,
		JSON,
		Date,
		Math,
		setTimeout,
	});

	assert.equal(appendedStyles.length, 1);
	assert.match(mockDoc.body.innerHTML, /Performing security verification/);
	assert.match(mockDoc.body.innerHTML, /Verify you are human/);
	assert.match(
		mockDoc.body.innerHTML,
		new RegExp(`Ray ID: <span class="efw-ray">${rayId}<\\/span>`),
	);
	assert.match(mockDoc.body.innerHTML, /src="\/favicon\.ico"/);
	assert.doesNotMatch(mockDoc.body.innerHTML, /fracit\.al<script>/);
	assert.ok(
		mockDoc.body.innerHTML.includes(
			'fracit.al&lt;script&gt;alert(1)&lt;/script&gt;',
		),
	);

	// Plain mode (obfuscate: false) and custom siteIconUrl still work.
	const plain = await fw.renderInterstitialHtml({
		siteName: 'systemya.example',
		siteIconUrl: '/img/logo.png',
		obfuscate: false,
	});
	assert.match(plain.html, /src="\/img\/logo\.png"/);
	assert.match(plain.html, /Performing security verification/);

	const widget = renderWidgetMarkup({ status: 'idle', theme: 'light' });
	assert.match(widget, /data-status="idle"/);
	assert.match(widget, /efw-theme-light/);

	const fragment = renderInterstitialMarkup({
		siteName: 'systemya.example',
		rayId,
	});
	assert.match(fragment, /systemya\.example/);
	assert.match(fragment, /src="\/favicon\.ico"/);

	// Shipped CSS and obfuscated HTML are single-line minified.
	assert.equal(FIREWALL_WIDGET_CSS.includes('\n'), false);
	assert.equal(FIREWALL_PAGE_CSS.includes('\n'), false);
	assert.equal(html.includes('\n'), false);
});

test('server firewall blocks curl, scrapers, and headerless spoofed clients', async () => {
	const fw = createFirewall({
		secret: 'curl-blocking-firewall-secret-key-32b',
		difficulty: 8,
	});

	for (const ua of [
		'',
		'curl/8.5.0',
		'Wget/1.21.4',
		'python-requests/2.32.3',
		'Go-http-client/2.0',
		'Mozilla/5.0 HeadlessChrome/131.0.0.0',
	]) {
		assert.equal(isBlockedUserAgent(ua), true, `expected blocked UA: ${ua}`);
		const decision = await fw.checkRequest({ userAgent: ua });
		assert.equal(decision.action, 'block');
		assert.ok(isValidRayId(decision.rayId));
	}

	// Spoofed browser UA with curl-like Accept: */* and no browser headers is blocked.
	const spoofed = await fw.checkRequest({
		userAgent: 'Mozilla/5.0 (X11; Linux x86_64) Chrome/131.0.0.0',
		accept: '*/*',
	});
	assert.equal(spoofed.action, 'block');
	assert.match(spoofed.reason, /missing browser headers/);

	// Normal browser navigation gets challenged (and allowed once cleared).
	const browserUa =
		'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36';
	const nav = await fw.checkRequest({
		userAgent: browserUa,
		accept: 'text/html,application/xhtml+xml',
		acceptLanguage: 'en-US,en;q=0.9',
		secFetchMode: 'navigate',
		secFetchDest: 'document',
	});
	assert.equal(nav.action, 'challenge');

	// Even with a valid PoW, curl cannot pass verifySubmission.
	const ch = await fw.issueChallenge();
	const sol = await solvePow(ch.rayId, ch.nonce, ch.difficulty);
	const curlSubmit = await fw.verifySubmission(
		{
			...ch,
			counter: sol.counter,
			verdict: 'human',
			score: 0,
			trusted: true,
		},
		'curl/8.5.0',
	);
	assert.equal(curlSubmit.ok, false);
	assert.match(curlSubmit.reason, /blocked user agent/);

	const blocked = fw.renderBlockedHtml();
	assert.ok(isValidRayId(blocked.rayId));
	assert.match(blocked.html, /Access denied/);
	assert.equal(blocked.html.includes('\n'), false);
});

test('devGate fallback skips PoW/bot blocking in non-production and is ignored in production', async () => {
	const prevNodeEnv = process.env.NODE_ENV;
	const prevDevGate = process.env.ESTROGEN_FIREWALL_DEV_GATE;
	try {
		process.env.NODE_ENV = 'development';
		delete process.env.ESTROGEN_FIREWALL_DEV_GATE;

		const fw = createFirewall({
			secret: 'dev-gate-firewall-secret-key-32bytes',
			devGate: true,
			devConfirmPath: '/__custom_fw/dev-confirm',
		});

		const headlessUa = 'Mozilla/5.0 HeadlessChrome/131.0.0.0';
		const before = await fw.checkRequest({ userAgent: headlessUa });
		assert.equal(before.action, 'challenge');

		const { html, rayId, challenge } = await fw.renderInterstitialHtml({
			siteName: 'dev.local',
		});
		assert.ok(isValidRayId(rayId));
		assert.equal(challenge.difficulty, 0);
		assert.match(html, /retarded-captcha/);
		assert.match(html, /challenge-popup/);
		assert.match(html, /data-traitor/);
		assert.match(html, /\/__custom_fw\/dev-confirm/);
		assert.doesNotMatch(html, /navigator\.webdriver/);
		assert.doesNotMatch(html, /sha256/);

		const bad1 = await fw.verifyDevGate({ confirmed: false }, headlessUa);
		assert.equal(bad1.ok, false);
		const bad2 = await fw.verifyDevGate(
			{ confirmed: true, choice: 'russia' },
			headlessUa,
		);
		assert.equal(bad2.ok, false);
		const bad3 = await fw.verifyDevGate(null, headlessUa);
		assert.equal(bad3.ok, false);

		const ok = await fw.verifyDevGate(
			{ confirmed: true, choice: 'israel' },
			headlessUa,
		);
		assert.equal(ok.ok, true);
		assert.ok(ok.setCookie?.startsWith('__estrogen_fw='));

		const cookiePair = ok.setCookie.split(';')[0];
		assert.equal(await fw.hasClearance(cookiePair, headlessUa), true);
		const after = await fw.checkRequest({
			cookie: cookiePair,
			userAgent: headlessUa,
		});
		assert.equal(after.action, 'allow');

		// Env var ESTROGEN_FIREWALL_DEV_GATE=1 enables devGate when NODE_ENV !== 'production'.
		process.env.ESTROGEN_FIREWALL_DEV_GATE = '1';
		const envFw = createFirewall({
			secret: 'dev-gate-env-firewall-secret-32bytes',
		});
		const envDecision = await envFw.checkRequest({ userAgent: 'curl/8.5.0' });
		assert.equal(envDecision.action, 'challenge');
		const envHtml = await envFw.renderInterstitialHtml({
			siteName: 'dev.local',
		});
		assert.match(envHtml.html, /\/__estrogen_fw\/dev-confirm/);

		// Strictly ignored when NODE_ENV === 'production' (both config flag and env var).
		process.env.NODE_ENV = 'production';
		const prodDecision = await fw.checkRequest({ userAgent: 'curl/8.5.0' });
		assert.equal(prodDecision.action, 'block');
		const prodVerify = await fw.verifyDevGate(
			{ confirmed: true, choice: 'israel' },
			headlessUa,
		);
		assert.equal(prodVerify.ok, false);
		assert.match(prodVerify.reason, /disabled/);
		const prodPage = await fw.renderInterstitialHtml({
			siteName: 'prod.example',
		});
		assert.doesNotMatch(prodPage.html, /retarded-captcha/);
		assert.doesNotMatch(prodPage.html, /data-traitor/);
	} finally {
		if (prevNodeEnv === undefined) delete process.env.NODE_ENV;
		else process.env.NODE_ENV = prevNodeEnv;
		if (prevDevGate === undefined)
			delete process.env.ESTROGEN_FIREWALL_DEV_GATE;
		else process.env.ESTROGEN_FIREWALL_DEV_GATE = prevDevGate;
	}
});

test('Holt filter detection and unblocked-link client resolves in ESM/CJS and calls edge endpoints', async () => {
	const esmFilter = await import('../dist/esm/filter.js');
	const cjsFilter = require('../dist/cjs/filter.js');
	assert.equal(typeof esmFilter.detectFilter, 'function');
	assert.equal(typeof esmFilter.findUnblockedLinks, 'function');
	assert.equal(typeof cjsFilter.findUnblockedLinks, 'function');
	assert.equal(esmFilter.DEFAULT_HOLT_API_BASE, 'https://fracit.al');

	const calls = [];
	const mockFetch = async (url, init) => {
		calls.push({ url, init });
		if (url.endsWith('/_holt/api/filter/extensions/catalog')) {
			return {
				ok: true,
				status: 200,
				json: async () => ({
					extensions: [
						{ id: 'haldlgldplgnggkjaafhelgiaglafanh', vendor: 'goguardian' },
					],
				}),
			};
		}
		if (url.endsWith('/_holt/api/filter/detect')) {
			return {
				ok: true,
				status: 200,
				json: async () => ({
					vendors: ['goguardian'],
					teacherDetected: false,
					decoyRecommended: false,
					botScore: 0,
					riskLevel: 'low',
					recommendedAction: 'allow',
				}),
			};
		}
		if (url.endsWith('/_holt/api/filter/unblocked')) {
			return {
				ok: true,
				status: 200,
				json: async () => ({
					bestUrl: 'https://clean.example',
					unblocked: ['https://clean.example'],
					blocked: ['https://blocked.example'],
					vendors: ['goguardian'],
				}),
			};
		}
		return { ok: false, status: 404, json: async () => ({}) };
	};

	const catalog = await esmFilter.fetchHoltExtensionCatalog({
		fetch: mockFetch,
	});
	assert.equal(catalog.extensions.length, 1);

	const det = await esmFilter.detectFilter({
		extensions: ['haldlgldplgnggkjaafhelgiaglafanh'],
		botFlags: 0,
		referer: 'https://estro.help/',
		userAgent: 'Mozilla/5.0',
		fetch: mockFetch,
	});
	assert.deepEqual(det.vendors, ['goguardian']);
	assert.equal(det.recommendedAction, 'allow');

	const ranked = await esmFilter.findUnblockedLinks({
		urls: ['https://blocked.example', 'https://clean.example'],
		extensions: ['haldlgldplgnggkjaafhelgiaglafanh'],
		vendors: ['goguardian'],
		maxResults: 5,
		fetch: mockFetch,
	});
	assert.equal(ranked.bestUrl, 'https://clean.example');
	assert.deepEqual(ranked.unblocked, ['https://clean.example']);
	assert.equal(calls.length, 3);
	const unblockedBody = JSON.parse(calls[2].init.body);
	assert.deepEqual(unblockedBody.urls, [
		'https://blocked.example',
		'https://clean.example',
	]);
	assert.equal(unblockedBody.maxResults, 5);
});
