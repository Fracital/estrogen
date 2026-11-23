<div align="center">
  <img src="docs/assets/estrogen.png" alt="estrogen" width="88" />
</div>

# @sysce/estrogen

<div align="center">
  <a href="https://www.npmjs.com/package/@sysce/estrogen"><img src="https://img.shields.io/npm/v/@sysce/estrogen?maxAge=3600&label=npm" alt="npm" /></a>
  <a href="https://github.com/Fracital/estrogen/actions/workflows/ci.yml"><img src="https://github.com/Fracital/estrogen/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-ISC-blue.svg" alt="license: ISC" /></a>
  <a href="https://github.com/Fracital/estrogen/issues"><img src="https://img.shields.io/github/issues/Fracital/estrogen?style=flat&color=orange" alt="GitHub issues" /></a>
  <a href="https://github.com/Fracital/estrogen/stargazers"><img src="https://img.shields.io/github/stars/Fracital/estrogen?style=flat&color=orange" alt="GitHub stars" /></a>
</div>

A post-build web obfuscator. It takes a directory a bundler already produced and
rewrites the JS, HTML and SVG in place. In app scripts it pools strings,
template literals and regex patterns, disguises number and boolean literals as
equivalent expressions, and shortens local names. In vendor scripts it replaces
proxy and store names, plus the matching names in embedded wasm. It leaves no
sensitive plaintext from the canary list, and it does not change what the code
does.

It also assembles the build it protects. `estrogen build` vendors packages and
folders, from `node_modules` or a glob, into the served tree under per-build
stamped names, obfuscating them on the way in or copying them verbatim, from a
`[[vendor]]` config. `estrogen --watch` re-runs on each change, and
`--sourcemap <dir>` writes a private V3 source map outside the served tree.
estrogen runs as a command line tool, as esbuild, rsbuild, Vite and Rollup
plugins, and as an Astro integration.

estrogen is written in Rust on [OXC](https://oxc.rs) and published to npm as
[`@sysce/estrogen`](https://www.npmjs.com/package/@sysce/estrogen). The binary is
`estrogen`.

estrogen transforms a shipped build into something more fun to read for crawlers.

Try it in your browser at [estro.help](https://estro.help): the real engine
compiled to WebAssembly, running locally on what you paste. Nothing is uploaded.

## Install

```sh
npm i -D @sysce/estrogen
```

The package pulls the matching per-target binary (`@sysce/estrogen-<os>-<cpu>`) as
an optional dependency. Supported targets: linux x64 and arm64, darwin x64 and
arm64, win32 x64.

A nightly build of `main` is published under the `nightly` dist-tag, versioned
like `0.5.5-nightly.202611230617.g1a2b3c4` (UTC time and commit), once a day
when `main` has a new commit that passed CI:

```sh
npm i -D @sysce/estrogen@nightly
```

## Quick start

Run it over a built directory from the command line:

```sh
npx estrogen dist
```

Or run it after an esbuild build, over the output directory:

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

Or add it to an Astro build, where it runs on `astro:build:done` over the output
directory:

```js
import estrogen from '@sysce/estrogen/astro';
import { defineConfig } from 'astro/config';

export default defineConfig({
	integrations: [estrogen()],
});
```

estrogen runs exactly once per build. It is not idempotent: a second run would
encrypt the decoder the first run added.

To bring packages into the build as well, run `estrogen build dist` with a
`[[vendor]]` config. See the [CLI reference](docs/CLI.md).

## Benchmarks

estrogen and [javascript-obfuscator](https://github.com/javascript-obfuscator/javascript-obfuscator)
5.10.1 build the same inputs, and each build runs in its own Node 24.19.0
process on a Ryzen 9 7950X. The suite is ten small workloads in
`bench/workloads` (median of 5 processes, 10 timed calls each); the library row
is Prettier 3.10.1's browser build, 610 KB of minified ES modules, formatting one
file 20 times (median of 3 processes). javascript-obfuscator runs its three
shipped presets unchanged, `debugProtection` and `disableConsoleOutput`
included. Every build returns the same result as the original, and the VM
compiled every file it was given. The method and full tables are in
[docs/BENCHMARKS.md](docs/BENCHMARKS.md); `npm run bench` reruns it.

|                                          | estrogen, VM | estrogen, `--no-vm` | javascript-obfuscator, default | medium   | high      |
| ---------------------------------------- | ------------ | ------------------- | ------------------------------ | -------- | --------- |
| Suite, slowdown (geomean)                | 22.9x        | 2.29x               | 1.19x                          | 5.75x    | 8.14x     |
| Suite, gzip size (geomean)               | 19.6x        | 2.88x               | 1.87x                          | 15.2x    | 61.7x     |
| Suite, build of 10 files                 | 12 ms        | 9 ms                | 330 ms                         | 746 ms   | 1,436 ms  |
| Prettier, format 20 times (native 12 ms) | 276 ms       | 28 ms               | 16 ms                          | 124 ms   | 393 ms    |
| Prettier, gzip (native 169 KB)           | 316 KB       | 326 KB              | 296 KB                         | 1,320 KB | 3,263 KB  |
| Prettier, import (native 14 ms)          | 67 ms        | 33 ms               | 21 ms                          | 147 ms   | 522 ms    |
| Prettier, build                          | 75 ms        | 36 ms               | 2,753 ms                       | 6,170 ms | 10,378 ms |

estrogen builds 27 to 140 times faster: Prettier takes 75 ms through the VM
and 10.4 s through the high preset. The default preset costs the least at run
time, 1.19x on the suite, and leaves strings readable in a plain string array;
`--no-vm` encrypts every string for 2.29x.

The VM is the slowest on the small workloads, 22.9x, because each one is a tight
loop that runs every instruction through the interpreter. On Prettier it runs at
22x, ahead of the high preset's 32x, and its output is smaller: 316 KB gzip
against 3,263 KB, and 1.9x native against the high preset's 19x. On the small
workloads the VM's size is mostly the runtime, about 9 KB gzip per file, which
`--shared-runtime` ships once for a build of ES modules. Hot code can leave the
VM with `--no-vm-glob`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/bench/summary-dark.png">
  <img alt="Geometric mean slowdown, gzip size and build time for each tool and preset" src="docs/assets/bench/summary.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/bench/library-dark.png">
  <img alt="Prettier format time, gzip size and build time for each tool and preset" src="docs/assets/bench/library.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/bench/slowdown-dark.png">
  <img alt="Steady-state slowdown against native for each workload, tool and preset" src="docs/assets/bench/slowdown.png">
</picture>

## Compared with javascript-obfuscator

[javascript-obfuscator](https://github.com/javascript-obfuscator/javascript-obfuscator)
5.10.1 is the open-source package. Its bytecode VM and HTML parsing are Pro
features of obfuscator.io: the source is uploaded to its cloud API, which needs a
paid token, so the benchmark above runs the local package.

| Technique                   | estrogen                                                                                     | javascript-obfuscator                                                                                   |
| --------------------------- | -------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| Bytecode VM                 | Local, on by default, opcode bytes shuffled per build                                        | Pro only, compiled on obfuscator.io's servers                                                           |
| String literals             | Every string in a ChaCha20 pool, keyed per file                                              | String array; base64 or RC4 is opt-in (RC4 in the high preset), 75% of strings by default               |
| Template literals           | Static parts pooled; regex patterns pooled too                                               | Rewritten to `concat` calls; parts pooled at the string array threshold                                 |
| Property names              | Static member names and object keys pooled                                                   | Member names through the string array; object keys with `transformObjectKeys`                           |
| Number and boolean literals | Rewritten as xor, sum and difference expressions, `!0`, `!![]`                               | `numbersToExpressions` (medium and high presets); `!![]`, `![]`                                         |
| Local names                 | Shortened; module top-level bindings too                                                     | Hexadecimal or mangled; `renameGlobals` and `renameProperties` opt-in                                   |
| Control flow flattening     | No separate pass; VM code runs as bytecode                                                   | Yes (medium and high presets)                                                                           |
| Dead code injection         | No                                                                                           | Yes (medium and high presets)                                                                           |
| Self-defending, anti-debug  | No                                                                                           | `selfDefending`, `debugProtection`, `disableConsoleOutput`, `domainLock`                                |
| `Function.toString`         | VM functions print `[native code]`, in every realm the page opens                            | Prints the obfuscated source                                                                            |
| HTML and SVG                | Inline scripts, markup pass, HTML, SVG and CSS minified                                      | Pro only (`parseHtml`)                                                                                  |
| Proxy runtimes and wasm     | Proxy and store names replaced, plus the matching names in embedded wasm                     | No                                                                                                      |
| Input                       | A built output directory, rewritten in place; fails closed; canary check                     | A source string, file or directory of scripts                                                           |
| Vendoring                   | `estrogen build` copies packages into the build under stamped names                          | No                                                                                                      |
| Source maps                 | Private V3 maps written outside the served tree                                              | Inline or separate                                                                                      |
| Reproducible output         | `--seed`                                                                                     | `seed`                                                                                                  |
| Integrations                | esbuild, rsbuild, Vite and Rollup plugins and an Astro integration in the package; `--watch` | webpack, Rollup, gulp and Grunt plugins as separate packages; esbuild and Vite plugins by third parties |
| Implementation              | Rust on OXC, one native binary per platform, files in parallel                               | TypeScript on Node                                                                                      |
| In the browser              | [estro.help](https://estro.help), the engine as WebAssembly, run locally                     | [obfuscator.io](https://obfuscator.io)                                                                  |
| License                     | ISC                                                                                          | BSD-2-Clause                                                                                            |

## Documentation

- [Text cloak and live injector](docs/CLOAK.md): per-request ciphertext,
  framework components, Ctrl+E overlays and opt-in frontend build inputs.
- [CLI reference](docs/CLI.md): every flag, examples, exit codes, the
  fail-closed rule.
- [Node API](docs/NODE-API.md): `obfuscate()`, the esbuild, rsbuild, Vite and
  Rollup plugins, the Astro integration, the options object, the `Report` shape.
- [Rust API](docs/RUST-API.md): the `estrogen-core` public surface.
- [Integration](docs/INTEGRATION.md): esbuild, rsbuild, Vite, Rollup, Astro, and
  a plain CLI step in `package.json`.
- [Benchmarks](docs/BENCHMARKS.md): what the VM and the literal pool cost at
  run time and load, per workload, and the harness in `bench/`.
- [Project status](docs/PROJECT_STATUS.md): current validation and remaining
  compatibility work.
- [Proxy name rename](docs/PROXY-NAMES.md): the `[proxy]` table, the vendor
  and build scopes, `keep`, and the text a rename must not change.
- [Proxy integration coverage](docs/PROXY_COVERAGE.md): per-site builds,
  browser evidence, VM percentages and remaining gaps.
- [Wiki](https://github.com/Fracital/estrogen/wiki): install, configuration,
  source maps, security and limits, contributing.

## Powering

<table>
<tr><th></th><th>Site</th><th>Link</th><th>Repo</th></tr>
<tr>
<td align="center" valign="middle"><img src="docs/assets/brands/abstract.png" alt="abstract v2" width="28"></td>
<td valign="middle">abstract v2</td>
<td valign="middle"><a href="https://abstracteducation.loan">abstracteducation.loan</a></td>
<td valign="middle"></td>
</tr>
<tr>
<td align="center" valign="middle"><img src="docs/assets/brands/fracital.svg" alt="Fracital" width="28"></td>
<td valign="middle">Fracital</td>
<td valign="middle"><a href="https://fracit.al">fracit.al</a></td>
<td valign="middle"><a href="https://github.com/Fracital/Fracital"><code>Fracital/Fracital</code></a></td>
</tr>
<tr>
<td align="center" valign="middle"><img src="docs/assets/brands/systemya.png" alt="SystemYA" width="28"></td>
<td valign="middle">SystemYA</td>
<td valign="middle"><a href="https://systemya.fracit.al">systemya.fracit.al</a></td>
<td valign="middle"><a href="https://github.com/Fracital/SystemYA"><code>Fracital/SystemYA</code></a></td>
</tr>
<tr>
<td align="center" valign="middle"><img src="docs/assets/brands/stomp.png" alt="STomp" width="28"></td>
<td valign="middle">STomp (powerMouse)</td>
<td valign="middle"><a href="https://stomp.fracit.al">stomp.fracit.al</a></td>
<td valign="middle"><a href="https://github.com/Fracital/powerMouse"><code>Fracital/powerMouse</code></a></td>
</tr>
<tr>
<td align="center" valign="middle"><img src="docs/assets/brands/holy-unblocker.svg" alt="Holy Unblocker" width="28"></td>
<td valign="middle">Holy Unblocker</td>
<td valign="middle"><a href="https://holyunb.locker">holyunb.locker</a></td>
<td valign="middle"><a href="https://github.com/holy-unblocker/website2"><code>holy-unblocker/website2</code></a></td>
</tr>
</table>

## Credits

|                                                                               | GitHub                         | Name       |
| ----------------------------------------------------------------------------- | ------------------------------ | ---------- |
| <img src="docs/assets/am%20i%20cool%20yet.png" width="64" alt="e9x's avatar"> | [@e9x](https://github.com/e9x) | David Reed |

## License

ISC. See [LICENSE](LICENSE).
