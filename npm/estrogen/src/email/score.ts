// Email anti-spam scoring engine for @sysce/estrogen/email.
// Pure TypeScript with zero runtime dependencies so it runs in Node, Workers,
// Deno, Bun, and serverless webhooks.

export type AuthCheckResult = 'pass' | 'fail' | 'softfail' | 'none';
export type EmailVerdict = 'allow' | 'quarantine' | 'reject';

export interface EmailCheckInput {
	remoteIp?: string;
	helo?: string;
	mailFrom?: string;
	rcptTo?: string[];
	subject?: string;
	headers?: Record<string, string | undefined>;
	textExcerpt?: string;
	spfResult?: AuthCheckResult;
	dkimResult?: 'pass' | 'fail' | 'none';
	dmarcResult?: 'pass' | 'fail' | 'none';
}

export interface EmailCheckResult {
	verdict: EmailVerdict;
	score: number;
	reasons: string[];
	ttlSec: number;
}

export interface EmailSpamConfig {
	/** Exact sender addresses to allow (ignored if SPF/DMARC explicitly fail). */
	allowSenders?: ReadonlyArray<string>;
	/** Sender domains to allow (ignored if SPF/DMARC explicitly fail). */
	allowDomains?: ReadonlyArray<string>;
	/** Score threshold for 'quarantine'. Default 35. */
	quarantineThreshold?: number;
	/** Score threshold for 'reject'. Default 70. */
	rejectThreshold?: number;
	/** Cache TTL returned to callers in seconds. Default 300. */
	ttlSec?: number;
	/** Max messages per remoteIp per rateLimitWindowSec before adding penalty. Default 20. */
	rateLimitPerWindow?: number;
	/** Sliding window duration in seconds for IP rate limiting. Default 600. */
	rateLimitWindowSec?: number;
	/** Score added when rateLimitPerWindow is exceeded. Default 25. */
	rateLimitPenalty?: number;
}

export interface EmailSpamGuard {
	check(input: EmailCheckInput, nowMs?: number): EmailCheckResult;
	reset(): void;
}

const SUSPICIOUS_TLD_RE =
	/\.(?:xyz|top|click|zip|tk|ml|ga|cf|gq|rest|icu|buzz|work|loan|cfd)$/i;
const SHORTENER_URL_RE =
	/https?:\/\/(?:bit\.ly|tinyurl\.com|t\.co|goo\.gl|rb\.gy|is\.gd|cutt\.ly|ow\.ly)\//i;
const RAW_IP_URL_RE = /https?:\/\/\d{1,3}(?:\.\d{1,3}){3}(?::\d+)?(?:\/|\b)/;
const URL_RE = /https?:\/\/[^\s<>"')]+/gi;
const IPV4_LITERAL_RE = /^\d{1,3}(?:\.\d{1,3}){3}$/;
const MAX_RATE_TRACKED_IPS = 4096;

const CONTENT_PATTERNS: ReadonlyArray<{
	id: string;
	weight: number;
	re: RegExp;
}> = [
	{
		id: 'content-credential-urgency',
		weight: 25,
		re: /\b(?:verify your account|account (?:suspended|locked|disabled)|confirm your password|reset your password immediately|unusual sign[- ]in)\b/i,
	},
	{
		id: 'content-payment-scam',
		weight: 25,
		re: /\b(?:wire transfer|gift card|crypto(?:currency)? giveaway|bitcoin wallet|urgent invoice|overdue payment)\b/i,
	},
	{
		id: 'content-bulk-seo',
		weight: 18,
		re: /\b(?:seo services|rank #1 on google|guest post opportunity|backlinks?|b2b leads|grow your business fast)\b/i,
	},
	{
		id: 'content-lottery-prize',
		weight: 25,
		re: /\b(?:congratulations.{0,20}won|claim your prize|lottery winner|jackpot|unclaimed funds)\b/i,
	},
	{
		id: 'content-unsubscribe-bulk',
		weight: 8,
		re: /\b(?:click here to unsubscribe|opt out of future emails|you are receiving this because)\b/i,
	},
];

function extractEmail(raw?: string): string {
	if (!raw) return '';
	const angle = /<([^<>]+)>/.exec(raw);
	return (angle ? angle[1] : raw).trim().toLowerCase();
}

function extractDomain(raw?: string): string {
	const email = extractEmail(raw);
	const at = email.lastIndexOf('@');
	if (at < 0) return '';
	return email.slice(at + 1).replace(/\.$/, '');
}

function getHeader(
	headers: Record<string, string | undefined> | undefined,
	name: string,
): string {
	if (!headers) return '';
	const target = name.toLowerCase();
	for (const key of Object.keys(headers)) {
		if (key.toLowerCase() === target) {
			return String(headers[key] ?? '').trim();
		}
	}
	return '';
}

function isBadHelo(helo?: string): boolean {
	if (!helo) return true;
	const trimmed = helo.trim().toLowerCase();
	if (!trimmed) return true;
	if (trimmed === 'localhost' || trimmed === 'localhost.localdomain') {
		return true;
	}
	if (IPV4_LITERAL_RE.test(trimmed)) return true;
	if (!trimmed.includes('.') && !trimmed.startsWith('[')) return true;
	return false;
}

function subjectLooksSpammy(subject?: string): boolean {
	if (!subject) return false;
	const trimmed = subject.trim();
	if (trimmed.length < 8) return false;
	const bangs = (trimmed.match(/!/g) ?? []).length;
	if (bangs >= 3) return true;
	const letters = trimmed.replace(/[^A-Za-z]/g, '');
	if (letters.length >= 10) {
		const upper = letters.replace(/[^A-Z]/g, '').length;
		if (upper / letters.length >= 0.75) return true;
	}
	return false;
}

/**
 * Score a single inbound email against SPF/DKIM/DMARC, HELO, header
 * consistency, content patterns, and URL heuristics.
 */
export function checkEmailSpam(
	input: EmailCheckInput,
	config?: EmailSpamConfig,
	rateExceeded = false,
): EmailCheckResult {
	const quarantineThreshold = config?.quarantineThreshold ?? 35;
	const rejectThreshold = config?.rejectThreshold ?? 70;
	const ttlSec = config?.ttlSec ?? 300;
	const reasons: string[] = [];
	let score = 0;

	const mailFromEmail = extractEmail(input.mailFrom);
	const mailFromDomain = extractDomain(input.mailFrom);
	const fromHeader = getHeader(input.headers, 'from');
	const fromDomain = extractDomain(fromHeader);
	const replyToHeader = getHeader(input.headers, 'reply-to');
	const replyToDomain = extractDomain(replyToHeader);
	const authResultsHeader = getHeader(input.headers, 'authentication-results');

	const spf = input.spfResult ?? 'none';
	const dkim = input.dkimResult ?? 'none';
	const dmarc = input.dmarcResult ?? 'none';

	const allowSenders = config?.allowSenders;
	const allowDomains = config?.allowDomains;
	const isAllowlisted =
		Boolean(
			allowSenders?.some((s) => s.trim().toLowerCase() === mailFromEmail),
		) ||
		Boolean(
			mailFromDomain &&
			allowDomains?.some((d) => d.trim().toLowerCase() === mailFromDomain),
		);
	if (isAllowlisted && spf !== 'fail' && dmarc !== 'fail') {
		return { verdict: 'allow', score: 0, reasons: ['allowlisted'], ttlSec };
	}

	if (dmarc === 'fail') {
		score += 45;
		reasons.push('dmarc-fail');
	} else if (dmarc === 'none') {
		score += 10;
		reasons.push('dmarc-none');
	}

	if (spf === 'fail') {
		score += 35;
		reasons.push('spf-fail');
	} else if (spf === 'softfail') {
		score += 20;
		reasons.push('spf-softfail');
	} else if (spf === 'none') {
		score += 8;
		reasons.push('spf-none');
	}

	if (dkim === 'fail') {
		score += 30;
		reasons.push('dkim-fail');
	} else if (dkim === 'none') {
		score += 5;
		reasons.push('dkim-none');
	}

	if (spf === 'pass' && dkim === 'pass' && dmarc === 'pass') {
		score -= 20;
		reasons.push('auth-all-pass');
	}

	if (
		authResultsHeader &&
		/\b(?:spf|dkim|dmarc)=fail\b/i.test(authResultsHeader) &&
		spf !== 'fail' &&
		dkim !== 'fail' &&
		dmarc !== 'fail'
	) {
		score += 15;
		reasons.push('auth-header-fail');
	}

	if (isBadHelo(input.helo)) {
		score += 20;
		reasons.push('invalid-helo');
	}

	if (mailFromEmail && !mailFromDomain) {
		score += 15;
		reasons.push('malformed-mail-from');
	}

	if (mailFromDomain && SUSPICIOUS_TLD_RE.test(mailFromDomain)) {
		score += 15;
		reasons.push('suspicious-sender-tld');
	}

	if (fromDomain && replyToDomain && fromDomain !== replyToDomain) {
		score += 20;
		reasons.push('reply-to-domain-mismatch');
	}

	if (fromDomain && mailFromDomain && fromDomain !== mailFromDomain) {
		score += 20;
		reasons.push('from-mailfrom-mismatch');
	}

	const subject = input.subject ?? '';
	const excerpt = (input.textExcerpt ?? '').slice(0, 4000);
	const combined = `${subject}\n${excerpt}`;

	let contentScore = 0;
	for (const pattern of CONTENT_PATTERNS) {
		if (pattern.re.test(combined)) {
			const remaining = Math.max(0, 45 - contentScore);
			if (remaining === 0) break;
			contentScore += Math.min(pattern.weight, remaining);
			reasons.push(pattern.id);
		}
	}
	score += contentScore;

	const urls = excerpt.match(URL_RE) ?? [];
	if (urls.length >= 10) {
		score += 25;
		reasons.push('many-urls');
	} else if (urls.length >= 5) {
		score += 15;
		reasons.push('several-urls');
	}

	if (SHORTENER_URL_RE.test(excerpt)) {
		score += 15;
		reasons.push('url-shortener');
	}

	if (RAW_IP_URL_RE.test(excerpt)) {
		score += 25;
		reasons.push('raw-ip-url');
	}

	if (subjectLooksSpammy(subject)) {
		score += 10;
		reasons.push('spammy-subject-style');
	}

	if (rateExceeded) {
		score = Math.max(0, score) + (config?.rateLimitPenalty ?? 25);
		reasons.push('rate-limit-exceeded');
	}

	const finalScore = Math.max(0, Math.min(100, Math.round(score)));
	const verdict: EmailVerdict =
		finalScore >= rejectThreshold
			? 'reject'
			: finalScore >= quarantineThreshold
				? 'quarantine'
				: 'allow';

	return { verdict, score: finalScore, reasons, ttlSec };
}

/**
 * Create a stateful anti-spam guard with an in-memory sliding-window per-IP
 * rate limiter on top of checkEmailSpam().
 */
export function createEmailSpamGuard(config?: EmailSpamConfig): EmailSpamGuard {
	const maxPerWindow = config?.rateLimitPerWindow ?? 20;
	const windowMs = (config?.rateLimitWindowSec ?? 600) * 1000;
	const ipHits = new Map<string, number[]>();

	return {
		check(input: EmailCheckInput, nowMs = Date.now()): EmailCheckResult {
			let rateExceeded = false;
			const ip = input.remoteIp?.trim();
			if (ip && maxPerWindow > 0 && windowMs > 0) {
				const cutoff = nowMs - windowMs;
				const prev = ipHits.get(ip) ?? [];
				const recent = prev.filter((ts) => ts >= cutoff);
				recent.push(nowMs);
				if (ipHits.size >= MAX_RATE_TRACKED_IPS && !ipHits.has(ip)) {
					const oldest = ipHits.keys().next().value;
					if (oldest !== undefined) ipHits.delete(oldest);
				}
				ipHits.set(ip, recent);
				rateExceeded = recent.length > maxPerWindow;
			}
			return checkEmailSpam(input, config, rateExceeded);
		},
		reset(): void {
			ipHits.clear();
		},
	};
}
