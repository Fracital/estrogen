# Abstract v2 Estrogen migration fixture

## Source and build

The authoritative checkout is `/home/user/jails/unblocker/src/abstract-v2`
(on `host`). The `/home/dev/src` paths belong to a different machine. No
`AGENTS.md` or `STYLE.md` is present in the source checkout.

The integration lives under `target/consumer-integration/abstract/site`, a
copy of the source without its `.git` directory. The fixture links the original
read-only dependency installation through `site/node_modules`. All changes
are inside the fixture. The authoritative checkout is unchanged.

The November 22 follow-up rebuilt a separate fixture on `devbox` from
`/home/dev/src/abstract-v2`. Its files are under
`target/consumer-integration/abstract-katex-worker/`. This directory includes
the fixture-only Vite split, `estrogen.toml`, `site/dist-raw`, protected
`site/dist`, an asset audit, and Chrome logs. The original consumer checkout
was not modified.

`npm run build` succeeds with Vite 8.3.7, TypeScript 7, and 270 transformed
modules. The source uses React, Vite/Rolldown, Scramjet, STomp, bare-mux,
epoxy and libcurl. Vite has both `index.html` and `background.html` entries.
Its `server/proxy.ts` copies transport assets into fixed public directories.

`site/vite.config.ts` has a fixture-only `manualChunks` rule. It splits
`react-dom`, `react`, `scheduler`, `three`, `ogl`, `katex`, the proxy packages,
STomp, and the remaining dependencies. This reduced the main chunk and let
Estrogen compile the larger number of modules to its VM.

## Compatibility configuration

`estrogen.toml` sets `module_globs = ['assets/*.js']` for Vite module chunks and
`shared_runtime = true`. It selects the transport directories as vendor paths.
The proxy name pattern is a sentinel that does not occur in the build.

On `devbox`, the vendor globs use `**/scram/**`, `**/stomp/**`,
`**/baremux/**`, `**/epoxy/**`, and `**/libcurl/**` because the matcher sees
each file's full output path. Using `scram/**` without the leading `**/` sent
Scramjet's browser library through the VM compiler, which broke its dynamic
code path. The corrected globs keep the transport JavaScript on the proxy
rename pass. The root `sw.js` takes the protected classic-script fallback
because it exposes top-level globals.

The default Fracital proxy rename policy broke Abstract. It rewrote
`importScripts('/scram/scramjet.all.js')` to a generated filename, but Abstract
uses fixed filenames in `public`. In Chrome that produced a service worker
script evaluation failure. The fixture configuration keeps those URLs and
cross-file globals stable while the application chunks still use the VM. An
empty `proxy.names` list also produced excessive CPU work in this version of
the Rust binary, so the sentinel avoids the empty regex case.

## Recorded build and coverage

The first build on November 22, 2026 recorded:

- Vite emitted 73 module chunks under `dist/assets/` after splitting.
- Estrogen compiled 72 of 73 chunks to bytecode VM. The remaining
  `katex-BU0w39hb.js` uses the fallback literal pool pass. The isolated VM
  trace (`ESTROGEN_VM_TRACE=1`) identifies `template with no cooked value`
  in this 259,112-byte third-party chunk. Zero VM fallback across all
  chunks is not established; changing tagged-template escape behavior without
  equivalence tests would risk KaTeX compatibility.
- There are 96 served `.js`, `.mjs`, and `.cjs` files including 22 transport
  scripts and one shared runtime. The asset audit found all 96 with the
  Estrogen output marker, with no unmarked served JavaScript.
- Vite module JavaScript size changed from 2,435,038 to 2,207,369 bytes,
  a reduction of 227,669 bytes (9.35%). This includes the shared runtime
  generated outside the 73 Vite chunks only in the total served JS figure.
- The Estrogen CLI returned exit code 0 for 232 scanned files:
  165 obfuscated, 67 skipped. No partial file errors were reported.

A marker proves Estrogen processed a file, not that it became bytecode.
The original 72 VM count is based on the compiled VM call form in those Vite chunks.
`target/consumer-integration/abstract/audit-assets.mjs` exits nonzero on any
unmarked JavaScript file. The KaTeX fallback is not silently counted as VM.

## Verified KaTeX VM fix

The `devbox` rebuild emitted the exact `katex-BU0w39hb.js` at 259,112 bytes.
The previous fallback message, `template with no cooked value`, came from two
untagged templates used to construct KaTeX's lexer regex, around the escaped
surrogate ranges `\ud800` through `\udfff`. In both cases OXC's
`TemplateElementValue.cooked` is present, but it contains lone UTF-16
surrogates. `JSStr::as_str()` returns `None` because these values cannot be
expressed as valid UTF-8. That was incorrectly treated as an invalid escape.

`compiler.rs` now reads the cooked string's `encode_utf16()` code units when
`as_str()` is unavailable. `program.rs` records them in an `utf16` constant;
`runtime.js` builds the JavaScript string from the original code units with
`String.fromCharCode`. A genuinely invalid escape in a tagged template still
has no cooked value and appears as `undefined` in the tag's strings array.
Tagged templates retain their raw strings, frozen arrays, a nonenumerable
`.raw` property, a stable object at each call site, distinct objects for
separate sites, and the receiver of member tags.

`crates/estrogen-core/tests/vm_abstract_katex.rs` has three tests. They inspect
the exact source, compare seven template behavior cases against native Node,
and compare the full KaTeX VM module's `renderToString` output against native
KaTeX, including a lone-surrogate input. All three passed. The strict KaTeX
module compiled into VM with no literal fallback.

The corrected isolated build on November 22 reports:

- **73/73 Vite application chunks compiled to VM**, including KaTeX, with
  **0 application fallbacks**.
- **96/96 served JavaScript assets protected**, including 22 proxy transport
  scripts and one shared runtime, with **0 unmarked JavaScript files**.
- `sw.js` is protected through the classic-script fallback. The 73/73 figure
  applies to Vite's application modules, not third-party proxy libraries.
- The CLI reports 232 scanned files, 165 obfuscated, 1 unchanged in the
  prior matched-vendor test, and 67 skipped; the final 96/96 configuration
  reports **165 obfuscated, 0 unchanged, 67 skipped**.

The corresponding evidence is in
`target/consumer-integration/abstract-katex-worker/coverage.json`,
`protected-build-96.log`, and `chrome-final-96.log`.

## Browser verification

Chrome 157, Vite production preview, `http://127.0.0.1:4178`:

- React home page rendered with Abstract navigation and search.
- `/sw.js`, `/scram/scramjet.all.js`, `/stomp/serviceWorker.js`,
  `/epoxy/index.mjs`, and `/libcurl/index.mjs` returned HTTP 200.
- Submitting `https://example.org` opened the browser view with the Scramjet
  iframe at `/scramjet/https%3A%2F%2Fexample.org%2F`.
- The service worker installed and became active at `/sw.js`.
- The proxied frame contained the real Example Domain page text. The browser
  tab showed `Example Domain`. No Chrome Runtime exceptions were recorded.
- With `ABSTRACT_PROXY=powermouse`, STomp registered its own service worker
  under `/stomp/`, opened a URL in a STomp frame, and returned the Example
  Domain document text. Both proxy tests exited 0 in the same Chrome session.
- The upstream favicon returned HTTP 404. The smoke test ignores this one
  optional icon request; it still fails on other HTTP errors and proxy errors.

The reusable browser probe is
`target/consumer-integration/abstract/chrome-smoke.mjs`. It uses one Chrome
DevTools connection to the local preview. It requires the preview server and
a running Chromium CDP endpoint before execution. The test also checks the
service worker and proxied content, so a rendered browser frame without a
working proxy does not pass. Run it once with default Scramjet settings and
once with `ABSTRACT_PROXY=powermouse` for STomp.

The `devbox` full-VM application build also passed both real proxy browser
tests using the existing Chromium debugger at `127.0.0.1:9357` and the local
Vite preview on port 4189. Scramjet navigated to Example Domain and installed
`/sw.js`. STomp navigated to the same page and activated
`/stomp/serviceWorker.js`. Both rendered the upstream document text without
uncaught page errors. Scramjet's upstream favicon returned 404 as it did for
the native build. The isolated probe is
`target/consumer-integration/abstract-katex-worker/chrome-smoke.mjs`.

## Reproduction

From the Estrogen repository:

```sh
(cd target/consumer-integration/abstract/site && npm run build)
target/debug/estrogen -c target/consumer-integration/abstract/estrogen.toml --jobs 4 target/consumer-integration/abstract/site/dist
node target/consumer-integration/abstract/audit-assets.mjs target/consumer-integration/abstract/site/dist
```

Build and obfuscate once per fresh build. Do not rerun Estrogen over its own
output. No original Abstract files, remote services, Git commits or deployments
were changed. There is no production release verification.

For the `devbox` reproduction, use the isolated checkout and corrected config:

```sh
cd target/consumer-integration/abstract-katex-worker/site
npm run build
cd ../../../../
target/debug/estrogen \
  -c target/consumer-integration/abstract-katex-worker/estrogen.toml \
  --jobs 4 target/consumer-integration/abstract-katex-worker/site/dist
ESTROGEN_CDP=http://127.0.0.1:9357 \
  node target/consumer-integration/abstract-katex-worker/chrome-smoke.mjs
```

Use Node 24 for the Vite build. The smoke script expects a local Vite preview
at `http://127.0.0.1:4189` and an existing Chromium debugger. The isolated
`site/dist-raw` directory preserves the exact native JavaScript for VM parity
tests; the script above should be run against a freshly built output tree.
