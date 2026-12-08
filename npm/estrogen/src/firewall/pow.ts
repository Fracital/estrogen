// SHA-256 Proof-of-Work solver and verifier for @sysce/estrogen/firewall.
// Uses pure-JS SHA-256 as the synchronous hot path so it works identically in
// insecure HTTP contexts (where crypto.subtle is absent), Node, and Workers,
// yielding to the event loop between batches so low-end CPUs stay responsive.

const K = new Uint32Array([
	0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
	0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
	0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
	0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
	0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
	0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
	0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
	0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
	0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
	0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
	0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

const W = new Uint32Array(64);
const encoder = new TextEncoder();
const HEX = '0123456789abcdef';

/** Compute SHA-256 digest bytes synchronously. */
export function sha256Bytes(input: string | Uint8Array): Uint8Array {
	const data = typeof input === 'string' ? encoder.encode(input) : input;
	const len = data.length;
	const bitLen = len * 8;
	const paddedLen = ((len + 9 + 63) >> 6) << 6;
	const buf = new Uint8Array(paddedLen);
	buf.set(data, 0);
	buf[len] = 0x80;
	const view = new DataView(buf.buffer);
	view.setUint32(paddedLen - 8, Math.floor(bitLen / 0x100000000), false);
	view.setUint32(paddedLen - 4, bitLen >>> 0, false);

	let h0 = 0x6a09e667;
	let h1 = 0xbb67ae85;
	let h2 = 0x3c6ef372;
	let h3 = 0xa54ff53a;
	let h4 = 0x510e527f;
	let h5 = 0x9b05688c;
	let h6 = 0x1f83d9ab;
	let h7 = 0x5be0cd19;

	for (let offset = 0; offset < paddedLen; offset += 64) {
		for (let i = 0; i < 16; i++) {
			W[i] = view.getUint32(offset + i * 4, false);
		}
		for (let i = 16; i < 64; i++) {
			const w15 = W[i - 15];
			const w2 = W[i - 2];
			const s0 =
				((w15 >>> 7) | (w15 << 25)) ^
				((w15 >>> 18) | (w15 << 14)) ^
				(w15 >>> 3);
			const s1 =
				((w2 >>> 17) | (w2 << 15)) ^ ((w2 >>> 19) | (w2 << 13)) ^ (w2 >>> 10);
			W[i] = (W[i - 16] + s0 + W[i - 7] + s1) >>> 0;
		}

		let a = h0;
		let b = h1;
		let c = h2;
		let d = h3;
		let e = h4;
		let f = h5;
		let g = h6;
		let h = h7;

		for (let i = 0; i < 64; i++) {
			const S1 =
				((e >>> 6) | (e << 26)) ^
				((e >>> 11) | (e << 21)) ^
				((e >>> 25) | (e << 7));
			const ch = (e & f) ^ (~e & g);
			const temp1 = (h + S1 + ch + K[i] + W[i]) >>> 0;
			const S0 =
				((a >>> 2) | (a << 30)) ^
				((a >>> 13) | (a << 19)) ^
				((a >>> 22) | (a << 10));
			const maj = (a & b) ^ (a & c) ^ (b & c);
			const temp2 = (S0 + maj) >>> 0;

			h = g;
			g = f;
			f = e;
			e = (d + temp1) >>> 0;
			d = c;
			c = b;
			b = a;
			a = (temp1 + temp2) >>> 0;
		}

		h0 = (h0 + a) >>> 0;
		h1 = (h1 + b) >>> 0;
		h2 = (h2 + c) >>> 0;
		h3 = (h3 + d) >>> 0;
		h4 = (h4 + e) >>> 0;
		h5 = (h5 + f) >>> 0;
		h6 = (h6 + g) >>> 0;
		h7 = (h7 + h) >>> 0;
	}

	const out = new Uint8Array(32);
	const outView = new DataView(out.buffer);
	outView.setUint32(0, h0, false);
	outView.setUint32(4, h1, false);
	outView.setUint32(8, h2, false);
	outView.setUint32(12, h3, false);
	outView.setUint32(16, h4, false);
	outView.setUint32(20, h5, false);
	outView.setUint32(24, h6, false);
	outView.setUint32(28, h7, false);
	return out;
}

/** Encode a byte array as lowercase hex. */
export function bytesToHex(bytes: Uint8Array): string {
	let out = '';
	for (let i = 0; i < bytes.length; i++) {
		const b = bytes[i];
		out += HEX[b >> 4] + HEX[b & 0x0f];
	}
	return out;
}

/** Compute lowercase hex SHA-256 digest of a UTF-8 string or byte array. */
export function sha256Hex(input: string | Uint8Array): string {
	return bytesToHex(sha256Bytes(input));
}

/** Count leading zero bits in a hash digest. */
export function countLeadingZeroBits(bytes: Uint8Array): number {
	let bits = 0;
	for (let i = 0; i < bytes.length; i++) {
		const b = bytes[i];
		if (b === 0) {
			bits += 8;
			continue;
		}
		bits += Math.clz32(b) - 24;
		break;
	}
	return bits;
}

export interface PowSolution {
	counter: number;
	hash: string;
	iterations: number;
	elapsedMs: number;
}

export interface SolvePowOptions {
	/** Hashes computed per event-loop turn before yielding. Default 2048. */
	batchSize?: number;
	/** Hard cap on iterations to prevent infinite loops on bad difficulty. */
	maxIterations?: number;
	/** Optional AbortSignal to cancel solving. */
	signal?: AbortSignal;
}

/**
 * Find a non-negative integer counter such that
 * `SHA-256("${rayId}:${nonce}:${counter}")` has at least `difficulty` leading
 * zero bits. Yields between batches so UI animations stay smooth.
 */
export async function solvePow(
	rayId: string,
	nonce: string,
	difficulty: number,
	opts?: SolvePowOptions,
): Promise<PowSolution> {
	const targetBits = Math.max(0, Math.min(28, Math.floor(difficulty)));
	const batchSize = Math.max(64, opts?.batchSize ?? 2048);
	const maxIterations = opts?.maxIterations ?? 2_000_000;
	const prefix = `${rayId}:${nonce}:`;
	const start = Date.now();

	for (let counter = 0; counter < maxIterations; counter++) {
		if (opts?.signal?.aborted) {
			throw new Error('firewall: PoW aborted');
		}
		const digest = sha256Bytes(prefix + counter);
		if (countLeadingZeroBits(digest) >= targetBits) {
			return {
				counter,
				hash: bytesToHex(digest),
				iterations: counter + 1,
				elapsedMs: Date.now() - start,
			};
		}
		if ((counter & (batchSize - 1)) === batchSize - 1) {
			await new Promise<void>((resolve) => setTimeout(resolve, 0));
		}
	}
	throw new Error('firewall: PoW exceeded maxIterations');
}

/** Verify that a PoW counter meets the required leading zero bit difficulty. */
export function verifyPow(
	rayId: string,
	nonce: string,
	counter: number,
	difficulty: number,
): boolean {
	if (!Number.isInteger(counter) || counter < 0 || counter > 10_000_000) {
		return false;
	}
	const targetBits = Math.max(0, Math.min(28, Math.floor(difficulty)));
	const digest = sha256Bytes(`${rayId}:${nonce}:${counter}`);
	return countLeadingZeroBits(digest) >= targetBits;
}
