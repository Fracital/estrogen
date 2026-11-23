// Node-specific entry. Node 18 does not always expose globalThis.crypto, so
// use node:crypto for random key material without requiring an experimental
// global WebCrypto flag. Edge runtimes load the standard server.ts entry.
import { randomFillSync } from 'node:crypto';
import { createEncryptionSession as createSession } from './crypto.js';
import { makeCloakContext } from './server.js';

export { encryptText, type EncryptionSession } from './crypto.js';
export {
	buildEncryptedStringMap,
	cloakKeyMarkup,
	cloakLink,
	cloakStringsMarkup,
	cloakText,
	encryptJson,
	makeCloakContext,
	makeDashPlaceholder,
} from './server.js';

export function createEncryptionSession() {
	const session = createSession(randomFillSync);
	return {
		...session,
		// Preserve Buffer-valued fields for the Node crypto helper that the
		// original Fracital site uses. The portable server entry stays typed
		// as Uint8Array for edge runtimes.
		clientKey: Buffer.from(session.key),
		iv: Buffer.from(session.iv),
	};
}

export function createRequestCloak() {
	return makeCloakContext(createEncryptionSession());
}
