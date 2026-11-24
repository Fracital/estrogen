# Integration

For per-request text cloaking and optional frontend overlays, see
[Text cloak and live injector](CLOAK.md). The `injector` option is passed to
the same integration plugins described below and is disabled by default.

estrogen runs after a bundler, over the directory the bundler wrote. It never runs
the bundler itself. Wire it as the last step of the build, before you publish or
deploy the output. Keep your canary check in the pipeline; estrogen runs the canary
check itself and fails closed, but a separate check in CI is a second guard.

estrogen runs once per build, over fresh bundler output. For watch builds,
`estrogen --watch` re-runs on change and protects only the chunks the bundler
just wrote.

A second run over protected output does not redo it. By default a protected file
starts with its header (or the `--marker` text) and is skipped as `already
obfuscated`. With `--no-header` or `--marker ""`, the run recognizes the existing
pool decoder and the exact shared runtime instead, including inline scripts.
Decoder-less JavaScript, such as a proxy-only rename, has no non-comment
recognition signal; regenerate it from a fresh build. A markup-only repeat is
skipped as `nothing to hide`.

Adding a canary, changing an option or moving a file onto the VM needs a fresh,
unprotected build. When the bundler is slow to rerun, keep a copy of its output
(STomp's demo keeps `<out>.native`) and run estrogen over a new copy each time.
A canary still fails a repeat run: skipped files are scanned too.

## esbuild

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

The plugin runs after the build, over `outdir`. Pass options to override the
inferred settings, for example a config file:

```js
plugins: [estrogen({ config: 'estrogen.toml' })];
```

## rsbuild

```js
// rsbuild.config.ts
import { defineConfig } from '@rsbuild/core';
import { pluginEstrogen } from '@sysce/estrogen/rsbuild';

export default defineConfig({
	plugins: [pluginEstrogen()],
});
```

The plugin runs after the build, over the resolved dist path. Pass options to
override, the same as the esbuild plugin.

## Vite

```ts
// vite.config.ts
import { pluginEstrogen } from '@sysce/estrogen/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [pluginEstrogen()],
});
```

The plugin runs after `vite build` writes the output, over `build.outDir`, and
stays out of `vite serve`. Pass options to override, the same as the other
plugins.

## Rollup

```js
// rollup.config.js
import { pluginEstrogen } from '@sysce/estrogen/rollup';

export default {
	input: 'src/index.js',
	output: { dir: 'dist', format: 'es' },
	plugins: [pluginEstrogen()],
};
```

The plugin runs in `writeBundle`, over the output directory.

## Astro

```js
// astro.config.mjs
import estrogen from '@sysce/estrogen/astro';
import { defineConfig } from 'astro/config';

export default defineConfig({
	integrations: [estrogen()],
});
```

The integration runs on Astro's `astro:build:done` hook, over the final static
output directory. For an SSR build it rewrites the client output directory. Pass
options to override, the same as the other plugins; it fills `dirs` from the
build output. A failing file fails the build.

## Plain CLI step in package.json

Run the binary over the output directory as a build step. This needs no code and
works with any bundler.

```json
{
	"scripts": {
		"build": "vite build && estrogen dist",
		"check:protect": "estrogen --check dist"
	}
}
```

`npm run build` builds, then rewrites `dist` in place. `npm run check:protect`
runs the passes and the canary check over the protected `dist` without writing
anything, and exits 2 if any file in it is unprotected, such as a script copied
in after estrogen ran; use it in CI.

Point estrogen at a config file for the per-site names and canary list:

```json
{
	"scripts": {
		"build": "vite build && estrogen -c estrogen.toml dist"
	}
}
```

## Source maps and the edge backstop

By default estrogen writes no source map and strips `sourceMappingURL` comments
from every chunk it processes, so the bundler's own maps (which point at
pre-obfuscation source) never ship. A build that needs a map for private
debugging passes `--sourcemap <dir>` (CLI) or `sourcemap` (Node options) to
write it outside the served tree.

This is not the whole guard. Every consumer host also returns 403 for `*.map`
and for any `sourceMappingURL` target, so a map that reaches a published
directory by accident is still never served. That edge rule is a required
integration step and a config-parity item. It lives in the edge config, not in
estrogen. See
[Source maps](https://github.com/Fracital/estrogen/wiki/Source-maps).
