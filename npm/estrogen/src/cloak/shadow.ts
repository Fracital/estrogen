// Shared closed Shadow DOM helpers, DOM-wide cloaker, and light-DOM leak auditor.
// Keeping these primitives in one module lets custom elements, React wrappers,
// and runtime guards share the same spec-allowed shadow host list and WeakMap
// root cache without throwing on non-shadowable tags or remounts.

import { makeDashPlaceholder } from './render.js';

/** Native HTML tags allowed by the DOM spec to host a ShadowRoot. */
export const SHADOW_HOST_TAGS: ReadonlySet<string> = new Set([
	'article',
	'aside',
	'blockquote',
	'body',
	'div',
	'footer',
	'h1',
	'h2',
	'h3',
	'h4',
	'h5',
	'h6',
	'header',
	'main',
	'nav',
	'p',
	'section',
	'span',
]);

/** Tags whose light-DOM text nodes must never be wrapped or moved into a shadow root. */
const SKIP_TAGS: ReadonlySet<string> = new Set([
	'script',
	'style',
	'noscript',
	'template',
	'textarea',
	'title',
	'option',
	'optgroup',
	'svg',
	'math',
	'iframe',
	'object',
	'canvas',
	'audio',
	'video',
	'holy-text',
	'holy-link',
]);

const TEXT_NODE = 3;
const ELEMENT_NODE = 1;
const CLOAKED_ATTR = 'data-estrogen-cloaked';
const NO_CLOAK_ATTR = 'data-estrogen-no-cloak';

const closedRoots = new WeakMap<HTMLElement, ShadowRoot>();
const inPlaceStates = new WeakMap<
	Text,
	{ shadow: ShadowRoot; shadowText: Text; lastScrubbed: string }
>();

/** Return true if the tag name can host a ShadowRoot via attachShadow(). */
export function canAttachShadow(tagName: string): boolean {
	const lower = tagName.toLowerCase();
	if (SHADOW_HOST_TAGS.has(lower)) return true;
	return lower.includes('-');
}

/**
 * Attach a closed ShadowRoot once and cache it per element in a WeakMap.
 * Returns null if attachShadow() throws (for example on a non-shadowable tag
 * or an element that already has an uncached shadow root).
 */
export function getOrCreateClosedShadow(host: HTMLElement): ShadowRoot | null {
	const cached = closedRoots.get(host);
	if (cached) return cached;
	if (typeof host.attachShadow !== 'function') return null;
	try {
		const root = host.attachShadow({ mode: 'closed' });
		closedRoots.set(host, root);
		return root;
	} catch {
		return null;
	}
}

export interface ShadowCloakOptions {
	/** Root node to scan and observe. Defaults to document.body. */
	root?: ParentNode;
	/**
	 * Optional list of string (case-insensitive substring) or RegExp patterns.
	 * When non-empty, only matching text nodes are cloaked; when omitted or
	 * empty, every non-whitespace visible text node is cloaked.
	 */
	patterns?: ReadonlyArray<string | RegExp>;
	/**
	 * Replacement written into the light DOM after moving text into a closed
	 * shadow root. Defaults to 'empty' so document.body.textContent stays clean.
	 */
	placeholder?: 'empty' | 'dash';
	/**
	 * Wrap matching text nodes inside non-shadowable or mixed-child elements in
	 * a <span data-estrogen-cloaked> host. Default true.
	 */
	wrapNonShadowHosts?: boolean;
	/** Optional CSS selector for subtrees that should be left untouched. */
	excludeSelector?: string;
}

export interface ShadowCloakHandle {
	/** Run a synchronous cloaking pass over the root and return the node count. */
	cloakNow(): number;
	/** Stop observing future DOM mutations. */
	disconnect(): void;
}

export interface LightDomLeak {
	kind: 'text' | 'script' | 'style';
	tagName: string;
	snippet: string;
	match: string;
}

function findPatternMatch(
	text: string,
	patterns?: ReadonlyArray<string | RegExp>,
): string | null {
	if (!text || !text.trim()) return null;
	if (!patterns || patterns.length === 0) return text.trim();
	const lower = text.toLowerCase();
	for (const pattern of patterns) {
		if (typeof pattern === 'string') {
			if (!pattern) continue;
			if (lower.includes(pattern.toLowerCase())) return pattern;
		} else {
			const flags = pattern.flags.replace('g', '');
			const re =
				flags === pattern.flags ? pattern : new RegExp(pattern.source, flags);
			const hit = re.exec(text);
			if (hit) return hit[0];
		}
	}
	return null;
}

function isElementNode(node: Node | null): node is HTMLElement {
	return node !== null && node.nodeType === ELEMENT_NODE;
}

function getParentElement(node: Node): HTMLElement | null {
	if ('parentElement' in node && node.parentElement) {
		return node.parentElement;
	}
	return isElementNode(node.parentNode) ? node.parentNode : null;
}

function shouldSkipSubtree(el: HTMLElement, excludeSelector?: string): boolean {
	const tag = el.tagName ? el.tagName.toLowerCase() : '';
	if (SKIP_TAGS.has(tag)) return true;
	if (el.hasAttribute?.(NO_CLOAK_ATTR) || el.hasAttribute?.(CLOAKED_ATTR)) {
		return true;
	}
	if (el.contentEditable === 'true' || el.hasAttribute?.('contenteditable')) {
		return true;
	}
	if (excludeSelector && typeof el.matches === 'function') {
		try {
			if (el.matches(excludeSelector)) return true;
		} catch {
			// Invalid selector should not crash cloaking.
		}
	}
	return false;
}

function maskText(raw: string, mode: 'empty' | 'dash'): string {
	return mode === 'dash' ? makeDashPlaceholder(raw) : '';
}

function collectTextNodes(
	root: ParentNode,
	excludeSelector: string | undefined,
	skipAllTags: boolean,
): Text[] {
	const out: Text[] = [];
	const visit = (node: Node): void => {
		if (node.nodeType === TEXT_NODE) {
			out.push(node as Text);
			return;
		}
		if (node.nodeType === ELEMENT_NODE && !skipAllTags) {
			if (shouldSkipSubtree(node as HTMLElement, excludeSelector)) return;
		}
		const children = node.childNodes;
		if (!children) return;
		for (let i = 0; i < children.length; i++) {
			visit(children[i]);
		}
	};
	visit(root);
	return out;
}

function isSoleChild(node: Text, parent: HTMLElement): boolean {
	return parent.childNodes.length === 1 && parent.childNodes[0] === node;
}

function cloakTextNode(
	textNode: Text,
	patterns: ReadonlyArray<string | RegExp> | undefined,
	placeholderMode: 'empty' | 'dash',
	wrapNonShadowHosts: boolean,
): boolean {
	const raw = textNode.data;
	const existing = inPlaceStates.get(textNode);
	if (existing) {
		if (raw === existing.lastScrubbed) return false;
		if (!raw || !raw.trim()) {
			existing.shadowText.data = '';
			existing.lastScrubbed = raw;
			return false;
		}
		existing.shadowText.data = raw;
		const masked = maskText(raw, placeholderMode);
		existing.lastScrubbed = masked;
		textNode.data = masked;
		return true;
	}

	if (!findPatternMatch(raw, patterns)) return false;
	const parent = getParentElement(textNode);
	if (!parent) return false;

	const masked = maskText(raw, placeholderMode);

	// Fast path: keep the exact Text node in place so React/Preact/Vue/Solid
	// reconciliation never loses its child reference.
	if (canAttachShadow(parent.tagName) && isSoleChild(textNode, parent)) {
		const shadow = getOrCreateClosedShadow(parent);
		if (shadow) {
			const shadowText = document.createTextNode(raw);
			shadow.replaceChildren(shadowText);
			inPlaceStates.set(textNode, { shadow, shadowText, lastScrubbed: masked });
			textNode.data = masked;
			return true;
		}
	}

	if (!wrapNonShadowHosts) return false;
	if (typeof document === 'undefined' || !textNode.parentNode) return false;

	const wrapper = document.createElement('span');
	wrapper.setAttribute(CLOAKED_ATTR, '');
	const shadow = getOrCreateClosedShadow(wrapper);
	if (!shadow) return false;
	const shadowText = document.createTextNode(raw);
	shadow.replaceChildren(shadowText);
	if (masked) wrapper.textContent = masked;
	textNode.parentNode.replaceChild(wrapper, textNode);
	return true;
}

/**
 * Move matching light-DOM text nodes under `root` into closed shadow roots.
 * Returns the number of text nodes cloaked or updated.
 */
export function cloakSubtree(
	root?: ParentNode,
	options?: ShadowCloakOptions,
): number {
	if (typeof document === 'undefined') return 0;
	const target = root ?? document.body;
	if (!target) return 0;
	const patterns = options?.patterns;
	const placeholderMode = options?.placeholder ?? 'empty';
	const wrapNonShadowHosts = options?.wrapNonShadowHosts ?? true;
	const excludeSelector = options?.excludeSelector;
	const nodes = collectTextNodes(target, excludeSelector, false);
	let count = 0;
	for (const textNode of nodes) {
		if (
			cloakTextNode(textNode, patterns, placeholderMode, wrapNonShadowHosts)
		) {
			count++;
		}
	}
	return count;
}

/**
 * Run an initial cloak pass over `root` (default document.body) and keep
 * cloaking added nodes and characterData updates via MutationObserver.
 */
export function installShadowCloak(
	options?: ShadowCloakOptions,
): ShadowCloakHandle {
	const root =
		options?.root ??
		(typeof document !== 'undefined' ? document.body : undefined);
	const patterns = options?.patterns;
	const placeholderMode = options?.placeholder ?? 'empty';
	const wrapNonShadowHosts = options?.wrapNonShadowHosts ?? true;
	const excludeSelector = options?.excludeSelector;

	let observer: MutationObserver | undefined;
	let running = false;

	const cloakNow = (): number => {
		if (!root || running) return 0;
		running = true;
		try {
			const count = cloakSubtree(root, options);
			observer?.takeRecords();
			return count;
		} finally {
			running = false;
		}
	};

	cloakNow();

	if (root && typeof MutationObserver !== 'undefined') {
		observer = new MutationObserver((records) => {
			if (running) return;
			running = true;
			try {
				for (const record of records) {
					if (record.type === 'characterData') {
						if (record.target.nodeType === TEXT_NODE) {
							const textNode = record.target as Text;
							const parent = getParentElement(textNode);
							if (parent && !shouldSkipSubtree(parent, excludeSelector)) {
								cloakTextNode(
									textNode,
									patterns,
									placeholderMode,
									wrapNonShadowHosts,
								);
							}
						}
					} else if (record.type === 'childList') {
						for (let i = 0; i < record.addedNodes.length; i++) {
							const added = record.addedNodes[i];
							if (added.nodeType === TEXT_NODE) {
								const textNode = added as Text;
								const parent = getParentElement(textNode);
								if (parent && !shouldSkipSubtree(parent, excludeSelector)) {
									cloakTextNode(
										textNode,
										patterns,
										placeholderMode,
										wrapNonShadowHosts,
									);
								}
							} else if (added.nodeType === ELEMENT_NODE) {
								cloakSubtree(added as HTMLElement, options);
							}
						}
					}
				}
				observer?.takeRecords();
			} finally {
				running = false;
			}
		});
		observer.observe(root as Node, {
			childList: true,
			characterData: true,
			subtree: true,
		});
	}

	return {
		cloakNow,
		disconnect(): void {
			observer?.disconnect();
			observer = undefined;
		},
	};
}

/**
 * Inspect light-DOM text nodes (including inline <script> and <style> bodies)
 * under `root` and report any text matching `patterns` (or any non-whitespace
 * text when `patterns` is omitted).
 */
export function auditLightDomLeaks(
	root?: ParentNode,
	patterns?: ReadonlyArray<string | RegExp>,
): LightDomLeak[] {
	if (typeof document === 'undefined') return [];
	const target = root ?? document.body;
	if (!target) return [];
	const leaks: LightDomLeak[] = [];
	const nodes = collectTextNodes(target, undefined, true);
	for (const textNode of nodes) {
		const raw = textNode.data;
		const match = findPatternMatch(raw, patterns);
		if (!match) continue;
		const parent = getParentElement(textNode);
		const tagName = parent?.tagName ? parent.tagName.toLowerCase() : '';
		const kind: LightDomLeak['kind'] =
			tagName === 'script' ? 'script' : tagName === 'style' ? 'style' : 'text';
		const snippet = raw.trim().slice(0, 120);
		leaks.push({ kind, tagName, snippet, match });
	}
	return leaks;
}
