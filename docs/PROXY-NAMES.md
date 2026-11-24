# Proxy name rename

The `[proxy]` table renames the names of a web proxy runtime (Scramjet, STomp,
epoxy, libcurl and the rest) in a built site. Each name gets a same-length
substitute drawn from a per-build key, so a build reads `Gdosx` where the source
said `Stomp`, and the next build reads different letters. A string that cannot
be renamed ships encrypted instead. The engine follows Fracital's
`scripts/obfuscate-build.mjs` (`mapProxyText`, `mapProxyMarkup`,
`mapWasmBytes`, `mapStoreName`) and is tested against it.

## Where the rename applies

`scope` picks the files.

| `scope`              | Renamed                                                                                                                                                                             |
| -------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `"vendor"` (default) | The files the `vendor` globs select: their JS (renamed in place, not compiled to the VM), the markup of their pages, and their `.wasm` files. This is the reference script's split. |
| `"build"`            | Every file in the run, with the same map.                                                                                                                                           |

In the vendor scope an app chunk is not renamed. When an app chunk reads a name
the runtime defines (a page global such as `StompController`, an export such as
`epoxyInfo`), the two disagree and the page breaks. The build scope fixes that:

- A script that does not take the proxy path is renamed first and then compiled
  to the VM (or to the literal pool). Its identifiers, strings, templates,
  regular expressions, import and export names, and embedded wasm all take the
  same substitute, so the VM's constant pool, the native global shell of a
  classic script, and the `import` and `export` statements around a VM module
  agree with every other file.
- Every page and SVG gets the markup rename outside its scripts, after the
  markup pass, and each inline script is renamed before the literal pool hides
  it.
- Every `.css` stylesheet gets the same rename over the text that ships (the
  minified text when it shrank), so a class or a custom property a renamed
  script sets, such as `.stomp-panel` or `--stomp-accent`, still matches. A
  `url()` naming a proxy-named file fails with that file, below.
- Every `.wasm` module gets its import and export names, its `name` section and
  its data renamed at the same length, so it still links against its renamed
  JS glue.
- `vendor` defaults to no globs, so every script goes through the VM. List globs
  to keep a hot-path file on the proxy path instead.

A name renamed in one file is renamed in all of them, or the run fails naming the
file. In the build scope these fail:

- A file whose own path carries a proxy name. estrogen renames references to a
  file, not the file, so the renamed reference would 404. A site that serves
  its proxy at a fixed path, such as `/scripts/stomp/`, lists the path in
  `keep` (`keep = ["scripts/stomp/"]`): the path and every reference to it keep
  their letters, and the names inside the files are still renamed.
- A JSON file or another text file that carries a proxy name. The scripts that
  read it are renamed and it is not. A file no renamed script reads a name from,
  such as a license notice, goes in `keep_files` and ships as it is.

## Fields

`scope`, `keep`, `keep_keys`, `keep_files` and `wasm_names` were added in 0.5.5,
along with `names = []` turning the rename off. 0.5.4 has the vendor scope only.

`scope`
: `"vendor"` or `"build"`. The default is `"vendor"`.

`names`
: Regular expression fragments for the proxy names, joined into one
case-insensitive alternation. The default is Fracital's list, from `scramjet` to
`__uv`. `names = []` turns the rename off: nothing is renamed, no file takes the
proxy path, and every script goes through the VM or the literal pool, in either
scope.

`vendor`
: Globs, relative to the dist root, for the JS files that take the proxy path.
The default is `["**/vendor/**", "**/sw.js"]` in the vendor scope and `[]` in
the build scope.

`keep`
: Text that keeps its letters wherever it appears. A proxy name inside a kept
span is not renamed; the rest of the string around it still is. A JS string
that holds a kept span ships encrypted. Use it for text a server outside the
build checks, and for storage keys a browser already holds. The default is `[]`,
and with it every mapping is the reference script's.

`keep_keys`
: Whole JS tokens that keep their letters: an object key, a member name, a
binding or a reference, a label, a private name, or a whole string or template
quasi spelled exactly as the entry, with case. The same letters inside a longer
token are still renamed. With `keep_keys = ["wisp"]`, `{ wisp: url }`,
`opts.wisp`, `const { wisp } = opts` and `"wisp"` stay, and `offlineWithWisp`,
`OFFLINE_WISP` and `"the wisp server"` are renamed. A wasm import or export name
spelled exactly as an entry keeps it too. Use it for an option key that a caller
outside the build passes to a renamed module. The default is `[]`.

`keep_files`
: Globs, relative to the dist root, for text files the build scope leaves as
they are: JSON, plain text or another type the rename does not rewrite, that
carries a proxy name no renamed script reads. A license notice that credits
the Wisp authors, or a v86 `fs.json` that lists a guest file named
`g-wispch.ads`, is one: `keep_files = ["**/LICENSE*", "v86/fs.json"]`. The
canary scan still runs over these files. A file's own path is not covered; keep
a proxy-named path with `keep`. The default is `[]`.

`wasm_names`
: Tokens renamed only where nothing outside a wasm module reads them: inside
wasm-bindgen glue names (`__wbg_get_epoxyclientoptions_wisp_v2`), in the module
and in its JS glue alike, and anywhere in the module's data, `name` section and
other custom sections (its error text and debug names). The module's own import
and export names are renamed only inside `__wbg_` names. Use it for a name an
app also passes as an option key, such as `wisp` in `{ wisp: url }`, which
cannot be one of `names`. It leaves the token in every other place, so a longer
name such as `directWispURL` keeps it; `keep_keys` renames those. The default
is `["wisp"]`, the relay name rule of Fracital's script (`RELAY_NAME_RE_G`,
since Fracital 7be9e2c): `{ wisp: url }` and a plain export `wisp_frame` keep
`wisp`, and `__wbg_get_epoxyclientoptions_wisp_v2` and a data string
`wisp gone` get the same substitute in the wasm and in its JS glue. Matching
ignores case and the substitute keeps the case of each letter, so `Wisp` and
`WISP` in a data string are renamed too. `wasm_names = []` turns it off. Markup
outside scripts is not touched by it. Changed in 0.5.8: through 0.5.7 the
default was `[]`, and an embedded base64 module took the text rule only.

`store_names` and `store_tokens`
: The IndexedDB and Cache Storage names that take a fixed substitute
(`stompCookies` becomes `gdosxCookies` in every build), so a browser keeps what
it stored across deploys. A store opened under a proxy name that is neither
listed nor kept fails the build.

`shared_names` and `shared_strings`
: App-shared globals and string values that stay real. The default names
Scramjet's `$scramjet` and `$scramjetController`.

## Text the rename must not change

The substitute changes every build. That is right for names the build defines
and reads itself, and wrong for anything that outlives a build or that a
server outside it checks:

- A relay host or a protocol name. `wisp-v2` is the WebTransport protocol a Wisp
  relay accepts; renamed, the relay refuses the session.
- `localStorage` and `sessionStorage` keys. Renamed, every deploy loses the
  saved settings. Keep the key prefix (`stomp-demo:`).
- IndexedDB and cache names. List them in `store_names` for a fixed substitute,
  or keep them to keep the name they already have.
- An option name a caller outside the build passes. The renamed module reads the
  renamed key. List the key in `keep_keys`.
- A URL path a server routes. With `wisp` in `names`, the string `"/wisp/"` is
  renamed and the request misses the relay's route. List `/wisp/` in `keep`.

## Example

SystemYA sends every script through the VM and renames STomp, epoxy, libcurl
and Wisp. With `wisp` in `names` alone, the renamed epoxy glue reads
`opts.<substitute>`, so a page outside the build that calls
`new Controller({ transport: { module, options: [{ wisp }] } })` never hands the
relay URL over, and the service worker answers 500. `keep_keys = ["wisp"]` keeps
that key and renames `wisp` inside every longer name:

```toml
[proxy]
scope = "build"
names = ["stomp", "epoxy", "libcurl", "wisp"]
keep_keys = ["wisp"]
keep = [
	"wisp-v2",
	"holywisp.fracit.al",
	"stomp-demo:",
	"stomp-filters:",
	"stomp:debug-transport",
]
store_names = [
	"stompCookies",
	"stompStorage",
	"stompConfig",
	"stompServiceWorkers",
	"stompClientOrigins",
	"stompClientHints",
	"stompMediaLoads",
	"stompDeviceIds",
	"stompPermissions",
	"stompDeviceGrants",
	"stompPasskeys",
	"stomp-wisp-carrier",
	"stomp-http-cache",
	"stomp-rewrite-cache",
	"stomp-adblock",
	"stomp-document-bundles",
	"stomp-demo-themes",
	"stomp-ech",
]

[proxy.store_tokens]
stomp = "gdosx"
wisp = "qhzv"
```

On SystemYA's 144 served files this leaves 48 of 48 scripts in the VM, and its
leak gate finds none of its 572 canaries once the runtime folders under
`/vendor/` take a new name each build. Its STomp smoke test opens a page through
an outside `{ wisp }` caller and through the browser UI.
