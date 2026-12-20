import {
	Children,
	createElement,
	forwardRef,
	memo,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	type CSSProperties,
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
	getEllipsisStyleSheet,
	makeDashPlaceholder,
	resolveHoly,
} from './render.js';
import { canAttachShadow, getOrCreateClosedShadow } from './shadow.js';

const ELLIPSIS_HOST_STYLE: CSSProperties = Object.freeze({
	display: 'inline-block',
	maxWidth: '100%',
	overflow: 'hidden',
	textOverflow: 'ellipsis',
	whiteSpace: 'nowrap',
});

export interface HolyRichProps extends HTMLAttributes<HTMLElement> {
	as?: ElementType;
	children?: ReactNode;
}

/** Encrypt static inline text runs, leaving wrapped elements and numbers alone. */
export const HolyRich = memo(function HolyRich({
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
});

/** A visible dynamic span inside HolyRich. */
export const HolyDynamic = memo(function HolyDynamic({
	className = '',
	children,
	...props
}: HTMLAttributes<HTMLSpanElement>) {
	return createElement(
		'span',
		{ ...props, className: `holy-dynamic ${className}`.trim() },
		children,
	);
});

export interface HolyProseProps
	extends HTMLAttributes<HTMLElement>, CloakTextProps {
	as?: ElementType;
	encrypted?: string;
	children?: string;
	mode?: 'light' | 'shadow' | 'closed';
}

/**
 * Long selectable text, revealed into the light DOM, an open shadow root, or a
 * closed shadow root (`mode="closed"`).
 * Unlike HolyText, default mode keeps light DOM for selection and copying.
 */
export const HolyProse = memo(function HolyProse({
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
			if (shadow.current) {
				const placeholder = makeDashPlaceholder(content);
				if (shadow.current.textContent !== placeholder) {
					shadow.current.textContent = placeholder;
				}
			}
			return;
		}
		if (mode === 'closed') {
			if (!shadow.current) {
				shadow.current = getOrCreateClosedShadow(host);
			}
			if (shadow.current && shadow.current.textContent !== result.plaintext) {
				shadow.current.textContent = result.plaintext;
			}
		} else if (mode === 'shadow') {
			if (!shadow.current) shadow.current = host.attachShadow({ mode: 'open' });
			if (shadow.current.textContent !== result.plaintext) {
				shadow.current.textContent = result.plaintext;
			}
		} else if (shadow.current) {
			// A shadow root cannot be detached; keep it after a mode change.
			if (shadow.current.textContent !== result.plaintext) {
				shadow.current.textContent = result.plaintext;
			}
		} else if (host.textContent !== result.plaintext) {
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
});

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

function attrValuesSignature(values: HolyAttrValues): string {
	let sig = '';
	for (const key in values) {
		if (!Object.prototype.hasOwnProperty.call(values, key)) continue;
		const value = values[key as HolyAttrName];
		if (typeof value === 'string') {
			sig += `${key.length}:${key}=${value.length}:${value};`;
		}
	}
	return sig;
}

/**
 * Keep accessible attributes as dashes in SSR HTML, then restore their text
 * on mount. The pre-hydration accessible name is dashes, not the real label.
 */
export function useHolyAttr(
	values: HolyAttrValues,
	opts?: UseHolyAttrOptions,
): UseHolyAttrResult {
	const signature = attrValuesSignature(values);
	const revealForBots = opts?.revealForBots ?? false;
	const placeholder = useMemo(() => {
		const out: Record<string, string> = Object.create(null);
		for (const name in values) {
			if (!Object.prototype.hasOwnProperty.call(values, name)) continue;
			const value = values[name as HolyAttrName];
			if (typeof value === 'string') out[name] = makeDashPlaceholder(value);
		}
		return out;
		// eslint-disable-next-line react-hooks/exhaustive-deps
	}, [signature]);
	const nodeRef = useRef<HTMLElement | null>(null);
	const appliedRef = useRef<{
		node: HTMLElement | null;
		apply: ((node: HTMLElement) => void) | null;
	}>({ node: null, apply: null });
	const apply = useCallback(
		(node: HTMLElement) => {
			for (const name in values) {
				if (!Object.prototype.hasOwnProperty.call(values, name)) continue;
				const value = values[name as HolyAttrName];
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
	const applyRef = useRef(apply);
	applyRef.current = apply;
	const ref = useCallback<RefCallback<HTMLElement>>((node) => {
		nodeRef.current = node;
		if (!node) {
			appliedRef.current = { node: null, apply: null };
			return;
		}
		const fn = applyRef.current;
		fn(node);
		appliedRef.current = { node, apply: fn };
	}, []);
	useLayoutEffect(() => {
		const node = nodeRef.current;
		if (!node) return;
		if (appliedRef.current.node === node && appliedRef.current.apply === apply)
			return;
		apply(node);
		appliedRef.current = { node, apply };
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
export const HolyInput = memo(
	forwardRef<HTMLInputElement | HTMLTextAreaElement, HolyInputProps>(
		function HolyInput(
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
		},
	),
);

export interface HolyDomTextProps
	extends CloakTextProps, HTMLAttributes<HTMLElement> {
	as: ElementType;
	encrypted?: string;
	children?: string;
}

/** Preserve a native DOM host (`as='h1'`, `as='span'`) from legacy React sites. */
export const HolyDomText = memo(function HolyDomText({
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
}: HolyDomTextProps): ReactNode {
	const content = text ?? children ?? '';
	const cipher = cipherFor(content, ciphertext ?? encrypted);
	const host = useRef<HTMLElement | null>(null);
	const shadow = useRef<ShadowRoot | null>(null);
	const ellipsisNodes = useRef<{
		style: HTMLStyleElement | null;
		span: HTMLSpanElement;
		adopted: boolean;
	} | null>(null);
	const lastText = useRef<string | undefined>(undefined);
	const mustWrap = typeof Component === 'string' && !canAttachShadow(Component);
	useEffect(() => {
		if (mustWrap || !host.current) return;
		const resolved = resolveHoly(content, cipher, { revealForBots });
		if (resolved.kind === 'keep') {
			if (shadow.current) {
				if (ellipsisNodes.current) {
					if (
						ellipsisNodes.current.adopted &&
						'adoptedStyleSheets' in shadow.current
					) {
						shadow.current.adoptedStyleSheets = [];
					}
					ellipsisNodes.current = null;
					lastText.current = undefined;
				}
				const placeholder = makeDashPlaceholder(content);
				if (lastText.current !== placeholder) {
					shadow.current.textContent = placeholder;
					lastText.current = placeholder;
				}
			}
			return;
		}
		if (!shadow.current) {
			shadow.current = getOrCreateClosedShadow(host.current);
		}
		if (!shadow.current) return;
		if (!ellipsis) {
			if (ellipsisNodes.current) {
				if (
					ellipsisNodes.current.adopted &&
					'adoptedStyleSheets' in shadow.current
				) {
					shadow.current.adoptedStyleSheets = [];
				}
				ellipsisNodes.current = null;
				lastText.current = undefined;
			}
			if (lastText.current !== resolved.plaintext) {
				shadow.current.textContent = resolved.plaintext;
				lastText.current = resolved.plaintext;
			}
			return;
		}
		if (ellipsisNodes.current) {
			if (lastText.current !== resolved.plaintext) {
				ellipsisNodes.current.span.textContent = resolved.plaintext;
				lastText.current = resolved.plaintext;
			}
			return;
		}
		const spanEl = document.createElement('span');
		spanEl.className = 'holy-ellipsis';
		spanEl.textContent = resolved.plaintext;
		const sheet =
			'adoptedStyleSheets' in shadow.current ? getEllipsisStyleSheet() : null;
		if (sheet) {
			shadow.current.adoptedStyleSheets = [sheet];
			shadow.current.replaceChildren(spanEl);
			ellipsisNodes.current = { style: null, span: spanEl, adopted: true };
		} else {
			const styleEl = document.createElement('style');
			styleEl.textContent = ELLIPSIS_SHADOW_CSS;
			shadow.current.replaceChildren(styleEl, spanEl);
			ellipsisNodes.current = { style: styleEl, span: spanEl, adopted: false };
		}
		lastText.current = resolved.plaintext;
	}, [mustWrap, content, cipher, ellipsis, revealForBots]);
	if (mustWrap) {
		return createElement(
			Component,
			{ ...props, className, style },
			createElement(HolyDomText, {
				as: 'span',
				text: content,
				ciphertext: cipher,
				ellipsis,
				revealForBots,
			}),
		);
	}
	const hostStyle = ellipsis
		? style
			? { ...ELLIPSIS_HOST_STYLE, ...style }
			: ELLIPSIS_HOST_STYLE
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
});
