// Non-blocking decoy cloak flash controller for @sysce/estrogen/cloak.
// Keeps the decoy cloak visible while the real page loads underneath (including
// on Ctrl+E and page reloads), then dismisses it ~1 second after the page is
// ready.

export interface CloakFlashHotkey {
	key: string;
	ctrlKey?: boolean;
	metaKey?: boolean;
	shiftKey?: boolean;
	altKey?: boolean;
}

export interface CloakFlashOptions {
	/** Optional cloak overlay element to show/hide automatically. */
	element?: HTMLElement | null;
	/** Called when the cloak overlay should become visible. */
	onShow?: () => void;
	/** Called when the cloak overlay should be hidden after page ready + delay. */
	onHide?: () => void;
	/**
	 * Milliseconds to keep the cloak visible after the page reaches ready state
	 * (`document.readyState === 'complete'` / `window.load`). Default 1000.
	 */
	dismissDelayMs?: number;
	/** Optional async readiness hook (e.g. hydration complete). */
	whenReady?: () => Promise<void>;
	/**
	 * Show the cloak flash on every load/reload while the page loads underneath.
	 * Default true.
	 */
	flashOnLoad?: boolean;
	/**
	 * Hotkey that triggers the cloak flash (and persists across reloads).
	 * Set to `false` to disable. Default `{ key: 'e', ctrlKey: true }` (Ctrl+E).
	 */
	hotkey?: false | CloakFlashHotkey;
	/** Reload the page when the hotkey is pressed. Default false. */
	reloadOnHotkey?: boolean;
	/** sessionStorage key used to remember a hotkey-triggered reload flash. */
	storageKey?: string;
}

export interface CloakFlashHandle {
	show(): void;
	hide(): void;
	isVisible(): boolean;
	destroy(): void;
}

const DEFAULT_STORAGE_KEY = '__estrogen_cloak_flash__';

function matchesHotkey(event: KeyboardEvent, spec: CloakFlashHotkey): boolean {
	if (event.key.toLowerCase() !== spec.key.toLowerCase()) return false;
	if (Boolean(spec.ctrlKey) !== Boolean(event.ctrlKey)) return false;
	if (Boolean(spec.metaKey) !== Boolean(event.metaKey)) return false;
	if (Boolean(spec.shiftKey) !== Boolean(event.shiftKey)) return false;
	if (Boolean(spec.altKey) !== Boolean(event.altKey)) return false;
	return true;
}

/**
 * Attach a non-blocking cloak flash lifecycle to the current page:
 * - The site loads in parallel underneath the cloak.
 * - On load/reload (and when pressing Ctrl+E), the cloak flashes immediately.
 * - Once the page is ready (`load` + optional `whenReady`), the cloak hides
 *   after `dismissDelayMs` (default 1000ms).
 */
export function setupCloakFlash(
	opts: CloakFlashOptions = {},
): CloakFlashHandle {
	const dismissDelayMs = opts.dismissDelayMs ?? 1000;
	const flashOnLoad = opts.flashOnLoad ?? true;
	const hotkey =
		opts.hotkey === false ? null : (opts.hotkey ?? { key: 'e', ctrlKey: true });
	const storageKey = opts.storageKey ?? DEFAULT_STORAGE_KEY;

	let visible = false;
	let destroyed = false;
	let pageReady =
		typeof document === 'undefined' || document.readyState === 'complete';
	let customReady = !opts.whenReady;
	let hideTimer: ReturnType<typeof setTimeout> | undefined;

	const clearHideTimer = (): void => {
		if (hideTimer !== undefined) {
			clearTimeout(hideTimer);
			hideTimer = undefined;
		}
	};

	const setStorageFlag = (): void => {
		try {
			globalThis.sessionStorage?.setItem(storageKey, '1');
		} catch {
			// Ignore storage errors in sandboxed/private contexts.
		}
	};

	const consumeStorageFlag = (): boolean => {
		try {
			const val = globalThis.sessionStorage?.getItem(storageKey);
			if (val === '1') {
				globalThis.sessionStorage?.removeItem(storageKey);
				return true;
			}
		} catch {
			// Ignore storage errors.
		}
		return false;
	};

	const hide = (): void => {
		clearHideTimer();
		if (!visible) return;
		visible = false;
		if (opts.element) {
			opts.element.hidden = true;
			if (opts.element.style) opts.element.style.display = 'none';
		}
		opts.onHide?.();
	};

	const scheduleHide = (): void => {
		if (destroyed || !visible || !pageReady || !customReady) return;
		clearHideTimer();
		hideTimer = setTimeout(() => {
			if (!destroyed) hide();
		}, dismissDelayMs);
	};

	const show = (): void => {
		if (destroyed) return;
		clearHideTimer();
		if (!visible) {
			visible = true;
			if (opts.element) {
				opts.element.hidden = false;
				if (opts.element.style) opts.element.style.display = '';
			}
			opts.onShow?.();
		}
		scheduleHide();
	};

	const onLoad = (): void => {
		pageReady = true;
		scheduleHide();
	};

	const onKeyDown = (event: KeyboardEvent): void => {
		if (!hotkey || !matchesHotkey(event, hotkey)) return;
		event.preventDefault();
		setStorageFlag();
		show();
		if (opts.reloadOnHotkey && typeof location !== 'undefined') {
			location.reload();
		}
	};

	if (
		typeof window !== 'undefined' &&
		typeof window.addEventListener === 'function'
	) {
		if (!pageReady) {
			window.addEventListener('load', onLoad, { once: true });
		}
		if (hotkey) {
			window.addEventListener('keydown', onKeyDown);
		}
	}

	if (opts.whenReady) {
		void opts.whenReady().then(
			() => {
				customReady = true;
				scheduleHide();
			},
			() => {
				customReady = true;
				scheduleHide();
			},
		);
	}

	const hadFlag = consumeStorageFlag();
	if (flashOnLoad || hadFlag) {
		show();
	}

	return {
		show,
		hide,
		isVisible: () => visible,
		destroy(): void {
			destroyed = true;
			clearHideTimer();
			if (
				typeof window !== 'undefined' &&
				typeof window.removeEventListener === 'function'
			) {
				window.removeEventListener('load', onLoad);
				if (hotkey) {
					window.removeEventListener('keydown', onKeyDown);
				}
			}
		},
	};
}
