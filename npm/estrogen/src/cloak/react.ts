import {
	createElement,
	useRef,
	type ElementType,
	type HTMLAttributes,
	type MouseEvent as ReactMouseEvent,
	type ReactNode,
} from 'react';
import './elements.js';
import { holyDecrypt } from './decrypt.js';
import {
	linkElementProps,
	textElementProps,
	type CloakLinkProps,
	type CloakTextProps,
} from './props.js';
import { HolyDomText } from './react-extra.js';
import { cipherFor } from './render.js';

export {
	HolyDomText,
	HolyDynamic,
	HolyInput,
	HolyProse,
	HolyRich,
	useHolyAttr,
} from './react-extra.js';
export type {
	HolyAttrName,
	HolyAttrValues,
	HolyInputProps,
	HolyProseProps,
	HolyRichProps,
	UseHolyAttrOptions,
	UseHolyAttrResult,
} from './react-extra.js';

export interface HolyTextProps
	extends CloakTextProps, Omit<HTMLAttributes<HTMLElement>, 'children'> {
	children?: ReactNode;
	encrypted?: string;
	as?: ElementType;
}

export interface HolyLinkProps
	extends CloakLinkProps, Omit<HTMLAttributes<HTMLElement>, 'children'> {
	children?: ReactNode;
	encryptedHref?: string;
	text?: string;
	encryptedText?: string;
	/** Preserve the native anchor element used by existing React sites. */
	as?: 'a' | 'holy-link';
	/** A client router hook for unmodified clicks on same-site paths. */
	onNavigate?: (href: string) => void;
}

export function HolyText({
	text,
	ciphertext,
	encrypted,
	as,
	ellipsis,
	revealForBots,
	children,
	...attributes
}: HolyTextProps): ReactNode {
	const content = text ?? (typeof children === 'string' ? children : '');
	const cipher = ciphertext ?? encrypted;
	if (as) {
		return createElement(HolyDomText, {
			...attributes,
			as,
			text: content,
			ciphertext: cipher,
			ellipsis,
			revealForBots,
		});
	}
	const { attributes: cloak, placeholder } = textElementProps({
		text: content,
		ciphertext: cipher,
		ellipsis,
		revealForBots,
	});
	return createElement('holy-text', { ...attributes, ...cloak }, placeholder);
}

export function HolyLink({
	as,
	href,
	hrefCipher,
	encryptedHref,
	target,
	children,
	text,
	encryptedText,
	onNavigate,
	onClick,
	...attributes
}: HolyLinkProps): ReactNode {
	if (as === 'a') {
		return createElement(HolyNativeLink, {
			...attributes,
			href,
			hrefCipher,
			encryptedHref,
			target,
			children,
			text,
			encryptedText,
			onNavigate,
			onClick,
		});
	}
	const label =
		typeof text === 'string'
			? createElement(HolyText, { text, ciphertext: encryptedText })
			: children;
	const handleClick = (event: ReactMouseEvent<HTMLElement>): void => {
		onClick?.(event);
		if (
			event.defaultPrevented ||
			!onNavigate ||
			event.button !== 0 ||
			event.ctrlKey ||
			event.metaKey ||
			event.shiftKey ||
			event.altKey ||
			(target && target !== '_self')
		)
			return;
		const destination = href ?? holyDecrypt(hrefCipher ?? encryptedHref ?? '');
		// Keep external links and explicit protocols on the browser's native path.
		if (!destination || /^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(destination))
			return;
		event.preventDefault();
		onNavigate(destination);
	};
	return createElement(
		'holy-link',
		{
			...attributes,
			...linkElementProps({
				href,
				hrefCipher: hrefCipher ?? encryptedHref,
				target,
			}),
			onClick: handleClick,
		},
		label,
	);
}

/**
 * A native anchor with ciphertext in data-eclink and href="#" at rest.
 * Use this for sites whose link CSS and browser semantics depend on <a>.
 * The real URL is set only during interaction, then hidden on blur or leave.
 */
export function HolyNativeLink({
	href,
	hrefCipher,
	encryptedHref,
	target,
	text,
	encryptedText,
	children,
	onNavigate,
	onClick,
	onAuxClick,
	onPointerDown,
	onPointerLeave,
	onFocus,
	onBlur,
	onContextMenu,
	className = '',
	as: _as,
	...attributes
}: HolyLinkProps): ReactNode {
	const host = useRef<HTMLAnchorElement>(null);
	const cipher = cipherFor(href ?? '', hrefCipher ?? encryptedHref);
	const destination = (): string =>
		(cipher ? holyDecrypt(cipher) : href) || '#';
	const reveal = (): void => {
		const next = destination();
		if (host.current) host.current.setAttribute('href', next);
	};
	const hide = (): void => {
		host.current?.setAttribute('href', '#');
	};
	const handleClick = (event: ReactMouseEvent<HTMLAnchorElement>): void => {
		onClick?.(event);
		if (event.defaultPrevented) return;
		reveal();
		const next = host.current?.getAttribute('href') ?? '#';
		if (
			!onNavigate ||
			event.button !== 0 ||
			event.ctrlKey ||
			event.metaKey ||
			event.shiftKey ||
			event.altKey ||
			(target && target !== '_self') ||
			/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(next)
		)
			return;
		event.preventDefault();
		onNavigate(next);
	};
	const label =
		typeof text === 'string'
			? createElement(HolyText, { as: 'span', text, ciphertext: encryptedText })
			: children;
	return createElement(
		'a',
		{
			...attributes,
			ref: host,
			href: '#',
			'data-eclink': cipher,
			target,
			className: `holy-link ${className}`.trim(),
			onClick: handleClick,
			onAuxClick: (event: ReactMouseEvent<HTMLAnchorElement>) => {
				onAuxClick?.(event);
				if (!event.defaultPrevented && event.button === 1) reveal();
			},
			onPointerDown: (event: React.PointerEvent<HTMLAnchorElement>) => {
				reveal();
				onPointerDown?.(event);
			},
			onPointerLeave: (event: React.PointerEvent<HTMLAnchorElement>) => {
				hide();
				onPointerLeave?.(event);
			},
			onFocus: (event: React.FocusEvent<HTMLAnchorElement>) => {
				reveal();
				onFocus?.(event);
			},
			onBlur: (event: React.FocusEvent<HTMLAnchorElement>) => {
				hide();
				onBlur?.(event);
			},
			onContextMenu: (event: React.MouseEvent<HTMLAnchorElement>) => {
				reveal();
				onContextMenu?.(event);
			},
		},
		label,
	);
}
