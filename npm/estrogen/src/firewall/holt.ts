// Holt school-filter detection and unblocked-link client for @sysce/estrogen.
// Connects to Holt's edge endpoints (default https://fracit.al/_holt/api/filter/*)
// in both browsers (via detect.js / window.HoltClient or direct fetch) and
// Node 18+ / edge runtimes.

export const DEFAULT_HOLT_API_BASE = 'https://fracit.al';

export interface HoltBrowserDetection {
	extensions: string[];
	vendors: string[];
	teacherDetected: boolean;
	botFlags: number;
	tm?: string;
	gpu?: string;
	referer?: string;
	env?: Record<string, unknown>;
}

export interface HoltGateResponse {
	decision?: 'allow' | 'challenge' | 'cover' | string;
	action?: 'allow' | 'challenge' | 'cover' | string;
	status?: 'allow' | 'challenge' | 'cover' | string;
	decoy?: boolean;
	held?: boolean;
	pinned?: number;
	token?: string;
	pass?: string;
	passToken?: string;
	nonce?: string;
	salt?: string;
	rounds?: number;
}

export interface HoltScoreResult {
	score: number;
	riskLevel: string;
	recommendedAction: 'allow' | 'challenge' | 'cover' | string;
	teacherDetected: boolean;
	held: boolean;
	pinned: number;
	botFlags: number;
}

export interface HoltSiteVerifyResult {
	success: boolean;
	purpose?: string;
	error?: string;
}

export interface HoltClientGlobal {
	version: string;
	detect(opts?: { timeoutMs?: number }): Promise<HoltBrowserDetection>;
	findUnblocked(opts?: {
		apiBase?: string;
		urls?: string[];
		vendors?: string[];
		nocache?: boolean;
		maxResults?: number;
		timeoutMs?: number;
	}): Promise<HoltUnblockedResult>;
	botFlags(gpu?: string): number;
	runGate?(opts?: {
		apiBase?: string;
		timeoutMs?: number;
	}): Promise<HoltGateResponse>;
	mintWispTicket?(opts?: {
		apiBase?: string;
		ttlSec?: number;
	}): Promise<unknown>;
}

export interface HoltRequestOptions {
	/** Base origin serving `/_holt/api/filter/*`. Defaults to `https://fracit.al`. */
	apiBase?: string;
	/** Custom fetch implementation (defaults to `globalThis.fetch`). */
	fetch?: typeof globalThis.fetch;
	/** Timeout in milliseconds for extension probing in browser detect.js. */
	timeoutMs?: number;
}

export interface HoltDetectOptions extends HoltRequestOptions {
	extensions?: string[];
	botFlags?: number;
	referer?: string;
	userAgent?: string;
	/** Automatically load `/_holt/api/filter/detect.js` in browser environments. Default true. */
	autoLoadScript?: boolean;
}

export interface HoltDetectResult {
	vendors: string[];
	teacherDetected: boolean;
	decoyRecommended: boolean;
	botScore: number;
	riskLevel: string;
	recommendedAction: string;
	detection?: HoltBrowserDetection;
	[key: string]: unknown;
}

export interface HoltUnblockedOptions extends HoltRequestOptions {
	urls: string[];
	extensions?: string[];
	vendors?: string[];
	nocache?: boolean;
	maxResults?: number;
	/** Automatically load `/_holt/api/filter/detect.js` in browser environments. Default true. */
	autoLoadScript?: boolean;
}

export interface HoltUnblockedResult {
	bestUrl?: string | null;
	unblocked: unknown[];
	blocked: unknown[];
	vendors?: string[];
	detection?: HoltBrowserDetection;
	[key: string]: unknown;
}

function normalizeBase(apiBase?: string): string {
	return (apiBase ?? DEFAULT_HOLT_API_BASE).replace(/\/+$/, '');
}

function getFetch(custom?: typeof globalThis.fetch): typeof globalThis.fetch {
	const fn = custom ?? globalThis.fetch;
	if (typeof fn !== 'function') {
		throw new Error('holt: globalThis.fetch is unavailable');
	}
	return fn;
}

function getWindowHoltClient(): HoltClientGlobal | undefined {
	const g = globalThis as { HoltClient?: HoltClientGlobal };
	return g.HoltClient;
}

/**
 * Load Holt's browser client (`/_holt/api/filter/detect.js`) if running in a
 * DOM environment and `window.HoltClient` is not already present.
 */
export function loadHoltClient(
	apiBase?: string,
): Promise<HoltClientGlobal | null> {
	const existing = getWindowHoltClient();
	if (existing) return Promise.resolve(existing);

	const doc = (
		globalThis as {
			document?: {
				head?: { appendChild(el: unknown): void };
				documentElement?: { appendChild(el: unknown): void };
				createElement(tag: string): {
					src: string;
					async: boolean;
					crossOrigin: string;
					onload: (() => void) | null;
					onerror: (() => void) | null;
				};
			};
		}
	).document;
	if (!doc || typeof doc.createElement !== 'function') {
		return Promise.resolve(null);
	}

	const src = `${normalizeBase(apiBase)}/_holt/api/filter/detect.js`;
	return new Promise((resolve) => {
		const script = doc.createElement('script');
		script.src = src;
		script.async = true;
		script.crossOrigin = 'anonymous';
		script.onload = () => resolve(getWindowHoltClient() ?? null);
		script.onerror = () => resolve(null);
		(doc.head ?? doc.documentElement)?.appendChild(script);
	});
}

/**
 * Fetch Holt's mapped school-filter Chrome extension catalog
 * (`GET /_holt/api/filter/extensions/catalog`).
 */
export async function fetchHoltExtensionCatalog(
	opts: HoltRequestOptions = {},
): Promise<unknown> {
	const fetchFn = getFetch(opts.fetch);
	const url = `${normalizeBase(opts.apiBase)}/_holt/api/filter/extensions/catalog`;
	const res = await fetchFn(url, { method: 'GET' });
	if (!res.ok) {
		throw new Error(`holt: catalog request failed with HTTP ${res.status}`);
	}
	return res.json();
}

/**
 * Detect active school filters and risk signals via Holt's edge engine
 * (`POST /_holt/api/filter/detect`), running browser extension probing via
 * `window.HoltClient.detect()` when available.
 */
export async function detectFilter(
	opts: HoltDetectOptions = {},
): Promise<HoltDetectResult> {
	const base = normalizeBase(opts.apiBase);
	const fetchFn = getFetch(opts.fetch);

	let browserDet: HoltBrowserDetection | undefined;
	if (opts.extensions === undefined) {
		const client =
			getWindowHoltClient() ??
			(opts.autoLoadScript !== false ? await loadHoltClient(base) : null);
		if (client) {
			browserDet = await client.detect({ timeoutMs: opts.timeoutMs });
		}
	}

	const nav = (globalThis as { navigator?: { userAgent?: string } }).navigator;
	const doc = (globalThis as { document?: { referrer?: string } }).document;
	const body = {
		extensions: opts.extensions ?? browserDet?.extensions ?? [],
		botFlags: opts.botFlags ?? browserDet?.botFlags ?? 0,
		referer: opts.referer ?? browserDet?.referer ?? doc?.referrer ?? '',
		userAgent: opts.userAgent ?? nav?.userAgent ?? '',
	};

	const res = await fetchFn(`${base}/_holt/api/filter/detect`, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify(body),
	});
	if (!res.ok) {
		throw new Error(`holt: detect request failed with HTTP ${res.status}`);
	}
	const data = (await res.json()) as HoltDetectResult;
	if (browserDet) {
		data.detection = browserDet;
	}
	return data;
}

/**
 * Rank candidate URLs against Holt's live 43-vendor filter engine
 * (`POST /_holt/api/filter/unblocked`), automatically probing installed filter
 * extensions in browser environments so users receive verified unblocked links.
 */
export async function findUnblockedLinks(
	opts: HoltUnblockedOptions,
): Promise<HoltUnblockedResult> {
	const base = normalizeBase(opts.apiBase);
	const fetchFn = getFetch(opts.fetch);

	let browserDet: HoltBrowserDetection | undefined;
	if (opts.extensions === undefined && opts.vendors === undefined) {
		const client =
			getWindowHoltClient() ??
			(opts.autoLoadScript !== false ? await loadHoltClient(base) : null);
		if (client) {
			browserDet = await client.detect({ timeoutMs: opts.timeoutMs });
		}
	}

	const payload = {
		extensions: opts.extensions ?? browserDet?.extensions ?? [],
		vendors: opts.vendors ?? browserDet?.vendors ?? [],
		urls: opts.urls,
		nocache: Boolean(opts.nocache),
		maxResults: opts.maxResults ?? 20,
	};

	const res = await fetchFn(`${base}/_holt/api/filter/unblocked`, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify(payload),
	});
	if (!res.ok) {
		throw new Error(`holt: unblocked request failed with HTTP ${res.status}`);
	}
	const data = (await res.json()) as HoltUnblockedResult;
	if (browserDet) {
		data.detection = browserDet;
	}
	return data;
}

/**
 * Score a client against Holt's risk engine (`POST /_holt/api/t/score`).
 */
export async function scoreClient(
	opts: HoltRequestOptions & {
		extensions?: string[];
		botFlags?: number;
		referer?: string;
		userAgent?: string;
	} = {},
): Promise<HoltScoreResult> {
	const base = normalizeBase(opts.apiBase);
	const fetchFn = getFetch(opts.fetch);
	const res = await fetchFn(`${base}/_holt/api/t/score`, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({
			extensions: opts.extensions ?? [],
			botFlags: opts.botFlags ?? 0,
			referer: opts.referer ?? '',
			userAgent: opts.userAgent ?? '',
		}),
	});
	if (!res.ok) {
		throw new Error(`holt: score request failed with HTTP ${res.status}`);
	}
	return (await res.json()) as HoltScoreResult;
}

/**
 * Verify a pass token minted by `/_holt/api/t/f` via `POST /_holt/api/t/siteverify`.
 */
export async function verifyPassToken(
	passToken: string,
	opts: HoltRequestOptions = {},
): Promise<HoltSiteVerifyResult> {
	const base = normalizeBase(opts.apiBase);
	const fetchFn = getFetch(opts.fetch);
	const res = await fetchFn(`${base}/_holt/api/t/siteverify`, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ passToken }),
	});
	if (!res.ok) {
		throw new Error(`holt: siteverify request failed with HTTP ${res.status}`);
	}
	return (await res.json()) as HoltSiteVerifyResult;
}
