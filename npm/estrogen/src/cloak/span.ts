// Optional Astro span-host compatibility. website2 uses native span elements
// as encrypted text and link hosts. Keep that DOM contract for site migrations
// without changing the default <holy-text> and <holy-link> components.
import { holyDecrypt, isLikelyBot } from './decrypt.js';
import { makeDashPlaceholder } from './render.js';

export type SpanNavigate = (href: string) => void | Promise<void>;

let installed = false;
let navigate: SpanNavigate | undefined;
const textRoots = new WeakMap<HTMLSpanElement, ShadowRoot>();
const textValues = new WeakMap<HTMLSpanElement, string>();
const linkStates = new WeakMap<
	HTMLSpanElement,
	{ href: string; target: string | null }
>();

/** Reveal encrypted website2-style text into closed roots on native spans. */
export function revealSpanText(root: ParentNode = document): void {
	if (isLikelyBot()) return;
	for (const host of root.querySelectorAll<HTMLSpanElement>(
		'span[data-ectext]',
	)) {
		const cipher = host.getAttribute('data-ectext');
		if (!cipher) continue;
		const plaintext = holyDecrypt(cipher);
		if (!plaintext) {
			// A failed decryption on a reused host must not keep showing the
			// previous route's plaintext. Retain ciphertext so it can retry.
			textRoots
				.get(host)
				?.replaceChildren(document.createTextNode(host.textContent || '---'));
			textValues.delete(host);
			continue;
		}
		try {
			let shadow = textRoots.get(host);
			if (!shadow) {
				shadow = host.attachShadow({ mode: 'closed' });
				textRoots.set(host, shadow);
			}
			if (textValues.get(host) !== plaintext) {
				shadow.replaceChildren(document.createTextNode(plaintext));
				textValues.set(host, plaintext);
			}
			if (typeof host.textContent === 'string' && host.textContent !== '') {
				const masked = makeDashPlaceholder(plaintext);
				if (host.textContent !== masked) host.textContent = masked;
			}
			host.removeAttribute('data-ectext');
		} catch {
			// Leave the dash placeholder and ciphertext for a later hydration pass.
		}
	}
}

/** Bind website2-style span links once, without writing URLs into the DOM. */
export function bindSpanLinks(root: ParentNode = document): void {
	// Unlike text reveal, website2's link binding is not gated by webdriver.
	// Keep navigation active while the bot tripwire holds the text placeholder.
	for (const host of root.querySelectorAll<HTMLSpanElement>(
		'span[data-eclink]',
	)) {
		const cipher = host.getAttribute('data-eclink');
		if (!cipher) continue;
		const href = holyDecrypt(cipher);
		if (!href) {
			const previous = linkStates.get(host);
			if (previous) previous.href = '';
			continue;
		}
		const target = host.getAttribute('data-target');
		const existing = linkStates.get(host);
		if (existing) {
			// Astro's DOM morph can reuse a span for a new route. Update the
			// existing listeners instead of retaining a stale captured href.
			existing.href = href;
			existing.target = target;
			host.removeAttribute('data-eclink');
			if (target !== null) host.removeAttribute('data-target');
			continue;
		}
		const current = { href, target };
		linkStates.set(host, current);
		host.removeAttribute('data-eclink');
		if (target !== null) host.removeAttribute('data-target');
		host.addEventListener('mouseup', (event) => {
			if (event.button === 1 && current.href) {
				event.preventDefault();
				window.open(current.href, '_blank');
			}
		});
		host.addEventListener('click', (event) => {
			if (event.defaultPrevented) return;
			event.preventDefault();
			if (!current.href) return;
			if (
				event.ctrlKey ||
				event.metaKey ||
				event.shiftKey ||
				event.button === 1
			) {
				window.open(current.href, '_blank');
			} else if (current.target) {
				window.open(current.href, current.target);
			} else if (navigate) {
				void navigate(current.href);
			} else {
				window.location.assign(current.href);
			}
		});
	}
}

/** Re-run the two span passes after each Astro view transition. */
export function setupSpanCloak(onNavigate?: SpanNavigate): void {
	if (typeof document === 'undefined') return;
	if (onNavigate) navigate = onNavigate;
	if (!installed) {
		installed = true;
		document.addEventListener('astro:page-load', refreshSpanCloak);
	}
	refreshSpanCloak();
}

export function refreshSpanCloak(): void {
	if (typeof document === 'undefined') return;
	revealSpanText(document);
	bindSpanLinks(document);
}
