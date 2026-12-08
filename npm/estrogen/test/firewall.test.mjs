import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import {
	detectBot,
	evaluateSignals,
	generateRayId,
	isValidRayId,
	renderInterstitialMarkup,
	renderWidgetMarkup,
	sha256Hex,
	solvePow,
	verifyPow,
} from '@sysce/estrogen/firewall';
import { createFirewall } from '@sysce/estrogen/firewall/server';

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

test('interstitial HTML renders Ray ID, 300x65 verification widget, and escapes site metadata', async () => {
	const fw = createFirewall({
		secret: 'another-secret-firewall-signing-key-32b',
		difficulty: 10,
	});
	const { html, rayId } = await fw.renderInterstitialHtml({
		siteName: 'fracit.al<script>alert(1)</script>',
		brandName: 'Estrogen',
		theme: 'dark',
		mode: 'managed',
	});

	assert.ok(isValidRayId(rayId));
	assert.match(html, /<title>Just a moment\.\.\.<\/title>/);
	assert.match(html, /Performing security verification/);
	assert.match(
		html,
		new RegExp(`Ray ID: <span class="efw-ray">${rayId}<\\/span>`),
	);
	assert.match(html, /efw-spinner-i/);
	assert.match(html, /efw-checkbox/);
	assert.match(html, /Verify you are human/);
	assert.doesNotMatch(html, /fracit\.al<script>/);
	assert.ok(html.includes('fracit.al&lt;script&gt;alert(1)&lt;/script&gt;'));

	const widget = renderWidgetMarkup({ status: 'idle', theme: 'light' });
	assert.match(widget, /data-status="idle"/);
	assert.match(widget, /efw-theme-light/);

	const fragment = renderInterstitialMarkup({
		siteName: 'systemya.example',
		rayId,
	});
	assert.match(fragment, /systemya\.example/);
});
