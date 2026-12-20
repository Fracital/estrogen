import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { checkEmailSpam, createEmailSpamGuard } from '@sysce/estrogen/email';
import {
	createEmailCheckFetchHandler,
	startEmailCheckServer,
} from '@sysce/estrogen/email/server';

const require = createRequire(import.meta.url);

test('email exports resolve in both ESM and CJS', () => {
	assert.equal(typeof checkEmailSpam, 'function');
	assert.equal(typeof createEmailSpamGuard, 'function');
	assert.equal(
		typeof require('@sysce/estrogen/email').checkEmailSpam,
		'function',
	);
	assert.equal(
		typeof require('@sysce/estrogen/email/server').startEmailCheckServer,
		'function',
	);
});

test('checkEmailSpam allows authenticated legitimate mail and rejects phishing/spoof', () => {
	const good = checkEmailSpam({
		remoteIp: '203.0.113.10',
		helo: 'mail.example.com',
		mailFrom: 'booking@example.com',
		rcptTo: ['mgmt@snootyrecords.music'],
		subject: 'Booking inquiry',
		headers: {
			from: 'Booking <booking@example.com>',
			'reply-to': 'booking@example.com',
		},
		textExcerpt: 'Hi, we would love to book a show in April.',
		spfResult: 'pass',
		dkimResult: 'pass',
		dmarcResult: 'pass',
	});
	assert.equal(good.verdict, 'allow');
	assert.equal(good.score, 0);
	assert.equal(good.ttlSec, 300);
	assert.ok(good.reasons.includes('auth-all-pass'));

	const quarantine = checkEmailSpam({
		remoteIp: '198.51.100.5',
		helo: 'sender.example.net',
		mailFrom: 'promo@example.net',
		subject: 'Quick SEO services inquiry',
		textExcerpt: 'We offer SEO services and guest post opportunity.',
		spfResult: 'softfail',
		dkimResult: 'none',
		dmarcResult: 'none',
	});
	assert.equal(quarantine.verdict, 'quarantine');
	assert.ok(quarantine.score >= 35 && quarantine.score < 70);

	const spam = checkEmailSpam({
		remoteIp: '198.51.100.99',
		helo: 'localhost',
		mailFrom: 'alert@evil-login.xyz',
		rcptTo: ['admin@darcy.cat'],
		subject: 'URGENT!!! VERIFY YOUR ACCOUNT NOW!!!',
		headers: {
			from: 'Support <support@paypal.com>',
			'reply-to': 'harvest@evil-login.xyz',
		},
		textExcerpt:
			'Your account suspended. Confirm your password at http://192.0.2.5/login or https://bit.ly/abc123',
		spfResult: 'fail',
		dkimResult: 'fail',
		dmarcResult: 'fail',
	});
	assert.equal(spam.verdict, 'reject');
	assert.equal(spam.score, 100);
	assert.ok(spam.reasons.includes('dmarc-fail'));
	assert.ok(spam.reasons.includes('spf-fail'));
	assert.ok(spam.reasons.includes('raw-ip-url'));
});

test('allowlist skips scoring unless SPF or DMARC explicitly fails', () => {
	const cfg = { allowDomains: ['snooty.music'] };
	const allowed = checkEmailSpam(
		{
			helo: 'localhost',
			mailFrom: 'team@snooty.music',
			subject: 'URGENT!!! GIFT CARD!!!',
			spfResult: 'pass',
			dmarcResult: 'pass',
		},
		cfg,
	);
	assert.equal(allowed.verdict, 'allow');
	assert.deepEqual(allowed.reasons, ['allowlisted']);

	const spoofed = checkEmailSpam(
		{
			helo: 'bad-host.xyz',
			mailFrom: 'team@snooty.music',
			spfResult: 'fail',
			dmarcResult: 'fail',
		},
		cfg,
	);
	assert.equal(spoofed.verdict, 'reject');
});

test('createEmailSpamGuard adds rate-limit penalty inside sliding window', () => {
	const guard = createEmailSpamGuard({
		rateLimitPerWindow: 2,
		rateLimitWindowSec: 60,
		rateLimitPenalty: 40,
	});
	const base = {
		remoteIp: '203.0.113.55',
		helo: 'mail.example.com',
		mailFrom: 'user@example.com',
		spfResult: 'pass',
		dkimResult: 'pass',
		dmarcResult: 'pass',
	};
	assert.equal(guard.check(base, 1_000).verdict, 'allow');
	assert.equal(guard.check(base, 2_000).verdict, 'allow');
	const third = guard.check(base, 3_000);
	assert.equal(third.verdict, 'quarantine');
	assert.ok(third.reasons.includes('rate-limit-exceeded'));
	const afterWindow = guard.check(base, 70_000);
	assert.equal(afterWindow.verdict, 'allow');
});

test('startEmailCheckServer serves POST /api/email/check with Bearer auth and contract checks', async () => {
	const srv = await startEmailCheckServer({
		host: '127.0.0.1',
		port: 0,
		authToken: 'test-secret-token',
	});
	try {
		const health = await fetch(srv.url.replace('/api/email/check', '/healthz'));
		assert.equal(health.status, 200);

		const unauth = await fetch(srv.url, {
			method: 'POST',
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify({}),
		});
		assert.equal(unauth.status, 401);

		const wrongMethod = await fetch(srv.url, { method: 'GET' });
		assert.equal(wrongMethod.status, 405);

		const badJson = await fetch(srv.url, {
			method: 'POST',
			headers: {
				'content-type': 'application/json',
				authorization: 'Bearer test-secret-token',
			},
			body: '{bad',
		});
		assert.equal(badJson.status, 400);

		const okRes = await fetch(srv.url, {
			method: 'POST',
			headers: {
				'content-type': 'application/json',
				authorization: 'Bearer test-secret-token',
			},
			body: JSON.stringify({
				remoteIp: '203.0.113.10',
				helo: 'mail.example.com',
				mailFrom: 'sender@example.com',
				rcptTo: ['mgmt@snootyrecords.music'],
				subject: 'Booking inquiry',
				headers: {
					from: 'sender@example.com',
					'reply-to': 'sender@example.com',
				},
				textExcerpt: 'Hello from a venue booking agent.',
				spfResult: 'pass',
				dkimResult: 'pass',
				dmarcResult: 'pass',
			}),
		});
		assert.equal(okRes.status, 200);
		const body = await okRes.json();
		assert.equal(body.verdict, 'allow');
		assert.equal(typeof body.score, 'number');
		assert.ok(Array.isArray(body.reasons));
		assert.equal(body.ttlSec, 300);
	} finally {
		await srv.close();
	}
});

test('createEmailCheckFetchHandler works for Workers/Astro API routes', async () => {
	const handler = createEmailCheckFetchHandler({ authToken: 'worker-token' });
	const req = new Request('https://estro.help/api/email/check', {
		method: 'POST',
		headers: {
			'content-type': 'application/json',
			authorization: 'Bearer worker-token',
		},
		body: JSON.stringify({
			helo: 'localhost',
			mailFrom: 'scam@bad.xyz',
			subject: 'Claim your prize',
			spfResult: 'fail',
			dkimResult: 'fail',
			dmarcResult: 'fail',
		}),
	});
	const res = await handler(req);
	assert.equal(res.status, 200);
	const data = await res.json();
	assert.equal(data.verdict, 'reject');
});
