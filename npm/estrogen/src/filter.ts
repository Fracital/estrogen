// @sysce/estrogen/filter: Holt school-filter detection and unblocked-link client.

export {
	DEFAULT_HOLT_API_BASE,
	detectFilter,
	fetchHoltExtensionCatalog,
	findUnblockedLinks,
	loadHoltClient,
} from './firewall/holt.js';
export type {
	HoltBrowserDetection,
	HoltClientGlobal,
	HoltDetectOptions,
	HoltDetectResult,
	HoltRequestOptions,
	HoltUnblockedOptions,
	HoltUnblockedResult,
} from './firewall/holt.js';
