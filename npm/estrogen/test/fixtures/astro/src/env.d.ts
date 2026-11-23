/// <reference types="astro/client" />

declare namespace App {
	interface Locals {
		isMainWebsite: boolean;
		clientKey: string;
		cloakSession: import('@sysce/estrogen/cloak/server').EncryptionSession;
		encryptText: (text: string) => Promise<string>;
	}
}
