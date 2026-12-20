// The framework-agnostic layer: <holy-text> and <holy-link> custom elements.
// These are the primitive every framework wrapper renders, and they work on
// their own in plain HTML, with htm, or in any framework that can emit a custom
// element. The real text lives only as ciphertext until the element reveals it
// into a closed shadow root, which keeps it out of the light DOM / innerHTML.

import { holyDecrypt, isLikelyBot } from './decrypt.js';
import {
	cipherFor,
	ELLIPSIS_SHADOW_CSS,
	getEllipsisStyleSheet,
	makeDashPlaceholder,
	resolveHoly,
} from './render.js';

// Importing the core must not throw in a non-DOM runtime (SSR, a build step, a
// test). HTMLElement is only a real base in the browser; elsewhere a stub keeps
// the class declarations evaluable. The elements are never constructed without
// customElements, so the stub is never used at runtime.
const ElementBase: typeof HTMLElement =
	typeof HTMLElement !== 'undefined'
		? HTMLElement
		: (class {} as unknown as typeof HTMLElement);

/**
 * <holy-text ciphertext="..." [text="..."] [ellipsis] [reveal-for-bots]>----</holy-text>
 *
 * Ships with a dash placeholder as its light-DOM text. On connect it resolves
 * the real text and, unless kept (bot / decrypt failure), attaches a closed
 * shadow root holding the plaintext. A shadow root suppresses the light dash
 * text, so the host shows the real string without it ever being in innerHTML.
 */
export class HolyTextElement extends ElementBase {
	static get observedAttributes(): string[] {
		return [
			'ciphertext',
			'data-ectext',
			'text',
			'data-text',
			'ellipsis',
			'reveal-for-bots',
		];
	}

	private shadow?: ShadowRoot;
	private observer?: MutationObserver;
	private ellipsisStyle?: HTMLStyleElement;
	private ellipsisSpan?: HTMLSpanElement;
	private adoptedEllipsis = false;
	private textNode?: Text;
	private capturedText?: string;
	private lastScrubbed?: string;
	private scrubbing = false;
	private lastRender?: {
		kind: 'keep' | 'reveal';
		value: string;
		ellipsis: boolean;
	};

	connectedCallback(): void {
		this.reveal();
		// Framework hydration can replace a text child without changing an
		// attribute. Observe only the light DOM, never the closed shadow root.
		if (typeof MutationObserver !== 'undefined') {
			this.observer ??= new MutationObserver(() => {
				if (this.scrubbing) return;
				this.reveal();
			});
			this.observer.observe(this, {
				childList: true,
				characterData: true,
				subtree: true,
			});
		}
	}

	disconnectedCallback(): void {
		this.observer?.disconnect();
	}

	attributeChangedCallback(): void {
		if (this.isConnected) this.reveal();
	}

	private get sourceText(): string {
		const attr = this.getAttribute('text') ?? this.getAttribute('data-text');
		if (attr !== null) return attr;
		const light = this.textContent ?? '';
		if (
			this.lastScrubbed !== undefined &&
			light === this.lastScrubbed &&
			this.capturedText !== undefined
		) {
			return this.capturedText;
		}
		return light;
	}

	private reveal(): void {
		const text = this.sourceText;
		const cipher =
			this.getAttribute('ciphertext') ??
			this.getAttribute('data-ectext') ??
			cipherFor(text) ??
			undefined;
		const res = resolveHoly(text, cipher, {
			revealForBots: this.hasAttribute('reveal-for-bots'),
		});
		const isEllipsis = this.hasAttribute('ellipsis');
		const value =
			res.kind === 'keep' ? makeDashPlaceholder(text) : res.plaintext;
		if (
			this.lastRender &&
			this.lastRender.kind === res.kind &&
			this.lastRender.value === value &&
			this.lastRender.ellipsis === (res.kind === 'reveal' && isEllipsis)
		) {
			return;
		}
		if (res.kind === 'keep') {
			// Once a closed shadow root exists, the browser no longer displays the
			// light DOM. Keep the placeholder visible after a failed re-decrypt.
			if (this.shadow) {
				if (this.adoptedEllipsis) {
					this.shadow.adoptedStyleSheets = [];
					this.adoptedEllipsis = false;
				}
				this.ellipsisStyle = undefined;
				this.ellipsisSpan = undefined;
				if (this.textNode) {
					this.textNode.data = value;
				} else {
					this.textNode = document.createTextNode(value);
					this.shadow.replaceChildren(this.textNode);
				}
				this.lastRender = { kind: 'keep', value, ellipsis: false };
			}
			return;
		}

		if (!this.shadow) this.shadow = this.attachShadow({ mode: 'closed' });
		if (isEllipsis) {
			if (this.ellipsisSpan) {
				this.ellipsisSpan.textContent = value;
			} else {
				const sheet = getEllipsisStyleSheet();
				const span = document.createElement('span');
				span.className = 'holy-ellipsis';
				span.textContent = value;
				if (sheet && 'adoptedStyleSheets' in this.shadow) {
					this.shadow.adoptedStyleSheets = [sheet];
					this.adoptedEllipsis = true;
					this.shadow.replaceChildren(span);
					this.ellipsisStyle = undefined;
				} else {
					const style = document.createElement('style');
					style.textContent = ELLIPSIS_SHADOW_CSS;
					this.shadow.replaceChildren(style, span);
					this.ellipsisStyle = style;
				}
				this.ellipsisSpan = span;
				this.textNode = undefined;
			}
		} else {
			if (this.adoptedEllipsis) {
				this.shadow.adoptedStyleSheets = [];
				this.adoptedEllipsis = false;
			}
			this.ellipsisStyle = undefined;
			this.ellipsisSpan = undefined;
			if (this.textNode) {
				this.textNode.data = value;
			} else {
				this.textNode = document.createTextNode(value);
				this.shadow.replaceChildren(this.textNode);
			}
		}
		this.lastRender = { kind: 'reveal', value, ellipsis: isEllipsis };
		// Replace plaintext in the light DOM with dashes so document.body.textContent
		// does not leak unregistered or hydrated text after it moves to the closed root.
		const masked = makeDashPlaceholder(value);
		const currentLight = this.textContent ?? '';
		if (currentLight !== masked && currentLight !== '') {
			this.capturedText = text;
			this.scrubbing = true;
			try {
				this.textContent = masked;
				this.lastScrubbed = masked;
				this.observer?.takeRecords();
			} finally {
				this.scrubbing = false;
			}
		}
	}
}

/**
 * <holy-link href-cipher="..." [target="_blank"]>Label</holy-link>
 *
 * Renders an anchor whose href is "#" at rest; the real href is decrypted and
 * applied only on pointer/focus interaction, and restored to "#" on leave, so
 * the URL is never sitting in the shipped markup. Click decrypts and navigates.
 */
export class HolyLinkElement extends ElementBase {
	static get observedAttributes(): string[] {
		return ['href-cipher', 'data-eclink', 'href', 'target', 'rel', 'download'];
	}

	private shadow?: ShadowRoot;
	private anchor?: HTMLAnchorElement;
	private revealedHref?: string;

	connectedCallback(): void {
		this.build();
	}

	attributeChangedCallback(name: string): void {
		if (name === 'href-cipher' || name === 'data-eclink' || name === 'href') {
			this.revealedHref = undefined;
		}
		if (this.isConnected) this.build();
	}

	private realHref(): string {
		const cipher =
			this.getAttribute('href-cipher') ?? this.getAttribute('data-eclink');
		if (!cipher) return this.getAttribute('href') ?? '#';
		return holyDecrypt(cipher) || '#';
	}

	private build(): void {
		if (!this.shadow) this.shadow = this.attachShadow({ mode: 'closed' });
		if (!this.anchor) {
			const a = document.createElement('a');
			a.setAttribute('href', '#');
			a.appendChild(document.createElement('slot'));
			this.shadow.replaceChildren(a);
			this.anchor = a;

			const reveal = (): void => {
				if (isLikelyBot()) return;
				if (this.revealedHref !== undefined) return;
				const next = this.realHref();
				this.revealedHref = next;
				a.setAttribute('href', next);
			};
			const hide = (): void => {
				if (!this.matches(':focus-within')) {
					this.revealedHref = undefined;
					a.setAttribute('href', '#');
				}
			};
			a.addEventListener('pointerenter', reveal);
			a.addEventListener('pointerdown', reveal);
			a.addEventListener('focus', reveal);
			a.addEventListener('pointerleave', hide);
			a.addEventListener('blur', () => {
				this.revealedHref = undefined;
				a.setAttribute('href', '#');
			});
			// Preserve the browser's native behavior for middle click,
			// Ctrl/Meta/Shift click, download, target and keyboard activation.
			// Do not call window.open or preventDefault for a valid href.
			a.addEventListener('click', (event) => {
				reveal();
				if (a.getAttribute('href') === '#') event.preventDefault();
			});
			a.addEventListener('auxclick', reveal);
		}
		for (const attr of ['target', 'rel', 'download']) {
			const value = this.getAttribute(attr);
			if (value === null) this.anchor.removeAttribute(attr);
			else this.anchor.setAttribute(attr, value);
		}
	}
}

/**
 * Register the cloak custom elements. Idempotent and safe to call more than
 * once; a name already defined is left as-is.
 */
export function defineCloakElements(tags?: {
	text?: string;
	link?: string;
}): void {
	if (typeof customElements === 'undefined') return;
	const textTag = tags?.text ?? 'holy-text';
	const linkTag = tags?.link ?? 'holy-link';
	if (textTag === linkTag)
		throw new Error('cloak: text and link tags must differ');
	// The registry permits a given constructor under only one tag. An alias
	// needs its own subclass, including when the default tag already exists.
	if (!customElements.get(textTag))
		customElements.define(
			textTag,
			textTag === 'holy-text'
				? HolyTextElement
				: class extends HolyTextElement {},
		);
	if (!customElements.get(linkTag))
		customElements.define(
			linkTag,
			linkTag === 'holy-link'
				? HolyLinkElement
				: class extends HolyLinkElement {},
		);
}

// Auto-define with the default tag names when a DOM is present, so importing
// the core is enough to use <holy-text>/<holy-link> in plain HTML.
defineCloakElements();

export { makeDashPlaceholder };
