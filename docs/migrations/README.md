# Site migration record and reference patches

Both `/website2` and `/fracital` checkouts now have uncommitted source changes
using `@sysce/estrogen/cloak`. The three patches in this directory capture
the original server encryption edits for review, not an instruction to apply
them again. The current consumer changes cover client components and package
dependencies too.

## website2

`website2-crypto.patch` replaces the hand-written AES-256-CBC routine in
`src/middleware.ts` with `createRequestCloak()`, keeps the existing
`clientKey` and async `encryptText` locals, adds a typed per-request session,
and uses `cloakKeyMarkup()` in `EncryptionKey.astro`.

The Astro integration fixture at `npm/estrogen/test/fixtures/astro` uses this
request-local contract. Its built page and encrypted components pass in Chrome.
The live checkout also uses shared client `holyDecrypt`, `holyDecryptJson`,
`makeDashPlaceholder` and `isLikelyBot`. Native span hosts, Astro client
navigation and site theme behavior remain under the site's own components.

`website2-components.patch` is an optional follow-up for the current
website2 component source. It replaces the two local Astro implementations
with thin wrappers that use the shared Astro components in `spanHost` mode.
The estrogen Astro test fixture compiles equivalent wrappers and checks
encrypted nested labels, slots and browser behavior. Do not apply this patch
over a concurrent edit to those two components without reviewing the diff.
The live site's existing shared decrypt calls already work, so this wrapper
replacement is not required for its current migration.

`website2-span-runtime.patch` was applied to the current website2 checkout. It preserves the
current Astro markup and Props but replaces the two client scripts with
`setupSpanCloak()` from the public `@sysce/estrogen/cloak/span` entry. It
retains the Astro `navigate` callback for links. This removes the duplicated
text and link walkers and uses the shared handling for request key rotation,
same-node Astro morphs and one listener per link host. The optional full
component wrapper patch was not applied. The site passes its build and live
Chrome navigation smoke with this shared span client runtime.
`npm run build` with Node 24 passed Astro check for 156 files. Live SSR
produced encrypted markup with a valid request key; Node AES decryption of
the emitted text and link ciphertext matched the original values.
The final website2 build checked 157 files, with no errors or warnings. Its
new `npm run test:cloak-browser` runs in Chromium and passed live /uv to /faq
navigation, closed-root content, middle- and Ctrl-click behavior, current
encrypted config, key rotation and no page errors.

`website2-browser-cdp-cleanup.patch` was applied to the website2 smoke
script. Previously, attaching to an existing Chromium CDP endpoint left the
Node process running after printing PASS. The script now closes its own
browser context and exits while preserving the shared Chrome instance.
The actual site passed the CDP smoke with exit zero, and an intentionally
unreachable site exited nonzero. Shared Chrome remained accessible after
both tests.

## Fracital

`fracital-crypto.patch` delegates the existing session and `encryptText`
functions to the shared server entry while preserving the Fracital-facing
Buffer fields and return types. `fracital-string-map.patch` delegates string
registry encryption without changing the existing default string inventory
or `__FRX_STRINGS__` global consumed by the site.

The live checkout now delegates the HolyText family, HolyLink, HolyInput,
attribute hooks and decrypt/registry helpers to the shared React and client
entries. `src/libs/holy-compat.ts` supplies the original key and registry
globals through providers and resolves the closed cloak shadow root. The
server helpers and default string inventory are retained through adapters.
Host-specific loader and app paths remain untouched: the generic injector
cannot replace these routes. Isolated React SSR, server AES and host-path
tests pass. `npm test` passed 22/22, and the production Vite + protection
pipeline passed with zero plaintext leaks and valid distribution refs under
Node 22. Clean `npm ci` with lifecycle scripts now passes. The existing
EpoxyTransport Git prepare step failed on a missing nested package, so the
dependency was changed to a codeload archive URL pinned to the **same exact
Git commit**. The built Epoxy JavaScript and wasm hashes were compared against
the original Git dependency and matched byte-for-byte; the runtime package
version remains unchanged. The archive integrity is recorded in the lockfile.
Real Chrome also loaded the protected direct and decoy host builds: app text
and native links rendered on the direct host, and the decoy only mounted the
app in its closed-root overlay after Ctrl+E. Both paths showed zero page
exceptions. A subsequent test copied the original Catamount Astro source to
a disposable QA directory and built all 11 pages using Astro 5.18.2. The
Fracital protected backend served those real static assets with host-specific
loader paths. Chromium verified plain-load concealment, Ctrl+E opening the
closed-root app, preserved Catamount title and working direct-host native
text and links. These tests did not modify the source decoy repository or
reach the deployed Catamount domain.

## Package snapshot and verification boundary

Each site vendors `vendor/sysce-estrogen-0.1.0.tgz` and resolves it from
`package.json` and `package-lock.json`. The archives are identical and portable
to a standalone site checkout; neither site needs the sibling estrogen source
at install time. They are snapshots of uncommitted shared source, not releases
to the public npm registry. Refresh the archives and lock integrity if the
shared package changes again. No commits, pushes, publishes or deployments
were made.

The estrogen-side snapshot is staged at
`npm/estrogen/sysce-estrogen-0.1.0.tgz` (SHA256
`96805330b2c5ac1caa9326c69bcf85ff9d474d3c74546dea9aec60d61faced37`).
It includes the Astro auto-encryption and span-host work from the resumption.
Both consumer archives now match this SHA256, with updated SHA512 integrity
fields in their lockfiles. Both pass clean installs and builds. website2's
`astro.config.mjs` also imports its runtime only in the dev-server hook. Its
production build now exits zero rather than segfaulting during shutdown.
The isolated Fracital checkout also passed 22 unit tests, the complete
protected build, direct-host Chrome checks and the source-built 11-page
Catamount decoy with Ctrl+E, including the original host-aware URL paths.
Both the native and VM powerMouse service-worker builds then passed an actual
STomp HTTP-over-Wisp navigation and follow-up fetch in Chrome. No original
consumer checkout was changed by those end-to-end tests.

The following checks were used before consumer edits were made. They cannot
be reapplied against the edited checkout without reversing the same changes:

```sh
git -C ../website2 apply --check "$PWD/docs/migrations/website2-crypto.patch"
git -C ../Fracital apply --check "$PWD/docs/migrations/fracital-crypto.patch"
git -C ../Fracital apply --check "$PWD/docs/migrations/fracital-string-map.patch"
```

Before release, validate the live Catamount deployment, reconcile Fracital's
baseline TypeScript unused-variable errors, and recheck the shared vendor
archives after any future shared-package edit. The local Catamount source
build passes but is not a production-domain test. Preserve original
deployment and server-routing policies. The migrations are not deployed.
