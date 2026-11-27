// VM runtime execution core (maintainable source).
//
// This is the stack-bytecode interpreter estrogen's VM pass compiles to. It is a
// trimmed, dependency-free port of abulxt's shield runtime-template.js: the
// handler-table dispatch, the slot-based scope model, the closure model, and the
// opcode handler bodies are copied byte-for-byte for the opcodes estrogen's
// compiler emits, so a program this file runs has the exact bytecode and
// constant-pool shape the shield runtime executes. It runs the compiler's
// subset: expressions, let/const declarations, functions (declarations,
// expressions, arrows), closures with lexical capture, and control flow
// (if/while/do/for/switch with break/continue).
//
// This file is the maintainable source. The VM pass mangles every binding in it
// and prints it minified (OXC mangler plus oxc_codegen) before it ships inside a
// chunk, so the shipped runtime is one compact line of short names with no
// opcode names and nothing that spells the runtime's purpose. See vm/mod.rs.
//
// Dispatch is numeric. The program carries only the hashed layout seed; the
// runtime rebuilds the per-build byte to stable-index assignment from it, then
// looks the handler up in HANDLERS by that stable index (an opcode's position in
// opcodes.rs OP_NAMES), so no opcode name appears here as a string or an
// identifier. The handler
// table below is written in OP_NAMES order through a running counter, so a
// handler lands at the index the compiler assigned the same opcode. See
// docs/SHIELD-VM.md.
//
// It raises the cost of reading a build. It is not secrecy: the pool key ships
// in the output next to the decoder, so anyone can run it back.

(function () {
	// An injected page can replace Reflect.apply after the VM starts. Its
	// wrapper may call back into the same VM, so use the original intrinsic.
	const nativeReflectApply = Reflect.apply;
	const nativeReflectOwnKeys = Reflect.ownKeys;
	// ToPropertyKey must happen once, before SetFunctionName and object
	// insertion. The computed literal syntax invokes the engine's native
	// ToPropertyKey, including @@toPrimitive returning a Symbol rather than a
	// string. A direct String(key) would lose that distinction.
	function computedPropertyKey(key) {
		return nativeReflectOwnKeys({ [key]: 0 })[0];
	}
	// A computed method or named-evaluation position gives the new function
	// its property key as an own, non-writable, non-enumerable `name`. Symbol
	// keys use the bracketed description form required by SetFunctionName, and
	// a Symbol with no description (`Symbol()`) names the function ''.
	// Function source text. A VM closure is a native function whose own text is
	// the interpreter call wrapper, so the runtime answers
	// Function.prototype.toString for its closures with the text a built-in
	// gives: `function name() { [native code] }`, from the closure's name when
	// it is made (an engine also prints the initial name, not a later one).
	// Each runtime copy on a page wraps the toString it finds, so several VM
	// chunks chain, and a function none of them made falls through to the
	// engine. The hook is a method, so it has no `prototype`, and it reports
	// itself as native too.
	//
	// Every same-origin realm the page can reach gets the hook before page code
	// can read it: frames at insertion (every DOM insertion and markup sink
	// sweeps the frame tree, a MutationObserver catches parser-inserted frames,
	// a capture `load` listener catches navigations), popups when `open`
	// returns, and any window a getter hands out. One table serves every realm:
	// a runtime copy that finds a realm already hooked joins that hook's table
	// through a probe argument, so a page with many VM chunks and frames keeps
	// one hook per realm, and a function from another table is answered by its
	// own realm's toString. Each replaced native reads as built-in: its name,
	// length, prototype, realm and source text match, and an error it throws
	// carries no frame of the hook.
	const getPrototypeOf = Object.getPrototypeOf;
	const OBJECT_PROTO = Object.prototype;
	const setPrototypeOf = Object.setPrototypeOf;
	const getOwnDescriptor = Object.getOwnPropertyDescriptor;
	const defineProperty = Object.defineProperty;
	const weakMapGet = WeakMap.prototype.get;
	const weakMapSet = WeakMap.prototype.set;
	const weakSetHas = WeakSet.prototype.has;
	const weakSetAdd = WeakSet.prototype.add;
	const weakMapHas = WeakMap.prototype.has;
	const promiseThen = Promise.prototype.then;
	const captureStackTrace = Error.captureStackTrace;
	const OwnTypeError = TypeError;
	const REALM_PROBE = 'q7Xv0k2Lm9';
	const nativeSources = new WeakMap();
	// The table's entry point, handed to a later copy that probes: text
	// registers a function, a window alone asks this copy to hook it.
	// Bound once, so a later change to WeakMap.prototype.set cannot reach it
	// and a registration allocates no argument array.
	const setNativeText = nativeReflectApply(
		Function.prototype.bind,
		weakMapSet,
		[nativeSources],
	);
	let register = (target, text) => {
		if (text === undefined) sweepFrom(target);
		else setNativeText(target, text);
	};
	function setNativeSource(fn) {
		const name = fn.name;
		register(
			fn,
			`function ${typeof name === 'string' ? name : ''}() { [native code] }`,
		);
		return fn;
	}
	// A built-in's frame has no source location, so a TypeError the hooks raise
	// for a bad receiver drops the hook's own location from its stack.
	function hideHookFrame(error) {
		if (typeof error.stack === 'string')
			error.stack = error.stack.replace(
				/^( {4}at [^\n]*?) \([^\n]*\)$/m,
				'$1 (<anonymous>)',
			);
		return error;
	}
	// A DOM native leaves no frame in a stack. When the call a wrapper makes
	// throws, cut the wrapper's two frames (it and callNative), which sit right
	// above the wrapper's caller: on top when a DOM native threw, below the
	// thrower's own frames when the wrapped function is a page's or a proxy's
	// script. The frames below the cut are the caller's, matched against a
	// stack captured here, so the cut never lands on page frames, and the stack
	// keeps as many frames as the engine's limit gives the native.
	function dropFrames(error, wrapper) {
		try {
			const here = {};
			captureStackTrace(here, wrapper);
			// Regular expressions, not strings, hold the newlines: the shipped
			// runtime is one line, and a string with a newline would print as a
			// template literal that spans two.
			const below = here.stack.replace(/^[^\n]+/, '');
			const stack = error.stack;
			const at = stack.search(/\n {4}at /);
			if (at < 0) return error;
			let above = '';
			let rest = stack.slice(at);
			for (;;) {
				const ours = rest.match(/^\n[^\n]+\n[^\n]+/);
				if (!ours) break;
				const tail = rest.slice(ours[0].length);
				// Only the wrapper's frames on top: the native threw, and its stack
				// is the caller's, which V8 may not have reached under the limit.
				if (tail === '' && above === '') {
					error.stack = stack.slice(0, at) + below;
					break;
				}
				// The reference stack is captured under this realm's limit and the
				// error under its own, so either may be the longer.
				if (tail !== '' && (below.startsWith(tail) || tail.startsWith(below))) {
					const more = below.slice(tail.length).match(/^(?:\n[^\n]+){0,2}/);
					error.stack = stack.slice(0, at) + above + tail + more[0];
					break;
				}
				const first = rest.match(/^\n[^\n]+/)[0];
				above += first;
				rest = rest.slice(first.length);
			}
		} catch (e) {}
		return error;
	}
	function callNative(original, self, args, wrapper) {
		try {
			return nativeReflectApply(original, self, args);
		} catch (e) {
			throw dropFrames(e, wrapper);
		}
	}
	// A realm's Function.prototype, read from what its page cannot replace: the
	// unforgeable `top` getter of a window, or this runtime's own functions for
	// its own global. A page can replace `window.Function`; UV does in each
	// proxied frame.
	function functionProtoOf(win) {
		if (win === globalThis) return getPrototypeOf(functionProtoOf);
		const top = getOwnDescriptor(win, 'top');
		if (top && typeof top.get === 'function') return getPrototypeOf(top.get);
	}
	// The table of the copy that hooked a realm, if one did.
	function probe(win) {
		try {
			const toString = functionProtoOf(win).toString;
			const owner = nativeReflectApply(toString, toString, [REALM_PROBE]);
			if (typeof owner === 'function') return owner;
		} catch (e) {}
	}
	// A function from another realm: that realm's own toString, if it is not
	// this one, read as data so no page getter runs.
	function foreignToString(fn, functionProto) {
		let last;
		for (let proto = getPrototypeOf(fn); typeof proto === 'function';)
			proto = getPrototypeOf((last = proto));
		if (last === undefined || last === functionProto) return;
		const descriptor = getOwnDescriptor(last, 'toString');
		if (descriptor && typeof descriptor.value === 'function')
			return descriptor.value;
	}
	let delegating = false;
	// Each hooked realm's natives for watching its document, or 0 when
	// another copy hooked it.
	const realms = new WeakMap();
	// A realm keeps its global when an initial about:blank is replaced by a
	// same-origin page, but gets a new document, so each document is watched
	// on its own: a MutationObserver for frames the parser inserts, and a
	// capture `load` listener for frames that navigate. A load event stops at
	// the document, so the listener is on the document, and `document.open`
	// drops it, so a write or open adds it again.
	const watched = new WeakSet();
	function listen(doc, realm) {
		nativeReflectApply(realm.add, doc, ['load', realm.onChange, true]);
	}
	function watch(win, realm) {
		const doc = win.document;
		if (!doc || nativeReflectApply(weakSetHas, watched, [doc])) return;
		nativeReflectApply(weakSetAdd, watched, [doc]);
		try {
			new realm.Observer(realm.onChange).observe(doc, {
				childList: true,
				subtree: true,
			});
		} catch (e) {}
		listen(doc, realm);
	}
	const roots = [];
	// Hook a window and every frame below it, same-origin or not, since a
	// cross-origin frame can hold a same-origin one.
	function sweepFrom(win) {
		if (!win) return;
		try {
			hookRealm(win);
		} catch (e) {}
		let count = 0;
		try {
			count = win.length;
		} catch (e) {}
		for (let i = 0; i < count; i++) {
			let child;
			try {
				child = win[i];
			} catch (e) {}
			if (child && child !== win) sweepFrom(child);
		}
	}
	function sweep(win) {
		try {
			sweepFrom(win.top);
		} catch (e) {}
		for (let i = 0; i < roots.length; i++)
			try {
				if (!roots[i].closed) sweepFrom(roots[i]);
			} catch (e) {}
	}
	const SWEEP = 0;
	const WINDOW = 1;
	const DOCUMENT = 2;
	const PROMISE = 3;
	// Members that can connect a frame, and members that hand out a window or
	// a frame's document. `null` is the window itself.
	const MEMBERS = [
		['Node', SWEEP, ['appendChild', 'insertBefore', 'replaceChild']],
		[
			'Element',
			SWEEP,
			[
				'append',
				'prepend',
				'before',
				'after',
				'replaceWith',
				'replaceChildren',
				'insertAdjacentElement',
				'insertAdjacentHTML',
				'innerHTML',
				'outerHTML',
				'setHTMLUnsafe',
				'setHTML',
			],
		],
		['CharacterData', SWEEP, ['before', 'after', 'replaceWith']],
		['DocumentType', SWEEP, ['before', 'after', 'replaceWith']],
		['DocumentFragment', SWEEP, ['append', 'prepend', 'replaceChildren']],
		['ShadowRoot', SWEEP, ['innerHTML', 'setHTMLUnsafe', 'setHTML']],
		[
			'Document',
			SWEEP,
			[
				'append',
				'prepend',
				'replaceChildren',
				'write',
				'writeln',
				'open',
				'execCommand',
				'body',
			],
		],
		['Range', SWEEP, ['insertNode', 'surroundContents']],
		['HTMLIFrameElement', WINDOW, ['contentWindow']],
		['HTMLIFrameElement', DOCUMENT, ['contentDocument', 'getSVGDocument']],
		['HTMLFrameElement', WINDOW, ['contentWindow']],
		['HTMLFrameElement', DOCUMENT, ['contentDocument']],
		['HTMLObjectElement', WINDOW, ['contentWindow']],
		['HTMLObjectElement', DOCUMENT, ['contentDocument', 'getSVGDocument']],
		['HTMLEmbedElement', DOCUMENT, ['getSVGDocument']],
		['Document', WINDOW, ['defaultView']],
		['MessageEvent', WINDOW, ['source']],
		['UIEvent', WINDOW, ['view']],
		['DocumentPictureInPicture', WINDOW, ['window']],
		['DocumentPictureInPicture', PROMISE, ['requestWindow']],
		[null, WINDOW, ['parent', 'opener', 'open']],
	];
	// Replace one member with a wrapper that looks like the native: a method
	// keeps its key as name, its length, and has no prototype; an accessor is
	// `get key` or `set key`. The wrapper belongs to the member's realm.
	function wrapMember(functionProto, owner, key, kind, after) {
		const descriptor = getOwnDescriptor(owner, key);
		if (!descriptor) return;
		const slot =
			typeof descriptor.value === 'function' ? 'value' : kind ? 'get' : 'set';
		const original = descriptor[slot];
		if (typeof original !== 'function') return;
		let wrapper;
		if (slot === 'get')
			wrapper = getOwnDescriptor(
				{
					get [key]() {
						return after(callNative(original, this, [], wrapper));
					},
				},
				key,
			).get;
		else if (slot === 'set')
			wrapper = getOwnDescriptor(
				{
					set [key](value) {
						callNative(original, this, [value], wrapper);
						after();
					},
				},
				key,
			).set;
		else
			wrapper = {
				[key](...args) {
					return after(callNative(original, this, args, wrapper));
				},
			}[key];
		// The wrapper takes the original's length, name and text, so a member a
		// page script replaced before this realm was hooked still reads as that
		// script's function.
		if (wrapper.length !== original.length)
			defineProperty(wrapper, 'length', { value: original.length });
		if (wrapper.name !== original.name)
			defineProperty(wrapper, 'name', { value: original.name });
		setPrototypeOf(wrapper, functionProto);
		let text;
		try {
			text = nativeReflectApply(functionProto.toString, original, []);
		} catch (e) {}
		if (typeof text === 'string') register(wrapper, text);
		else setNativeSource(wrapper);
		descriptor[slot] = wrapper;
		try {
			defineProperty(owner, key, descriptor);
		} catch (e) {}
	}
	// Hook one realm. A realm is keyed by its Function.prototype, since a
	// navigated frame keeps its WindowProxy but can get a new realm. A
	// cross-origin window has a null prototype here and is left alone.
	function hookRealm(win) {
		if (win === null || typeof win !== 'object' || getPrototypeOf(win) === null)
			return;
		const functionProto = functionProtoOf(win);
		if (typeof functionProto !== 'function') return;
		if (nativeReflectApply(weakMapHas, realms, [functionProto])) {
			const realm = nativeReflectApply(weakMapGet, realms, [functionProto]);
			if (realm) watch(win, realm);
			return;
		}
		nativeReflectApply(weakMapSet, realms, [functionProto, 0]);
		// Read now: a realm is hooked as its frame connects, before its page
		// runs, and its own TypeError keeps `e instanceof TypeError` there.
		const RealmTypeError = win === globalThis ? OwnTypeError : win.TypeError;
		const previousToString = functionProto.toString;
		// Another copy hooked this realm first; its table answers here.
		if (probe(win)) return;
		const toString = {
			toString() {
				if (arguments.length && arguments[0] === REALM_PROBE) return register;
				if (typeof this !== 'function')
					throw hideHookFrame(
						new RealmTypeError(
							"Function.prototype.toString requires that 'this' be a Function",
						),
					);
				// A function from another realm reads as that realm reads it: a
				// proxy there may answer for its own wrappers (UV renames them),
				// and the chain there ends in this table's hook for that realm.
				const foreign = delegating
					? undefined
					: foreignToString(this, functionProto);
				if (foreign !== undefined) {
					delegating = true;
					try {
						return nativeReflectApply(foreign, this, []);
					} catch (e) {
					} finally {
						delegating = false;
					}
				}
				const fake = nativeReflectApply(weakMapGet, nativeSources, [this]);
				if (fake !== undefined) return fake;
				return nativeReflectApply(previousToString, this, []);
			},
		}.toString;
		setPrototypeOf(toString, functionProto);
		setNativeSource(toString);
		try {
			functionProto.toString = toString;
		} catch (e) {}
		const document = win.document;
		if (!document) return;
		const realm = {
			add: win.EventTarget.prototype.addEventListener,
			Observer: win.MutationObserver,
			onChange: () => sweep(win),
		};
		const defaultView = getOwnDescriptor(
			win.Document.prototype,
			'defaultView',
		).get;
		const afters = [
			(result) => {
				try {
					listen(win.document, realm);
				} catch (e) {}
				sweep(win);
				return result;
			},
			(value) => {
				sweepFrom(value);
				return value;
			},
			(doc) => {
				if (doc) sweepFrom(nativeReflectApply(defaultView, doc, []));
				return doc;
			},
			(promise) => {
				nativeReflectApply(promiseThen, promise, [sweepFrom, () => {}]);
				return promise;
			},
		];
		for (let i = 0; i < MEMBERS.length; i++) {
			const name = MEMBERS[i][0];
			const kind = MEMBERS[i][1];
			const keys = MEMBERS[i][2];
			const owner = name ? win[name] && win[name].prototype : win;
			if (owner)
				for (let k = 0; k < keys.length; k++) {
					const key = keys[k];
					wrapMember(
						functionProto,
						owner,
						key,
						kind,
						name === null && key === 'open'
							? (popup) => {
									if (popup) roots[roots.length] = popup;
									return afters[WINDOW](popup);
								}
							: afters[kind],
					);
				}
		}
		nativeReflectApply(weakMapSet, realms, [functionProto, realm]);
		watch(win, realm);
	}
	// Join the table of a copy that hooked this realm or a frame above it, and
	// have that copy hook this realm; otherwise own the table and hook every
	// realm in the tab.
	let owner = probe(globalThis);
	for (let up = globalThis; !owner;) {
		let next;
		try {
			next = up.parent;
		} catch (e) {}
		if (!next || next === up) break;
		owner = probe((up = next));
	}
	if (owner) {
		register = owner;
		try {
			owner(globalThis);
		} catch (e) {}
	} else {
		try {
			hookRealm(globalThis);
			const opener = globalThis.opener;
			if (opener) roots[0] = opener.top;
		} catch (e) {}
		try {
			sweep(globalThis);
		} catch (e) {}
	}
	// Pruned with SET_FUNCTION_NAME BUILD_CLASS BUILD_CLASS_DYN
	function setComputedFunctionName(fn, key, kind) {
		let keyName = key;
		if (typeof key === 'symbol') {
			const description = key.description;
			keyName = description === undefined ? '' : `[${description}]`;
		}
		const prefix = kind === 1 ? 'get ' : kind === 2 ? 'set ' : '';
		// Non-writable even over a class's static `name` method, as
		// SetFunctionName defines it.
		Object.defineProperty(fn, 'name', {
			value: prefix + keyName,
			writable: false,
			configurable: true,
		});
		setNativeSource(fn);
	}
	// A frame signal is { type, value }. The type is numeric so no readable
	// opcode-like word ships: a return leaves the frame with the returned value,
	// a halt returns the main completion value, and an await suspends the frame
	// so the async driver can resume it when the awaited value settles.
	const SIG_RETURN = 0;
	const SIG_HALT = 1;
	const SIG_AWAIT = 2;
	const SIG_YIELD = 3;
	const SIG_YIELD_STAR = 4;

	// A handler on frame.handlers is a catch or a finally. A finally runs on
	// every way its try completes; the pending completion rides frame.completions
	// as a numeric kind so no readable word ships. END_FINALLY replays it: a
	// normal completion falls through, a throw rethrows, a return re-returns.
	const HANDLER_CATCH = 0;
	const HANDLER_FINALLY = 1;
	// A for-of iterator handler. It carries the iterator record, and on any
	// abrupt completion that unwinds past it (throw, return, or a break/continue
	// trampoline) the iterator is closed in handler-stack order, so a finally
	// that sits between the completion and the iterator runs first.
	const HANDLER_ITERATOR = 2;
	const DONE_NORMAL = 0;
	const DONE_THROW = 1;
	const DONE_RETURN = 2;
	const DONE_JUMP = 3;

	// A return or throw that lands in a handler leaves every finally body
	// entered since that handler was pushed. Their pending completions are
	// above its recorded height; drop them. A jump that already dropped them
	// leaves the stack lower, which this keeps.
	// A frame starts with this one shared, always empty array as its handler
	// and completion stacks, and gets its own on the first push: most calls
	// run no try, finally or for-of, and allocating both arrays on every call
	// cost more than the handful of checks here. Only a push may change an
	// array, so every push goes through these two.
	const NO_RECORDS = [];
	// The argument list of a frame whose code never reads one (def `q`).
	const NO_ARGS = [];
	// A frame's class context: `home` is the object a method's super looks up
	// through, `newTarget` the active new.target, `privs` the class private
	// environment (`#name` -> { map }), carried lexically so `this.#x`
	// resolves in methods and their closures, and `derived` the record a
	// derived constructor shares with the arrows in it: `t` is the `this`
	// binding, THIS_TDZ until super() runs, `F` the class whose [[Prototype]]
	// super() constructs, `i` its instance field initializer, `n` its name and
	// `f` the constructor's own frame. Frames outside classes share NO_CLS.
	// SpiderMonkey keeps at most 16 properties inline in an object and puts
	// the rest in a separate allocation; with these four on the frame, its 17
	// properties made every VM call in Firefox allocate twice.
	const NO_CLS = Object.freeze({
		home: undefined,
		newTarget: undefined,
		privs: undefined,
		derived: undefined,
	});
	const ownHandlers = (frame) =>
		frame.handlers === NO_RECORDS ? (frame.handlers = []) : frame.handlers;
	const ownCompletions = (frame) =>
		frame.completions === NO_RECORDS
			? (frame.completions = [])
			: frame.completions;

	function dropCompletions(frame, handler) {
		if (frame.completions.length > handler.completionLength)
			frame.completions.length = handler.completionLength;
	}

	// A break or continue that crosses finally blocks or iterators. Pop the
	// handler stack down to `stop` (the handler depth at the target loop),
	// discarding each catch and closing each iterator in order; for each
	// finally crossed, restore its try scope and stack and route a jump
	// completion through it, so END_FINALLY re-enters here for the next one.
	// When no handler remains above `stop`, land at `target`, where the compiler
	// placed a trampoline that exits the leftover scopes and jumps to the loop.
	// Pruned with ABRUPT_JUMP END_FINALLY
	function doJump(frame, target, stop) {
		const handlers = frame.handlers;
		while (handlers.length > stop) {
			const h = handlers.pop();
			if (h.type === HANDLER_FINALLY) {
				frame.stack.length = h.stackLength;
				frame.scope = h.scope;
				ownCompletions(frame).push({ kind: DONE_JUMP, t: target, s: stop });
				frame.pc = h.pc;
				return null;
			}
			if (h.type === HANDLER_ITERATOR) {
				// Closing the iterator may throw; that replaces the jump with a
				// throw that keeps unwinding the handlers still below here.
				h.iterator.close();
				continue;
			}
			// a catch handler crossed on the way out: discard it.
		}
		frame.pc = target;
		return null;
	}

	// Stable opcode indices, in the exact order of estrogen-core's opcodes.rs
	// OP_NAMES. The counter assigns each name its position, so a handler stored at
	// OP_<name> below sits at the same stable index the compiler's layout assigns
	// a byte to for that opcode. These bindings are mangled away in the shipped
	// runtime; only the numbers survive, and the per-build byte assignment is
	// rebuilt from the hashed seed the program carries.
	let _n = 0;
	// prettier-ignore
	const
		OP_HALT = _n++, OP_NOP = _n++, OP_POP = _n++, OP_DUP = _n++,
		OP_DUP2 = _n++, OP_SWAP = _n++, OP_ROTL3 = _n++, OP_PUSH_CONST = _n++,
		OP_PUSH_UNDEF = _n++, OP_PUSH_NULL = _n++, OP_PUSH_TRUE = _n++, OP_PUSH_FALSE = _n++,
		OP_PUSH_THIS = _n++, OP_LOAD_VAR = _n++, OP_STORE_VAR = _n++, OP_INIT_VAR = _n++,
		OP_DECLARE_VAR = _n++, OP_DECLARE_LET = _n++, OP_DECLARE_CONST = _n++, OP_DEF_FUNC = _n++,
		OP_TYPEOF_VAR = _n++, OP_LOAD_ARG = _n++, OP_LOAD_ARGS_FROM = _n++, OP_LOAD_SLOT = _n++,
		OP_STORE_SLOT = _n++, OP_INIT_SLOT = _n++, OP_TYPEOF_SLOT = _n++, OP_DECLARE_SLOT = _n++,
		OP_DEF_FUNC_SLOT = _n++, OP_LOAD_GLOBAL = _n++, OP_STORE_GLOBAL = _n++, OP_TYPEOF_GLOBAL = _n++,
		OP_IMPORT_SLOT = _n++, OP_BIND_PARAM = _n++, OP_LOAD_SLOT_PROP = _n++, OP_LOAD_GLOBAL_PROP = _n++,
		OP_LOAD_SLOT_DUP_PROP = _n++, OP_LOAD_GLOBAL_DUP_PROP = _n++, OP_OBJ_SET_CONST = _n++, OP_DECLARE_SLOTS = _n++,
		OP_ENTER_SCOPE = _n++, OP_EXIT_SCOPE = _n++, OP_ADD = _n++, OP_SUB = _n++,
		OP_MUL = _n++, OP_DIV = _n++, OP_MOD = _n++, OP_EXP = _n++,
		OP_EQ = _n++, OP_NEQ = _n++, OP_SEQ = _n++, OP_SNEQ = _n++,
		OP_LT = _n++, OP_LTE = _n++, OP_GT = _n++, OP_GTE = _n++,
		OP_BAND = _n++, OP_BOR = _n++, OP_BXOR = _n++, OP_SHL = _n++,
		OP_SHR = _n++, OP_USHR = _n++, OP_NOT = _n++, OP_NEG = _n++,
		OP_POS = _n++, OP_BNOT = _n++, OP_TYPEOF = _n++, OP_INSTANCEOF = _n++,
		OP_IN = _n++, OP_GET_PROP = _n++, OP_GET_PROP_DYN = _n++, OP_SET_PROP = _n++,
		OP_SET_PROP_DYN = _n++, OP_DELETE_PROP = _n++, OP_DELETE_PROP_DYN = _n++, OP_JMP = _n++,
		OP_JMP_IF_FALSE = _n++, OP_JMP_IF_TRUE = _n++, OP_JMP_IF_FALSY_KEEP = _n++, OP_JMP_IF_TRUTHY_KEEP = _n++,
		OP_JMP_IF_NOT_NULLISH_KEEP = _n++, OP_OPT_SHORT = _n++, OP_OPT_SHORT_CALL = _n++, OP_CALL = _n++,
		OP_CALL_METHOD = _n++, OP_NEW = _n++, OP_CALL_APPLY = _n++, OP_CALL_METHOD_APPLY = _n++,
		OP_NEW_APPLY = _n++, OP_MAKE_FUNC = _n++, OP_RETURN = _n++, OP_RETURN_UNDEF = _n++,
		OP_ARR_EMPTY = _n++, OP_ARR_APPEND = _n++, OP_ARR_SPREAD = _n++, OP_OBJ_EMPTY = _n++,
		OP_OBJ_SET = _n++, OP_OBJ_SET_DYN = _n++, OP_OBJ_SPREAD = _n++, OP_OBJ_DEFINE_GETTER = _n++,
		OP_OBJ_DEFINE_SETTER = _n++, OP_OBJ_REST = _n++, OP_OBJ_REST_DYN = _n++, OP_GET_ITERATOR = _n++,
		OP_FOR_ITER = _n++, OP_ITER_NEXT_PUSH = _n++, OP_ITER_REST_PUSH = _n++, OP_FOR_IN_KEYS = _n++,
		OP_THROW = _n++, OP_RETHROW = _n++, OP_PUSH_HANDLER = _n++, OP_PUSH_FINALLY = _n++,
		OP_POP_HANDLER = _n++, OP_PUSH_COMPLETION_NORMAL = _n++, OP_END_FINALLY = _n++, OP_ABRUPT_JUMP = _n++,
		OP_AWAIT = _n++, OP_BUILD_CLASS = _n++, OP_LOAD_NEW_TARGET = _n++, OP_SUPER_GET = _n++,
		OP_SUPER_GET_DYN = _n++, OP_SUPER_SET = _n++, OP_SUPER_SET_DYN = _n++, OP_SUPER_CALL = _n++,
		OP_SUPER_CALL_APPLY = _n++, OP_GET_PRIVATE = _n++, OP_SET_PRIVATE = _n++, OP_HAS_PRIVATE = _n++,
		OP_INIT_PRIVATE = _n++, OP_MODULE_INIT = _n++, OP_IMPORT_BINDING = _n++, OP_EXPORT_BINDING = _n++,
		OP_DYNAMIC_IMPORT = _n++, OP_IMPORT_META = _n++, OP_AWAIT_TOP = _n++, OP_SET_COMPLETION = _n++,
		OP_LOAD_ARGUMENTS = _n++, OP_YIELD = _n++, OP_YIELD_STAR = _n++,
		OP_OBJ_DEFINE_GETTER_DYN = _n++, OP_OBJ_DEFINE_SETTER_DYN = _n++,
			OP_BUILD_CLASS_DYN = _n++, OP_PUSH_ITERATOR = _n++, OP_GET_ASYNC_ITERATOR = _n++,
				OP_DEBUGGER = _n++, OP_SET_FUNCTION_NAME = _n++,
				OP_TO_PROPERTY_KEY = _n++, OP_STORE_GLOBAL_STRICT = _n++,
				OP_SUPER_BASE = _n++, OP_OBJ_LITERAL = _n++, OP_REQUIRE_OBJECT = _n++,
				OP_MAKE_METHOD = _n++, OP_SUPER_SET_DYN_SLOPPY = _n++,
				OP_TO_NUMERIC = _n++, OP_INC = _n++, OP_DEC = _n++,
				OP_USING_ADD = _n++, OP_DISPOSE = _n++, OP_DEFINE_GLOBAL_FUNC = _n++, OP_ITER_SKIP = _n++,
				OP_ITER_CLOSE = _n++, OP_DELETE_SUPER = _n++,
				OP_SUPER_FIND = _n++, OP_MAP_ARGUMENTS = _n++, OP_LOAD_MODULE_GLOBAL = _n++,
				OP_STORE_MODULE_GLOBAL = _n++;

	// A constant pool entry may be a tagged object for a value JSON cannot carry
	// directly. The compiler writes these; decodeConst reverses them.
	function decodeConst(entry) {
		if (entry && typeof entry === 'object') {
			// Each tag goes with the programs whose pool holds one.
			// Pruned with CONST_N
			if (entry.$ === 'n') {
				if (entry.v === 'NaN') return NaN;
				if (entry.v === 'Inf') return Infinity;
				if (entry.v === '-Inf') return -Infinity;
				if (entry.v === '-0') return -0;
			}
			// Pruned with CONST_RE
			if (entry.$ === 're') return new NativeRegExp(entry.s, entry.f);
			// Pruned with CONST_BI
			if (entry.$ === 'bi') return BigInt(entry.v);
			// An OBJ_LITERAL key list, with the template its first run builds.
			// Pruned with CONST_KEYS
			if (entry.$ === 'keys') return { keys: entry.k, template: null };
			// Pruned with CONST_UTF16
			if (entry.$ === 'utf16') {
				let text = '';
				for (const unit of entry.u) text += String.fromCharCode(unit);
				return text;
			}
			// Pruned with CONST_TPL
			if (entry.$ === 'tpl') {
				// One frozen strings object per tagged-template site, built once
				// at load so every evaluation passes the same object. A null
				// cooked value is an invalid escape and reads as undefined.
				const strings = entry.c.map(function (v) {
					return v === null ? undefined : decodeConst(v);
				});
				Object.defineProperty(strings, 'raw', {
					value: Object.freeze(entry.r.slice()),
				});
				return Object.freeze(strings);
			}
		}
		return entry;
	}

	// The decoder, ChaCha20 and the LZSS inflate of emit_decompressor, ships as
	// a ~1.8 KB WebAssembly module (vm-decoder/src/lib.rs), base64 below, so the
	// cipher is not readable JavaScript. The loader instantiates it synchronously
	// (the module is well under the 4 KB sync-compile cap) and runs the decode in
	// its linear memory: the key, a zero nonce and the ciphertext, decrypted in
	// place, then inflated just past the input. This reverses `kz` to `k`.
	// Pruned with CONST_ENC
	function decryptPool(keyB64, blobB64) {
		const bytes = (s) => {
			const bin = atob(s),
				out = new Uint8Array(bin.length);
			for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
			return out;
		};
		const wasm = new WebAssembly.Instance(
			new WebAssembly.Module(
				bytes(
					'AGFzbQEAAAABGwVgAAF/YAR/f39/AGACf38AYAN/f38Bf2AAAAMHBgAAAQIDBAUDAQAwBgkBfwFBgIDAAAsHKgUGbWVtb3J5AgAEYmFzZQAAA2NhcAABBmNoYWNoYQACB2luZmxhdGUABAqdDQYIAEGAgMCAAAsHAEGAgIABC5AJASJ/I4CAgIAAQaABayIEJICAgIAAIARCADcDGCAEQgA3AxAgBEIANwMIIARCADcDAEEAIQUDQAJAIAVBIEcNACABKAAIIQYgASgABCEHIAEoAAAhCEEAIQkgBCgCHCEKIAQoAhghCyAEKAIUIQwgBCgCECENIAQoAgwhDiAEKAIIIQ8gBCgCBCEQIAQoAgAhESADIRJBACETAkADQCAJIANPDQEgEkHAACASQcAASRshFCAEIAY2AlwgBCAHNgJYIAQgCDYCVCAEIBM2AlAgBCAKNgJMIAQgCzYCSCAEIAw2AkQgBCANNgJAIAQgDjYCPCAEIA82AjggBCAQNgI0IAQgETYCMCAEQrLaiMvHrpmQ6wA3AiggBELl8MGL5o2ZkDM3AiAgBEHgAGogBEEgakHAAPwKAABBCiEFIAQoAowBIRUgBCgCnAEhFiAEKAJ8IQAgBCgCbCEXIAQoAogBIRggBCgCmAEhGSAEKAJ4IQEgBCgCaCEaIAQoAoQBIRsgBCgClAEhHCAEKAJ0IR0gBCgCZCEeIAQoAoABIR8gBCgCkAEhICAEKAJwISEgBCgCYCEiA0ACQCAFDQAgBCAgNgKQASAEICE2AnAgBCAiNgJgIAQgHzYCgAEgBCAcNgKUASAEIB02AnQgBCAeNgJkIAQgGzYChAEgBCAZNgKYASAEIAE2AnggBCAaNgJoIAQgGDYCiAEgBCAWNgKcASAEIAA2AnwgBCAXNgJsIAQgFTYCjAFBACEFA0ACQCAFIBRHDQAgEkFAaiESIAlBwABqIQkgE0EBaiETDAQLAkAgBSAJaiIAIANPDQAgAiAAaiIAIAAtAAAgBEEgaiAFQXxxIgBqKAIAIARB4ABqIABqKAIAaiAFQQN0dnM6AAAgBUEBaiEFDAELCyAAIAMQg4CAgAAACyAVIBYgACAXaiIXc0EQdyIWaiIVIABzQQx3IgAgF2oiIyAfICAgISAiaiIXc0EQdyIgaiIfICFzQQx3IiEgF2oiIiAgc0EIdyIgIB9qIh8gIXNBB3ciIWoiFyAYIBkgASAaaiIac0EQdyIZaiIYIAFzQQx3IgEgGmoiGiAZc0EIdyIkc0EQdyIZIBsgHCAdIB5qIh5zQRB3IhxqIhsgHXNBDHciHSAeaiIeIBxzQQh3IhwgG2oiJWoiGyAhc0EMdyIhIBdqIhcgGXNBCHciGSAbaiIbICFzQQd3ISEgIyAWc0EIdyIWIBVqIhUgAHNBB3ciACAaaiIaIBxzQRB3IhwgH2oiHyAAc0EMdyIAIBpqIhogHHNBCHciHCAfaiIfIABzQQd3IQAgFSAkIBhqIhggAXNBB3ciASAeaiIeICBzQRB3IiBqIhUgAXNBDHciASAeaiIeICBzQQh3IiAgFWoiFSABc0EHdyEBIBYgJSAdc0EHdyIdICJqIiJzQRB3IhYgGGoiGCAdc0EMdyIdICJqIiIgFnNBCHciFiAYaiIYIB1zQQd3IR0gBUF/aiEFDAALCwsgBEGgAWokgICAgAAPCyAEIAVqIAAgBWooAAA2AgAgBUEEaiEFDAALCwkAEIWAgIAAAAvlAwEOf0EAIQNBACEEQQAhBQJAA0AgASADRg0BIAAgA2osAAAiBkH/AHEgBHQgBXIhBSADQQFqIgchAyAEQQdqIQQgBkEASA0ACyACQX9qIQhBACEJA0ACQAJAIAkgBU8NAAJAIAcgAU8NACAHQQFqIQpBACELIAAgB2otAABB/wFxIQwDQCALQQdLDQMgCSAFTw0DAkACQAJAAkACQCAMIAtB/wFxdkEBcQ0AIAogAU8NAyAKQQFqIgMgAU8NAUEAIQdBACAFIAlrIgQgBCAFSxshBiAIIAkgACADai0AACIDQQR2ayAAIApqLQAAQQR0ayIEaiENIARBf2ohBCACIAlqIQ4gCkECaiEKIANBD3FBA2oiAyAJaiEPA0ACQCADIAdHDQAgDyEJDAYLIAQgB2oiECAFTw0DAkAgBiAHRg0AIA4gB2ogDSAHai0AADoAACAHQQFqIQcMAQsLIAkgB2ogBRCDgICAAAALIAogAU8NAiACIAlqIAAgCmotAAA6AAAgCUEBaiEJIApBAWohCgwDCyADIAEQg4CAgAAACyAQIAUQg4CAgAAACyAKIAEQg4CAgAAACyALQQFqIQsMAAsLIAcgARCDgICAAAALIAUPCyAKIQcMAAsLIAEgARCDgICAAAALBwADQAwACws=',
				),
			),
		).exports;
		const key = bytes(keyB64),
			blob = bytes(blobB64),
			start = wasm.base() >>> 0;
		let view = new Uint8Array(wasm.memory.buffer);
		// key | zero nonce | ciphertext from the module's work buffer; decrypt the
		// ciphertext in place, then inflate it just past the input.
		view.set(key, start);
		view.fill(0, start + 32, start + 44);
		view.set(blob, start + 44);
		wasm.chacha(start, start + 32, start + 44, blob.length);
		const out = start + 44 + blob.length,
			size = wasm.inflate(start + 44, blob.length, out) >>> 0;
		view = new Uint8Array(wasm.memory.buffer);
		return JSON.parse(new TextDecoder().decode(view.subarray(out, out + size)));
	}

	function fatal(message) {
		return new Error(message);
	}

	// Slot-based locals: every lexical binding resolves to a (depth, index) pair
	// at compile time. A scope is { parent, slots, kinds, extra }, and a slot
	// holds its binding's value. Two sentinels mark the rest: HOLE is a binding
	// in its TDZ, MAPPED a sloppy parameter that an arguments object mirrors.
	// `kinds` exists once a const or using binding is declared in the scope
	// and holds each slot's kind (0=var, 1=let, 2=const, 3=using). `extra`
	// holds, per slot, the TDZ name a read reports or the [read, write] pair of
	// a mapped parameter. Holding values, not { v, kind, init } cells, keeps a
	// call from allocating a cell for every parameter and local, and a read
	// from following one more pointer. runFrame tests a slot value's typeof
	// before comparing it with a sentinel: a bare === against a value of any
	// type compiled to a call to V8's generic StrictEqual builtin on every
	// slot load, and behind the typeof test it is a pointer compare.
	const HOLE = {};
	const MAPPED = {};
	const newScope = (parent) => ({
		parent,
		slots: [],
		kinds: undefined,
		extra: undefined,
	});
	// The slow paths of a slot read and write: a TDZ binding throws, a mapped
	// parameter goes through its arguments object, and a const or using
	// binding refuses a write once initialized.
	// Pruned with LOAD_SLOT TYPEOF_SLOT
	const slotRead = (sc, i) => {
		const v = sc.slots[i];
		if (v === HOLE) throw tdzError(sc, i);
		return v === MAPPED ? sc.extra[i][0]() : v;
	};
	// Pruned with STORE_SLOT
	const slotWrite = (sc, i, v) => {
		const old = sc.slots[i];
		const kind = sc.kinds === undefined ? 0 : sc.kinds[i] | 0;
		if (kind > 1 && old !== HOLE)
			throw new TypeError(
				kind > 2
					? 'Assignment to using variable.'
					: 'Assignment to constant variable.',
			);
		if (old === HOLE) throw tdzError(sc, i);
		if (old === MAPPED) sc.extra[i][1](v);
		else sc.slots[i] = v;
	};
	// A var starts as undefined; a let, const or using binding starts in its
	// TDZ, with its kind and its TDZ name recorded when it has them.
	// Pruned with DECLARE_SLOT
	const declareSlot = (sc, arg, consts) => {
		const i = (arg >>> 2) & 0xffff;
		const kind = arg & 3;
		if (kind > 1 || sc.kinds !== undefined) (sc.kinds ??= [])[i] = kind;
		const name =
			arg >= 262144 ? consts[Math.floor(arg / 262144) - 1] : undefined;
		if (name !== undefined || sc.extra !== undefined)
			(sc.extra ??= [])[i] = name;
		sc.slots[i] = kind === 0 ? name : HOLE;
	};
	// Pruned with INIT_SLOT BUILD_CLASS BUILD_CLASS_DYN
	const slotInit = (sc, i, v) => {
		if (sc.slots[i] === MAPPED) sc.extra[i][1](v);
		else sc.slots[i] = v;
	};
	// Pruned with INIT_SLOT LOAD_SLOT STORE_SLOT TYPEOF_SLOT BUILD_CLASS BUILD_CLASS_DYN
	function scopeAt(scope, depth) {
		while (depth > 0) {
			scope = scope.parent;
			depth--;
		}
		return scope;
	}
	const TDZ_READ = 'Cannot access a lexical binding before initialization';
	// A TDZ slot has its name in `extra` when the compiler found a read that
	// can reach it there (see DECLARE_SLOT), so the error names it as V8 does.
	// A slot without one never throws this, or hides a dropped name.
	// Pruned with LOAD_SLOT STORE_SLOT TYPEOF_SLOT
	const tdzError = (sc, i) => {
		const name = sc.extra === undefined ? undefined : sc.extra[i];
		return new ReferenceError(
			typeof name !== 'string'
				? TDZ_READ
				: "Cannot access '" + name + "' before initialization",
		);
	};
	// Pruned with PUSH_THIS SUPER_BASE SUPER_GET BUILD_CLASS BUILD_CLASS_DYN
	const SUPER_FIRST =
		"Must call super constructor in derived class before accessing 'this' or returning from derived constructor";
	// A derived-class constructor's `this` is uninitialized until super() runs.
	// The frame holds this sentinel until SUPER_CALL constructs the instance.
	const THIS_TDZ = {};
	// A frame that holds THIS_TDZ reads the binding its derived constructor
	// shares with the arrows inside it, so a super() in an arrow binds `this`
	// for the constructor and for every arrow made before it.
	// Pruned with PUSH_THIS SUPER_BASE SUPER_GET
	const thisOf = (frame) => {
		const d = frame.cls.derived;
		if (!d || d.t === THIS_TDZ) throw new ReferenceError(SUPER_FIRST);
		return (frame.thisVal = d.t);
	};
	const NativeRegExp = /(?:)/.constructor;
	// Build a real arguments object from the call arguments. Applying a strict
	// helper with no parameters yields an unmapped arguments object, so the
	// result has the right length, indices, and iterator and is not an Array.
	// Pruned with LOAD_ARGUMENTS
	function buildArguments(args) {
		'use strict';
		return function () {
			return arguments;
		}.apply(null, args);
	}

	// V8's TypeError text for a failed call, construct or iteration. The
	// compiler records, per opcode site, a label (the source expression as V8
	// prints it) and an index into ERROR_TAILS; frame.def.e(pc) returns
	// them. A site without a record gets V8's fallback: the value's type, and
	// the value itself for null, booleans, numbers and strings.
	// Pruned with CALL CALL_APPLY CALL_METHOD CALL_METHOD_APPLY NEW NEW_APPLY ARR_SPREAD GET_ITERATOR YIELD_STAR GET_ASYNC_ITERATOR
	const ERROR_TAILS = [
		' is not a function',
		' is not a constructor',
		' is not iterable',
		' is not a function or its return value is not iterable',
		' is not iterable (cannot read property Symbol(Symbol.iterator))',
		' is not async iterable',
		' is not a function or its return value is not async iterable',
	];
	// Pruned with CALL CALL_APPLY CALL_METHOD CALL_METHOD_APPLY NEW NEW_APPLY ARR_SPREAD GET_ITERATOR YIELD_STAR GET_ASYNC_ITERATOR REQUIRE_OBJECT
	const callSite = (v) => {
		const t = typeof v;
		return v === null
			? 'object null'
			: t === 'string'
				? t + ' "' + v + '"'
				: t === 'number' || t === 'boolean'
					? t + ' ' + v
					: t;
	};
	// `back` is the opcode's distance behind frame.pc: 1, plus 1 for an operand.
	// Tail 7 is an array pattern under an object pattern property, which V8
	// reports as a failed destructure when the value is null or undefined. An
	// empty label there stands for the fallback name.
	// Tail 8 is the last argument of a call or construct spread, which V8
	// iterates in CallWithSpread with its own messages.
	// Pruned with CALL CALL_APPLY CALL_METHOD CALL_METHOD_APPLY NEW NEW_APPLY ARR_SPREAD GET_ITERATOR YIELD_STAR GET_ASYNC_ITERATOR
	const siteError = (frame, consts, back, v, tail) => {
		const site = frame.def.e?.(frame.pc - back);
		let label = callSite(v);
		if (site !== undefined) {
			label = site[0] || label;
			tail = site[1];
		}
		return new TypeError(
			tail < 7
				? label + ERROR_TAILS[tail]
				: tail > 7
					? v == null
						? label + ' is not iterable (cannot read property ' + v + ')'
						: 'Spread syntax requires ...iterable[Symbol.iterator] to be a function'
					: v == null
						? "Cannot destructure property 'Symbol(Symbol.iterator)' of '" +
							label +
							"' as it is " +
							v +
							'.'
						: label + ERROR_TAILS[4],
		);
	};
	// GetIterator(value, sync), with the site's TypeError for a value that has
	// no callable Symbol.iterator. This and `step` go with the handlers that
	// iterate and the generator driver's yield*.
	// Pruned with ARR_SPREAD GET_ITERATOR YIELD_STAR
	const openIterator = (frame, consts, value) => {
		let method;
		if (
			value == null ||
			typeof (method = value[Symbol.iterator]) !== 'function'
		)
			throw siteError(frame, consts, 1, value, 4);
		const iterator = nativeReflectApply(method, value, []);
		if (!isObject(iterator))
			throw new TypeError(
				'Result of the Symbol.iterator method is not an object',
			);
		return iterator;
	};
	// One call of an iterator's next (or return) method, with IteratorNext's
	// checks in V8's words.
	// Pruned with ARR_SPREAD GET_ITERATOR YIELD_STAR
	const step = (method, iterator, args = []) => {
		if (typeof method !== 'function') throw notCallable(method);
		const result = nativeReflectApply(method, iterator, args);
		if (!isObject(result)) throw resultError(result);
		return result;
	};
	// derive:start
	// A call or construct site whose label the program does not store gets it
	// rebuilt from the code, by the walk derive.rs ran at build time to leave
	// it out: back from the failing instruction over the code that pushed the
	// callee, printed as V8's CallPrinter prints it. A slot read prints its
	// binding's name from program.N, or the name of the function or class
	// stored into the binding. It runs only when a site throws.
	// EFFECTS is each opcode's stack effect for the walk, in OP_NAMES order:
	// a letter a + pops * 3 + pushes, p for the operand plus one pops, q for
	// the operand plus two, r for an OBJ_LITERAL's key count. Any other
	// character stops the walk. A jump counts as one pop. A chunk with no
	// derived label ships neither this nor makeDeriver.
	// Pruned with DERIVE
	const EFFECTS =
		'_adf_i_bbbbbb________bbbedbadbeb________aahhhhhhhhhhhhhhhhhhhheeeeehhehhkehdddddd__pqphkhb__bhhbhkhhh_______________eebbh____e_e____eb__be___h___ae_br_b_eee________be';
	// Pruned with DERIVE
	const makeDeriver = (functions, consts, names, opAt) => {
		const codes = [];
		const parents = [];
		const fail = {};
		const ends = [
			OP_JMP,
			OP_ABRUPT_JUMP,
			OP_RETURN,
			OP_RETURN_UNDEF,
			OP_THROW,
			OP_RETHROW,
			OP_END_FINALLY,
		];
		const jumps = [
			OP_JMP,
			OP_JMP_IF_FALSE,
			OP_JMP_IF_TRUE,
			OP_JMP_IF_FALSY_KEEP,
			OP_JMP_IF_TRUTHY_KEEP,
			OP_JMP_IF_NOT_NULLISH_KEEP,
			OP_FOR_ITER,
			OP_PUSH_HANDLER,
			OP_PUSH_FINALLY,
			OP_END_FINALLY,
		];
		// The site opcodes: the first three take their argument count from
		// the operand, the last two print a construct's message tail.
		const sites = [
			OP_CALL,
			OP_CALL_METHOD,
			OP_NEW,
			OP_CALL_APPLY,
			OP_CALL_METHOD_APPLY,
			OP_NEW_APPLY,
		];
		let table;
		// Each instruction with its offset and static scope: ENTER_SCOPE
		// opens one and EXIT_SCOPE closes it, and an instruction after an
		// unconditional transfer takes the scope a forward jump to it left.
		const analyze = (f) => {
			if (codes[f]) return codes[f];
			const code = functions[f].c;
			const a = { op: [], arg: [], pc: [], at: [], sc: [], up: [0], fw: [] };
			const known = new Map();
			for (let p = 0, n, cur = 0, dead; p < code.length; p += 1 + n) {
				n = code[p] & 3;
				const op = opAt(code[p]);
				const arg = n ? code[p + 1] : 0;
				if (dead) cur = known.get(p) ?? cur;
				dead = ends.includes(op);
				a.at[p] = a.op.push(op) - 1;
				a.arg.push(arg);
				a.pc.push(p);
				a.sc.push(cur);
				if (op === OP_ENTER_SCOPE) cur = a.up.push(cur) - 1;
				else if (op === OP_EXIT_SCOPE) cur = a.up[cur];
				else if (jumps.includes(op) && arg > p) {
					if (!known.has(arg)) known.set(arg, cur);
					a.fw.push([a.at[p], arg]);
				}
			}
			return (codes[f] = a);
		};
		// table[f][scope][slot] is a binding's name. N lists, per function and
		// scope, the shipped slot names; a number skips that many slots. A
		// binding N leaves out takes the name of the first function or class
		// stored straight into it. The same pass finds the instruction that
		// creates each function's closure.
		const scan = () => {
			table = names.split('|').map((scopes) =>
				scopes.split(';').map((list) => {
					const out = [];
					let i = 0;
					for (const t of list.split(','))
						if (/^\d/.test(t)) i += +t;
						else if (t) out[i++] = t;
					return out;
				}),
			);
			functions.forEach((_, f) => {
				const { op: ops, arg: args, sc, up } = analyze(f);
				ops.forEach((op, i) => {
					const arg = args[i];
					const prev = ops[i - 1];
					const d = consts[arg];
					const made =
						op === OP_MAKE_FUNC
							? [arg]
							: op === OP_MAKE_METHOD
								? [arg >>> 1]
								: op === OP_BUILD_CLASS || op === OP_BUILD_CLASS_DYN
									? [d.ctor, ...(d.methods || []), ...(d.fields || [])]
									: [];
					for (const k of made) parents[k?.fn ?? k] ??= [f, i];
					let s = sc[i];
					let slot = arg;
					if (op === OP_INIT_SLOT || op === OP_STORE_SLOT) {
						for (let h = arg >>> 16; h > 0; h--) s = s ? up[s] : NaN;
						slot &= 0xffff;
					} else if (op !== OP_DEF_FUNC_SLOT) return;
					const name =
						prev === OP_MAKE_FUNC
							? functions[args[i - 1]]?.n
							: (prev === OP_BUILD_CLASS || prev === OP_BUILD_CLASS_DYN) &&
								  op !== OP_DEF_FUNC_SLOT
								? consts[args[i - 1]]?.name
								: 0;
					if (typeof name === 'string' && name)
						((table[f] ??= [])[s] ??= [])[slot] ??= name;
				});
			});
		};
		// The name of the binding a slot read reads: hop up the static scope
		// chain, from a function scope to the scope its closure was created in.
		const binding = (f, i, addr) => {
			let a = analyze(f);
			let s = a.sc[i];
			for (let h = addr >>> 16; h > 0; h--)
				if (s) s = a.up[s];
				else {
					if (!parents[f]) throw fail;
					[f, i] = parents[f];
					a = analyze(f);
					s = a.sc[i];
				}
			return str(table[f]?.[s]?.[addr & 0xffff] || 0);
		};
		// The first instruction of the n values instruction k and those before
		// it leave on the stack. A value does not start inside a scope it
		// opened, after a POP (that ends a comma or void operand of it), or
		// where a jump from before lands inside the values, as in a
		// conditional's else branch.
		const start = (a, k, n) => {
			if (!n) return k + 1;
			const to = a.pc[k + 1];
			for (let c = 0, o = 0, t = k; t >= 0; t--) {
				const op = a.op[t];
				const e = EFFECTS.charCodeAt(op) - 97;
				const arg = a.arg[t];
				const from = a.pc[t];
				c +=
					e >= 0 && e < 15
						? (e % 3) - ((e / 3) | 0)
						: e === 15
							? -arg
							: e === 16
								? -arg - 1
								: e === 17
									? 1 - consts[arg].keys.length
									: NaN;
				o += op === OP_EXIT_SCOPE ? 1 : op === OP_ENTER_SCOPE ? -1 : 0;
				if (o < 0) throw fail;
				if (
					c === n &&
					!o &&
					a.op[t - 1] !== OP_POP &&
					!a.fw.some(([s, j]) => s < t && j >= from && j <= to)
				)
					return t;
				if (!(c <= n)) throw fail;
			}
			throw fail;
		};
		const str = (v) => {
			if (typeof v !== 'string') throw fail;
			return v;
		};
		// The callee of the call or construct i, then its message tail.
		const callee = (f, a, i, depth) => {
			const k = sites.indexOf(a.op[i]);
			return [
				render(f, a, start(a, i - 1, k < 3 ? a.arg[i] : 1) - 1, depth),
				+(k % 3 > 1),
			];
		};
		// Print the value instruction i leaves on top of the stack.
		const render = (f, a, i, depth) => {
			const op = a.op[i];
			const arg = a.arg[i];
			const v = consts[arg];
			const before = () => render(f, a, i - 1, depth + 1);
			if (i < 0 || depth > 200) throw fail;
			switch (op) {
				case OP_LOAD_GLOBAL:
				case OP_LOAD_MODULE_GLOBAL:
					return str(v);
				case OP_LOAD_SLOT:
					return binding(f, i, arg);
				case OP_PUSH_THIS:
					return 'this';
				case OP_PUSH_NULL:
					return 'null';
				case OP_PUSH_TRUE:
					return 'true';
				case OP_PUSH_FALSE:
					return 'false';
				case OP_PUSH_CONST:
					return typeof v === 'number' ? String(v) : '"' + str(v) + '"';
				case OP_DUP:
					return before();
				case OP_GET_PROP:
					return before() + '.' + str(v);
				// Pruned with GET_PRIVATE
				case OP_GET_PRIVATE:
					return before() + '[' + str(v) + ']';
				// Pruned with GET_PROP_DYN
				case OP_GET_PROP_DYN: {
					const s = start(a, i - 1, 1);
					const key = consts[a.arg[s]];
					return (
						render(f, a, s - 1, depth + 1) +
						(s === i - 1 && a.op[s] === OP_PUSH_CONST && typeof key === 'string'
							? '.' + key
							: '[' + before() + ']')
					);
				}
				case OP_CALL:
				case OP_CALL_METHOD:
				case OP_CALL_APPLY:
				case OP_CALL_METHOD_APPLY:
					return callee(f, a, i, depth + 1)[0] + '(...)';
				// Pruned with ARR_EMPTY
				case OP_ARR_EMPTY:
					return '[]';
				// An element goes before the closing bracket of the array so far.
				// Pruned with ARR_APPEND
				case OP_ARR_APPEND: {
					const array = render(f, a, start(a, i - 1, 1) - 1, depth + 1);
					if (array.at(-1) !== ']') throw fail;
					return (
						array.slice(0, -1) + (array === '[]' ? '' : ',') + before() + ']'
					);
				}
				// A construct, and a function or class literal, print nothing of
				// their own.
				case OP_NEW:
				case OP_NEW_APPLY:
				case OP_MAKE_FUNC:
				case OP_BUILD_CLASS:
				case OP_BUILD_CLASS_DYN:
					return '(intermediate value)';
			}
			throw fail;
		};
		// The label of the call or construct at pc in function f, with its
		// message tail, or undefined.
		return (f, pc) => {
			try {
				if (!table) scan();
				const a = analyze(f);
				const i = a.at[pc];
				if (sites.includes(a.op[i])) return callee(f, a, i, 0);
			} catch {}
		};
	};
	// derive:end
	// Pruned with CALL CALL_APPLY CALL_METHOD CALL_METHOD_APPLY YIELD_STAR GET_ASYNC_ITERATOR
	const callee = (frame, consts, back, fn) => {
		if (typeof fn !== 'function') throw siteError(frame, consts, back, fn, 0);
		return fn;
	};
	// Reflect.construct checks IsConstructor before it runs anything, so a
	// throw from it is either that check or the constructor's own error. A
	// proxy over the target has [[Construct]] exactly when the target does.
	// Pruned with NEW NEW_APPLY
	const CONSTRUCT_TRAP = { construct: () => ({}) };
	// Pruned with NEW NEW_APPLY
	const construct = (frame, consts, back, ctor, args) => {
		if (typeof ctor === 'function')
			try {
				return Reflect.construct(ctor, args);
			} catch (error) {
				try {
					new new Proxy(ctor, CONSTRUCT_TRAP)();
				} catch {
					throw siteError(frame, consts, back, ctor, 1);
				}
				throw error;
			}
		throw siteError(frame, consts, back, ctor, 1);
	};

	// `super` reads and writes go through the prototype of the method's home
	// object, read at the access as V8 does, with `this` as the receiver. Each
	// helper goes with the handlers its marker names when a chunk uses none.
	// Pruned with SUPER_GET SUPER_GET_DYN SUPER_SET SUPER_SET_DYN SUPER_SET_DYN_SLOPPY
	const superBase = (home, key, reading) => {
		const base = getPrototypeOf(home);
		if (base === null)
			throw new TypeError(
				(reading
					? 'Cannot read properties of null (reading '
					: 'Cannot set properties of null (setting ') +
					"'" +
					String(key) +
					"')",
			);
		return base;
	};
	// An object as V8 prints it in a failed write: `#<Ctor>` when it keeps the
	// default toString and has a named constructor, else its `[object Tag]`.
	// Pruned with SUPER_SET SUPER_SET_DYN SUPER_SET_DYN_SLOPPY BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const dataOf = (o, key) => {
		for (; o !== null; o = getPrototypeOf(o)) {
			const d = getOwnDescriptor(o, key);
			if (d) return d.value;
		}
	};
	// Pruned with SUPER_SET SUPER_SET_DYN SUPER_SET_DYN_SLOPPY BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const objectText = (o) => {
		const ctor = dataOf(o, 'constructor');
		return dataOf(o, 'toString') === OBJECT_PROTO.toString &&
			typeof ctor === 'function' &&
			ctor.name
			? '#<' + ctor.name + '>'
			: OBJECT_PROTO.toString.call(o);
	};
	// The write itself, and V8's TypeError when it fails in strict code: a
	// getter-only accessor on the chain names its holder; otherwise the
	// receiver's own property or its extensibility decides the text.
	// Pruned with SUPER_SET SUPER_SET_DYN SUPER_SET_DYN_SLOPPY
	const superPut = (frame, home, key, value, strict) => {
		const base = superBase(home, key, 0);
		const receiver = frame.thisVal;
		if (Reflect.set(base, key, value, receiver) || !strict) return;
		const name = String(key);
		let found;
		for (let o = base; o !== null && !found; o = getPrototypeOf(o)) {
			found = getOwnDescriptor(o, key);
			if (found && !('value' in found) && !found.set)
				throw new TypeError(
					'Cannot set property ' +
						name +
						' of ' +
						objectText(o) +
						' which has only a getter',
				);
		}
		const kind = typeof receiver;
		const isObject =
			receiver !== null && (kind === 'object' || kind === 'function');
		const own = isObject ? getOwnDescriptor(receiver, key) : undefined;
		throw new TypeError(
			(found && found.writable === false) ||
				!isObject ||
				(own && 'value' in own)
				? "Cannot assign to read only property '" +
						name +
						"' of " +
						kind +
						" '" +
						(isObject && kind === 'object'
							? objectText(receiver)
							: String(receiver)) +
						"'"
				: own
					? 'Cannot redefine property: ' + name
					: 'Cannot add property ' + name + ', object is not extensible',
		);
	};
	// Pruned with SUPER_SET_DYN SUPER_SET_DYN_SLOPPY
	const superPutDyn = (frame, strict) => {
		const s = frame.stack;
		const value = s.pop();
		const key = computedPropertyKey(s.pop());
		superPut(frame, s.pop(), key, value, strict);
		s.push(value);
	};

	// Opcode handlers, indexed by stable opcode index. Each receives
	// (frame, arg, consts, functions, globals, createClosure, callValue, doReturn)
	// and returns a frame signal to stop the frame, else nothing. Bodies are
	// copied from abulxt's shield runtime-template.js for the opcodes estrogen's
	// compiler emits; unlisted indices stay empty, and the runtime maps their
	// bytes to the trap.
	const HANDLERS = [];

	HANDLERS[OP_HALT] = (frame) => {
		return { type: SIG_HALT, value: frame.completion };
	};
	HANDLERS[OP_NOP] = function () {};
	HANDLERS[OP_DEBUGGER] = function () {
		debugger;
	};
	HANDLERS[OP_POP] = (frame) => {
		frame.stack.pop();
	};
	HANDLERS[OP_DUP] = (frame) => {
		const s = frame.stack;
		s.push(s[s.length - 1]);
	};
	HANDLERS[OP_SWAP] = (frame) => {
		const s = frame.stack;
		const a = s.pop();
		const b = s.pop();
		s.push(a, b);
	};
	HANDLERS[OP_SET_COMPLETION] = (frame) => {
		frame.completion = frame.stack.pop();
	};

	HANDLERS[OP_PUSH_CONST] = (frame, arg, consts) => {
		const value = consts[arg];
		frame.stack.push(
			value instanceof NativeRegExp
				? new NativeRegExp(value.source, value.flags)
				: value,
		);
	};
	HANDLERS[OP_PUSH_UNDEF] = (frame) => {
		frame.stack.push(undefined);
	};
	HANDLERS[OP_PUSH_NULL] = (frame) => {
		frame.stack.push(null);
	};
	HANDLERS[OP_PUSH_TRUE] = (frame) => {
		frame.stack.push(true);
	};
	HANDLERS[OP_PUSH_FALSE] = (frame) => {
		frame.stack.push(false);
	};
	HANDLERS[OP_PUSH_THIS] = (frame) => {
		frame.stack.push(
			frame.thisVal === THIS_TDZ ? thisOf(frame) : frame.thisVal,
		);
	};

	HANDLERS[OP_LOAD_SLOT] = (frame, arg) => {
		const sc = scopeAt(frame.scope, arg >>> 16);
		const v = sc.slots[arg & 0xffff];
		frame.stack.push(
			v === HOLE || v === MAPPED ? slotRead(sc, arg & 0xffff) : v,
		);
	};
	HANDLERS[OP_STORE_SLOT] = (frame, arg) => {
		const v = frame.stack.pop();
		slotWrite(scopeAt(frame.scope, arg >>> 16), arg & 0xffff, v);
		frame.stack.push(v);
	};
	HANDLERS[OP_INIT_SLOT] = (frame, arg) => {
		slotInit(scopeAt(frame.scope, arg >>> 16), arg & 0xffff, frame.stack.pop());
	};
	HANDLERS[OP_TYPEOF_SLOT] = (frame, arg) => {
		frame.stack.push(
			typeof slotRead(scopeAt(frame.scope, arg >>> 16), arg & 0xffff),
		);
	};
	// arg packs slot<<2 | kind, plus the TDZ name's const index + 1 times
	// 2**18 for a slot a read can find uninitialized.
	HANDLERS[OP_DECLARE_SLOT] = (frame, arg, consts) => {
		declareSlot(frame.scope, arg, consts);
	};
	// arg packs slot<<8 | argIndex: bind a plain parameter to its slot.
	HANDLERS[OP_BIND_PARAM] = (frame, arg) => {
		frame.scope.slots[arg >>> 8] = frame.args[arg & 0xff];
	};
	// Push one call argument by index (undefined past the end). Used by default
	// parameters, which test the loaded value against undefined.
	HANDLERS[OP_LOAD_ARG] = (frame, arg) => {
		frame.stack.push(frame.args[arg]);
	};
	// Push a fresh array of the call arguments from `arg` onward. Backs a rest
	// parameter (`...xs`), which is a real Array.
	HANDLERS[OP_LOAD_ARGS_FROM] = (frame, arg) => {
		frame.stack.push(frame.args.slice(arg));
	};
	// Push a genuine (unmapped) arguments object built from the call arguments.
	// A fresh arguments object is array-like with the right length, indices, and
	// iterator, and is not an Array, matching a strict function's `arguments`.
	HANDLERS[OP_LOAD_ARGUMENTS] = (frame) => {
		frame.stack.push(buildArguments(frame.args));
	};
	// A sloppy function with simple parameters has a mapped arguments object:
	// writing a parameter changes the matching index and the reverse, until
	// the index is deleted or redefined. Only a sloppy native function makes
	// one, so this helper's own parameters carry the mapping and the VM's cells
	// reach them by index. The compiler maps at most its eight parameters.
	// Pruned with MAP_ARGUMENTS
	const mappedArguments = function (a, b, c, d, e, f, g, h) {
		return [
			arguments,
			[() => a, () => b, () => c, () => d, () => e, () => f, () => g, () => h],
			[
				(v) => (a = v),
				(v) => (b = v),
				(v) => (c = v),
				(v) => (d = v),
				(v) => (e = v),
				(v) => (f = v),
				(v) => (g = v),
				(v) => (h = v),
			],
		];
	};
	// Push a sloppy function's mapped arguments object, with the function as
	// its callee, and turn each parameter the call passed into a view of its
	// index. The operand is the first parameter's slot times 256 plus the
	// parameter count.
	HANDLERS[OP_MAP_ARGUMENTS] = (frame, arg) => {
		const [o, get, set] = nativeReflectApply(
			mappedArguments,
			undefined,
			frame.args,
		);
		defineProperty(o, 'callee', { value: frame.callee });
		const sc = frame.scope;
		for (let i = Math.min(arg & 255, frame.args.length); i-- > 0;) {
			sc.slots[(arg >>> 8) + i] = MAPPED;
			(sc.extra ??= [])[(arg >>> 8) + i] = [get[i], set[i]];
		}
		frame.stack.push(o);
	};
	// Store a freshly made closure into a hoisted function-declaration slot.
	HANDLERS[OP_DEF_FUNC_SLOT] = (frame, arg) => {
		const sc = frame.scope;
		if (sc.kinds !== undefined) sc.kinds[arg] = 0;
		sc.slots[arg] = frame.stack.pop();
	};

	// Block scopes: a fresh child scope for a lexical block, popped on exit.
	HANDLERS[OP_ENTER_SCOPE] = (frame) => {
		frame.scope = newScope(frame.scope);
	};
	HANDLERS[OP_EXIT_SCOPE] = (frame) => {
		frame.scope = frame.scope.parent;
	};

	// A classic script passes `env`: for each free name it uses, native
	// accessors written in the script's own top-level code, as [read, sloppy
	// write, typeof, strict write]. They resolve the name through the real
	// global environment, so a global `let`, `const` or `class` from any script
	// is found before a global object property, a binding still in its TDZ
	// throws, and a `const` rejects a write, all natively. A module has no
	// `env`; it reads and writes its free names with the *_MODULE_GLOBAL
	// opcodes below and reaches LOAD_GLOBAL only for the template helper.
	HANDLERS[OP_LOAD_GLOBAL] = (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) => {
		const name = consts[arg];
		if (name === '\0t') {
			frame.stack.push((value) => `${value}`);
			return;
		}
		// Pruned with CLASSIC
		if (moduleCtx.env) {
			frame.stack.push(moduleCtx.env[name][0]());
			return;
		}
		if (name in globals) {
			frame.stack.push(globals[name]);
			return;
		}
		throw new ReferenceError(name + ' is not defined');
	};
	HANDLERS[OP_STORE_GLOBAL] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) {
		const name = consts[arg];
		const v = frame.stack.pop();
		// Pruned with CLASSIC
		if (moduleCtx.env) {
			moduleCtx.env[name][1](v);
			frame.stack.push(v);
			return;
		}
		// A write to a free name from a module, which is strict: a name no
		// environment binds is a ReferenceError, as for a read through
		// LOAD_GLOBAL. The globals Proxy routes a module binding to its slot and
		// anything else to globalThis. A classic script took the env path above.
		if (!(name in globals)) throw new ReferenceError(name + ' is not defined');
		globals[name] = v;
		frame.stack.push(v);
	};
	HANDLERS[OP_TYPEOF_GLOBAL] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) {
		const name = consts[arg];
		// Pruned with CLASSIC
		if (moduleCtx.env) {
			frame.stack.push(moduleCtx.env[name][2]());
			return;
		}
		frame.stack.push(name in globals ? typeof globals[name] : 'undefined');
	};
	// A write to a free name from strict code in a classic script. The strict
	// accessor throws a ReferenceError for a name no environment binds, where
	// the sloppy one would create a global property.
	// A classic script's top-level function, stored over its native stub
	// before the first statement. A fifth accessor, which the wrapper writes for
	// a name its helpers also read, defines the property the way
	// CreateGlobalFunctionBinding does; otherwise the sloppy write stores it.
	HANDLERS[OP_DEFINE_GLOBAL_FUNC] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) {
		const accessors = moduleCtx.env[consts[arg]];
		(accessors[4] || accessors[1])(frame.stack.pop());
	};
	HANDLERS[OP_STORE_GLOBAL_STRICT] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) {
		const v = frame.stack.pop();
		moduleCtx.env[consts[arg]][3](v);
		frame.stack.push(v);
	};

	// A module's free name is read and written on the global object, as the
	// runtime always did. A name the global object does not hold may still be
	// a classic script's top-level `let`, `const` or `class`, in the global
	// environment's declarative record, which only global code sees. On such a
	// miss, where the old lookup threw a ReferenceError, the runtime writes a
	// native accessor for the name with an indirect eval, `()=>a` or
	// `"use strict";$=>a=$`, and uses it for that name from then on. The
	// accessor resolves the name on every call, so a TDZ read and a `const`
	// write throw V8's errors, and an undeclared name still throws "a is not
	// defined". Eval runs only where the old code threw, so a module that
	// worked before makes no eval call and draws no CSP report. The name is
	// spelled only in the evaluated code, never in the chunk. Where eval throws
	// (a CSP without 'unsafe-eval', a realm that refuses code from strings) or
	// is not the engine's, the runtime drops it for good and throws the old
	// ReferenceError. `eval` is read once, when the runtime loads.
	// Pruned with LOAD_MODULE_GLOBAL STORE_MODULE_GLOBAL
	const globalEval = { fn: globalThis.eval };
	// Pruned with LOAD_MODULE_GLOBAL STORE_MODULE_GLOBAL
	const moduleGlobal = (moduleCtx, name, kind, arg) => {
		let access;
		if (globalEval.fn) {
			const v = name === '$' ? '_' : '$';
			try {
				access = (0, globalEval.fn)(
					kind ? '"use strict";' + v + '=>' + name + '=' + v : '()=>' + name,
				);
			} catch {}
			if (typeof access !== 'function') {
				access = null;
				globalEval.fn = null;
			}
		}
		if (!access) throw new ReferenceError(name + ' is not defined');
		moduleCtx.free[kind][arg] = access;
		return access;
	};
	HANDLERS[OP_LOAD_MODULE_GLOBAL] = (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) => {
		const read = moduleCtx.free[0][arg];
		if (read) {
			frame.stack.push(read());
			return;
		}
		const name = consts[arg];
		frame.stack.push(
			name in globals ? globals[name] : moduleGlobal(moduleCtx, name, 0, arg)(),
		);
	};
	HANDLERS[OP_STORE_MODULE_GLOBAL] = (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) => {
		const v = frame.stack.pop();
		const write = moduleCtx.free[1][arg];
		const name = consts[arg];
		if (write) write(v);
		else if (name in globals) globals[name] = v;
		else moduleGlobal(moduleCtx, name, 1, arg)(v);
		frame.stack.push(v);
	};
	HANDLERS[OP_ADD] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a + b);
	};
	HANDLERS[OP_SUB] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a - b);
	};
	HANDLERS[OP_MUL] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a * b);
	};
	HANDLERS[OP_DIV] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a / b);
	};
	HANDLERS[OP_MOD] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a % b);
	};
	HANDLERS[OP_EXP] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a ** b);
	};
	HANDLERS[OP_EQ] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a == b);
	};
	HANDLERS[OP_NEQ] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a != b);
	};
	HANDLERS[OP_SEQ] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a === b);
	};
	HANDLERS[OP_SNEQ] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a !== b);
	};
	HANDLERS[OP_LT] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a < b);
	};
	HANDLERS[OP_LTE] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a <= b);
	};
	HANDLERS[OP_GT] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a > b);
	};
	HANDLERS[OP_GTE] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a >= b);
	};
	HANDLERS[OP_BAND] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a & b);
	};
	HANDLERS[OP_BOR] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a | b);
	};
	HANDLERS[OP_BXOR] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a ^ b);
	};
	HANDLERS[OP_SHL] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a << b);
	};
	HANDLERS[OP_SHR] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a >> b);
	};
	HANDLERS[OP_USHR] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a >>> b);
	};
	HANDLERS[OP_NOT] = (frame) => {
		const s = frame.stack;
		s.push(!s.pop());
	};
	HANDLERS[OP_NEG] = (frame) => {
		const s = frame.stack;
		s.push(-s.pop());
	};
	HANDLERS[OP_POS] = (frame) => {
		const s = frame.stack;
		s.push(+s.pop());
	};
	// The old value of `x++` is ToNumeric(x), which a postfix increment on a
	// local returns; `++t` and `--t` then step it in its own type.
	HANDLERS[OP_TO_NUMERIC] = (frame) => {
		const s = frame.stack;
		let t = s.pop();
		s.push(t++);
	};
	HANDLERS[OP_INC] = (frame) => {
		const s = frame.stack;
		let t = s.pop();
		s.push(++t);
	};
	HANDLERS[OP_DEC] = (frame) => {
		const s = frame.stack;
		let t = s.pop();
		s.push(--t);
	};
	HANDLERS[OP_BNOT] = (frame) => {
		const s = frame.stack;
		s.push(~s.pop());
	};
	HANDLERS[OP_TYPEOF] = (frame) => {
		const s = frame.stack;
		s.push(typeof s.pop());
	};
	HANDLERS[OP_INSTANCEOF] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a instanceof b);
	};
	HANDLERS[OP_IN] = (frame) => {
		const s = frame.stack;
		const b = s.pop();
		const a = s.pop();
		s.push(a in b);
	};

	HANDLERS[OP_GET_PROP] = (frame, arg, consts) => {
		const s = frame.stack;
		const o = s.pop();
		s.push(o[consts[arg]]);
	};
	HANDLERS[OP_GET_PROP_DYN] = (frame) => {
		const s = frame.stack;
		const k = s.pop();
		const o = s.pop();
		s.push(o[k]);
	};
	HANDLERS[OP_SET_PROP] = (frame, arg, consts) => {
		const s = frame.stack;
		const v = s.pop();
		const o = s.pop();
		o[consts[arg]] = v;
		s.push(v);
	};
	// Private members. `consts[arg]` is the `#name`; frame.cls.privs carries the
	// class private env (one WeakMap per field), so a read or write brand-checks
	// the receiver and throws if its class did not declare the name.
	HANDLERS[OP_GET_PRIVATE] = (frame, arg, consts) => {
		const s = frame.stack;
		const obj = s.pop();
		const pn = consts[arg];
		const e = frame.cls.privs && frame.cls.privs[pn];
		// `map.has` is the brand check: it is false for a primitive or an object
		// whose class did not declare the name, and true for a branded instance
		// or the class itself (a static member brands the class, a function).
		if (!e || !e.map.has(obj))
			throw new TypeError(
				e?.brand
					? 'Receiver must be ' + e.brand
					: 'Cannot read private member ' +
							pn +
							' from an object whose class did not declare it',
			);
		if (e.kind === 'accessor') {
			if (!e.get)
				throw new TypeError("'" + pn + "' was defined without a getter");
			s.push(e.get.call(obj));
			return;
		}
		s.push(e.map.get(obj));
	};
	HANDLERS[OP_SET_PRIVATE] = (frame, arg, consts) => {
		const s = frame.stack;
		const v = s.pop();
		const obj = s.pop();
		const pn = consts[arg];
		const e = frame.cls.privs && frame.cls.privs[pn];
		if (!e || !e.map.has(obj))
			throw new TypeError(
				e?.brand
					? 'Receiver must be ' + e.brand
					: 'Cannot write private member ' +
							pn +
							' to an object whose class did not declare it',
			);
		if (e.kind === 'accessor') {
			if (!e.set)
				throw new TypeError("'" + pn + "' was defined without a setter");
			e.set.call(obj, v);
		} else if (e.kind === 'method') {
			throw new TypeError("Private method '" + pn + "' is not writable");
		} else {
			e.map.set(obj, v);
		}
		s.push(v);
	};
	HANDLERS[OP_HAS_PRIVATE] = (frame, arg, consts) => {
		const s = frame.stack;
		const obj = s.pop();
		const pn = consts[arg];
		const e = frame.cls.privs && frame.cls.privs[pn];
		if (obj === null || (typeof obj !== 'object' && typeof obj !== 'function'))
			throw new TypeError(
				"Cannot use 'in' operator to search for '" + pn + "' in " + String(obj),
			);
		s.push(!!(e && e.map.has(obj)));
	};
	HANDLERS[OP_SET_PROP_DYN] = (frame) => {
		const s = frame.stack;
		const v = s.pop();
		const k = s.pop();
		const o = s.pop();
		o[k] = v;
		s.push(v);
	};
	// `delete` over a member target. estrogen compiles strict ES modules, where a
	// delete that returns false is a TypeError; a sloppy-mode `delete` returns
	// false instead. Raising on a false result replays the strict behavior no
	// matter which mode this runtime itself runs in.
	HANDLERS[OP_DELETE_PROP] = (frame, arg, consts) => {
		const s = frame.stack;
		const o = s.pop();
		const key = consts[arg];
		if (!delete o[key])
			throw new TypeError("Cannot delete property '" + key + "' of " + o);
		s.push(true);
	};
	HANDLERS[OP_DELETE_PROP_DYN] = (frame) => {
		const s = frame.stack;
		const k = s.pop();
		const o = s.pop();
		if (!delete o[k])
			throw new TypeError("Cannot delete property '" + String(k) + "' of " + o);
		s.push(true);
	};

	HANDLERS[OP_JMP] = (frame, arg) => {
		frame.pc = arg;
	};
	HANDLERS[OP_JMP_IF_FALSE] = (frame, arg) => {
		if (!frame.stack.pop()) frame.pc = arg;
	};
	HANDLERS[OP_JMP_IF_TRUE] = (frame, arg) => {
		if (frame.stack.pop()) frame.pc = arg;
	};
	HANDLERS[OP_JMP_IF_FALSY_KEEP] = (frame, arg) => {
		const s = frame.stack;
		if (!s[s.length - 1]) frame.pc = arg;
		else s.pop();
	};
	HANDLERS[OP_JMP_IF_TRUTHY_KEEP] = (frame, arg) => {
		const s = frame.stack;
		if (s[s.length - 1]) frame.pc = arg;
		else s.pop();
	};
	HANDLERS[OP_JMP_IF_NOT_NULLISH_KEEP] = (frame, arg) => {
		const s = frame.stack;
		if (s[s.length - 1] != null) frame.pc = arg;
		else s.pop();
	};
	HANDLERS[OP_THROW] = (frame) => {
		throw frame.stack.pop();
	};
	// Each catch and finally handler also records the completion stack height,
	// so a throw that lands in it drops the pending completions of the finally
	// bodies it left.
	HANDLERS[OP_PUSH_HANDLER] = (frame, target) => {
		ownHandlers(frame).push({
			type: HANDLER_CATCH,
			pc: target,
			scope: frame.scope,
			stackLength: frame.stack.length,
			completionLength: frame.completions.length,
		});
	};
	HANDLERS[OP_POP_HANDLER] = (frame) => {
		frame.handlers.pop();
	};
	// A for-of iterator handler over the loop body. It carries the iterator
	// record popped from the stack; the unwind paths (doReturn, doJump, the
	// throw unwind) close it in handler-stack order on an abrupt completion.
	// Normal per-iteration completion drops it with POP_HANDLER.
	HANDLERS[OP_PUSH_ITERATOR] = (frame) => {
		ownHandlers(frame).push({
			type: HANDLER_ITERATOR,
			iterator: frame.stack.pop(),
		});
	};
	// A finally handler. It stays on the stack while the try body and any catch
	// run, so an abrupt completion (throw, return) that crosses it routes a
	// completion record through the finally block before leaving.
	HANDLERS[OP_PUSH_FINALLY] = (frame, target) => {
		ownHandlers(frame).push({
			type: HANDLER_FINALLY,
			pc: target,
			scope: frame.scope,
			stackLength: frame.stack.length,
			completionLength: frame.completions.length,
		});
	};
	// Normal completion of a try: the finally runs and then falls through to the
	// code after it.
	HANDLERS[OP_PUSH_COMPLETION_NORMAL] = (frame) => {
		ownCompletions(frame).push({ kind: DONE_NORMAL });
	};
	// Run after a finally block. Replay the pending completion: a normal one
	// jumps past the finally, a throw rethrows, a return re-returns (routing
	// through any outer finally in turn).
	HANDLERS[OP_END_FINALLY] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
	) {
		const record = frame.completions.pop();
		if (record.kind === DONE_NORMAL) {
			frame.pc = arg;
			return;
		}
		if (record.kind === DONE_THROW) throw record.value;
		if (record.kind === DONE_JUMP) return doJump(frame, record.t, record.s);
		return doReturn(frame, record.value);
	};
	// A break or continue that crosses a finally or an iterator, or leaves a
	// finally body. The const holds the trampoline target, the handler depth to
	// unwind down to, and how many finally bodies the jump leaves: their pending
	// completions sit on top of the completion stack, and the jump replaces
	// them, so they are dropped before the unwind.
	HANDLERS[OP_ABRUPT_JUMP] = (frame, arg, consts) => {
		const record = consts[arg];
		if (record.d) frame.completions.length -= record.d;
		return doJump(frame, record.t, record.s);
	};
	// Suspend the frame with the value on top of the stack. The async driver
	// resumes the frame after the value settles, pushing the resolved value
	// back (or routing a rejection through the handler stack). AWAIT_TOP is the
	// module-root form a top-level await compiles to; it suspends the same way.
	HANDLERS[OP_AWAIT] = (frame) => {
		return { type: SIG_AWAIT, value: frame.stack.pop() };
	};
	HANDLERS[OP_AWAIT_TOP] = (frame) => {
		return { type: SIG_AWAIT, value: frame.stack.pop() };
	};
	// Suspend a generator frame with the yielded value. The generator driver
	// returns it as { value, done: false }; the next resume pushes the value
	// sent to next() back as this expression's result.
	HANDLERS[OP_YIELD] = (frame) => {
		return { type: SIG_YIELD, value: frame.stack.pop() };
	};
	// Suspend to delegate to the iterable on top of the stack. The generator
	// driver drives its iterator, forwarding next/throw/return, and resumes the
	// frame with the delegate's return value once it is done.
	HANDLERS[OP_YIELD_STAR] = (frame) => {
		return { type: SIG_YIELD_STAR, value: frame.stack.pop() };
	};
	// Module context handlers. moduleCtx is the tenth dispatch argument, filled
	// from the native wrapper. IMPORT_META reads import.meta, DYNAMIC_IMPORT
	// calls the native import() with the popped specifier (a promise), and
	// EXPORT_BINDING writes the popped value to the module exports object under
	// the constant-pool name in the operand.
	HANDLERS[OP_IMPORT_META] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) {
		frame.stack.push(moduleCtx.meta);
	};
	HANDLERS[OP_DYNAMIC_IMPORT] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) {
		frame.stack.push(moduleCtx.loadImport(frame.stack.pop()));
	};
	HANDLERS[OP_EXPORT_BINDING] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
		moduleCtx,
	) {
		moduleCtx.exports[moduleCtx.exportSlot[consts[arg]]] = frame.stack.pop();
	};

	HANDLERS[OP_CALL] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
	) {
		const s = frame.stack;
		const args = new Array(arg);
		for (let i = arg - 1; i >= 0; i--) args[i] = s.pop();
		const fn = callee(frame, consts, 2, s.pop());
		s.push(callValue(fn, undefined, args));
	};
	HANDLERS[OP_CALL_METHOD] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
	) {
		const s = frame.stack;
		const args = new Array(arg);
		for (let i = arg - 1; i >= 0; i--) args[i] = s.pop();
		const fn = callee(frame, consts, 2, s.pop());
		const recv = s.pop();
		s.push(callValue(fn, recv, args));
	};
	HANDLERS[OP_CALL_APPLY] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
	) {
		const s = frame.stack;
		const args = s.pop();
		const fn = callee(frame, consts, 1, s.pop());
		s.push(callValue(fn, undefined, args));
	};
	HANDLERS[OP_CALL_METHOD_APPLY] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
	) {
		const s = frame.stack;
		const args = s.pop();
		const fn = callee(frame, consts, 1, s.pop());
		const recv = s.pop();
		s.push(callValue(fn, recv, args));
	};
	HANDLERS[OP_NEW] = (frame, arg, consts) => {
		const s = frame.stack;
		const args = new Array(arg);
		for (let i = arg - 1; i >= 0; i--) args[i] = s.pop();
		s.push(construct(frame, consts, 2, s.pop(), args));
	};
	HANDLERS[OP_NEW_APPLY] = (frame, arg, consts) => {
		const s = frame.stack;
		const args = s.pop();
		s.push(construct(frame, consts, 1, s.pop(), args));
	};
	HANDLERS[OP_MAKE_FUNC] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
	) {
		const def = functions[arg];
		frame.stack.push(
			createClosure(def, {
				scope: frame.scope,
				arrowThis: frame.thisVal,
				privs: frame.cls.privs,
				home: frame.cls.home,
				newTarget: frame.cls.newTarget,
				derived: frame.cls.derived,
			}),
		);
	};
	// An object literal method, getter or setter that uses `super`: V8 makes
	// the literal its [[HomeObject]], so `super` reads the literal's prototype
	// at each access. The literal is on top of the stack, or under the
	// computed key when the low operand bit is set.
	HANDLERS[OP_MAKE_METHOD] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
	) {
		const s = frame.stack;
		s.push(
			createClosure(functions[arg >>> 1], {
				scope: frame.scope,
				arrowThis: frame.thisVal,
				privs: frame.cls.privs,
				home: s[s.length - 1 - (arg & 1)],
				newTarget: frame.cls.newTarget,
				derived: undefined,
			}),
		);
	};
	HANDLERS[OP_BUILD_CLASS] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
	) {
		// The compiler pushes the superclass value (null for a non-derived class)
		// right before BUILD_CLASS, so it is on top of the stack here.
		const s = frame.stack;
		const superClass = s.pop();
		const desc = consts[arg];
		s.push(
			buildClass(
				desc,
				frame.scope,
				superClass,
				undefined,
				desc.nk ? s[s.length - 1] : undefined,
				classKit(),
			),
		);
	};
	HANDLERS[OP_BUILD_CLASS_DYN] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
		buildClass,
	) {
		// A class with computed member keys: the keys were evaluated in source
		// order into an array on top of the superclass, so pop the array, then the
		// superclass, and pass the keys to buildClass.
		const s = frame.stack;
		const computedKeys = s.pop();
		const superClass = s.pop();
		const desc = consts[arg];
		s.push(
			buildClass(
				desc,
				frame.scope,
				superClass,
				computedKeys,
				desc.nk ? s[s.length - 1] : undefined,
				classKit(),
			),
		);
	};
	// `new.target` in the active frame.
	HANDLERS[OP_LOAD_NEW_TARGET] = (frame) => {
		frame.stack.push(frame.cls.newTarget);
	};
	// `super.prop`: read a property off the prototype of the method's home
	// object, with `this` as the receiver so an inherited getter sees the
	// instance.
	// `super.prop = v`: the `this` binding must exist before the right side
	// evaluates, so SUPER_BASE checks it and pushes the home object. V8 reads
	// the home object's prototype only when the write happens, after the right
	// side, so SUPER_SET does too. It writes with `this` as the receiver, so an
	// inherited setter sees the instance. Its operand packs the key's const
	// index with a low strict bit: a failed write throws in strict code and is
	// silent in sloppy code.
	HANDLERS[OP_SUPER_BASE] = (frame) => {
		if (frame.thisVal === THIS_TDZ) thisOf(frame);
		frame.stack.push(frame.cls.home);
	};
	HANDLERS[OP_SUPER_SET] = (frame, arg, consts) => {
		const s = frame.stack;
		const value = s.pop();
		superPut(frame, s.pop(), consts[arg >>> 1], value, arg & 1);
		s.push(value);
	};
	// `super[k] = v`: the home and the raw key were pushed before the right
	// side. V8 converts the key after the right side runs, then reads the
	// base, so both happen here. The sloppy form differs only in a failed
	// write being silent.
	HANDLERS[OP_SUPER_SET_DYN] = (frame) => {
		superPutDyn(frame, 1);
	};
	HANDLERS[OP_SUPER_SET_DYN_SLOPPY] = (frame) => {
		superPutDyn(frame, 0);
	};
	// `delete super.x` and `delete super[k]`, after a computed key evaluates.
	// V8 throws without checking `this` or reading the property.
	HANDLERS[OP_DELETE_SUPER] = () => {
		throw new ReferenceError("Unsupported reference to 'super'");
	};
	HANDLERS[OP_SUPER_GET] = (frame, arg, consts) => {
		if (frame.thisVal === THIS_TDZ) thisOf(frame);
		const key = consts[arg];
		frame.stack.push(
			Reflect.get(superBase(frame.cls.home, key, 1), key, frame.thisVal),
		);
	};
	// `super[k]`: SUPER_BASE checked `this` and pushed the home before the key
	// evaluated. The key converts to a property key before the base is read.
	HANDLERS[OP_SUPER_GET_DYN] = (frame) => {
		const s = frame.stack;
		const key = computedPropertyKey(s.pop());
		s.push(Reflect.get(superBase(s.pop(), key, 1), key, frame.thisVal));
	};
	// VM classes whose constructor is the default one and that have no
	// instance fields or private methods: 1 for a derived class, 2 for a base
	// class. V8 skips them in a class constructor's own super()
	// (FindNonDefaultConstructorOrConstruct), so one is never named in an
	// error, and a chain that ends at a base one never spreads the arguments.
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const DEFAULT_CTORS = new WeakMap();
	// IsConstructor with no side effect: a Proxy has [[Construct]] only when
	// its target does, and its trap answers without running the target.
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const isConstructor = (v) => {
		if (typeof v !== 'function') return false;
		try {
			new new Proxy(v, { construct: () => OBJECT_PROTO })();
			return true;
		} catch (e) {
			return false;
		}
	};
	// V8 skips default constructors only while its array iterator protector
	// holds: no array, Array.prototype or %ArrayIteratorPrototype% has had its
	// iterator replaced. The runtime checks the two intrinsics it can see, and
	// like the protector, once either changes the skip stays off.
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const ARRAY_ITER_PROTO = getPrototypeOf([][Symbol.iterator]());
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const ARRAY_VALUES = Array.prototype[Symbol.iterator];
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const ARRAY_NEXT = ARRAY_ITER_PROTO.next;
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	let skipDefaultCtors = true;
	// GetSuperConstructor of the class F, past the default derived
	// constructors V8 skips when `skip` is set.
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const superOf = (F, skip) => {
		let c = getPrototypeOf(F);
		if (
			skipDefaultCtors &&
			(getOwnDescriptor(Array.prototype, Symbol.iterator)?.value !==
				ARRAY_VALUES ||
				getOwnDescriptor(ARRAY_ITER_PROTO, 'next')?.value !== ARRAY_NEXT)
		)
			skipDefaultCtors = false;
		skip &&= skipDefaultCtors;
		while (skip && DEFAULT_CTORS.get(c) === 1) c = getPrototypeOf(c);
		return c;
	};
	// V8's TypeError for a super() target that is not a constructor. It names
	// the target by its own name, null when it has none, and the class or
	// arrow that runs the super() by its name, or `anonymous class`.
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const notSuperCtor = (c, by) => {
		let name = 'null';
		if (typeof c === 'function') {
			const d = getOwnDescriptor(c, 'name');
			if (d && typeof d.value === 'string' && d.value) name = d.value;
		} else if (c !== null) name = objectText(c);
		return new TypeError(
			'Super constructor ' +
				name +
				(by ? ' of ' + by : ' of anonymous class') +
				' is not a constructor',
		);
	};
	// Bind the instance a super() built as `this` for the constructor and its
	// arrows, then run the instance field initializers. V8 checks the binding
	// after the construct returns, so a second super() still runs the parent.
	// Pruned with SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const bindThis = (frame, o) => {
		const d = frame.cls.derived;
		if (d.t !== THIS_TDZ)
			throw new ReferenceError('Super constructor may only be called once');
		frame.thisVal = d.t = o;
		d.i(o);
		return o;
	};
	// super(...args) in `frame`, the constructor or an arrow inside it:
	// construct the superclass `c`, or the class's [[Prototype]] when the
	// compiler found none first, with the active new.target. Only the
	// constructor's own super() skips default constructors, as in V8.
	// Pruned with SUPER_CALL SUPER_CALL_APPLY SUPER_FIND
	const superCall = (frame, functions, args, c) => {
		const d = frame.cls.derived;
		if (c === undefined) {
			c = superOf(d.F, d.f === frame);
			if (!isConstructor(c))
				throw notSuperCtor(
					c,
					d.f === frame ? d.n : functions.find((x) => x.c === frame.def.c).n,
				);
		}
		return bindThis(frame, Reflect.construct(c, args, frame.cls.newTarget));
	};
	HANDLERS[OP_SUPER_CALL] = (frame, arg, consts, functions) => {
		const s = frame.stack;
		const args = new Array(arg);
		for (let i = arg - 1; i >= 0; i--) args[i] = s.pop();
		s.push(superCall(frame, functions, args));
	};
	// `super(...args)` with a spread argument: the arguments were gathered into
	// one array on the stack. SUPER_FIND may have found the target already.
	HANDLERS[OP_SUPER_CALL_APPLY] = (frame, arg, consts, functions) => {
		const c = frame.sc;
		frame.sc = undefined;
		frame.stack.push(superCall(frame, functions, frame.stack.pop(), c));
	};
	// The constructor's own `super(a, ...b)` once `b` has evaluated, before it
	// spreads: V8 finds the target first. A chain that ends at a default base
	// constructor builds the instance here without iterating `b` and jumps past
	// the spread and SUPER_CALL_APPLY; a target that is not a constructor
	// throws before the spread. Otherwise SUPER_CALL_APPLY takes the target.
	HANDLERS[OP_SUPER_FIND] = (frame, arg) => {
		const d = frame.cls.derived;
		const s = frame.stack;
		const c = superOf(d.F, true);
		if (skipDefaultCtors && DEFAULT_CTORS.get(c) === 2) {
			s.length -= 2;
			s.push(bindThis(frame, Reflect.construct(c, [], frame.cls.newTarget)));
			frame.pc = arg;
		} else if (!isConstructor(c)) throw notSuperCtor(c, d.n);
		else frame.sc = c;
	};
	// V8's text for a class heritage value in its TypeError: a function's
	// source text, an object's `#<Ctor>` or `[object Tag]`, else the value.
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN
	const heritageText = (v) => {
		if (typeof v === 'function') return Function.prototype.toString.call(v);
		return v !== null && typeof v === 'object' ? objectText(v) : String(v);
	};
	// A class heritage, checked as V8 does it, after every computed key and
	// before any static element: return [value, prototype parent] for
	// buildClass, or throw V8's TypeError for a value that is not a
	// constructor or null, or whose `prototype` is not an object or null. The
	// `prototype` read happens once.
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN
	const classHeritage = (v) => {
		let p = null;
		if (v !== null) {
			if (!isConstructor(v))
				throw new TypeError(
					'Class extends value ' +
						heritageText(v) +
						' is not a constructor or null',
				);
			p = v.prototype;
			if (p !== null && typeof p !== 'object' && typeof p !== 'function')
				throw new TypeError(
					'Class extends value does not have valid prototype property ' +
						String(p),
				);
		}
		return [v, p];
	};
	// The helpers buildClass reads. The BUILD_CLASS handlers pass them in, so
	// a chunk without a class ships none of them and names none.
	// Pruned with BUILD_CLASS BUILD_CLASS_DYN
	const classKit = () => {
		return [DEFAULT_CTORS, superOf, isConstructor, notSuperCtor, classHeritage];
	};
	HANDLERS[OP_RETURN] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
	) {
		return doReturn(frame, frame.stack.pop());
	};
	HANDLERS[OP_RETURN_UNDEF] = function (
		frame,
		arg,
		consts,
		functions,
		globals,
		createClosure,
		callValue,
		doReturn,
	) {
		return doReturn(frame, undefined);
	};

	HANDLERS[OP_ARR_EMPTY] = (frame) => {
		frame.stack.push([]);
	};
	HANDLERS[OP_ARR_APPEND] = (frame) => {
		const s = frame.stack;
		const v = s.pop();
		const arr = s[s.length - 1];
		Object.defineProperty(arr, arr.length, {
			value: v,
			writable: true,
			enumerable: true,
			configurable: true,
		});
	};
	HANDLERS[OP_ARR_SPREAD] = (frame, arg, consts) => {
		const s = frame.stack;
		const iterator = openIterator(frame, consts, s.pop());
		const arr = s[s.length - 1];
		const next = iterator.next;
		if (typeof next !== 'function') {
			// V8 words an uncallable next as the spread's iteration error, or
			// in a call's last argument as the callee not being a function.
			const site = frame.def.e?.(frame.pc - 1);
			if (site?.[1] > 7)
				throw new TypeError(
					(frame.def.e(frame.pc)?.[0] || callSite(next)) + ERROR_TAILS[0],
				);
			throw siteError(frame, consts, 1, next, 0);
		}
		for (let item; !(item = step(next, iterator)).done;)
			Object.defineProperty(arr, arr.length, {
				value: item.value,
				writable: true,
				enumerable: true,
				configurable: true,
			});
	};
	HANDLERS[OP_OBJ_EMPTY] = (frame) => {
		frame.stack.push({});
	};
	HANDLERS[OP_SET_FUNCTION_NAME] = (frame, kind) => {
		// The compiler emits this only for a newly created computed object
		// method/accessor or anonymous function/arrow literal. [obj,key,fn]
		// remains on the stack, with the key converted to a native PropertyKey
		// exactly once before OBJ_SET_DYN/OBJ_DEFINE_*_DYN consumes it.
		const stack = frame.stack;
		const functionValue = stack[stack.length - 1];
		const keyIndex = stack.length - 2;
		const propertyKey = computedPropertyKey(stack[keyIndex]);
		stack[keyIndex] = propertyKey;
		setComputedFunctionName(functionValue, propertyKey, kind);
	};
	HANDLERS[OP_TO_PROPERTY_KEY] = (frame) => {
		// ComputedPropertyName runs ToPropertyKey as soon as the key expression
		// evaluates, before the property value or the next class element key.
		const stack = frame.stack;
		stack[stack.length - 1] = computedPropertyKey(stack[stack.length - 1]);
	};
	// An object literal's own property. The literal is unreachable until it
	// completes, so while its prototype is still Object.prototype and no object
	// on that chain has the key, plain assignment creates the same writable,
	// enumerable, configurable data property defineProperty would, and runs no
	// setter. Any other case defines it.
	HANDLERS[OP_OBJ_SET] = (frame, arg, consts) => {
		const s = frame.stack;
		const v = s.pop();
		const obj = s[s.length - 1];
		const key = consts[arg];
		if (key === '__proto__') {
			if (v === null || typeof v === 'object' || typeof v === 'function') {
				Object.setPrototypeOf(obj, v);
			}
		} else if (getPrototypeOf(obj) === OBJECT_PROTO && !(key in obj)) {
			obj[key] = v;
		} else {
			Object.defineProperty(obj, key, {
				value: v,
				writable: true,
				enumerable: true,
				configurable: true,
			});
		}
	};
	// An object literal whose keys are all static and none is `__proto__`,
	// with its values on the stack in source order. Its first run builds a
	// template object with the keys in first-seen order, each defined the way
	// OBJ_SET defines it. Each run copies the template with a spread, which
	// defines own data properties and runs no setter, then writes the values
	// in order over those own properties, so a repeated key keeps its last
	// value at its first position, as in the literal. The values are all
	// evaluated before the object exists; nothing can observe the difference,
	// since no expression can reach the object until the literal completes.
	HANDLERS[OP_OBJ_LITERAL] = (frame, arg, consts) => {
		const s = frame.stack;
		const entry = consts[arg];
		const keys = entry.keys;
		let template = entry.template;
		if (template === null) {
			template = {};
			for (let i = 0; i < keys.length; i++) {
				const key = keys[i];
				if (!(key in template)) template[key] = undefined;
				else if (getOwnDescriptor(template, key) === undefined)
					Object.defineProperty(template, key, {
						value: undefined,
						writable: true,
						enumerable: true,
						configurable: true,
					});
			}
			entry.template = template;
		}
		const obj = { ...template };
		const base = s.length - keys.length;
		for (let i = 0; i < keys.length; i++) obj[keys[i]] = s[base + i];
		s.length = base;
		s.push(obj);
	};
	// An object pattern's RequireObjectCoercible, before any key evaluates. The
	// operand is a constant index times 4 plus a form: 0 is "Cannot destructure
	// <text> as it is <v>.", 1 puts V8's fallback name for the value after the
	// text, and 2 is "Cannot read properties of <v><text>".
	HANDLERS[OP_REQUIRE_OBJECT] = (frame, arg, consts) => {
		const v = frame.stack[frame.stack.length - 1];
		if (v != null) return;
		const text = consts[arg >> 2];
		throw new TypeError(
			(arg & 3) > 1
				? 'Cannot read properties of ' + v + text
				: 'Cannot destructure ' +
						text +
						(arg & 3 ? "'" + callSite(v) + "'" : '') +
						' as it is ' +
						v +
						'.',
		);
	};
	// AddDisposableResource for a `using` (arg 0) or `await using` (arg 1)
	// binding. The stack holds the scope's resource list and the value; the
	// value stays for the binding. GetDisposeMethod reads the method now, and an
	// `await using` falls back to Symbol.dispose, wrapped so it returns a promise
	// for undefined. null and undefined add nothing to a `using` list, and a
	// methodless entry to an `await using` one, which still awaits.
	HANDLERS[OP_USING_ADD] = (frame, arg) => {
		const s = frame.stack;
		const v = s.pop();
		const list = s.pop();
		s.push(v);
		let m;
		if (v == null) {
			if (!arg) return;
		} else {
			if (typeof v !== 'object' && typeof v !== 'function')
				throw new TypeError('An object is expected with `using` declarations');
			if (arg) {
				m = v[Symbol.asyncDispose];
				if (m == null) {
					const sync = v[Symbol.dispose];
					if (typeof sync !== 'function')
						throw new TypeError('Symbol(Symbol.dispose) is not a function');
					m = () => {
						try {
							nativeReflectApply(sync, v, []);
						} catch (e) {
							return Promise.reject(e);
						}
						return Promise.resolve();
					};
				} else if (typeof m !== 'function')
					throw new TypeError('Symbol(Symbol.asyncDispose) is not a function');
			} else {
				m = v[Symbol.dispose];
				if (typeof m !== 'function')
					throw new TypeError('Symbol(Symbol.dispose) is not a function');
			}
		}
		list[list.length] = { v, m, a: arg };
	};
	// DisposeResources over the resource list on top of the stack, from a
	// finally body, so the pending completion record is the scope's own. The
	// state rides on the list across the awaits: whether the completion throws
	// and with what, and DisposeResources' needsAwait and hasAwaited. DISPOSE
	// pushes true when the spec awaits, leaving the value on the state for
	// DISPOSE 2 to push, and false when the list is empty; it throws the
	// combined error when a disposal threw. DISPOSE 1 first folds in the
	// rejection under the list, from an awaited disposal.
	HANDLERS[OP_DISPOSE] = (frame, arg) => {
		const s = frame.stack;
		const list = s.pop();
		let st = list.s;
		if (arg === 2) {
			s.push(st.p);
			return;
		}
		if (!st) {
			const c = frame.completions[frame.completions.length - 1];
			st = list.s = {
				t: c.kind === DONE_THROW,
				e: c.value,
				n: false,
				h: false,
				o: false,
				p: undefined,
			};
		}
		const fold = (e) => {
			st.e = st.t
				? new SuppressedError(
						e,
						st.e,
						'An error was suppressed during disposal',
					)
				: e;
			st.t = st.o = true;
		};
		if (arg === 1) fold(s.pop());
		const wait = (p) => {
			st.p = p;
			s.push(true);
		};
		while (list.length) {
			const r = list[list.length - 1];
			if (!r.a && st.n && !st.h) {
				st.n = false;
				return wait(undefined);
			}
			list.length--;
			if (r.m === undefined) {
				st.n = true;
				continue;
			}
			let result;
			try {
				result = nativeReflectApply(r.m, r.v, []);
			} catch (e) {
				fold(e);
				continue;
			}
			if (r.a) {
				st.h = true;
				return wait(result);
			}
		}
		if (st.n && !st.h) {
			st.n = false;
			return wait(undefined);
		}
		if (st.o) throw st.e;
		s.push(false);
	};
	HANDLERS[OP_OBJ_SET_DYN] = (frame) => {
		const s = frame.stack;
		const v = s.pop();
		const key = s.pop();
		const obj = s[s.length - 1];
		if (getPrototypeOf(obj) === OBJECT_PROTO && !(key in obj)) obj[key] = v;
		else
			Object.defineProperty(obj, key, {
				value: v,
				writable: true,
				enumerable: true,
				configurable: true,
			});
	};
	// Define an accessor. A get then a set on the same configurable key merge
	// into one get/set accessor, so `{ get x() {}, set x(v) {} }` composes.
	HANDLERS[OP_OBJ_DEFINE_GETTER] = (frame, arg, consts) => {
		const s = frame.stack;
		const getter = s.pop();
		const obj = s[s.length - 1];
		Object.defineProperty(obj, consts[arg], {
			get: getter,
			enumerable: true,
			configurable: true,
		});
	};
	HANDLERS[OP_OBJ_DEFINE_SETTER] = (frame, arg, consts) => {
		const s = frame.stack;
		const setter = s.pop();
		const obj = s[s.length - 1];
		Object.defineProperty(obj, consts[arg], {
			set: setter,
			enumerable: true,
			configurable: true,
		});
	};
	// A getter or setter with a computed key: the key was evaluated and pushed
	// before the accessor function. Defining get then set (or the reverse) on the
	// same configurable key merges into one accessor, the same as the static ops.
	HANDLERS[OP_OBJ_DEFINE_GETTER_DYN] = (frame) => {
		const s = frame.stack;
		const getter = s.pop();
		const key = s.pop();
		const obj = s[s.length - 1];
		Object.defineProperty(obj, key, {
			get: getter,
			enumerable: true,
			configurable: true,
		});
	};
	HANDLERS[OP_OBJ_DEFINE_SETTER_DYN] = (frame) => {
		const s = frame.stack;
		const setter = s.pop();
		const key = s.pop();
		const obj = s[s.length - 1];
		Object.defineProperty(obj, key, {
			set: setter,
			enumerable: true,
			configurable: true,
		});
	};
	HANDLERS[OP_OBJ_SPREAD] = (frame) => {
		const s = frame.stack;
		const source = s.pop();
		const obj = s[s.length - 1];
		if (source == null) return;
		for (const key of Reflect.ownKeys(Object(source))) {
			const desc = Object.getOwnPropertyDescriptor(source, key);
			if (desc && desc.enumerable) {
				Object.defineProperty(obj, key, {
					value: source[key],
					writable: true,
					enumerable: true,
					configurable: true,
				});
			}
		}
	};
	// Iterator records cache the next method once, as GetIterator does. Their
	// close method implements IteratorClose: GetMethod(iterator, "return"),
	// its call and the object check, whose errors a pending throw replaces.
	// `done` is the record's [[Done]]; destructuring sets it while a step is
	// pending and once the iterator finishes, and a done record is not closed.
	HANDLERS[OP_GET_ITERATOR] = (frame, arg, consts) => {
		const iterator = openIterator(frame, consts, frame.stack.pop());
		const next = iterator.next;
		frame.stack.push({
			done: false,
			nextStep: () => step(next, iterator),
			close(originalError, isThrow) {
				if (this.done) return;
				try {
					const method = iterator.return;
					if (method != null) step(method, iterator);
				} catch (error) {
					if (!isThrow) throw error;
				}
			},
		});
	};
	// The iterator protocol checks, shared by the sync helpers above,
	// for-await-of and yield*. Each goes with the parts that use it.
	// Pruned with ARR_SPREAD GET_ITERATOR YIELD_STAR GET_ASYNC_ITERATOR
	const isObject = (v) =>
		v !== null && (typeof v === 'object' || typeof v === 'function');
	// Pruned with ARR_SPREAD GET_ITERATOR YIELD_STAR GET_ASYNC_ITERATOR
	const resultError = (v) =>
		new TypeError('Iterator result ' + String(v) + ' is not an object');
	// Pruned with YIELD_STAR GET_ASYNC_ITERATOR
	const NO_THROW_METHOD = "The iterator does not provide a 'throw' method.";
	// Pruned with ARR_SPREAD GET_ITERATOR YIELD_STAR GET_ASYNC_ITERATOR
	const notCallable = (v) => new TypeError(callSite(v) + ' is not a function');
	// GetMethod: undefined for null or undefined, a TypeError when not callable.
	// Pruned with YIELD_STAR GET_ASYNC_ITERATOR
	const getMethod = (obj, key) => {
		const method = obj[key];
		if (method == null) return undefined;
		if (typeof method !== 'function') throw notCallable(method);
		return method;
	};
	// Await(value): PromiseResolve, which throws at once for a promise whose
	// `constructor` getter throws, then a reaction a tick later. Only the
	// async generator driver awaits this way.
	// Pruned with ASYNC_GENERATOR
	const awaitValue = (value, onFulfilled, onRejected) => {
		let promise;
		try {
			promise = Promise.resolve(value);
		} catch (error) {
			onRejected(error);
			return;
		}
		promise.then(onFulfilled, onRejected);
	};
	// CreateAsyncFromSyncIterator: the %AsyncFromSyncIteratorPrototype% methods
	// over a sync iterator and its next method. Each result's value is awaited
	// before the promise settles. A rejected value from next() or throw() that
	// is not done closes the sync iterator (AsyncFromSyncIteratorContinuation's
	// closeOnRejection); return() leaves it be. A method called with no
	// argument calls the sync method with none, as the spec's "if present" does.
	// This and asyncIteratorRecord go with for-await-of and an async
	// generator's yield*.
	// Pruned with GET_ASYNC_ITERATOR ASYNC_GENERATOR+YIELD_STAR
	const asyncFromSync = (sync, syncNext) => {
		// IteratorClose with a throw completion: the pending error wins.
		const closeOnThrow = () => {
			try {
				const method = sync.return;
				if (method != null) nativeReflectApply(method, sync, []);
			} catch (_) {}
		};
		const continuation = (result, closeOnRejection) => {
			let done;
			let wrapper;
			try {
				done = !!result.done;
				const value = result.value;
				try {
					wrapper = Promise.resolve(value);
				} catch (error) {
					if (!done && closeOnRejection) closeOnThrow();
					throw error;
				}
			} catch (error) {
				return Promise.reject(error);
			}
			return wrapper.then(
				(value) => ({ value, done }),
				done || !closeOnRejection
					? undefined
					: (error) => {
							closeOnThrow();
							throw error;
						},
			);
		};
		const call = (method, args, value) => {
			const result = nativeReflectApply(
				method,
				sync,
				args.length ? [value] : [],
			);
			if (!isObject(result)) throw resultError(result);
			return result;
		};
		return {
			next(value) {
				let result;
				try {
					result = call(syncNext, arguments, value);
				} catch (error) {
					return Promise.reject(error);
				}
				return continuation(result, true);
			},
			return(value) {
				let result;
				try {
					const method = getMethod(sync, 'return');
					if (method === undefined)
						return Promise.resolve({ value, done: true });
					result = call(method, arguments, value);
				} catch (error) {
					return Promise.reject(error);
				}
				return continuation(result, false);
			},
			throw(value) {
				let result;
				try {
					const method = getMethod(sync, 'throw');
					if (method === undefined) {
						// Close with a normal completion, whose errors propagate,
						// then reject for the missing method.
						const closer = getMethod(sync, 'return');
						if (closer !== undefined) call(closer, [], undefined);
						throw new TypeError(NO_THROW_METHOD);
					}
					result = call(method, arguments, value);
				} catch (error) {
					return Promise.reject(error);
				}
				return continuation(result, true);
			},
		};
	};
	// GetIterator(value, async): the async iterator and its next method, read
	// once, or a sync iterator wrapped as async-from-sync. A missing or
	// uncallable method throws V8's message for the opcode site.
	// Pruned with GET_ASYNC_ITERATOR ASYNC_GENERATOR+YIELD_STAR
	const asyncIteratorRecord = (frame, consts, value) => {
		const method = value[Symbol.asyncIterator];
		if (method == null) {
			const sync = nativeReflectApply(
				callee(frame, consts, 1, value[Symbol.iterator]),
				value,
				[],
			);
			if (!isObject(sync))
				throw new TypeError(
					'Result of the Symbol.iterator method is not an object',
				);
			const iterator = asyncFromSync(sync, sync.next);
			return { iterator, next: iterator.next };
		}
		const iterator = nativeReflectApply(
			callee(frame, consts, 1, method),
			value,
			[],
		);
		if (!isObject(iterator))
			throw new TypeError(
				'Result of the Symbol.asyncIterator method is not an object',
			);
		return { iterator, next: iterator.next };
	};
	// The for-await-of iterator record. The compiled loop awaits `next()`,
	// passes each result through `check`, and on an abrupt exit reads the
	// `return` getter (GetMethod) and awaits its call, as AsyncIteratorClose.
	HANDLERS[OP_GET_ASYNC_ITERATOR] = (frame, arg, consts) => {
		const obj = frame.stack.pop();
		if (obj == null)
			throw new TypeError(
				'Cannot read properties of ' +
					String(obj) +
					" (reading 'Symbol(Symbol.asyncIterator)')",
			);
		const { iterator, next } = asyncIteratorRecord(frame, consts, obj);
		frame.stack.push({
			next() {
				if (typeof next !== 'function') throw notCallable(next);
				return nativeReflectApply(next, iterator, []);
			},
			check(result) {
				if (!isObject(result)) throw resultError(result);
				return result;
			},
			get return() {
				const method = getMethod(iterator, 'return');
				return method && (() => nativeReflectApply(method, iterator, []));
			},
		});
	};
	// Array destructuring steps. The iterator wrapper (from GET_ITERATOR) stays
	// on the stack so later elements keep pulling from it; the value, or the
	// remaining values as an array, is pushed above it. A step runs only while
	// the record is not done and marks it done until `next`, `done` and, when
	// `read` is set, `value` succeed, so an iterator that finished or threw is
	// neither stepped again nor closed. It returns the value, or the record
	// itself once the iterator is done. An iterator handler over the pattern
	// closes it on an abrupt completion.
	// Pruned with ITER_NEXT_PUSH ITER_REST_PUSH ITER_SKIP
	const iterStep = (record, read) => {
		if (record.done) return record;
		record.done = true;
		const item = record.nextStep();
		if (item.done) return record;
		const value = read && item.value;
		record.done = false;
		return value;
	};
	HANDLERS[OP_ITER_NEXT_PUSH] = (frame) => {
		const s = frame.stack;
		const record = s[s.length - 1];
		const value = iterStep(record, 1);
		s.push(value === record ? undefined : value);
	};
	// An elision steps without reading the result's value.
	HANDLERS[OP_ITER_SKIP] = (frame) => {
		iterStep(frame.stack[frame.stack.length - 1], 0);
	};
	HANDLERS[OP_ITER_REST_PUSH] = (frame) => {
		const s = frame.stack;
		const record = s[s.length - 1];
		const rest = [];
		for (let value; (value = iterStep(record, 1)) !== record;) rest.push(value);
		s.push(rest);
	};
	// The end of an array pattern: drop its iterator handler and record, and
	// close an iterator the pattern did not finish, letting a close error out.
	HANDLERS[OP_ITER_CLOSE] = (frame) => {
		frame.handlers.pop();
		frame.stack.pop().close();
	};
	// Object rest: a new object with the source's own enumerable keys minus the
	// ones already bound. OBJ_REST reads the excluded names from a JSON const;
	// OBJ_REST_DYN reads them from an array on the stack (computed keys).
	HANDLERS[OP_OBJ_REST] = (frame, arg, consts) => {
		const s = frame.stack;
		const source = Object(s.pop());
		const excluded = JSON.parse(consts[arg]);
		const rest = {};
		for (const key of Object.keys(source))
			if (excluded.indexOf(key) < 0) rest[key] = source[key];
		s.push(rest);
	};
	HANDLERS[OP_OBJ_REST_DYN] = (frame) => {
		const s = frame.stack;
		const excluded = s
			.pop()
			.map((key) => (typeof key === 'symbol' ? key : String(key)));
		const source = Object(s.pop());
		const rest = {};
		for (const key of Object.keys(source))
			if (excluded.indexOf(key) < 0) rest[key] = source[key];
		s.push(rest);
	};
	HANDLERS[OP_FOR_ITER] = (frame, target) => {
		const iterator = frame.stack.pop();
		const item = iterator.nextStep();
		if (item.done) {
			frame.pc = target;
		} else {
			frame.stack.push(item.value);
		}
	};
	HANDLERS[OP_FOR_IN_KEYS] = (frame) => {
		const value = frame.stack.pop();
		frame.stack.push(
			(function* () {
				for (const key in value) {
					yield key;
				}
			})(),
		);
	};

	// Build a runnable VM over a decoded program, and return its entry function.
	// Calling the returned function runs the main function and returns its
	// completion value. The program shape is
	// { version, layout, consts, functions, mainIndex }, where layout is
	// { version, tableSize, ops }, ops maps a per-build opcode byte to
	// [stableIndex, arity].
	// JSON.parse gives the program objects Object.prototype, so a page that
	// defines Object.prototype.a would make every function def read as async.
	// Drop the prototype of each parsed object once, so an absent flag reads
	// undefined whatever the page added.
	function detachPrototypes(value) {
		if (value === null || typeof value !== 'object') return;
		if (Array.isArray(value)) {
			for (let i = 0; i < value.length; i++) detachPrototypes(value[i]);
			return;
		}
		Object.setPrototypeOf(value, null);
		for (const key in value) detachPrototypes(value[key]);
	}

	function createRuntime(program, options) {
		// Reverse the sealed constant pool before anything reads program.k, so
		// detachPrototypes and decodeConst run on the decoded values exactly as
		// they did before sealing. A program with no `kz` (an empty pool, or a
		// test program passed in plaintext) is left alone.
		// Pruned with CONST_ENC
		if (program.kz) program.k = decryptPool(program.K, program.kz);
		// Copy the options to a prototype-free object for the same reason; a
		// spread reads own properties only.
		const opts = { __proto__: null, ...options };
		detachPrototypes(program);
		let globals = globalThis;
		// The native module wrapper supplies these: `meta` is import.meta,
		// `exports` is the object local exports are written to, and `loadImport`
		// is the native dynamic import. Absent for a plain chunk.
		const moduleCtx = {
			meta: opts.meta,
			exports: opts.exports,
			exportSlot: null,
			loadImport: opts.import,
			env: null,
			// A module's free-name accessors, read and write, by constant
			// index, made where the global object lookup missed.
			free: [[], []],
		};
		const consts = program.k.map(decodeConst);
		// The wrapper passes the accessor table as an array and reads exports by
		// slot, so it never spells a name; `g` and `x` give each position's name
		// as a constant index.
		// Pruned with CLASSIC
		if (opts.env) {
			const env = Object.create(null);
			const names = program.g || [];
			for (let i = 0; i < names.length; i++) {
				env[consts[names[i]]] = opts.env[i];
			}
			moduleCtx.env = env;
		}
		// A module's imported bindings: getters from the wrapper, named by `i`,
		// overlaid read-only on the global object. An ordinary prototype chain
		// would copy a free global assignment onto the wrapper rather than write
		// back to globalThis, so the overlay proxies the real global object.
		// Pruned with IMPORTS
		if (opts.imports) {
			const bindings = Object.create(null);
			const names = program.i || [];
			for (let i = 0; i < names.length; i++) {
				Object.defineProperty(bindings, consts[names[i]], {
					get: opts.imports[i],
					// V8 reports an import binding write as a const one.
					set: () => {
						throw new TypeError('Assignment to constant variable.');
					},
				});
			}
			globals = new Proxy(globalThis, {
				get: (target, key) =>
					Object.hasOwn(bindings, key)
						? bindings[key]
						: Reflect.get(target, key, target),
				set: (target, key, value) =>
					Object.hasOwn(bindings, key)
						? ((bindings[key] = value), true)
						: Reflect.set(target, key, value, target),
				has: (target, key) =>
					Object.hasOwn(bindings, key) || Reflect.has(target, key),
			});
		}
		// Pruned with EXPORTS
		if (program.x) {
			const slots = Object.create(null);
			for (let i = 0; i < program.x.length; i++) {
				slots[consts[program.x[i]]] = i;
			}
			moduleCtx.exportSlot = slots;
		}
		// Each function's code ships as base64 of unsigned LEB128 varints. Unpack
		// it once here to a number array so the dispatch loop reads numbers. The
		// accumulator is arithmetic, not 32-bit bitwise, so an operand up to 2^53
		// decodes exactly.
		const functions = program.f;
		const unpack = (text) => {
			const bin = atob(text);
			const out = [];
			for (let i = 0; i < bin.length;) {
				let val = 0;
				let mul = 1;
				let byte;
				do {
					byte = bin.charCodeAt(i++);
					val += (byte & 0x7f) * mul;
					mul *= 128;
				} while (byte & 0x80);
				out.push(val);
			}
			return out;
		};
		// A packed array of `n` undefineds, the slots a scope of more than
		// eight starts as a copy of. An empty array grew its backing store on
		// the first write, once per call.
		const slotTemplate = (n) => {
			const t = [];
			for (let i = 0; i < (n | 0); i++) t.push(undefined);
			return t;
		};
		for (let i = 0; i < functions.length; i++) {
			const d = functions[i];
			const code = unpack(d.c);
			// Every def gets the same keys in the same order. The program leaves
			// default fields out, so the parsed defs came in dozens of shapes
			// and each def.x read on the call path was a megamorphic lookup.
			functions[i] = {
				// An Int32Array reads faster than a number array in the dispatch
				// loop. An operand past 2^31 keeps the array, which holds it
				// exactly.
				c: code.every((v) => v <= 0x7fffffff) ? Int32Array.from(code) : code,
				e: d.e,
				n: d.n,
				a: d.a,
				r: d.r,
				g: d.g,
				p: d.p,
				s: d.s,
				m: d.m,
				t: d.t,
				d: d.d,
				k: d.k | 0,
				q: d.q === 1,
				z: d.k > 8 ? slotTemplate(d.k) : undefined,
				// The call sites' callee cache, made on the first call.
				y: undefined,
			};
		}
		// The layout is a single number, the hashed seed. Rebuild the per-build
		// byte assignment from it with the same mulberry32 and Fisher-Yates the
		// compiler used, so the ops map (one entry per opcode) never ships. ARITY
		// holds each opcode's operand count by stable index (the OP_NAMES order
		// the OP_* enum mirrors); a Rust test checks it against opcodes.rs.
		const seedHash = program.l;

		const tableSize = 256;
		const arityByByte = new Array(tableSize).fill(0);
		const handlers = new Array(tableSize);
		const trap = () => {
			throw fatal('illegal instruction (trap slot)');
		};
		for (let b = 0; b < tableSize; b++) handlers[b] = trap;
		const slots = [];
		for (let k = 0; k < tableSize; k++) slots[k] = k;
		let rngState = seedHash | 0;
		const nextRand = () => {
			rngState = (rngState + 0x6d2b79f5) | 0;
			let t = Math.imul(rngState ^ (rngState >>> 15), 1 | rngState);
			t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
			return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
		};
		for (let i = tableSize - 1; i >= 1; i--) {
			const j = Math.floor(nextRand() * (i + 1));
			const tmp = slots[i];
			slots[i] = slots[j];
			slots[j] = tmp;
		}
		const ARITY =
			'0000000100000111111111111111111111111111000000000000000000000000000001010101111111111100010000001001110010000011001101010101011111110000000001000101011100001110001111';
		for (let idx = 0; idx < ARITY.length; idx++) {
			const byte = slots[idx];
			const handler = HANDLERS[idx];
			if (handler) handlers[byte] = handler;
			arityByByte[byte] = ARITY.charCodeAt(idx) - 48;
		}
		// The opcodes runFrame executes inline, by stable index, in the order of
		// its switch cases. Inlining the few that make up most of the executed
		// instructions keeps them off the handler table's indirect call. A byte
		// whose handler this chunk pruned stays a trap: it gets no inline case.
		const INLINE = [
			OP_LOAD_SLOT,
			OP_STORE_SLOT,
			OP_INIT_SLOT,
			OP_DECLARE_SLOT,
			OP_BIND_PARAM,
			OP_PUSH_CONST,
			OP_PUSH_UNDEF,
			OP_PUSH_NULL,
			OP_PUSH_TRUE,
			OP_PUSH_FALSE,
			OP_PUSH_THIS,
			OP_POP,
			OP_DUP,
			OP_GET_PROP,
			OP_GET_PROP_DYN,
			OP_SET_PROP,
			OP_SET_PROP_DYN,
			OP_ADD,
			OP_SUB,
			OP_MUL,
			OP_DIV,
			OP_MOD,
			OP_LT,
			OP_GT,
			OP_SEQ,
			OP_SNEQ,
			OP_BAND,
			OP_BOR,
			OP_BXOR,
			OP_SHL,
			OP_SHR,
			OP_USHR,
			OP_NOT,
			OP_JMP,
			OP_JMP_IF_FALSE,
			OP_JMP_IF_TRUE,
			OP_ENTER_SCOPE,
			OP_EXIT_SCOPE,
		];
		// One lookup per instruction: the inline case number shifted left two,
		// over the operand count (0 or 1) in the low bits.
		// Superinstructions, made here at load and never shipped. Where one of
		// these pairs runs in sequence, the first instruction's opcode word is
		// rewritten to an internal opcode past the byte table that runs both
		// and skips the second. The second keeps its own words, so a jump to
		// it still runs it alone: jump targets, handler offsets and the
		// error site table stay valid. The cases follow the INLINE ones,
		// in this order, and must stay copies of the handlers they fuse.
		const FUSED = [
			[OP_LOAD_SLOT, OP_LOAD_SLOT],
			[OP_LOAD_SLOT, OP_PUSH_CONST],
			[OP_LOAD_SLOT, OP_GET_PROP],
			[OP_STORE_SLOT, OP_POP],
			[OP_DUP, OP_GET_PROP],
			[OP_PUSH_CONST, OP_ADD],
			[OP_LT, OP_JMP_IF_FALSE],
			[OP_SEQ, OP_JMP_IF_FALSE],
			[OP_GT, OP_JMP_IF_FALSE],
			[OP_SNEQ, OP_JMP_IF_FALSE],
		];
		// A PUSH_CONST whose constant is not a regular expression needs no
		// fresh copy, so it gets its own internal opcode after the pairs.
		const PLAIN_CONST = tableSize + FUSED.length;
		// Pairs whose second instruction is a call or return, and NOT before
		// JMP_IF_FALSE. Their cases come after the CALLS cases, and the first
		// two run their LOAD_SLOT and fall into the case of the instruction
		// after it. Their internal opcodes follow PLAIN_CONST.
		const FUSED_TAIL = [
			[OP_LOAD_SLOT, OP_CALL],
			[OP_LOAD_SLOT, OP_RETURN],
			[OP_NOT, OP_JMP_IF_FALSE],
		];
		const infoByByte = new Uint16Array(PLAIN_CONST + 1 + FUSED_TAIL.length);
		for (let b = 0; b < tableSize; b++) infoByByte[b] = arityByByte[b];
		for (let i = 0; i < INLINE.length; i++)
			if (HANDLERS[INLINE[i]]) infoByByte[slots[INLINE[i]]] |= (i + 1) << 2;
		const fuseByPair = new Map();
		for (let i = 0; i < FUSED.length; i++) {
			const first = FUSED[i][0];
			const second = FUSED[i][1];
			if (!HANDLERS[first] || !HANDLERS[second]) continue;
			fuseByPair.set(slots[first] * tableSize + slots[second], tableSize + i);
			infoByByte[tableSize + i] =
				((INLINE.length + 1 + i) << 2) | arityByByte[slots[first]];
		}
		infoByByte[PLAIN_CONST] = ((INLINE.length + FUSED.length + 1) << 2) | 1;
		// The call and return opcodes run inline as well, numbered after the
		// plain constant. A call through the handler table cost a dispatch, a
		// ten-argument call and the frame.pc round trip on top of the call
		// itself, and Emscripten glue makes about one VM call per ten
		// instructions.
		const CALLS = [OP_RETURN, OP_RETURN_UNDEF, OP_CALL, OP_CALL_METHOD];
		for (let i = 0; i < CALLS.length; i++)
			if (HANDLERS[CALLS[i]])
				infoByByte[slots[CALLS[i]]] |=
					(INLINE.length + FUSED.length + 2 + i) << 2;
		for (let i = 0; i < FUSED_TAIL.length; i++) {
			const [first, second] = FUSED_TAIL[i];
			if (!HANDLERS[first] || !HANDLERS[second]) continue;
			fuseByPair.set(
				slots[first] * tableSize + slots[second],
				PLAIN_CONST + 1 + i,
			);
			infoByByte[PLAIN_CONST + 1 + i] =
				((INLINE.length + FUSED.length + 2 + CALLS.length + i) << 2) |
				arityByByte[slots[first]];
		}
		// LOAD_GLOBAL runs inline after the FUSED_TAIL cases.
		if (HANDLERS[OP_LOAD_GLOBAL])
			infoByByte[slots[OP_LOAD_GLOBAL]] |=
				(INLINE.length + FUSED.length + 2 + CALLS.length + FUSED_TAIL.length) <<
				2;
		// The LATE opcodes follow LOAD_GLOBAL. The case number has six bits, and
		// INC takes the last one, 63.
		const LATE = [
			OP_GTE,
			OP_LTE,
			OP_JMP_IF_FALSY_KEEP,
			OP_JMP_IF_TRUTHY_KEEP,
			OP_PUSH_HANDLER,
			OP_INC,
		];
		for (let i = 0; i < LATE.length; i++)
			if (HANDLERS[LATE[i]])
				infoByByte[slots[LATE[i]]] |=
					(INLINE.length +
						FUSED.length +
						3 +
						CALLS.length +
						FUSED_TAIL.length +
						i) <<
					2;
		const pushConst = slots[OP_PUSH_CONST];
		const plainConst = (code, at) =>
			code[at] !== pushConst || !(consts[code[at + 1]] instanceof NativeRegExp);
		// Each opcode word then becomes `byte << 8 | info`, so the dispatch
		// loop reads the operand count and the inline case from the word it
		// already loaded instead of a second table. Operand words are left
		// as they are.
		// --vm-harden: the compiler masked each operand's low 6 bits with the
		// per-build mask `o`. Reverse it once here, while the bytes are still
		// raw opcodes, before the pack loop reads an operand (plainConst looks
		// at the next op's const index), so the dispatch loop never sees the
		// mask. arityByByte gives each opcode's operand count.
		if (program.o) {
			const mask = program.o;
			for (const d of functions) {
				const code = d.c;
				for (let p = 0; p < code.length;) {
					const n = arityByByte[code[p]];
					if (n) code[p + 1] ^= mask;
					p += 1 + n;
				}
			}
		}
		for (const d of functions) {
			const code = d.c;
			for (let p = 0; p < code.length;) {
				let op = code[p];
				const q = p + 1 + (infoByByte[op] & 3);
				const fused =
					q < code.length
						? fuseByPair.get(op * tableSize + code[q])
						: undefined;
				if (fused !== undefined && plainConst(code, p) && plainConst(code, q))
					op = fused;
				else if (op === pushConst && plainConst(code, p)) op = PLAIN_CONST;
				code[p] = (op << 8) | infoByByte[op];
				p = q;
			}
		}
		// A function's error sites ship as 5-bit digit varints, one per
		// SITE_OPS opcode in code order (see program.rs): 0 for a site whose
		// label is derived from the code, 1 for the typed fallback, else 2
		// plus the rank of its label in program.L times 2, plus 1 when a
		// message tail follows. The function's first error maps them to code
		// offsets; a site past the end of the string is derived.
		// Pruned with SITES
		const SITE_OPS = [
			OP_CALL,
			OP_CALL_METHOD,
			OP_CALL_APPLY,
			OP_CALL_METHOD_APPLY,
			OP_NEW,
			OP_NEW_APPLY,
			OP_GET_ITERATOR,
			OP_GET_ASYNC_ITERATOR,
			OP_YIELD_STAR,
			OP_ARR_SPREAD,
			OP_SUPER_CALL_APPLY,
		];
		// Pruned with SITES
		const siteByte = new Uint8Array(tableSize);
		// Pruned with SITES
		for (const op of SITE_OPS) siteByte[slots[op]] = 1;
		// A site with no entry gets its label from the walk, or none when
		// the program derives no label, so its walk would find none.
		let derive = () => {};
		// Pruned with DERIVE
		const opOfByte = [];
		// Pruned with DERIVE
		for (let k = 0; k < tableSize; k++) opOfByte[slots[k]] = k;
		// Pruned with DERIVE
		derive = makeDeriver(functions, consts, program.N || '', (w) => {
			const b = w >> 8;
			return b < tableSize
				? opOfByte[b]
				: b < PLAIN_CONST
					? FUSED[b - tableSize][0]
					: b > PLAIN_CONST
						? FUSED_TAIL[b - PLAIN_CONST - 1][0]
						: OP_PUSH_CONST;
		});
		functions.forEach((d, f) => {
			const packed = d.e || '';
			let byPc;
			// A program whose functions ship no entries finds every label by
			// the walk, so it decodes none.
			d.e = (pc) => {
				// Pruned with SITES
				if (!byPc) {
					byPc = new Map();
					const v = [];
					for (let i = 0, val = 0, mul = 1, c; i < packed.length;) {
						c = packed.charCodeAt(i++);
						c -= c > 92 ? 36 : 35;
						val += (c & 31) * mul;
						mul *= 32;
						if (c < 32) {
							v.push(val);
							val = 0;
							mul = 1;
						}
					}
					const code = d.c;
					for (let p = 0, n = 0, w; n < v.length; p += 1 + (w & 3)) {
						w = code[p];
						if (!siteByte[w >> 8]) continue;
						const x = v[n++];
						if (x)
							byPc.set(
								p,
								x > 1 && [program.L[(x - 2) >> 1], x & 1 ? v[n++] : 0],
							);
					}
				}
				const site = byPc?.get(pc);
				return site === undefined ? derive(f, pc) : site || undefined;
			};
		});

		// The class fields are positional, not an options object, so a call
		// allocates the frame and nothing else.
		// A function scope's slots, already at full size. Up to eight come from
		// an array literal, which V8 allocates inline; a larger scope copies
		// its template, a builtin call.
		function newSlots(def) {
			switch (def.k) {
				case 0:
					return [];
				case 1:
					return [undefined];
				case 2:
					return [undefined, undefined];
				case 3:
					return [undefined, undefined, undefined];
				case 4:
					return [undefined, undefined, undefined, undefined];
				case 5:
					return [undefined, undefined, undefined, undefined, undefined];
				case 6:
					return [
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
					];
				case 7:
					return [
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
					];
				case 8:
					return [
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
						undefined,
					];
				default:
					return def.z.slice();
			}
		}
		function makeFrame(
			def,
			closureScope,
			thisVal,
			args,
			home,
			newTarget,
			privs,
			derived,
			callee,
		) {
			const scope = {
				parent: closureScope,
				slots: newSlots(def),
				kinds: undefined,
				extra: undefined,
			};
			// def.d leading parameters bind here instead of through BIND_PARAM:
			// parameter i is slot i, and the compiler emitted no code before
			// them.
			if (def.d && args !== NO_ARGS) {
				const slots = scope.slots;
				for (let i = 0; i < def.d; i++) slots[i] = args[i];
			}
			return {
				def,
				pc: 0,
				// A frame runSync drives works on the top of the shared stack;
				// one that suspends keeps its own.
				stack: def.a || def.g ? [] : sharedStack,
				// A call runFrame takes inline links the callee's frame to its
				// caller's, and records the shared stack height it entered at.
				caller: null,
				base: 0,
				handlers: NO_RECORDS,
				completions: NO_RECORDS,
				scope,
				thisVal,
				args,
				completion: undefined,
				// The function a sloppy mapped arguments object names as callee.
				callee,
				cls:
					home === undefined &&
					newTarget === undefined &&
					privs === undefined &&
					derived === undefined
						? NO_CLS
						: { home, newTarget, privs, derived },
			};
		}

		// Wrap a function def in a JS closure. ctx carries the defining frame's
		// scope (lexical capture) and this value (used by arrows). A plain
		// function takes its this from the call site; an arrow takes it from ctx.
		// Calling the closure makes a fresh frame whose base scope's parent is the
		// captured scope, so slot addresses resolve across the closure boundary.
		// The intrinsic prototypes of async, generator and async generator
		// functions, read from native literals once at startup. A VM closure of
		// one of those kinds inherits from the matching one, so `.constructor`
		// is AsyncFunction (bare-mux builds its loader that way), `instanceof`
		// holds, and Object.prototype.toString reports the native tag.
		// Each goes with the function kind that uses it.
		// Pruned with ASYNC_FUNCTION
		const ASYNC_FUNCTION_PROTO = Object.getPrototypeOf(async function () {});
		// Pruned with GENERATOR
		const GENERATOR_FUNCTION_PROTO = Object.getPrototypeOf(function* () {});
		// Pruned with ASYNC_GENERATOR
		const ASYNC_GENERATOR_FUNCTION_PROTO = Object.getPrototypeOf(
			async function* () {},
		);
		// %GeneratorPrototype% and %AsyncGeneratorPrototype%: a generator
		// function's own `prototype` inherits from one, and so does each
		// generator object it returns.
		// Pruned with GENERATOR
		const GENERATOR_PROTO = GENERATOR_FUNCTION_PROTO.prototype;
		// Pruned with ASYNC_GENERATOR
		const ASYNC_GENERATOR_PROTO = ASYNC_GENERATOR_FUNCTION_PROTO.prototype;
		// The [[Prototype]] of a generator object: the function's `prototype`
		// when it is an object, else the intrinsic, as OrdinaryCreateFromConstructor
		// reads it at call time.
		// Pruned with GENERATOR ASYNC_GENERATOR
		function generatorObjectProto(fn, intrinsic) {
			const p = fn.prototype;
			return p !== null && (typeof p === 'object' || typeof p === 'function')
				? p
				: intrinsic;
		}
		// Only a plain sync function or class is a constructor with its own
		// `prototype`. A method, accessor or async function is neither; a
		// generator is not a constructor but has a `prototype` its generator
		// objects inherit from.
		// Pruned with GENERATOR ASYNC_GENERATOR
		function generatorKind(fn, functionProto, proto) {
			Object.setPrototypeOf(fn, functionProto);
			Object.defineProperty(fn, 'prototype', {
				value: Object.create(proto),
				writable: true,
				enumerable: false,
				configurable: false,
			});
		}
		function setFunctionKind(fn, def) {
			// A function the chunk turns into a string keeps its own source as
			// its text (`t`), so code that rebuilds it elsewhere still runs.
			if (typeof def.t === 'string') register(fn, def.t);
			else setNativeSource(fn);
			// Pruned with ASYNC_FUNCTION
			if (def.a && !def.g) Object.setPrototypeOf(fn, ASYNC_FUNCTION_PROTO);
			// Pruned with GENERATOR
			if (def.g && !def.a)
				generatorKind(fn, GENERATOR_FUNCTION_PROTO, GENERATOR_PROTO);
			// Pruned with ASYNC_GENERATOR
			if (def.g && def.a)
				generatorKind(
					fn,
					ASYNC_GENERATOR_FUNCTION_PROTO,
					ASYNC_GENERATOR_PROTO,
				);
			return fn;
		}
		// The closures createClosure made, each to its context. The table
		// carries WeakMap's get and set as its own fixed properties, so a
		// page that replaces WeakMap methods cannot reach it, and a lookup is
		// a direct builtin call instead of a call through a bound function.
		const vmEntries = new WeakMap();
		defineProperty(vmEntries, 'get', { value: weakMapGet });
		defineProperty(vmEntries, 'set', { value: weakMapSet });
		function createClosure(def, ctx) {
			'use strict';
			const drive = driverOf(def);
			// A plain function takes its new.target and home from the call site;
			// an arrow inherits both from the defining context. A method,
			// accessor, async function or generator is not a constructor, so its
			// wrapper is a concise method: no `prototype`, and `new` throws.
			const fn = def.r
				? (...callArgs) =>
						drive(
							makeFrame(
								def,
								ctx.scope,
								ctx.arrowThis,
								callArgs,
								ctx.home,
								ctx.newTarget,
								ctx.privs,
								ctx.derived,
							),
							fn,
						)
				: def.m || def.a || def.g
					? {
							''(...callArgs) {
								return drive(
									makeFrame(
										def,
										ctx.scope,
										def.s && this == null ? globals : this,
										callArgs,
										ctx.home,
										undefined,
										ctx.privs,
										undefined,
										fn,
									),
									fn,
								);
							},
						}['']
					: function (...callArgs) {
							return drive(
								makeFrame(
									def,
									ctx.scope,
									def.s && this == null ? globals : this,
									callArgs,
									ctx.home,
									new.target,
									ctx.privs,
									undefined,
									fn,
								),
							);
						};
			// Each wrapper is anonymous with length 0, so most closures need
			// neither define. The check reads the wrapper, not this source, so
			// it holds however the runtime is minified.
			if (def.p)
				try {
					Object.defineProperty(fn, 'length', {
						value: def.p,
						configurable: true,
					});
				} catch (e) {}
			const name = def.n || '';
			if (fn.name !== name)
				try {
					Object.defineProperty(fn, 'name', {
						value: name,
						configurable: true,
					});
				} catch (e) {}
			// A call from VM code enters the frame through callValue without
			// the wrapper: no Reflect.apply, no second argument array.
			ctx.def = def;
			ctx.drive = drive;
			vmEntries.set(fn, ctx);
			return setFunctionKind(fn, def);
		}

		// `keyName` is the property key an anonymous class under a computed
		// key takes as its name. A derived class's `heritage` value becomes
		// the [superclass, prototype parent] pair classHeritage checks. `kit`
		// holds the class helpers (see classKit). Only the class handlers call
		// it, through the argument every handler gets.
		let buildClass;
		// Pruned with BUILD_CLASS BUILD_CLASS_DYN
		buildClass = function (
			desc,
			classScope,
			heritage,
			computedKeys,
			keyName,
			kit,
		) {
			'use strict';
			const [
				DEFAULT_CTORS,
				superOf,
				isConstructor,
				notSuperCtor,
				classHeritage,
			] = kit;
			const hasSuper = !!desc.hasSuper;
			if (hasSuper) heritage = classHeritage(heritage);
			// A member with a computed key reads its key from the evaluated array
			// by index; a static-keyed member uses its own string key.
			const memberKey = (m) => (m.ckey == null ? m.key : computedKeys[m.ckey]);
			// The class private environment: one WeakMap per private name, keyed
			// by the instance (or the class, for a static member). Method frames
			// carry it so `this.#x` resolves and brand-checks. `kind` tells a
			// read or write how to resolve: a field reads and writes the map, a
			// method reads the stored function and rejects a write, an accessor
			// runs its get/set. A get and a set that share one name merge here.
			const privEnv = {};
			for (const pn of desc.privNames || [])
				privEnv[pn] = { map: new WeakMap(), kind: 'field' };
			// Private methods and accessors are branded onto each instance (or the
			// class) when it is built, so a brand check never finds them missing.
			const instancePrivs = [];
			const staticPrivs = [];
			// Build a private method or accessor function with the right home for
			// `super` and the class private env, driving async and generator
			// bodies like any other method.
			const privFn = (def, home, name) => {
				const drive = driverOf(def);
				const fn = {
					[name](...args) {
						return drive(
							makeFrame(def, classScope, this, args, home, undefined, privEnv),
							fn,
						);
					},
				}[name];
				return setFunctionKind(fn, def);
			};
			const defineField = (receiver, field) => {
				const value =
					field.fn === null
						? undefined
						: runSync(
								makeFrame(
									functions[field.fn],
									classScope,
									receiver,
									// A computed key's anonymous function or
									// class value is named from this argument.
									[memberKey(field)],
									// A static field's `super` looks up through the
									// class, an instance field's through the prototype.
									field.static ? Class : proto,
									undefined,
									privEnv,
								),
							);
				if (field.priv) {
					// A private field lives in the per-class WeakMap, not as a string
					// property, so it never appears in Object.keys or JSON.
					privEnv[field.priv].map.set(receiver, value);
				} else {
					Object.defineProperty(receiver, memberKey(field), {
						value,
						writable: true,
						enumerable: true,
						configurable: true,
					});
				}
			};
			const initInstanceFields = (receiver) => {
				// Private methods and accessors are branded before the field
				// initializers run, so a field initializer may call `this.#m()`.
				for (const b of instancePrivs) privEnv[b.pn].map.set(receiver, b.val);
				for (const field of desc.fields) {
					if (!field.static) defineField(receiver, field);
				}
			};
			const Class = function (...args) {
				const nt = new.target;
				if (!nt)
					throw new TypeError(
						desc.name
							? 'Class constructor ' +
									desc.name +
									" cannot be invoked without 'new'"
							: "Class constructors cannot be invoked without 'new'",
					);
				if (hasSuper) {
					// A derived class's `this` comes from super(); an implicit
					// constructor forwards its arguments, unspread, to the
					// [[Prototype]] past the default constructors V8 skips.
					if (desc.ctor === null) {
						const c = superOf(Class, true);
						if (!isConstructor(c)) throw notSuperCtor(c, desc.name);
						const inst = Reflect.construct(c, args, nt);
						initInstanceFields(inst);
						return inst;
					}
					const d = {
						t: THIS_TDZ,
						F: Class,
						i: initInstanceFields,
						n: desc.name,
						f: undefined,
					};
					const f = (d.f = makeFrame(
						functions[desc.ctor],
						classScope,
						THIS_TDZ,
						args,
						proto,
						nt,
						privEnv,
						d,
					));
					const value = runSync(f);
					if (
						value !== null &&
						(typeof value === 'object' || typeof value === 'function')
					) {
						return value;
					}
					if (value !== undefined)
						throw new TypeError(
							'Derived constructors may only return object or undefined',
						);
					if (d.t === THIS_TDZ) throw new ReferenceError(SUPER_FIRST);
					return d.t;
				}
				initInstanceFields(this);
				if (desc.ctor !== null) {
					const value = runSync(
						makeFrame(
							functions[desc.ctor],
							classScope,
							this,
							args,
							proto,
							nt,
							privEnv,
						),
					);
					if (
						value !== null &&
						(typeof value === 'object' || typeof value === 'function')
					) {
						return value;
					}
				}
			};
			const proto = Class.prototype;
			if (hasSuper) {
				Object.setPrototypeOf(proto, heritage[1]);
				Object.setPrototypeOf(
					Class,
					heritage[0] === null ? Function.prototype : heritage[0],
				);
			}
			Object.defineProperty(Class, 'name', {
				value: desc.name,
				configurable: true,
			});
			setNativeSource(Class);
			Object.defineProperty(Class, 'length', {
				value: desc.ctor === null ? 0 : functions[desc.ctor].p || 0,
				configurable: true,
			});
			Object.defineProperty(Class, 'prototype', { writable: false });
			// A get or set installs an accessor; a plain method installs a value.
			// Accessors for the same key and placement merge into one get/set
			// descriptor.
			const accessors = new Map();
			// A method drives through the same async and generator machinery a
			// standalone function does, so an async method returns a promise, a
			// generator method returns an iterator, and a plain method runs sync.
			// `home` is the object the method is installed on: the prototype, or
			// the class for a static method, so `super` in a static method looks
			// up the parent class.
			const conciseFn = (name, def, home) => {
				const drive = driverOf(def);
				const fn = {
					[name](...args) {
						return drive(
							makeFrame(def, classScope, this, args, home, undefined, privEnv),
							fn,
						);
					},
				}[name];
				return setFunctionKind(fn, def);
			};
			for (const method of desc.methods) {
				const key = memberKey(method);
				const def = functions[method.fn];
				const target = method.static ? Class : proto;
				const kind = method.kind || 'method';
				if (method.priv) {
					// A private method or accessor lives in the private env, keyed
					// by `#name`, not on the prototype. The function carries the
					// class home, so `super` and nested privates resolve. A method
					// is stored per instance (read-only); an accessor stores its
					// get/set and brands the instance with a sentinel.
					const home = method.static ? Class : proto;
					const e = privEnv[method.priv];
					// V8 words a failed brand check of a method or accessor
					// after its class: "Receiver must be (an instance of) class C".
					// The class is named by its own binding only, so `an` marks
					// a name inferred from the context. Without one, V8 says
					// "class anonymous" for an instance and "class ." for a
					// static member.
					e.brand = method.static
						? 'class ' + ((!desc.an && desc.name) || '.')
						: 'an instance of class ' +
							((!desc.an && desc.name) || 'anonymous');
					const list = method.static ? staticPrivs : instancePrivs;
					if (kind === 'method') {
						const fn = privFn(def, home, method.priv);
						Object.defineProperty(fn, 'length', {
							value: def.p || 0,
							configurable: true,
						});
						e.kind = 'method';
						list.push({ pn: method.priv, val: fn });
					} else {
						e.kind = 'accessor';
						e[kind] = privFn(def, home, kind + ' ' + method.priv);
						list.push({ pn: method.priv, val: true });
					}
					continue;
				}
				if (kind === 'method') {
					// Concise methods have no own prototype and are not constructable.
					const fn = conciseFn(key, def, target);
					Object.defineProperty(fn, 'length', {
						value: def.p || 0,
						configurable: true,
					});
					Object.defineProperty(target, key, {
						value: fn,
						writable: true,
						enumerable: false,
						configurable: true,
					});
				} else {
					// An accessor's name is `get <key>`/`set <key>`. A symbol key
					// renders as `[<description>]`, or the empty string when it has
					// no description, which plain concatenation cannot produce.
					const keyName =
						typeof key === 'symbol'
							? key.description === undefined
								? ''
								: '[' + key.description + ']'
							: key;
					const fn = conciseFn(kind + ' ' + keyName, def, target);
					Object.defineProperty(fn, 'length', {
						value: def.p || 0,
						configurable: true,
					});
					// Key the map by the raw key so a symbol key works, with a
					// static and an instance bucket since both may share one key.
					let acc = accessors.get(key);
					if (!acc) {
						acc = {};
						accessors.set(key, acc);
					}
					const slot = method.static ? 'S' : 'I';
					if (!acc[slot]) acc[slot] = { target, key };
					acc[slot][kind] = fn;
				}
			}
			for (const acc of accessors.values()) {
				for (const bucket of [acc.I, acc.S]) {
					if (!bucket) continue;
					Object.defineProperty(bucket.target, bucket.key, {
						get: bucket.get,
						set: bucket.set,
						enumerable: false,
						configurable: true,
					});
				}
			}
			if (
				desc.ctor === null &&
				!instancePrivs.length &&
				!desc.fields.some((field) => !field.static)
			)
				DEFAULT_CTORS.set(Class, hasSuper ? 1 : 2);
			if (desc.bind !== null) {
				slotInit(
					scopeAt(classScope, desc.bind >>> 16),
					desc.bind & 0xffff,
					Class,
				);
			}
			// V8 names a class under a computed key after its methods are
			// defined, replacing a static `name` method, and before its static
			// fields and blocks run.
			if (keyName !== undefined) setComputedFunctionName(Class, keyName, 0);
			// Brand the class with its static private methods and accessors before
			// the static field initializers run, so a static field initializer may
			// call a static private method.
			for (const b of staticPrivs) privEnv[b.pn].map.set(Class, b.val);
			for (const field of desc.fields) {
				if (!field.static) continue;
				if (field.block) {
					// A static block runs with the class as this and its own home,
					// so super resolves on the superclass; the result is discarded.
					runSync(
						makeFrame(
							functions[field.fn],
							classScope,
							Class,
							[],
							Class,
							undefined,
							privEnv,
						),
					);
				} else {
					defineField(Class, field);
				}
			}
			return Class;
		};

		// The closures createClosure made, each to its context, so a call from
		// VM code to VM code builds the callee's frame here, as its wrapper
		// would. The call opcodes hand over a fresh argument array that nothing
		// else holds, which the frame keeps as its args. Every Emscripten
		// import (a syscall shim, an invoke_* wrapper) calls helpers like
		// this a few times per wasm call, so the wrapper's extra array and
		// Reflect.apply were a large share of the per-call cost.
		// The frame a VM closure's call runs in, as its wrapper builds it. An
		// arrow keeps the defining frame's this, new.target and derived record.
		function frameOf(ctx, fn, thisArg, args) {
			const def = ctx.def;
			return def.r
				? makeFrame(
						def,
						ctx.scope,
						ctx.arrowThis,
						args,
						ctx.home,
						ctx.newTarget,
						ctx.privs,
						ctx.derived,
					)
				: makeFrame(
						def,
						ctx.scope,
						def.s && thisArg == null ? globals : thisArg,
						args,
						ctx.home,
						undefined,
						ctx.privs,
						undefined,
						fn,
					);
		}
		// frameOf for a def marked `q`, whose code never reads its argument
		// list: the call's `argc` arguments come off the top of `stack` into
		// the direct parameters' slots, and the frame keeps the shared empty
		// list. The argument array was one of four allocations per VM call.
		// Pruned with CALL CALL_METHOD
		function frameFromStack(ctx, fn, thisArg, stack, argc) {
			const v = frameOf(ctx, fn, thisArg, NO_ARGS);
			const slots = v.scope.slots;
			const direct = ctx.def.d | 0;
			for (let i = argc - 1; i >= 0; i--) {
				const x = stack.pop();
				if (i < direct) slots[i] = x;
			}
			return v;
		}
		// The context of the function a CALL or CALL_METHOD at code index `at`
		// calls, or false for a function createClosure did not make. Each
		// site remembers its last callee: a call site almost always calls one
		// function, and the compare is cheaper than the WeakMap's hash lookup.
		// Pruned with CALL CALL_METHOD
		function siteCtx(frame, at, fn) {
			const def = frame.def;
			const ic = def.y ?? (def.y = new Array(def.c.length));
			if (ic[at] === fn) return ic[at + 1];
			const ctx = vmEntries.get(fn);
			ic[at] = fn;
			return (ic[at + 1] = ctx === undefined ? false : ctx);
		}
		function callValue(fn, thisArg, args) {
			if (typeof fn !== 'function')
				throw new TypeError(String(fn) + ' is not a function');
			const ctx = vmEntries.get(fn);
			if (ctx === undefined) return nativeReflectApply(fn, thisArg, args);
			return ctx.drive(frameOf(ctx, fn, thisArg, args), fn);
		}

		// One return signal for every frame. Each driver reads its value
		// before any other VM code runs, so a return no longer allocates.
		const RETURNED = { type: SIG_RETURN, value: undefined };

		// Perform a return, routing through any active finally handlers. Pops
		// catch handlers it leaves; at the nearest finally it records the pending
		// return, jumps to the finally block, and returns null so the frame keeps
		// running (END_FINALLY completes the return). With no finally left it
		// returns the return signal the driver and runSync turn into the result.
		function doReturn(frame, value) {
			while (frame.handlers.length) {
				const handler = frame.handlers.pop();
				if (handler.type === HANDLER_FINALLY) {
					frame.scope = handler.scope;
					frame.stack.length = handler.stackLength;
					dropCompletions(frame, handler);
					ownCompletions(frame).push({ kind: DONE_RETURN, value });
					frame.pc = handler.pc;
					return null;
				}
				if (handler.type === HANDLER_ITERATOR) {
					// IteratorClose on the way out of a return. A throw from the
					// iterator's return() replaces the return with that throw,
					// which then unwinds the handlers still below here.
					handler.iterator.close();
				}
			}
			RETURNED.value = value;
			return RETURNED;
		}

		// Route a thrown value into the frame's nearest handler. Pops one handler
		// and restores its scope and stack height. A catch lands the error on the
		// stack and jumps to the catch body; a finally records the pending throw
		// and jumps to the finally block (END_FINALLY rethrows). Returns true when
		// a handler took over, false when the value should propagate out of the
		// frame. Shared by the synchronous dispatch loop and the async driver's
		// rejection path.
		function unwindFrame(frame, error) {
			while (frame.handlers.length) {
				const handler = frame.handlers.pop();
				if (handler.type === HANDLER_ITERATOR) {
					// IteratorClose with the pending throw: a throw from the
					// iterator's return() is swallowed, and the original error
					// keeps unwinding the handlers below.
					handler.iterator.close(error, true);
					continue;
				}
				frame.scope = handler.scope;
				frame.stack.length = handler.stackLength;
				dropCompletions(frame, handler);
				if (handler.type === HANDLER_FINALLY) {
					ownCompletions(frame).push({ kind: DONE_THROW, value: error });
				} else {
					frame.stack.push(error);
				}
				frame.pc = handler.pc;
				return true;
			}
			return false;
		}

		// The one interpreter loop. Returns a frame signal { type, value }: a
		// return or halt ends the frame, an await suspends it. A thrown error is
		// routed into the frame's handler stack; with no handler it propagates
		// out as a real throw.
		//
		// The cases below are the INLINE opcodes, each a copy of its HANDLERS
		// entry: keep the two in step. Every other opcode goes through the table.
		// A case goes with its opcode, and a fused case with both of its pair,
		// since infoByByte routes a byte to a case only when those handlers
		// are kept.
		//
		// The loop keeps the program counter in a local. frame.pc is written
		// before each table handler, which may read or jump it, and read back
		// after it and after an unwind. An inline case that throws leaves
		// frame.pc behind, which is fine: unwindFrame sets it to the handler's
		// target, and with no handler the frame never runs again.
		function runFrame(entry) {
			// A call from VM code to a synchronous VM closure of this runtime
			// runs in this loop: CALL and CALL_METHOD switch to the callee's
			// frame, and its return switches back, so a VM call costs no JS
			// call, no runSync and no new runFrame. A throw unwinds through
			// those frames before it leaves this one. `depth` counts them, and
			// MAX_DEPTH stands in for the native stack limit, which they no
			// longer reach.
			//
			// The outer loop runs once per frame switch, so the op loop keeps
			// its code and stack in constants, as it did before calls ran
			// inline.
			let frame = entry;
			let depth = 0;
			frames: for (;;) {
				const code = frame.def.c;
				const stack = frame.stack;
				let pc = frame.pc;
				// frame.scope stays authoritative; this is its copy, written with it
				// by the inline scope cases and read back after a table handler or
				// an unwind, either of which may move it.
				let scope = frame.scope;
				while (true) {
					const word = code[pc];
					const arity = word & 3;
					// A FUSED_TAIL case sets arg to its second instruction's
					// operand before it falls into that instruction's case.
					let arg = arity ? code[pc + 1] : 0;
					pc += 1 + arity;
					let sig;
					try {
						let a, b, v, sc, d;
						switch ((word >> 2) & 63) {
							// Pruned with LOAD_SLOT
							case 1:
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								v = sc.slots[arg & 0xffff];
								stack.push(
									typeof v === 'object' && (v === HOLE || v === MAPPED)
										? slotRead(sc, arg & 0xffff)
										: v,
								);
								continue;
							// Pruned with STORE_SLOT
							case 2:
								v = stack.pop();
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								b = sc.slots;
								a = b[arg & 0xffff];
								if (
									sc.kinds !== undefined ||
									(typeof a === 'object' && (a === HOLE || a === MAPPED))
								)
									slotWrite(sc, arg & 0xffff, v);
								else b[arg & 0xffff] = v;
								stack.push(v);
								continue;
							// Pruned with INIT_SLOT
							case 3:
								v = stack.pop();
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								a = sc.slots[arg & 0xffff];
								if (typeof a === 'object' && a === MAPPED)
									slotInit(sc, arg & 0xffff, v);
								else sc.slots[arg & 0xffff] = v;
								continue;
							// Pruned with DECLARE_SLOT
							case 4:
								declareSlot(scope, arg, consts);
								continue;
							// Pruned with BIND_PARAM
							case 5:
								scope.slots[arg >>> 8] = frame.args[arg & 0xff];
								continue;
							// Pruned with PUSH_CONST
							case 6:
								v = consts[arg];
								stack.push(
									v instanceof NativeRegExp
										? new NativeRegExp(v.source, v.flags)
										: v,
								);
								continue;
							// Pruned with PUSH_UNDEF
							case 7:
								stack.push(undefined);
								continue;
							// Pruned with PUSH_NULL
							case 8:
								stack.push(null);
								continue;
							// Pruned with PUSH_TRUE
							case 9:
								stack.push(true);
								continue;
							// Pruned with PUSH_FALSE
							case 10:
								stack.push(false);
								continue;
							// Pruned with PUSH_THIS
							case 11:
								stack.push(
									frame.thisVal === THIS_TDZ ? thisOf(frame) : frame.thisVal,
								);
								continue;
							// Pruned with POP
							case 12:
								stack.pop();
								continue;
							// Pruned with DUP
							case 13:
								stack.push(stack[stack.length - 1]);
								continue;
							// Pruned with GET_PROP
							case 14:
								a = stack.pop();
								stack.push(a[consts[arg]]);
								continue;
							// Pruned with GET_PROP_DYN
							case 15:
								b = stack.pop();
								a = stack.pop();
								stack.push(a[b]);
								continue;
							// Pruned with SET_PROP
							case 16:
								v = stack.pop();
								a = stack.pop();
								a[consts[arg]] = v;
								stack.push(v);
								continue;
							// Pruned with SET_PROP_DYN
							case 17:
								v = stack.pop();
								b = stack.pop();
								a = stack.pop();
								a[b] = v;
								stack.push(v);
								continue;
							// Pruned with ADD
							case 18:
								b = stack.pop();
								a = stack.pop();
								stack.push(a + b);
								continue;
							// Pruned with SUB
							case 19:
								b = stack.pop();
								a = stack.pop();
								stack.push(a - b);
								continue;
							// Pruned with MUL
							case 20:
								b = stack.pop();
								a = stack.pop();
								stack.push(a * b);
								continue;
							// Pruned with DIV
							case 21:
								b = stack.pop();
								a = stack.pop();
								stack.push(a / b);
								continue;
							// Pruned with MOD
							case 22:
								b = stack.pop();
								a = stack.pop();
								stack.push(a % b);
								continue;
							// Pruned with LT
							case 23:
								b = stack.pop();
								a = stack.pop();
								stack.push(a < b);
								continue;
							// Pruned with GT
							case 24:
								b = stack.pop();
								a = stack.pop();
								stack.push(a > b);
								continue;
							// Pruned with SEQ
							case 25:
								b = stack.pop();
								a = stack.pop();
								stack.push(a === b);
								continue;
							// Pruned with SNEQ
							case 26:
								b = stack.pop();
								a = stack.pop();
								stack.push(a !== b);
								continue;
							// Pruned with BAND
							case 27:
								b = stack.pop();
								a = stack.pop();
								stack.push(a & b);
								continue;
							// Pruned with BOR
							case 28:
								b = stack.pop();
								a = stack.pop();
								stack.push(a | b);
								continue;
							// Pruned with BXOR
							case 29:
								b = stack.pop();
								a = stack.pop();
								stack.push(a ^ b);
								continue;
							// Pruned with SHL
							case 30:
								b = stack.pop();
								a = stack.pop();
								stack.push(a << b);
								continue;
							// Pruned with SHR
							case 31:
								b = stack.pop();
								a = stack.pop();
								stack.push(a >> b);
								continue;
							// Pruned with USHR
							case 32:
								b = stack.pop();
								a = stack.pop();
								stack.push(a >>> b);
								continue;
							// Pruned with NOT
							case 33:
								stack.push(!stack.pop());
								continue;
							// Pruned with JMP
							case 34:
								pc = arg;
								continue;
							// Pruned with JMP_IF_FALSE
							case 35:
								if (!stack.pop()) pc = arg;
								continue;
							// Pruned with JMP_IF_TRUE
							case 36:
								if (stack.pop()) pc = arg;
								continue;
							// Pruned with ENTER_SCOPE
							case 37:
								frame.scope = scope = newScope(scope);
								continue;
							// Pruned with EXIT_SCOPE
							case 38:
								frame.scope = scope = scope.parent;
								continue;
							// The FUSED pairs. pc already points at the second
							// instruction; each case runs it and steps past it.
							// Pruned with LOAD_SLOT+LOAD_SLOT
							case 39:
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								v = sc.slots[arg & 0xffff];
								if (typeof v === 'object' && (v === HOLE || v === MAPPED))
									v = slotRead(sc, arg & 0xffff);
								stack.push(v);
								a = code[pc + 1];
								pc += 2;
								sc = scope;
								for (d = a >>> 16; d > 0; d--) sc = sc.parent;
								v = sc.slots[a & 0xffff];
								if (typeof v === 'object' && (v === HOLE || v === MAPPED))
									v = slotRead(sc, a & 0xffff);
								stack.push(v);
								continue;
							// Pruned with LOAD_SLOT+PUSH_CONST
							case 40:
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								v = sc.slots[arg & 0xffff];
								if (typeof v === 'object' && (v === HOLE || v === MAPPED))
									v = slotRead(sc, arg & 0xffff);
								stack.push(v);
								stack.push(consts[code[pc + 1]]);
								pc += 2;
								continue;
							// Pruned with LOAD_SLOT+GET_PROP
							case 41:
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								v = sc.slots[arg & 0xffff];
								if (typeof v === 'object' && (v === HOLE || v === MAPPED))
									v = slotRead(sc, arg & 0xffff);
								a = code[pc + 1];
								pc += 2;
								stack.push(v[consts[a]]);
								continue;
							// Pruned with STORE_SLOT+POP
							case 42:
								v = stack.pop();
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								b = sc.slots;
								a = b[arg & 0xffff];
								if (
									sc.kinds !== undefined ||
									(typeof a === 'object' && (a === HOLE || a === MAPPED))
								)
									slotWrite(sc, arg & 0xffff, v);
								else b[arg & 0xffff] = v;
								pc += 1;
								continue;
							// Pruned with DUP+GET_PROP
							case 43:
								a = stack[stack.length - 1];
								b = code[pc + 1];
								pc += 2;
								stack.push(a[consts[b]]);
								continue;
							// Pruned with PUSH_CONST+ADD
							case 44:
								a = stack.pop();
								pc += 1;
								stack.push(a + consts[arg]);
								continue;
							// Pruned with LT+JMP_IF_FALSE
							case 45:
								b = stack.pop();
								a = stack.pop();
								pc = a < b ? pc + 2 : code[pc + 1];
								continue;
							// Pruned with SEQ+JMP_IF_FALSE
							case 46:
								b = stack.pop();
								a = stack.pop();
								pc = a === b ? pc + 2 : code[pc + 1];
								continue;
							// Pruned with GT+JMP_IF_FALSE
							case 47:
								b = stack.pop();
								a = stack.pop();
								pc = a > b ? pc + 2 : code[pc + 1];
								continue;
							// Pruned with SNEQ+JMP_IF_FALSE
							case 48:
								b = stack.pop();
								a = stack.pop();
								pc = a !== b ? pc + 2 : code[pc + 1];
								continue;
							// A copy of the LOAD_GLOBAL handler. A classic chunk's accessor
							// table never changes, so each site keeps its pair in the call
							// site cache and skips the name lookup. A global that reads as
							// undefined is checked with `in` before it counts as defined.
							// Pruned with LOAD_GLOBAL
							case 57:
								b = consts[arg];
								if (b === '\0t') {
									stack.push((value) => `${value}`);
									continue;
								}
								// Pruned with CLASSIC
								if (moduleCtx.env) {
									sc = frame.def;
									sc = sc.y ?? (sc.y = new Array(code.length));
									a = sc[pc - 2] ?? (sc[pc - 2] = moduleCtx.env[b]);
									stack.push(a[0]());
									continue;
								}
								v = globals[b];
								if (v === undefined && !(b in globals))
									throw new ReferenceError(b + ' is not defined');
								stack.push(v);
								continue;
							// The LATE cases: copies of the handlers that still ran through
							// the table once a short-circuit or a try sat in a hot loop.
							// Pruned with GTE
							case 58:
								b = stack.pop();
								a = stack.pop();
								stack.push(a >= b);
								continue;
							// Pruned with LTE
							case 59:
								b = stack.pop();
								a = stack.pop();
								stack.push(a <= b);
								continue;
							// Pruned with JMP_IF_FALSY_KEEP
							case 60:
								if (!stack[stack.length - 1]) pc = arg;
								else stack.pop();
								continue;
							// Pruned with JMP_IF_TRUTHY_KEEP
							case 61:
								if (stack[stack.length - 1]) pc = arg;
								else stack.pop();
								continue;
							// Pruned with PUSH_HANDLER
							case 62:
								ownHandlers(frame).push({
									type: HANDLER_CATCH,
									pc: arg,
									scope,
									stackLength: stack.length,
									completionLength: frame.completions.length,
								});
								continue;
							// Pruned with INC
							case 63:
								v = stack.pop();
								stack.push(++v);
								continue;
							// Pruned with NOT+JMP_IF_FALSE
							case 56:
								pc = stack.pop() ? code[pc + 1] : pc + 2;
								continue;
							// Pruned with PUSH_CONST
							case 49:
								stack.push(consts[arg]);
								continue;
							// The CALLS cases. A return with no handler left, or one doReturn
							// completes after the finally blocks, goes back to the caller frame
							// when this loop entered it, and out of runFrame otherwise.
							// Pruned with LOAD_SLOT+RETURN
							case 55:
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								v = sc.slots[arg & 0xffff];
								if (typeof v === 'object' && (v === HOLE || v === MAPPED))
									v = slotRead(sc, arg & 0xffff);
								stack.push(v);
								pc += 1;
							// falls through
							// Pruned with RETURN
							case 50:
								if (frame.handlers.length === 0) v = stack.pop();
								else {
									frame.pc = pc;
									sig = doReturn(frame, stack.pop());
									if (sig === null) {
										pc = frame.pc;
										scope = frame.scope;
										continue;
									}
									v = sig.value;
								}
								if (frame === entry) {
									RETURNED.value = v;
									return RETURNED;
								}
								if (stack.length !== frame.base) stack.length = frame.base;
								b = frame.caller;
								frame.caller = null;
								frame = b;
								depth--;
								frame.stack.push(v);
								continue frames;
							// Pruned with RETURN_UNDEF
							case 51:
								v = undefined;
								if (frame.handlers.length !== 0) {
									frame.pc = pc;
									sig = doReturn(frame, undefined);
									if (sig === null) {
										pc = frame.pc;
										scope = frame.scope;
										continue;
									}
								}
								if (frame === entry) {
									RETURNED.value = v;
									return RETURNED;
								}
								if (stack.length !== frame.base) stack.length = frame.base;
								b = frame.caller;
								frame.caller = null;
								frame = b;
								depth--;
								frame.stack.push(v);
								continue frames;
							// A native callee with up to two arguments is called directly, with
							// no argument array and no Reflect.apply; a plain call passes
							// undefined as this, as Reflect.apply did.
							// Pruned with LOAD_SLOT+CALL
							case 54:
								sc = scope;
								for (d = arg >>> 16; d > 0; d--) sc = sc.parent;
								v = sc.slots[arg & 0xffff];
								if (typeof v === 'object' && (v === HOLE || v === MAPPED))
									v = slotRead(sc, arg & 0xffff);
								stack.push(v);
								arg = code[pc + 1];
								pc += 2;
							// falls through
							// Pruned with CALL
							case 52:
								frame.pc = pc;
								b = stack[stack.length - 1 - arg];
								if (typeof b !== 'function') callee(frame, consts, 2, b);
								sc = siteCtx(frame, pc - 2, b);
								if (sc === false && arg < 3) {
									if (arg === 0) {
										stack.pop();
										stack.push(b());
									} else if (arg === 1) {
										a = stack.pop();
										stack.pop();
										stack.push(b(a));
									} else {
										v = stack.pop();
										a = stack.pop();
										stack.pop();
										stack.push(b(a, v));
									}
									continue;
								}
								if (sc !== false && sc.def.q) {
									v = frameFromStack(sc, b, undefined, stack, arg);
									stack.pop();
								} else {
									a = new Array(arg);
									for (d = arg - 1; d >= 0; d--) a[d] = stack.pop();
									stack.pop();
									if (sc === false) {
										stack.push(nativeReflectApply(b, undefined, a));
										continue;
									}
									v = frameOf(sc, b, undefined, a);
								}
								if (sc.drive !== runSync) {
									stack.push(sc.drive(v, b));
									continue;
								}
								if (++depth > MAX_DEPTH)
									throw new RangeError('Maximum call stack size exceeded');
								v.caller = frame;
								v.base = v.stack.length;
								frame = v;
								continue frames;
							// Pruned with CALL_METHOD
							case 53:
								frame.pc = pc;
								b = stack[stack.length - 1 - arg];
								if (typeof b !== 'function') callee(frame, consts, 2, b);
								sc = siteCtx(frame, pc - 2, b);
								if (sc !== false && sc.def.q) {
									v = frameFromStack(
										sc,
										b,
										stack[stack.length - 2 - arg],
										stack,
										arg,
									);
									stack.pop();
									stack.pop();
								} else {
									a = new Array(arg);
									for (d = arg - 1; d >= 0; d--) a[d] = stack.pop();
									stack.pop();
									v = stack.pop();
									if (sc === false) {
										stack.push(nativeReflectApply(b, v, a));
										continue;
									}
									v = frameOf(sc, b, v, a);
								}
								if (sc.drive !== runSync) {
									stack.push(sc.drive(v, b));
									continue;
								}
								if (++depth > MAX_DEPTH)
									throw new RangeError('Maximum call stack size exceeded');
								v.caller = frame;
								v.base = v.stack.length;
								frame = v;
								continue frames;
						}
						frame.pc = pc;
						sig = handlers[word >> 8](
							frame,
							arg,
							consts,
							functions,
							globals,
							createClosure,
							callValue,
							doReturn,
							buildClass,
							moduleCtx,
						);
						pc = frame.pc;
						scope = frame.scope;
					} catch (error) {
						while (!unwindFrame(frame, error)) {
							if (frame === entry) throw error;
							if (frame.stack.length !== frame.base)
								frame.stack.length = frame.base;
							const caller = frame.caller;
							frame.caller = null;
							frame = caller;
							depth--;
						}
						continue frames;
					}
					if (sig) {
						if (frame === entry) return sig;
						// A table handler (END_FINALLY) finished an inline callee's
						// return. Only a return can end a synchronous frame.
						const value = sig.value;
						if (stack.length !== frame.base) stack.length = frame.base;
						const caller = frame.caller;
						frame.caller = null;
						frame = caller;
						depth--;
						frame.stack.push(value);
						continue frames;
					}
				}
			}
		}

		// The value stack every frame runSync drives shares. Those calls nest
		// strictly, so each frame pushes and pops above its caller's values,
		// and a handler restores the absolute height it recorded. runSync puts
		// the height back when its frame returns or throws, so a frame that
		// left values behind (a return inside for-of, a throw with no handler)
		// never shifts its caller's. A fresh array per frame cost an
		// allocation and a backing store grow on every call.
		const sharedStack = [];
		// How deep runFrame nests inline calls before it throws the RangeError
		// a native stack overflow would, near V8's depth for small functions.
		const MAX_DEPTH = 10000;
		function runSync(frame) {
			const base = sharedStack.length;
			let sig;
			try {
				sig = runFrame(frame);
			} catch (error) {
				sharedStack.length = base;
				throw error;
			}
			if (sharedStack.length !== base) sharedStack.length = base;
			if (sig.type === SIG_AWAIT)
				throw new TypeError('await is only valid in async functions');
			return sig.value;
		}

		// Drive a generator frame. Calling the generator function returns this
		// object; each next(v) runs the frame from where the last yield left it
		// until the next yield or the end. The frame keeps its handler stack
		// across a yield: throw(e) unwinds it from the yield, and return(v) runs
		// the pending finally blocks and iterator closes before it completes.
		// Each driver goes with the function kind it runs, and a driver's
		// yield* support with the YIELD_STAR opcode, so a chunk ships only the
		// drivers its functions need. The program marks each function's kind
		// (`a`, `g`), and Program::into_chunk_parts names the same kinds.
		let makeGenerator, runAsync, makeAsyncGenerator;
		// Pruned with GENERATOR
		makeGenerator = function (frame, fn) {
			// Bind the parameters now: the compiler ends the prologue with a
			// yield, so an error in a default throws from the call.
			runFrame(frame);
			let done = false;
			let started = false;
			// The iterator of an active `yield*`, or null, and its next method,
			// read once. While set, next/throw/return forward to it instead of
			// the frame.
			// Pruned with YIELD_STAR
			let delegate = null;
			// Pruned with YIELD_STAR
			let delegateNext;

			// Run the frame to the next suspend. A plain yield yields its value; a
			// yield* starts delegating to the iterable's iterator.
			function runStep() {
				let sig;
				try {
					sig = runFrame(frame);
				} catch (error) {
					done = true;
					throw error;
				}
				if (sig.type === SIG_YIELD) return { value: sig.value, done: false };
				// Pruned with YIELD_STAR
				if (sig.type === SIG_YIELD_STAR) {
					// GetIterator throws at the yield*, inside the body. It reads
					// the delegate's next method once.
					try {
						const iterator = openIterator(frame, consts, sig.value);
						delegateNext = iterator.next;
						delegate = iterator;
					} catch (error) {
						return resumeFrame(error, 'throw');
					}
					return driveDelegate(undefined, 'next');
				}
				done = true;
				return { value: sig.value, done: true };
			}

			// Resume the frame body after a value lands on the stack.
			function resumeFrame(value, mode) {
				if (mode === 'throw') {
					if (!unwindFrame(frame, value)) {
						done = true;
						throw value;
					}
				} else {
					frame.stack.push(value);
				}
				return runStep();
			}

			// Forward one next/throw/return into the active delegate. A result
			// that is not done is yielded as it is, without reading its value.
			// A done one resumes the frame with its value as the yield* result
			// (next, throw), or returns it from this generator (return), which
			// runs the frame's pending finally blocks and iterator closes. A
			// missing throw method closes the delegate, then throws. Every error
			// lands at the yield*, inside the body; a method that is not
			// callable gets V8's message for the yield* site.
			// Pruned with YIELD_STAR
			function driveDelegate(value, mode) {
				const iterator = delegate;
				const method = (key) => {
					const fn = iterator[key];
					return fn == null ? undefined : callee(frame, consts, 1, fn);
				};
				let result;
				try {
					const fn =
						mode === 'next'
							? callee(frame, consts, 1, delegateNext)
							: method(mode);
					if (fn !== undefined) {
						result = step(fn, iterator, [value]);
						if (!result.done) return result;
						result = result.value;
					} else if (mode === 'throw') {
						// IteratorClose, then V8's TypeError for the missing throw.
						const closer = method('return');
						if (closer !== undefined) step(closer, iterator);
						throw new TypeError(NO_THROW_METHOD);
					} else result = value;
				} catch (error) {
					// Each TypeError above is thrown at the yield*, inside the body.
					delegate = null;
					return resumeFrame(error, 'throw');
				}
				delegate = null;
				return mode === 'return'
					? returnFromFrame(result)
					: resumeFrame(result, 'next');
			}

			function resume(value, mode) {
				if (done) {
					if (mode === 'throw') throw value;
					return { value: mode === 'return' ? value : undefined, done: true };
				}
				// Pruned with YIELD_STAR
				if (delegate) return driveDelegate(value, mode);
				if (!started && mode !== 'next') {
					// A throw or return before the body starts never runs it.
					done = true;
					if (mode === 'throw') throw value;
					return { value: value, done: true };
				}
				if (!started) {
					started = true;
					return runStep();
				}
				if (mode === 'return') return returnFromFrame(value);
				return resumeFrame(value, mode);
			}

			// A return at a suspension runs the frame's pending finally blocks
			// and closes any open for-of iterator before the generator
			// completes. doReturn unwinds the handler stack: it returns a signal
			// when nothing is pending, or jumps into a finally (which may itself
			// yield) and returns null, so the frame is stepped until it settles.
			// An iterator close that throws turns the return into that throw,
			// which the handlers still below can catch.
			function returnFromFrame(value) {
				let sig;
				try {
					sig = doReturn(frame, value);
				} catch (error) {
					return resumeFrame(error, 'throw');
				}
				if (!sig) return runStep();
				done = true;
				return { value: sig.value, done: true };
			}
			// Defined, not assigned: the inherited next and the rest may be
			// read-only under frozen intrinsics.
			const gen = {
				__proto__: generatorObjectProto(fn, GENERATOR_PROTO),
				next: function (value) {
					return resume(value, 'next');
				},
				throw: function (error) {
					return resume(error, 'throw');
				},
				return: function (value) {
					return resume(value, 'return');
				},
				[Symbol.iterator]: function () {
					return this;
				},
			};
			return gen;
		};

		// Drive an async frame to a promise. Each burst runs the frame until it
		// returns, halts, or awaits. On await, the value is resolved and the
		// frame resumed with the result pushed, or the rejection routed through
		// its handler stack. A frame that returns or halts settles the promise.
		// Pruned with ASYNC_FUNCTION
		runAsync = function (frame) {
			return new Promise(function (resolve, reject) {
				function settle(sig) {
					if (sig.type === SIG_AWAIT) {
						Promise.resolve(sig.value).then(
							function (value) {
								frame.stack.push(value);
								step();
							},
							function (error) {
								if (!unwindFrame(frame, error)) {
									reject(error);
									return;
								}
								step();
							},
						);
						return;
					}
					resolve(sig.value);
				}
				function step() {
					let sig;
					try {
						sig = runFrame(frame);
					} catch (error) {
						reject(error);
						return;
					}
					settle(sig);
				}
				step();
			});
		};

		// Drive an async generator frame. Calling the function returns an async
		// iterator; each next/throw/return returns a promise and is queued, so
		// requests settle in order. A request runs the frame until it yields (the
		// request resolves to { value, done: false }), awaits (the value is
		// awaited and the frame resumed), returns or halts (resolves to
		// { value, done: true }), or throws (rejects). A return request at
		// a suspended yield unwinds pending try/finally and synchronous for-of
		// handlers, potentially awaiting/yielding in finally before settling.
		// Each await is one PromiseResolve and one reaction, the same ticks the
		// spec's Await takes, so settlements interleave with other microtasks
		// as a native async generator's do.
		// Pruned with ASYNC_GENERATOR
		makeAsyncGenerator = function (frame, fn) {
			// The parameters bind at the call, as in makeGenerator.
			runFrame(frame);
			let done = false;
			let started = false;
			let running = false;
			// The iterator record of an active yield*, or null. While set, each
			// resumption goes to the delegate instead of the frame.
			// Pruned with YIELD_STAR
			let delegate = null;
			const queue = [];

			function enqueue(value, mode) {
				return new Promise(function (resolve, reject) {
					queue.push({
						value: value,
						mode: mode,
						resolve: resolve,
						reject: reject,
					});
					pump();
				});
			}

			// AsyncGeneratorCompleteStep: settle the oldest request, then take
			// the next one at once, as AsyncGeneratorYield does with a non-empty
			// queue and AsyncGeneratorDrainQueue does after the body ends.
			function settle(ok, value) {
				const req = queue.shift();
				running = false;
				if (ok) req.resolve(value);
				else req.reject(value);
				pump();
			}

			function yielded(value) {
				settle(true, { value: value, done: false });
			}

			// AsyncGeneratorAwaitReturn: a return request on a generator that has
			// finished or never started awaits its value, then settles.
			function awaitReturn(value) {
				running = true;
				awaitValue(
					value,
					(v) => settle(true, { value: v, done: true }),
					(e) => settle(false, e),
				);
			}

			function pump() {
				if (running || queue.length === 0) return;
				const req = queue[0];
				if (done) {
					if (req.mode === 'return') awaitReturn(req.value);
					else if (req.mode === 'throw') settle(false, req.value);
					else settle(true, { value: undefined, done: true });
					return;
				}
				running = true;
				advance(req.value, req.mode);
			}

			// One turn of the yield* loop for an async generator. `mode` is the
			// resumption the yield* received: next and throw call the delegate's
			// method, and return (whose value was already awaited at the yield*)
			// calls its return method. The result is awaited and checked; a done
			// result leaves the yield* with its value, as a normal completion
			// (next, throw) or a return completion (return). Otherwise the value
			// is yielded as is, without the await a plain yield adds.
			// Pruned with YIELD_STAR
			function forward(value, mode) {
				const iterator = delegate.iterator;
				let result;
				try {
					if (mode === 'next') {
						const next = delegate.next;
						if (typeof next !== 'function') throw notCallable(next);
						result = nativeReflectApply(next, iterator, [value]);
					} else if (mode === 'throw') {
						const thrower = getMethod(iterator, 'throw');
						if (thrower === undefined) {
							// AsyncIteratorClose with a normal completion, whose
							// errors win, then the protocol TypeError.
							delegate = null;
							const closer = getMethod(iterator, 'return');
							if (closer === undefined)
								return advance(new TypeError(NO_THROW_METHOD), 'throw');
							return awaitValue(
								nativeReflectApply(closer, iterator, []),
								(r) =>
									advance(
										isObject(r)
											? new TypeError(NO_THROW_METHOD)
											: resultError(r),
										'throw',
									),
								(e) => advance(e, 'throw'),
							);
						}
						result = nativeReflectApply(thrower, iterator, [value]);
					} else {
						const closer = getMethod(iterator, 'return');
						if (closer === undefined) {
							// No return method: await the value again and return.
							delegate = null;
							return awaitValue(
								value,
								(v) => advance(v, 'unwind'),
								(e) => advance(e, 'throw'),
							);
						}
						result = nativeReflectApply(closer, iterator, [value]);
					}
				} catch (error) {
					delegate = null;
					return advance(error, 'throw');
				}
				awaitValue(
					result,
					function (r) {
						let finished;
						let v;
						try {
							if (!isObject(r)) throw resultError(r);
							finished = !!r.done;
							v = r.value;
						} catch (error) {
							delegate = null;
							return advance(error, 'throw');
						}
						if (!finished) return yielded(v);
						delegate = null;
						advance(v, mode === 'return' ? 'unwind' : 'next');
					},
					function (error) {
						delegate = null;
						advance(error, 'throw');
					},
				);
			}

			// Resume the frame, then react to how it suspends. Called first for the
			// queued request, then again after each awaited value settles.
			function advance(value, mode) {
				// Pruned with YIELD_STAR
				if (delegate) {
					// A return request awaits its value at the yield* first
					// (AsyncGeneratorUnwrapYieldResumption). A PromiseResolve that
					// throws reaches the delegate as a throw. V8 resumes its yield*
					// with a rejection's reason as a plain value, so the delegate's
					// next() receives it, not throw(); this matches V8.
					if (mode !== 'return') return forward(value, mode);
					let settled;
					try {
						settled = Promise.resolve(value);
					} catch (error) {
						return forward(error, 'throw');
					}
					settled.then(
						(v) => forward(v, 'return'),
						(e) => forward(e, 'next'),
					);
					return;
				}
				let sig;
				try {
					if (!started) {
						started = true;
						if (mode === 'throw') return reactFinish('throw', value);
						if (mode === 'return') return reactFinish('return', value);
						sig = runFrame(frame);
					} else if (mode === 'throw') {
						if (!unwindFrame(frame, value)) return reactFinish('throw', value);
						sig = runFrame(frame);
					} else if (mode === 'return') {
						// A return request at a yield awaits its value inside
						// the generator first (AsyncGeneratorUnwrapYieldResumption):
						// pending finally blocks run after it settles, and a
						// rejection throws at the yield, where a catch can take it.
						return awaitValue(
							value,
							(v) => advance(v, 'unwind'),
							(e) => advance(e, 'throw'),
						);
					} else if (mode === 'unwind') {
						let returned;
						try {
							returned = doReturn(frame, value);
						} catch (error) {
							// An iterator close threw: the return becomes that
							// throw, which the handlers still below can catch.
							return advance(error, 'throw');
						}
						if (returned) return reactFinish('return', returned.value, true);
						// A finally was entered. It may yield or await, so the
						// current request runs until its next suspension.
						sig = runFrame(frame);
					} else {
						frame.stack.push(value);
						sig = runFrame(frame);
					}
				} catch (error) {
					return reactFinish('throw', error);
				}
				react(sig);
			}

			function react(sig) {
				if (sig.type === SIG_AWAIT) {
					awaitValue(
						sig.value,
						(v) => advance(v, 'next'),
						(e) => advance(e, 'throw'),
					);
					return;
				}
				if (sig.type === SIG_YIELD) {
					// Yield awaits the yielded value. A rejected thenable throws at
					// the suspended yield expression, so an enclosing try/catch in
					// the generator can handle that rejection.
					awaitValue(sig.value, yielded, (e) => advance(e, 'throw'));
					return;
				}
				// Pruned with YIELD_STAR
				if (sig.type === SIG_YIELD_STAR) {
					let record;
					try {
						record = asyncIteratorRecord(frame, consts, sig.value);
					} catch (error) {
						return advance(error, 'throw');
					}
					delegate = record;
					forward(undefined, 'next');
					return;
				}
				reactFinish('return', sig.value, true);
			}

			// End the generator: settle the current request done, or reject it.
			// A return whose value the generator already awaited (a `return`
			// statement, which compiles to an await, or a return request that
			// was awaited at its yield) settles the request directly, as
			// AsyncGeneratorCompleteStep does. A return request before the body
			// starts still awaits its value (AsyncGeneratorAwaitReturn).
			function reactFinish(mode, value, awaited) {
				done = true;
				if (mode === 'throw') settle(false, value);
				else if (awaited) settle(true, { value: value, done: true });
				else awaitReturn(value);
			}

			// Defined, not assigned: the inherited next and the rest may be
			// read-only under frozen intrinsics.
			const gen = {
				__proto__: generatorObjectProto(fn, ASYNC_GENERATOR_PROTO),
				next: function (value) {
					return enqueue(value, 'next');
				},
				throw: function (error) {
					return enqueue(error, 'throw');
				},
				return: function (value) {
					return enqueue(value, 'return');
				},
				[Symbol.asyncIterator]: function () {
					return this;
				},
			};
			return gen;
		};
		// The driver for a function of def's kind. A kind the program has no
		// function of never reaches here, so its pruned driver is never read.
		const driverOf = (def) =>
			def.g
				? def.a
					? makeAsyncGenerator
					: makeGenerator
				: def.a
					? runAsync
					: runSync;

		// A classic script passes `self`, its top-level `this`. With `step`, run
		// returns a resume function instead of running to the end: each call runs
		// the main until its next top-level `let`, `const` or `class` binding
		// (compiled as a yield) and returns that binding's value, which the
		// script's native declaration then initializes. The last call runs to the
		// end and returns the completion value.
		function run(args) {
			const def = functions[program.m || 0];
			const frame = makeFrame(def, null, opts.self, args || []);
			// The stepped main suspends between calls, so it keeps its own stack.
			if (opts.step) {
				frame.stack = [];
				return setNativeSource(() => runFrame(frame).value);
			}
			return def.a ? runAsync(frame) : runSync(frame);
		}

		return run;
	}

	return createRuntime;
})();
