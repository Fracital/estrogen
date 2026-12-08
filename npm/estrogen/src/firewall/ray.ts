// Cryptographic 16-hex Ray ID generator for firewall challenges and logs.

const HEX = '0123456789abcdef';

/**
 * Generate a 16-character lowercase hex Ray ID (64 bits of entropy), matching
 * standard edge-firewall Ray ID formatting.
 */
export function generateRayId(
	randomFill?: (buffer: Uint8Array) => Uint8Array,
): string {
	const bytes = new Uint8Array(8);
	if (randomFill) {
		randomFill(bytes);
	} else if (typeof globalThis.crypto?.getRandomValues === 'function') {
		globalThis.crypto.getRandomValues(bytes);
	} else {
		throw new Error(
			'firewall: globalThis.crypto.getRandomValues is unavailable',
		);
	}
	let out = '';
	for (let i = 0; i < bytes.length; i++) {
		const b = bytes[i];
		out += HEX[b >> 4] + HEX[b & 0x0f];
	}
	return out;
}

/** Validate a 16-character lowercase hex Ray ID. */
export function isValidRayId(value: unknown): value is string {
	return typeof value === 'string' && /^[0-9a-f]{16}$/.test(value);
}
