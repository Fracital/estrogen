# Bugs

Every estrogen bug found while integrating it into the consumer sites, from any
session or person. Each entry names the symptom, a repro or the file, who found
it, and its state. New reports go at the end of the open list with the next
number. A fixed bug keeps its number and moves to the fixed list with the commit
and the release that carries it.

States: `open`, `in progress` (someone is on it), `fixed` (on main, not yet on
npm), `released`.

## Open

None.

## Release and infrastructure

These are not engine bugs, but they block or weaken a release.

- GitHub disabled Actions for the pushing account `haveajew`, so no workflow
  runs in Fracital/estrogen: no CI, no nightlies, no provenance. Releases are
  built on the devbox and published by hand with an OTP.
- npmjs.com has no trusted publisher for the six `@sysce` packages.
- The macOS binaries link against the MacOSX 11.3 SDK from a third-party
  GitHub mirror.
- zig 0.14.1 cannot find the macOS SDK libraries; the build pins zig 0.13.
- The root disk fills from stale `target/debug/build` hashes and breaks
  builds partway.

## Fixed

### 1. `--check` fails on markup and stylesheets with nothing to hide

- Found by: website2, Fracital and SystemYA integrations, 2026-11-23.
- Symptom: an HTML or SVG file no pass changed (a plain icon, a minified page)
  and an empty stylesheet counted as unprotected, so `--check` exited 2 on
  clean builds and on estrogen's own output.
- Fix: 8c7f6f9. They are skipped as `nothing to hide`; a JS chunk no pass
  changed still fails. Ships in 0.5.5.

### 2. A file no pass changed was never scanned for canaries

- Found by: estrogen session while fixing 1, 2026-11-23.
- Symptom: the untouched path returned before the canary scan, so an icon
  carrying a canary shipped from a normal run.
- Fix: 8c7f6f9. The scan runs first and fails closed. Ships in 0.5.5.

### 3. SVG optimization is not idempotent

- Found by: website2 and Fracital integrations, 2026-11-23.
- Symptom: a second run shrank some SVGs again and reported them as
  `obfuscated` (28 of 270 icons from three sites on a second pass, 1 on a
  third).
- Fix: 1bcaf4c. SVGO repeats until a pass no longer shrinks, at most 8 times.
  Ships in 0.5.5.

### 6. The npm page README and description drifted from the repository

- Found by: the user, 2026-11-23.
- Symptom: npm showed a separate launcher README with no benchmarks or
  comparison, and a description that did not mention the VM.
- Fix: b2aecd4. `npm/estrogen/scripts/readme.mjs` writes the package README
  from the repository README on prepack. Ships in 0.5.5.

### 7. A canary list as a plain array of strings is rejected with a confusing error

- Found by: estrogen session, 2026-11-23.
- Symptom: `--canary` with `["Fracital"]` failed with `invalid type: string,
expected a sequence`.
- Fix: 1bcaf4c. A bare array and plain string entries load, and a bad file
  names both shapes. Ships in 0.5.5.

### 8. `npm run format:check` fails on a local `.claude/settings.local.json`

- Found by: estrogen and disguised-numbers sessions, 2026-11-23.
- Fix: 1bcaf4c, added to `.prettierignore`.

### 9. cargo-xwin leaves `.intentionally-empty-file.o` in the checkout

- Fix: 1bcaf4c, gitignored.

### 19. `npm pack` of the launcher ships without `dist/`

- Found by: estrogen session packing 0.5.5, 2026-11-23.
- Symptom: `dist/` was built only in `prepublishOnly`, which runs for
  `npm publish` from the folder but not for `npm pack` or for publishing a
  packed tarball. The 0.5.5 launcher packed with 4 files instead of 140, with no
  Node API, plugins or cloak. 0.5.4 shipped whole only because `dist/` was
  already built in that checkout.
- Fix: `prepack` now runs `npm run build` before writing the README, and
  `prepublishOnly` is gone. The 0.5.5 tarball was rebuilt and checked before
  publishing.

### 20. Minify undid the hex number disguise

- Found by: disguised-numbers session, 2026-11-23.
- Symptom: `obf_number` in `crates/estrogen-core/src/pass/literals.rs` picked
  hex (`0x2a`), xor or sum per integer. The default minify step reprints with
  oxc_codegen, which prints each number in its shortest form, so a third of the
  disguised numbers shipped as plain literals. Repro: `export function f(){
return [42, 7, 1000, 3, 255, 65536, 12, 99]; }` with `--no-vm` printed bare
  `42` and `65536`.
- Fix: b059a99, already released in 0.5.4 before it was reported. The hex form is replaced by a subtraction (`(13754-13499)`); tests
  `every_number_disguise_is_exact_and_survives_the_minify_reprint` and
  `minified_build_keeps_every_number_disguise` fail on the old code.

### 21. A number disguise test passed whether or not numbers were disguised

- Found by: disguised-numbers session, 2026-11-23.
- Symptom: `numbers_and_booleans_are_disguised_but_keep_their_values` in
  `tests/node_decode.rs` accepted any `0x` in the output, and the decoder's own
  constants always contain `0x`.
- Fix: b059a99 with 20, released in 0.5.4; the test now looks for `^` or `-`.

### 12. Files estrogen skips are never scanned for canaries

- Found by: SystemYA integration (repro in its scratchpad `repro-canary/`) and
  the STomp demo integration, 2026-11-23.
- Symptom: a `.wasm`, a `.gz` or any other skipped type ships with a canary
  and the run and `--check` exit 0. In SystemYA this hides 134 of 255 hits (the
  two epoxy wasm files carry 67 each); the STomp demo's
  `adblock-snapshot.dat.gz` and test PEM certs leak the same way. Expected:
  every served file is scanned, `.gz` unpacked, and a hit fails closed.
- Fix: 55c4318, ships in 0.5.5. Every served file is scanned, skipped types and already obfuscated files included, with `.gz` unpacked; a served `.map` is left to the run, which deletes it.

### 13. The canary scan matches only the literal as written

- Found by: SystemYA integration, 2026-11-23.
- Symptom: a canary percent-encoded in an `href` (`%5F` for each `_`) or
  base64-encoded ships through the run and `--check` with exit 0. SystemYA's
  `check-leaks.mjs` matches plain, base64 (3 alignments, standard and
  URL-safe), URL-encoded and percent-decoded forms; estrogen matches only the
  first.
- Fix: 55c4318, ships in 0.5.5. Percent-decoded text and base64 at 3 alignments in both alphabets are matched.

### 22. Canary matching is case-sensitive and the docs do not say so

- Found by: website2 integration, 2026-11-23.
- Symptom: a list entry `scramjet` misses `Scramjet`, and `ALPHACANARY` passes
  a check for `alphacanary`. Neither CLI.md nor the JSON format mentions case.
- Fix: 55c4318, ships in 0.5.5. `--canary-ignore-case`, `"ignoreCase": true`, `[options] canary_ignore_case` and the Node option `canaryIgnoreCase`; exact case stays the default, and CLI.md says so.

### 24. A short canary can match VM output by chance

- Found by: website2 integration, 2026-11-23.
- Symptom: VM bytecode is base64-like text, so a 4 or 5 letter canary turns
  up by chance. website2's `/scram/scramjet_bundled.mjs` VM chunk contains
  `...Uwcc3lQK8VYbvp+rLmicxxYfEYKF0TSEcwispsZ/...`, which matches `wisp`; with
  10 MB of VM output a 5 letter canary hits about once per build. CLI.md and
  SHIELD-VM.md promise no canary plaintext in a VM chunk without this caveat.
  SystemYA requires 8 characters, or 5 with a non-base64 character. Ask: a
  minimum length, whole-word matching, or a warning.
- Fix: 55c4318, ships in 0.5.5. A canary under 8 bytes made only of base64 characters is ignored inside a run of 64 or more base64 characters and still fails anywhere else; it gets no base64 form.

### 27. Inline `<script>` bodies are protected only when they hold a canary

- Found by: Fracital integration, 2026-11-23.
- Symptom: an inline script with no canary ships byte for byte, a
  `type="module"` one included, and `-v` still reports the page as
  `obfuscated` because HTML minify changed it. With a canary in the body, the
  whole body gets the literal pool, never the VM, so the strict VM inventory
  never counts an inline script. Fracital's `index.html` registry script holds
  no canary after Fracital's own pass, so `__FRX_EC_KEY__`,
  `__FRX_STRINGS__` and `__FRX_CFG__` ship plain in `index.html` and the served
  app shell, with no workaround yet (Fracital commit 7be9e2c).
- Repro: `<script>window.__APP_KEY__="secretvalue";window.__APP_MAP__={"Fracital":"x"};</script><script type="module">const s="Fracital module";console.log(s)</script>`
  in `d/index.html`, `estrogen -v d`: both bodies unchanged. With
  `{"canaries":[{"value":"secretvalue"}]}` the first becomes a literal-pool
  decoder.
- Fix: 0e8e426, ships in 0.5.5. Every inline script of a JavaScript type is
  protected, canary or not: the literal pool by default, the VM with
  `--inline-vm`. The VM is opt-in because each inline VM chunk carries its own
  runtime (SystemYA's HTML: 16.5 KB gzip plain, 25 KB literal pool, 181 KB VM).

### 30. A `>` inside a quoted attribute ended the tag in the markup pass

- Found by: estrogen session testing 27 on SystemYA's native build,
  2026-11-23.
- Symptom: the markup pass ended `<script ...>` and `<meta ...>` at the first
  `>`, so Astro's `data-rules="[...q>s...]"` split the tag and the script body
  began inside the attribute. Before 27 this only mattered for a script holding
  a canary; after it, SystemYA's build failed with a parse error.
- Fix: 0e8e426. The tag end skips quoted attribute values.

### 26. Every protected file names estrogen and its domain

- Found by: Fracital integration, 2026-11-23.
- Symptom: each output file starts with
  `/* generated by https://estro.help */`, so every estrogen site, including a
  decoy loader, carries the same fingerprint and a domain. The audit scripts key
  on it. Ask: an option to drop or change the header, with another marker for
  the audits (the JSON report from 15).
- Fix: 8c1772e, ships in 0.5.5. `--marker <text>`
  (`[options] marker`, Node `marker`) replaces the header, and an empty value
  drops it. The live injector's fingerprint is 31.

### 15. No machine-readable report

- Found by: SystemYA integration, 2026-11-23.
- Symptom: gates parse `--verbose` text (`  unchanged   <path>`, the summary
  line) and cannot tell a canary failure from an unprotected file by exit code.
  VM coverage is checked by regex on the emitted code (the banner,
  `export const V=(function(){`, the classic shell stub), which breaks silently
  when the output format changes. Ask: `--report <file.json>` with each file's
  class (VM, VM with classic shell, shared runtime, fallback and its reason,
  skipped and why, nothing to hide) and every canary hit.
- Fix: 83e7499, ships in 0.5.5. `--report <file>` writes JSON with each file's
  protection (`vm`, `vm-classic`, `vm-shared`, `literals` with the fallback
  reason, `proxy`, `markup`, `minified`), every canary leak and each failed
  gate. `--require-vm` exits 4, `--max-function-source N` exits 5, a canary
  exits 3. See docs/CLI.md, JSON report.
- More from Fracital: `--check` over finished output lists every JS file as
  `already obfuscated`, VM or fallback alike, and the repo's own audit scripts
  guess (`includes('JSON.parse(')` overcounts vendor code). Asks: a
  `--require-vm` flag, and a `--max-function-source N` that fails the run,
  since `run-estrogen.mjs` parses the box-drawing warning to cap it at 5.
- Left: the protection is known only on the run that applies it. Over
  finished output a JS file is still `skipped` as `already obfuscated`, so run
  the gates in the build step, not as a second `--check`.

### 10. `test:fracital-browser` fails some reruns at the decoy title check

- Found by: Fracital re-gate, 0.5.4.
- Symptom: the app sets the title about 1 s after Ctrl+E, between the uncloak
  script's 500 ms resets, so the check races. It fails on every build,
  including the unobfuscated one.
- Fix: 547db68 and 8ddf4e8. 547db68 waited only for the decoy title, which is
  still in place right after the ready signal, so the wait returned at once
  and 1 of 6 runs still failed on the 0.5.5 release candidate at a load
  average of 576. 8ddf4e8 waits up to 8 s for the app's title, then up to 5 s
  for the decoy title to come back. Rerun 10 of 10 on the 8137 fixture at a
  load average of 7 to 9; not yet rerun under heavy load.

### 11. `verify-vm.mjs` reports 46 of 48 for SystemYA

- Found by: SystemYA re-gate, 0.5.4.
- Symptom: `ep` and `ma` are classic scripts whose VM marker sits past byte
  260, so the marker check misses them. `verify-vm-classic.mjs` and the strict
  inventory count 48 of 48. Same root cause as 15: consumers classify VM output
  by regex because estrogen reports no class per file.
- Fix: 83e7499 (15). `--report` names `vm-classic` per file and
  `--require-vm` fails on any fallback, so the marker regex in SystemYA's
  `verify-vm.mjs` can go. That script lives in SystemYA.

### 18. A second run over estrogen's output cannot redo VM chunks

- Found by: STomp demo integration, 2026-11-23.
- Symptom: VM chunks carry the output marker and are skipped as
  `already obfuscated` on a second run, so a build that adds canaries or
  changes options must start from a fresh unprotected copy. The STomp demo keeps
  `<out>.native` for that. Not a bug in the marker, but the docs do not say it.
- Fix: 547db68. docs/INTEGRATION.md says a second run skips protected files
  and that a changed option or canary list needs a fresh build.

### 23. A canary list makes a run about 9 times slower

- Found by: website2 integration, 2026-11-23.
- Symptom: `obfuscate()` over website2's `dist/client` (28 vendored engine
  files, about 10 MB of JS) took 1826 ms without canaries and 16263 to
  17724 ms with a 255-entry list. Each canary is a separate substring scan of
  each file; one multi-pattern pass (Aho-Corasick) would scan once.
- Repro: website2 worktree `.claude/worktrees/estrogen-054-0e60b9`, commit
  cec4785, `HU_PROXY_SEED=0123456789abcdef0123456789abcdef0123456789abcdef
npm run build`.
- Cause: 0.5.4 checked each canary with
  `bytes.windows(len).any(|w| w == needle)`, a slice compare at every offset,
  once per canary.
- Fix: 55c4318, ships in 0.5.5. One Aho-Corasick pass per form. On a fresh
  cec4785 build with the repro seed, the client step took 17403 ms on 0.5.4
  with the 255-entry list and 1865 ms without; on 0.5.5 it takes 2573 to
  2619 ms with the list and 1787 ms without. The rest is scanning every
  served file in each encoded form.

### 4. The proxy rename does not reach VM chunks, globals, exports, markup or wasm

- Found by: SystemYA integration (branch `estrogen-build`, commit 10ca137) and
  the STomp demo integration, 2026-11-23.
- Symptom: `[proxy]` renames apply only to files matched by `[proxy].vendor`.
  A VM chunk that reads a renamed global (`ui/ma.js` reading
  `StompController`) keeps the old name and the page breaks, so SystemYA turned
  renaming off with `vendor = []`. After estrogen, 106 canaries still match in
  16 of 144 SystemYA files, and 25 of 106 STomp demo files leak: epoxy and
  tor-js wasm import names and Rust error text, realm globals
  (`__stompActivation`, `__stompRtcSnap` and more), export names
  (`StompController`, `LibcurlClient`, `epoxyInfo`), import specifiers
  (`./wispServer.mjs`), and STomp's `cf.html` title and meta.
- Fix: e3c5580, ships in 0.5.5. `[proxy] scope = "build"` renames every
  file of the build the same way before the VM and literal passes: VM
  chunks, globals, import and export names, markup (a port of
  `mapProxyMarkup`) and wasm (`mapWasmBytes`). `[proxy] keep` lists text the
  rename leaves alone. See docs/PROXY-NAMES.md. SystemYA: 48 of 48 scripts on
  the VM and 1 of 572 canaries left, the `/vendor/rt/` directory path. The
  website2 export key is 16, and `wisp` inside wasm is 25.
- More from website2: an export name ships twice in a VM chunk, as the name and
  as a property key (`export const epoxyInfo=$LU3V_e["epoxyInfo"]`), for
  `BareClient`, `BareMuxConnection`, `BareWebSocket`, `BareResponse`,
  `LibcurlClient` and `epoxyInfo`; website2 renames them before estrogen runs.
  From Fracital: STomp's transport wasm spells `wisp` 20 times (error text,
  enum names, name section, `__wbg_*_epoxyclientoptions_wisp_v2`), but `wisp`
  cannot be a general proxy name because apps pass `{ wisp: url }`. See 25.

### 5. A canary failure leaves a half-written tree

- Found by: SystemYA and STomp demo integrations, 2026-11-23.
- Symptom: estrogen writes files as it goes, so a canary hit stops the run
  with some files protected and others not (38 of 49 SystemYA scripts). The run
  exits nonzero, but a gate that retries or a server that serves the dir sees
  a mixed tree.
- Fix: e3c5580, ships in 0.5.5. A run plans every file before it writes any;
  if one fails, nothing in the walked tree is written and every failing file
  is listed (`Error::Canaries`, exit 3, or `Error::Many`, exit 1).

### 14. A canary hit stops at the first file and prints no summary

- Found by: SystemYA and STomp demo integrations, 2026-11-23.
- Symptom: the run prints one `canary still present in <file>: "<value>"`
  line and exits, with no `N file(s):` summary, so a gate must run estrogen a
  second time without canaries and scan on its own to list the other hits
  (105 more in SystemYA). Expected: every hit (file and canary), the summary,
  then a nonzero exit.
- Fix: f959ecb, ships in 0.5.5. A run lists every canary hit, one line per
  file and canary after a count (`4 canary hits in 2 files`), and writes
  none of the tree. A base64 hit with no `+` or `/` is no longer reported a
  second time as base64url.
- More from website2: two canaries in one stylesheet report only the first;
  finding `scramitize` after fixing `scramjet` cost a second full build.

### 16. VM global tables and classic stubs keep names in plain text

- Found by: STomp demo integration, 2026-11-23.
- Symptom: a VM chunk that reads a free global `__fooSecret` emits
  `__fooSecret:[()=>__fooSecret,,,]` in its env table, and a classic script's
  top-level `function secretName(){}` leaves a stub with the same name. Other
  scripts read those globals, so they cannot be renamed one file at a time.
- Fix: 10a0431, ships in 0.5.5. The classic accessor table is an array and
  exports read by slot (`export const epoxyInfo=$e[0]`), so each name is
  spelled once. The JSON report lists the names a VM chunk keeps plain
  (classic declarations, export names) as `plainNames`. 8d860a2 passes
  import bindings as a getter list, so `wispServer` and the like are no
  longer written as property names.
- More from Fracital: a classic `var scramjet=1` in a VM chunk ships as
  `var scramjet;` with no warning unless `scramjet` is a listed canary.

### 25. No way to rename a token only inside wasm internals

- Found by: Fracital integration, 2026-11-23.
- Symptom: `wisp` is in transport wasm error text, enum names, the name
  section and `__wbg_*` bindgen names, but it is also the option key apps pass
  (`{ wisp: url }`), so it cannot be a `[proxy]` name. Fracital's
  `obfuscate-build.mjs` renames it only in wasm data and custom sections and
  inside `__wbg_*` names, in the wasm and its JS glue. Ask: a wasm-internal
  token list in `[proxy]`.
- Fix: 71996a4, ships in 0.5.5. `[proxy] wasm_names` renames a token only in
  `__wbg_` glue names and in a wasm module's data and custom sections.
  Checked byte for byte against Fracital's script with
  `wasm_names = ["wisp"]`.

### 29. No documented way to turn the `[proxy]` pass off

- Found by: Fracital integration, 2026-11-23.
- Symptom: options.rs gives a config without `[proxy]` Fracital's default
  names, and it is unclear whether `names = []` means none or the defaults. The
  0.5.4 validation configs use a dummy token
  (`__fracital_fixture_nonexistent_proxy_token__`) that itself contains a brand
  canary. Ask: `[proxy] enabled = false`, or document that an empty list turns
  it off.
- Fix: 71996a4, ships in 0.5.5. `[proxy] names = []` turns the rename off.
  See docs/PROXY-NAMES.md.

### 32. An inline script on the literal pool keeps its comments and member names

- Found by: session `proxy-rename-vm` on the STomp demo, 2026-11-23.
- Symptom: without `--inline-vm`, an inline script takes the literal pool,
  which encrypts strings but keeps comments and member names. In the demo's
  `public/error.html`, `top.__pmTorClient` and a comment naming it ship
  plain and fail the `__pmTorClient` canary. `--inline-vm` clears it.
- Where: `crates/estrogen-core/src/pass/markup.rs`, `obfuscate_inline_js`.
- Version: 0.5.4 and main at 8d860a2.
- Cause: the literal pass already encrypts member names
  (`top[$x(0)]`); the comment leaked, because inline bodies skipped the
  one-line reprint external chunks take.
- Fix: 0b41a8b, ships in 0.5.5. Inline bodies from the literal pool and the
  proxy transform take the same minify reprint, kept only when it re-parses
  and adds no `</script`.

### 31. The live injector names estrogen in every page it touches

- Found by: estrogen session fixing 26, 2026-11-23.
- Symptom: the injector adds `<script data-estrogen-injector src=".../_estrogen/injector.js">`
  to the target page, so a site that sets `--marker` still names estrogen in
  its HTML and in a served path.
- Fix: c3283fa, ships in 0.5.5. The directory and runtime names come from a
  hash of the injector config (`_` and 8 hex digits), the loader has no
  marker attribute, and the runtime carries no estrogen text or comments.
  `[injector] path` and `api` (`--cloak-path`, `--cloak-api`) set the
  directory and an opt-in global API. `window.estrogenInjector` is gone.

### 17. The markup pass leaves titles, meta content and paths plain

- Found by: STomp demo integration, 2026-11-23.
- Symptom: `<title>powerMouse</title>`, `<meta name="description"
content="STomp web proxy demo">`, `/stomp/` script `src` paths and CSS custom
  property names ship as written. Some are site content the site should change
  (a rebranded title); paths and names that match `[proxy]` names should take
  the rename from 4.
- Fix: e3c5580 (4) and 281afdf, ships in 0.5.5. A canary in a `<title>` or in a
  description, Open Graph, Twitter or app-name `<meta>` becomes neutral text.
  In the build scope, stylesheets take the proxy rename, custom properties
  included, and pages already did. A canary in body text, an `alt` or `title`
  attribute or a file path still fails the run: that is the site's content or
  a file name, and estrogen does not rewrite either. docs/ASSETS.md says so.

### 33. A canary description on a minified page breaks its `<meta>` tag

- Found by: estrogen session fixing 17, 2026-11-23.
- Symptom: the HTML minifier writes `<meta name=description content=X>`
  unquoted. The markup pass read the unquoted value through the `>`, so the
  neutral description replaced it: `content=A fast, private workspace.<meta`,
  a broken tag whose words became attributes.
- Version: 0.5.4 and earlier.
- Fix: 281afdf, ships in 0.5.5. Unquoted values end at `>`, and the neutral text
  is quoted when the value was not.

### 28. A leading marker comment may survive HTML minify

- Found by: Fracital integration, 2026-11-23. Not reproduced.
- Symptom: in one build `<!--__FRX_OBF__-->` before `<!doctype html>` in
  `dist/index.html`, and `/*__FRX_OBF__*/` in an inline script of
  `vendor/rt/fr.<stamp>.html`, survived. A minimal
  `<!--marker--><!doctype html>` strips correctly.
- Cause: not the minifier. Fracital's `protect` runs `obfuscate-build.mjs`
  first, which marks files `__FRX_OBF__`; estrogen reads that as its legacy
  header and skips them, so the marker ships.
- Fix: 45bc697, ships in 0.5.5. The skipped file's legacy header comments are
  rewritten to the site's header, or dropped with `--marker ""`.

### 34. A build-scope name breaks outside callers that pass it as a key

- Found by: SystemYA, 2026-11-23, at 0b41a8b.
- Symptom: with `wisp` in `[proxy] names`, the renamed epoxy glue reads the
  renamed key, so an outside caller's `new Controller({ transport: { options:
[{ wisp }] } })` never delivers the relay URL; the service worker answers 500
  and the frame shows "Error". With `names = [stomp, epoxy, libcurl]` and
  `wasm_names = ["wisp"]` instead, `offlineWithWisp`, `OFFLINE_WISP`,
  `directWispURL` and the `>wisp` and ` wisp` word forms ship in `ui/ma.js`
  (5 canaries, 9 hits). Neither config fits a site with outside callers.
- Ask: `keep_keys = ["wisp"]`, which keeps an object key, member name or
  string spelled exactly `wisp` and still renames the token inside longer
  names. PROXY-NAMES.md's SystemYA example should say it breaks outside
  callers of `{ wisp }`.
- Repro: SystemYA scratchpad trees `scope-build` and `scope-b`, smoke
  `scripts/stomp-smoke.mjs <dist>` from the SystemYA-estrogen worktree.
- Fix: d9635f8 (2f34ba7 on main), ships in 0.5.5. `[proxy] keep_keys`
  keeps a JS token spelled exactly as an entry, with case: an object key,
  member, binding, reference, label, private name, or a whole string or
  template quasi, and a wasm import or export name. The same letters inside a
  longer token are still renamed. On SystemYA's native2 build with
  `names = [stomp, epoxy, libcurl, wisp]` and `keep_keys = ["wisp"]`, 48 of 48
  scripts are in the VM, the leak gate finds none of 572 canaries, and the
  outside `{ wisp }` caller and all five browser routes pass. SystemYA's
  `estrogen.toml` still carries the old workaround and needs the new config.
  A path string such as `"/wisp/"` is still renamed; list it in `keep`.

### 36. A plain canary hit is reported again as percent-encoded

- Found by: website2 re-gate on the 0.5.5 release candidate, 2026-11-23.
- Symptom: with `{"value":"bare"}` and `--canary-ignore-case`, Ruffle's
  `2ff4ebe4b64161970b9a.wasm` printed the hit twice, once plain and once
  `(percent-encoded)`. The file has 4 plain `bare` (`::bare_event`) and no
  `%62%61%72%65`.
- Cause: a file with any `%XX` escape was percent-decoded whole and scanned
  again, so every plain match was found a second time in the decoded text.
- Fix: ships in 0.5.5. A percent-encoded hit counts only when its matched span
  decoded at least one escape.

### 37. `obfuscate()` and the plugins ignore `ESTROGEN_BINARY`

- Found by: website2 re-gate on the 0.5.5 release candidate, 2026-11-23.
- Symptom: only the `estrogen` command read `ESTROGEN_BINARY`. A build that
  set it and ran through the Node API or a plugin silently ran the installed
  npm binary.
- Fix: ships in 0.5.5. `resolveBinaryPath` reads `ESTROGEN_BINARY` when no
  `binaryPath` is given, so the command, `obfuscate()` and every plugin run the
  same binary; `binaryPath` wins when both are set. NODE-API.md says so, and
  `npm run test:resolve` covers the order.

### 38. A store name error does not say how to fix it

- Found by: SystemYA re-gate on the 0.5.5 release candidate, 2026-11-23.
- Symptom: with `wisp` in `[proxy] names` and no `store_tokens` entry for it,
  the run fails on the store name `stomp-wisp-carrier` with
  `no fixed store substitution for "wisp"` and names no fix.
- Fix: ships in 0.5.5. The error now says to add the token to
  `[proxy.store_tokens]`, or to list the store name in `[proxy] keep` to keep
  its letters.

### 39. CLI.md documents options the published binary does not have

- Found by: vibeOS integration on npm 0.5.4, 2026-11-23.
- Symptom: CLI.md on main documents `--report`, `--require-vm`,
  `--max-function-source`, `--marker`, `--inline-vm`, `--canary-ignore-case`,
  `--cloak-path`, `--cloak-api` and the `(vm)` suffix on `-v` lines. The 0.5.4
  binary rejects each flag with `unexpected argument`, and the page gives no
  version, so a 0.5.4 user cannot tell why.
- Fix: ships in 0.5.5. Each of those options, the `-v` suffix and the JSON
  report section say they were added in 0.5.5. The list comes from diffing
  `--help` between the 0.5.4 and 0.5.5 binaries.

### 40. The build scope cannot serve a proxy at a path that names it

- Found by: vibeOS integration, 2026-11-23.
- Symptom: vibeOS serves `/scripts/stomp/*.js`, `/scripts/stomp/epoxy/` and
  `/scripts/net/libcurl.{js,wasm}` at historic URLs, and ships license notices
  and a v86 `fs.json` (`g-wispch.ads`) that name wisp. With
  `names = ["stomp", "epoxy", "libcurl", "wisp"]` the build scope fails on
  every one of those paths and text files, so vibeOS turned the rename off.
- Cause: `keep` already covers both checks, but nothing said a path goes in
  `keep`, and a text file needed every phrase listed.
- Fix: ships in 0.5.5. `[proxy] keep_files` takes globs for text files no
  renamed script reads a name from; the build-scope text check skips them and
  the canary scan still runs. PROXY-NAMES.md says to list a fixed proxy path
  in `keep` (`keep = ["scripts/stomp/"]`), which keeps the path and every
  reference to it while the names inside the files are still renamed, and the
  error for a text file names `keep_files`. A test covers both.

### 41. A canary in a regex literal ships plain outside the VM

- Found by: powerMouse, STomp demo re-gate on the 0.5.5 release candidate,
  2026-11-23.
- Symptom: `<script>console.log(/wisp/i.test(self.name));</script>` with a
  `wisp` canary fails with `canary still present`. The same regex in an
  external chunk the VM declines, or with `--no-vm`, fails the same way. With
  a `stomp` canary, `/stomp/i` in an inline script also misses the proxy rename
  it gets with no canary list, since a body holding a canary takes the app
  transform; that leaves the `stomp`, `__stomp` and `epoxy` hits in the demo's
  `fp-probe.html`.
- Cause: the literal pool follows the reference's `collectEdits`, which leaves
  regex literals as written. The VM pools a pattern as a constant, so only VM
  chunks hid it.
- Fix: ships in 0.5.5. The literal pool replaces a regex literal with
  `new /(?:)/.constructor(NAME(i),"flags")`, the pattern from the pool and the
  flags plain. The constructor comes off an empty regex, not the `RegExp`
  global a local binding could shadow. A node test runs a script with a
  shadowed `RegExp`, `return/re/`, escaped slashes, the `g`, `u` and named
  group forms and per-loop `lastIndex` through the pass and compares every
  value with the original. Both repros, and powerMouse's own repro pages,
  pass.

### 42. `--check` says no file was written

- Found by: powerMouse, STomp demo re-gate on the 0.5.5 release candidate,
  2026-11-23.
- Symptom: `--check` with several canary hits prints
  `N canary hits in M files, so no file was written:`, though `--check` never
  writes.
- Fix: ships in 0.5.5. Under `--check` the line reads
  `N canary hits in M files:`. A run with a single hit still prints the one
  hit, as before, with no count line.

### 43. A proxy-named inline script is renamed but not pooled

- Found by: powerMouse, STomp demo re-gate on the 0.5.5 release candidate,
  2026-11-23.
- Symptom: with an empty canary list,
  `<script>console.log("stomp", "secret-wisp", /wisp/i.test(self.name));</script>`
  ships as ``console.log(`uqcnz`,`secret-wisp`,/wisp/i.test(self.name))``.
  With `plain` in place of `stomp`, or with a canary in the body, the script
  is pooled.
- Cause: following the reference `obfuscateInlineScript`, a body with a proxy
  name and no canary took the proxy transform alone, which pools only the
  strings it renames.
- Fix: ships in 0.5.5. Every inline script now takes the literal pool (or the
  VM with `--inline-vm`). A body the reference renames, one with a proxy name
  and no canary or any body in the build scope, is renamed first by the same
  map, so the names it uses still match the renamed runtime. A test runs the
  repro body in node and checks the renamed name, the pooled string and the
  pooled regex.

### 44. `--check` passes a raw script a run would obfuscate

- Found by: Fracital, 0.5.5 adoption, 2026-11-23.
- Symptom: `echo 'console.log("hello world")' > c/a.js; estrogen --check c`
  prints `1 obfuscated` and exits 0, and a raw `libs/zz.js` planted in
  Fracital's finished dist passes too, though `--help` says `--check` exits
  nonzero if anything is unprotected.
- Cause: the gate counted only an eligible file no pass would change. A file
  the check run would obfuscate counted as protected, which is true of a run
  that writes and false of a check over finished output, where estrogen's own
  files come back skipped as `already obfuscated`.
- Fix: 725e1c8, ships in 0.5.6. `--check` also fails each
  file it would obfuscate, exits 2, and lists every failing file on stderr as
  `not obfuscated yet` or `no pass would change it`. A run then a `--check`
  over the web, vibeOS, SystemYA, powerMouse and website2 dists still exits 0
  with every file skipped.

### 46. estro.help with the VM on returns literal-pool output

- Found by: the user, on the live estro.help, 2026-11-23.
- Symptom: with the VM toggle on, Obfuscate on the default sample returns
  1794 bytes of ChaCha20 literal pool, not a VM chunk, and the summary reads
  `1 file, 1 obfuscated, 0 skipped` either way. `console.log("hello world")`
  does come out as a VM chunk.
- Cause: the live site is the older 205102d deploy, whose engine declines the
  sample and falls back to the literal pool. The current engine compiles the
  sample. The in-memory API and the wasm binding never said when the VM
  declined, so the page could not tell a fallback from a VM result, and the
  site smoke test checked only that some output came back.
- Fix: 96edbc4, ships in 0.5.6. `obfuscate_js` returns `vm` and
  `vm_declined`; the wasm result carries `vm` and `vmDeclined`, and the page
  summary says `VM` or `literal pool (the VM declined it: <reason>)`. A folder
  run counts files in the VM and lists each declined file with its reason.
  `web/scripts/smoke-site-browser.mjs` now fails unless the sample comes out as
  a VM chunk. estro.help was redeployed from 96edbc4 and the live sample was
  verified in Chrome.

### 35. The default header is the same bytes on every protected site

- Found by: SystemYA, 2026-11-23.
- Symptom: every protected file starts with
  `/* generated by https://estro.help */`, so a filter can match every site
  estrogen protects on it. `--marker` (26) lets a site change or drop it.
- Fix: ships in 0.5.6. The header stays on by default, with `--no-header`,
  `[options] header = false`, Rust `Options::header` and Node `header: false`.
  The empty marker remains an alias. No-header output gets no replacement
  comment or fingerprint. Repeat runs recognize the existing pool decoder,
  including minified and inline forms, and the exact shared runtime.
  Decoder-less JavaScript still needs a fresh build. CLI, watch, `--check`,
  markup, shared-runtime, canary, Node and real browser tests cover the toggle.

### 45. Top-level names in a VM module stay in plain text

- Found by: website2, 0.5.5 adoption, 2026-11-23.
- Symptom: in an ES module, an import's local name, a top-level `const` and a
  top-level function name ship as written in the VM chunk, so a canary
  matching an identifier (`ultravioletScripts`, `uvConfigPath`) fails the run
  with exit 3. Inner locals and property names are hidden. In a classic script
  the same names are globals and must stay.
- Fix: ships in 0.5.6. The VM compiler gives every ES-module root binding a
  collision-checked private name, including imports, destructuring, hoisted
  declarations and named defaults. Shorthand imports keep their public imported
  name through an alias, and local exports use `export { private as public }`.
  Classic-script globals are unchanged. Named default classes keep a separate
  immutable inner class-name binding while the outer module binding stays
  mutable. The exact website2 canary repro exits 0
  and prints `1 3 2` in Node. New suites cover export aliases, live imports,
  TDZ, shadowing, callable names and classic globals; all 42 `vm_node` tests and
  every VM integration suite pass.

### 47. Decoder text inside a string is recognized as protected output

- Found by: independent 0.5.6 header review, 2026-11-24.
- Symptom: a raw script containing a previous headerless result inside a template
  literal is skipped, leaving its own literals untouched.
- Fix: ships in 0.5.6. AST parsing and traversal now inspect only executable `var` declarators, including nested classic-VM bodies and minifier-merged declarations. Exact decoder shape, key and pool validation remains. Raw CJS, HTML and SVG false-positive tests pass.

### 48. A canary in the removed header fails `--no-header`

- Found by: independent 0.5.6 header review, 2026-11-24.
- Symptom: `estro.help` as a canary fails a no-header run even though the final
  output does not contain it.
- Fix: ships in 0.5.6. The header policy now runs before reparsing and canary scanning. The final output is still scanned, so surviving identifier canaries fail closed. JS and HTML tests cover a canary present only in the removed comment.

### 49. Legacy decoder names break no-header repeat runs

- Found by: independent 0.5.6 header review, 2026-11-24.
- Symptom: legacy Fracital output with an `__frx$...` decoder is stripped and
  skipped once, then wrapped again on the next no-header run.
- Fix: ships in 0.5.6. Recognition accepts legacy `__frx$...` names alongside current `$xxxx` names. Two-run legacy tests prove unchanged output and canary scanning on the skipped file.
- Reverted by bug 54: an `__frx$` decoder without a header is Fracital's
  pre-pass output, which must reach the VM. The second no-header run now
  protects such a file once more, and the result is skipped after that.

### 50. Header changes leave source-map columns stale

- Found by: independent 0.5.6 header review, 2026-11-24.
- Symptom: same-seed unminified runs with headers on and off produce identical
  maps although the first generated line has a different length.
- Fix: ships in 0.5.6. Header-adjusted edit lists now drive source maps. Decoded mapping tests cover default, removed and custom headers. A map is omitted if those edits cannot reproduce the exact final bytes.

### 51. The in-memory API skips header option validation

- Found by: independent 0.5.6 header review, 2026-11-24.
- Symptom: a marker containing `*/` can emit malformed JavaScript, and
  `header: false` with a non-empty marker succeeds instead of returning the
  configuration error enforced by the directory and Node APIs.
- Fix: ships in 0.5.6. The in-memory API shares marker and conflict validation with the directory run and reparses every returned form after applying the header policy. Invalid markers and conflicting options are errors.

### 52. The playground reports protected input as a fallback

- Found by: independent 0.5.6 header review, 2026-11-24.
- Symptom: pasting a previous no-header VM result reports `0 obfuscated` with a
  literal-pool decline instead of one skipped file.
- Fix: ships in 0.5.6. Zero-edit input now counts as skipped in the paste panel, with no fallback text. The browser test feeds protected output back in and checks the summary and byte-identical result.

### 53. A generated decoder name can spell a short proxy canary

- Found by: website2, final 0.5.6 re-gate on 9987dc1, 2026-11-24.
- Symptom: the generated decoder name `$Uv2Q` appears in a client chunk and the
  identifier-word check derives `Uv`, which case-folds to the forbidden `uv`.
  The build's other canaries, all 122 server modules and both browser smokes
  pass.
- Cause: estrogen drew the decoder name once and only substring-scanned
  canaries. website2 does not pass a short word such as `uv` as a substring,
  because that string turns up inside VM bytecode by chance.
- Fix: ships in 0.5.6. `"word": true` keeps a canary out of the substring scan.
  `decoder_name` is redrawn until none of its identifier parts equals a canary.
  The split matches website2: camelCase, then `_`, `$` and digits.

### 54. Fracital's own decoder makes estrogen skip its vendor files

- Found by: Fracital, 0.5.7 re-gate on b8ad71a, 2026-11-24.
- Symptom: `npm run build` fails in `run-estrogen.mjs` with exit 3: 5 canaries
  survive in `sw.js`, `vendor/ctl`, `vendor/mx` and `vendor/pk`. 14 vendor
  files come back `skipped: already obfuscated`, so 225 of 239 scripts are VM.
  0.5.5 compiles all 239 from the same input.
- Cause: the bug 49 fix taught repeat-run recognition to accept `__frx$...`
  decoder names. Fracital's `obfuscate-build.mjs --leave-app-chunks` writes
  exactly that decoder, with no header, and its pipeline then runs estrogen to
  put those files in the VM. estrogen read them as its own earlier output.
- Fix: ships in 0.5.8. Only estrogen's own `$` plus four character
  decoder names count. Finished legacy output still carries the `__FRX_OBF__`
  header, which is recognized as before. A no-header run that drops that
  header leaves a plain `__frx$` chunk, which the next run protects once more;
  that output is estrogen's own and stays skipped. `header_recognition.rs`
  covers the Fracital pre-pass shape (VM chunk, no plaintext, the same globals
  in Node) and the legacy header sequence. Fracital's real `npm run build` on
  b8ad71a passes every gate with the fixed CLI: 239/239 VM, 0 leaks across 71
  canaries, every reference resolves.

### 55. `--require-vm` passes a JS file skipped as already obfuscated

- Found by: Fracital, 0.5.7 re-gate on b8ad71a, 2026-11-24.
- Symptom: with bug 54, 14 Fracital vendor files were skipped with the reason
  `already obfuscated` and never reached the VM, and `--require-vm` still
  exited 0. Only Fracital's canary list caught the plain strings.
- Cause: `Report::not_vm` counts only files a pass protected. A skipped file
  has no protection, so the gate never sees it, whether the earlier run left a
  VM chunk or a literal pool.
- Fix: ships in 0.5.8. Under `require_vm`, a JS file skipped as
  already obfuscated is read by its code: `watermark::vm_output` accepts the
  shared runtime and a chunk with a pool decoder that calls a VM runtime bound
  as `const $vm=(function(){const e=` or imported as `import{V as $vm}from"`.
  The pool decoder alone does not count, since VM chunks carry one too.
  `FileReport::earlier_vm` holds the answer and `Report::not_vm` fails the
  file without it. The CLI lists such a file as
  `(skipped as already obfuscated, not VM output)`. Tests: a watermark unit
  test (VM, pool, header alone, lookalike call), a repeat run in
  `header_recognition.rs` that fails only the literal pool, and a CLI gate
  test. A real repeat run exits 0 over VM output and 4 with one pool file.

### 56. The proxy and wasm passes trail the Fracital reference

- Found by: estrogen `cargo test` after the Fracital checkout moved to
  7be9e2c, 2026-11-24.
- Symptom: `wasm::tests::ranges_match_the_reference_walker` and
  `proxy::tests::markup_wasm_and_text_mapping_match_the_reference_script`
  fail. The reference now tags import and export names as `interface` and
  renames the relay name `wisp` inside `__wbg_` glue names and in wasm data and
  custom sections; estrogen keeps `wisp`.
- Cause: Fracital 7be9e2c changed `scripts/obfuscate-build.mjs`: the range
  walker tags interface names, `mapProxyText` renames `wisp` inside `__wbg_`
  names after the proxy names (`RELAY_NAME_RE_G`, `BINDGEN_NAME_RE_G`), and
  wasm data and custom sections rename every `wisp`.
- Fix: ships in 0.5.8. `map_proxy_text` runs the two steps in the
  reference's order, `map_wasm_range` maps interface names by the text rule
  and data and custom sections by the full relay rule, and markup renames
  proxy names only. The default `wasm_names` is `["wisp"]`, the reference's
  rule; `wasm_names = []` turns it off. Name regexes fold case in ASCII only,
  like a JS `/i` regex. Embedded base64 wasm goes through `map_wasm`, so it
  gets the same mapping as a `.wasm` file and a mapping error is no longer
  dropped. One difference is deliberate: a JS identifier with `wisp` inside a
  `__wbg_` name is renamed too, so the glue still links to the renamed wasm
  import.
- Tests: both reference cross-checks pass again, the walker test compares the
  interface tags, and new tests pin each place the relay rule applies, ASCII
  case folding, and an inline module that links in node. With the reference's
  key pinned to estrogen's, epoxy-tls 2.1.19-1 and libcurl.js 0.7.4 map byte
  for byte as the reference maps them, and both still instantiate.

### 57. A generated name can spell a word inside a canary

- Found by: website2 re-gate on main f32406e, 2026-11-24.
- Symptom: the leak gate fails on `dist/client/_astro/aVlp4q_2.mjs`: the VM
  pool decoder name `$uvCL` splits to `uv` and `cl`, and `uv` is in
  website2's `identifierWords`. The seed is random per build, so the same
  commit can pass or fail.
- Cause: the bug 53 fix redraws a generated name only when one of its parts
  equals a whole canary. website2 hands estrogen `__uv` and `/uv/`, not `uv`,
  so no part ever matched.
- Fix: ships in 0.5.8. `FileKeys` also takes the identifier words
  inside each canary (split as `identifier_parts` does, then at any other
  non-alphanumeric character) as name constraints, so `__uv`, `/uv/` and
  `getUV` each keep `$uvCL` out. `keys.rs` tests the redraw for each.

### 58. `ESTROGEN_BINARY` set to the launcher spawns the launcher forever

- Found by: devbox froze twice on 2026-11-24 while a vibeOS session ran
  `tooling/protect-build.mjs` with `ESTROGEN_BINARY` set to
  `node_modules/.bin/estrogen`.
- Symptom: `tooling/leak-gate.mjs` runs `$ESTROGEN_BINARY --version`. The
  launcher in `bin/estrogen.js` followed `ESTROGEN_BINARY` back to itself
  and spawned it with the same environment, so each copy started another.
  4,000+ node processes of about 13 MB each used 54 GB and devbox ran out
  of memory.
- Cause: the launcher spawned whatever `ESTROGEN_BINARY` named, and
  `node_modules/.bin/estrogen` is a symlink to the launcher, not the native
  binary.
- Fix: ships in 0.5.8. The launcher sets `ESTROGEN_LAUNCHER_DEPTH`
  on the process it spawns. It ignores `ESTROGEN_BINARY` and runs the
  installed platform binary when the value resolves to the launcher's own
  file, or when it was itself spawned by a launcher, so another install's
  launcher stops at one hop too; it prints one stderr line naming the value
  it ignored. A third launcher in a row exits 1 with an error.
  `npm/estrogen/test/launcher-loop.test.mjs` runs the launcher through
  `.bin/estrogen` with the variable pointing back at it.

### 59. Emscripten glue runs 10 to 45 times slower in the VM

- Found by: vibeOS on 2026-11-25. With its 26 native session scripts in the
  VM, xfconfd took 2.0 s to start in Firefox against 0.3 s with the literal
  pool, and the native takeover came 5.5 to 7.3 s later. vibeOS (26 scripts)
  and powerMouse (32 scripts) moved their Emscripten loaders out of the VM.
- Symptom: `target/consumer-integration/vm-perf` builds `src/bench.c` with
  emcc 6.0.12 and times three import paths: `invoke_ii` (a call through a
  volatile function pointer inside a `setjmp` function), `clock_gettime`
  and `write`. On 0.5.8, Firefox ESR on devbox at n=100000 took 279, 569
  and 473 ms against 6, 28 and 11 ms with `--no-vm`.
- Cause: each import call runs 20 (invoke), 50 (clock) or 149 (write) VM
  instructions across two to four nested VM calls, and a VM call cost a
  JS call to `callValue`, a WeakMap lookup through a bound function, a
  `Reflect.apply` or wrapper rest copy, `runSync`, a new `runFrame`
  activation, and fresh arrays for the stack and the scope slots that grew
  on first write. Function defs came in dozens of shapes (the program omits
  default fields), so every `def.x` read on the call path was megamorphic.
- Fix (partial, for the release after 0.5.8):
  - `runFrame` runs a call from VM code to a synchronous VM closure in its
    own loop. CALL and CALL_METHOD switch to the callee's frame, linked to
    the caller's, and RETURN switches back. A throw unwinds through those
    frames before it leaves. `MAX_DEPTH` (10000) throws the RangeError a
    native stack overflow would.
  - A native callee with up to two arguments is called directly, with no
    argument array and no `Reflect.apply`.
  - The frames `runSync` drives share one value stack.
  - The function scope's slot array starts as a copy of a packed template
    at its full size (`k` in the def).
  - Defs are rebuilt at load with one key order.
  - The return signal is one shared object.
  - Leading plain parameters bind when the frame is built (`d` in the def),
    with no BIND_PARAM.
  - Hoisted `var`s in a fresh scope get no DECLARE_SLOT.
  - RETURN, RETURN_UNDEF, CALL and CALL_METHOD are inline cases, and an
    unused handler or completion list is a shared empty array until a
    record is pushed.
  - Each CALL and CALL_METHOD site caches its last callee and that
    callee's context in the def (`y`), so a repeat call skips the WeakMap.
  - LOAD_SLOT then CALL, LOAD_SLOT then RETURN, and NOT then JMP_IF_FALSE
    are fused at load. LOAD_GLOBAL, GTE, LTE, JMP_IF_FALSY_KEEP,
    JMP_IF_TRUTHY_KEEP, PUSH_HANDLER and INC are inline cases, and a
    classic chunk's LOAD_GLOBAL site caches its accessor pair.
  - A slot's HOLE and MAPPED checks test `typeof v === 'object'` first. A
    bare `===` against an object compiled to V8's generic StrictEqual.
  - A postfix update whose value is discarded (an expression statement, a
    for loop's update, a sequence element before the last) compiles as a
    prefix update, and a prefix update has no TO_NUMERIC: INC and DEC run
    `++` and `--`, which convert. `i++` in a loop is three instructions,
    not six.
  - The frame has 13 properties, not 17. `home`, `newTarget`, `privs` and
    `derived` moved to one `cls` record, shared by every frame outside a
    class, and `code` is read from the def. SpiderMonkey keeps 16
    properties inline and allocates the rest separately: in Firefox a
    17-property literal took 49 ns to allocate, a 16-property one 35 and
    a 12-property one 26.
  - The runtime's unused step budget check ran on every instruction. No
    shell sets `budget`, so the check and the counter are gone.
  - A function whose code never reads its argument list (no BIND_PARAM,
    LOAD_ARG, LOAD_ARGS_FROM, LOAD_ARGUMENTS or MAP_ARGUMENTS) is marked
    `q`. A VM call into it pops the arguments straight into the direct
    parameters' slots and builds no array.
- Result, 2026-11-25, same bench, Firefox ESR 153 at n=100000, median of 15
  runs per build interleaved at load 26 to 34: 0.5.8 takes 197, 388 and
  288 ms, this build 49, 141 and 100 ms (4.0, 2.8 and 2.9 times faster),
  and the literal pool 2, 18 and 7 ms. Node 24 (minimum of 40 in-process
  round-robin samples at n=20000): invoke 9.1 to 3.6 ms, clock 21.8 to
  12.9, write 16.2 to 8.9. valgrind counts 45117 x86 instructions per bench
  iteration on 0.5.8 and 25650 now. The runtime grows by 4.9 KB (1.1 KB
  gzipped) on the bench chunk.
- Tried and dropped: a private-field stamp in place of the WeakMap (the
  `#x in fn` check went megamorphic across function maps and counted 4 to
  7% more instructions); one try around the dispatch loop instead of one per
  instruction (no change in either engine); a stack pointer in place of
  `push` and `pop` (0.8 ns per instruction in a Firefox microbenchmark,
  too little for the rewrite).
- Open: in Firefox a plain instruction costs about 5.7 ns, 2 to 3 times a
  bare switch interpreter, and a VM-to-VM call about 55 ns. A keyed load
  site that has seen many receiver kinds costs 16 to 19 ns per access in
  SpiderMonkey against 4 for one kind, but keyed loads and stores are 3 of
  about 100 instructions per bench iteration. `clock_time_get` takes an
  i64, so SpiderMonkey calls it through its slow wasm exit in both builds.
  vibeOS's goal (the VM within 10% of the literal pool in Firefox) needs
  those scripts out of the VM or a compiler that emits fewer, larger
  instructions.
