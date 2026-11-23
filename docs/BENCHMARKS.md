# Benchmarks

estrogen trades speed for readability cost. The literal pool adds a decode at
load and little after; the bytecode VM interprets every instruction of the
code it protects, so that code runs many times slower than native. This page
gives the numbers and the harness that produces them.

## What to expect

The VM costs the most on tight numeric and call-heavy loops and the least on
code that spends its time in built-ins: JSON, string methods, promises,
regular expressions and the DOM run at native speed, since the VM calls the
real built-in.

Measured with `npm run bench -- --runs=5` (5 processes per variant, 3 warmup and
10 timed calls each, medians) on an AMD Ryzen 9 7950X, Node 24.19.0, Linux; the
run is `bench/results/workloads.json`. Each cell is the slowdown against native;
the rc1 column is the same suite on the release candidate before the dispatch
work described under "Where the time goes".

| Workload     | Native ms | Literals | VM    | VM, rc1 | VM first call | Gzip, native | Gzip, VM |
| ------------ | --------- | -------- | ----- | ------- | ------------- | ------------ | -------- |
| `async`      | 3.32      | 1.70x    | 6.57x | 7.02x   | 4.45x         | 380          | 10173    |
| `closures`   | 3.56      | 1.28x    | 31.0x | 37.7x   | 19.0x         | 471          | 10096    |
| `exceptions` | 4.00      | 1.14x    | 5.67x | 6.31x   | 6.26x         | 475          | 10534    |
| `iterators`  | 2.28      | 1.55x    | 14.4x | 19.0x   | 11.2x         | 487          | 10756    |
| `json`       | 3.36      | 1.10x    | 2.56x | 2.78x   | 3.12x         | 465          | 10448    |
| `nbody`      | 2.95      | 17.5x    | 194x  | 371x    | 76.4x         | 582          | 10763    |
| `scheduler`  | 2.44      | 17.9x    | 146x  | 322x    | 74.9x         | 842          | 11061    |
| `sha256`     | 2.66      | 1.07x    | 115x  | 273x    | 48.9x         | 1276         | 11950    |
| `strings`    | 3.38      | 1.61x    | 7.25x | 16.2x   | 6.55x         | 599          | 10703    |
| `trees`      | 1.71      | 1.75x    | 40.1x | 73.8x   | 26.8x         | 286          | 9523     |

Geometric means against native:

| Variant  | Steady state | First call | Import | Gzip size |
| -------- | ------------ | ---------- | ------ | --------- |
| Literals | 2.29x        | 2.10x      | 1.54x  | 2.88x     |
| VM       | 22.9x        | 15.7x      | 10.1x  | 19.6x     |
| VM, rc1  | 35.8x        | 20.9x      | 8.54x  | 17.3x     |

Workloads under 5 ms native move by 10 to 20% between runs on the same build,
so compare two builds with `bench/compare.mjs` (below) rather than across these
tables.

The README compares the same suite, and Prettier's browser build
(`--suite=library`), against javascript-obfuscator's three presets.

The import ratio is large because the native import is small: 0.23 to 0.32 ms
native, 2.2 to 4.0 ms VM, most of it starting the runtime and decrypting the
program. The gzip growth is mostly the inline runtime, about 9 KB gzip per
chunk; `--shared-runtime` ships it once for a build of ES modules.

The literal pass is cheap except on property-heavy hot loops (`nbody`,
`scheduler`): it turns each static member name into a pool lookup, so `a.x`
becomes `a[pool(1)]`, and V8 can no longer compile it to a fixed field load.

On a page, the cost is mostly in script evaluation at load and in the handlers
that run after it. On Holy Unblocker (website2), with all 199
served scripts in the VM, 5 cold loads each in Chrome over CDP, medians:

| Metric                            | Home, native | Home, VM | Proxied page, native | Proxied page, VM |
| --------------------------------- | ------------ | -------- | -------------------- | ---------------- |
| Script time (`ScriptDuration`)    | 36 ms        | 292 ms   | 69 ms                | 605 ms           |
| Main thread busy (`TaskDuration`) | 299 ms       | 528 ms   | 405 ms               | 1002 ms          |
| `load` event                      | 169 ms       | 415 ms   | 231 ms               | 389 ms           |
| JS heap                           | 2.27 MB      | 5.80 MB  | 3.85 MB              | 9.06 MB          |
| JS transferred                    | 694 KB       | 1033 KB  | 1196 KB              | 1908 KB          |
| Proxy ready                       |              |          | 2294 ms              | 3375 ms          |

Script time is about 8x native, the `load` event 1.7x to 2.5x later, and the
heap 2.5x larger. The proxied page is `/uv` loading `example.com` through
Ultraviolet; "proxy ready" includes the service worker, whose script time is not
in `ScriptDuration`. Native is the same source built without estrogen and served
by the same server. `bench/website2-load.mjs` measures it.

If one module is hot, such as a physics step, a codec or a parser, exclude it
from the VM with `--no-vm-glob` (`no_vm_globs` in `estrogen.toml`, `noVmGlobs`
in the Node API). It then takes the literal pool and name passes, about 2x
native on this suite. A file that has to run at native speed can be shipped as a
`verbatim` vendor input instead (see [VENDORING.md](VENDORING.md)).

## The harness

`bench/` builds each workload in `bench/workloads` several ways and compares
them:

- `native`, the file as written.
- `literals`, built with `--no-vm`: the string pool and name passes only.
- `vm`, built with the defaults, which compile it to bytecode.
- `jso-default`, `jso-medium` and `jso-high`, built with
  [javascript-obfuscator](https://github.com/javascript-obfuscator/javascript-obfuscator)
  (a pinned devDependency) using its `default`, `medium-obfuscation` and
  `high-obfuscation` presets unchanged (`bench/jso-build.mjs`). These are off
  unless named in `--variants`.

Each variant's directory is built by one process, and that process is timed
(`builds` in the results): the estrogen binary, or a Node process that runs
javascript-obfuscator over every file. Each build then runs in its own Node
process. The harness records the import time (`loadMs`), the first call
(`firstMs`), and the median of the timed calls after warmup (`runMs`), plus raw,
gzip and brotli size. Every variant must return the native checksum, and a
workload the VM declines fails the run, so fallback is never timed as VM.
`bench/child.mjs` writes its result through stdout references taken before the
module loads and exits on its own, so the high preset's `disableConsoleOutput`
and `debugProtection` stay on.

`--suite=library` replaces the ten workloads with one real library: Prettier's
browser build from `node_modules` (`standalone.mjs` plus the Babel and ESTree
plugins, about 610 KB of minified ES modules), driven by
`bench/library/prettier.mjs`, which formats one file 20 times per call. Sizes
are summed over the four files, and the `vm` variant must compile all four.

```sh
npm run bench
npm run bench -- --runs=3 --iterations=10 --warmup=3 --out=results.json
npm run bench -- --filter=nbody,trees --variants=native,vm
npm run bench -- --variants=native,literals,vm,jso-default,jso-medium,jso-high
npm run bench -- --suite=library --variants=native,vm,jso-high
npm run bench -- --bin=path/to/estrogen
```

The seed is fixed (`62656e6368`) for both tools, so two runs time the same
output. `--bin` defaults to `target/release/estrogen`; build it with
`cargo build --release` first.

`bench/results/workloads.json` and `bench/results/library.json` hold the run
the README quotes. `npm run bench:charts` redraws the README charts from them
into `docs/assets/bench/`: an SVG for light pages and a `-dark` SVG for dark
ones, each rasterised to PNG at 2x by a headless Chromium (Playwright's
`chromium_headless_shell`, or `--chrome=path`).

| Workload     | What it exercises                                      |
| ------------ | ------------------------------------------------------ |
| `async`      | async functions, `await`, `Promise.all`                |
| `closures`   | closure creation, `map`/`filter`/`reduce` callbacks    |
| `exceptions` | `throw`, `try`/`catch`/`finally`, error subclasses     |
| `iterators`  | generators, `for...of`, destructuring, spread, `Map`   |
| `json`       | `JSON.stringify` and `JSON.parse` round trips          |
| `nbody`      | floating point arithmetic and property access          |
| `scheduler`  | classes, method calls, a few object shapes             |
| `sha256`     | 32-bit integer bit operations on typed arrays          |
| `strings`    | template literals, string methods, regular expressions |
| `trees`      | recursion and small object allocation                  |

Each workload runs for 3 to 7 ms native on the machine below, long enough that
timer resolution does not dominate.

## Profiling the VM

`npm run bench:profile -- <workload>` builds one workload, swaps the chunk's
minified runtime for `crates/estrogen-core/src/vm/runtime.js` as written, runs
it under `--cpu-prof`, and prints the functions with the most self time by
`runtime.js` line. `--keep` leaves the readable chunk on disk for
`node --cpu-prof` or `--trace-deopt` runs of your own; `--runtime=path` runs
another copy of the runtime, such as one instrumented to count opcodes.

`node bench/compare.mjs <runtime-a.js> <runtime-b.js>` times two copies of
`runtime.js` on the same bytecode: it builds each workload once, swaps in each
runtime as `bench:profile` does, and alternates fresh processes between them (7
each by default, `--processes=n`) so machine drift lands on both. It prints each
median and B's change against A. Two identical copies differ by up to 4%, so a
smaller change is noise. It covers runtime changes only; a compiler change needs
two `--bin` runs of `bench/run.mjs`.

## Where the time goes

The dispatch loop in `runFrame` executes the 38 most frequent opcodes inline
(slot loads and stores, constants, stack moves, property reads and writes,
arithmetic, comparisons, jumps, scope entry) and sends the rest through the
handler table. The program counter and the current scope live in locals, and
each function's code is an `Int32Array`.

At load the runtime rewrites each opcode word once into a packed word: the
per-build opcode byte in the high bits, then the inline case and the operand
count, so the loop decodes an instruction with two shifts and a mask instead of
two table lookups. The same pass fuses the ten most frequent adjacent pairs into
one case each: two slot loads, a slot load followed by a constant or a property
read, a store followed by a pop, `DUP` then a property read, a constant
addition, and the four comparisons followed by a conditional jump. Only the
first word of a pair changes; the second instruction keeps its words, so a jump
that lands on it still runs it alone. The fused values are internal to the
runtime and never appear in the shipped bytecode.

An object literal whose keys are all static, with no spread, accessor, computed
key or `__proto__`, compiles to one `OBJ_LITERAL` instruction. The first run
builds a template object holding every key in source order, and each later run
copies it with a spread and fills in the values, so the result has one hidden
class per call site and never reaches an `Object.prototype` setter.

What remains is inherent to a stack VM written in JavaScript:
every operand passes through the stack array, so a double is boxed on each push,
and each `a.x` is a keyed load whose key differs per call site, which V8 serves
from its megamorphic cache. A call allocates a frame, a scope and the rest
argument array.

Closure creation registers each closure's native source text in a WeakMap, so
`Function.prototype.toString` reports `[native code]`, and defines `length` and
`name` only when the wrapper's own differ.
