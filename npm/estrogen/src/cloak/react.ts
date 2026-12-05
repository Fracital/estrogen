import {
	createElement,
	memo,
	useCallback,
	useRef,
	type ElementType,
	type HTMLAttributes,
	type FocusEvent as ReactFocusEvent,
	type MouseEvent as ReactMouseEvent,
	type ReactNode,
	type PointerEvent as ReactPointerEvent,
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

export const HolyText = memo(function HolyText({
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
});

export const HolyLink = memo(function HolyLink({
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
});

function revealAnchor(
	host: HTMLAnchorElement | null,
	revealedHref: { current: string | undefined },
	cipher: string | undefined,
	href: string | undefined,
): string {
	if (revealedHref.current !== undefined) return revealedHref.current;
	const next = (cipher ? holyDecrypt(cipher) : href) || '#';
	if (host) {
		host.setAttribute('href', next);
		revealedHref.current = next;
	}
	return next;
}

function hideAnchor(
	host: HTMLAnchorElement | null,
	revealedHref: { current: string | undefined },
): void {
	revealedHref.current = undefined;
	host?.setAttribute('href', '#');
}

/**
 * A native anchor with ciphertext in data-eclink and href="#" at rest.
 * Use this for sites whose link CSS and browser semantics depend on <a>.
 * The real URL is set only during interaction, then hidden on blur or leave.
 */
export const HolyNativeLink = memo(function HolyNativeLink({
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
	const revealedHref = useRef<string | undefined>(undefined);
	const propsRef = useRef({
		cipher,
		href,
		target,
		onNavigate,
		onClick,
		onAuxClick,
		onPointerDown,
		onPointerLeave,
		onFocus,
		onBlur,
		onContextMenu,
	});
	if (propsRef.current.cipher !== cipher || propsRef.current.href !== href) {
		revealedHref.current = undefined;
	}
	propsRef.current.cipher = cipher;
	propsRef.current.href = href;
	propsRef.current.target = target;
	propsRef.current.onNavigate = onNavigate;
	propsRef.current.onClick = onClick;
	propsRef.current.onAuxClick = onAuxClick;
	propsRef.current.onPointerDown = onPointerDown;
	propsRef.current.onPointerLeave = onPointerLeave;
	propsRef.current.onFocus = onFocus;
	propsRef.current.onBlur = onBlur;
	propsRef.current.onContextMenu = onContextMenu;

	const handleClick = useCallback(
		(event: ReactMouseEvent<HTMLAnchorElement>): void => {
			const {
				cipher: currentCipher,
				href: currentHref,
				target: linkTarget,
				onClick: click,
				onNavigate: navigate,
			} = propsRef.current;
			click?.(event);
			if (event.defaultPrevented) return;
			const next = revealAnchor(
				host.current,
				revealedHref,
				currentCipher,
				currentHref,
			);
			if (
				!navigate ||
				event.button !== 0 ||
				event.ctrlKey ||
				event.metaKey ||
				event.shiftKey ||
				event.altKey ||
				(linkTarget && linkTarget !== '_self') ||
				/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(next)
			)
				return;
			event.preventDefault();
			navigate(next);
		},
		[],
	);
	const handleAuxClick = useCallback(
		(event: ReactMouseEvent<HTMLAnchorElement>): void => {
			const {
				cipher: currentCipher,
				href: currentHref,
				onAuxClick: auxClick,
			} = propsRef.current;
			auxClick?.(event);
			if (!event.defaultPrevented && event.button === 1) {
				revealAnchor(host.current, revealedHref, currentCipher, currentHref);
			}
		},
		[],
	);
	const handlePointerDown = useCallback(
		(event: ReactPointerEvent<HTMLAnchorElement>): void => {
			const {
				cipher: currentCipher,
				href: currentHref,
				onPointerDown: pointerDown,
			} = propsRef.current;
			revealAnchor(host.current, revealedHref, currentCipher, currentHref);
			pointerDown?.(event);
		},
		[],
	);
	const handlePointerLeave = useCallback(
		(event: ReactPointerEvent<HTMLAnchorElement>): void => {
			hideAnchor(host.current, revealedHref);
			propsRef.current.onPointerLeave?.(event);
		},
		[],
	);
	const handleFocus = useCallback(
		(event: ReactFocusEvent<HTMLAnchorElement>): void => {
			const {
				cipher: currentCipher,
				href: currentHref,
				onFocus: focus,
			} = propsRef.current;
			revealAnchor(host.current, revealedHref, currentCipher, currentHref);
			focus?.(event);
		},
		[],
	);
	const handleBlur = useCallback(
		(event: ReactFocusEvent<HTMLAnchorElement>): void => {
			hideAnchor(host.current, revealedHref);
			propsRef.current.onBlur?.(event);
		},
		[],
	);
	const handleContextMenu = useCallback(
		(event: ReactMouseEvent<HTMLAnchorElement>): void => {
			const {
				cipher: currentCipher,
				href: currentHref,
				onContextMenu: contextMenu,
			} = propsRef.current;
			revealAnchor(host.current, revealedHref, currentCipher, currentHref);
			contextMenu?.(event);
		},
		[],
	);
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
			onAuxClick: handleAuxClick,
			onPointerDown: handlePointerDown,
			onPointerLeave: handlePointerLeave,
			onFocus: handleFocus,
			onBlur: handleBlur,
			onContextMenu: handleContextMenu,
		},
		label,
	);
});
