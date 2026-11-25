# Node API

The package is `@sysce/estrogen`. It ships the native binary as a per-target
optional dependency and a thin launcher that runs the right one. The Node API
calls that binary over a built directory.

## obfuscate

```js
import { obfuscate } from '@sysce/estrogen';

const report = await obfuscate({ dirs: ['dist'] });
```

`obfuscate(options): Promise<Report>` runs the whole pass over one or more
directories and resolves with a [`Report`](#report). It rejects if any file
fails (the same fail-closed rule as the CLI): no partial output is written for a
failing file, and the error names the file and the reason.

## esbuild plugin

```js
import estrogen from '@sysce/estrogen/esbuild';
import { build } from 'esbuild';

await build({
	entryPoints: ['src/index.ts'],
	bundle: true,
	outdir: 'dist',
	plugins: [estrogen()],
});
```

The default export of `@sysce/estrogen/esbuild` is `estrogen(options?):
esbuild.Plugin`. The plugin runs after the build finishes, over the build's
output directory (`outdir`, or the directory of `outfile`). Pass `options` to
override what estrogen would otherwise infer; see [Options](#options). If a file
fails, the build fails.

## rsbuild plugin

```js
import { pluginEstrogen } from '@sysce/estrogen/rsbuild';

export default {
	plugins: [pluginEstrogen()],
};
```

`pluginEstrogen(options?): RsbuildPlugin` is a named export of
`@sysce/estrogen/rsbuild`. The plugin runs after the build finishes, over the
resolved dist path. Pass `options` to override the inferred settings. A failing
file fails the build.

## Vite plugin

```js
import { pluginEstrogen } from '@sysce/estrogen/vite';

export default {
	plugins: [pluginEstrogen()],
};
```

`pluginEstrogen(options?): Plugin` is a named export (and the default export) of
`@sysce/estrogen/vite`. It sets `apply: 'build'` and `enforce: 'post'`, so it runs
after `vite build` writes the output, over `build.outDir`, and stays out of
`vite serve`. A failing file fails the build.

## Rollup plugin

```js
import { pluginEstrogen } from '@sysce/estrogen/rollup';

export default {
	input: 'src/index.js',
	output: { dir: 'dist', format: 'es' },
	plugins: [pluginEstrogen()],
};
```

`pluginEstrogen(options?): Plugin` is a named export (and the default export) of
`@sysce/estrogen/rollup`. It runs in `writeBundle`, over `output.dir` or the
directory of `output.file`. A failing file fails the build.

## Astro integration

```js
import estrogen from '@sysce/estrogen/astro';
import { defineConfig } from 'astro/config';

export default defineConfig({
	integrations: [estrogen()],
});
```

The default export of `@sysce/estrogen/astro` is `estrogen(options?):
AstroIntegration`. It runs on the `astro:build:done` hook, over the final static
output directory; for an SSR build it rewrites the client output directory. Pass
`options` to override the inferred settings; it takes the same fields as the
other plugins except `dirs`, which it fills from the build output. A failing file
fails the build.

## Options

The same options object is accepted by `obfuscate()` and, as overrides, by the
esbuild, rsbuild, Vite and Rollup plugins and the Astro integration. Every field
is optional for the plugins, which infer `dirs` from the build; `obfuscate()`
needs at least `dirs`.

`dirs?: string | string[]`
: The built directories to process, one string or a list. `obfuscate()` rejects
without it. The plugins set it to the build's output directory and ignore a
value passed in.

`config?: string`
: Path to a TOML config file. Fields set directly on the options object override
the file.

`canary?: string`
: Path to the canary list (JSON). Overrides the canary path from `config`.

`canaryIgnoreCase?: boolean`
: Match canaries without regard to ASCII case (`--canary-ignore-case`). The
default is exact case.

`names?: string`
: Path to the name map. Overrides the names path from `config`.

`sourcemap?: string`
: Write source maps into this directory, outside the build. Omitted means no map
and `sourceMappingURL` comments stripped. Keep this directory private and out
of the served tree.

`seed?: string`
: Fixed hex seed for deterministic output. **Tests only.** Never set it on a
shipped build.

`jobs?: number`
: Maximum files processed in parallel. Defaults to the CPU count.

`check?: boolean`
: Check only. Run the passes and the canary check over a finished output
directory without writing any file. The returned `Report` says what would
change. A file that would fail, or an unprotected file (one a run would still
obfuscate, or an eligible file no pass would change), rejects the promise with
exit code 2.

`moduleGlobs?: string[]`
: Explicit ES-module paths relative to the output root. Use only for chunks
that the bundler loads as modules even when their JavaScript has no
`import`/`export` declarations. Example: `['_astro/*.js']` for a static
Astro/Vite build. Default is `[]`; classic scripts keep their global bindings.

`noVmGlobs?: string[]`
: Paths relative to the output root that stay out of the bytecode VM and take
the literal-pool and name passes (`--no-vm-glob`). Use for code that rebuilds a
function from its source text where `functionSource` cannot see it, such as a
function stringified through a parameter. Default is `[]`.

`functionSource?: boolean`
: Keep the source text of VM functions the code turns into strings
(`f.toString()`, `String(f)`, `f + ''`), so code that rebuilds them from that
text still runs. That text is readable through `toString()`. `false` passes
`--no-function-source`, and such functions read as `[native code]`. Default is
`true`. See `--no-function-source` in [CLI.md](CLI.md) for what the scan finds.

`functionSourceWarning?: boolean`
: List the functions the code turns into strings. `obfuscate()` writes the
warning to `process.stderr`, since a plugin prints nothing else from the binary,
and returns it as `report.warning`. `false` passes
`--no-function-source-warning`. Default is `true`.

`vendor?: VendorInput[]`
: Files to copy into each dir before obfuscating, as `[[vendor]]` tables do
(see [VENDORING.md](VENDORING.md)). Setting it runs `estrogen build`. Each
input has `from`, `to`, `mode` (`'verbatim'` or `'obfuscate'`, default
`'verbatim'`), `stamp`, `module` and `rewrite`, plus two hooks.
`rename(path, info)` gets the path relative to `from` and returns a new path
under `to`, `undefined` to keep it, or `null` to skip the file.
`transform(contents, info)` gets the file's bytes and returns a string or bytes
to vendor instead, or `undefined` to keep them, and may be async. `info` has
`path` and the absolute `file`. With a hook, `from` must be a file or a
directory, not a glob. The inputs are staged in a temporary directory that is
removed after the run.

`manifest?: string | false`
: Where `estrogen build` writes the vendor manifest, relative to each dir or
absolute (`--manifest`). `false` writes none (`--no-manifest`); set it when a
dir is served as is. Default `estrogen-vendor-manifest.json` under each dir.

`sharedRuntime?: boolean`
: Emit the VM runtime once as a module that each ES module VM chunk imports
(`--shared-runtime`). A classic script and a vendored file keep an inline
copy. Default `false`.

`optimizeSvg?: boolean`
: Shrink each plain image `.svg` with the SVGO default job set. Default `true`.
`false` passes `--no-optimize-svg`.

`minifyHtml?: boolean`
: Minify `.html` shells. Default `true`. `false` passes `--no-minify-html`.

`minifyCss?: boolean`
: Minify `.css` stylesheets. Default `true`. `false` passes `--no-minify-css`.

`header?: boolean`
: Write the generated comment header. Default `true`. `false` passes
`--no-header`. Decoder-backed repeat runs and checks recognize the existing
code structure. Decoder-less JavaScript has no non-comment recognition signal,
so run no-header output from a fresh build each time. A markup-only repeat is
idempotent and reports `nothing to hide`. Cannot be combined with `marker`.

`marker?: string`
: The header comment for each protected file, in place of
`generated by https://estro.help` (`--marker`). An empty string is the legacy
spelling of `header: false`. `buildArgs` throws when `header: false` and any
explicit `marker` are combined. Pass the same custom marker to a later check.

`report?: string`
: Write the JSON run report to this file, relative to `cwd` (`--report`), and
read it back into `Report.run`, on success and on failure. See
[JSON report](CLI.md#json-report).

`requireVm?: boolean`
: Fail (exit 4) when any JS chunk is protected by something other than the VM.
`true` passes `--require-vm`.

`maxFunctionSource?: number`
: Fail (exit 5) when VM chunks turn more than this many functions into strings
(`--max-function-source`).

`inlineVm?: boolean`
: Compile inline `<script>` bodies to the bytecode VM. Default `false`. `true`
passes `--inline-vm`.

`injector?: LiveInjectorOptions`
: Enable the live injector. `cloaks` (a path, a file URL, or a list of them) is
required; `target` defaults to `'index.html'`, `shortcut` to `'Ctrl+E'`, and
`mount` is a CSS selector for a partial-page overlay. `path` sets the served
directory (default: a name derived from the config) and `api` the global for
the overlay API (default: none). They map to `--cloak-target`, `--cloaks`,
`--cloak-shortcut`, `--cloak-mount`, `--cloak-path` and `--cloak-api`. See
[CLOAK.md](CLOAK.md).

`quiet?: boolean`
: Suppress progress output.

`verbose?: boolean`
: Emit per-file detail.

`binaryPath?: string`
: Run this estrogen binary instead of the one from the matching
`@sysce/estrogen-<os>-<cpu>` package. Use it for a local build, or when the
install left out optional dependencies. Without it, the `ESTROGEN_BINARY`
environment variable does the same for `obfuscate()`, every plugin and the
`estrogen` command; `binaryPath` wins when both are set.
Point either one at the native binary. From 0.5.8 the `estrogen` launcher
ignores an `ESTROGEN_BINARY` that names a launcher, such as
`node_modules/.bin/estrogen`, and runs the installed platform binary instead;
0.5.7 and earlier spawn the launcher again with no end.

`cwd?: string`
: Working directory for the spawned binary. Default `process.cwd()`.

`extraArgs?: string[]`
: Arguments placed after the typed flags and before the directories, for CLI
flags with no typed field, such as `['--no-vm']`, `['--top-level']` or
`['--no-minify']`.

## Report

`obfuscate()` runs the `estrogen` binary over the directories and resolves with a
`Report` of that run:

```ts
interface Report {
	ok: boolean; // true when estrogen exited 0
	exitCode: number; // 0 ok, 1 error, 2 check, 3 canary, 4 requireVm, 5 maxFunctionSource
	dirs: string[]; // the directories passed
	binaryPath: string; // the per-target binary that ran
	args: string[]; // the arguments it was given
	stdout: string; // captured stdout
	stderr: string; // captured stderr
	durationMs: number; // wall-clock time for the run
	details?: unknown; // parsed per-file detail when estrogen emits it
	warning?: string; // the function source warning, when there is one
	manifests?: unknown[]; // with vendor: each dir's vendor manifest
	run?: unknown; // with report: the JSON run report
}
```

When estrogen exits nonzero (a parse error, a surviving canary, a store name
outside the allow-list), `obfuscate()` rejects with an error that carries the
`Report`, and `stderr` names the file and the reason. estrogen writes no partial
output for a failing file.

## TypeScript

The package ships type declarations for every entry point: `@sysce/estrogen`, its
`/esbuild`, `/rsbuild`, `/vite` and `/rollup` plugins, its `/astro`
integration, and the `/cloak` subpaths. The `Options`, `PluginOptions`,
`LiveInjectorOptions`, `VendorInput` and `Report` types are exported from
`@sysce/estrogen`. The subpath types resolve under `moduleResolution` `node16`,
`nodenext` and `bundler`; the legacy `node` (`node10`) setting reads no
`exports` map and finds only the root entry.
