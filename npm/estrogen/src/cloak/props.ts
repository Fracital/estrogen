import { cipherFor, makeDashPlaceholder } from './render.js';

export interface CloakTextProps {
	text?: string;
	ciphertext?: string;
	ellipsis?: boolean;
	revealForBots?: boolean;
}

export interface CloakLinkProps {
	href?: string;
	hrefCipher?: string;
	target?: string;
}

/** Attributes and light DOM text shared by framework bindings. */
export function textElementProps(input: CloakTextProps): {
	attributes: Record<string, string | undefined>;
	placeholder: string;
} {
	const text = input.text ?? '';
	const ciphertext = cipherFor(text, input.ciphertext);
	return {
		attributes: {
			ciphertext,
			ellipsis: input.ellipsis ? '' : undefined,
			'reveal-for-bots': input.revealForBots ? '' : undefined,
		},
		placeholder: ciphertext ? makeDashPlaceholder(text) : text,
	};
}

/** A ciphertext replaces the plain href attribute in shipped markup. */
export function linkElementProps(
	input: CloakLinkProps,
): Record<string, string | undefined> {
	const cipher = cipherFor(input.href ?? '', input.hrefCipher);
	return {
		'href-cipher': cipher,
		href: cipher ? undefined : input.href,
		target: input.target,
	};
}
