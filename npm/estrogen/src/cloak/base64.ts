// Base64 helpers that work in a browser, on Node and on edge runtimes without
// Buffer. The cloak key and ciphertext move as base64 strings, so both the
// server (encrypt) and client (decrypt) sides share this one implementation.

export function toBase64(bytes: Uint8Array): string {
	let binary = '';
	for (let i = 0; i < bytes.length; i++)
		binary += String.fromCharCode(bytes[i]);
	return btoa(binary);
}

export function fromBase64(str: string): Uint8Array {
	const binary = atob(str.trim());
	const bytes = new Uint8Array(binary.length);
	for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
	return bytes;
}
