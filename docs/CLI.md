# CLI reference

## Synopsis

```
estrogen [options] <dir>...
estrogen build [options] <dir>...
```

estrogen takes one or more already-built directories and rewrites the JS, HTML and
SVG in each, in place. It does not run a bundler; it only rewrites output a
bundler produced. Give it the directory your build wrote, such as `dist`.

`estrogen build` first vendors the `[[vendor]]` inputs from the config into each
directory, copying packages and folders in under per-build stamped names and
obfuscating them or copying them verbatim, then obfuscates the rest. A plain
`estrogen` run vendors nothing.

`estrogen build` also writes a vendor manifest, `estrogen-vendor-manifest.json`
under each directory, mapping each vendored file's public path to its stamped
served path and carrying the build stamp, so the app can find what was renamed.
Set `[options] manifest` in the config, or pass `--manifest FILE` or
`--no-manifest`, to move or disable it. A relative `FILE` lands under each
directory. Disable it when the directory is served as is, since the manifest
lists every vendored file. `--vendor-file FILE` adds vendor inputs from a JSON
array with the fields of a `[[vendor]]` table, after the config's. See
[Vendoring](VENDORING.md) for the config surface, the manifest shape, the
rewrite assertions (`required` and `count`), and how a vendored `.wasm` is
rewritten safely.

```sh
estrogen dist
estrogen dist public/app
```

Multiple directories are processed in one pass. Running the whole pass once over
a directory is the intended use; do not call `estrogen` once per file from a shell.

## Options

The optional full-page frontend injector uses `--cloak-target`, repeated
`--cloaks` inputs, `--cloak-shortcut`, `--cloak-mount`, `--cloak-path` (the
served directory, by default a name derived from the config) and `--cloak-api`
(a global for the overlay API, by default none). `--cloak-path` and
`--cloak-api` were added in 0.5.5. These settings do not run
unless enabled. See [Text cloak and live injector](CLOAK.md) for
commands, configuration, runtime behavior and folder input rules.

`-c`, `--config <file>`
: Path to a TOML config file. The config sets the names to rename, the canary
list, and the obfuscation options. A flag given on the command line overrides
the same setting in the file. See the
[Configuration](https://github.com/Fracital/estrogen/wiki/Configuration) wiki
page for the file shape.

`--canary <file>`
: Path to the canary list (a JSON file of literals that must not survive in the
output). Overrides the canary path from `--config`. The file holds a `canaries`
array, or is a bare array; each entry is a string or a `value` and `reason`
pair, and other top-level keys are ignored. `"ignoreCase": true` in the object
form turns on `--canary-ignore-case`:

```json
{
	"canaries": [
		{ "value": "proxyRouteCookie", "reason": "proxy route name" },
		"scramjet"
	]
}
```

`"word": true` on an entry means the value is not scanned as a substring;
generated identifiers are redrawn so none of their parts equals it.

After the rewrite, estrogen scans every file in the directory, including the
ones it did not rewrite: a skipped type such as `.wasm`, a file already marked as
obfuscated, and the unpacked contents of a gzip file. Each canary is matched
as written, percent-decoded (`%5F` for `_`), and in base64 at each of the 3
byte alignments in the standard and URL-safe alphabets. All canaries are
matched in one pass per form, so a long list costs about one scan of each
file. A canary under 8 bytes made only of base64 characters (`wisp`) is not
matched in base64, and a plain match of one inside a run of 64 or more base64
characters (VM bytecode, an inline image) is taken as chance, not a leak;
`wispURL` or `"wisp"` elsewhere still fails. A served `.map` is not scanned,
since the run deletes it.

`--canary-ignore-case`
: Added in 0.5.5. Match canaries without regard to ASCII case, so `scramjet`
also matches `Scramjet`. The default is exact case. Base64 forms are always
matched exactly. The config equivalent is
`[options] canary_ignore_case = true`.

`--names <file>`
: Path to the name map (the proxy and store names to rename, and the allow-list
the store-name guard checks against). Overrides the names path from
`--config`.

`--sourcemap <dir>`
: Write source maps into `<dir>`, outside the build directory. Off by default:
with no `--sourcemap`, estrogen writes no map and strips any
`sourceMappingURL` comment from every chunk it processes. The directory you
pass stays private and must not be the served tree. See
[Source maps](https://github.com/Fracital/estrogen/wiki/Source-maps).

`--seed <hex>`
: Seed the per-file and per-build randomness from a fixed hex value, so two runs
on the same input produce the same bytes. **For tests and the parity harness
only.** Production builds use real randomness; a shipped build must never pass
`--seed`.

`-j`, `--jobs <n>`
: Process up to `n` files in parallel. Files are independent. The default is the
number of available CPUs.

`--check`
: Check only. Run the passes and the canary check over a finished output
directory without writing any file, and exit 2 if any file is unprotected. Use
it in CI after the protect step. Two kinds of file fail it: one a run would
still obfuscate, such as a raw script copied in after estrogen ran (`not
obfuscated yet`), and an eligible JS chunk no pass would change (`no pass would
change it`). Each is listed on stderr. estrogen's own output is skipped as
`already obfuscated`, and an HTML or SVG file with no script, cloaked text,
proxy name or canary, and an empty stylesheet, are skipped as `nothing to hide`,
so a `--check` over estrogen's output passes. Changed in 0.5.6: through 0.5.5 a
file the run would obfuscate passed the check.

`--report <file>`
: Added in 0.5.5. Write a JSON report of the run to `<file>`. Any report already
at that path is removed first, so a run that stops before it writes one leaves
none. A finished run lists every file; a run a canary or an error stopped
lists the error. See [JSON report](#json-report).

`--require-vm`
: Added in 0.5.5. Exit 4 when any JS chunk is protected by something other than
the bytecode VM: a literal-pool fallback (the VM declined it, it matched
`--no-vm-glob`, or the VM is off) or a proxy rename. A chunk skipped as
already obfuscated is read by its code, so a repeat run over a literal pool
fails as well. Each such file is listed on stderr with the reason, such as
`dist/a.js  (literals: decorated class)` or
`dist/b.js  (skipped as already obfuscated, not VM output)`. The config
equivalent is `[options] require_vm = true`. Changed in 0.5.8: through 0.5.7 a
skipped chunk passed the gate whatever it held.

`--max-function-source <n>`
: Added in 0.5.5. Exit 5 when the VM chunks turn more than `n` functions into
strings, the ones the function source warning lists. `--max-function-source 0`
fails on any. The config equivalent is `[options] max_function_source = <n>`.

`--vendor-file <file>`
: Add vendor inputs from a JSON file: an array of objects with the fields of a
`[[vendor]]` table. Repeatable; each file's inputs come after the config's.
Only `estrogen build` vendors them. See [Vendoring](VENDORING.md).

`--manifest <file>`
: Where `estrogen build` writes the vendor manifest. A relative path lands under
each directory, an absolute one is used as is. Overrides the config's
`manifest`. The default is `estrogen-vendor-manifest.json` under each directory.

`--no-manifest`
: Write no vendor manifest. Use it when the directory is served as is and the
app already knows where its vendored files are.

`--no-vm`
: Do not compile app chunks to the bytecode VM. Every app chunk takes the
literal-pool and name passes instead. The VM is on by default.

`--top-level`
: Rename top-level names in a classic script too, the way an ES module's
already are. Off by default, since a classic script's top-level `function` or
`var` can be a global that another file reads by name. Set it when the chunk is
self-contained and its top-level names are private.

`--shared-runtime`
: Emit the bytecode VM runtime once as a shared module and have each ES-module VM
chunk import it, instead of inlining a copy in every chunk. Off by default. A VM
chunk carries its own runtime, so a build with many VM chunks repeats it many
times; sharing it writes one file at the dist root that each module chunk
imports. A classic-script chunk cannot import, so it keeps the inline copy. It
helps a build with several VM chunks and does nothing for one. On website2's
client bundle (45 VM chunks) it cut the total JavaScript by 452 KB, 28.8%.

`--module-glob <pattern>`
: Repeatable glob relative to the output directory, for JavaScript assets
known to execute as ES modules, even if bundling removed all `import` and
`export` statements. Off by default. Example:

```sh
estrogen --module-glob '_astro/*.js' dist
```

Only match files actually loaded via `type="module"` or module imports.
A classic script exposes top-level `var` and `function` bindings globally;
treating it as a module would break scripts that read those bindings.
The config equivalent is `[options] module_globs = ['_astro/*.js']`.

`--no-vm-glob <pattern>`
: Repeatable glob relative to the output directory for JavaScript files that
stay out of the bytecode VM. Matching files take the literal-pool and name
passes, and `verify-proxy-assets.mjs` counts them as protected fallback, so a
`--require-full-vm` gate still reports them. Off by default. Use it for code
that rebuilds a function from its source text where `function_source` cannot
see it, such as a function passed in and stringified through a parameter:

```sh
estrogen --no-vm-glob 'vendor/legacy-loader.js' dist
```

The config equivalent is `[options] no_vm_globs = ['vendor/legacy-loader.js']`.

`--no-function-source`
: Do not keep the source text of VM functions the code turns into strings. By
default, when a VM chunk stringifies one of its own functions, that function
keeps its original source as its `toString()` text, so code that evaluates the
text in another frame or worker still runs. Fracital's Scramjet controller does
this with `getInjectScripts.toString()` and its codec's `encode.toString()`.
The kept text ships inside the encrypted program, but `toString()` returns it
readable. With this flag every VM function reads as
`function name() { [native code] }`, and such code breaks. The config
equivalent is `[options] function_source = false`.

The scan is static. It finds `f.toString()`, `String(f)`, `f + x` and `x + f`,
`s += f`, a template `${f}`, `x.concat(f)`, `Function.prototype.toString.call(f)`
and `.apply(f)`, `Reflect.apply(Function.prototype.toString, f, [])`, and
`encodeURIComponent(f)`, `encodeURI(f)`, `escape(f)` and `btoa(f)`. `f` resolves
through scope analysis to a function declaration, a named function expression's
own name, `const f = () => {}`, or `f = function () {}`. A member resolves by
owner and key: `a.k` names property `k` of the binding `a`, and `x.p.k` names
property `k` of an object stored under key `p`. A key alone never matches, and
class members are not covered. A function stringified only through a parameter
(`const show = (g) => g.toString()`) is out of reach and reads as
`[native code]`.

`--no-function-source-warning`
: Do not print the function source warning. When any VM chunk turns a function
into a string, estrogen lists each one on stderr, under `--quiet` too:

```text
⚠ estrogen: 3 functions keep their source text, because the code turns them into strings
│ That text is not obfuscated: f.toString() returns it as written.
├─ dist/vendor/ctl.5bad39d2.js
│  ├─ 1:35  encode            via config.codec.encode.toString()
│  ├─ 1:79  decode            via String(config.codec.decode)
│  └─ 2:33  getInjectScripts  via e.toString()
└─ To read them as [native code] instead: function_source = false or --no-function-source
   Hide this warning: function_source_warning = false or --no-function-source-warning
```

With `--no-function-source`, the same list says the functions read as
`[native code]` and that code rebuilding them will break. The warning is yellow
on a terminal or with `FORCE_COLOR`, and plain with `NO_COLOR`. The two flags
are independent. The config equivalent is
`[options] function_source_warning = false`.

`--no-minify`
: Do not collapse the JavaScript output to a single line. Minification is on by
default: after the literal and name passes edit a chunk, estrogen reparses it and
reprints it as one line, dropping the whitespace and comments the bundler left
and the newlines the edits preserved. A newline appears only inside a backtick
template literal. The bytecode-VM chunks are one line either way. Turning this
off keeps the edit-preserving output, where the chunk still carries the source's
line breaks, and keeps the private source map for it (`--sourcemap`); a minified
chunk has no edit-based map, since the reprint does not line up with the source.
The reprint is fail closed: a chunk that would not re-parse, or that would
surface a canary, keeps its edit-preserving form instead.

`--no-optimize-svg`
: Do not optimize `.svg` asset files. SVG optimization is on by default:
estrogen shrinks each plain image SVG with the SVGO default job set (drops
metadata and comments, collapses whitespace, rounds path numbers, removes
default attributes) and writes the smaller result. It replaces a site's separate
`svgmin` step. A cloak SVG, one with an inline `<script>`, is left for the markup
pass and is never optimized. See [Asset optimization](ASSETS.md).

`--no-minify-html`
: Do not minify `.html` shells. HTML minification is on by default: estrogen
strips comments and collapses insignificant whitespace before the cloak pass,
leaving `<pre>`, `<textarea>`, `<script>` and `<style>` content intact. See
[Asset optimization](ASSETS.md).

`--no-minify-css`
: Do not minify `.css` stylesheets. CSS minification is on by default: estrogen
minifies each stylesheet with lightningcss. CSS is not an obfuscation target, so
this only shrinks it. See [Asset optimization](ASSETS.md).

`--no-header`
: Added in 0.5.6. Write no generated `/* ... */` or `<!-- ... -->` comment
header. Headers are on by default. This flag conflicts with `--marker`; the
config equivalent is `[options] header = false`. Repeat runs and `--check`
recognize the existing pool decoder and exact shared-runtime module instead of
relying on a comment. Decoder-less no-header JavaScript has no such signal and
must be run from a fresh build each time.

`--marker <text>`
: Added in 0.5.5. Replace the header comment at the top of each protected file
and each protected inline script with `<text>`, in place of
`generated by https://estro.help`. Use a site-specific value such as
`--marker "build 7f3a"` when different sites should not share the default
comment bytes. An empty value (`--marker ""`) is the legacy spelling of
`--no-header`. The CLI flags conflict. In a config or the Rust options, a
non-empty `marker` with `header = false` is an error; an empty marker is allowed
because it selects the same no-header behavior. The marker may not contain `*/`,
`--`, `<`, `>` or a line break, or any canary. The config equivalent is
`[options] marker = "..."`.

A repeat run recognizes the default header, the legacy `__FRX_OBF__` header,
a custom marker passed to that run, and the generated code structure. A file
skipped through its `__FRX_OBF__` header has that header rewritten to the
configured marker or dropped with no header, since it names the tool that
wrote it. A custom marker is process-local recognition state, so pass the same
config or flag to a later command.

With no header, the existing ChaCha20 decoder is the structural signal for a
literal-pool or VM chunk. The shared-runtime module is recognized by an exact
comparison with the module the current version emits. No new marker, directive,
attribute or fixed plaintext replaces the comment. Decoder-less JavaScript,
such as a proxy-only rename or local-only mangle, has no existing structure
that proves it was processed. Rerun it from a fresh build; this includes
output written by 0.5.5 with `--marker ""`. A markup-only file also has no
script structure to recognize, but its neutralization and rename are
idempotent, so a repeat run leaves it unchanged and reports `nothing to hide`
rather than `already obfuscated`.

`--inline-vm`
: Added in 0.5.5. Compile inline `<script>` bodies in HTML and SVG to the
bytecode VM, falling back to the literal pool where the VM declines. Off by
default. Every inline script of a JavaScript type (no `type`, `module`, or a
JavaScript MIME type) is protected either way, canary or not; by default it
takes the literal pool, which encrypts its strings, regex patterns and
property names, and is then collapsed to one line like an external chunk, so
its comments do not ship (`--no-minify` keeps them). A `<script>` of another
type (JSON, an import map, a template) is left as written and canary scanned.
Each inline VM chunk carries its own runtime, since an inline script cannot
import the shared one: on SystemYA's 36 inline scripts, HTML was 16.5 KB gzip
unprotected, 25 KB with the literal pool and 181 KB with `--inline-vm`. The
config equivalent is `[options] inline_vm = true`. A page whose
Content-Security-Policy allows inline scripts by hash needs new hashes after
either.

`--vm-harden`
: Insert an opaque-predicate dead branch at every VM scope body entry, an
anti-devirtualization measure. The guard computes `![]`, which is always
false, so a `JMP_IF_FALSE` jumps over an unreachable body that never runs; the
sequence is net-zero on the operand stack and carries no call, so behavior and
the V8 error text a thrown call rebuilds are unchanged, which the node parity
corpus checks. A static devirtualizer that does not model array truthiness
keeps the dead branch, so it must reconstruct code that never executes. The
predicate and the dead body are drawn per build from the seed, so the guards
are polymorphic: one devirtualizer signature does not match them all, and two
builds place different forms.

It also masks each bytecode operand's low six bits with a per-build value,
shipped as the program's `o`. Six bits keeps every operand the same varint
length, so the program is the same size, and the runtime reverses the mask once
at load, before the dispatch loop runs, so the hot path is byte for byte what
it was. A fixed decoder that reads operands raw then gets the wrong constant
index, slot or jump target; one that reads `o` reverses it, the same strength
as the per-build opcode layout.

Off by default: it adds inert work and a few bytes to every scope body, trading
a little speed and size for a higher reconstruction cost. The config equivalent
is `[options] vm_harden = true`.

`--watch`
: Watch the given directories and re-run on each change, debounced. Works with
`estrogen` and `estrogen build`. estrogen re-obfuscates only the fresh chunks a
bundler wrote and skips the ones its comment or generated structure marks as
protected, so its own output is never re-wrapped. A failed pass is reported and
the watch keeps running.

`--quiet`
: Suppress progress output. Errors still print to stderr.

`-v`, `--verbose`
: Print per-file detail: which files were processed, which were skipped, and
why. An obfuscated file ends with how it was protected, such as `(vm)`,
`(vm-classic)` or `(literals: decorated class)`, from 0.5.5 on; the
[JSON report](#json-report) lists the names.

`-V`, `--version`
: Print the version and exit.

`-h`, `--help`
: Print usage and exit.

## Exit codes

`0`
: Every directory was processed and every processed file passed the canary
check.

`1`
: Something failed. estrogen prints the file and the reason to stderr. A
directory argument that does not exist, a parse error, a store name outside the
allow-list, bad arguments and an I/O error all exit 1. A run where canary
failures and other failures both occur exits 1, and lists every file.

`2`
: `--check` found an unprotected file: one a run would still obfuscate, or an
eligible file no pass would change.

`3`
: A canary survived in the output, plain or encoded, or a file could not be
scanned for one, and nothing else failed. Every hit is listed, one line per
file and canary, after a count.

`4`
: `--require-vm` found a JS chunk that is not a VM chunk.

`5`
: `--max-function-source` was exceeded.

When more than one gate fails, the exit code is the lowest of them, and the
JSON report lists them all. A canary or an error stops the run before the gates
are checked. Any other nonzero exit is a failure too.

## JSON report

`--report <file>` (0.5.5 and later) writes one JSON object:

```json
{
	"version": 1,
	"estrogen": "0.5.9",
	"ok": false,
	"roots": ["dist"],
	"summary": {
		"total": 3,
		"obfuscated": 3,
		"vendored": 0,
		"unchanged": 0,
		"skipped": 0,
		"vm": 1,
		"notVm": 1,
		"stringified": 1
	},
	"files": [
		{
			"path": "dist/a.js",
			"kind": "js",
			"status": "obfuscated",
			"protection": "vm",
			"fallback": null,
			"skip": null,
			"stringified": [
				{
					"name": "hi",
					"line": 1,
					"column": 8,
					"via": "hi.toString()",
					"kept": true
				}
			],
			"plainNames": ["hi"]
		},
		{
			"path": "dist/b.js",
			"kind": "js",
			"status": "obfuscated",
			"protection": "literals",
			"fallback": "decorated class",
			"skip": null,
			"stringified": [],
			"plainNames": []
		}
	],
	"error": null,
	"gates": [
		{
			"gate": "require-vm",
			"exit": 4,
			"message": "--require-vm: 1 JS file(s) are not VM chunks",
			"paths": ["dist/b.js"]
		}
	]
}
```

`version` goes up when a field changes meaning or is removed; a new field does
not change it.

`status` is `obfuscated`, `unchanged` (eligible, no pass changed it),
`vendored` (obfuscated on the way in), `verbatim` (vendored as is) or
`skipped`, with `skip` set to `source map`, `not a processed type`,
`already obfuscated` or `nothing to hide`.

`protection` says how an obfuscated or vendored file was protected:

- `vm`: a bytecode VM chunk with its own runtime.
- `vm-shared`: a VM chunk that imports the shared runtime (`--shared-runtime`).
- `vm-classic`: a VM chunk for a classic script, with its globals declared
  natively around the VM call.
- `literals`: the literal pool and name passes. `fallback` says why the VM did
  not run: `vm off`, `no_vm_globs`, or the reason the VM declined the chunk.
- `proxy`: the proxy name rename of a `[proxy]` vendor file.
- `markup`: the HTML or SVG pass.
- `minified`: a stylesheet or image SVG that was only minified.

`plainNames` lists, for a VM chunk, the names its native wrapper keeps in plain
text because other scripts link to them: a classic script's `var`, `function`,
`let`, `const` and `class` declarations, and a module's export names. A
classic `var scramjet=1` ships as `var scramjet;` and is listed here. To rename
such a name, every file that uses it must be renamed with it: list it in
`[proxy] names` with `scope = "build"` (see [Proxy name rename](PROXY-NAMES.md)).

When a canary or an error stops the run, `summary` and `roots` are `null`,
`files` is empty, and `error` has `kind` (`canary` or `error`), `message`, and
`canaries`, one entry per leak with `path`, `canary` and `form` (`plain`,
`percent-encoded`, `base64`, `base64url`, and each of those `in gzip`). `gates` lists each gate
a finished run failed, with its exit code and files.

## Fail closed

estrogen fails closed. It computes every file's output, and runs the canary
scan over each, before it writes any. If any file in a directory cannot be fully
processed, the run fails with the directory exactly as it was: no file is
written, no source map is removed, and every file that failed is named on its
own `estrogen:` line on stderr, after a count. A build that cannot be fully
protected fails instead of shipping part of the output. `estrogen build` copies
its `[[vendor]]` inputs into the dist before this, so those copies can remain.

This matches the Node scripts estrogen replaces, which throw on anything they
cannot handle: a parse error, a store name not in the allow-list, a proxy name
that falls across a regex escape, or a wasm literal in mixed base64 alphabets.

## What estrogen does and does not touch

estrogen rewrites app chunks, inline scripts, HTML and SVG. App scripts get a
literal pool and shorter bindings. In a file with `import` or `export` syntax
(so it is a module, not a script whose top-level names may be globals) estrogen
also renames top-level bindings and the binding behind an export, rewriting the
statement to keep the public name: `export { proxyRouteCookie }` becomes
`export { a as proxyRouteCookie }`. The public export name and property keys stay
the same at runtime; a public export name cannot be hidden, because it must be a
literal in the module's static export list. Import bindings and classic-script
top-level names are left alone. See `docs/TOPLEVEL-MANGLE.md`. Transport chunks
take the separate vendor pass.

estrogen also optimizes static assets, on by default: it shrinks `.svg` images
the way `svgo` does, minifies `.html` shells, and minifies `.css` stylesheets.
These steps shrink output; they do not obfuscate. Turn them off with
`--no-optimize-svg`, `--no-minify-html` and `--no-minify-css`. See
[Asset optimization](ASSETS.md).

Every JavaScript chunk estrogen writes is a single line, both the bytecode-VM
chunks and the literal-and-name chunks, external or inline. The one place a newline appears is inside
a backtick template literal, where a one-byte real newline stands in for a `\n`
escape. Turn the collapse off with `--no-minify` to keep the edit-preserving
multi-line output and its source map.

By default, a leading `/* generated by https://estro.help */` marks JavaScript
as processed. HTML and SVG use `<!-- generated by https://estro.help -->`.
`--no-header` omits those comments; the existing pool decoder or exact
shared-runtime module provides repeat-run recognition instead. Decoder-less
no-header JavaScript needs a fresh build. estrogen also recognizes the previous
Fracital header and skips `.map` files.

Input is UTF-8. estrogen keeps a byte-order mark if the file has one, and non-ASCII
inside a literal round-trips through the encrypted pool unchanged.
