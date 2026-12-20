// @sysce/estrogen/cloak/server: server/build cloak helpers.
//
// Make a per-request session, encrypt text and config, and emit the markup the
// client core needs: the #eckey element, the string-map script, and cloaked
// <holy-text>/<holy-link> tags that ship a dash placeholder plus ciphertext.
// The estrogen framework adapters (astro, vite, ...) build on these.

import {
	createEncryptionSession,
	encryptText,
	type EncryptionSession,
} from './crypto.js';
import { makeDashPlaceholder } from './render.js';

export { createEncryptionSession, encryptText, type EncryptionSession };
export { makeDashPlaceholder };

/** Encrypt a JSON value using the same per-request session as visible text. */
export function encryptJson(
	value: unknown,
	session: EncryptionSession,
): string {
	const json = JSON.stringify(value);
	if (json === undefined)
		throw new TypeError('cloak: value cannot be represented as JSON');
	return encryptText(json, session);
}

/**
 * Request-local helpers for Astro middleware and other SSR stacks.
 * `clientKey` and async `encryptText` match website2's existing locals types.
 */
export function makeCloakContext(session: EncryptionSession) {
	return {
		session,
		clientKey: session.combinedKeyBase64,
		encryptText: async (text: string): Promise<string> =>
			encryptText(text, session),
		encryptJson: async (value: unknown): Promise<string> =>
			encryptJson(value, session),
		keyMarkup: (): string => cloakKeyMarkup(session),
	};
}

/** Create a fresh context for one request, never for a process lifetime. */
export function createRequestCloak() {
	return makeCloakContext(createEncryptionSession());
}

/** Encrypt a fixed set of strings once, for the page-level registry map. */
export function buildEncryptedStringMap(
	session: EncryptionSession,
	strings: string[],
): Record<string, string> {
	const map: Record<string, string> = Object.create(null);
	for (const str of Array.from(new Set(strings)))
		map[str] = encryptText(str, session);
	return map;
}

function escapeHtml(s: string): string {
	return s
		.replace(/&/g, '&amp;')
		.replace(/</g, '&lt;')
		.replace(/>/g, '&gt;')
		.replace(/"/g, '&quot;');
}

/** The hidden element that carries the combined key to the client. */
export function cloakKeyMarkup(session: EncryptionSession): string {
	return `<div id="eckey" style="display:none">${session.combinedKeyBase64}</div>`;
}

/** A script that publishes the plaintext -> ciphertext map for the registry. */
export function cloakStringsMarkup(map: Record<string, string>): string {
	// A registry key can contain a closing script tag. Escape it before writing
	// executable HTML so user content cannot terminate the script element.
	const json = JSON.stringify(map)
		.replace(/</g, '\\u003c')
		.replace(/>/g, '\\u003e')
		.replace(/&/g, '\\u0026')
		.replace(/\u2028/g, '\\u2028')
		.replace(/\u2029/g, '\\u2029');
	return `<script>window.__ESTROGEN_CLOAK_STRINGS__=${json};typeof document!=='undefined'&&document.currentScript&&document.currentScript.remove()</script>`;
}

/** A <holy-text> element: dash placeholder in the light DOM, real text as ciphertext. */
export function cloakText(text: string, session: EncryptionSession): string {
	const ciphertext = encryptText(text, session);
	return `<holy-text ciphertext="${ciphertext}">${escapeHtml(makeDashPlaceholder(text))}</holy-text>`;
}

/** A <holy-link> element: the href and label ship only as ciphertext. */
export function cloakLink(
	href: string,
	label: string,
	session: EncryptionSession,
	target?: string,
): string {
	const hrefCipher = encryptText(href, session);
	const targetAttr = target ? ` target="${escapeHtml(target)}"` : '';
	return `<holy-link href-cipher="${hrefCipher}"${targetAttr}>${cloakText(label, session)}</holy-link>`;
}
