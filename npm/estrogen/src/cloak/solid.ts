import { createComponent, createMemo } from 'solid-js';
import { Dynamic } from 'solid-js/web';
import './elements.js';
import {
	linkElementProps,
	textElementProps,
	type CloakLinkProps,
	type CloakTextProps,
} from './props.js';

export interface HolyTextProps extends CloakTextProps {
	class?: string;
	id?: string;
}

export interface HolyLinkProps extends CloakLinkProps {
	children?: unknown;
	class?: string;
	id?: string;
}

export function HolyText(props: HolyTextProps) {
	const resolved = createMemo(() => textElementProps(props));
	return createComponent(Dynamic, {
		component: 'holy-text',
		get id() {
			return props.id;
		},
		get class() {
			return props.class;
		},
		get 'attr:ciphertext'() {
			return resolved().attributes.ciphertext;
		},
		get 'attr:ellipsis'() {
			return resolved().attributes.ellipsis;
		},
		get 'attr:reveal-for-bots'() {
			return resolved().attributes['reveal-for-bots'];
		},
		get children() {
			return resolved().placeholder;
		},
	});
}

export function HolyLink(props: HolyLinkProps) {
	const resolved = createMemo(() => linkElementProps(props));
	return createComponent(Dynamic, {
		component: 'holy-link',
		get id() {
			return props.id;
		},
		get class() {
			return props.class;
		},
		get 'attr:href'() {
			return resolved().href;
		},
		get 'attr:href-cipher'() {
			return resolved()['href-cipher'];
		},
		get 'attr:target'() {
			return props.target;
		},
		get children() {
			return props.children;
		},
	});
}
