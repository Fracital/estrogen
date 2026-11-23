# STomp classic globals VM prototype, November 22, 2026

The isolated fixture `target/consumer-integration/stomp-classic-globals/` compiles the final seven STomp JavaScript file fallbacks into the Estrogen VM. It combines those outputs with the 31 existing VM files from `stomp-corefix-dist/` without changing that known-good directory or the original STomp repository. The candidate passes the unchanged strict VM inventory, multi-script parity tests, real Chrome gameplay and a real Wisp navigation.

This is a pinned, opt-in packaging mode for these two game pages. It does not implement arbitrary classic-script global environments or lexical bindings in the Rust VM.

## Source forms and execution order

Six 2048 files contain one top-level constructor declaration each:

| Original file                       | Classic global         |
| ----------------------------------- | ---------------------- |
| `2048/js/keyboard_input_manager.js` | `KeyboardInputManager` |
| `2048/js/html_actuator.js`          | `HTMLActuator`         |
| `2048/js/grid.js`                   | `Grid`                 |
| `2048/js/tile.js`                   | `Tile`                 |
| `2048/js/local_storage_manager.js`  | `LocalStorageManager`  |
| `2048/js/game_manager.js`           | `GameManager`          |

The seventh file, `tetris/stats.js`, has one `var Stats = function () { ... }` declaration. The 2048 page loads ten classic scripts in an exact order: three polyfills, the six constructors, then `application.js`. The Tetris page loads `stats.js` before its inline classic game script. No `type="module"` rewrite is used. The inline Tetris script is outside the 38-file asset inventory and remains native browser JavaScript.

The packager pins SHA256 for the seven constructor sources, the four other 2048 scripts, and both game HTML pages. It checks exact script order and parses the seven targets with Acorn. Only the known direct top-level function declarations and the `Stats` var initializer are accepted. Unexpected top-level declarations, `with`, direct `eval`, dynamic imports, changed hashes or page changes cause a nonzero exit. It also rejects an existing conflicting global value or accessor at runtime.

## Pure VM global-property mode

The default `STOMP_CLASSIC_MODE=pure-vm` creates one VM program per file. A named constructor declaration is moved to the beginning of that program, matching its same-script hoisting before the original top-level expression statements. The anonymous `Stats` initializer retains its anonymous function expression form. Each program defines its corresponding page-global property with VM bytecode equivalent to:

```js
Object.defineProperty(globalThis, 'Grid', {
	value: function Grid(size, previousState) {
		// Original constructor body, compiled into VM bytecode.
	},
	writable: true,
	enumerable: true,
	configurable: false,
});
```

The actual generated program first checks for conflicting existing global state. It also restores the function's `.name` descriptor because Estrogen can omit names it does not observe internally. The constructor and all subsequent prototype assignments execute inside the VM, and subsequent ordered classic scripts resolve the constructors as global identifiers. Neither the build nor the runtime adds a native `var` declaration, and the resulting JavaScript asset starts with Estrogen's normal generated VM marker.

The optional `STOMP_CLASSIC_MODE=shim` is a diagnostic comparison. It uses a native `var Grid;` declaration before the VM wrapper. That preserves global property semantics for the tested pages but makes seven asset files fail the original protection marker check. It is not the accepted full-VM candidate. Do not move Estrogen markers ahead of the native shims to conceal them.

This distinction was checked against the unchanged `verify-proxy-assets.mjs` gate. With `STOMP_CLASSIC_MODE=shim`, the gate exits 1 with **31 VM, 7 unprotected, 0 fallback**, recorded in `shim-strict-coverage.log`. Rebuilding with `STOMP_CLASSIC_MODE=pure-vm` makes the same strict gate pass **38 VM, 0 unprotected, 0 fallback**. The pure-VM program defines the property in bytecode; its marker is at the beginning because there is no native declaration script ahead of it.

## Coverage and gates

From `/estrogen`, rebuild the isolated fixture and run the unmodified strict gate:

```sh
node target/consumer-integration/stomp-classic-globals/package-classic-globals.mjs
node npm/estrogen/test/verify-proxy-assets.mjs \
	target/consumer-integration/powermouse/dist \
	target/consumer-integration/stomp-classic-globals/full-prototype \
	--require-full-vm
```

The strict report in `target/consumer-integration/stomp-classic-globals/strict-coverage.json` is:

| Measure                                                 |                   Verified value |
| ------------------------------------------------------- | -------------------------------: |
| Original JavaScript files                               |                               38 |
| Files with VM code                                      |                           **38** |
| Protected native fallbacks                              |                            **0** |
| Unprotected files                                       |                            **0** |
| Original bytes accounted for in VM                      | **5,732,598 / 5,732,598 (100%)** |
| Newly compiled game files                               |                                7 |
| Native `var`/function declaration shims in pure-VM mode |                            **0** |

The existing 31 VM files match `stomp-corefix-dist/` byte for byte. The seven replaced files contain VM bytecode only, with no unprotected declaration prefix. The packager checks these conditions before reporting success. An intentional change to `grid.js` in `tampered-source/` caused the SHA pin to reject packaging before touching the candidate (`negative-hash.log`).

## Browser and script parity

`npm/estrogen/test/stomp-classic-globals-parity.mjs` runs the six constructors as six ordered scripts in separate Node VM contexts, then compares native and protected instances, prototypes, storage, cross-script globals and global writes. It verifies function hoisting before the first `LocalStorageManager` statement and rejects preexisting global values or accessors. Node's synthetic VM global marks its native function-declaration properties configurable, unlike Chromium; the Node comparison excludes that one descriptor bit and the Chrome test asserts all three descriptor bits exactly.

The full fixture was tested with the shared Chromium CDP endpoint at `127.0.0.1:9357`. An isolated native static server used port 8188, and an isolated STomp demo with `dist` linked to `full-prototype/` used port 8165. All these processes are test-only and are not production services.

```sh
ESTROGEN_CDP=http://127.0.0.1:9357 \
STOMP_CLASSIC_NATIVE_ORIGIN=http://127.0.0.1:8188 \
STOMP_CLASSIC_CANDIDATE_ORIGIN=http://127.0.0.1:8165 \
STOMP_CLASSIC_CANDIDATE_PREFIX=/stomp \
node npm/estrogen/test/stomp-classic-globals-parity.mjs
```

Both native and VM Chrome cases passed. All six 2048 constructors and Tetris `Stats` have global descriptors `{ writable: true, enumerable: true, configurable: false }` and their expected `.name` values. A bare global assignment changes the property, a delete attempt fails, and restoration works. 2048 rendered tiles, processed four arrow moves, saved its grid to local storage and restarted to two tiles. Tetris started on Space, accepted movement and rotation keys, ran `Stats.update()` and kept its canvas active. There were no page exceptions. The logs are `parity.log` and `full-pure-vm-gameplay.log` in the fixture.

The full STomp demo also passed real proxied HTML and a subsequent `/payload` fetch through its Wisp relay using the existing `npm/estrogen/test/stomp-proxy-browser.mjs`. The service-worker SHA256 remained `37f1fbd3c3ad2d08d775f1d4c84a5b5000994034c1a43578dce0671f3d888f86`. The VM build's successful proxied route was `/stomp/RgZOrOmF/html/7vo7T2-gTwVPSfRMSYmWkb-v7tAoVNU`; see `full-pure-vm-wisp.log`. These are test results for the isolated build, not a production deployment.

## Unsupported classic-script semantics

The generic VM compiler still declines top-level classic `var`, function, class and lexical declarations because a script's environment record is shared across script tags. The packaged seven avoid that compiler limitation only for their audited declaration shapes and fixed loading order. The packaging mechanism is not a general replacement for native script declaration instantiation.

There is a concrete cross-script lexical counterexample. Native script one executes `let sharedLexical = 40;` and native script two evaluates `globalThis.__lexicalResult = sharedLexical + 2;`, returning 42. Compiling only script two to the VM instead produces `ReferenceError: sharedLexical is not defined`, since the global lexical environment binding is not a property of `globalThis`. The test records the failure, rather than claiming global lexical parity. Native script TDZ checks separately still behave correctly.

Other forms excluded from this packaging contract include Annex B block-level functions, arbitrary top-level `var` groups, top-level `let`/`const`/class declarations, incompatible existing global accessors, dynamically inserted preceding lexical declarations, and unknown script order. Reflection through `Function.prototype.toString()` also returns VM wrapper source rather than the original constructor source. The current 2048/Tetris game code neither requires an external lexical binding nor relies on original constructor source text. Those limitations prevent using this packaging mode on unrelated classic scripts without a new audit and parity tests.

**Release status:** The pinned isolated STomp distribution meets the unchanged 38/38 strict VM asset gate and its exercised browser and Wisp tests. No consumer changes, commits, pushes or deployments were made. Any production use should preserve the pinned source contract, rerun the strict build and game tests, and test the real consumer integration independently. Generic classic-script support remains unfinished.
