# Bytecode VM pass

estrogen can compile an app chunk to encrypted stack bytecode and ship a small
runtime that runs it, instead of editing the chunk's literals in place. This is
the default transform for a non-vendor JS chunk. A chunk the VM cannot compile
yet falls back to the literal-pool and name passes, so no chunk is left
unprotected.

This raises the cost of reading a build. It is not secrecy. The pool key ships
in the output next to the decoder, and the VM runs in the page, so anyone with
devtools can run the code back. The README says the same about the rest of
estrogen, and it is true here too: the VM raises reading cost, it does not hide
anything.

## What the layers do, and the one thing they cannot

A 2026-11-27 external review unpacked a build in an afternoon. The layers below
answer each step it used, worst first, and the last point is the limit none of
them can pass.

- The constant pool shipped readable once the outer layer was peeled. It now
  ships compressed and ChaCha20-sealed under a per-build inner key and decodes
  only at load (the `CONST_ENC` path and `encrypt_pool` in `vm/mod.rs`), so a
  decrypt of the outer pool yields ciphertext, not strings.
- The decoder, ChaCha20 and the LZSS inflate, was plain JavaScript the reviewer
  reimplemented in about sixty lines of Node. It now runs in a 1.8 KB
  WebAssembly module (`vm-decoder/`, embedded as `decoder.wasm`), so the cipher
  is not readable source.
- Once opcodes were known a generic stack-tracking pass rebuilt near-source,
  because the bytecode had no control-flow obfuscation. `--vm-harden` adds
  opaque-predicate dead branches, drawn per build so they are polymorphic.

The one thing these cannot do is stop an offline decode. A post-build obfuscator
seals a static file at build time, so its key must travel in that file for the
page to open it; there is no server in the decode path to withhold a nonce. A
reader who runs the file, in a browser or a headless one, has the key and the
decoder by definition. Gating the decode on a browser API only moves the bar
from `node file.js` to a stubbed global or a headless browser, and the check is
in the file for the reader to delete, so estrogen does not ship it as a defense:
that would sell secrecy it does not have. Protecting the decision a client
reaches, the anti-bot verdict in the reviewed build, needs that decision to run
server-side or in attested code the server checks, which is an application
choice above estrogen, not a transform estrogen can apply.

The mechanism is a port of abulxt's shield VM
(`~/src/abulxt/main/src/server/shield/`). The shield is TypeScript on acorn,
shipped as a Vite plugin. estrogen is one Rust binary on OXC. So the port is the
compiler (AST to bytecode) rewritten in Rust against OXC, emitting the exact
program shape the shield runtime runs, plus the runtime's execution core
vendored into the repo.

## The choice: port the compiler, reuse the runtime

The brief named two options.

- (a) Port the compiler (AST to bytecode) to Rust against OXC's AST, and ship
  the shield's `runtime-template.js` as the runtime, with the Rust side emitting
  the exact bytecode and constant-pool format the runtime executes.
- (b) Something else.

This pass takes (a), with one deliberate change to the outer layer. The reasons:

- The bytecode and the runtime are two halves of one contract. The runtime
  already exists, is tested against native `eval` in the shield's own corpus, and
  is plain JavaScript with no Node built-ins, so it runs unchanged in a browser.
  Rewriting it in Rust would mean reimplementing and re-proving a 977-line
  interpreter for no gain. Porting only the compiler keeps the proven half.
- The program shape is small and stable: a layout, a constant pool, a function
  list, and the main index, where a function carries its code and, only when set,
  a name, the async/arrow/generator flags, and a parameter count. `layout` is the
  per-build opcode byte assignment. Rust emits that JSON directly, with the
  single-character keys described under "The format estrogen emits".
- The opcode semantics live in the runtime's handler table. estrogen's compiler
  emits bytecode the runtime already knows how to run, so the runtime defines
  correctness and the Rust side is checked against it by running real programs
  (see "The proof").

The one change from the shield is the outer encryption layer. The shield wraps
the serialized program in XChaCha20-Poly1305 from `@noble/ciphers`. estrogen wraps
it in its own ChaCha20 pool instead (`format.rs`, the same decoder the literal
pass already ships and the same decoder the symmetry test already covers). The
reasons:

- estrogen already has a tested, symmetric ChaCha20 encoder and emitted JS
  decoder. Reusing it adds no dependency and no second cipher to audit.
- The Poly1305 tag is not a security boundary here. The key ships in the file, so
  authentication only tells a reader that they edited the bytecode, which they
  can see anyway. estrogen drops it and keeps the cost-raising part.
- The decoder runs in the browser with `atob`, `Uint8Array` and `TextDecoder`,
  which the literal pool already relies on, so there is nothing new to load.

The result reuses the shield runtime's execution core verbatim (the dispatch
loop, the slot scope model, and every opcode handler body estrogen emits), and
swaps only the decrypt wrapper. The vendored runtime is
`crates/estrogen-core/src/vm/runtime.js`.

## The format estrogen emits

A program is the shield's `ShieldProgram`, minus the module descriptor the slice
does not emit yet. The keys are single characters and a default field is left
out, to keep the encrypted payload small: `l`=layout, `k`=consts, `f`=functions,
`m`=mainIndex (omitted when 0); a function is `c`=code, `n`=name, `a`=isAsync,
`r`=isArrow, `g`=isGenerator, `p`=numParams, `s`=isSloppy, each omitted when false,
null, or 0. Error labels are the source text V8 prints in a TypeError ("a.b(...)
is not a function"). A function's optional `e` string has one entry per site
opcode in code order (`SITE_OPS` in `program.rs`: the calls and constructs,
`GET_ITERATOR`, `GET_ASYNC_ITERATOR`, `YIELD_STAR`, `ARR_SPREAD` and
`SUPER_CALL_APPLY`), each a varint of 5-bit digits, one character per digit,
with trailing zero entries cut. An entry is 0 for a site whose label the
runtime derives from the bytecode, 1 for the typed fallback ("number 1 is not
a function"), and otherwise 2 plus a stored label's index in the program-level
`L` array times 2, plus 1 when a message tail follows as its own varint (0 "is
not a function", 1 "is not a constructor", 2 to 7 the iterator forms, 8 a lone
spread argument). `L` holds each stored label once, most used first. The
entries carry no code offsets: the runtime maps them to offsets by walking the
function's code on its first error, and reads them only when one of those
instructions throws, to word the TypeError as V8 does.

Most call and construct sites store no label. At build time `derive.rs` walks
back from each site over the code that pushed the callee and prints it the way
V8's `CallPrinter` does: a global or property key from the constant pool,
`this`, `null`, a quoted string or a number constant, `[]` and array literals,
`(...)` for a nested call, and `(intermediate value)` for a construct or a
function or class literal. When the result equals the label the compiler
rendered from the source, the site's entry is 0 and the runtime's
`makeDeriver` runs the same walk when the site throws. Both walks read each
opcode's stack effect from one `EFFECTS` string in `runtime.js`. A slot read
prints its binding's name from the program-level `N` string: per function,
separated by `|`, per block scope in `ENTER_SCOPE` order (0 is the function
scope), separated by `;`, the named slots separated by `,`, where a number
skips that many slots. A binding that a function declaration, or a function or
class stored straight into it, initializes takes that function's or class's
name and needs no entry. `N` holds only names that a derived label prints, so
with callable names dropped a hidden binding name never ships, and a site
whose label would need one takes the typed fallback. A site the walk cannot
follow, such as an object or regular expression literal callee, a binary
expression, or a conditional, keeps its stored label.

Object
destructuring adds one opcode, `REQUIRE_OBJECT`, whose operand is a label
constant times 4 plus a form. It checks the value before the first property is
read, so `const {} = null` and `({ ...r } = null)` throw, and throw before a
computed key runs. `s` marks a sloppy-mode function, whose plain
call binds `this` to the
global object; a module, a `"use strict"` function, and every class body are strict,
so they omit `s`.
The unused version tag is gone. The runtime defaults every omitted field, so a
plain sync function with no name and no parameters is just `{ "c": "…" }` rather
than the seven-key form, which saves about seventy bytes per function. `c` is not
a JSON number array: it is a base64 string of the opcode bytes and operands
encoded as unsigned LEB128 varints. Every code value is non-negative, so the
encoding is exact, and it drops the comma and the digits a number array pays per
value. The runtime decodes `c` to a number array once when the program loads, so
the dispatch loop still reads numbers.

The `n` name and the class descriptor name are dropped unless the chunk observes
a callable name. A function's name and a class's name only reach the program for
reflection: `fn.name`, a `"name"` string, `.constructor`, or `new.target`. When
`compile_program` walks the chunk and finds none of these (`names_observable`),
it sets `keep_names` false, `add_function` nulls every `FunctionDef.name`, and the
class descriptor name becomes `""`. So a chunk that never reads a name ships a
program with no `n` key and no class name, and decrypting the program still turns
up no original identifier, not even the one an exported or top-level function used
to carry. When the chunk does read a name, the names stay and `fn.name` keeps its
value, so reflection still agrees with native semantics. This mirrors the mangle
pass's `reads_callable_names`, with `.constructor` added because the VM also drops
the class descriptor name.

```
{
  "l": 3221897405,
  "k": [ … ],
  "f": [ { "c": "DAUi…" }, { "c": "…", "n": "name", "p": 2, "a": 1 } ]
}
```

- `l` is the layout: just the hashed seed, one number. estrogen used to ship the
  whole byte assignment as an `ops` map, one `"byte": [stableIndex, arity]` entry
  for every opcode (all of `OP_NAMES`, about 1.8 KB), inside the encrypted
  program. Now it ships only the hashed seed, and the runtime rebuilds the exact
  byte assignment with the same `mulberry32` PRNG and Fisher-Yates shuffle the
  compiler uses in `vm/layout.rs` (a bit-for-bit port of the shield's
  `buildLayout`); the seed is pre-hashed with FNV-1a so the runtime skips the
  string. Each opcode's arity comes from a static bit string in the runtime, one
  bit per stable index in `OP_NAMES` order, which a `vm/layout.rs` test checks
  against `vm/opcodes.rs`. The shuffle over `OP_NAMES` order is the stable index
  space; the runtime looks a handler up by that index, so the byte assignment is
  data, not textual renaming, and it differs per build. Unused bytes are trap
  slots, and no opcode name is serialized.
- `consts` is the constant pool. A string, a finite number, and a BigInt are the
  values the slice interns. NaN, the infinities, and negative zero use the
  shield's tagged form (`{ "$": "n", "v": "NaN" }` and so on), which the runtime's
  `decodeConst` reverses, because JSON cannot carry them.
- `code` (the `c` field) is the flat opcode array: an opcode byte, then its one
  inline operand when it takes one (a const index, a packed slot address
  `depth << 16 | index`, a jump target as an absolute code index, or an argument
  count). Jump targets are patched to absolute indices after the body is emitted.
  It ships as the base64 LEB128 string described above, which the runtime unpacks
  to this number array on load.
- The main function ends by setting the completion value on the last top-level
  expression statement (`SET_COMPLETION`) and then `HALT`, which returns that
  value. This matches the shield, and it matches native `eval` of the same
  source, which is what the test compares against.

estrogen serializes this to JSON, wraps the JSON in a one-entry ChaCha20 pool, and
emits a chunk shaped like:

```
/* generated by https://estro.help */
const <helper> = (function () { …runtime execution core… return createRuntime; })();
var <pool> = (function () { …ChaCha20 decoder… })();
<helper>(JSON.parse(<pool>(0)))();
```

`<helper>` and `<pool>` are both short generated names in the `$XXXX` shape,
drawn from the file's key material by `FileKeys::decoder_name`. The runtime IIFE
evaluates to the factory; calling it with the decoded program returns the entry
function, which the trailing `()` runs. The old build bound the runtime to the
literal name `__estrogen_vm` and called `.createRuntime(...).run()`; both are
gone, so the chunk carries no readable name for the helper, the factory, or the
entry call.

No string constant and no bytecode ship in the clear: they are inside the
encrypted pool. Every local binding name is gone, because locals compile to slot
indices. So a VM chunk carries no plaintext from the canary list, which the
obfuscator's output scan checks the same way it checks every other chunk. The
encrypted pool is base64-like text, so a short canary can appear in it by
chance; the scan does not count a canary under 8 bytes found inside a long
base64 run (see `--canary` in CLI.md).

### Compressing a large program

The encrypted pool entry is incompressible to a web server's transport gzip, so
a large program otherwise pays its full base64 size on the wire. For a program
over 1024 bytes, `emit_chunk` compresses the JSON with a small LZSS codec
(`vm/compress.rs`) before the pool encrypts it, and the chunk decompresses after
it decrypts. The codec is a 4096-byte window, matches of 3 to 18 bytes, and one
flag bit per token for a literal byte or a two-byte back reference, after a
leading unsigned LEB128 length. The pool carries the compressed bytes raw, not
re-encoded to text, through a bytes-returning decoder (`Pool::emit_decoder_bytes`
and `PoolBuilder::push_bytes`), and the chunk's program argument becomes
`JSON.parse(<td>.decode(<d>(<pool>(0))))`, where `<d>` is the emitted
decompressor and `<td>` a `TextDecoder`.

A second stage can shrink the program further: a canonical Huffman pass over the
LZSS bytes (`huffman_pack`). Its layout is the byte count as unsigned LEB128, 256
bytes of per-symbol code lengths, then the codes packed most significant bit
first; a code is capped at 24 bits, and a rarer skew that would need a longer one
makes the pass decline. The Huffman chunk's program argument gains the extra
decoder, `JSON.parse(<td>.decode(<d>(<h>(<pool>(0)))))`, where `<h>` reverses the
Huffman pass to the LZSS bytes and `<d>` reverses those to the JSON.

The decision is per chunk and automatic. `emit_chunk` costs three schemes by
their final base64 plus the exact bytes each adds to the chunk: the plain pooled
string, LZSS (one decoder), and LZSS then Huffman (two decoders, fewer data
bytes). It takes the smallest, so a chunk ships only the decoders its scheme
uses, and one below the 1024-byte floor or that no scheme shrinks is
byte-identical to the uncompressed form with no decoder. On the real 197 KB
ruffle program LZSS alone drops the chunk from 296 KB to 129 KB (a 56% cut), and
the Huffman pass takes it to about 120 KB (a 60% cut). A full DEFLATE-style entropy code over
the match tokens with a larger window would approach gzip's ratio but needs a
much larger decoder, so it is left as a later option.

The runtime execution core ships mangled and minified. `vm/runtime.js` is the
maintainable source, with comments and Prettier formatting (tabs, single quotes).
`vm/mod.rs` `mangle_minify` parses it with OXC, renames every binding in it with
`oxc_mangler` (the runtime is a closed IIFE, so every name is internal and safe
to rename), and prints it with `oxc_codegen` in minify mode, then strips the one
expression statement's trailing semicolon so the result is a bare expression.
Reprinting the AST is the one place the VM pass does it; it is allowed because
the runtime is estrogen's own embedded asset, not a user chunk, so renaming and
reformatting it changes nothing a consumer depends on. The shipped runtime is one
line of short names, with no comments, no opcode names, and nothing that spells
`estrogen`, `createRuntime`, `ARITY`, or any handler name.

The runtime is also tree-shaken per chunk. `runtime.js` defines a handler for
every opcode, but a chunk dispatches only the opcodes its bytecode references, so
each unused `HANDLERS[...]` assignment is weight in a prefix every VM chunk
inlines. `Program::into_chunk_parts` returns the program JSON and the set of names
the chunk reaches: every opcode its code dispatches (`used_opcode_names` walks each
function's code and maps each per-build byte back to its stable opcode through the
layout), and the features in `program.rs` `FEATURES`, which name the parts a
program reaches through what it holds rather than through one opcode:

| Feature           | Added when                             | Keeps                                    |
| ----------------- | -------------------------------------- | ---------------------------------------- |
| `GENERATOR`       | a function is a generator              | the generator driver, its prototypes     |
| `ASYNC_FUNCTION`  | a function, arrow or the main is async | the async driver and prototype           |
| `ASYNC_GENERATOR` | a function is an async generator       | its driver, `awaitValue`, its prototypes |
| `SITES`           | a function ships an `e` string         | the site entry decoder, `SITE_OPS`       |
| `DERIVE`          | a site leaves its label to the walk    | `makeDeriver` and `EFFECTS`              |
| `CLASSIC`         | the chunk is a classic script          | the accessor table and its global paths  |
| `IMPORTS`         | the module imports bindings            | the read-only import overlay             |
| `EXPORTS`         | the module exports names               | the export slot table                    |

Each tagged constant kind `decodeConst` reads has one more, `CONST_N`,
`CONST_RE`, `CONST_BI`, `CONST_KEYS`, `CONST_UTF16` and `CONST_TPL`, added when
the pool holds a constant with that tag, including a cooked string inside a
template. A driver goes with the function kind, not with an opcode, so an async function
with no `await` and a generator that never yields still get theirs. `compile_chunk`
adds `CLASSIC`, `IMPORTS` and `EXPORTS` under the same conditions the wrapper
passes `env`, `imports` and `exports`.

`prune_handlers` removes the assignment for every opcode not in the set from the
runtime source before `mangle_minify`. This is safe because the dispatch table
fills a byte only when its handler is defined
(`if (handler) handlers[byte] = handler`), so a removed handler leaves a trap
slot, and a trap byte never appears in a code this program runs. Any other part
that only some chunks reach follows a `// Pruned with <names>` line and is
removed when the set holds none of the names. A name joined with `+`, as in
`SEQ+JMP_IF_FALSE`, counts only when every part is in the set. A marker can sit
at any depth: it removes the statement or `case` clause after it, which is its
first line, every line indented deeper, and each line back at its depth that
closes a bracket the statement opened. The markers cover the `super` and class
helpers, `buildClass`, the three drivers and the yield* support inside the sync
and async generator drivers (`YIELD_STAR`), the iterator helpers (`openIterator`,
`step`, `asyncFromSync`, `asyncIteratorRecord` and the protocol checks), the
label walk and its cases for `GET_PRIVATE`, `GET_PROP_DYN`, `ARR_EMPTY` and
`ARR_APPEND`, the call and construct error helpers, and each inline case in
`runFrame`, which goes with its opcode, or with both opcodes of a fused pair. A
kept part never names a dropped one: `no_pruned_runtime_reads_a_dropped_helper`
prunes the runtime with no names, with each name alone and with each `+` name's
parts, and asserts the result reads no free name the full runtime does not.
Whether a part is kept only grows with the set, so those sets cover every part's
smallest one. `every_marker_name_is_an_opcode_or_a_feature` catches a misspelled
name, which would prune its part from every chunk.

Before mangling, `inline_opcodes` replaces each `OP_<name>` binding with its
stable index and drops the declaration that counts them out. The mangler would
keep all of those bindings, 1159 bytes in a small chunk, though a chunk reads
only the few its kept code names. The shared runtime gets the same rewrite.

On the website2 classic script `CwGSY61x.js`, 326 bytes of source, the pruned
runtime is 18390 bytes. The parts pruned from it, with the bytes each would add
back: the three drivers 4787, `buildClass` 3388, the iterator helpers 1946, the
inline cases 1651, the opcode declaration 1159, the small error and slot helpers
768, the module wrapper parts 495, the constant tags 492 and the label walk's
cases 298. A chunk with no derived label also drops the label walk, 2855 bytes,
and one with no site entries the decoder, 391 more.

`tests/vm_runtime_pruning.rs` runs one small program per part through the
chunk's own pruned runtime in Node and compares it with the same program run
natively: a generator, an async function with no `await`, an async generator,
`for await`, `yield*`, spread, destructuring, a call that throws with a derived
label, one that throws with a stored label, a class, tagged constants, a classic
script, a module with imports, and a program that uses most of these at once.
Each case also asserts the features it reaches and the ones it does not, so a
case cannot pass by keeping the part it is meant to test away from the pruner.
`a_small_chunk_ships_a_pruned_runtime` asserts a tiny chunk's whole output is
smaller than the full runtime alone and still runs in node.

`embedded_runtime_has_no_comments` proves the embedded runtime has no comments,
is one line with no run of two or more spaces, and still loads in node.
`vm_chunk_runtime_is_mangled_and_names_free` compiles a VM chunk and asserts its
runtime line holds none of the `OP_NAMES` opcode names and none of the readable
runtime identifiers, and that the chunk is compact (the opcode-name scan runs
against the runtime line, not the whole chunk, because the encrypted program
ships as base64 and a random blob can hold a short opcode substring by chance).
The corpus test runs the whole program suite through the mangled, minified,
numeric-dispatch runtime in node and compares to native `eval`.

## Where it sits in the pass architecture

estrogen's other passes edit the source bytes and splice (`edit.rs`): a pass returns
an `EditSet` of byte-range edits, and the obfuscator applies them without
reprinting the AST. The VM does not fit that model, because it replaces the whole
chunk with a runtime and a program. It is wired at the one point where a chunk's
transform is chosen, `Obfuscator::obfuscate_file_in` in `obfuscator.rs`, not as a
`Pass` implementation:

- For a non-vendor JS chunk, the obfuscator calls `try_vm`, which calls
  `vm::try_compile_chunk`.
- On success, the whole-chunk replacement is represented as one edit,
  `Edit::replace(0, source.len(), replacement)`, so it flows through the same
  apply, re-parse, and canary-scan path as every other transform. The emitted
  chunk is re-parsed (`ensure_js_reparses`) and scanned for canaries before it is
  written, so a VM bug fails closed like any other.
- On decline, the obfuscator falls back to the literal-pool pass
  (`LiteralsPass`), which is the former default. The `mangle` pass runs inside
  `LiteralsPass` as before.

The app-vs-vendor split is unchanged. A vendor-glob JS file still takes the
proxy-name path (`collect_proxy_edits`); only a non-vendor app chunk is offered
to the VM. HTML and SVG still take the markup pass. So the VM composes with the
existing classification rather than changing it.

A VM chunk is a full replacement, so the bundler `sourceMappingURL` strip and the
private source map do not apply to it (the replacement carries neither, and a
strip edit would overlap the whole-file replacement). The obfuscator skips both
for a VM chunk.

## How it composes with the literal and name passes

For an app chunk, the VM is the first choice and the literal-pool plus name
passes are the fallback, chunk by chunk. The VM either compiles a whole chunk or
declines it; it never compiles half a chunk. So a chunk is transformed by exactly
one path:

- The VM path, when every construct in the chunk is in the subset. The chunk
  becomes encrypted bytecode. The literal and name passes do not run on it,
  because the VM already removes the plaintext (strings into the encrypted pool,
  names into slots).
- The literal-pool plus name path, when any construct is outside the subset. The
  chunk is protected exactly as before this pass existed.

This mirrors the shield's `@no-vm` fallback: a chunk the VM cannot compile
degrades to the other protection instead of breaking.

## Default-on wiring

The VM is on by default.

- Library: `Options.vm` is a `bool` that defaults to `true` (`options.rs`). A
  config file sets it under `[options]` as `vm = false` to turn it off.
- CLI: `--no-vm` sets `options.vm = false` (`estrogen-cli/src/cli.rs`). With no
  flag, the VM is on.
- npm and the plugins call the same library `Options`, so they inherit the
  default. No plugin change is needed to turn the VM on, and a consumer that
  wants the old behavior passes `vm: false` (the plugins map this the same way
  they map `check` and the rest).

Turning the VM off never changes whether an app chunk is protected, only which
transform it takes. With the VM off, every app chunk takes the literal-pool plus
name path, which is what estrogen did before this pass.

## Source map interop

A worker session is adding V3 source-map emission from the edit list. The VM
output is not an edit list over the original source: it is a replacement whose
bytes do not correspond line-by-line to the input. So the mapping story for a VM
chunk is explicit and simple: a VM chunk has no source map.

- estrogen already writes no map next to the served build by default, and it
  strips any bundler `sourceMappingURL`. A VM chunk keeps that default: it ships
  no map and no map comment.
- The private debug map behind `--sourcemap <dir>` is built from the edit list,
  which a VM chunk does not have, so the obfuscator does not write a private map
  for a VM chunk. The map still covers every chunk that took the literal, proxy,
  or markup path, because those are edit-list transforms.
- This is not a regression against the default, which ships no map either way.
  The one honest limitation is that a developer who wants a private debug map for
  a specific chunk does not get one while that chunk is VM-compiled. Turning the
  VM off for a debugging build restores the edit-list map for that chunk.

A later version could emit a coarse map (every VM chunk byte maps to the chunk's
first line) so a stack trace still names the file. That is not built yet, and the
doc does not claim it.

## What runs today, and what falls back

The compiler handles a sound subset. Everything else declines, and the chunk
falls back. The subset:

- A module body of expression statements, `let`/`const` declarations with plain
  identifier bindings, and function declarations (hoisted and callable before
  their textual position, so recursion works). Static imports and reexports can
  stay native in the emitted ES module while its executable statements run in
  the VM. Imported values are read through live getters. Global reads and
  writes go to `globalThis`, and imports whose names shadow the runtime's free
  builtins take the fallback.
- Functions: declarations, anonymous function expressions, and arrow functions
  with an expression or a block body, each synchronous or `async`. Plain
  identifier parameters, `return`, recursion, nested functions, and lexical
  closure capture. A name resolves to a packed `(depth, index)` slot that walks
  the runtime scope chain, which spans the closure boundary because a closure's
  base scope points at the defining frame's scope. `this` is the call-site
  receiver for a plain function and the defining `this` for an arrow.
- Async and `await`: an `async` function or arrow runs on the runtime's promise
  driver. It executes until it returns or hits `await`, suspends there, and
  resumes when the awaited value settles, pushing the resolved value back or
  routing a rejection through the frame's `catch` handlers. A module body with a
  top-level `await` compiles its main to the same driver, so the chunk evaluates
  to a promise. `AWAIT` and `AWAIT_TOP` carry the suspend; the driver and the
  synchronous loop share one handler stack.
- Classes: a constructor, plain methods, static methods, async and generator
  methods (instance or static), instance or static
  fields, and `static { ... }` blocks. An async or generator method drives
  through the same promise and generator machinery a standalone function uses, so
  it returns a promise or an iterator. `BUILD_CLASS` creates the methods and
  binds the class, then runs the static fields and static blocks in source
  order, each with the class as `this`. A class binding resolves to a slot like
  any other name.
- Derived classes: `extends` wires the instance and static prototype chains, and
  BUILD_CLASS pops the superclass value the compiler pushes before it. `super(...)`
  in a constructor constructs the superclass with the active `new.target` through
  `Reflect.construct` and binds the result as `this`, which starts uninitialized
  so using `this` before `super()` throws. `super.prop` and `super.method()` read
  and call through the prototype of the method's home object with `this` as the
  receiver, and `new.target` loads from the frame. `super.prop = v` compiles
  to SUPER_BASE, which checks that `this` is bound before the right side runs,
  then SUPER_SET, which reads the home object's prototype at the write (as V8
  does) and sets the property with `this` as the receiver. A failed write
  throws in strict code and is silent in sloppy code. The class prototype stays
  non-writable. A derived class's instance fields initialize right after
  `super()` binds `this`: the constructor frame carries the field initializers
  and `SUPER_CALL` runs them on the new receiver, and an implicit derived
  constructor runs them on the `Reflect.construct` result.
- Class checks follow V8, checked against native Node in
  `crates/estrogen-core/tests/vm_class_param_parity.rs`. BUILD_CLASS checks
  the heritage after every computed key and before any static element, the
  order V8 uses, and reads its `prototype` once. A value that is not a
  constructor or `null` throws "Class extends value X is not a constructor or
  null", where X is a function's source text, an object's `#<Ctor>` or
  `[object Tag]`, or the primitive. A `prototype` that is not an object or
  `null` throws "Class extends value does not have valid prototype property
  X". `new` of a class that extends `null` throws "Super constructor null of
  C is not a constructor" from its default constructor and from `super()`,
  naming the class or arrow that runs the call, or "of anonymous class".
  `super(...)` runs V8's search for a non-default constructor: it skips each
  default derived constructor of a VM class with no instance field or private
  method, and when the chain ends at a VM default base constructor it builds
  the instance without evaluating a final spread argument. SUPER_FIND does
  the search before the spread and jumps past it. V8 drops the skip once its
  array iterator protector breaks; the runtime drops it for good once
  `Array.prototype[Symbol.iterator]` or `%ArrayIteratorPrototype%.next` holds
  a different function. `super()` in an arrow inside the constructor binds
  the constructor's `this` and runs its field initializers, and a second
  `super()` throws after it constructs, as in V8.
- Class names in messages follow V8 while names are kept. A brand check
  names the class by its own binding: "Receiver must be an instance of class
  C", or "Receiver must be class C" for a static member. A class named only by
  its context, such as `const C = class {}`, prints "anonymous" for an
  instance member and "." for a static one, as V8 does. When `keep_names` is
  false the descriptor name is `""`, so a brand check prints the unnamed form,
  "Super constructor null of C" becomes "of anonymous class", and a `#<C>` in
  a heritage message becomes `[object Object]`.
- Every other `super` reference follows V8's order, checked against native
  Node in `crates/estrogen-core/tests/vm_super_class_parity.rs`. `this` is
  checked first, so a reference before `super()` throws V8's ReferenceError
  without evaluating its key. `super[k]` and `super[k](...)` push the home
  (SUPER_BASE), evaluate the key, and SUPER_GET_DYN converts it to a property
  key, then reads the home object's prototype. `super[k] = v` evaluates the
  key, then the right side, and SUPER_SET_DYN (SUPER_SET_DYN_SLOPPY in sloppy
  code) converts the key and reads the prototype at the write. A compound,
  logical or update form (`super.x += 1`, `super[k] ??= v`, `super.x++`) reads
  the prototype once for the get and again for the put, and converts a
  computed key at both, as V8 does; the raw key waits in a temp. A
  destructuring target (`[super.x] = a`, `({ a: super[k] } = o)`, a rest
  element) checks `this` and evaluates its key before the iterator step or
  property read that produces its value; a `for (super.x of ...)` head does
  both after each `next`. `delete super.x` and `delete super[k]` compile to
  DELETE_SUPER, which throws V8's ReferenceError
  `Unsupported reference to 'super'` after a computed key evaluates. It checks
  no `this`, converts no key and reads no property, so it throws that error
  before `super()` too. `super.m?.()`, `super[k]?.x` and a tagged template
  on a `super` member keep `this` as the receiver. A read of a null prototype
  throws "Cannot read properties of null", a write "Cannot set properties of
  null". A failed strict write throws V8's text for the cause: a read-only
  property ("of object '#<C>'"), a getter-only accessor (naming its holder),
  a non-extensible receiver, or a receiver's own accessor. A static field's
  initializer looks up `super` through the class, an instance field's
  through the prototype.
- Object literal `super`: a method, getter or setter that uses `super` is made
  by MAKE_METHOD, which sets its home object to the literal under
  construction, as V8 sets [[HomeObject]]. The operand is the function index
  times 2, plus 1 when a computed key sits above the literal on the stack.
  `super` reads the literal's current prototype at each access, so
  `__proto__: base` and a later `Object.setPrototypeOf` both work, and a
  borrowed method keeps the literal as its home. A literal with such a method
  takes the general path, not OBJ_LITERAL. `{ __proto__() {} }` defines an
  own property and does not set the prototype.
- Class accessors: a `get` or `set`, instance or static, installs a merged
  accessor descriptor (`enumerable` false, `configurable` true) on the prototype
  or the class. A plain method still installs a value property.
- Private members (`#x`): each private name is one per-class `WeakMap`, keyed by
  the instance, or by the class object for a static member, not a string
  property, so it never shows in `Object.keys` or `JSON`. `BUILD_CLASS` creates
  the maps and threads the private env through every class frame and nested
  closure, so `this.#x` resolves inside a method or a closure it returns. The env
  entry carries a `kind`: a field reads and writes the map; a method stores the
  shared function (a write throws, matching the spec); an accessor runs its
  get/set, with a getter-only or setter-only member throwing on the missing half.
  `GET_PRIVATE`, `SET_PRIVATE`, and `HAS_PRIVATE` read, write, and brand-check
  (`#x in obj`), throwing a `TypeError` on a receiver whose class did not declare
  the name. Private methods and accessors are branded onto an instance (or the
  class, for a static one) before the field initializers run, so a field
  initializer may call `this.#m()`. A private field holding a function keeps its
  receiver when called as `this.#x()`. Fields support compound, logical, and
  update assignment (`this.#x += 1`, `&&=`, `++`).
- Control flow: `if`/`else`, `while`, `do`/`while`, C-style `for`, `for`/`of`,
  `for`/`in`, `switch`, `try`/`catch`/`finally`, `throw`, and `break`/`continue`,
  both unlabeled and to a label on an enclosing loop, `switch`, or block. A
  `finally` runs on normal completion, a `throw`, and a `return` that leaves the
  try, with its completion record replayed by `END_FINALLY`; a `return` in the
  `finally` overrides the pending one. A `for`/`of` iterator is a handler on the
  runtime handler stack, so a `return` that leaves a `try`/`finally` while the
  iterator is open runs the finally and closes the iterator in handler-stack
  order (a finally inside the loop first, one outside it after). A lexical
  block pushes a runtime scope (`ENTER_SCOPE`/`EXIT_SCOPE`); a block with no
  lexical declaration is elided. A `break` or `continue` that jumps out of blocks
  emits the `EXIT_SCOPE`s it skips, so the scope chain is at the depth its
  landing site expects. A `switch` holds its discriminant in a temp slot, not on
  the operand stack, so a jump out of it never leaves a stray value.
- Abrupt completions: every `break`, `continue` and `return`, labeled or not,
  compiles. A jump that crosses only catch handlers pops them and jumps. Any
  other jump runs `ABRUPT_JUMP`, which unwinds the runtime handler stack in
  order down to the target loop: a catch is dropped, a `for`/`of` iterator is
  closed, and a finally runs with the jump as its pending completion before
  `END_FINALLY` resumes the unwind. Inner finallys and iterators therefore run
  before outer ones, and a `return()` that throws turns the jump into that throw,
  which the outer iterators then see as a throw completion. A `break` out of a
  `for`/`of` closes its iterator last; a `continue` keeps it open. A `break`,
  `continue` or `return` inside a `finally` replaces the pending completion:
  the jump record's `d` field counts the finally bodies it leaves, and their
  records are dropped from the completion stack first. Catch and finally
  handlers also record the completion stack height, so a throw out of a finally
  body drops its record too. A label chain (`a: b: for (...)`) names one loop,
  and a labeled `for await` takes `continue label`.
- Literals: number, string, boolean, null, BigInt, and templates with or without
  substitutions. Template substitutions use a runtime string conversion with
  the string hint, including the correct Symbol error behavior.
- Member access (static `a.b`, computed `a[b]`, and optional chains), calls and
  method calls, spread arguments, and `new`.
- Unary operators (`-`, `+`, `!`, `~`, `typeof`, `void`), every plain binary
  operator (arithmetic, comparison, equality, bitwise, shift, `in`,
  `instanceof`), the logical operators (`&&`, `||`, `??`) with short-circuit
  jumps, and the conditional operator.
- Assignment: plain and compound (`+=` and friends) and logical (`&&=`, `||=`,
  `??=`) to an identifier, and plain `=` to a member. Update (`++`/`--`) on an
  identifier, a member, a private field or a `super` member runs `TO_NUMERIC`
  and then `INC` or `DEC`, which step the value in its own type: a BigInt
  stays a BigInt, a postfix update yields the converted old value, and a
  Symbol throws V8's TypeError.
- Array and object literals with plain elements, array holes, spread elements
  and properties, and static object keys. A numeric or BigInt literal key in an
  object literal, a class or a pattern is its `ToString` property name: `1.5`,
  `1e21` as `1e+21`, `1e-7`, `0x10` as `16`, `2n` as `2`. Sequence
  expressions.
- A call or tagged template through a parenthesized optional chain,
  `(a?.b)()` and `(a?.b)` followed by a template, keeps `a` as `this`; a short
  circuit calls `undefined` and throws V8's TypeError.
- `for (let ...)` with a closure in its head, test, update or body: the loop
  follows CreatePerIterationEnvironment. After the head and before each update
  the bindings are read, the loop scope is replaced by a new one and the values
  are written into the same slots, so a head closure sees the first
  environment, a test or body closure its own iteration's, and an update
  closure the next iteration's. A loop without a closure keeps one scope, and a
  `const` head is never copied.
- `using` and `await using` in a block, a function body, a module top level, a
  `for` head (disposed once when the loop exits), and a `for`/`of` or
  `for await` head (disposed each iteration, before the next step or the
  iterator close). A scope with a `using` holds a hidden resource list and runs
  its statements inside a finally region. `USING_ADD` is AddDisposableResource:
  it reads `Symbol.dispose`, or for `await using` `Symbol.asyncDispose` with
  the `Symbol.dispose` fallback, when the declaration runs, and throws V8's
  messages (``An object is expected with `using` declarations``,
  `Symbol(Symbol.dispose) is not a function`). `DISPOSE` is DisposeResources:
  it disposes in reverse order, folds each error into a `SuppressedError` with
  V8's message, and stops at each await the spec takes (an async disposal, and
  the extra `Await(undefined)` for a null `await using` or before a sync
  disposal that follows one), so the microtask order matches. The scope's own
  completion, a throw, `return`, `break` or `continue`, runs it first. A write
  to the binding throws `Assignment to using variable.`.
- Sloppy block-level functions (Annex B.3.3). A function declared in a block, a
  case clause, an `if` branch (`if (x) function f() {}`) or under a label is
  hoisted into that scope; in sloppy code, when a `var` of its name would not
  be an early error, the function or script also gets that `var`, and
  evaluating the declaration copies the block binding to it. A parameter or an
  enclosing `let`, `const`, `class`, loop head or destructured catch parameter
  of the same name blocks the copy, as in V8; a simple catch parameter and an
  enclosing block's function of the same name do not. In a classic script the
  `var` is a global the wrapper declares with a block function it never runs,
  so the engine runs the same checks. A function declaration in a switch case
  compiles in strict code too.
- Function-local `var` with declaration hoisting through nested blocks, loops
  and switch cases. Module-root `var` only when a native import or export
  declaration proves ES module semantics.
- A read or write of a `let`, `const` or `class` binding in its temporal
  dead zone throws V8's "Cannot access 'x' before initialization". The name
  costs bytes, so the compiler ships it only for a cell a read can reach
  uninitialized: it tracks each lexical cell from its DECLARE_SLOT to its
  INIT_SLOT, and the first LOAD_SLOT, STORE_SLOT or TYPEOF_SLOT in between,
  in the same function or a closure compiled in between, adds the name's
  constant index plus 1, times 2^18, to the DECLARE_SLOT operand. A switch
  resets every cell of its block at each case, and a class binding is in its
  TDZ only for the heritage and computed keys. Any other cell keeps the
  unnamed message, "Cannot access a lexical binding before initialization".
  When `keep_names` is false, a binding the chunk declares as a function or
  class keeps the unnamed message too, so the name stays out of the program.
- Parameters and the arguments object: default parameters (evaluated only when
  the argument is `undefined`), rest parameters bound to a real array, and
  `Function.length` counting the leading plain parameters. From the first
  parameter with an expression on, each later parameter that an expression
  reads starts in its TDZ, so `function f(a = b, b) {}` throws "Cannot access
  'b' before initialization" in a function, arrow, method or destructured
  parameter, and a closure in a default reads the later parameter once it
  binds. With parameter expressions, a body `var` or function that shares a
  parameter's name lives in its own scope that starts from the parameter's
  value, so a closure in a default keeps reading the parameter
  (FunctionDeclarationInstantiation step 28). A sloppy function with only
  plain parameters gets a mapped `arguments` object from MAP_ARGUMENTS, where
  each passed index reads and writes its parameter; a list of more than 8
  parameters, a duplicate name, or a body function declaration over a
  parameter declines. Every other non-arrow function reads an unmapped
  `arguments` object; an arrow inherits the enclosing function's. A generator
  or async generator binds its parameters at the call: its prologue ends with
  a YIELD the driver runs to when it makes the generator object, so a default
  that throws throws from the call. Named function expressions bind their
  own name to the function inside the body, so recursion works and the name does
  not leak out.
- Destructuring, as a `let`/`const`/`var` binding, an assignment target, a
  function parameter, or a `for`/`of` or `for`/`in` head: object patterns
  (renaming, defaults, computed keys, and `...rest`) and array patterns (holes,
  defaults, nesting, and `...rest`). Array patterns walk the iterator protocol,
  so a string, Set, or Map destructures like the engine does. A destructuring
  leaf can be a nested pattern or, for an assignment, an identifier or a member.
  An array pattern closes its iterator as IteratorClose does. GET_ITERATOR's
  record carries the spec's `[[Done]]` flag: a step sets it while `next`,
  `done` and `value` run and clears it once they succeed, so an iterator that
  finished or threw is not stepped again and not closed. An elision steps
  with ITER_SKIP, which reads no `value`. The pattern runs under an iterator
  handler (`DUP`, `PUSH_ITERATOR`), so a throw from a target, a default, a
  nested pattern or an object pattern's null check, and a generator
  `return()` at a `yield` in a default, close the iterator, and a close error
  never replaces the pending throw. ITER_CLOSE ends the pattern: it pops the
  handler and record and closes an unfinished iterator, and there a failing
  `return` getter, call or primitive result throws (V8's message for the
  last is `Iterator result 1 is not an object`). A member target of a
  destructuring assignment (`[o.p.x] = it`, `({ a: o[k] } = v)`, a rest
  element) evaluates its object and raw key before the step or property read,
  and converts the key at the store, as V8 does; an object pattern's computed
  key converts before that target evaluates.
  The `...rest` of an object with a computed key before it builds its
  excluded-key set at runtime. A destructured parameter without a default counts
  toward `Function.length`; a rest parameter can itself be a pattern.
- A `for`/`of` or `for`/`in` head that is an existing assignment target rather
  than a fresh binding: a member (`for (obj.k of it)`), an outer variable
  (`for (x of it)`), or a destructuring pattern over existing targets
  (`for ([a, b] of pairs)`). Each iteration stores the yielded value into that
  place, so no new binding is made. The loop's iterator handler is pushed
  before the head binds, so a head whose setter, reference or pattern throws
  closes the loop's iterator, as it does in a `for await` head.
- Generators: a `function*` declaration or expression runs on the runtime's
  generator driver. Calling it returns a generator object; `next(v)` runs the
  body to the next `yield` or the end, `yield` suspends with its value and
  resumes with the value `next` was given, and spread, `for`/`of`, and manual
  `next`/`return` all consume it (a `for`/`of` break calls the generator's
  `return`). `yield*` delegates to another iterator, forwarding its values and
  return. It reads the delegate's `next` once and hands each result that is
  not done to the consumer as the same object, reading no `value`, as a sync
  generator does. A delegate with no `throw` is closed through GetMethod with
  the object check, then the yield* throws
  `The iterator does not provide a 'throw' method.`. A non-iterable operand,
  a method that is not callable, a result that is not an object and a
  throwing `done` getter all throw at the yield*, inside the body, where a
  `catch` around it takes them. The body may use `try`, `for`/`of`, or `for`/`in`, including with a
  `yield` inside: the frame persists across the yield, so its handler stack
  survives intact. A consumer `return()` at a suspension runs the pending
  `finally` (which may itself yield, or `break` and override the return) and
  closes an open for-of iterator through the handler unwind before the
  generator completes, and a `throw()` routes to a catch or finally. An
  iterator close that throws becomes a throw at that point, so a catch further
  out in the body can take it. A `return()` forwarded to a `yield*` delegate
  that finishes also runs the outer frame's finallys. In an async generator a
  `return()` request awaits its value at the yield first (a rejection throws
  there), and `return expr` awaits `expr` before any finally runs, as native
  async generators do.
- Async generators: an `async function*` runs on the runtime's async-generator
  driver. Calling it returns an async iterator whose `next`/`throw`/`return`
  return promises of `{ value, done }`, queued so they settle in order. The body
  may both `await` and `yield`; an awaited rejection propagates out of the
  pending `next`. Every await in the driver is one `Promise.resolve` and one
  reaction, the ticks the spec's Await takes, and a request queued behind a
  `yield`, a finished body, or a return before the start settles in the same
  microtask the spec settles it in, so settlements interleave with other
  microtasks as a native async generator's do. A `try`, `for`/`of`, `for`/`in`
  or `for await` whose handler is live across an `await` or `yield` compiles,
  and so do async generator methods in object literals and classes.
- `for await (x of obj)` compiles in an async function, in an async
  generator, and at a module top level, which makes the module main async the
  way a top-level `await` does. It lowers to a `try`/`catch`/`finally` around
  a loop whose finally awaits the iterator's `return()` on an abrupt exit, so
  the async close rides the finally the async driver already drives. The head
  can be a `let`, `const` or `var` binding or pattern
  (`for await (const [a, b] of x)`), or an existing target: a name, a member
  (`for await (o.p of x)`) or a destructuring pattern over targets.
  `GET_ASYNC_ITERATOR` pushes an iterator record that reads `next` once, as
  GetIterator does, checks each result is an object (V8's message is
  `Iterator result 3 is not an object`), and reads `return` through GetMethod
  at close time. A
  failed `next`, `done` or `value` read leaves the iterator open, and a failed
  close never replaces a pending throw. A sync iterable is wrapped as
  async-from-sync per %AsyncFromSyncIteratorPrototype%: each value is
  awaited, a rejected value closes the sync iterator, and a missing `return`
  or `throw` behaves as the spec says.
- `yield*` in an async generator runs the spec's loop in the driver, with no
  native helper generator: `next`, `throw` and `return` forward to the
  delegate (the `next` method read once), each result is awaited and checked,
  and a value is yielded without the extra await a plain `yield` adds. A
  delegate with no `throw` is closed and the yield* throws
  `The iterator does not provide a 'throw' method.`; one with no `return`
  awaits the return value and returns. A return request awaits its value at
  the yield* first. V8 passes the reason of a rejected return value to the
  delegate's `next`, not its `throw`, and the driver does the same.

Falls back (declines, so the literal and name passes run instead):

- A decorated class. Node 24 rejects decorators, so there is no native
  behavior to match. A computed method, field, getter, or setter
  key compiles, each key expression evaluated and converted to a property key
  (TO_PROPERTY_KEY) in source order into the array BUILD_CLASS_DYN reads; the runtime installs an accessor under the evaluated key,
  including a symbol key, whose `get <key>`/`set <key>` name renders a symbol as
  `[<description>]`. A computed object-literal getter or setter key compiles too.
  A spread in
  `super()` compiles through SUPER_CALL_APPLY, after SUPER_FIND when the spread
  is the last argument, and a spread in a `super.method(...)`
  call through CALL_METHOD_APPLY, and an anonymous class expression
  compiles, taking its name from an identifier assignment, a declarator, or a
  static object-property key, and the empty string in a bare position, the way a
  function does. Named evaluation sees through parentheses. A default value
  (`const { a = class {} } = o`, `[b = () => {}] = []`,
  `function f(c = function () {}) {}`) names an anonymous function, arrow or
  class after the identifier it initializes. An anonymous class under a
  computed object key
  (`{ [k]: class {} }`) gets a `nk` flag in its descriptor: BUILD_CLASS reads
  the converted key under the class operands and names the class after its
  methods are defined and before its static fields and blocks run, so it
  replaces a static `name` method, as V8 does. A computed class field
  (`[k] = class {}`, `[k] = () => {}`) passes the key to its initializer as
  the first argument, which names the value the same way. Sync and async
  generator methods with a handler across a suspension compile. Native
  static imports and reexports work. Local `export const` declarations
  (including destructuring), an `export { a as b }` list, `export default`, and
  declaration-form `export function`/`export class` compile through the hybrid
  wrapper. Module-root bindings get private names. A shorthand import becomes
  `import { publicName as privateName }`; a local export uses a fresh wrapper
  local and `export { privateName as publicName }`. The encrypted program maps
  each public export to its slot, so the public name is spelled once, in the
  native export statement. A canary matching that public name still fails:
  changing it without changing every importer would break the module interface.
  Named default classes keep a separate immutable inner class-name binding,
  while the outer module binding stays mutable. Imported bindings remain live.
  A `let` export reassigned after an importer reads it reflects only that final
  value, since the full live-binding loader for local exports is not ported.
- Direct `eval`, which would need the VM's bindings, and `with`.
- In a classic script, a declaration named `eval` or `arguments` that the
  wrapper's helpers read, and with top-level renaming on, a declaration named
  `undefined`, `NaN` or `Infinity`.

## Function identity

A VM closure is a native function that drives the interpreter. Its `name` and
`length` match the source, a computed key names it through SET_FUNCTION_NAME, and
an async, generator or async generator closure inherits from the realm's own
AsyncFunction, GeneratorFunction or AsyncGeneratorFunction prototype, read once
when the runtime starts. So `(async function(){}).constructor` is AsyncFunction,
which bare-mux uses to build its transport loader, `instanceof` holds, and
`Object.prototype.toString` gives the native tag.
`crates/estrogen-core/tests/vm_function_kind_parity.rs` checks this in Node.

Only a plain function and a class are constructors. A concise method, a getter
or setter, and an async function are wrapped in a concise method of the
runtime, so each has no `prototype` and `new` throws the engine's TypeError. A
generator or async generator is not a constructor either, but has its own
`prototype` (writable, not enumerable, not configurable) that inherits from the
realm's `%GeneratorPrototype%` or `%AsyncGeneratorPrototype%`, and each
generator object it returns inherits from that `prototype` as read at the call,
or from the intrinsic when it is not an object. The generator object defines
its `next`, `throw` and `return` rather than assigning them, so a frozen
`%GeneratorPrototype%`, as under SES, does not break it. The test
`function_kinds_construct_and_carry_prototypes_like_native` in
`crates/estrogen-core/tests/vm_node.rs` checks every kind against Node.

Its source text is the text of a built-in. The runtime keeps a WeakMap from
each VM closure, class and method to `function name() { [native code] }`, built
from the name the closure has when it is made, and replaces
`Function.prototype.toString` with a method that answers from that map and
passes every other function to the toString it replaced. The hook reports itself
as `function toString() { [native code] }`, has no `prototype`, and throws the
engine's own TypeError, with a `<anonymous>` frame, when `this` is not a
function. `crates/estrogen-core/tests/vm_function_tostring.rs` checks this in
Node.

One table serves the whole tab. A runtime that starts calls its realm's
toString, then each parent's, with a fixed probe argument; a hook from an
earlier copy answers with its table, and the new copy registers its closures
there and asks that copy to hook its realm. With no earlier copy, the runtime
owns the table and hooks every same-origin realm it can reach, so each realm
gets one hook however many VM chunks and frames the page has:

- **Frames at insertion.** `appendChild`, `insertBefore`, `replaceChild`,
  `append`, `prepend`, `before`, `after`, `replaceWith`, `replaceChildren`,
  `insertAdjacentElement`, `insertAdjacentHTML`, the `innerHTML`, `outerHTML`
  and `document.body` setters, `setHTMLUnsafe`, `setHTML`, `document.write`,
  `writeln`, `open`, `execCommand` and `Range.insertNode` and
  `surroundContents` walk the frame tree from `top` after the native runs, so
  `window[0]` is hooked by the time the call returns. The walk indexes
  cross-origin frames too, since one can hold a same-origin frame.
- **Parser-inserted frames.** A MutationObserver on each document walks the
  tree at the microtask checkpoint the parser runs before the next script.
- **Navigated frames.** A capture `load` listener on each document walks the
  tree when a frame, `srcdoc` or `<object>` finishes loading. A load event
  stops at the document, so the listener is there, and a write or open adds it
  again after `document.open` drops it. A realm keeps its global when Chrome
  reuses an initial about:blank window for a same-origin page, but the document
  is new, so each document gets its own observer and listener.
- **Windows a getter hands out.** `contentWindow`, `contentDocument` and
  `getSVGDocument` on iframe, frame, object and embed, `Document.defaultView`,
  `MessageEvent.source`, `UIEvent.view`, `parent`, `opener`, `open` and
  Document Picture-in-Picture hook the window they return. Popups and the
  opener join the walk.
- **Other tables.** A function from another realm whose toString is not this
  one, such as a frame hooked by a separate copy, is passed to that realm's own
  toString, one hop at most.

Each wrapper takes the `name` (`get contentWindow`, `set innerHTML`), `length`
and text of the member it replaces, has no `prototype`, and belongs to the
member's realm, so a native reads as `[native code]` through any realm's
toString and a member a page script replaced before the realm was hooked still
reads as that script's function. When the wrapped call throws, the wrapper's two
frames are cut from the stack wherever they sit above the caller's frames, so a
native's error starts at the caller and a script getter's error keeps its own
frames, as they would without the wrapper.

A realm is keyed by its `Function.prototype`, read from the prototype of its
unforgeable `top` getter, since a page can replace `window.Function`; UV does in
every proxied frame. A cross-origin window, which has a null prototype here, is
left alone. `npm run test:vm-tostring` checks 17 realm paths in Chrome against a
native build: parser, `document.write`, `appendChild`, `append`, `innerHTML`,
`insertAdjacentHTML`, `contentDocument`, `<object>`, `srcdoc`, navigated,
nested, popup, a frame running its own chunk read from the page and the
reverse, a UV-style frame that replaces `window.Function` and answers toString
for its own wrappers, a host page with no chunk, and a page whose script
replaced natives before the chunk loaded. It also compares 64 replaced natives
and the stacks of errors they throw.

Two reads stay open. `top` cannot be replaced, so the walk covers it instead.
A same-origin frame that navigates to a page with no VM chunk gets a new realm
that is hooked at its `load` event or the next insertion or getter, whichever
comes first. Between its first script and that point, code that reaches it by
index sees the engine's toString. A page with a chunk of its own joins at once.

Stacks still show the VM itself. A function the VM runs appears in a stack as
the interpreter's frames, not the source function's, so an error raised under VM
code, including a wrapped native called from a VM-compiled proxy hook, lists
those frames up to `Error.stackTraceLimit`. In abstract's STomp frame,
`injectDocument.js` is a VM chunk, and the 10-frame limit fills with its
interpreter frames before the page's callers, where the native build shows the
callers.

### Functions turned into strings

Some code rebuilds a function from its text in another frame or worker, which
`[native code]` cannot do. Fracital's Scramjet controller writes
`getInjectScripts.toString()` and its codec's `encode.toString()` and
`decode.toString()` into a `data:` script for each proxied frame, and abstract's
`scramjet.all.js` and `scramjet.bundle.js` rebuild the codec with
``Function(`return ${src}`)``. So before a
chunk compiles, `crates/estrogen-core/src/vm/stringified.rs` scans it for
functions it turns into strings, and with `function_source` on (the default)
each one keeps its original source:

1. A cheap pass collects the names and member keys the chunk stringifies and
   the names and keys functions are bound to. When none of them meet, the scan
   ends there and builds no scope analysis.
2. Otherwise it builds OXC scope analysis and resolves each target: an
   identifier to the binding it reads, `a.k` to property `k` of binding `a`,
   `x.p.k` to property `k` of an object stored under key `p`, and a function
   literal to itself. A key alone never matches, so `t.value.toString()` does
   not keep every `value: function` in a bundle.
3. It records each matched function's source span, keyed by the start of its
   body, which is where the compiler meets the function.

The compiler stores that text as the `t` field of the `FunctionDef`, inside the
encrypted program, and the runtime registers it in the toString table in place
of the `[native code]` text. `crates/estrogen-core/tests/vm_function_source.rs`
runs every form natively and through the VM, requires byte-identical output, and
rebuilds a Scramjet-style codec from the kept text in a fresh `node:vm` context.
A function stringified only through a parameter is out of reach and stays
`[native code]`; `--no-vm-glob` or `no_vm_globs` keeps such a file off the VM.

The kept text is readable through `toString()`, so the CLI lists each function
on stderr, and `function_source = false` (`--no-function-source`) turns the
feature off. `function_source_warning = false`
(`--no-function-source-warning`) hides the list. See [CLI.md](CLI.md).

## Classic scripts

A chunk with no `import`, `export` or `import.meta`, and no `--module-glob`
match, is a classic script. Its top-level `var`, `function`, `let`, `const` and
`class` declarations are page globals that other scripts read by name. The VM
wrapper keeps them native, so the engine itself runs GlobalDeclarationInstantiation
(ECMA-262 16.1.7) for them:

- Each `var` and top-level function is repeated as `var a;` or a stub
  `function f(){}`, in source order. The engine checks for redeclaration before
  any of the script runs, creates the non-configurable global properties in that
  order, and keeps the value of a `var` that already exists. The VM main stores
  each real function over its stub before its first statement, so the function is
  callable from the start of the script.
- Every free name the VM reads or writes goes through an accessor written in the
  wrapper's top-level code: `()=>a`, `$=>a=$`, `()=>typeof a`, and a strict
  setter for strict code. The accessor resolves the name the way the source
  would, so a global `let` from another script wins over a global object
  property, a read in the TDZ throws, a write to a `const` throws, and a sloppy
  write to an undeclared name creates a global. The cost is that each free name
  the chunk uses is spelled in the wrapper, once, inside its own accessors. The
  table is an array, and the encrypted program maps each entry to its name, so
  the name is not repeated as a property key.
- Each `let`, `const` and `class` is a native declaration, `let x=S();`, in the
  order the main initializes them. The main runs in steps: each `S()` runs it up
  to the next binding and returns that binding's value, and a last `S()` runs the
  rest. A throw leaves every later binding in its TDZ for good, as it does in the
  source. A class body sees its own immutable inner binding.
- The runtime, the pool decoder and the accessor table run inside an arrow
  function, so the wrapper adds no global of its own except `S` in a script with
  a global lexical binding. Top-level `this` is the script's `this`.
- A declaration whose name the runtime or the decoder reads, such as `var JSON`,
  `function Object() {}`, `let Promise` or `class Reflect`, still compiles. That
  name is a parameter of the helpers' arrow, passed `this.JSON` and so on before
  any of the script runs, so the helpers keep the builtin. The accessor table
  is built outside that arrow, so the script's code reaches its own binding.
  Such a function's stub is `var Object;`, which keeps the builtin readable,
  and its accessor entry gets a fifth function that defines the property as
  CreateGlobalFunctionBinding does (writable, enumerable, not configurable).
  `DEFINE_GLOBAL_FUNC` stores every top-level function through that entry, or
  through the sloppy write when there is none. `undefined`, `NaN` and
  `Infinity` keep their native declarations, which throw where the source does.
- A sloppy block-level function's global `var` (Annex B.3.2.2) is declared with
  `if(0){function f(){}}` after the other declarations, so the engine creates
  the property, `undefined`, in the order it would for the source. The VM
  writes it when the declaration evaluates.

A chunk of unknown kind that awaits at its top level can only be a module, so
it compiles as one: its top-level declarations are module bindings and its code
is strict. In a module a write to a name no environment binds throws a
ReferenceError, as a read does.

`crates/estrogen-core/tests/vm_classic_global_parity.rs` runs sequences of
scripts in one Node global, natively and as VM chunks (all VM, and two
interleavings of VM and native), in both a `node:vm` context and the process's
own global, and compares every thrown error, value, `typeof`, descriptor,
`delete` result and the order of the new global properties.

### Free names in a module

A module reaches a name it does not declare or import through the global
environment: first its declarative record, which holds every classic script's
top-level `let`, `const` and `class`, then the global object. Only code that
runs in that environment can see the declarative record, so a property lookup
on `globalThis` misses those bindings.

A module chunk compiles a free name's read to `LOAD_MODULE_GLOBAL` and its
write to `STORE_MODULE_GLOBAL`. Each looks the name up on the global object
first, as the runtime always did. Only on a miss, where the old lookup threw a
ReferenceError, the runtime writes a native accessor for the name with an
indirect eval of `()=>a` or `"use strict";$=>a=$`, which runs as global code,
keeps it by the name's constant index, and uses it for that name from then on.
The accessor resolves the name on every call: it reads and writes a global
`let`, a read or write in the TDZ throws V8's ReferenceError, a write to a
`const` or `class` binding throws "Assignment to constant variable.", and a
name no environment binds throws "a is not defined", as before. An imported
binding is resolved before the global environment, as before, and a write to
one throws "Assignment to constant variable.", V8's message.

Eval runs only where the old code threw. A module that worked before, whose
free names are all global object properties, makes no eval call, so a page
under a CSP without `'unsafe-eval'`, or an MV3 extension page, gets no refused
eval and no violation report from it. That rule leaves two cases as they were,
both unmatched against native:

- `typeof` of a name the global object does not hold is `"undefined"`, with no
  eval, so `typeof x` of a global `let x` (or a `const` or `class`) is
  `"undefined"`, also in its TDZ, where native throws, and also after a read of
  `x` found the binding. Feature checks such as `typeof process` miss on most
  pages; an eval there would bring the CSP report back.
- A lexical binding that shadows a global object property of the same name,
  such as `let name` against `window.name`, is a hit on the global object, so
  the module reads and writes the property, not the binding.

The names stay in the encrypted program. They appear only in the strings
passed to `eval` at run time, never in the chunk; the alternative, writing the
accessors into the module wrapper as the classic shell does, would spell every
global the module touches (`fetch`, `localStorage`, `document`) in plain text.

`eval` is read off the global object once, when the runtime loads. If it
throws (a CSP without `'unsafe-eval'`, a Trusted Types policy, a realm with
`codeGeneration: { strings: false }`) or returns something other than a
function, the runtime stops calling it for good and throws the old
ReferenceError on every miss. A classic script does not use these opcodes, and
its runtime prunes the eval helper.

`crates/estrogen-core/tests/vm_global_lexical_parity.rs` runs sequences of
classic scripts and modules in one Node global (the process's own and a
`node:vm` context), natively and with the marked steps as VM chunks, and
compares every step's outcome and every recorded value: reads, writes,
compound and destructuring writes, `const` and `class` writes, TDZ reads and
writes, calls, a VM classic script's lexical bindings read by native code, a
native module, a VM module and a second VM classic script, an import that
shadows a global lexical, and the names `$` and `_`. The two unmatched cases
are scenarios too, asserted to give the old result. Other tests block eval two
ways (a context that refuses code generation and a replaced `globalThis.eval`)
and check the fallback, and replace `globalThis.eval` with a counter to check
that a module with only global object hits and `typeof` misses never calls it.

## The proof

`crates/estrogen-core/tests/vm_node.rs` compiles a corpus of supported sources to
VM programs in Rust, then runs each program through the vendored runtime in
`node` and compares the result to native `eval` of the same source. A mismatch
fails the test. The corpus covers the expression subset (literals, slot locals,
globals, member access, calls and method calls, `new`, every operator group,
arrays, objects, sequences, and a no-substitution template); functions and
closures (recursion with factorial, a closure counter, an arrow capturing an
outer variable, a higher-order map and reduce, nested functions, a method call
reading `this`, and postfix update); and control flow (if/else, while, do/while,
a C-style for summing an array, break, continue, switch with break, default, and
fall-through, and nested loops with inner break/continue and a block-scoped
local, which proves jump backpatching and scope unwinding). A second test asserts
that each out-of-subset construct declines, such as direct `eval`, so the
fallback classification is checked too. A third test proves
the embedded runtime has no comments, is one minified line, and still loads in
node. A fourth compiles a function chunk whose string value, local name, and
function name are all canaries and asserts none survives in the clear. A fifth,
`vm_chunk_runtime_is_mangled_and_names_free`, asserts the shipped runtime line
holds none of the `OP_NAMES` opcode names and none of the readable runtime
identifiers (`estrogen`, `__estrogen_vm`, `ARITY`, `createRuntime`, the handler
helper names). If `node` is not on PATH the running tests print a SKIP rather than
passing without verifying.

The Node corpus now also covers optional chains, spread argument calls, array
holes, object spreads, template substitutions, and function-local `var`
hoisting. Additional tests execute native ES modules with imported live bindings
and reexports, comparing the VM replacement against the original module.
Free global writes, global accessor receivers, and imported builtin shadowing
have regression checks. The raw `compile_module_json` test helper still declines
module syntax because it has no native wrapper.

At the obfuscator level, `obfuscator.rs` and `api.rs` tests assert that a
compilable chunk becomes a VM chunk, that unsupported local export declarations
take the literal fallback, and that a VM chunk whose string
value and binding name are both on the canary list leaks neither (the string is
encrypted, the name is a slot), so the build does not fail closed on it. They key
on `JSON.parse(` as the VM-chunk marker, since the mangled runtime no longer
ships a `createRuntime` or `.run()` token to key on.

## Remaining work to full default-on coverage

Functions, closures, `async`/`await`, non-derived classes, `try`/`catch`,
`try`/`finally`, `for`/`of`, `for`/`in`, labeled jumps, the arguments object,
named function expressions, default and rest parameters, destructuring, and
generators now compile (see the subset above). Reaching the point where the VM
compiles a real app bundle, the way the shield's 25-of-25 integration proof
does, is still a large amount of further work. In rough dependency order:

1. Generators are done: handlers across `yield` and `await`, `yield*` in sync
   and async generators, and `for await` with any head now compile.
   `crates/estrogen-core/tests/vm_async_generator_parity.rs` compares 163
   async generator and `for await` cases with native Node, microtask order
   included.
2. Control flow is done. Abrupt completions across finally blocks and
   iterators compile, with native parity in
   `crates/estrogen-core/tests/vm_abrupt_completion_parity.rs`, and
   `crates/estrogen-core/tests/vm_statement_parity.rs` compares 142 cases of
   `for (let ...)` closures, `using` and `await using` (microtask order
   included), BigInt updates, object keys, tagged templates, `yield`, Annex B
   block functions, classic globals named like the wrapper's builtins, and
   top-level await declarations with native Node.
3. ES modules and the loader: static imports and native reexports have a hybrid
   wrapper now, and local export declarations, `export { a as b }` lists, and
   `export default` re-export their final values through it. The full
   live-binding loader (the module descriptor `imports`, `exports`, `reexports`,
   `deps`, `exportSlots`, the module ops, and the shield `loader-template.js`)
   still needs a port. A real Vite graph also has
   third-party code with unsupported syntax, so the main estro.help editor
   bundle still uses literal-pool fallback.
4. The class surface is done. `delete super.x`, private members
   (fields, methods, accessors, static members, `#x in obj`), computed method,
   field, getter, and setter keys, `async` and
   generator methods, a spread in `super()`, an anonymous class expression
   under any key or default, computed `super` members, compound and
   destructuring writes through `super`, and `super` in object literal
   methods now compile. The common derived
   case (`extends`, `super(...)`, `super.method()`/`super.prop`, `new.target`,
   instance fields, getters and setters, the prototype chain) compiles.
5. The soundness fixpoint the shield computes (no native chunk may import a VM
   chunk), the emit-time guard against a chunk naming a renamed sibling file, and
   the per-chunk integrity hash and anti-tamper checks (P7), which estrogen does
   not emit yet.
6. The rest of the expression surface: direct `eval` and `with`.
   Until those land, the default-on VM protects the chunks it can compile and falls
   back for the rest, and the canary scan and re-parse keep every chunk safe either
   way.

## Shared runtime (`--shared-runtime`)

A VM chunk inlines its own runtime, pruned to the opcodes it uses but still the
bulk of a small chunk: a one-line `export const a = 1 + 2;` compiles to 13876
bytes, almost all runtime. A directory of many VM chunks repeats it many times.

`--shared-runtime` (the `shared_runtime` option, off by default) emits the full
runtime once as a module at the dist root, exporting the factory as `V`. Its
name is the 64-bit FNV-1a hash of its bytes, so every chunk of a build imports
one file, and a release that changes the runtime changes the name: a cache that
keeps the file indefinitely never pairs an old runtime with new bytecode. Each eligible chunk drops its inline `const <vm> = <runtime>`
and instead does `import { V as <vm> } from "<relative>/<hashed>.js"`. The module
graph loads the shared file first, and the runtime reads each program's layout
from its own `l` field, so one runtime runs chunks of every per-build layout.

Only a chunk that already has `import` or `export` syntax is eligible, because it
is already loaded as a module; a classic-script chunk cannot import, so it keeps
the inline runtime. The per-file ChaCha pool and its decoder stay per chunk,
since the key is per file; only the runtime is shared. The shared file is written
after the walk (so it is never itself obfuscated) and carries the marker, so a
re-run skips it. It applies to the directory walk, not a single in-memory chunk,
and a build with one VM chunk gains nothing, so it is opt-in. On website2's
client bundle (45 VM chunks) it cut the total JavaScript by 452 KB, 28.8%.

## estro.help build coverage

`web/src/scripts/site-runtime.js` has the live footer clock and service worker
registration. Astro emits it as a separate hashed JavaScript asset through
`?url`, with `assetsInlineLimit: 0`. The estrogen build integration compiles
that file into VM bytecode. `web/scripts/verify-vm.mjs` fails the Astro build
if the output is missing its VM marker, and compares the VM result against the
source in Node at seven clock ages, with missing DOM nodes and service worker
registration covered too.

The main editor bundle still uses the literal-pool fallback. The bundled
CodeMirror and file utilities include top-level `var`, `try` statements,
`for..of`, classes, and other unsupported syntax. The separate site runtime
proves that an actual browser loads VM bytecode, but does not claim every
JavaScript asset on the site is VM compiled.
