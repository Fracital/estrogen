# Fracital VM and canary follow-up, November 22, 2026

The fixture now has a working combined pass that reduces Fracital's 13 mandatory plaintext canary hits to **0**. The unmodified Fracital scanner and reference guard both pass. All 70 Vite app chunks compile to the Estrogen VM and render in Chromium. The whole-tree VM gate still fails because 25 of 238 JavaScript files use protected native fallback.

| Output                        | Estrogen-marked JS |   VM JS | VM app chunks | Canary hits | Reference guard |
| ----------------------------- | -----------------: | ------: | ------------: | ----------: | --------------- |
| Original aggressive output    |            238/238 | 223/238 |         70/70 |          13 | pass            |
| Combined vendor and VM output |            238/238 | 213/238 |         70/70 |       **0** | pass            |

The working build is `target/consumer-integration/fracital-full-vm/legacy-vendor-vm-repro/`. Its standalone build script is `build-legacy-vendor-vm.sh` in the same fixture directory. It starts from the raw Vite distribution, runs the copied Fracital `scripts/obfuscate-build.mjs` once over the entire distribution, restores raw Vite `assets/` from that same build, removes the legacy idempotency comment from vendor and service worker JavaScript, then runs Estrogen with `all-vm.toml`. The legacy pass supplies consistent name substitutions for vendor scripts, Wasm exports and persistent stores. Estrogen owns the Vite app chunks and encrypts their literals inside the VM.

The restore step is necessary. Applying both passes to the legacy-encrypted app chunks produced an empty visible page in Chromium: the title remained `Workspace`, body text was empty, and the root was 12,775 bytes. The original Fracital pass alone rendered correctly, and the combined build with the raw app chunks restored rendered correctly. The fixture's `chrome-smoke.mjs` now checks the direct page title and visible `UV` and `Scramjet` text. It rejected the blank-page build.

The combined build passed the direct Chromium smoke on port 4396. It rendered the `Fracital` title, a 53,699-byte root, and visible proxy version labels without page errors. An independent direct Chromium check found both `$scramjet` and `$scramjetController` globals as objects and opened a WebSocket connection to the preview server's `/wisp/` path. That verifies the socket upgrade, not a full proxied page load. Catamount initially rendered its decoy with no app root and loaded `/analytics/t2f4a6d17.js`. After Ctrl+E, its title remained unchanged, one shadow host existed and the application root had 53,026 bytes. The Chromium report is `legacy-vendor-vm-repro-chrome.json`, with `failures: 0`. The server used the fixture's `legacy-site/` and `cloaks/`, with the existing CDP browser on port 9357.

The strict `release-gate.sh legacy-vendor-vm-dist` result was `vm=1 canaries=0 references=0`, exit 1. The 25 fallback scripts are `libs/filer.min.js`, `sw.js`, four Scramjet controller and core files, ten Monaco editor files, `vendor/flash/player.js`, three UV and bare-mux files, and five Stomp runtime files. Each is marked as fallback protected in `legacy-vendor-vm-audit.json`. The earlier aggressive run had 15 fallbacks; the legacy vendor transform introduces ten more unsupported VM forms. This output is **not release-ready** for the requested 100% VM coverage.

Vite preview returns HTTP 503 for `/api/me` without the backend. The Catamount test uses a spoofed HTTP origin; its service worker reports that the browser does not support service workers on that origin. Live Wisp and proxy navigation, persistent IndexedDB migration, and signed-in flows were not exercised. These remain release checks even if VM coverage reaches 238/238.

No original consumer checkout, Estrogen Rust compiler, or deployment was changed. No commit or push was made.

## Follow-up: source modes and current VM coverage

The Estrogen debug binary was rebuilt at 17:38:41 UTC while this fixture was under test. With that binary, both the default `all-vm.toml` build and the `monaco-module.toml` build compile **214/238 JS files** into the VM. Both compile all 70 Vite application chunks. The new VM file is `vendor/flash/player.js`: it compiled in an isolated source trace, and the refreshed binary also compiles it in the complete distribution. It remains a classic page script. No module hint was used for it.

The source for this trace came from the isolated `legacy-stage/` Fracital-protected output, before the Estrogen pass. Only `/*__FRX_OBF__*/` idempotency comments were removed before tracing. `ESTROGEN_VM_TRACE=1` was run against the 25 original fallback scripts with `-j 1`; `trace-output.log` contains the compiler diagnostics. The 24 files still outside the VM have exactly 15 `top-level var needs a script kind`, 8 `debugger statement outside the subset`, and 1 `expression outside the subset` failures. The source bytes identify each file in the trace.

| File relative to dist                                     | Actual loading mode or evidence                         | VM trace reason                              |
| --------------------------------------------------------- | ------------------------------------------------------- | -------------------------------------------- |
| `libs/filer.min.js`                                       | Classic page script tag                                 | `top-level var needs a script kind`          |
| `sw.js`                                                   | Classic service worker using `importScripts`            | `top-level var needs a script kind`          |
| `vendor/core.090bfb61.js`                                 | Classic deferred page script                            | `top-level var needs a script kind`          |
| `vendor/ctl.090bfb61.js`                                  | Classic deferred page script                            | `top-level var needs a script kind`          |
| `vendor/ctl.frame.090bfb61.js`                            | Classic injected controller script                      | `top-level var needs a script kind`          |
| `vendor/ctl.sw.js`                                        | Classic worker script imported by `sw.js`               | `top-level var needs a script kind`          |
| `vendor/editor/vs/assets/css.worker-URu8fCFR.js`          | Monaco module worker entry                              | `debugger statement outside the subset`      |
| `vendor/editor/vs/assets/editor.worker-lj3bdIIn.js`       | Monaco module worker entry                              | `debugger statement outside the subset`      |
| `vendor/editor/vs/assets/editorWebWorkerMain-CA_vMoUU.js` | Worker bundle, loading mode not established             | `debugger statement outside the subset`      |
| `vendor/editor/vs/assets/html.worker-D1SL3iM8.js`         | Monaco module worker entry                              | `debugger statement outside the subset`      |
| `vendor/editor/vs/assets/json.worker-CoJx_OPf.js`         | Monaco module worker entry                              | `debugger statement outside the subset`      |
| `vendor/editor/vs/assets/ts.worker-BWKtMYOk.js`           | Monaco module worker entry                              | `debugger statement outside the subset`      |
| `vendor/editor/vs/editor-KLE6jdfb.js`                     | AMD `define(...)`, classic loader                       | `expression outside the subset`              |
| `vendor/editor/vs/editorWorkerHost-fVE1cjcC.js`           | AMD `define(...)`, classic loader                       | `debugger statement outside the subset`      |
| `vendor/editor/vs/language/typescript/ts.worker.js`       | AMD `define(...)`, classic loader                       | `debugger statement outside the subset`      |
| `vendor/editor/vs/loader.js`                              | Classic AMD loader                                      | `top-level var needs a script kind`          |
| `vendor/flash/player.js`                                  | Classic dynamic page script, exposes `RufflePlayer`     | No fallback with current binary: VM compiled |
| `vendor/mx.090bfb61.js`                                   | Classic `SharedWorker` without module option            | `top-level var needs a script kind`          |
| `vendor/pc.090bfb61.js`                                   | Classic UV client script                                | `top-level var needs a script kind`          |
| `vendor/pk.090bfb61.js`                                   | Classic UV bundle imported by worker                    | `top-level var needs a script kind`          |
| `vendor/rt/rl.090bfb61.js`                                | Stomp rewriter library used in classic worker injection | `top-level var needs a script kind`          |
| `vendor/rt/rw.090bfb61.js`                                | Stomp classic worker                                    | `top-level var needs a script kind`          |
| `vendor/rt/sw.090bfb61.js`                                | Stomp classic service worker registration               | `top-level var needs a script kind`          |
| `vendor/rt/wf.090bfb61.js`                                | Stomp injected worker code, classic path                | `top-level var needs a script kind`          |
| `vendor/rt/wk.090bfb61.js`                                | Stomp injected worker code, classic path                | `top-level var needs a script kind`          |

The five Monaco module worker entries are reached through AMD URL wrappers and a `new Worker(..., { type: "module" })` call in `vendor/editor/vs/workers-BBttULjf.js` and `vendor/editor/vs/editor-KLE6jdfb.js`. The fixture's `monaco-module.toml` adds module globs for those five entries only. It excludes the unproven `editorWebWorkerMain` bundle and all classic SDK scripts. The wider initial module-glob trial and the final five-entry trial both left the same 24 fallbacks. `--module-glob` does not bypass unsupported `debugger` or expression nodes. Marking classic globals as modules to clear the gate would change their cross-script bindings.

| Current-binary build        | Marked JS |   VM JS | App VM | Canary hits | References | Browser smoke             |
| --------------------------- | --------: | ------: | -----: | ----------: | ---------- | ------------------------- |
| `legacy-vm-current-default` |   238/238 | 214/238 |  70/70 |           0 | 300 pass   | direct and Catamount pass |
| `legacy-vm-proven-monaco`   |   238/238 | 214/238 |  70/70 |           0 | 300 pass   | direct and Catamount pass |

Both browser runs reused Chromium CDP port 9357. The direct page rendered `Fracital`, with a 53,699-byte root and visible `UV` and `Scramjet` version labels. Catamount first rendered its decoy with no app root. Ctrl+E created one shadow host and an application root of 53,026 bytes in the default build and 52,926 bytes in the module-hint build. Both had `failures: 0`. A separate browser probe loaded `/vendor/flash/player.js` in both builds and verified that `window.RufflePlayer` was an object with `newest()` and `createPlayer()` functions, with no page errors. Playback of an actual SWF has not been exercised.

The strict gate returned `vm=1 canaries=0 references=0`, exit 1 for both. One early module-hint build failed the unchanged scanner because randomized output contained the canary `SNOOT` in `assets/MXU6u8DP.js`; a fresh build passed. The original source and earlier successful outputs did not contain this plaintext, so the build randomness can trigger a hard failure. The scanner was neither bypassed nor modified. The final verified coverage is **214/238 (89.9%) VM**, with **24 protected native fallbacks**. Full VM coverage, backend authentication, and persistent store migration still require testing. Real upstream browsing was subsequently verified below.

## Real upstream proxy navigation through the hybrid

The isolated `legacy-site/` backend was run using its `dist` symlink to
`legacy-vm-current-default`, without modifying the original Fracital checkout.
It started holyWisp and the Node/Hono backend on port 4398 with accounts
disabled. Existing shared Chrome CDP 9357 used fresh browser contexts for
each engine. The main application loaded with its `/sw.js` worker active.

`npm/estrogen/test/consumer-fracital-proxy-browser.mjs` changes the proxy
engine in the isolated Filer settings, reloads the app, enters
`https://example.com/` in the real address bar and waits for the upstream
page text inside the proxied iframe. It verifies a Wisp WebSocket sent and
received data and that JavaScript did not throw. The following command passed:

```sh
ESTROGEN_CDP=http://127.0.0.1:9357 \
FRACITAL_PROXY_ORIGIN=http://127.0.0.1:4398 \
npx -y -p node@22 -c 'npm run test:fracital-proxy'
```

Scramjet rendered Example Domain under `/~/sj/` with 9 sent and 8 received
Wisp frames. Ultraviolet rendered it under `/~/v/` with 16 sent and 14
received frames. Both had an active `/sw.js`, zero page exceptions and zero
socket errors. Log: `real-proxy-browser.log` in this fixture.

This closes the earlier upstream HTTP navigation gap for the tested local
hybrid. It does not change the VM count: **214/238**, with 24 protected native
fallbacks. The unchanged strict VM gate still fails, and logged-in flows,
transport variations, persistent storage upgrades and live host checks remain
untested. No original consumer repository, production domain or release
configuration was changed.

## New VM debugger opcode and 222/238 hybrid

The later Rust VM adds a real `DEBUGGER` instruction: the VM executes a native
JavaScript `debugger;` statement inside its handler, preserving DevTools pause
behavior rather than silently removing it. The new
`crates/estrogen-core/tests/vm_debugger_parity.rs` validates six native/VM
Node inspector cases, Chrome CDP native and VM pause/resume traces, and the
unmodified raw source of eight Monaco worker bundles that previously fell
back solely because of `debugger` statements.

`build-legacy-vendor-vm.sh legacy-vm-debugger-corefix` generated a new isolated
hybrid without touching Fracital source. Its audit is
`coverage-debugger-corefix.json`: **238/238 original JS protected, 222 VM,
16 protected fallback**, all 70/70 Vite application chunks VM, zero
unprotected. Fracital's untouched `check-plaintext-leaks.mjs` passed with
zero canaries; its `check-dist-refs.mjs` passed 300 output file references.
The strict all-VM gate necessarily still fails on the 16 fallbacks, including
AMD/Monaco loader, legacy global SDKs and service workers. No bypass or
canary exception was added.

The newer hybrid passed `chrome-smoke.mjs` direct-host rendering and
`npm run test:fracital-proxy` against an actual local Node/holyWisp backend:
both Scramjet and Ultraviolet loaded upstream `https://example.com/`, with
an active VM service worker, Wisp sent/received frames and zero page errors.
Their log is `proxy-debugger-corefix.log`.

An initial Catamount test on the ordinary direct-host fixture served the
Fracital application before Ctrl+E, which failed the decoy gate for a **host
configuration issue**, not a VM failure. A second test started a separate
backend with `CLOAKS_DIR` pointing at the 15 source-built Astro decoys. The
`chrome-smoke.mjs` direct/Catamount check then passed with `failures: 0`:
Catamount loaded its original source-built decoy without an app root before
activation, Ctrl+E mounted the protected app in a closed shadow root, and the
decoy title/content remained. The real browser reported only the expected
nonsecure-test-origin service-worker warning for that spoofed domain. Evidence
is in `chrome-debugger-corefix-host-aware.log` and the temporary backend's
`backend-debugger-decoy.log`. The fixture's previous `dist` symlink was
restored after testing. Live DNS/HTTPS, authenticated flows, persistent data
upgrades and production deploy remain untested; this is **not** a 100% VM
release.
