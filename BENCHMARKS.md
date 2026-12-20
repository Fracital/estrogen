# Benchmarks

estrogen and [javascript-obfuscator](https://github.com/javascript-obfuscator/javascript-obfuscator)
5.10.1 build the same inputs, and each build runs in its own Node 24.19.0
process on a Ryzen 9 7950X. The suite is ten small workloads in
`bench/workloads` (median of 5 processes, 10 timed calls each); the library row
is Prettier 3.10.1's browser build, 610 KB of minified ES modules, formatting one
file 20 times (median of 3 processes). javascript-obfuscator runs its three
shipped presets unchanged, `debugProtection` and `disableConsoleOutput`
included. Every build returns the same result as the original, and the VM
compiled every file it was given. The harness and profiling notes are in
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

![Geometric mean slowdown, gzip size and build time for each tool and preset](bench/charts/summary-dark.png)

![Prettier format time, gzip size and build time for each tool and preset](bench/charts/library-dark.png)

![Steady-state slowdown against native for each workload, tool and preset](bench/charts/slowdown-dark.png)

## Per-workload breakdown

Measured with `npm run bench -- --runs=5` (5 processes per variant, 3 warmup and
10 timed calls each, medians) on an AMD Ryzen 9 7950X, Node 24.19.0, Linux; the
run is `bench/results/workloads.json`. Each cell is the slowdown against native;
the rc1 column is the same suite on the release candidate before the dispatch
work described in [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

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

## Holy Unblocker (website2) page load

On Holy Unblocker (website2), with all 199 served scripts in the VM, 5 cold
loads each in Chrome over CDP, medians:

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
`verbatim` vendor input instead (see [docs/VENDORING.md](docs/VENDORING.md)).
