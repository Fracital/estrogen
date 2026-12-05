// DOM-free primitives shared by every cloak component (web component and each
// framework wrapper). Keeping the placeholder, registry lookup and reveal gate
// in one pure module means all of them treat decrypt failures and the bot
// tripwire identically, and the logic is unit-testable without a DOM.

import { holyDecrypt, isLikelyBot } from './decrypt.js';
import { getObfuscatedCiphertext } from './strings.js';

const MAX_PLACEHOLDER_CACHE = 2048;
const placeholderCache = new Map<string, string>();

/**
 * Build the dash placeholder shown before JS reveals the real text (and the
 * value a naive scraper of the shipped HTML sees). Whitespace is preserved
 * verbatim so the placeholder keeps the word shape and wrapping of the real
 * string; every other code point becomes a dash.
 */
export function makeDashPlaceholder(text: string): string {
	if (!text) return '---';
	const cached = placeholderCache.get(text);
	if (cached !== undefined) return cached;
	const out = text.replace(/\S/gu, '-');
	if (placeholderCache.size >= MAX_PLACEHOLDER_CACHE) {
		const oldest = placeholderCache.keys().next().value;
		if (oldest !== undefined) placeholderCache.delete(oldest);
	}
	placeholderCache.set(text, out);
	return out;
}

/**
 * Resolve the ciphertext for a string: an explicit ciphertext wins, otherwise
 * the build-time registry. Returns undefined when the string is not registered,
 * so callers fall back to rendering the plaintext.
 */
export function cipherFor(
	content: string,
	ciphertext?: string,
): string | undefined {
	return ciphertext || getObfuscatedCiphertext(content);
}

export type HolyResolution =
	{ kind: 'reveal'; plaintext: string } | { kind: 'keep' };

export interface ResolveOptions {
	/** Reveal even when the bot tripwire fires. Default false (bots keep dashes). */
	revealForBots?: boolean;
}

/**
 * Decide what a cloak host should display:
 *   1. likely bot          -> keep the dash placeholder (never reveal).
 *   2. registered but the decrypt fails (no key / error) -> keep dashes.
 *   3. otherwise reveal: the decrypted plaintext, or the raw content when the
 *      string was never registered (unobfuscated fallback).
 */
export function resolveHoly(
	content: string,
	cipher: string | undefined,
	opts?: ResolveOptions,
): HolyResolution {
	if (isLikelyBot() && !opts?.revealForBots) return { kind: 'keep' };
	const plaintext = cipher ? holyDecrypt(cipher) : content;
	if (cipher && !plaintext) return { kind: 'keep' };
	return { kind: 'reveal', plaintext };
}

/**
 * CSS for a cloak host in ellipsis mode. text-overflow / white-space / overflow
 * are non-inherited, so they never cross the shadow boundary from the host;
 * this styles the shadow-internal container directly.
 */
export const ELLIPSIS_SHADOW_CSS =
	'.holy-ellipsis{display:block;max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}';

let ellipsisSheet: CSSStyleSheet | null | undefined;

/**
 * Return one shared constructable stylesheet for ellipsis shadow roots, or null
 * when constructable stylesheets are unavailable so callers can fall back to a
 * per-shadow <style> element.
 */
export function getEllipsisStyleSheet(): CSSStyleSheet | null {
	if (ellipsisSheet !== undefined) return ellipsisSheet;
	try {
		if (typeof CSSStyleSheet !== 'undefined') {
			const sheet = new CSSStyleSheet();
			if (typeof sheet.replaceSync === 'function') {
				sheet.replaceSync(ELLIPSIS_SHADOW_CSS);
				ellipsisSheet = sheet;
				return ellipsisSheet;
			}
		}
	} catch {
		// Environments without constructable stylesheets fall back to <style>.
	}
	ellipsisSheet = null;
	return null;
}
