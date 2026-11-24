# Proxy integration coverage

Local source and browser evidence from November 22 and 23, 2026. This report is not a
deployment report. The source checkouts and test fixtures are uncommitted and no
production domains have been updated as part of these checks.

## Verified matrix

| Target                    | Build and protected assets                                                                                                                            | Real-browser integration                                                                                                                                          | Remaining full-VM blocker                                                                                                                                                     |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| estro.help                | Astro/WASM release build: 7/7 JS files including `sw.js`, 369,706/369,706 source JS bytes in VM, zero fallbacks                                       | Chrome WebAssembly, CodeMirror and Obfuscate pass                                                                                                                 | Full for this site build, not arbitrary JavaScript                                                                                                                            |
| STomp (powerMouse)        | 38/38 JS VM (100% of original bytes), native service worker compiled from source, strict gate passes                                                  | Chrome VM injector and VM service worker, Wisp upstream HTML plus follow-up fetch; native/protected 2048 and Tetris pass                                          | None in the isolated build; original consumer release unmodified; TLS, QUIC and WebRTC untested                                                                               |
| Holy Unblocker (website2) | 199/199 served JS VM, strict gate passes: 167 built (client, SSR, shared runtime), 27 engine files, 3 Ruffle, the service worker and the HU bootstrap | Chrome UV and Scramjet reach Example Domain under the compiled worker, Scramjet Wisp 10 sent / 8 received, zero errors; cloak, links, Ruffle and `window.HU` pass | Routes are per build, not per visitor; HU API untested (no theatre database in the fixture, native fails the same way); deployment untested                                   |
| SystemYA                  | 48/48 original JS VM (100% of bytes) plus one shared runtime                                                                                          | Chrome five-route native/VM parity, 3/3 runs and 100 stress loads with zero errors                                                                                | SystemYA's own `verify-vm.mjs` must look past the classic-script shell; real edge proxy untested                                                                              |
| abstract v2               | 95/95 raw JS VM (100% of bytes), strict `--require-full-vm` gate passes, no `no_vm_globs`: all 73 app chunks, `sw.js` and 21 of 21 transport scripts  | Chrome Scramjet and STomp reach Example Domain, active SWs, zero page errors                                                                                      | `function_source` keeps the source of the Scramjet codec in `scramjet.all.js` and `scramjet.bundle.js`; original source and live deployment untested                          |
| Fracital                  | 238/238 JS VM (100% of bytes), strict `--require-full-vm` gate passes, no `no_vm_globs`, zero canaries, 300 references valid                          | Chrome direct app, Catamount Ctrl+E in a closed root, Scramjet and UV over Wisp, Monaco ts/json/css/html workers, CDP debugger pause, iframe hook paths pass      | `function_source` keeps the source of 5 stringified functions (Scramjet codec and `getInjectScripts`, one in Ruffle, one in the service worker); auth and deployment untested |

The November 22 evening rebuild uses a CLI with classic-script global
support, `super.x = v`, computed-key order, async and generator closure
prototypes, and the `no_vm_globs` option. Its evidence is under
`target/consumer-integration/`: `stomp-superset/`, `systemya-superset/`,
`website2-superset/`, `abstract-superset/diag-kinds-noscramall/` and
`fracital-namefix/legacy-vm-ctl-native/` with `fracital-namefix/superset/`.

Function source text was the last gap. Scramjet, in both Fracital's controller
and abstract's `scramjet.all.js`, turns functions into text and evaluates that
text in another frame, which `function name() { [native code] }` cannot do.
`function_source` (on by default) finds such functions statically and keeps
their source as their `toString()` text, so Fracital's controller now runs in
the VM. Its evidence is `target/consumer-integration/fracital-fnsource/`, built
with `bin/estrogen-fnsource`. Abstract's two Scramjet bundles run in the VM the
same way; its evidence is `target/consumer-integration/abstract-fnsource/`. On
abstract's Scramjet page, the realms probe finds 6 reads that differ from the
native build, down from 8: Scramjet's own frame hooks read as `[native code]`
where the native build shows their source.

## Release candidate re-gate

Every site was rebuilt with the release candidate (`bin/estrogen-rc2`, sha256
`c592f809`) on November 23 with the recipe of its previous run, into
`target/consumer-integration/<site>-rc2/`, each with a `summary.json` that diffs
it against rc1. rc2 adds the dispatch performance work in
[BENCHMARKS.md](BENCHMARKS.md), function kinds that match native (methods,
accessors and async functions are not constructors; generator objects inherit
the function's `prototype`), and the VM path for a file the proxy vendor globs
select but that holds no proxy names. Every count in the matrix held, every
browser test passed, no console error appeared that the native build lacks,
and each site kept the same `function_source` list. estro.help went from 6/7 to
7/7: its `sw.js` matched the default `**/sw.js` proxy glob with no proxy names
and was left unprotected; it now runs in the VM and still registers, caches and
serves the page offline. Output JS grew 0.5% to 2.2% per site. On website2 the
VM build's script time at load is about 8x native; the table is in
[BENCHMARKS.md](BENCHMARKS.md).

These numbers describe specific local build outputs, not all JavaScript language
features or live production domains. All JS protected is different from all JS
executed by the VM.

The Holy Unblocker count covers every script the built server sends: the 167
Astro client, SSR and shared runtime files, the 27 engine scripts from the
124-entry vendor registry at their hashed `/_astro/` paths, Ruffle's three, the
service worker and the `/cdn/index.js` bootstrap. `website2-vendor-inventory.mjs`
reads a fixture with `dist/server/proxy-build.json` as served and fails on a
fallback, a plain file or a registry script the build did not write. Without
that file it inventories the per-request sources, as before.

The latest Abstract KaTeX VM pass preserves lone UTF-16 surrogates in cooked
template strings and retains native tagged-template identity and raw values.
Its isolated source build reaches 73/73 application chunks in VM while
retaining protected classic/vendor fallbacks and passing Chrome Scramjet and
STomp real upstream navigation. See `docs/migrations/abstract-v2.md`;
do not apply 73/73 to third-party transport scripts.

Independent relay parity also passed under Node 22 and real Chrome. The
native and VM-transformed powerMouse service workers both installed, controlled
fetches and exchanged a real TCP echo payload through the isolated holyWisp
relay. The received text was identical in both cases (wisp-echo-42). Run
the local-only fixture with ESTROGEN_CDP set via npm run test:vm-wisp. The
relay permits loopback traffic only for this ephemeral test and must not be
used as a public Wisp configuration.

### Website2 full VM integration

website2 used to template every engine file per request: renamed proxy
globals, the service prefixes, the worker path and the hashed vendor paths,
all derived from a seed in the visitor's cookie. VM bytecode cannot be
templated, so those files shipped from `node_modules` as plain text, and the
app's own VM chunks needed `ESTROGEN_VM_STABLE_PROXY_GLOBALS=1`.

`npm run build` now ends with `scripts/estrogen-build.mjs`. It mints one route
seed, renames the proxy globals in the app chunks, and passes every engine
root and Ruffle to `obfuscate({ vendor })` with a `rename` hook that writes each
file to its hashed path and a `transform` hook that applies the same templates
the dev server does. The service worker and the HU bootstrap are compiled into
`dist/server/estrogen-private/`, outside the served tree. `run-server.js`
reads `dist/server/proxy-build.json` and serves every visitor that seed's
routes; `HU_PROXY_BUILD=0` restores per-visitor templating, and `astro dev`
keeps it. The global renaming is not weakened: each build draws new names.

Evidence from November 23, 2026 is under
`target/consumer-integration/website2-vendored/`: the strict inventory
(`inventory.json`, 199/199), the UV and Scramjet browser run
(`proxy-parity.json`: zero failed requests, page errors or console errors),
and the Ruffle and cloak logs. The dev server returned byte-identical bodies
and headers for all 127 registry, worker, bootstrap and Ruffle paths with the
new code and with the original four files. Accounts are disabled and the
fixture has no theatre database, so `HU.query` fails with HTTP 500 on both the
native and the compiled build. The migration notes are in
docs/migrations/website2-proxy-parity.md.

### Fracital hybrid VM integration

A preliminary full-VM build marked all 238 JS assets but leaked 13
mandatory plaintext canaries. A corrected isolated two-pass build applies
the original Fracital protector for vendor, Wasm, storage and HTML mapping,
restores raw Vite app chunks to avoid double-encrypted hydration failure,
then runs Estrogen. It achieves zero canaries, 300 valid asset references,
all 70 Vite app chunks on VM and functioning Chrome direct/Catamount
Ctrl+E app rendering. A local Node backend was then run from the isolated
`legacy-site/` fixture with the latest hybrid distribution. A new Chrome
test, `npm run test:fracital-proxy`, passed actual upstream Example Domain
navigation through both Scramjet and Ultraviolet. Both used the active
`/sw.js` service worker and the live `/wisp/` WebSocket relay. Scramjet
exchanged 9 sent / 8 received frames; UV exchanged 16 sent / 14 received
frames, with zero page errors. This verifies HTML navigation, but not
TLS transport parity, downloads, persistence, authentication or production
deployment.

The newly compiled VM `debugger` opcode preserves real Node inspector and Chrome
DevTools pause/resume semantics. Rebuilding the isolated hybrid with that
compiler also VM-compiles eight original Monaco workers without stripping
any debugger statement. The latest build is **222/238 VM**, with **16 protected
native fallbacks**, zero mandatory canary leaks and 300 valid references.
Chrome direct app and both actual upstream proxy engines passed. A correctly
configured host-aware backend also passed Catamount before Ctrl+E and closed
shadow-root uncloak after Ctrl+E with zero unexpected page errors. The strict
whole-tree gate correctly fails on the 16 classic-global/AMD/worker fallbacks;
Ruffle's flash player runs in VM. The exact
reproducible script is under
target/consumer-integration/fracital-full-vm/build-legacy-vendor-vm.sh;
see docs/migrations/fracital-vm-followup.md. Retain the working original
production Fracital build.

### Reusable coverage checks

The source/output verifier npm/estrogen/test/verify-proxy-assets.mjs
reports per-file VM/fallback modes and byte-weighted coverage. It inventories
`.js`, `.mjs` and `.cjs`, including CommonJS vendor bundles such as libcurl.
`npm run test:proxy-assets` verifies that a protected CJS fallback fails the
strict gate and that an unprotected CJS file fails even without strict mode.
`--require-full-vm` fails on any fallback. The
npm/estrogen/test/website2-proxy-parity.mjs browser test checks actual
UV and Scramjet navigation in separate service-worker contexts.
npm run test:stomp-legacy-games validates that both native and protected
2048 expose six constructors and spawn tiles with arrows, and Tetris
starts on Space with no JavaScript exceptions. This validates fallback
behavior without claiming those scripts run in the VM.

STomp's original `injectDocument.js` is now compiled fully into VM: a new
computed `SetFunctionName` opcode preserves method names, numeric/Symbol keys,
computed accessors and anonymous function expressions. Ten strict native/VM
parity checks pass in `npm/estrogen/test/stomp-injector-parity.mjs`. Its
unpatched original source VM script passed a fresh Chrome Wisp HTTP upstream
navigation test and follow-up request with the original service worker hash.
The new known-good isolated dist is `target/consumer-integration/stomp-corefix-dist/`,
with **31/38 VM and seven protected classic-script fallback files**. See
`docs/migrations/stomp-vm-injector.md`. This does not establish 38/38 VM.

The SystemYA static fixture has a five-route native/protected parity test:
`npm run test:systemya-browser`. The test opens fresh Chrome contexts in the
shared CDP browser, checks HTML status, route state, frames and page errors for
`/`, `/?2`, `/?9`, `/player.html` and `/theatre.html`. A Node 22 run passed
with zero page exceptions. A separate exploratory route sweep observed one
`Cannot read properties of undefined (reading 'state')` controller error in
`/?2`; later native and VM repeat runs did not reproduce it. This is not
proof of reliable live proxy transport. The static server lacks `/api/` and
`/cdn/` edge services, which cause known 404 responses.

## Fracital decoy coverage

All 15 original Astro decoy projects compiled successfully. The protected
Fracital backend served 162 HTML pages and 97 byte-identical non-HTML assets
across the 15 hosts (259 routes/assets). In one connected Chromium instance,
all 15 hosts passed their own homepage, per-host loader, plain-load concealment,
Ctrl+E closed-root app, protected app resources, and direct-host accessibility
checks, with zero unexpected JavaScript errors. The 15 domains are:
abelefamilyfoundation.org, caregiverhealth.org, catamounthealth.org,
grovelandlibraryfriends.org, healthpromotionproject.org,
landescommunityfoundation.org, mccluskeycaresfoundation.org,
mindfullifecommunity.org, newcollegefoundation.org,
northcountyliteracyfoundation.org, reclaimhopefoundation.org,
thrivelearningcommunity.org, welllifehealth.org,
westsidealumnifoundation.org, and whitepicketfencefoundation.org.

The tests use local host headers and built source, not DNS or external live
deployments. Fracital's per-host loader prefix is selected from `analytics`,
`insights`, or `metrics` by domain. An initial test assuming the same prefix
for every host failed incorrectly and was corrected before the 15/15 pass.

Local smoke commands, with a test-only Fracital server using the built decoy
directory, are:

```sh
FRACITAL_TEST_URL=http://127.0.0.1:8137 \
  npm run test:fracital-routes
ESTROGEN_CDP=http://127.0.0.1:9357 \
  FRACITAL_TEST_URL=http://127.0.0.1:8137 \
  FRACITAL_TEST_HOST=catamounthealth.org \
  npm run test:fracital-browser
```

The second command is reusable for every hostname in the local built decoy
directory. Never use `WISP_ALLOW_LOOPBACK=1` on a public proxy relay; it is
only safe in isolated local fixtures.

## Required before a credible 100% claim

1. Preserve runnable behavior for every protected output, and build a
   fail-closed manifest of every required JS asset and protection mode.
   A transformed file is not necessarily VM-executed; the test must report
   literal-pool fallback separately.
2. Add VM compiler support with native parity tests for classic-script globals
   and other currently unsupported forms. Abrupt completions across finally
   blocks and iterators, labeled or not, now compile with native parity.
   KaTeX UTF-16 templates, real debugger pauses and STomp's document-hook
   computed names now have native/VM and browser parity. Do
   **not** force module semantics on classic global scripts merely to hit 100%.
3. Repeat fully protected production builds and real upstream proxy scenarios
   through each engine and each hosting architecture. STomp's current successful
   local Wisp test covers HTTP, not TLS, QUIC, WebRTC, Tor or reconnect parity.
4. Verify live production domains, real origin policy, host routing, security
   headers, caching, service worker upgrades and deployment configuration
   separately. No deployment was authorized or performed.
5. Reconcile Fracital's pre-existing 19 TypeScript unused-declaration reports;
   preserve the source-built decoy routing and SDK behavior while migrating.

See `HANDOFF.md`, `docs/PROJECT_STATUS.md`,
`docs/migrations/systemya-vm.md`, and `docs/migrations/abstract-v2.md`
for detailed commands and isolated fixture limitations.
