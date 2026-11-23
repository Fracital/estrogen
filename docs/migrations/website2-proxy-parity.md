# website2 proxy parity

## Built mode, November 23, 2026

website2 now compiles its proxy engines with estrogen at build time, and the
stable-globals patch below is no longer needed. The changes in the website2
checkout, all uncommitted:

- `scripts/estrogen-build.mjs`, run by `npm run build` after `astro build`
  (alone: `npm run build:estrogen`). It mints a route seed (`HU_PROXY_SEED`
  fixes one), renames the proxy globals in `dist/client/_astro`, vendors each
  engine root and Ruffle into `dist/client` through `obfuscate({ vendor })`,
  compiles `src/lib/sw.js` and the HU bootstrap into
  `dist/server/estrogen-private/`, VM-compiles `dist/server` with a shared
  runtime, and writes `dist/server/proxy-build.json`. `ESTROGEN_BIN` points
  it at a binary when no `@sysce/estrogen-<platform>` package is installed.
- `src/lib/proxyTemplates.js`: the per-request templates, moved out of
  `proxyAssetResponse.ts` so the build script runs the same code.
- `src/lib/proxyRoutes.js`: `getProxyBuild()` reads the manifest named by
  `HU_PROXY_BUILD_FILE`. With it, every route map uses the build seed and its
  file list, and `getProxyAsset` returns nothing, so the compiled files are
  served from `dist/client` as static assets.
- `src/lib/proxyAssetResponse.ts`, `src/lib/huRouter.js`, `runtime.js`: serve
  the compiled worker (still with `service-worker-allowed: /`) and bootstrap,
  serve Ruffle from `dist/client/ruffle`, and skip the per-response global
  rename.
- `run-server.js` sets `HU_PROXY_BUILD_FILE` when the manifest exists and
  `HU_PROXY_BUILD` is not `0`.

The vendored `vendor/sysce-estrogen-0.1.0.tgz` predates the `vendor` option.
Repack it from this repo (`npm pack` in `npm/estrogen`) and reinstall before
running `npm run build` in the website2 checkout.

Rebuild and test the fixture from the estrogen root. The Astro build needs
Node 24:

```sh
cd target/consumer-integration/website2-vendored/app
npm run build:sdk && npx astro build
ESTROGEN_BIN=../../../../target/release/estrogen npm run build:estrogen
node run-server.js
```

```sh
WEBSITE2_VENDOR_FIXTURE=target/consumer-integration/website2-vendored/app \
  node npm/estrogen/test/website2-vendor-inventory.mjs --require-full-vm

ESTROGEN_CDP=http://127.0.0.1:9357 \
  node npm/estrogen/test/website2-proxy-parity.mjs \
    --origin=http://127.0.0.1:4483 --engines=uv,sj
```

The result: 199/199 served scripts in the VM, UV and Scramjet reach Example
Domain under the compiled worker with zero failed requests or page errors,
and the cloak smoke, Ruffle and `window.HU` checks pass. Two engine stubs
(`scramjet-external.mjs`, `controller-external.mjs`) needed VM support for
`export const { a, b } = object`, which this build added.

The sections below record the November 22 stable-globals investigation.

Tested November 22, 2026. This investigation uses only the isolated fixture at
`target/consumer-integration/website2-parity-next`. The original `website2`
checkout and existing website2 test servers were not changed.

## Result

The client and Astro SSR output protected by Estrogen load real
`https://example.com/` content through Ultraviolet and Scramjet in Chrome when
website2 keeps proxy global identifiers stable. Both engines load their
service workers, Scramjet exchanges Wisp frames, and neither test reports an
uncaught page error. The Node server uses website2's original runtime.

The strict candidate uses the newer compiler artifact
`target/consumer-integration/website2-vm-client-full`. The client has
**50/50 original JavaScript files in VM**, zero fallback and zero unprotected
assets. The server has **119/119 original JavaScript files in VM**, zero
fallback and zero unprotected assets. The combined result is **169/169
original JavaScript files protected by the VM**. Both required strict asset
gates pass.

The previous client artifact also passed both upstream engines with
**50/50 JavaScript files protected**, **46 VM**, **4 protected fallbacks**,
**0 unprotected**, and **98.00%** of original client JavaScript bytes in VM.
It remains saved as `website2-parity-next/client-46vm-safe` for regression
comparison. Its four client fallbacks were:

| Original client asset | Mode               |
| --------------------- | ------------------ |
| `_astro/Cmp85Rsd.js`  | Protected fallback |
| `_astro/D94AjFyv.js`  | Protected fallback |
| `_astro/dTeNS9yh.js`  | Protected fallback |
| `_astro/vNhcReHb.js`  | Protected fallback |

The newer full-VM client removes those four fallbacks. Both client candidates
pass real proxy navigation when using stable proxy globals. The 169/169 VM
count applies to the built Astro client and server output and does not count
dynamically served third-party proxy vendor code, which uses website2's own
runtime serving path.

## Why the original VM client failed

website2's `runtime.js` has `installProxyResponseHook()`. It calls
`rewriteProxyGlobals()` on JavaScript responses, replacing canonical proxy
identifiers with values derived from a per-request route seed. The replacement
also changes protocol strings such as the `bare-mux` worker localStorage key.

The original Vite client uses those identifiers as normal JavaScript text, so
the response hook changes both the proxy client and the vendor libraries for
the same request. Estrogen compiles client identifiers and string values into
VM bytecode. The runtime rewrite cannot see the original names inside that
bytecode, so the vendor and the client disagree about globals and storage
keys.

The unmodified client on port 4461 passed both engines. The fully protected
client initially threw `ReferenceError: __uv$config is not defined` in
`_astro/DGVihscb.js` and `$scramjetController is not defined` in
`_astro/Dvc2axPX2.js`. The same HTML included a randomized UV config global,
which confirmed that the config script loaded but used a different name.

A diagnostic vendor response alias restored both proxied pages, but UV still
threw an error reading its randomized `bare-mux` worker key and another error
from the proxied frame. Replacing just `_astro/DGVihscb.js` with its original
source in the isolated distribution did not remove those errors. That
established that one service-frame bundle was not the whole failure.

## Isolated compatibility mode

The fixture's `src/lib/proxyRoutes.js` reads
`ESTROGEN_VM_STABLE_PROXY_GLOBALS=1`. With that setting,
`globalIdentifier()` returns its original label and
`rewriteProxyGlobals()` returns the source unchanged. The server must use this
setting when building Astro SSR and when starting the Node runtime.

This preserves the request-seeded service URLs and other route hashes while
keeping globals and storage keys consistent between Estrogen VM bytecode and
the vendor code. It removes website2's per-request global-name scrambling.
That loss of scrambling is a material integration tradeoff. Do not enable this
mode for a deployment that requires those names to change with every route
seed. The mode is an isolated compatibility experiment, not a default applied
to the original website2 source.

The full fixture was rebuilt with Astro 7 under Node 24.11.1, using the mode
above. The 50 protected client assets were restored after the SSR build. The
regenerated raw client had exactly the same 50 JavaScript relative paths as the
protected client, so SSR references remain valid. The server was then compiled
by the current `target/release/estrogen` binary, using the module glob and
shared VM runtime settings below. The fixture runs on
`http://127.0.0.1:4472` with its own Node and Wisp server.

The final strict combined test replaced the protected client with a copy of
`target/consumer-integration/website2-vm-client-full`, keeping the previously
passing 46-VM client in `client-46vm-safe`. It reused the same stable-global
119-VM server build. The strict client asset gate passed with all 50 in VM.

To rebuild Astro SSR from the current isolated fixture, first move the
protected client aside, run Astro 7 with the compatibility setting, and
restore the protected client after saving the newly built native client. This
command sequence assumes the temporary paths do not already exist:

```sh
cd target/consumer-integration/website2-parity-next
mv dist/client client-before-build
ESTROGEN_VM_STABLE_PROXY_GLOBALS=1 ./node_modules/.bin/astro build
mv dist/client raw-client-after-build
mv client-before-build dist/client
cd ../../../

target/release/estrogen \
  target/consumer-integration/website2-parity-next/dist/server \
  --module-glob '**/*.js' --shared-runtime --jobs 4
```

Use the command above against newly built, unprotected server files. Do not run
the CLI again against already transformed output. `node` in the build command
must resolve to Node 24.11.1 or another supported version that can load the
project's TypeScript modules. The built output is verified against the saved
`raw-stable-server` and `original-client` directories in this fixture.

To install the strict full-VM client after the server build, replace only the
isolated fixture's `dist/client` with the tested artifact and run both asset
gates:

```sh
mv target/consumer-integration/website2-parity-next/dist/client \
  target/consumer-integration/website2-parity-next/client-46vm-safe
cp -a target/consumer-integration/website2-vm-client-full \
  target/consumer-integration/website2-parity-next/dist/client

node npm/estrogen/test/verify-proxy-assets.mjs \
  target/consumer-integration/website2-parity-next/original-client \
  target/consumer-integration/website2-parity-next/dist/client \
  --require-full-vm
```

That move is needed only once when preparing the strict candidate from the
earlier 46-VM client. The saved client should not be overwritten during a
repeat run.

## Browser verification

Run the fixture server with Node 24 and the environment flag enabled:

```sh
cd target/consumer-integration/website2-parity-next
ESTROGEN_VM_STABLE_PROXY_GLOBALS=1 node run-server.js
```

From the estrogen root, run the new Chrome test against an existing CDP
browser. It opens a fresh browser context for each engine and closes those
contexts after the run:

```sh
ESTROGEN_CDP=http://127.0.0.1:9357 \
  node npm/estrogen/test/website2-proxy-parity.mjs \
    --origin=http://127.0.0.1:4472 \
    --engines=uv,sj \
    --output=target/consumer-integration/website2-parity-next/full-169-vm-parity.json

node npm/estrogen/test/verify-proxy-assets.mjs \
  target/consumer-integration/website2-parity-next/original-client \
  target/consumer-integration/website2-parity-next/dist/client \
  --require-full-vm

node npm/estrogen/test/verify-proxy-assets.mjs \
  target/consumer-integration/website2-parity-next/raw-stable-server \
  target/consumer-integration/website2-parity-next/dist/server \
  --require-full-vm

WEBSITE2_TEST_URL=http://127.0.0.1:4472 \
  WEBSITE2_CDP=http://127.0.0.1:9357 \
  node target/consumer-integration/website2-parity-next/scripts/smoke-cloak-browser.mjs

ESTROGEN_CDP=http://127.0.0.1:9357 \
  WEBSITE2_TEST_URL=http://127.0.0.1:4472 \
  WEBSITE2_TEST_REPO=target/consumer-integration/website2-parity-next \
  node npm/estrogen/test/website2-ruffle-browser.mjs
```

The strict 169-VM combined test is recorded in `full-169-vm-parity.json` and
`full-169-vm-parity.log` within the fixture directory. The JSON records both
`success: true` values, zero page errors, active service worker controllers,
and zero local HTTP responses with failure status. Scramjet's WebSocket trace
records nine sent frames, seven received frames, and no socket errors.
Ultraviolet uses its worker transport without a page-level WebSocket event.
That difference is expected with the current browser test instrumentation.

The strict 169-VM combined build also passed
`scripts/smoke-cloak-browser.mjs`: it decrypted the SSR site config, checked
closed-shadow accessibility, opened a native HolyLink with middle-click and
Ctrl-click, navigated to `/faq`, and verified key rotation and content after
the route change. The Ruffle browser test loaded `/ruffle/ruffle.js`, called
`RufflePlayer.newest()`, created a player, and attached it to the DOM with
zero page errors. The respective fixture logs are `full-169-vm-cloak.log` and
`full-169-vm-ruffle.log`.

Admin login and account routes cannot be exercised with an active account in
this fixture because its user system is disabled. Both the original native
server on port 4461 and the strict VM server on port 4472 return HTTP 400 with
the exact body `User system is disabled` for `/admin/login`, `/admin/signup`,
`/pro/signup`, and `/pro/forgot-password`. That matches the native server
under the tested configuration; credential submission and session behavior
remain untested.

The test also records the active config globals, the service iframe URL, the
first 350 characters of its rendered body, script URLs, navigation errors,
console errors, network response statuses, and WebSocket activity. The
`--bridge=1` option can reproduce the earlier diagnostic alias experiment;
it must not be used as evidence for the stable-mode pass.

No commit or deployment was performed. Production readiness still requires
integrating and validating this configuration in the actual website2 build,
reviewing the reduced identifier scrambling, and checking the other routes and
proxy transports used by the deployed site.

## Runtime-served vendor inventory outside 169/169

The strict 169/169 figure counts **Astro client and SSR output only**. The
website2 response router also calls `getVendorAssetRegistry()` and
`withProxyTemplates()` when responding to hashed proxy-engine asset routes.
Those assets are served directly from node_modules rather than emitted by
Astro's dist build. A new reproducible test enumerates this separate registry
without editing the consumer checkout:

```sh
npm run test:website2-vendors
npm run verify:website2-vendors -- \
  --output=target/consumer-integration/website2-vendor-inventory.json
```

The November 22 isolated registry contains **124 runtime assets**, of which
**27 are JavaScript**: Ultraviolet 6, bare-mux 3, bare-as-module3 2, Epoxy 2,
libcurl 2, Scramjet core 6 and Scramjet controller/utilities 6. The separate
Ruffle runtime route serves **3 JavaScript files**; the generated service
worker adds **1**. UV config is a per-request generated template replacing
one of the 27 vendor paths, so it is not double-counted. This gives **31
enumerated additional JavaScript responses**, all 31 currently unmarked by
Estrogen. The dynamic HU browser bootstrap `/cdn/index.js` has a source
lookup in `src/lib/huRouter.js`, but neither expected SDK bootstrap source
exists in this isolated fixture, leaving **one unresolved generated JS route**.

`npm run test:website2-vendors` verifies registry completeness and that
`--require-full-vm` intentionally fails. The machine-readable report records
source hashes and bytes by public route, without copying vendor code. The
response router first text-rewrites per-request URLs and identifiers, so
precompiling these scripts to opaque VM bytecode would prevent the existing
`withProxyTemplates()` replacements from working. A safe full-VM dynamic
vendor strategy requires a route-aware compilation/injection design and real
UV/Scramjet navigation tests. The 169 built files plus these 31 sources must
not be presented as 200/200 VM, and the HU SDK bootstrap must be separately
validated. No original consumer source, live app or deployment was modified.
