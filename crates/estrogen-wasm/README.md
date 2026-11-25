# @sysce/estrogen-wasm

The estrogen obfuscator compiled to WebAssembly, for running the pass in a
browser. It takes one JavaScript source string and returns an obfuscated copy
plus the number of edits.

estrogen raises the cost of reading a build. It is not secrecy. The decoder key
ships in the returned source, so the output runs back to the input in any JS
engine, devtools included. Do not treat the output as secret.

## Install

```sh
npm install @sysce/estrogen-wasm
```

This is an ESM package built for the `web` target. Call `init()` once before
the first `obfuscate`, so the wasm module loads.

## Use

```js
import init, { obfuscate, version } from '@sysce/estrogen-wasm';

await init();

const { code, edits } = JSON.parse(
	obfuscate("const x = 'hi';", /* optional seed */ undefined),
);

console.log(version()); // the engine version, e.g. "0.5.8"
console.log(edits); // number of byte-range edits
console.log(code); // the obfuscated source
```

`obfuscate(source, seed, vm, topLevel, header)` returns a JSON string, so parse
it. `code` is the obfuscated source and `edits` counts the byte-range changes,
including local renames and generated code. `vm` reports whether the result is a
VM chunk; `vmDeclined` gives the fallback reason when the VM was on but declined
the source. It throws on a JavaScript parse error; keep your previous output.

The last four arguments are optional. `vm` and `header` default to true;
`topLevel` defaults to false. Set `vm` to false to use the literal pool, and
`header` to false to omit the generated comment. `topLevel` also renames a
classic script's top-level names in the VM shell.

A seed makes the output deterministic: the same source and seed give
byte-identical output. Pass `undefined` or an empty string to draw fresh keys
from the browser's crypto on each call.

## License

ISC. Author: David Reed.
