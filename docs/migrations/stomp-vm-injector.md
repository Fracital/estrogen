# STomp injectDocument VM parity, November 22, 2026

The full VM build of `injectDocument.js` failed while applying document hooks to a page reached through a real Wisp relay. The cause is the VM's missing function-name inference for an object method declared under a computed property key. A patch to the isolated input bundle that sets the hook function's name makes the same VM-compiled injector navigate successfully. The original STomp repository, Estrogen Rust files and the working 30/38 distribution were not modified.

## Reproduction and cause

`target/consumer-integration/stomp-full-vm-repo/src/inject/modules/Reflection.ts` installs a hook for `TypedArray.from` at lines 670 to 692:

```ts
const name = 'from';
const hook = {
	[name](items: unknown, ...rest: unknown[]) {
		/* body omitted */
	},
}[name];
install(typedArray, hook, true);
```

`install` reads `hook.name` to look up the native method before calling `ProxyModule.mirrorAttributes(native, hook)`. Native JavaScript sets `hook.name` to `from`. The VM produces an empty string, so the lookup becomes `typedArray['']`, which is `undefined`. `mirrorSource` then reads `from.toString` and throws. The exception occurs after Wisp has delivered upstream HTML, during application of STomp's document hooks.

An isolated VM instrumentation script at `target/consumer-integration/stomp-parity-repo/trace-injector.mjs` recorded the following actual Chrome call sequence from `stomp-parity-propertytrace.log`:

| VM function                                   | Actual inputs                                      | Result                                    |
| --------------------------------------------- | -------------------------------------------------- | ----------------------------------------- |
| `Reflection.install`, bytecode function 1446  | holder `TypedArray`, hook.name `''`, `length=true` | `typeof holder[hook.name]` is `undefined` |
| `ProxyModule.mirrorAttributes`, function 1037 | `(undefined, function)`                            | Calls mirrorSource                        |
| `ProxyModule.mirrorSource`, function 1038     | `(undefined, function)`                            | Member read `toString` fails at VM PC 50  |

The original `Cannot read properties of undefined (reading 'toString')` error and the error with instrumentation have the same cause. The earlier `Reflect.apply` recursion has already been addressed by the VM's native Reflect.apply snapshot.

The minimal parity regression is in `npm/estrogen/test/stomp-injector-parity.mjs`. It runs native and VM outputs in separate Node VM contexts. Before the compiler fix, six checks show missing name inference: a string computed method (`from` versus `''`), numeric computed method (`42` versus `''`), Symbol computed method (`[fetch]` versus `''`), computed getter/setter (`get state` and `set state` versus empty names), computed data-property anonymous function/arrow (`state` versus `''`), and the STomp installer call (`TypeError: bad hook key`). An explicit `Reflect.defineProperty(hook, 'name', { value: name, configurable: true })` passes native/VM parity. Three unrelated direct class method and wrapper checks also pass.

Run the strict regression gate from `/estrogen`:

```sh
node npm/estrogen/test/stomp-injector-parity.mjs
```

It currently exits 1 for the six real mismatches. To confirm no additional regression while the VM compiler work is pending:

```sh
STOMP_EXPECT_CURRENT_FAILURE=1 node npm/estrogen/test/stomp-injector-parity.mjs
```

This mode permits only the six named computed-method failures. Both commands require `target/debug/estrogen`, or set `ESTROGEN_BIN` to a different tested binary.

## Full browser and Wisp validation

An independent STomp fixture uses `target/consumer-integration/stomp-parity-repo` with its `dist` link pointing to `stomp-parity-dist`. The demo server listens on port 8155 with `STOMP_DIALING=0` and `WISP_ALLOW_LOOPBACK=1`. The browser tests reuse the shared Chromium CDP endpoint on port 9357. The classic route setting is required because the existing browser test expects `/stomp/` URLs.

The same browser test and server were used for these three runs:

| Injector served by the fixture                                         | HTML and `/payload` through Wisp | Browser result                                  |
| ---------------------------------------------------------------------- | -------------------------------- | ----------------------------------------------- |
| Copied native `powermouse/dist/injectDocument.js`                      | Both received                    | Pass                                            |
| VM `stomp-inject-debug/injectDocument.js` after nativeReflectApply fix | HTML received, payload absent    | Fail, empty hook.name and undefined `.toString` |
| VM `stomp-parity-computed-fix/injectDocument.js`                       | Both received                    | Pass                                            |

The source-level workaround is reproducible using the isolated script:

```sh
node target/consumer-integration/stomp-parity-repo/patch-computed-name.mjs \
	target/consumer-integration/powermouse/dist/injectDocument.js \
	target/consumer-integration/stomp-parity-computed-fix/injectDocument.js
target/debug/estrogen -j 1 target/consumer-integration/stomp-parity-computed-fix
```

The script replaces one minified expression and sets the generated method's `name` to its computed key using `Object.defineProperty`. This affects the typed-array `from` and array `fromAsync` hook sites, not the Rust VM or consumer. The output was copied into the isolated `stomp-parity-dist/injectDocument.js` for the browser run. Other served files were taken from the working 30/38 output. The browser test was:

```sh
STOMP_TEST_ORIGIN=http://127.0.0.1:8155 \
STOMP_TEST_REPO=/home/dev/src/estrogen/target/consumer-integration/stomp-parity-repo \
ESTROGEN_CDP=http://127.0.0.1:9357 \
node npm/estrogen/test/stomp-proxy-browser.mjs
```

`stomp-parity-native-classic.log` and `stomp-parity-computed-fix-browser.log` both report `PASS STomp Wisp`, including upstream HTML and follow-up `/payload`. The native and patched VM runs served the identical service-worker SHA256 `37f1fbd3c3ad2d08d775f1d4c84a5b5000994034c1a43578dce0671f3d888f86`. The patched VM used a proxied `/stomp/ElPrxk8A/html/...` route. No full replacement of the safe distribution was attempted.

## Compiler fix target

The relevant compiler path is `crates/estrogen-core/src/vm/compiler.rs` around the object expression handling at lines 2442 to 2525. Static keys use `compile_named_expr`; computed properties call `compile_expr` then `OBJ_SET_DYN`. The VM runtime handles `OBJ_SET_DYN`, `OBJ_DEFINE_GETTER_DYN` and `OBJ_DEFINE_SETTER_DYN` in `crates/estrogen-core/src/vm/runtime.js` around lines 1034 to 1092 without applying inferred function names.

The fix needs the ECMAScript `SetFunctionName` behavior for an anonymous object method, anonymous function or arrow in a computed data property, and computed accessor. Derive the name from the evaluated property key once: strings remain strings, numbers convert to string keys, and Symbols use their bracketed descriptions. Getter and setter names use the `get ` and `set ` prefixes. Preserve names for functions passed by reference, handle the normal static-key path, and keep the computed key's evaluation order and side effects. A distinct VM instruction or an explicit compiler-emitted naming flag would avoid renaming unrelated object data values.

The full browser workaround verifies that restoring the missing method name is enough to fix the observed STomp injector boot failure. The compiler must still pass native/VM parity across the regression matrix. Real navigation alone is not proof of coverage for every browser API or 100% VM coverage for the STomp distribution. The safe 30/38 build remains available. There were no commits, pushes or deployments.

## Permanent core fix and retest

After the fixture-only workaround isolated the cause, the VM gained
`SET_FUNCTION_NAME` with operand 0 for method/data-property functions,
1 for computed getters, and 2 for computed setters. Computed keys go through
native ECMAScript `ToPropertyKey` exactly once before naming and insertion,
preserving string, numeric and Symbol keys, prefixing accessor names and
leaving referenced functions' names unchanged. The runtime captures native
`Reflect.ownKeys` to perform key coercion without conflating Symbol and
string keys. The compiler emits the new instruction only where literal
function creation requires inferred names.

A follow-up native parity suite, `crates/estrogen-core/tests/vm_function_name_parity.rs`,
runs 26 cases in Node and found two more differences, both now fixed. A
method under a `Symbol()` key with no description was named `[]`; native
JavaScript names it `''`. A computed key ran its `toString` after the property
value evaluated, and class computed keys all evaluated before any converted;
native JavaScript converts each key as soon as it evaluates. The compiler now
emits a `TO_PROPERTY_KEY` instruction after every computed object, accessor
and class key, so key side effects run in native order.

The unmodified original `injectDocument.js` from
`target/consumer-integration/powermouse/dist/` was compiled directly with
the fixed Estrogen CLI, without the earlier source-level workaround. Strict
`node npm/estrogen/test/stomp-injector-parity.mjs` passes all ten scenarios,
including the six formerly failing computed-name cases.

The isolated replacement `stomp-corefix-dist/` differs from the previously
known-good STomp protected distribution only in the VM injector. A fresh
browser against a local Node/holyWisp demo at port 8156 passed real upstream
HTML and the `/payload` follow-up fetch while preserving the VM service
worker SHA256 `37f1fbd3c3ad2d08d775f1d4c84a5b5000994034c1a43578dce0671f3d888f86`.
Evidence: `stomp-corefix-inject/browser.log` and
`stomp-corefix-inject/coverage.json` under `target/consumer-integration/`.

The strict output inventory is now **38/38 JS protected, 31/38 VM, seven
protected native fallback**, zero unprotected, and **99.57% of original JS
bytes in VM**. The remaining files are six cross-file 2048 constructor
scripts and Tetris `stats.js`, which require real classic-script global
binding parity before safe VM conversion. That is separate work. The original
STomp source and deployment remain untouched; the old 30/38 safe output is
retained as a rollback baseline.
