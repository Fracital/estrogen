import {
	Children,
	createElement,
	forwardRef,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	type ElementType,
	type HTMLAttributes,
	type InputHTMLAttributes,
	type ReactNode,
	type RefCallback,
} from 'react';
import type { CloakTextProps } from './props.js';
import {
	cipherFor,
	ELLIPSIS_SHADOW_CSS,
	makeDashPlaceholder,
	resolveHoly,
} from './render.js';

export interface HolyRichProps extends HTMLAttributes<HTMLElement> {
	as?: ElementType;
	children?: ReactNode;
}

/** Encrypt static inline text runs, leaving wrapped elements and numbers alone. */
export function HolyRich({
	as: Component = 'span',
	className = '',
	children,
	...props
}: HolyRichProps) {
	const mapped = Children.map(children, (child) => {
		if (typeof child !== 'string' || child.trim() === '') return child;
		return createElement(HolyDomText, { as: 'span', text: child });
	});
	return createElement(
		Component,
		{ ...props, className: `holy-rich ${className}`.trim() },
		mapped,
	);
}

/** A visible dynamic span inside HolyRich. */
export function HolyDynamic({
	className = '',
	children,
	...props
}: HTMLAttributes<HTMLSpanElement>) {
	return createElement(
		'span',
		{ ...props, className: `holy-dynamic ${className}`.trim() },
		children,
	);
}

export interface HolyProseProps
	extends HTMLAttributes<HTMLElement>, CloakTextProps {
	as?: ElementType;
	encrypted?: string;
	children?: string;
	mode?: 'light' | 'shadow';
}

/**
 * Long selectable text, revealed into the light DOM or an open shadow root.
 * Unlike HolyText, selection and copying take priority over a closed root.
 */
export function HolyProse({
	as: Component = 'span',
	text,
	children,
	ciphertext,
	encrypted,
	mode = 'light',
	revealForBots,
	className = '',
	...props
}: HolyProseProps) {
	const content = text ?? children ?? '';
	const cipher = cipherFor(content, ciphertext ?? encrypted);
	const ref = useRef<HTMLElement | null>(null);
	const shadow = useRef<ShadowRoot | null>(null);
	useEffect(() => {
		const host = ref.current;
		if (!host) return;
		const result = resolveHoly(content, cipher, { revealForBots });
		if (result.kind === 'keep') {
			if (shadow.current)
				shadow.current.textContent = makeDashPlaceholder(content);
			return;
		}
		if (mode === 'shadow') {
			if (!shadow.current) shadow.current = host.attachShadow({ mode: 'open' });
			shadow.current.textContent = result.plaintext;
		} else if (shadow.current) {
			// A shadow root cannot be detached; keep it after a mode change.
			shadow.current.textContent = result.plaintext;
		} else {
			host.textContent = result.plaintext;
		}
	}, [content, cipher, mode, revealForBots]);
	return createElement(
		Component,
		{
			...props,
			className: `holy-prose ${className}`.trim(),
			ref,
			'data-ectext': cipher,
		},
		makeDashPlaceholder(content),
	);
}

export type HolyAttrName =
	'aria-label' | 'aria-description' | 'title' | 'placeholder' | 'alt';
export type HolyAttrValues = Partial<Record<HolyAttrName, string>>;
export interface UseHolyAttrOptions {
	revealForBots?: boolean;
}
export interface UseHolyAttrResult {
	ref: RefCallback<HTMLElement>;
	placeholder: Record<string, string>;
}

/**
 * Keep accessible attributes as dashes in SSR HTML, then restore their text
 * on mount. The pre-hydration accessible name is dashes, not the real label.
 */
export function useHolyAttr(
	values: HolyAttrValues,
	opts?: UseHolyAttrOptions,
): UseHolyAttrResult {
	const signature = JSON.stringify(values);
	const revealForBots = opts?.revealForBots ?? false;
	const placeholder = useMemo(() => {
		const out: Record<string, string> = Object.create(null);
		for (const [name, value] of Object.entries(values)) {
			if (typeof value === 'string') out[name] = makeDashPlaceholder(value);
		}
		return out;
	}, [signature]);
	const nodeRef = useRef<HTMLElement | null>(null);
	const apply = useCallback(
		(node: HTMLElement) => {
			for (const [name, value] of Object.entries(values)) {
				if (typeof value !== 'string') continue;
				const resolved = resolveHoly(value, cipherFor(value), {
					revealForBots,
				});
				if (resolved.kind === 'reveal')
					node.setAttribute(name, resolved.plaintext);
				else node.setAttribute(name, makeDashPlaceholder(value));
			}
		},
		// eslint-disable-next-line react-hooks/exhaustive-deps
		[signature, revealForBots],
	);
	const ref = useCallback<RefCallback<HTMLElement>>(
		(node) => {
			nodeRef.current = node;
			if (node) apply(node);
		},
		[apply],
	);
	useLayoutEffect(() => {
		if (nodeRef.current) apply(nodeRef.current);
	}, [apply]);
	return { ref, placeholder };
}

export interface HolyInputProps extends Omit<
	InputHTMLAttributes<HTMLInputElement>,
	'ref'
> {
	as?: 'input' | 'textarea';
}

/** Input and textarea with cloaked placeholder, title and aria-label. */
export const HolyInput = forwardRef<
	HTMLInputElement | HTMLTextAreaElement,
	HolyInputProps
>(function HolyInput(
	{ as = 'input', placeholder, title, 'aria-label': ariaLabel, ...rest },
	forwardedRef,
) {
	const values: HolyAttrValues = {};
	if (typeof placeholder === 'string') values.placeholder = placeholder;
	if (typeof title === 'string') values.title = title;
	if (typeof ariaLabel === 'string') values['aria-label'] = ariaLabel;
	const { ref, placeholder: attrs } = useHolyAttr(values);
	const combined = useCallback<
		RefCallback<HTMLInputElement | HTMLTextAreaElement>
	>(
		(node) => {
			ref(node);
			if (typeof forwardedRef === 'function') forwardedRef(node);
			else if (forwardedRef) forwardedRef.current = node;
		},
		[ref, forwardedRef],
	);
	return createElement(as, { ...attrs, ...rest, ref: combined });
});

export interface HolyDomTextProps
	extends CloakTextProps, HTMLAttributes<HTMLElement> {
	as: ElementType;
	encrypted?: string;
	children?: string;
}

/** Preserve a native DOM host (`as='h1'`, `as='span'`) from legacy React sites. */
export function HolyDomText({
	as: Component,
	text,
	children,
	ciphertext,
	encrypted,
	ellipsis,
	revealForBots,
	className = '',
	style,
	...props
}: HolyDomTextProps) {
	const content = text ?? children ?? '';
	const cipher = cipherFor(content, ciphertext ?? encrypted);
	const host = useRef<HTMLElement | null>(null);
	const shadow = useRef<ShadowRoot | null>(null);
	useEffect(() => {
		if (!host.current) return;
		const resolved = resolveHoly(content, cipher, { revealForBots });
		if (resolved.kind === 'keep') {
			if (shadow.current)
				shadow.current.textContent = makeDashPlaceholder(content);
			return;
		}
		if (!shadow.current)
			shadow.current = host.current.attachShadow({ mode: 'closed' });
		if (!ellipsis) {
			shadow.current.textContent = resolved.plaintext;
			return;
		}
		const style = document.createElement('style');
		style.textContent = ELLIPSIS_SHADOW_CSS;
		const span = document.createElement('span');
		span.className = 'holy-ellipsis';
		span.textContent = resolved.plaintext;
		shadow.current.replaceChildren(style, span);
	}, [content, cipher, ellipsis, revealForBots]);
	const hostStyle = ellipsis
		? {
				display: 'inline-block',
				maxWidth: '100%',
				overflow: 'hidden',
				textOverflow: 'ellipsis',
				whiteSpace: 'nowrap',
				...style,
			}
		: style;
	return createElement(
		Component,
		{
			...props,
			ref: host,
			className: `obfuscated-text ${className}`.trim(),
			style: hostStyle,
			'data-ectext': cipher,
		},
		makeDashPlaceholder(content),
	);
}
