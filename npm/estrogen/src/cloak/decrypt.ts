// Client side of the cloak: read the per-request key from the page and turn
// ciphertext back into plaintext. Ported from the holyDecrypt implementations
// that shipped in website2 and Fracital, generalized so it has no app-specific
// names and can read its key from a decoy overlay's shadow root.

import { cbc } from '@noble/ciphers/aes.js';
import { fromBase64 } from './base64.js';

/** The element id that carries base64(iv ++ key). Kept stable for drop-in use. */
const KEY_ELEMENT_ID = 'eckey';
/** Optional window global fallback for the combined key. */
const KEY_GLOBAL = '__ESTROGEN_CLOAK_KEY__';

let cachedKey: Uint8Array | undefined;
let rootResolver: (() => Document | ShadowRoot | null | undefined) | undefined;
let keyProvider: (() => string | null | undefined) | undefined;

/** Read the key from a host application's existing runtime, without copying globals. */
export function setCloakKeyProvider(
	provider: (() => string | null | undefined) | undefined,
): void {
	keyProvider = provider;
	cachedKey = undefined;
}

/**
 * Tell the decryptor where to look for the #eckey element first, e.g. a decoy
 * overlay's shadow root. The document is always checked as a fallback.
 */
export function setCloakRoot(
	resolver: (() => Document | ShadowRoot | null | undefined) | undefined,
): void {
	rootResolver = resolver;
	cachedKey = undefined;
}

/** Load the combined key from the DOM (or the window global). Safe to re-call. */
export function loadDecryptionKey(): boolean {
	if (typeof document !== 'undefined') {
		const root = rootResolver?.();
		// Document and ShadowRoot (via DocumentFragment) both expose getElementById.
		const el =
			root?.getElementById(KEY_ELEMENT_ID) ??
			document.getElementById(KEY_ELEMENT_ID);
		if (el?.textContent) {
			try {
				const key = fromBase64(el.textContent);
				if (key.length !== 48) throw new Error('invalid cloak key length');
				cachedKey = key;
				return true;
			} catch {
				// fall through to the global
			}
		}
	}
	// Existing applications may already publish a page-scoped encryption key
	// under a different name. Let them supply it without changing their markup.
	if (keyProvider) {
		try {
			const provided = keyProvider();
			if (typeof provided === 'string') {
				const key = fromBase64(provided);
				if (key.length !== 48) throw new Error('invalid cloak key length');
				cachedKey = key;
				return true;
			}
		} catch {
			// Fall through to the normal page global or cached key.
		}
	}

	const winKey = (globalThis as Record<string, unknown>)[KEY_GLOBAL];
	if (typeof winKey === 'string') {
		try {
			const key = fromBase64(winKey);
			if (key.length !== 48) throw new Error('invalid cloak key length');
			cachedKey = key;
			return true;
		} catch {
			// fall through
		}
	}

	return cachedKey !== undefined;
}

if (typeof document !== 'undefined') {
	loadDecryptionKey();
	// Astro view transitions and late-injected keys: re-read on these events.
	document.addEventListener('DOMContentLoaded', loadDecryptionKey);
	document.addEventListener('astro:page-load', loadDecryptionKey);
}

const decoder = new TextDecoder();
let warnedMissingKey = false;
let warnedDecryptError = false;

/**
 * Decrypt one base64 ciphertext string to plaintext. Returns "" on a missing
 * key or a decrypt error, so a caller can keep its dash placeholder rather than
 * blanking the text.
 */
export function holyDecrypt(ciphertextB64: string): string {
	if (!ciphertextB64) return '';

	if (!loadDecryptionKey() && cachedKey === undefined) {
		if (!warnedMissingKey) {
			warnedMissingKey = true;
			console.error('cloak: key unavailable; keeping placeholder');
		}
		return '';
	}

	try {
		const cipherBytes = fromBase64(ciphertextB64);
		const iv = cachedKey!.slice(0, 16);
		const key = cachedKey!.slice(16);
		return decoder.decode(cbc(key, iv).decrypt(cipherBytes));
	} catch (err) {
		if (!warnedDecryptError) {
			warnedDecryptError = true;
			console.error('cloak: decrypt error', err);
		}
		return '';
	}
}

/** Parse a JSON payload encrypted with `encryptJson` on the server. */
export function holyDecryptJson<T = unknown>(
	ciphertextB64: string,
): T | undefined {
	const plaintext = holyDecrypt(ciphertextB64);
	if (!plaintext) return undefined;
	try {
		return JSON.parse(plaintext) as T;
	} catch {
		return undefined;
	}
}

/**
 * A tripwire, not a security control: flags a likely headless/automated browser
 * so the reveal step can stay on the dash placeholder. Must never block a real
 * user, so it only reads navigator.webdriver.
 */
export function isLikelyBot(): boolean {
	return typeof navigator !== 'undefined' && Boolean(navigator.webdriver);
}
