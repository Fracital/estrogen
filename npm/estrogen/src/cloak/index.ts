// @sysce/estrogen/cloak: framework-agnostic cloak core.
//
// Importing this registers <holy-text> and <holy-link>, so it is enough for
// plain HTML and htm. Framework wrappers live at @sysce/estrogen/cloak/<react |
// preact | vue | svelte | solid | astro> and the server/build helpers at
// @sysce/estrogen/cloak/server.

export { fromBase64, toBase64 } from './base64.js';
export {
	holyDecrypt,
	holyDecryptJson,
	isLikelyBot,
	loadDecryptionKey,
	setCloakRoot,
	setCloakKeyProvider,
} from './decrypt.js';
export {
	cipherFor,
	ELLIPSIS_SHADOW_CSS,
	makeDashPlaceholder,
	resolveHoly,
} from './render.js';
export type { HolyResolution, ResolveOptions } from './render.js';
export {
	getObfuscatedCiphertext,
	registerObfuscatedString,
	registerObfuscatedStrings,
	setCloakStringMapProvider,
} from './strings.js';
export {
	defineCloakElements,
	HolyLinkElement,
	HolyTextElement,
} from './elements.js';
export { linkElementProps, textElementProps } from './props.js';
export type { CloakLinkProps, CloakTextProps } from './props.js';
export {
	bindSpanLinks,
	refreshSpanCloak,
	revealSpanText,
	setupSpanCloak,
} from './span.js';
export type { SpanNavigate } from './span.js';
export { setupCloakFlash } from './flash.js';
export type {
	CloakFlashHandle,
	CloakFlashHotkey,
	CloakFlashOptions,
} from './flash.js';
export {
	auditLightDomLeaks,
	canAttachShadow,
	cloakSubtree,
	getOrCreateClosedShadow,
	installShadowCloak,
	SHADOW_HOST_TAGS,
} from './shadow.js';
export type {
	LightDomLeak,
	ShadowCloakHandle,
	ShadowCloakOptions,
} from './shadow.js';
