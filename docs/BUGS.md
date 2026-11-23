# Bugs

Every estrogen bug found while integrating it into the consumer sites, from any
session or person. Each entry names the symptom, a repro or the file, who found
it, and its state. New reports go at the end of the open list with the next
number. A fixed bug keeps its number and moves to the fixed list with the commit
and the release that carries it.

States: `open`, `in progress` (someone is on it), `fixed` (on main, not yet on
npm), `released`.

## Open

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
- State: in progress, session `proxy-rename-vm`, for 0.5.6.

### 5. A canary failure leaves a half-written tree

- Found by: SystemYA and STomp demo integrations, 2026-11-23.
- Symptom: estrogen writes files as it goes, so a canary hit stops the run
  with some files protected and others not (38 of 49 SystemYA scripts). The run
  exits nonzero, but a gate that retries or a server that serves the dir sees
  a mixed tree.
- State: in progress, session `proxy-rename-vm`, for 0.5.6.

### 10. `test:fracital-browser` fails some reruns at the decoy title check

- Found by: Fracital re-gate, 0.5.4.
- Symptom: the app sets the title about 1 s after Ctrl+E, between the uncloak
  script's 500 ms resets, so the check races. It fails on every build,
  including the unobfuscated one.
- State: open (test bug, not an engine bug).

### 11. `verify-vm.mjs` reports 46 of 48 for SystemYA

- Found by: SystemYA re-gate, 0.5.4.
- Symptom: `ep` and `ma` are classic scripts whose VM marker sits past byte
  260, so the marker check misses them. `verify-vm-classic.mjs` and the strict
  inventory count 48 of 48. Same root cause as 15: consumers classify VM output
  by regex because estrogen reports no class per file.
- State: open (tooling).

### 12. Files estrogen skips are never scanned for canaries

- Found by: SystemYA integration (repro in its scratchpad `repro-canary/`) and
  the STomp demo integration, 2026-11-23.
- Symptom: a `.wasm`, a `.gz` or any other skipped type ships with a canary
  and the run and `--check` exit 0. In SystemYA this hides 134 of 255 hits (the
  two epoxy wasm files carry 67 each); the STomp demo's
  `adblock-snapshot.dat.gz` and test PEM certs leak the same way. Expected:
  every served file is scanned, `.gz` unpacked, and a hit fails closed.
- State: open.

### 13. The canary scan matches only the literal as written

- Found by: SystemYA integration, 2026-11-23.
- Symptom: a canary percent-encoded in an `href` (`%5F` for each `_`) or
  base64-encoded ships through the run and `--check` with exit 0. SystemYA's
  `check-leaks.mjs` matches plain, base64 (3 alignments, standard and
  URL-safe), URL-encoded and percent-decoded forms; estrogen matches only the
  first.
- State: open.

### 14. A canary hit stops at the first file and prints no summary

- Found by: SystemYA and STomp demo integrations, 2026-11-23.
- Symptom: the run prints one `canary still present in <file>: "<value>"`
  line and exits, with no `N file(s):` summary, so a gate must run estrogen a
  second time without canaries and scan on its own to list the other hits
  (105 more in SystemYA). Expected: every hit (file and canary), the summary,
  then a nonzero exit.
- State: open. Overlaps 5, which changes the same write path.

### 15. No machine-readable report

- Found by: SystemYA integration, 2026-11-23.
- Symptom: gates parse `--verbose` text (`  unchanged   <path>`, the summary
  line) and cannot tell a canary failure from an unprotected file by exit code.
  VM coverage is checked by regex on the emitted code (the banner,
  `export const V=(function(){`, the classic shell stub), which breaks silently
  when the output format changes. Ask: `--report <file.json>` with each file's
  class (VM, VM with classic shell, shared runtime, fallback and its reason,
  skipped and why, nothing to hide) and every canary hit.
- State: open.

### 16. VM global tables and classic stubs keep names in plain text

- Found by: STomp demo integration, 2026-11-23.
- Symptom: a VM chunk that reads a free global `__fooSecret` emits
  `__fooSecret:[()=>__fooSecret,,,]` in its env table, and a classic script's
  top-level `function secretName(){}` leaves a stub with the same name. Other
  scripts read those globals, so they cannot be renamed one file at a time.
- State: in progress as part of 4.

### 17. The markup pass leaves titles, meta content and paths plain

- Found by: STomp demo integration, 2026-11-23.
- Symptom: `<title>powerMouse</title>`, `<meta name="description"
content="STomp web proxy demo">`, `/stomp/` script `src` paths and CSS custom
  property names ship as written. Some are site content the site should change
  (a rebranded title); paths and names that match `[proxy]` names should take
  the rename from 4.
- State: open. Part of it lands with 4.

### 18. A second run over estrogen's output cannot redo VM chunks

- Found by: STomp demo integration, 2026-11-23.
- Symptom: VM chunks carry the output marker and are skipped as
  `already obfuscated` on a second run, so a build that adds canaries or
  changes options must start from a fresh unprotected copy. The STomp demo keeps
  `<out>.native` for that. Not a bug in the marker, but the docs do not say it.
- State: open (docs).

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
  Ships in 0.5.6.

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
  names both shapes. Ships in 0.5.6.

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
- Fix: uncommitted on branch `claude/eloquent-heisenberg-9128b8`. The hex form
  is replaced by a subtraction (`(13754-13499)`); tests
  `every_number_disguise_is_exact_and_survives_the_minify_reprint` and
  `minified_build_keeps_every_number_disguise` fail on the old code.

### 21. A number disguise test passed whether or not numbers were disguised

- Found by: disguised-numbers session, 2026-11-23.
- Symptom: `numbers_and_booleans_are_disguised_but_keep_their_values` in
  `tests/node_decode.rs` accepted any `0x` in the output, and the decoder's own
  constants always contain `0x`.
- Fix: with 20; the test now looks for `^` or `-`.
