# SystemYA full VM integration audit

SystemYA source: `/home/dev/src/SystemYA`. The source is outside the approved
write roots for this worker. This audit and the optional VM check are isolated
under `target/consumer-integration/systemya/`.

SystemYA builds a static Astro site with four `_astro/*.js` client chunks and
copies STomp, powerMouse, and Ruffle bundles into `dist/`. Its `prebuild` stages
those assets before `astro build`; its ordinary `build` includes static output
checks. Do not replace those existing steps or rewrite the source vendor files.

The current estrogen CLI can process the staging build with:

```sh
target/release/estrogen -j 4 --module-glob '_astro/*.js' --shared-runtime --verbose target/consumer-integration/systemya/qa-clean-dist
node target/consumer-integration/systemya/verify-vm.mjs target/consumer-integration/systemya/qa-clean-dist
```

First run on a fresh copy of SystemYA `dist/`: 49 JS assets, 43 with estrogen
headers, 6 unchanged. The six unchanged paths are the two Ruffle `pc.*.js`
chunks, the Ruffle `pl.*.js` bundle, both STomp `ob.*.js` bundles, and STomp
`sb.*.js`. `estrogen` exited successfully after processing 142 total files:
79 obfuscated, 7 unchanged, 56 skipped. This does not meet the requested
100% VM coverage; `estrogen` currently falls back or leaves these bundles
unchanged. Investigate and repair the compiler coverage before making the
obfuscation step a production gate.

The Astro output must preserve `dist/index.html`, `_astro/` module loading,
the neutral vendor file names and `stomp-build.json` asset links, along with
the dedicated `/room/`, `/api/`, `/cdn/` and `/v1/` edge paths. The VM runtime
is not a substitute for the STomp build preparation. Once all 49 JS files
compile and Chrome proxy/player smoke tests pass, the recommended integration
is to run `estrogen -j 4 --module-glob '_astro/*.js' --shared-runtime dist`
after the existing `astro build` and `verify-static-dist` steps, then execute
`verify-vm.mjs dist` and `verify-static-dist` again. Never process an already
protected `dist` a second time.

An isolated `npm run build` attempt on this machine reached the SystemYA
`prebuild` step but failed with `ERR_UNKNOWN_FILE_EXTENSION` for
`src/systemya/obfuscate.ts` under Node 20.19.2. SystemYA's package requires
Node >=22.22.1. Rerun under a supported Node version before judging build
compatibility. The existing production source and deployment were not changed.

## Node 22 and Chrome retest, 2026-11-22

`npx -y -p node@22.22.1 -c 'npm run build'` succeeded in the isolated
SystemYA source copy: Astro produced 10 static pages, and
`scripts/verify-static-dist.mjs` passed. With
`ESTROGEN_VM_TRACE=1 target/release/estrogen -j 4 --module-glob '_astro/*.js' --shared-runtime`
against that new dist, estrogen reported 79 obfuscated, 7 unchanged, 56
skipped out of 142 inputs. There were 49 JavaScript assets after emission
of the shared runtime. Exactly six existing JavaScript files remained
byte-for-byte unchanged: the Ruffle main bundle and two Ruffle split chunks,
both STomp omnibox bundles, and STomp SearchBuilder. These are not already
protected. Default `[proxy] vendor = ['**/vendor/**', '**/sw.js']` routes
them through the proxy token rename pass, which can produce no edits.

On a five-file standalone repro with `[proxy] vendor = []`, both Ruffle
webpack chunks, STomp omnibox and STomp SearchBuilder compiled to VM. The
Ruffle main bundle (460617 source bytes) declined with the precise VM trace
`labeled continue across nested iterators`; its literal pool fallback
completed. Three UI files also fell back: `ui/kz.*.js` (80567 bytes,
`top-level var needs a script kind`), `ui/ma.*.js` (213547 bytes,
`a classic script top-level declaration is a page global`) and
`ui/ep.*.js` (42985 bytes, same page-global reason). The original
`dist/` has no estrogen headers on the six unchanged files.

A Chromium CDP smoke using existing port 9357 loaded both `/` and `/?2`.
The unprotected baseline had no JavaScript exceptions. The estrogen
protected default build rendered `/` but broke `/?2` with
`Class extends value undefined` and `StompController is not defined`
from `ui/ma.*.js`, as well as static-server 404s (edge-only paths also
404 in the baseline). This is a verified semantic regression. The default
rename rules include the `stomp` token and can rewrite symbols shared by
the UI and vendor. Do not ship this configuration until the proxy route
passes the browser smoke. Full VM coverage is not yet achieved and the
existing isolated `build-vm.mjs` deliberately fails its coverage gate.

## Passing compatibility candidate

A second candidate was built with `[proxy] names = ["__systemya_no_proxy_substitution_7f81"]`, which leaves the default vendor classification intact and matches no proxy-name token. This pass completed: 142 inputs, 59 obfuscated, 27 unchanged, 56 skipped. Browser CDP 9357 loaded both `/` and `/?2` without JavaScript exceptions, matching the unprotected baseline. The three edge-only missing resources still gave local static-server 404s on both variants. This candidate preserves the UI/proxy controller contract but does not satisfy full VM protection: vendor bundles remain unchanged. Do not describe it as 100% VM coverage.

The full SystemYA verification suite passed under Node 22.22.1: 87 tests, 86 passing, 1 skipped, 0 failed. Astro production build also passed. The remaining technical blockers are VM support for classic script top-level globals (three UI files), labeled `continue` across nested iterators (Ruffle main bundle), and explicit treatment of vendor scripts as VM candidates while preserving classic-global and worker contracts. A future pass should fail the build if any executable JS remains outside VM after testing actual browser equivalence.

## Final VM coverage candidate and enforced gate

The best tested candidate uses `target/consumer-integration/systemya/full-vm.toml`:

```toml
[proxy]
vendor = []
names = ["__systemya_no_proxy_substitution_7f81"]
```

This opts every bundled JavaScript asset into the VM attempt while disabling the default proxy-name replacement that broke the controller globals. On Node 22.22.1, `npx -y -p node@22.22.1 -c 'node target/consumer-integration/systemya/build-vm.mjs'` successfully built 10 static routes and completed estrogen, then **correctly exited nonzero** at the explicit VM coverage gate. The production-equivalent output contained 48 original JavaScript assets and one generated shared runtime. Of the originals, 44/48 (91.67%) compiled to VM; four used the supported literal-pool fallback (`ui/ep.*.js`, `ui/kz.*.js`, `ui/ma.*.js`, `vendor/pl/pl.e68c8f594178.js`). All 49 emitted JavaScript files have estrogen headers; zero are unprotected. `node scripts/verify-static-dist.mjs` passed again after transformation.

This exact configuration passed Chrome CDP smoke on both `/` and `/?2`, with the same edge-route 404s as baseline and no browser JavaScript exceptions. It is currently the closest semantically compatible protected build and not a complete 100% VM build. `verify-vm.mjs` deliberately distinguishes literal-pool fallback from VM compilation and rejects the four fallback assets. Resolving them requires VM compiler support for classic script top-level globals and the Ruffle labeled iterator continuation, plus regression coverage of the controller's global contract. No production publish or source repository modifications occurred.

## Newer 46/48 candidate and static browser parity

The subsequent `target/consumer-integration/systemya/source/dist` candidate
contains 48 original JavaScript assets, 46 VM chunks and two protected native
fallbacks (`ui/ep.6f6d3b62.js` and `ui/ma.6f6d3b62.js`). Its single shared VM
runtime raises the total output count to 49 scripts. All 49 have Estrogen
headers. `node target/consumer-integration/systemya/verify-vm.mjs
target/consumer-integration/systemya/source/dist` correctly rejects those two
fallbacks while reporting zero unprotected files. The Ruffle main bundle
`vendor/pl/pl.e68c8f594178.js` compiles into VM in this candidate.

The repeatable `npm/estrogen/test/consumer-systemya-browser.mjs` compares five
static routes against the native SystemYA build using the existing Chrome CDP
session with fresh browser contexts. The following invocation passed under
Node 22 with zero page exceptions:

```sh
ESTROGEN_CDP=http://127.0.0.1:9357 \
SYSTEMYA_NATIVE_ORIGIN=http://127.0.0.1:8175 \
SYSTEMYA_PROTECTED_ORIGIN=http://127.0.0.1:8174 \
npx -y -p node@22 -c 'npm run test:systemya-browser'
```

The five routes were `/`, `/?2`, `/?9`, `/player.html` and `/theatre.html`.
The test checks HTTP 200, the root page type, iframe count, rendered content
and JavaScript exceptions. Known 404 responses from the absent static-fixture
API and CDN endpoints do not prove that the live edge proxy works. A separate
exploratory five-route sweep observed one transient `undefined.state` error
from `vendor/rt/ct.*.js` during `/?2`. Three fresh protected app context runs
and a subsequent sequential run did not reproduce it. The remaining real edge
proxy and intermittent controller failure must be investigated before release.
No original source repository or production deployment was changed.
