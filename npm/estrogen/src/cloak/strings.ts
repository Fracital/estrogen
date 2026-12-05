// The build-time string registry. A build step encrypts a fixed set of strings
// (brand, nav, auth copy) once and ships the plaintext -> ciphertext map on the
// page as window.__ESTROGEN_CLOAK_STRINGS__. Components look a string up here
// instead of carrying an explicit ciphertext prop.

declare global {
	interface Window {
		__ESTROGEN_CLOAK_STRINGS__?: Record<string, string>;
	}
}

const GLOBAL = '__ESTROGEN_CLOAK_STRINGS__';
const localRegistry: Record<string, string> = Object.create(null);
let stringMapProvider:
	(() => Record<string, string> | null | undefined) | undefined;

/** Read an existing application's registry without renaming its page global. */
export function setCloakStringMapProvider(
	provider: (() => Record<string, string> | null | undefined) | undefined,
): void {
	stringMapProvider = provider;
}

/** Register one plaintext -> ciphertext pair (e.g. from a dynamic build step). */
export function registerObfuscatedString(
	text: string,
	ciphertext: string,
): void {
	localRegistry[text] = ciphertext;
}

/** Register a whole plaintext -> ciphertext map at once. */
export function registerObfuscatedStrings(map: Record<string, string>): void {
	for (const [plain, ciphertext] of Object.entries(map)) {
		if (typeof ciphertext === 'string') localRegistry[plain] = ciphertext;
	}
}

/**
 * Look up the ciphertext for a plaintext string: the page-level global map
 * wins, then the local registry. Returns undefined when the string was never
 * registered, which tells callers to render the plaintext directly.
 */
export function getObfuscatedCiphertext(text: string): string | undefined {
	if (!text) return undefined;
	if (typeof window !== 'undefined') {
		const map = window[GLOBAL];
		const fromGlobal = map && Object.hasOwn(map, text) ? map[text] : undefined;
		if (fromGlobal) return fromGlobal;
	}
	if (stringMapProvider) {
		try {
			const map = stringMapProvider();
			const fromProvider =
				map && Object.hasOwn(map, text) ? map[text] : undefined;
			if (typeof fromProvider === 'string' && fromProvider) return fromProvider;
		} catch {
			// An unavailable host registry must not break fallback rendering.
		}
	}
	return localRegistry[text];
}

export {};
