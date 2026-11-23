# @sysce/estrogen

Post-build web obfuscator. estrogen rewrites an already built output directory in
place: string and template literals into an encrypted per-file pool, proxy and
store names into per-build substitutes, and the embedded wasm names to match. It
leaves a build with no sensitive plaintext from the canary list and does not
change what the code does.

estrogen raises the cost of reading a build. It is not secrecy. A decoder key ships
in each file, and anyone with devtools can run the code. Do not describe the
output as secret.

This package is the Node launcher and integration layer. It resolves the native
binary for the running platform from a per-target optional dependency and runs
it. The obfuscation engine is a separate native binary; this package only
resolves and spawns it.

## Install

```sh
npm install --save-dev @sysce/estrogen
```

npm installs the one `@sysce/estrogen-<os>-<cpu>` package that matches your
platform through optional dependencies. The supported targets are
`linux-x64`, `linux-arm64`, `darwin-x64`, `darwin-arm64`, and `win32-x64`.

A nightly build of `main` is published under the `nightly` dist-tag, versioned
like `0.5.5-nightly.202611230617.g1a2b3c4` (UTC time and commit), once a day
when `main` has a new commit that passed CI:

```sh
npm i -D @sysce/estrogen@nightly
```

## CLI

```sh
estrogen [options] <dir>...
estrogen build [options] <dir>...
```

`estrogen` rewrites each directory in place. `estrogen build` first copies the
config's `[[vendor]]` inputs into each directory, then obfuscates. The common
options:

| flag                    | meaning                                                         |
| ----------------------- | --------------------------------------------------------------- |
| `-c`, `--config <file>` | TOML config file                                                |
| `--canary <file>`       | canary list the output must not leak                            |
| `--names <file>`        | proxy and store names to rename                                 |
| `--sourcemap <dir>`     | write maps here, outside the served tree, for private debugging |
| `--seed <hex>`          | fixed seed for reproducible output (tests only)                 |
| `-j`, `--jobs <n>`      | worker count                                                    |
| `--check`               | report and run the canary check without writing                 |
| `--watch`               | re-run on each change until stopped                             |
| `--quiet`               | print nothing but errors                                        |
| `-v`, `--verbose`       | per-file detail                                                 |
| `-V`, `--version`       | print the version                                               |
| `-h`, `--help`          | print help                                                      |

`estrogen --help` lists the rest: the VM switches (`--no-vm`, `--no-vm-glob`,
`--module-glob`, `--top-level`, `--shared-runtime`, `--no-function-source`,
`--no-function-source-warning`), the asset passes (`--no-minify`,
`--no-optimize-svg`, `--no-minify-html`, `--no-minify-css`), vendoring
(`--vendor-file`, `--manifest`, `--no-manifest`) and the live injector
(`--cloak-target`, `--cloaks`, `--cloak-shortcut`, `--cloak-mount`). The
repository's `docs/CLI.md` covers each one.

Exit code 0 means success. Any nonzero code means the build was not fully
rewritten; estrogen writes no partial output for a file it cannot handle and names
the file and the reason.

## Node API

```ts
import { obfuscate } from '@sysce/estrogen';

const report = await obfuscate({
	dirs: 'dist',
	canary: 'canary-list.json',
});
console.log(report.ok, report.durationMs);
```

`obfuscate(options)` spawns the binary once over one or more directories. It
resolves with a `Report` when estrogen exits 0 and rejects with an `EstrogenError`
(carrying the partial report) when it exits nonzero or fails to start.

## esbuild

```ts
import estrogen from '@sysce/estrogen/esbuild';
import { build } from 'esbuild';

await build({
	entryPoints: ['src/app.ts'],
	bundle: true,
	outdir: 'dist',
	plugins: [estrogen({ canary: 'canary-list.json' })],
});
```

The plugin runs in `onEnd`, after esbuild writes the bundle. It takes the output
directory from `outdir`, or from the directory of `outfile`, resolved against
`absWorkingDir`. It skips a build that produced errors and turns an estrogen failure
into an esbuild error.

## Rsbuild

```ts
import { defineConfig } from '@rsbuild/core';
import { pluginEstrogen } from '@sysce/estrogen/rsbuild';

export default defineConfig({
	plugins: [pluginEstrogen({ canary: 'canary-list.json' })],
});
```

The plugin runs in `onAfterBuild`, after Rsbuild writes the output. It takes the
dist directory from `api.context.distPath`, the path Rsbuild resolved for the
build.

## Vite, Rollup and Astro

```ts
import { pluginEstrogen } from '@sysce/estrogen/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [pluginEstrogen({ canary: 'canary-list.json' })],
});
```

The Vite plugin runs after `vite build` writes `build.outDir` and does nothing
under `vite serve`. `@sysce/estrogen/rollup` exports the same `pluginEstrogen`
and runs in `writeBundle` over `output.dir`. `@sysce/estrogen/astro` default
exports an integration that runs on `astro:build:done`.

`esbuild`, `@rsbuild/core`, `vite`, `rollup` and `astro` are optional peer
dependencies: install whichever one you use. The plugin options are the same as
`obfuscate` options without `dirs`, which each plugin fills in from the build.

## Text cloak and live injector

The opt-in text cloak uses the same `#eckey` and AES-256-CBC wire format as
the existing HolyText implementations. The server helpers create a fresh
key and IV for each response; custom elements render decrypted text inside
closed shadow roots. The `cloak`, `cloak/server`, `cloak/react`,
`cloak/preact`, `cloak/vue`, `cloak/svelte`, `cloak/solid` and `cloak/astro`
subpaths all belong to this package. Only the framework you use is needed.

```ts
import {
	cloakKeyMarkup,
	cloakText,
	createEncryptionSession,
} from '@sysce/estrogen/cloak/server';

const session = createEncryptionSession();
const html = cloakKeyMarkup(session) + cloakText('Private title', session);
```

Include the returned markup in your HTML response and import
`@sysce/estrogen/cloak` in your browser bundle to register its custom
elements. The key is shipped to the browser; this is obfuscation, not secrecy.

To inject a separate built frontend that appears when Ctrl+E is pressed:

```ts
await obfuscate({
	dirs: 'dist',
	injector: {
		target: 'index.html',
		cloaks: new URL('../cloaks', import.meta.url),
		shortcut: 'Ctrl+E',
	},
});
```

The frontend is served from `_estrogen/cloaks/` in a closed-shadow iframe.
For partial-page overlays, set `mount: '#decoy'`. Build frontend assets with
a relative public base to keep CSS, modules and fonts at their copied paths.
The same `injector` option works through the existing build plugins. The CLI
accepts `--cloak-target`, repeatable `--cloaks`, `--cloak-mount` and
`--cloak-shortcut`. See `docs/CLOAK.md` in the repository for details.

## Binary resolution

The `estrogen` command and `obfuscate()` look up the `@sysce/estrogen-<os>-<cpu>`
package for the running platform and run `bin/estrogen` from it
(`bin/estrogen.exe` on Windows). An install with `--omit=optional` or
`--no-optional` leaves that package out, and both then fail with a
`MissingBinaryError` that names the package to install. To run a binary built
elsewhere, set `ESTROGEN_BINARY=/path/to/estrogen` for the command, or pass
`binaryPath` to `obfuscate()` or any plugin.

## Source maps

A map that traces the output back to its source is the one thing the
obfuscation withholds, so the default writes none and strips any
`sourceMappingURL` comment from each file it processes. Pass `--sourcemap <dir>`
(or the `sourcemap` option) to write maps outside the served tree for private
debugging, and keep that directory private.

## License

ISC. David Reed.
