// Copied into the output only when [injector].enabled is true. The settings
// sentinel is replaced with JSON by the Rust injector, before this file ships.
// Every comment line is dropped then, and nothing in the shipped
// file may name estrogen: the page it lands on must not say what built it.
(() => {
	'use strict';
	const script = document.currentScript;
	const settings = __INJECTOR_CONFIG__;
	const guard = Symbol.for(settings.key);
	if (!script || !script.src || window[guard]) return;
	Object.defineProperty(window, guard, { value: true });
	const base = new URL('.', script.src);
	const pages = settings.pages.map((path) => new URL(path, base).href);
	if (!pages.length) return;
	const mountSelector =
		typeof settings.mount === 'string' && settings.mount.trim()
			? settings.mount
			: null;
	const parts = settings.shortcut
		.toLowerCase()
		.split('+')
		.map((part) => part.trim());
	const key = parts.pop();
	const modifiers = new Set(parts);
	let visible = false;
	let selected = 0;
	let loaded = false;

	const host = document.createElement('div');
	host.style.setProperty(
		'position',
		mountSelector ? 'absolute' : 'fixed',
		'important',
	);
	host.style.setProperty('inset', '0', 'important');
	host.style.setProperty('z-index', '2147483647', 'important');
	host.style.setProperty('display', 'none', 'important');
	const root = host.attachShadow({ mode: 'closed' });
	const style = document.createElement('style');
	style.textContent =
		':host{all:initial;contain:layout style;display:block}iframe{display:block;border:0;width:100%;height:100%;background:#fff}';
	const frame = document.createElement('iframe');
	frame.title = document.title;
	frame.setAttribute('frameborder', '0');
	root.append(style, frame);

	const show = (index = selected) => {
		if (!Number.isInteger(index) || index < 0 || index >= pages.length) {
			throw new RangeError('page index out of range');
		}
		if (!host.isConnected) {
			const parent = mountSelector
				? document.querySelector(mountSelector)
				: document.documentElement;
			if (!parent) throw new Error(`mount not found: ${mountSelector}`);
			if (mountSelector && getComputedStyle(parent).position === 'static') {
				parent.style.setProperty('position', 'relative');
			}
			parent.append(host);
		}
		if (!loaded || index !== selected) {
			frame.src = pages[index];
			loaded = true;
		}
		selected = index;
		visible = true;
		host.style.setProperty('display', 'block', 'important');
	};
	const hide = () => {
		visible = false;
		host.style.setProperty('display', 'none', 'important');
	};
	const toggle = () => (visible ? hide() : show());
	const select = (index) => show(index);
	const handleKey = (event) => {
		if (event.repeat || event.key.toLowerCase() !== key) return;
		if (Boolean(event.ctrlKey) !== modifiers.has('ctrl')) return;
		if (Boolean(event.shiftKey) !== modifiers.has('shift')) return;
		if (Boolean(event.altKey) !== modifiers.has('alt')) return;
		if (Boolean(event.metaKey) !== modifiers.has('meta')) return;
		event.preventDefault();
		event.stopPropagation();
		toggle();
	};
	// A keydown in an iframe does not bubble to its parent. Frontends are copied
	// under the same origin, so attach the same handler after every navigation.
	frame.addEventListener('load', () => {
		try {
			frame.contentWindow?.addEventListener('keydown', handleKey, true);
		} catch {
			// A frontend that navigates away from the origin cannot forward keys.
		}
	});
	window.addEventListener('keydown', handleKey, true);
	if (settings.api) {
		Object.defineProperty(window, settings.api, {
			configurable: true,
			value: Object.freeze({
				show,
				hide,
				toggle,
				select,
				pages: Object.freeze(pages.slice()),
			}),
		});
	}
})();
