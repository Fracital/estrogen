# Fracital full VM experiment, November 22, 2026

All modifications are isolated in `target/consumer-integration/fracital-full-vm/` and this report. Fracital source copied without `.git`, `dist`, `.env`, or `node_modules`; dependencies linked. Fixture Vite config bypasses its shield plugin but retains AES text registry. Raw `npx --no-install vite build` passed, producing **238 original JS files, 33,750,157 bytes**, including 70 Vite application chunks, with no Estrogen markers.

| Estrogen variant | Original JS marked | VM compiled | Vite app VM | Mandatory canaries | References |
| ---------------- | -----------------: | ----------: | ----------: | ------------------ | ---------- |
| Compatible       |             84/238 |      75/238 |   **70/70** | 59 leaks, fail     | 2 failures |
| Aggressive       |        **238/238** | **223/238** |   **70/70** | 13 leaks, fail     | pass       |
| Proxy rename     |            105/238 |      83/238 |   **70/70** | 7 leaks, fail      | pass       |

Compatible mode keeps SDK globals, filenames and URLs unchanged and has 154 byte-identical unprotected JS files. Aggressive mode protects all 238 JS, VM compiling 223 (93.7%) with 15 encrypted literal-pool fallbacks. First fallback trace reasons: 7 debugger statements, 4 top-level classic var, 2 labeled continue across nested iterators, one classic page-global declaration and one unsupported expression. The generated shared VM runtime is excluded from original-file counts. The required Fracital canary scan fails due HTML, service worker, SDK and Wasm identifiers; the Estrogen directory pass does not reproduce the existing Wasm and persistent-store naming scheme.

Real Chromium 159 tests reusing CDP port 9357 passed on compatible preview port 4391 and aggressive port 4393. Direct Fracital rendered a 53,699-byte root without page exceptions. Host-aware Catamount initially showed its decoy/title **without an app root**; Ctrl+E loaded a 52,926-byte closed-shadow application root while preserving the Catamount title, using per-domain `/analytics/t2f4a6d17.js`. The harness forwards a fake Catamount HTTP origin with correct Host header and cannot exercise service workers on that insecure origin. Vite preview lacks backend auth (`/api/me` 503). Actual Wisp and persistent proxy storage have not been tested.

Standalone `audit-vm.mjs` passes Vite application VM (70/70) and fails strict whole-tree VM (223/238). `chrome-smoke.mjs` attaches existing CDP; `release-gate.sh` runs strict VM, plaintext canaries and asset reference checks independently. Aggressive release-gate output is `vm=1 canaries=2 references=0`, exit 1. Detailed logs/JSON are saved in the fixture.

**Not release-ready.** Remaining blockers: 15 unsupported VM constructs, mandatory canary leaks, proxy/Wasm/store parity and production-equivalent browser proxy tests. No commits, pushes, deployments, original Fracital or prime fixture modifications, or Estrogen core compiler/runtime changes.
