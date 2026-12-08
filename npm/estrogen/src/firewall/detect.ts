// Client-side bot detection engine for @sysce/estrogen/firewall.
// Combines hard automation indicators (webdriver, CDP/Playwright/Puppeteer/
// Selenium globals, descriptor spoofing, headless UAs), browser consistency
// checks, and interaction authenticity (isTrusted, pointer/timing telemetry).

import { sha256Hex } from './pow.js';

export interface BotSignal {
	id: string;
	weight: number;
	triggered: boolean;
	hard?: boolean;
	detail?: string;
}

export interface InteractionTelemetry {
	/** Whether the triggering DOM event had `event.isTrusted === true`. */
	trusted: boolean;
	/** Milliseconds from widget mount to interaction. */
	elapsedMs: number;
	/** Pointer movement samples recorded before interaction. */
	pointerMoves: number;
	/** True when activated via keyboard (Enter/Space) rather than pointer. */
	keyboard: boolean;
	/** Click coordinates when pointer-activated. */
	clientX: number;
	clientY: number;
}

export type BotVerdict = 'human' | 'suspect' | 'bot';

export interface BotDetectionResult {
	verdict: BotVerdict;
	score: number;
	hardFail: boolean;
	signals: BotSignal[];
	signalsHash: string;
	elapsedMs: number;
}

export interface DetectBotOptions {
	/** Threshold at or above which verdict becomes 'suspect'. Default 35. */
	suspectThreshold?: number;
	/** Threshold at or above which verdict becomes 'bot'. Default 80. */
	botThreshold?: number;
	/** Optional interaction telemetry from the interactive checkbox. */
	interaction?: InteractionTelemetry;
}

const AUTOMATION_GLOBALS = [
	'__playwright__binding__',
	'__pwInitScripts',
	'__puppeteer_evaluation_script__',
	'callPhantom',
	'_phantom',
	'phantom',
	'__nightmare',
	'_selenium',
	'_Selenium_IDE_Recorder',
	'domAutomation',
	'domAutomationController',
	'__webdriver_evaluate',
	'__selenium_evaluate',
	'__webdriver_script_fn',
	'__fxdriver_evaluate',
	'__driver_unwrapped',
	'__webdriver_unwrapped',
];

const HEADLESS_UA_RE =
	/HeadlessChrome|PhantomJS|SlimerJS|Playwright|Puppeteer|Selenium|curl\/|Wget\/|python-requests|Go-http-client|libwww-perl|Scrapy|HttpClient/i;

const SOFTWARE_WEBGL_RE =
	/SwiftShader|llvmpipe|Mesa OffScreen|Software Adapter|Microsoft Basic Render/i;

function hasCdcProperty(obj: object | null | undefined): string | undefined {
	if (!obj) return undefined;
	try {
		const keys = Object.getOwnPropertyNames(obj);
		for (let i = 0; i < keys.length; i++) {
			const k = keys[i];
			if (k.startsWith('cdc_') || k.startsWith('$cdc_')) return k;
		}
	} catch {
		// Ignore cross-origin or proxy errors.
	}
	return undefined;
}

function detectWebdriverSpoof(): boolean {
	if (typeof navigator === 'undefined') return false;
	try {
		// Real browsers define webdriver on Navigator.prototype, not as an own
		// property on the navigator instance.
		if (Object.prototype.hasOwnProperty.call(navigator, 'webdriver')) {
			return true;
		}
		const proto = Object.getPrototypeOf(navigator);
		const desc = proto && Object.getOwnPropertyDescriptor(proto, 'webdriver');
		if (desc?.get) {
			const src = Function.prototype.toString.call(desc.get);
			if (!src.includes('[native code]')) return true;
		}
	} catch {
		// Ignore restricted getters.
	}
	return false;
}

function detectAutomationGlobals(): string | undefined {
	const win = globalThis as Record<string, unknown>;
	for (let i = 0; i < AUTOMATION_GLOBALS.length; i++) {
		const name = AUTOMATION_GLOBALS[i];
		if (win[name] !== undefined) return name;
	}
	const winCdc = hasCdcProperty(globalThis);
	if (winCdc) return winCdc;
	if (typeof document !== 'undefined') {
		const doc = document as unknown as Record<string, unknown>;
		for (let i = 0; i < AUTOMATION_GLOBALS.length; i++) {
			const name = AUTOMATION_GLOBALS[i];
			if (doc[name] !== undefined) return `document.${name}`;
		}
		const docCdc = hasCdcProperty(document);
		if (docCdc) return `document.${docCdc}`;
	}
	return undefined;
}

function detectSoftwareWebgl(): string | undefined {
	if (typeof document === 'undefined') return undefined;
	try {
		const canvas = document.createElement('canvas');
		const gl =
			(canvas.getContext('webgl') as WebGLRenderingContext | null) ??
			(canvas.getContext('experimental-webgl') as WebGLRenderingContext | null);
		if (!gl) return undefined;
		const ext = gl.getExtension('WEBGL_debug_renderer_info');
		if (!ext) return undefined;
		const renderer = String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) ?? '');
		if (SOFTWARE_WEBGL_RE.test(renderer)) return renderer;
	} catch {
		// WebGL unavailable or blocked; do not penalize.
	}
	return undefined;
}

async function detectNotificationMismatch(): Promise<boolean> {
	if (
		typeof Notification === 'undefined' ||
		typeof navigator === 'undefined' ||
		!navigator.permissions?.query
	) {
		return false;
	}
	try {
		if (Notification.permission !== 'denied') return false;
		const status = await navigator.permissions.query({
			name: 'notifications' as PermissionName,
		});
		return status.state === 'prompt';
	} catch {
		return false;
	}
}

/**
 * Pure scoring function over a signal list. Exported so both client and tests
 * evaluate risk identically.
 */
export function evaluateSignals(
	signals: BotSignal[],
	opts?: Pick<DetectBotOptions, 'suspectThreshold' | 'botThreshold'>,
	elapsedMs = 0,
): BotDetectionResult {
	const suspectThreshold = opts?.suspectThreshold ?? 35;
	const botThreshold = opts?.botThreshold ?? 80;

	let score = 0;
	let hardFail = false;
	const triggeredIds: string[] = [];

	for (let i = 0; i < signals.length; i++) {
		const s = signals[i];
		if (!s.triggered) continue;
		score += s.weight;
		if (s.hard) hardFail = true;
		triggeredIds.push(`${s.id}:${s.weight}`);
	}

	const verdict: BotVerdict =
		hardFail || score >= botThreshold
			? 'bot'
			: score >= suspectThreshold
				? 'suspect'
				: 'human';

	const signalsHash = sha256Hex(triggeredIds.join(',')).slice(0, 16);

	return {
		verdict,
		score,
		hardFail,
		signals,
		signalsHash,
		elapsedMs,
	};
}

/**
 * Run all client-side bot detection probes and compute a risk verdict.
 */
export async function detectBot(
	opts?: DetectBotOptions,
): Promise<BotDetectionResult> {
	const start = Date.now();
	const signals: BotSignal[] = [];

	const hasNavigator = typeof navigator !== 'undefined';
	const hasWindow = typeof window !== 'undefined';
	const hasScreen = typeof screen !== 'undefined';
	const ua = hasNavigator ? String(navigator.userAgent ?? '') : '';

	// 1. Hard automation checks.
	signals.push({
		id: 'webdriver',
		weight: 100,
		hard: true,
		triggered: hasNavigator && Boolean(navigator.webdriver),
	});

	signals.push({
		id: 'webdriver-spoof',
		weight: 90,
		hard: true,
		triggered: detectWebdriverSpoof(),
	});

	const autoGlobal = detectAutomationGlobals();
	signals.push({
		id: 'automation-global',
		weight: 100,
		hard: true,
		triggered: autoGlobal !== undefined,
		detail: autoGlobal,
	});

	signals.push({
		id: 'headless-ua',
		weight: 100,
		hard: true,
		triggered: HEADLESS_UA_RE.test(ua),
		detail: HEADLESS_UA_RE.test(ua) ? ua.slice(0, 80) : undefined,
	});

	// 2. Browser environment consistency checks.
	const zeroOuter =
		hasWindow &&
		window.outerWidth === 0 &&
		window.outerHeight === 0 &&
		(window.innerWidth > 0 || window.innerHeight > 0);
	signals.push({
		id: 'zero-outer-dims',
		weight: 45,
		triggered: zeroOuter,
	});

	const zeroScreen =
		hasScreen &&
		(screen.width === 0 || screen.height === 0 || screen.colorDepth === 0);
	signals.push({
		id: 'zero-screen',
		weight: 50,
		triggered: zeroScreen,
	});

	const noLanguages =
		hasNavigator &&
		(!Array.isArray(navigator.languages) || navigator.languages.length === 0);
	signals.push({
		id: 'no-languages',
		weight: 35,
		triggered: noLanguages,
	});

	const zeroCores =
		hasNavigator &&
		typeof navigator.hardwareConcurrency === 'number' &&
		navigator.hardwareConcurrency === 0;
	signals.push({
		id: 'zero-cores',
		weight: 35,
		triggered: zeroCores,
	});

	const isDesktopChromeUa =
		/Chrome\/\d+/.test(ua) &&
		!/CriOS|EdgiOS|FxiOS|OPiOS|Android|Mobile/i.test(ua);
	const missingChrome =
		hasWindow &&
		isDesktopChromeUa &&
		typeof (window as unknown as Record<string, unknown>).chrome ===
			'undefined';
	signals.push({
		id: 'missing-chrome-obj',
		weight: 35,
		triggered: missingChrome,
	});

	const notifMismatch = await detectNotificationMismatch();
	signals.push({
		id: 'notification-mismatch',
		weight: 55,
		triggered: notifMismatch,
	});

	const swRenderer = detectSoftwareWebgl();
	signals.push({
		id: 'software-webgl',
		weight: 25,
		triggered: swRenderer !== undefined,
		detail: swRenderer,
	});

	// 3. Interaction authenticity checks (when triggered by checkbox click).
	if (opts?.interaction) {
		const ix = opts.interaction;
		signals.push({
			id: 'untrusted-interaction',
			weight: 100,
			hard: true,
			triggered: !ix.trusted,
		});
		signals.push({
			id: 'instant-click',
			weight: 40,
			triggered: ix.elapsedMs < 60,
		});
		signals.push({
			id: 'zero-coord-mouse',
			weight: 45,
			triggered:
				!ix.keyboard &&
				ix.pointerMoves === 0 &&
				ix.clientX === 0 &&
				ix.clientY === 0,
		});
	}

	return evaluateSignals(signals, opts, Date.now() - start);
}

export interface InteractionTracker {
	snapshot(event: Event): InteractionTelemetry;
	dispose(): void;
}

/**
 * Track pointer movement and mount elapsed time on a host document so
 * interactive checkbox clicks carry authentic behavioral telemetry.
 */
export function createInteractionTracker(
	doc: Document | undefined = typeof document !== 'undefined'
		? document
		: undefined,
): InteractionTracker {
	const mountedAt = Date.now();
	let pointerMoves = 0;

	const onMove = (): void => {
		if (pointerMoves < 1000) pointerMoves++;
	};

	if (doc && typeof doc.addEventListener === 'function') {
		doc.addEventListener('pointermove', onMove, { passive: true });
		doc.addEventListener('mousemove', onMove, { passive: true });
		doc.addEventListener('touchstart', onMove, { passive: true });
	}

	return {
		snapshot(event: Event): InteractionTelemetry {
			const mouse = event as MouseEvent;
			const keyboard =
				event.type === 'keydown' ||
				(typeof mouse.detail === 'number' &&
					mouse.detail === 0 &&
					mouse.clientX === 0 &&
					mouse.clientY === 0 &&
					event.isTrusted === true);
			return {
				trusted: Boolean(event.isTrusted),
				elapsedMs: Date.now() - mountedAt,
				pointerMoves,
				keyboard,
				clientX: typeof mouse.clientX === 'number' ? mouse.clientX : 0,
				clientY: typeof mouse.clientY === 'number' ? mouse.clientY : 0,
			};
		},
		dispose(): void {
			if (doc && typeof doc.removeEventListener === 'function') {
				doc.removeEventListener('pointermove', onMove);
				doc.removeEventListener('mousemove', onMove);
				doc.removeEventListener('touchstart', onMove);
			}
		},
	};
}
