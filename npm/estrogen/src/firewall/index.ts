// @sysce/estrogen/firewall: client-side bot verification widget, interstitial,
// Ray ID generator, SHA-256 PoW solver, and browser bot detection engine.

export { generateRayId, isValidRayId } from './ray.js';
export {
	bytesToHex,
	countLeadingZeroBits,
	sha256Bytes,
	sha256Hex,
	solvePow,
	verifyPow,
} from './pow.js';
export type { PowSolution, SolvePowOptions } from './pow.js';
export {
	createInteractionTracker,
	detectBot,
	evaluateSignals,
} from './detect.js';
export type {
	BotDetectionResult,
	BotSignal,
	BotVerdict,
	DetectBotOptions,
	InteractionTelemetry,
	InteractionTracker,
} from './detect.js';
export {
	DEFAULT_BRAND_SVG,
	DEFAULT_SITE_ICON_SVG,
	escapeHtml,
	FIREWALL_PAGE_CSS,
	FIREWALL_WIDGET_CSS,
	mountFirewall,
	mountFirewallInterstitial,
	renderInterstitialMarkup,
	renderWidgetMarkup,
} from './ui.js';
export type {
	FirewallChallengePayload,
	FirewallHandle,
	FirewallInterstitialMarkupOptions,
	FirewallMode,
	FirewallStatus,
	FirewallTheme,
	FirewallVerificationResult,
	FirewallWidgetMarkupOptions,
	MountFirewallInterstitialOptions,
	MountFirewallOptions,
} from './ui.js';
export {
	DEFAULT_HOLT_API_BASE,
	detectFilter,
	fetchHoltExtensionCatalog,
	findUnblockedLinks,
	loadHoltClient,
} from './holt.js';
export type {
	HoltBrowserDetection,
	HoltClientGlobal,
	HoltDetectOptions,
	HoltDetectResult,
	HoltRequestOptions,
	HoltUnblockedOptions,
	HoltUnblockedResult,
} from './holt.js';
