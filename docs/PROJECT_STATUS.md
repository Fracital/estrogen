# Project status

## Completed baseline

estro.help production was redeployed from `96edbc4` on 2026-11-23. The
playground reports whether each result came from the VM or fell back to the
literal pool, and its browser smoke test requires the default sample to compile
to the VM. Deployment is separate from source work and requires the user's
authorization. Rebuild the release CLI and run the site's VM verifier before
any new deployment.

The shared cloak and live injector implementation is being developed as
uncommitted changes on top of that baseline. See [CLOAK.md](./CLOAK.md) for
the API, CLI, configuration and compatibility requirements. Do not publish it
as finished without testing the actual framework integrations.

## Remaining compatibility work

- Consumer source changes have now been made in both sibling checkouts.
  website2's Astro SSR middleware and key markup use shared request-local
  encryption, while its original `<span>` text/link hosts, closed shadow roots
  and Astro navigation still work through shared decrypt and render helpers.
  Its complete SDK and Astro build passed with Node 24: 156 checked files,
  zero errors or warnings. Real SSR markup contained per-request key and
  ciphertext, and Node crypto decrypted a rendered title and URL correctly.
  The latest build checked 157 files with zero errors or warnings. A new
  `npm run test:cloak-browser` script passed in real Chrome against the live
  SSR app: the /uv site config decrypted, native span hosts revealed text in
  a closed shadow root, FAQ links opened new tabs on middle/Ctrl-click, a
  normal click navigated via Astro to /faq, keys rotated across pages, and
  there were no JavaScript page errors.
  The latest consumer uses the public `@sysce/estrogen/cloak/span` client
  rather than separate local link and text walkers. Its SDK, 157-file Astro
  check and complete production build exit zero under Node 24. The original
  top-level `runtime.js` import in `astro.config.mjs` caused a build-time
  startup side effect and a segmentation fault after the `Complete!` message.
  That import now happens only from the `astro:server:setup` dev hook. The
  development server and Chrome navigation smoke passed after the change.
- Fracital's React HolyText, HolyRich, HolyDynamic, HolyProse, HolyInput,
  HolyLink, attribute hooks, server encryption and string registry now use
  shared cloak helpers. Provider callbacks preserve the existing
  `__FRX_EC_KEY__` and `__FRX_STRINGS__` globals and closed decoy shadow root.
  Its per-domain loader paths and Ctrl+E entry remain unchanged. The isolated
  esbuild, React 19 SSR, server AES decrypt and host-path checks passed. With
  an installation workaround for the original pinned EpoxyTransport Git
  dependency, `npm test` passed 22/22 and `npm run build` passed Vite, file
  pruning, 107 JS and two HTML obfuscations, canary scan (zero leaks) and
  dist reference checks (288 files, 16 tokens). TypeScript reported 19
  pre-existing unused declarations but no migration errors. Clean `npm ci`
  with lifecycle scripts also passed after replacing the EpoxyTransport Git
  dependency URL with an immutable tarball URL for the **same Git commit**.
  Its built JS and wasm files were checked byte-for-byte against the original
  Git package. The original Git package prepare error was caused by a missing
  `epoxy-tls/client/package.json`; the tarball preserves runtime code without
  relying on that prepare step.
  A real Chrome run against the protected site returned HTTP 200 on the direct
  `fracital.dev` host with rendered native cloak hosts and decrypted labels in
  the accessibility tree, no page exceptions, and ready app/proxy state. A
  second host preserved the decoy page until Ctrl+E, then mounted a working
  closed-root overlay with the per-host loader. This used a temporary decoy
  fixture because the local Catamount source was not built. A subsequent QA
  run closed this gap by copying the actual Catamount Astro source to a
  disposable Fracital directory and compiling all 11 pages. Real HTML/CSS
  assets and the per-host loader returned HTTP 200. Chromium confirmed the
  decoy's plain-load concealment, Ctrl+E closed-root app, original title and
  working direct-host native text/link without errors. This does not test
  the live deployed Catamount domain. The original service-worker
  enabled browser path was required; a first test attempt with service workers
  blocked produced a harness-only `registration.update` error.
- Both consumers reference a self-contained `vendor/sysce-estrogen-0.1.0.tgz`
  package through `file:` dependencies and matching lock entries. The archive
  includes the host key and string-map providers and the public Astro span
  client. Both archives now match the newer estrogen package SHA256
  `96805330b2c5ac1caa9326c69bcf85ff9d474d3c74546dea9aec60d61faced37`.
  They are snapshots; rebuild both when the shared source changes. Previous staged
  patches in [migrations](./migrations/README.md) remain as review reference,
  but the live checkout changes cover more files than those patches.
- The shared browser tests cover a bundled React injector app, Preact,
  Vue, Solid and Svelte cloaked text, encrypted links, hydration and keyboard
  behavior. An Astro static build fixture also passes in Chrome with real
  ciphertext, a request key and encrypted links, without plaintext in the
  generated HTML. Perform fuller application SSR and hydration checks for
  each consuming framework.
  Shared Astro components now auto-encrypt `text` and `href` from the
  request-local encryptor, follow `Astro.locals.isMainWebsite` by default and
  throw if cloaked plaintext has no encryptor. `spanHost` keeps website2's
  original native span structure and binds client links through Astro
  navigation. The Node tests check encrypted output and key rotation, while
  the built fixture passes a real-Chrome test for native spans, slotted labels
  and the main-domain branch. `test:astro` rebuilds the npm package first.
  The span client also handles an Astro DOM morph that keeps the same host:
  it refreshes the existing closed root and link handler URL when the page
  key and ciphertext change. Chrome verifies both changes without duplicate
  handlers. The text tripwire still checks `navigator.webdriver`; link
  binding remains active, matching website2's previous link behavior.
  Astro also tests native plain-site elements, retained HTML attributes,
  encrypted link labels and key rotation after `astro:page-load`. The shared
  AES-256-CBC key and ciphertext format matches website2 and Fracital's
  `node:crypto` implementation.
- Fracital's `public/libs/filer.min.js` and powerMouse's
  `dist/serviceWorker.js` now have an explicit real-Chrome startup parity
  check in `npm/estrogen/test/vm-browser-compat.mjs`: the native and VM builds
  expose the same Filer global keys and both versions of the service worker
  register and become active. Filer's actual write/read/stat operations also
  match in both versions. Both workers control their test pages and successfully
  pass through a same-origin fetch with the same HTTP status and content.
  Further integration tests now cover real network traffic. The new
  `vm-wisp-browser.mjs` uses a local holyWisp relay with loopback TCP echo and
  checks a real Wisp CONNECT+DATA exchange in native and VM Chrome contexts.
  The `stomp-proxy-browser.mjs` test goes through the actual STomp navigation,
  service-worker URL rewrite and Wisp HTTP transport to an isolated upstream
  page. The page makes a second HTTP fetch, and both the original and
  VM-transformed powerMouse service workers return the correct payload with
  zero browser errors or failed requests. The script checks the served worker
  SHA256 so a native build cannot accidentally satisfy the VM test. Both
  variants passed on November 22; other Wisp protocol modes still use
  powerMouse's own test suites.
  The private root `package.json` exposes the Wisp, full STomp and Fracital
  browser tests as `test:vm-wisp`, `test:stomp-browser` and
  `test:fracital-browser`. These require isolated local server fixtures and
  connect to an existing Chrome debug endpoint. Their source files are not
  part of the consumer npm tarball, which remains identical in both sites.
- VM work on this branch adds `for await` destructuring and assignment heads,
  optional chaining into private fields, labeled jumps across bare catches,
  and async generators with live try/finally and iterator cleanup across
  `await` and `yield`. Async generators also implement `yield*` for synchronous
  and asynchronous delegates, forwarding `next`, `throw` and `return` through
  the native async iterator protocol. Async generator yields and returns await
  promise values. The Node parity fixtures exercise these cases.
- For 0.5.8, async generators and `for await` no longer decline anywhere:
  `yield*` runs the spec's async delegation loop in the driver instead of a
  native helper generator, which removes an extra microtask per step; a
  top-level `for await` in a module compiles; and `for await` reads `next`
  once, rejects a result that is not an object with V8's message, closes
  through GetMethod, and wraps sync iterables per
  %AsyncFromSyncIteratorPrototype%, closing them on a rejected value.
  `tests/vm_async_generator_parity.rs` compares 163 cases with native Node 24,
  logging every `next`, `throw` and `return` call, every finally entry and a
  chain of microtask ticks, and asserts none declines.
- The pruned runtime each VM chunk inlines no longer grows with features the
  chunk does not use. At 0a17913 every chunk carried the sync generator,
  async function and async generator drivers, `buildClass`, the async
  iterator helpers, the label walk, every inline `runFrame` case and the
  opcode declaration, whatever its program held. Program features now gate
  them beside opcodes (`FEATURES` in `vm/program.rs`): a driver goes with
  its function kind, the label walk with a derived label, the site decoder
  with a shipped `e` string, and the classic, import and export wrapper
  parts with the options the wrapper passes. `// Pruned with` markers work
  at any depth and take `A+B` for a fused pair, and `inline_opcodes`
  replaces each `OP_` binding with its number. The website2 classic script
  `CwGSY61x.js` (326 bytes) comes out at 20906 bytes, down from 35660 at
  0a17913 and 27961 at 0.5.7, all with the same seed; the vibeOS babel chunk
  comes out at 1214015 bytes, down from 1225750. Its babel still transforms
  a test input to the same output as the unprotected chunk.
  `tests/vm_runtime_pruning.rs` runs one program per gated part through the
  chunk's own pruned runtime against native Node, and
  `no_pruned_runtime_reads_a_dropped_helper` checks that no kept part reads
  a dropped one. See docs/SHIELD-VM.md.
- Orphan `.map` assets are removed from served builds, and `--check` detects
  leftover maps. Private source maps must be outside the dist directory; that
  path is validated before rewriting any files. Filenames with spaces already
  have regression coverage.
- The candidate audit now runs `.mjs` inputs in explicit module mode. The
  prior private-field optional-chain fallback was a harness error: the classic
  script guard rejected its top-level class. With the correct mode, that case
  compiles and matches native Node. The audit passes **18 native versus VM
  cases** under both Node 20 and Node 24, with no fallbacks for accepted syntax.
  The other two candidates, decorators and optional assignment targets, are
  rejected by both versions of native Node and are not VM parity failures.
  The VM's TypeError messages match V8 for calls and constructs of a
  non-function, property reads of null and undefined, array destructuring of a
  non-iterable (declarations, assignments, nested patterns, parameters and
  `for...of` heads), object destructuring of null and undefined, `yield*` on a
  non-iterable in sync and async generators, spread of a non-iterable in
  array literals, calls, constructs and `super(...)`, the iterator protocol's
  checks (`Iterator result 1 is not an object`, a `next`, `throw` or `return`
  that is not callable, `The iterator does not provide a 'throw' method.`),
  a class constructor called without `new`, `this` before `super()`, a
  derived constructor that returns a primitive, and private member access
  (`#p in 1`, a getter-only or setter-only accessor, a private method write).
  `crates/estrogen-core/src/vm/call_site.rs` ports V8's `CallPrinter` and the
  parser's constant folding, so `(1 + 2)()` reads "3 is not a function".
  Most call and construct sites ship no label: the runtime rebuilds it from
  the bytecode when the site throws, by the walk `vm/derive.rs` runs at build
  time, with the slot names it prints in the program's `N` string. A label
  the walk cannot rebuild sits once in the program's `L` table, and a
  function's `e` string gives each site opcode its source (derived, typed
  fallback or a stored label), in code order with no offsets. On the vibeOS
  babel chunk 32128 of 32241 labeled sites derive their label.
  `tests/vm_error_message_parity.rs` compares the class and exact
  message of 482 cases against native Node, with callable names kept and
  dropped. A chunk that drops callable names also leaves out any label that
  prints a reference to a function or class binding, resolved by scope, so
  36 cases such as `const [a] = f()` (V8: "f is not a function or its return
  value is not iterable") get V8's typed fallback ("object is not iterable
  (cannot read property Symbol(Symbol.iterator))") there, and a class called
  without `new` reads "Class constructors cannot be invoked without 'new'".
  Ten more print the unnamed text there: a TDZ read of a class or function
  binding, and the heritage, super constructor and brand messages that name
  a class.
  Object destructuring gained one opcode, `REQUIRE_OBJECT`: before it,
  `const {} = null` and `const { ...r } = null` did not throw, and a computed
  key ran before the null check. Labels over 128 characters use the typed
  fallback. A temporal dead zone read names its binding where a read can
  reach it, `new` of a class that extends `null` throws, `extends` a value
  that is not a constructor gets V8's message, and the heritage check runs
  after the computed keys, as in V8. `super(...x)` skips default
  constructors as V8 does, so a parent chain of default constructors leaves
  the spread unread. A parameter default that reads a later parameter
  (`function f(a = b, b)`) throws, a generator binds its parameters at the
  call, and a sloppy function with plain parameters maps `arguments`.
  `tests/vm_class_param_parity.rs` checks these against native Node. Still
  unmatched: a VM function that is not a constructor prints as
  `function f() { [native code] }` in the heritage message unless the chunk
  keeps its source, a bound or proxied `super()` target and a function
  renamed through `Object.defineProperty` print a different name than V8,
  a native class with a default constructor is not skipped, and the skip
  holds through a write that puts the same function back on
  `Array.prototype[Symbol.iterator]`, which breaks V8's protector. Direct eval still declines to the literal-pool pass. Every `break`,
  `continue` and `return` that crosses finally blocks or open iterators, or
  leaves a finally body, now compiles; `tests/vm_abrupt_completion_parity.rs`
  checks 110 such programs against native Node, including `return()` call
  order and finally order. The default wasm name and base64 behavior was
  audited against Fracital 7be9e2c in bug 56: `wasm_names` defaults to
  `["wisp"]`, embedded base64 wasm gets the `.wasm` mapping, and epoxy-tls
  2.1.19-1 and libcurl.js 0.7.4 map byte for byte as the reference maps them.
  A `data:` module import in the VM parity fixtures contained two raw ternary
  `?` characters. Node 20 treated the first as a URL query delimiter and
  truncated the source. The test now encodes them as `%3F` and passes under
  Node 20 along with the complete Rust suite.
- The class and `super` forms that declined now compile: computed `super`
  members (`super[k]`, `super[k]()`), compound, logical, update and
  destructuring writes through `super` (including `for (super.x of ...)`
  heads), optional chains and tagged templates on a `super` member, `super`
  in object literal methods, getters and setters, and an anonymous class or
  function named from a computed object key, a computed class field key, or a
  default value. `tests/vm_super_class_parity.rs` compares 40 programs
  against native Node, logging each key conversion, getter, setter and
  iterator step, in strict and sloppy code, with symbol keys, getters and
  setters on the base, null prototypes and thrown errors, and fails on any
  decline. Two opcodes were added at the end of the list: `MAKE_METHOD`, which
  gives an object literal method the literal as its home object, and
  `SUPER_SET_DYN_SLOPPY`, the sloppy form of the existing `SUPER_SET_DYN`.
  The shield's `SUPER_GET_DYN` and `SUPER_SET_DYN` now have handlers. A
  static field initializer now looks up `super` through the class instead of
  the prototype, and `super.x` before `super()` throws V8's ReferenceError.
  Decorators stay out of scope, since Node 24 rejects them.
- The remaining statement declines now compile, and four silent miscompiles
  are fixed. `tests/vm_statement_parity.rs` compares 142 programs with native
  Node 24, logging evaluation order, values and each thrown error's class and
  message, and fails on any decline:
  - `for (let ...)` with a closure in its head, test, update or body follows
    CreatePerIterationEnvironment: the bindings are copied into a new scope
    after the head and before each update. A head closure used to see the
    running binding (`for (let i = 0, f = () => i; ...)` read 0, 1, 2
    instead of 0, 0, 0), and an update closure declined.
  - `using` and `await using` in blocks, function bodies, module top levels
    and `for`, `for`/`of` and `for await` heads, with disposal order,
    `SuppressedError` chains, V8's messages and the microtask order of each
    await DisposeResources takes. They declined before. (A `using` directly
    in a case clause is a syntax error in Node 24.)
  - `++`/`--` on a BigInt identifier, member, private field or `super`
    member. It used to throw "Cannot convert a BigInt value to a number".
  - Sloppy block-level functions (Annex B.3.3) in functions, which used to
    bind only the block (`typeof f` after the block read `undefined`), and in
    classic scripts, `if (x) function f() {}`, labeled function declarations
    and function declarations in switch cases, which declined.
  - A classic global named like a builtin the wrapper reads (`JSON`,
    `Object`, `Promise`, `atob`): the helpers get the builtin as a parameter.
  - A top-level-await chunk of unknown kind with top-level declarations runs
    as a module. A module's write to an undeclared name now throws a
    ReferenceError; it used to create a global.
  - Fractional, exponent, hex and BigInt literal keys in object patterns and
    assignment patterns, and calls and tagged templates through a
    parenthesized optional chain (`(a?.b)()`), which declined. Method keys,
    other tagged templates and `yield` already compiled and match.

  Opcodes appended to the list: `TO_NUMERIC`, `INC`, `DEC`, `USING_ADD`,
  `DISPOSE` and `DEFINE_GLOBAL_FUNC`. The full minified runtime grew from
  41935 to 43762 bytes; a chunk's pruned runtime carries a handler only when
  the chunk uses its opcode. Direct eval and `with` still decline.

- Array destructuring now closes an unfinished iterator, as IteratorClose
  does, in declarations, assignments, nested patterns, parameters, catch
  parameters and `for...of` and `for...in` heads. Before, no pattern called
  `return()`, an elision read the result's `value`, a pattern kept calling
  `next` after the iterator finished, and a member target such as
  `[o.p.x] = it` evaluated its object after the step instead of before it.
  A `for...of` head whose setter, reference or pattern threw left the loop's
  iterator open. `delete super.x` and `delete super[k]` declined and now
  throw V8's ReferenceError after a computed key evaluates. A sync `yield*`
  read the delegate's `next` on every step, copied each result (reading its
  `value`), and threw a non-iterable operand out of the generator instead of
  at the yield*, where a `try` around it catches it. Three opcodes were
  appended after `DEFINE_GLOBAL_FUNC`: `ITER_SKIP` for an elision,
  `ITER_CLOSE` for the end of an array pattern, and `DELETE_SUPER`. The full
  minified runtime grew from 44252 to 44609 bytes.
  `tests/vm_iterator_close_parity.rs` compares 143 programs against native
  Node 24, logging every `Symbol.iterator`, `next`, `done`, `value` and
  `return` read and call, including the built-in Array, String, Map and Set
  iterators, spread and `Array.from`, and fails on any decline.
- A VM module now reads and writes a classic script's top-level `let`,
  `const` and `class`. It looked free names up on `globalThis`, which does not
  hold them: a read threw "x is not defined", a write threw instead of
  assigning, and a `const` write threw a ReferenceError instead of
  "Assignment to constant variable." The runtime still tries the global
  object first. Only on a miss, where the old code threw, it gets a native
  accessor from an indirect eval, cached by constant index, which resolves
  through the global environment as the module would (see "Free names in a
  module" in [SHIELD-VM.md](SHIELD-VM.md)). A module that worked before makes
  no eval call, so a CSP without `'unsafe-eval'` sees no new refused eval.
  Where eval is blocked, a miss throws the old ReferenceError. Still
  unmatched, by that rule: `typeof` of a name only a global lexical binding
  holds reads `"undefined"`, and a lexical binding that shadows a global
  object property reads the property. Two opcodes were appended after
  `DELETE_SUPER`: `LOAD_MODULE_GLOBAL` and `STORE_MODULE_GLOBAL`. A write to an
  imported binding now throws V8's "Assignment to constant variable." The
  full minified runtime grew from 44609 to 45212 bytes; a module chunk grows
  by 29 to 448 bytes (6 to 155 gzip) on the bench workloads, and a classic
  chunk does not change. `tests/vm_global_lexical_parity.rs` runs 13
  multi-script sequences against native Node 24 in two realms (26 runs). 22
  runs match native, where 18 differed before the change, and 4 are the two
  documented differences, asserted to give the old result. It also checks the
  fallback with eval blocked two ways, and counts eval calls to prove a module
  with only global object hits and `typeof` misses makes none. A VM classic
  script already resolved these names through its native accessor table, and
  the test covers it too.

### Verified Astro module scope

Rollup's main client chunk uses top-level `var` but can omit all native
`import` and `export` declarations. The VM cannot safely infer whether such a
file runs as a module or a classic script. Explicit `[options].module_globs`,
the repeatable `--module-glob`, and npm `moduleGlobs` now mark known ES-module
outputs. Defaults remain unchanged; classic scripts that export page globals
still decline VM compilation where needed. `web/astro.config.mjs` sets
`moduleGlobs: ['_astro/*.js']`, which matches Astro-generated module assets
but not the separate classic scripts or service worker.

The optimized release CLI and a fresh release wasm build passed estro.help's
`ESTROGEN_REQUIRE_FULL_VM=1` verifier: **6 of 6** JavaScript assets,
348,092 of 348,092 emitted JS bytes compiled to VM bytecode, zero literal-pool
fallbacks. The site also passed a Chrome smoke test that loaded the compiled
entry, initialized wasm, opened CodeMirror and produced output from the
Obfuscate button. The production build script now sets
`ESTROGEN_REQUIRE_FULL_VM=1` so any future fallback fails that build.
Use `ESTROGEN_CDP=http://127.0.0.1:9357 npm --prefix web run test:browser`
to exercise the built site in an existing Chrome debug tab. Rebuild the
release CLI before deploying a new site release. This local release was not
published or deployed.
The VM's explicit-module path now supports top-level `var` without leaking
global bindings; its classic-script path still declines and preserves those
globals. The test previously expecting a module-level `var` to decline was
updated to test both behaviors separately, with Rust parity checks passing.

### Local verification after consumer migrations

After upgrading both consumer archives and the public span-host runtime,
website2 passed a complete SDK and Astro build, its 157-file type check, and
Chrome navigation checks. Its Astro configuration no longer imports the full
dev runtime at build-module scope. This eliminated a shutdown segmentation
fault without changing the dev server routing hook.

Fracital passed clean npm installation, 22 unit tests and its complete
protected build with zero plaintext leaks. The original Catamount Astro
source was built in a disposable QA copy (11 static routes) and served as the
real local decoy with host-specific loader paths. Chrome confirmed the actual
site assets and title, plain-load concealment, Ctrl+E closed-root access and
direct-host native text/link rendering without page exceptions. This does
not establish live production-domain behavior.

The web lockfile was also repaired to include `@noble/ciphers@1.3.0` for the
local shared package. The optimized native CLI was rebuilt, and a fresh
enforced VM build of the web site verified **6/6** JavaScript assets,
**345,144/345,144** JS bytes, and **zero** fallback chunks. The site entry
matched native Node execution, and Chrome passed the WebAssembly, CodeMirror
and Obfuscate smoke. All five shared Chrome suites, the Rust tests, Clippy,
rustfmt and Prettier checks passed in this workspace. The earlier 346,300
byte check used the existing WASM files; the latest 345,144-byte total is
from the complete `npm run build` pipeline, which regenerated the WASM output
with the matching `wasm-bindgen-cli` 0.2.105. The pinned Rust toolchain now
includes `wasm32-unknown-unknown`. The earlier 348,092-byte result was from
another preceding build.

## Testing and release rules

Run `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`,
`npm --prefix npm/estrogen run typecheck` and `npm run format:check` before
handoff. Run `npm --prefix npm/estrogen run test:cloak` for the shared cloak
tests. Any VM opcode/format changes also need the layout arity test and Node
execution parity. Browser-sensitive changes need a real browser check.

The Astro demo site uses `target/release/estrogen` in its build. To validate
a new site release, first build the release CLI, then run the site's Astro
build and `scripts/verify-vm.mjs`. The 2026-11-23 deployment was
`https://be4f1fa5.estro-help.pages.dev`; do not assume this URL remains the
latest production deployment without checking the Cloudflare project.

No commits or deployments are authorized by this status document.

## Cross-site proxy coverage, November 22

All five README proxy products now have local source-build and/or real Chrome
integration checks. See [PROXY_COVERAGE.md](./PROXY_COVERAGE.md) for the
complete verified site-by-site matrix, the all-decoy route inventory, browser
results, and the remaining VM fallback reasons. Zero unprotected JavaScript
is distinct from zero VM fallback: tests now enforce and report both. The
full-distribution migrations are QA experiments and have not been deployed.

## Full VM cross-site final state, November 22

Latest estro.help strict release and Chrome smoke pass: 6/6 VM
JS assets, 348,095/348,095 emitted JS bytes and zero fallbacks.
An isolated website2 build has 169/169 built JS assets in VM
and real browser UV/Scramjet Example Domain navigation passes
with a stable proxy global identifiers compatibility option.
The original website2 checkout is unchanged.

Fracital's newest canary-clean hybrid has 222/238 original JS in VM,
all 70 app chunks VM, 16 protected fallback, zero canaries and
300 file references verified. Chrome direct and host-aware Catamount Ctrl+E
pass, as do real Scramjet and Ultraviolet upstream navigation over Wisp;
its strict all-VM gate still fails. STomp reaches 31/38 VM with its original
document injector compiled and Wisp navigation passing, leaving seven
classic 2048/Tetris global scripts as protected native fallback;
SystemYA's newer isolated build has 46/48 VM and 2 protected fallback,
with five-route native/VM static Chrome parity passing; abstract v2 now
has 73/73 Vite application chunks VM including KaTeX, with 96/96 served JS
protected and both Chrome proxy engines passing. SystemYA's live edge backend
is absent from the local fixture, and one exploratory run observed a
non-reproduced controller error during app navigation.
See PROXY_COVERAGE.md for source, browser and outstanding risks.
All are local experiments, not live deployments.
