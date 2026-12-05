// Base64 helpers that work in a browser, on Node and on edge runtimes without
// Buffer. The cloak key and ciphertext move as base64 strings, so both the
// server (encrypt) and client (decrypt) sides share this one implementation.

type NativeBase64Ctor = typeof Uint8Array & {
	fromBase64?: (str: string) => Uint8Array;
};

type NativeBase64Instance = Uint8Array & {
	toBase64?: () => string;
};

const HAS_NATIVE_FROM_BASE64 =
	typeof (Uint8Array as NativeBase64Ctor).fromBase64 === 'function';
const HAS_NATIVE_TO_BASE64 =
	typeof (Uint8Array.prototype as NativeBase64Instance).toBase64 === 'function';
// Stay well below JS engine argument limits when applying String.fromCharCode.
const CHUNK_SIZE = 8192;

export function toBase64(bytes: Uint8Array): string {
	if (HAS_NATIVE_TO_BASE64) {
		return (bytes as NativeBase64Instance).toBase64!();
	}
	if (bytes.length === 0) return '';
	if (bytes.length <= CHUNK_SIZE) {
		return btoa(String.fromCharCode.apply(null, bytes as unknown as number[]));
	}
	const chunks: string[] = [];
	for (let i = 0; i < bytes.length; i += CHUNK_SIZE) {
		chunks.push(
			String.fromCharCode.apply(
				null,
				bytes.subarray(i, i + CHUNK_SIZE) as unknown as number[],
			),
		);
	}
	return btoa(chunks.join(''));
}

export function fromBase64(str: string): Uint8Array {
	const trimmed = str.trim();
	if (HAS_NATIVE_FROM_BASE64) {
		return (Uint8Array as NativeBase64Ctor).fromBase64!(trimmed);
	}
	const binary = atob(trimmed);
	const bytes = new Uint8Array(binary.length);
	for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
	return bytes;
}
