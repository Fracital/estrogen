// Client side of the cloak: read the per-request key from the page and turn
// ciphertext back into plaintext. Ported from the holyDecrypt implementations
// that shipped in website2 and Fracital, generalized so it has no app-specific
// names and can read its key from a decoy overlay's shadow root.

import { fromBase64 } from './base64.js';

/** The element id that carries base64(iv ++ key). Kept stable for drop-in use. */
const KEY_ELEMENT_ID = 'eckey';
/** Optional window global fallback for the combined key. */
const KEY_GLOBAL = '__ESTROGEN_CLOAK_KEY__';
/** Upper bound on cached ciphertext -> plaintext entries per page session. */
const MAX_DECRYPT_CACHE = 2048;

// Lazily built AES tables so importing this module does no upfront crypto work
// on pages that never decrypt, and expanding a key once avoids per-call setup.
interface AesTables {
	sbox: Uint8Array;
	invSbox: Uint8Array;
	td0: Uint32Array;
	td1: Uint32Array;
	td2: Uint32Array;
	td3: Uint32Array;
}

let aesTables: AesTables | undefined;

function xtime(x: number): number {
	return ((x << 1) ^ ((x >>> 7) * 0x1b)) & 0xff;
}

function gfMul(a: number, b: number): number {
	let res = 0;
	let x = a;
	let y = b;
	while (y !== 0) {
		if ((y & 1) !== 0) res ^= x;
		x = xtime(x);
		y >>>= 1;
	}
	return res;
}

function getAesTables(): AesTables {
	if (aesTables !== undefined) return aesTables;

	const exp = new Uint8Array(256);
	const log = new Uint8Array(256);
	let x = 1;
	for (let i = 0; i < 255; i++) {
		exp[i] = x;
		log[x] = i;
		x ^= xtime(x);
	}
	// Multiplicative order of GF(2^8)* is 255, so exp[255] wraps to 1 for inv(1).
	exp[255] = 1;

	const sbox = new Uint8Array(256);
	const invSbox = new Uint8Array(256);
	for (let i = 0; i < 256; i++) {
		const inv = i === 0 ? 0 : exp[255 - log[i]];
		const s =
			inv ^
			(((inv << 1) | (inv >>> 7)) & 0xff) ^
			(((inv << 2) | (inv >>> 6)) & 0xff) ^
			(((inv << 3) | (inv >>> 5)) & 0xff) ^
			(((inv << 4) | (inv >>> 4)) & 0xff) ^
			0x63;
		sbox[i] = s;
		invSbox[s] = i;
	}

	const td0 = new Uint32Array(256);
	const td1 = new Uint32Array(256);
	const td2 = new Uint32Array(256);
	const td3 = new Uint32Array(256);
	for (let i = 0; i < 256; i++) {
		const v = invSbox[i];
		const t =
			(gfMul(0x0e, v) << 24) |
			(gfMul(0x09, v) << 16) |
			(gfMul(0x0d, v) << 8) |
			gfMul(0x0b, v);
		td0[i] = t >>> 0;
		td1[i] = ((t >>> 8) | (t << 24)) >>> 0;
		td2[i] = ((t >>> 16) | (t << 16)) >>> 0;
		td3[i] = ((t >>> 24) | (t << 8)) >>> 0;
	}

	aesTables = { sbox, invSbox, td0, td1, td2, td3 };
	return aesTables;
}

function expandAes256DecKey(key: Uint8Array): Uint32Array {
	const { sbox, td0, td1, td2, td3 } = getAesTables();
	const ek = new Uint32Array(60);

	for (let i = 0; i < 8; i++) {
		const o = i * 4;
		ek[i] =
			((key[o] << 24) | (key[o + 1] << 16) | (key[o + 2] << 8) | key[o + 3]) >>>
			0;
	}

	let rcon = 1;
	for (let i = 8; i < 60; i++) {
		let temp = ek[i - 1];
		if ((i & 7) === 0) {
			temp =
				((sbox[(temp >>> 16) & 0xff] << 24) |
					(sbox[(temp >>> 8) & 0xff] << 16) |
					(sbox[temp & 0xff] << 8) |
					sbox[(temp >>> 24) & 0xff]) ^
				(rcon << 24);
			rcon = xtime(rcon);
		} else if ((i & 7) === 4) {
			temp =
				(sbox[(temp >>> 24) & 0xff] << 24) |
				(sbox[(temp >>> 16) & 0xff] << 16) |
				(sbox[(temp >>> 8) & 0xff] << 8) |
				sbox[temp & 0xff];
		}
		ek[i] = (ek[i - 8] ^ temp) >>> 0;
	}

	// Build the equivalent inverse cipher round keys so each main round can use
	// TD0..TD3 directly without a separate InvMixColumns pass.
	const dk = new Uint32Array(60);
	dk[0] = ek[56];
	dk[1] = ek[57];
	dk[2] = ek[58];
	dk[3] = ek[59];

	for (let r = 1; r < 14; r++) {
		const src = (14 - r) * 4;
		const dst = r * 4;
		for (let j = 0; j < 4; j++) {
			const w = ek[src + j];
			dk[dst + j] =
				(td0[sbox[(w >>> 24) & 0xff]] ^
					td1[sbox[(w >>> 16) & 0xff]] ^
					td2[sbox[(w >>> 8) & 0xff]] ^
					td3[sbox[w & 0xff]]) >>>
				0;
		}
	}

	dk[56] = ek[0];
	dk[57] = ek[1];
	dk[58] = ek[2];
	dk[59] = ek[3];
	return dk;
}

function decryptAes256Cbc(
	dk: Uint32Array,
	iv: Uint8Array,
	ciphertext: Uint8Array,
): Uint8Array {
	const len = ciphertext.length;
	if (len < 16 || (len & 15) !== 0) {
		throw new Error('invalid ciphertext length');
	}

	const { invSbox, td0, td1, td2, td3 } = getAesTables();
	const out = new Uint8Array(len);

	let prev0 = (iv[0] << 24) | (iv[1] << 16) | (iv[2] << 8) | iv[3];
	let prev1 = (iv[4] << 24) | (iv[5] << 16) | (iv[6] << 8) | iv[7];
	let prev2 = (iv[8] << 24) | (iv[9] << 16) | (iv[10] << 8) | iv[11];
	let prev3 = (iv[12] << 24) | (iv[13] << 16) | (iv[14] << 8) | iv[15];

	const dk0 = dk[0];
	const dk1 = dk[1];
	const dk2 = dk[2];
	const dk3 = dk[3];
	const dk56 = dk[56];
	const dk57 = dk[57];
	const dk58 = dk[58];
	const dk59 = dk[59];

	for (let offset = 0; offset < len; offset += 16) {
		const c0 =
			(ciphertext[offset] << 24) |
			(ciphertext[offset + 1] << 16) |
			(ciphertext[offset + 2] << 8) |
			ciphertext[offset + 3];
		const c1 =
			(ciphertext[offset + 4] << 24) |
			(ciphertext[offset + 5] << 16) |
			(ciphertext[offset + 6] << 8) |
			ciphertext[offset + 7];
		const c2 =
			(ciphertext[offset + 8] << 24) |
			(ciphertext[offset + 9] << 16) |
			(ciphertext[offset + 10] << 8) |
			ciphertext[offset + 11];
		const c3 =
			(ciphertext[offset + 12] << 24) |
			(ciphertext[offset + 13] << 16) |
			(ciphertext[offset + 14] << 8) |
			ciphertext[offset + 15];

		let s0 = c0 ^ dk0;
		let s1 = c1 ^ dk1;
		let s2 = c2 ^ dk2;
		let s3 = c3 ^ dk3;

		for (let k = 4; k < 56; k += 4) {
			const t0 =
				td0[s0 >>> 24] ^
				td1[(s3 >>> 16) & 0xff] ^
				td2[(s2 >>> 8) & 0xff] ^
				td3[s1 & 0xff] ^
				dk[k];
			const t1 =
				td0[s1 >>> 24] ^
				td1[(s0 >>> 16) & 0xff] ^
				td2[(s3 >>> 8) & 0xff] ^
				td3[s2 & 0xff] ^
				dk[k + 1];
			const t2 =
				td0[s2 >>> 24] ^
				td1[(s1 >>> 16) & 0xff] ^
				td2[(s0 >>> 8) & 0xff] ^
				td3[s3 & 0xff] ^
				dk[k + 2];
			const t3 =
				td0[s3 >>> 24] ^
				td1[(s2 >>> 16) & 0xff] ^
				td2[(s1 >>> 8) & 0xff] ^
				td3[s0 & 0xff] ^
				dk[k + 3];
			s0 = t0;
			s1 = t1;
			s2 = t2;
			s3 = t3;
		}

		const p0 =
			((invSbox[s0 >>> 24] << 24) |
				(invSbox[(s3 >>> 16) & 0xff] << 16) |
				(invSbox[(s2 >>> 8) & 0xff] << 8) |
				invSbox[s1 & 0xff]) ^
			dk56 ^
			prev0;
		const p1 =
			((invSbox[s1 >>> 24] << 24) |
				(invSbox[(s0 >>> 16) & 0xff] << 16) |
				(invSbox[(s3 >>> 8) & 0xff] << 8) |
				invSbox[s2 & 0xff]) ^
			dk57 ^
			prev1;
		const p2 =
			((invSbox[s2 >>> 24] << 24) |
				(invSbox[(s1 >>> 16) & 0xff] << 16) |
				(invSbox[(s0 >>> 8) & 0xff] << 8) |
				invSbox[s3 & 0xff]) ^
			dk58 ^
			prev2;
		const p3 =
			((invSbox[s3 >>> 24] << 24) |
				(invSbox[(s2 >>> 16) & 0xff] << 16) |
				(invSbox[(s1 >>> 8) & 0xff] << 8) |
				invSbox[s0 & 0xff]) ^
			dk59 ^
			prev3;

		out[offset] = p0 >>> 24;
		out[offset + 1] = (p0 >>> 16) & 0xff;
		out[offset + 2] = (p0 >>> 8) & 0xff;
		out[offset + 3] = p0 & 0xff;
		out[offset + 4] = p1 >>> 24;
		out[offset + 5] = (p1 >>> 16) & 0xff;
		out[offset + 6] = (p1 >>> 8) & 0xff;
		out[offset + 7] = p1 & 0xff;
		out[offset + 8] = p2 >>> 24;
		out[offset + 9] = (p2 >>> 16) & 0xff;
		out[offset + 10] = (p2 >>> 8) & 0xff;
		out[offset + 11] = p2 & 0xff;
		out[offset + 12] = p3 >>> 24;
		out[offset + 13] = (p3 >>> 16) & 0xff;
		out[offset + 14] = (p3 >>> 8) & 0xff;
		out[offset + 15] = p3 & 0xff;

		prev0 = c0;
		prev1 = c1;
		prev2 = c2;
		prev3 = c3;
	}

	const pad = out[len - 1];
	if (pad < 1 || pad > 16) {
		throw new Error('invalid PKCS7 padding');
	}
	for (let i = len - pad; i < len; i++) {
		if (out[i] !== pad) {
			throw new Error('invalid PKCS7 padding');
		}
	}
	return out.subarray(0, len - pad);
}

const decryptCache = new Map<string, string>();
let cachedKey: Uint8Array | undefined;
let cachedKeyRaw: string | undefined;
let cachedIv: Uint8Array | undefined;
let cachedDecRoundKeys: Uint32Array | undefined;
let rootResolver: (() => Document | ShadowRoot | null | undefined) | undefined;
let keyProvider: (() => string | null | undefined) | undefined;

function clearKeyCache(): void {
	cachedKey = undefined;
	cachedKeyRaw = undefined;
	cachedIv = undefined;
	cachedDecRoundKeys = undefined;
	decryptCache.clear();
}

function applyKeyBase64(raw: string): boolean {
	if (raw === cachedKeyRaw && cachedKey !== undefined) {
		return true;
	}
	const key = fromBase64(raw);
	if (key.length !== 48) throw new Error('invalid cloak key length');
	let changed = cachedKey === undefined || cachedKey.length !== key.length;
	if (!changed) {
		for (let i = 0; i < key.length; i++) {
			if (key[i] !== cachedKey![i]) {
				changed = true;
				break;
			}
		}
	}
	cachedKey = key;
	cachedKeyRaw = raw;
	cachedIv = key.subarray(0, 16);
	if (changed || cachedDecRoundKeys === undefined) {
		cachedDecRoundKeys = expandAes256DecKey(key.subarray(16));
		decryptCache.clear();
	}
	return true;
}

function cachePlaintext(ciphertextB64: string, plaintext: string): void {
	if (decryptCache.size >= MAX_DECRYPT_CACHE) {
		const oldest = decryptCache.keys().next().value;
		if (oldest !== undefined) decryptCache.delete(oldest);
	}
	decryptCache.set(ciphertextB64, plaintext);
}

/** Read the key from a host application's existing runtime, without copying globals. */
export function setCloakKeyProvider(
	provider: (() => string | null | undefined) | undefined,
): void {
	keyProvider = provider;
	clearKeyCache();
}

/**
 * Tell the decryptor where to look for the #eckey element first, e.g. a decoy
 * overlay's shadow root. The document is always checked as a fallback.
 */
export function setCloakRoot(
	resolver: (() => Document | ShadowRoot | null | undefined) | undefined,
): void {
	rootResolver = resolver;
	clearKeyCache();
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
				return applyKeyBase64(el.textContent);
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
				return applyKeyBase64(provided);
			}
		} catch {
			// Fall through to the normal page global or cached key.
		}
	}

	const winKey = (globalThis as Record<string, unknown>)[KEY_GLOBAL];
	if (typeof winKey === 'string') {
		try {
			return applyKeyBase64(winKey);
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

const decoder = new TextDecoder('utf-8', { fatal: true });
let warnedMissingKey = false;
let warnedDecryptError = false;

/**
 * Decrypt one base64 ciphertext string to plaintext. Returns "" on a missing
 * key or a decrypt error, so a caller can keep its dash placeholder rather than
 * blanking the text.
 */
export function holyDecrypt(ciphertextB64: string): string {
	if (!ciphertextB64) return '';

	if (cachedKey === undefined && !loadDecryptionKey()) {
		if (!warnedMissingKey) {
			warnedMissingKey = true;
			console.error('cloak: key unavailable; keeping placeholder');
		}
		return '';
	}

	const hit = decryptCache.get(ciphertextB64);
	if (hit !== undefined) return hit;

	const decryptWithCachedKey = (): string => {
		const cipherBytes = fromBase64(ciphertextB64);
		return decoder.decode(
			decryptAes256Cbc(cachedDecRoundKeys!, cachedIv!, cipherBytes),
		);
	};

	try {
		const plaintext = decryptWithCachedKey();
		cachePlaintext(ciphertextB64, plaintext);
		return plaintext;
	} catch (err) {
		// A host key provider or global may rotate across navigations without
		// calling loadDecryptionKey(). Reload once on failure and retry if the
		// key bytes changed.
		const previousKey = cachedKey;
		if (loadDecryptionKey() && cachedKey !== previousKey) {
			try {
				const plaintext = decryptWithCachedKey();
				cachePlaintext(ciphertextB64, plaintext);
				return plaintext;
			} catch (retryErr) {
				err = retryErr;
			}
		}
		// Cache the failure under the current key so corrupt ciphertexts do not
		// trigger repeated AES-CBC and DOM key-reload work on later calls.
		cachePlaintext(ciphertextB64, '');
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
