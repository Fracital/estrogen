import { createComponent } from 'solid-js';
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
	const get = () => textElementProps(props);
	return createComponent(Dynamic, {
		component: 'holy-text',
		get id() {
			return props.id;
		},
		get class() {
			return props.class;
		},
		get 'attr:ciphertext'() {
			return get().attributes.ciphertext;
		},
		get 'attr:ellipsis'() {
			return get().attributes.ellipsis;
		},
		get 'attr:reveal-for-bots'() {
			return get().attributes['reveal-for-bots'];
		},
		get children() {
			return get().placeholder;
		},
	});
}

export function HolyLink(props: HolyLinkProps) {
	return createComponent(Dynamic, {
		component: 'holy-link',
		get id() {
			return props.id;
		},
		get class() {
			return props.class;
		},
		get 'attr:href'() {
			return linkElementProps(props).href;
		},
		get 'attr:href-cipher'() {
			return linkElementProps(props)['href-cipher'];
		},
		get 'attr:target'() {
			return props.target;
		},
		get children() {
			return props.children;
		},
	});
}
