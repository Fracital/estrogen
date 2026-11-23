// Server/build side of the cloak: make a per-request key and encrypt text with
// it. AES-256-CBC via @noble/ciphers and web getRandomValues, so this runs the
// same on Node, on an edge runtime (Cloudflare Pages, Deno) and in a build
// step. The wire format matches what the client decryptor expects: a 48-byte
// combined key, base64(iv(16) ++ key(32)), and base64 AES-CBC ciphertext.

import { cbc } from '@noble/ciphers/aes.js';
import { toBase64 } from './base64.js';

export interface EncryptionSession {
	/** 32-byte AES key. */
	key: Uint8Array;
	/** 16-byte IV. */
	iv: Uint8Array;
	/** base64(iv ++ key), the value that ships in the #eckey element. */
	combinedKeyBase64: string;
}

function randomBytes(
	length: number,
	randomFill?: (buffer: Uint8Array) => Uint8Array,
): Uint8Array {
	const out = new Uint8Array(length);
	if (randomFill) return randomFill(out);
	if (typeof globalThis.crypto?.getRandomValues !== 'function') {
		throw new Error(
			'cloak: globalThis.crypto.getRandomValues is unavailable; need Node >=19, an edge runtime or a browser',
		);
	}
	globalThis.crypto.getRandomValues(out);
	return out;
}

/**
 * Make a fresh random key+IV. Call this once per request (or per build) so the
 * same source text encrypts to different ciphertext every time. Publish
 * `combinedKeyBase64` into the page's #eckey element.
 */
export function createEncryptionSession(
	randomFill?: (buffer: Uint8Array) => Uint8Array,
): EncryptionSession {
	const key = randomBytes(32, randomFill);
	const iv = randomBytes(16, randomFill);
	const combined = new Uint8Array(48);
	combined.set(iv, 0);
	combined.set(key, 16);
	return { key, iv, combinedKeyBase64: toBase64(combined) };
}

const encoder = new TextEncoder();

/** Encrypt one string under a session. Returns base64 AES-256-CBC ciphertext. */
export function encryptText(text: string, session: EncryptionSession): string {
	const ciphertext = cbc(session.key, session.iv).encrypt(encoder.encode(text));
	return toBase64(ciphertext);
}
