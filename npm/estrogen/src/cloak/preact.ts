import {
	h,
	type ComponentChildren,
	type HTMLAttributes,
	type JSX,
} from 'preact';
import './elements.js';
import {
	linkElementProps,
	textElementProps,
	type CloakLinkProps,
	type CloakTextProps,
} from './props.js';

export interface HolyTextProps
	extends CloakTextProps, Omit<HTMLAttributes<HTMLElement>, 'children'> {}

export interface HolyLinkProps
	extends CloakLinkProps, Omit<HTMLAttributes<HTMLElement>, 'children'> {
	children?: ComponentChildren;
}

export function HolyText({
	text,
	ciphertext,
	ellipsis,
	revealForBots,
	...attributes
}: HolyTextProps): JSX.Element {
	const { attributes: cloak, placeholder } = textElementProps({
		text,
		ciphertext,
		ellipsis,
		revealForBots,
	});
	return h('holy-text', { ...attributes, ...cloak }, placeholder);
}

export function HolyLink({
	href,
	hrefCipher,
	target,
	children,
	...attributes
}: HolyLinkProps): JSX.Element {
	return h(
		'holy-link',
		{ ...attributes, ...linkElementProps({ href, hrefCipher, target }) },
		children,
	);
}
