# Fracital vendor VM blockers and isolated Filer candidate

Status: isolated prototype only, November 22, 2026. No original `/fracital` changes, production deploy, git commit, or change to Estrogen's compiler, VM runtime, or opcode table was made for this investigation.

## Baseline and evidence

`target/consumer-integration/fracital-full-vm/coverage-debugger-corefix.json` lists **238 original JS files**, all 238 protected, with **222 VM** and **16 native protected fallback** files. The remaining distribution includes one extra generated VM helper JS. All **70/70 app chunks** use VM; 152/166 vendor and 0/2 other JS files do so. The status `fallback protected` does not mean plaintext or unchanged native code.

All 16 files were copied into `target/consumer-integration/fracital-vendor-next/{raw-dist,legacy-stage}/`, retaining SHA-256 provenance in `provenance.json`. `raw-dist` is Vite output before Fracital's own postbuild pass. `legacy-stage` is after Fracital's pass, which must be retained for cross-file proxy and Wasm names; its `/*__FRX_OBF__*/` marker is stripped only in isolated trace copies. `node target/consumer-integration/fracital-vendor-next/trace-all.mjs` produces `trace-report.json` by running `ESTROGEN_VM_TRACE=1` on each copied input individually with `-j 1`, **without any module glob for these files**.

| Fallback path                         | VM trace on first-pass protected JS | VM on pre-pass original        | Contract at risk                                                                        |
| ------------------------------------- | ----------------------------------- | ------------------------------ | --------------------------------------------------------------------------------------- |
| `libs/filer.min.js`                   | `top-level var needs a script kind` | **Yes**                        | Classic `parcelRequire` and `Filer` globals; safe standalone candidate below            |
| `sw.js`                               | `top-level var needs a script kind` | No: classic global declaration | `importScripts`, worker-level lexical declarations, UV/SJ routing                       |
| `vendor/core.090bfb61.js`             | `top-level var needs a script kind` | Yes                            | Scramjet bootstrap, shared renamed globals and Wasm contract                            |
| `vendor/ctl.090bfb61.js`              | `top-level var needs a script kind` | No: top-level var              | Scramjet controller global, defer-script ordering                                       |
| `vendor/ctl.frame.090bfb61.js`        | `top-level var needs a script kind` | No: top-level var              | Frame controller global and message bridge                                              |
| `vendor/ctl.sw.js`                    | `top-level var needs a script kind` | No: top-level var              | Controller initialized using service-worker `importScripts`                             |
| `vendor/editor/vs/editor-KLE6jdfb.js` | `expression outside the subset`     | No: same reason                | AMD `define("vs/editor-KLE6jdfb", ...)`, depends on loader registry and module ordering |
| `vendor/editor/vs/loader.js`          | `top-level var needs a script kind` | No: top-level var              | Classic AMD loader and global `AMDLoader`/`define` state                                |
| `vendor/mx.090bfb61.js`               | `top-level var needs a script kind` | Yes                            | BareMux `BroadcastChannel` channel name and SharedWorker `self.onconnect`               |
| `vendor/pc.090bfb61.js`               | `top-level var needs a script kind` | Yes                            | UV `UVClient` global renamed by first pass                                              |
| `vendor/pk.090bfb61.js`               | `top-level var needs a script kind` | Yes                            | UV client/worker shared runtime and renamed names                                       |
| `vendor/rt/rl.090bfb61.js`            | `top-level var needs a script kind` | Yes                            | STomp classic `__stompRewriterLight`/parts globals                                      |
| `vendor/rt/rw.090bfb61.js`            | `top-level var needs a script kind` | Yes                            | STomp bootstrap and cross-file runtime globals                                          |
| `vendor/rt/sw.090bfb61.js`            | `top-level var needs a script kind` | Yes                            | STomp service-worker runtime and worker-global initialization                           |
| `vendor/rt/wf.090bfb61.js`            | `top-level var needs a script kind` | Yes                            | STomp frame/runtime global bindings                                                     |
| `vendor/rt/wk.090bfb61.js`            | `top-level var needs a script kind` | Yes                            | STomp worker/runtime global bindings                                                    |

**Why the first-pass inputs differ:** Fracital's postbuild adds an unqualified `var __frx$... = (function(){...})();` decoder to most vendor chunks, even when the original source started as an IIFE. That variable is a classic-script global, not a module-local binding. Estrogen declines VM execution instead of silently changing the binding's scope, property attributes, lifetime, or cross-script visibility. Stripping the decoder or changing the original script to a module is not a correctness-preserving fix. Monaco's AMD bundle has a distinct compiler unsupported expression and must register with the real AMD loader.

The ten unmodified Vite JS files that _individually_ VM-compile are **not ten additional safe deployment candidates**. For example, the original BareMux broadcast channel is `bare-mux`, while the first pass changes the channel string in the protected vendor ecosystem; the UV client global is renamed; STomp and Scramjet share renamed runtime names and Wasm mappings. Replacing only one of those protected files with the original VM version creates mismatched contracts. None of the 16 is established as an ES module loaded with `type="module"` or an ESM import. In particular, Filer and Scramjet core are classic `<script>` tags in `index.html`, worker code uses classic `importScripts`, and Monaco uses AMD `define`. **No new module globs were added.**

## One tested improvement: protect Filer before Fracital's first pass

The original `libs/filer.min.js` can be VM-protected as **a classic script**, without module coercion. It exports `parcelRequire` and `Filer` to the global object and has no coupling to Fracital's separately renamed proxy/transport identifiers. Keep every other vendor file from the existing first pass and compile Filer directly from `raw-dist/libs/filer.min.js` rather than injecting its new first-pass global decoder. Do not replace Filer with a bare native source file.

An **independently reconstructed current-corefix-equivalent build**, under `target/consumer-integration/fracital-vendor-next/current-protected-filer/`, was made from `legacy-stage` plus restored raw Vite app chunks, then run through current Estrogen with the existing `assets/*.js` module glob. Only Filer's original source was separately VM-protected as classic JS and substituted. The results in `before-filer-audit.json` and `after-filer-audit.json` are:

| Metric                       | Unchanged reconstructed build | Isolated Filer candidate |
| ---------------------------- | ----------------------------: | -----------------------: |
| Original JS assets protected |                       238/238 |              **238/238** |
| VM-compiled original JS      |                       222/238 |              **223/238** |
| Native protected fallback    |                            16 |                   **15** |
| App VM                       |                         70/70 |                **70/70** |
| Vendor VM                    |                       152/166 |              **152/166** |
| Other VM                     |                           0/2 |                  **1/2** |

The following gates passed on the **independent** candidate (not the prime agent's active distribution):

- Fracital hard-fail plaintext canary scanner: zero leaks; `logs/current-filer-canaries.log`.
- Fracital dist reference checker: 300 files, all references resolve and no module-name tokens; `logs/current-filer-refs.log`.
- Shared real Chrome CDP 9357: direct `/` loaded as Fracital, nonempty React root, zero page errors; `logs/current-direct-catamount.log`.
- Catamount decoy page and Ctrl+E: the initial page was the Catamount Health decoy with no Fracital root; after Ctrl+E the app rendered inside a shadow host, zero unexpected errors. A service-worker unsupported error on the non-secure decoy hostname is an existing browser-origin restriction, not a Filer regression.
- Live Wisp and both proxy engines: real `https://example.com/` Example Domain rendered through **Scramjet and UV**, with active `/sw.js`, websocket frames in both directions, and zero page errors; `logs/current-proxy-browser.log`. The test also read and wrote `/settings.json` through the `window.fr.fs.promises` Filer API and reloaded the app.
- Native vs VM Filer classic globals: separate real Chromium contexts gave matching descriptors and exports for `parcelRequire`, `Filer`, `Filer.FileSystem`, and Filer's named members; zero script errors. Re-run `node target/consumer-integration/fracital-vendor-next/filer-contract-cdp.mjs`; see `filer-contract-cdp.json`.

`target/consumer-integration/fracital-vendor-next/build-filer-candidate.sh` is a fail-closed, create-only reproduction script. It copies existing first-pass artifacts, retains their proxy/Wasm mappings, VM-compiles raw Filer as classic JS, verifies 238 protected files and at least 223 VM, runs canaries and refs, and refuses to overwrite an existing output. Its output still requires an independent browser gate. No consumer integration was changed automatically.

That script was also executed with output name `repro-current-filer`. The resulting `repro-audit.json` independently reports 223/238 VM, 238/238 protected and 15 protected fallbacks. `logs/repro-canaries.log` and `logs/repro-refs.log` pass. A second CDP Filer descriptor parity run (`filer-contract-repro-cdp.json`), a second direct/Catamount browser smoke (`logs/repro-direct-catamount.log`, zero failures), and a second live Scramjet/UV proxy data-plane run (`logs/repro-proxy-browser.log`, both PASS) all succeeded against the script-generated output. These are separate isolated checks, not production verification.

## Remaining work and limits

**15/238 native protected fallbacks remain.** Achieving true all-file VM protection safely needs a packaging/runtime model for _classic scripts_, including global `var`/function hoisting and property descriptors, write/delete semantics, lexical TDZ, script execution ordering, worker `importScripts` and global scope behavior, and compatibility with AMD registration. A reusable, fail-closed, opt-in classic-script VM mode is preferable to a blanket `module_globs` override. The AMD Monaco bundle also needs its independent `expression outside the subset` diagnosed without deleting `define`, moving exports, or changing loader semantics.

The Filer result is strong practical evidence for the tested filesystem/settings and proxy flows, not a formal proof of every Filer API or every browser version. Production integration should rerun the same strict distribution audit, existing canary/refs gates, direct and Catamount Chrome tests, both live proxy data-plane tests, plus the consumer's own CI before any release. Do not claim 238/238 VM or reinterpret fallback protection as VM compilation.
