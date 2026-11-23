# Text cloak and live injector

estrogen has two independent, opt-in ways to cloak frontend content. The text
cloak encrypts individual strings using the `#eckey` wire format used by
website2 and Fracital. The live injector adds a keyboard-controlled frontend
overlay to a built HTML page. Neither feature is a permission check. The
decryption key and overlay files are available to the browser.

Both features belong to `@sysce/estrogen`. No extra estrogen package is needed.

## Text cloak

The browser entry is `@sysce/estrogen/cloak`. Import it once in a client bundle
to register the `<holy-text>` and `<holy-link>` custom elements. The server entry
is `@sysce/estrogen/cloak/server`. The server helpers work in Node 18 and later
and in edge runtimes. They use the same 48-byte `base64(iv || key)` format as
the existing `#eckey` implementation.

```ts
import {
	cloakKeyMarkup,
	cloakLink,
	cloakText,
	createEncryptionSession,
} from '@sysce/estrogen/cloak/server';

const session = createEncryptionSession(); // One session per response.
const page = [
	cloakKeyMarkup(session),
	cloakText('Private title', session),
	cloakLink('/private', 'Open page', session),
].join('');
```

Render `page` into the HTML response, then load a browser bundle that imports
`@sysce/estrogen/cloak`. The title and link label ship as dashes and AES-CBC
ciphertext. The URL ships only as ciphertext. In the browser, the custom
elements decrypt them into closed shadow roots. Calls to
`buildEncryptedStringMap` and `cloakStringsMarkup` can publish a string registry
when components refer to known strings instead of explicit ciphertext.

The plaintext-to-ciphertext string registry maps plaintext keys in its shipped
JavaScript, so it does not hide the registry's keys. Use explicit ciphertext
attributes if the plaintext must be absent from the HTML and script source.

Framework entry points:

| Framework | Import                         |
| --------- | ------------------------------ |
| React     | `@sysce/estrogen/cloak/react`  |
| Preact    | `@sysce/estrogen/cloak/preact` |
| Vue 3     | `@sysce/estrogen/cloak/vue`    |
| Svelte 5  | `@sysce/estrogen/cloak/svelte` |
| Solid 1   | `@sysce/estrogen/cloak/solid`  |
| Astro     | `@sysce/estrogen/cloak/astro`  |

Each entry exports `HolyText` and `HolyLink`. React, Preact, Vue and Solid
entries have JavaScript render components. Svelte and Astro entries include
native framework component source. Vanilla JavaScript and htm can use the
registered custom elements directly. Only the framework entry a consumer
imports needs that framework's dependency.

```tsx
import { HolyLink, HolyText } from '@sysce/estrogen/cloak/react';

export function Header() {
	return (
		<HolyLink hrefCipher="BASE64_URL_CIPHERTEXT">
			<HolyText ciphertext="BASE64_LABEL_CIPHERTEXT" />
		</HolyLink>
	);
}
```

Server-rendered pages should create the session before rendering and include
`cloakKeyMarkup(session)`. Never put a real string into the `text` attribute of
an element whose plaintext must be absent from the shipped markup.

### Request-local server helpers

`createRequestCloak()` generates the session and returns `clientKey`,
`encryptText(text)`, `encryptJson(value)`, `session` and `keyMarkup()`. Its async
`encryptText` matches the existing Astro middleware locals type used by
website2, while `encryptJson` encrypts a JSON value with the same key. The
browser exports `holyDecryptJson<T>(ciphertext)` for that payload. Recreate the
context for each HTTP request, not once for a server process.

The Node entry's `createEncryptionSession()` also exposes a Buffer-valued
`clientKey` alias and a Buffer-valued `iv` so existing Fracital helpers using
`node:crypto.createCipheriv` can share a session without converting types.
The edge entry uses `Uint8Array` and a secure random source instead.

```ts
import { createRequestCloak } from '@sysce/estrogen/cloak/server';

const cloak = createRequestCloak();
const titleCipher = await cloak.encryptText('Private title');
const configCipher = await cloak.encryptJson({ homepage: '/start' });
const key = cloak.clientKey;
```

The React entry also exports `HolyDomText`, `HolyRich`, `HolyDynamic`,
`HolyProse`, `HolyInput` and `useHolyAttr`. `HolyText` accepts the older
`encrypted` and `as` props, while `HolyLink` accepts `encryptedHref`,
`encryptedText` and `text`. A client router can pass `onNavigate(url)` to
`HolyLink`: only an unmodified primary click on a relative URL calls it;
Ctrl/Meta/Shift/Alt clicks and external links keep native browser behavior.

`HolyLink` renders a `<holy-link>` custom element by default. For Fracital's
existing anchor-based CSS and native link interaction, use `as="a"` or the
`HolyNativeLink` export. The anchor ships `href="#"` and encrypted `data-eclink`
and reveals the URL during pointer or keyboard interaction. Its `onNavigate`
callback runs only for an unmodified same-site primary click. The native
anchor mode is opt-in to keep the default DOM contract unchanged.

Apps with existing per-page key and string-map globals can keep their names.
Call `setCloakKeyProvider(() => window.EXISTING_KEY)` and
`setCloakStringMapProvider(() => window.EXISTING_STRINGS)` from
`@sysce/estrogen/cloak` before rendering. Providers read the current value on
each lookup, including after client navigation. They do not copy keys or maps
to another global. The normal `#eckey` and estrogen globals continue to work
when no provider is set.

Native React hosts retain the `obfuscated-text`, `holy-prose`, `holy-rich`,
`holy-dynamic` and `holy-ellipsis` class names used in Fracital. They render
dash placeholders even for unregistered text and reveal it after hydration.

```tsx
import { HolyLink, HolyText } from '@sysce/estrogen/cloak/react';

<HolyText as="h2" text="Private title" encrypted={titleCipher} />;
<HolyLink encryptedHref={hrefCipher} onNavigate={navigate}>
	<HolyText ciphertext={labelCipher} />
</HolyLink>;
<HolyLink
	as="a"
	href="/private"
	encryptedHref={hrefCipher}
	onNavigate={navigate}
	text="Open page"
	encryptedText={labelCipher}
/>;
```

For cloaked accessible attributes, `useHolyAttr` and `HolyInput` render dash
placeholders on the server and replace them after client hydration. Until the
client runs, assistive technology sees those placeholders, not the final
labels. This tradeoff must be tested on accessible application controls.

### Astro plain-site branches

`HolyText.astro` and `HolyLink.astro` accept `plain`. A true value renders a
native `span` or `a` with the supplied HTML attributes. A false value renders
the encrypted custom elements. `HolyLink.astro` also accepts `text` and
`labelCiphertext` for labels without a separate nested text component.
When `plain` is omitted, the components read
`Astro.locals.isMainWebsite`, defaulting to false when it is absent.

In a cloaked branch, `text` and `href` are encrypted automatically through
`Astro.locals.encryptText`. The caller may instead supply `ciphertext`,
`hrefCipher` or `labelCiphertext`. If a plaintext prop needs encryption but
neither the request encryptor nor ciphertext is available, the build throws
instead of putting plaintext into the generated HTML.

Set `spanHost` on an Astro component to keep website2's native span structure
instead of rendering `holy-text` or `holy-link`. A cloaked `HolyText` then
renders a `<span data-ectext>` with a dash placeholder. A cloaked `HolyLink`
renders a `<span data-eclink>` and nested spans for text labels. The shared
client module decrypts span text into closed roots, binds link activation and
re-runs after `astro:page-load`. Native span links use Astro's `navigate()` for
ordinary same-site clicks, and retain Ctrl/Meta, middle-click and target
handling. The main website still gets plain spans and anchors even when
`spanHost` is set.

Existing Astro components can keep their server markup and use the public
span client instead of swapping to new Astro components:

```ts
import { setupSpanCloak } from '@sysce/estrogen/cloak/span';
import { navigate } from 'astro:transitions/client';

setupSpanCloak(navigate);
```

The same functions are exported from `@sysce/estrogen/cloak`. The dedicated
`/cloak/span` entry does not register the custom elements, so a site that only
uses native spans does not need the web component code.

```astro
---
import { HolyText, HolyLink } from '@sysce/estrogen/cloak/astro';
const title = 'Private title';
const target = '/private';
const label = 'Open page';
---
<HolyText text={title} class="page-heading" />
<HolyLink href={target} text={label} />
<HolyText spanHost text="Native span heading" class="page-heading" />
<HolyLink spanHost href="/other" text="Native span link" />
```

The example assumes website2's request-local `encryptText` function. The
Astro fixture checks the generated HTML with Node AES-256-CBC and exercises
the custom elements, native span hosts, client navigation and main-site branch
in Chrome. Its `test:astro` command rebuilds the npm package before testing,
so a stale `dist/` directory cannot hide changes to the components.

## Live injector

The injector is off by default. When enabled, estrogen rewrites the output
directory first, copies the selected frontend builds into one served
directory, writes the runtime there, and inserts a loader immediately before the
selected HTML page's first script tag. On a script-free page it inserts the
loader before the closing head or body tag.

The default shortcut is Ctrl+E. An overlay uses a same-origin iframe inside a
closed shadow root. The iframe retains its own application document, script
modules, stylesheets, fonts, document portals and application root. It does
not share the decoy page's CSS. A root URL outside the copied frontend or a
service worker with a fixed scope may still need app-specific routing work.

Use `mount` to cover one decoy region while leaving the surrounding page chrome
visible. Without `mount`, the overlay fills the viewport. For a mounted overlay,
the selected element must have a useful width and height.

Nothing the injector serves names estrogen. The directory is `_` and 8 hex
digits, the runtime is 8 hex digits and `.js`, and the frontends sit at `0/`,
`1/` and so on inside it. The name is a hash of the injector config and the
cloak inputs' absolute paths, so it stays the same from run to run of one
checkout and differs from site to site. `path` sets it instead. The loader is a
plain `<script src="...">`, and a second run that finds it, or the
`data-estrogen-injector` loader of 0.5.5 and earlier, adds no other.

### CLI

```sh
estrogen --cloak-target index.html --cloaks './cloaks/my build' dist
estrogen --cloak-target nested/index.html --cloaks './cloaks/one.html' --cloaks './cloaks/two' --cloak-shortcut Ctrl+Shift+Q dist
estrogen --cloak-target index.html --cloak-mount '#decoy' --cloaks './cloaks/frontend' dist
```

`--cloak-target` names an HTML path **relative to each dist root**.
`--cloaks` accepts an HTML file, a directory with `index.html`, or a collection
directory whose immediate children are HTML files or build directories with
`index.html`. Collection inputs are ordered by filename. You can repeat the
flag. Any cloak flag enables the injector; without at least one frontend,
enabled injection reports an error.

### TOML config

```toml
[injector]
enabled = true
target = 'index.html'
cloaks = ['../cloaks/decoy/dist', '../cloaks/alternate.html']
shortcut = 'Ctrl+E'
mount = '#decoy'
path = 'static/overlay'
api = 'siteOverlay'
```

`path` and `api` are optional; the CLI equivalents are `--cloak-path <dir>` and
`--cloak-api <name>`. Paths inside `cloaks` resolve relative to the TOML config
file. The target
always resolves relative to the built output directory.

### JavaScript config and build plugins

```ts
import { obfuscate } from '@sysce/estrogen';

await obfuscate({
	dirs: 'dist',
	injector: {
		target: 'index.html',
		cloaks: new URL('../cloaks', import.meta.url),
		shortcut: 'Ctrl+E',
		mount: '#decoy',
	},
});
```

`injector` is also accepted by the options passed to the existing esbuild,
Rsbuild, Vite, Rollup and Astro integrations. A JavaScript `URL` must be a
`file:` URL; estrogen converts it to a local path. String paths passed from
JavaScript or the CLI resolve against the process working directory.

### Frontend requirements

Build frontend assets with relative public URLs when possible. For example,
Vite's `base: './'` lets its generated imports and assets resolve inside the
frontend's copy at `<dir>/0/`. estrogen rewrites absolute URLs in static HTML and CSS
that refer to files present in the copied frontend. Dynamically constructed
URLs and server-side routes need a frontend-specific base or deployment route.

The output host must serve the injector directory from the same origin. Content Security
Policy must allow the added script and same-origin frames. The iframe is not
sandboxed; treat the frontend as trusted code belonging to the site. A browser
may reserve some shortcuts before the page receives a keydown event; choose
another shortcut where necessary.

With `api = 'siteOverlay'` (`--cloak-api siteOverlay`), the runtime exposes
`window.siteOverlay` with `show(index)`, `hide()`, `toggle()` and
`select(index)` methods. Without it, the runtime sets no global; 0.5.5 and
earlier always set `window.estrogenInjector`. Indexes start at zero, using the order
of `cloaks` inputs or the sorted contents of a collection folder.

Fracital's decoy fleet uses per-host, digest-derived loader and app paths in
`src/server/cloak-endpoints.ts`. Its plain decoy response must not expose a
real app or common entrypoint. The generic injector is not
a drop-in replacement for Fracital's routing. Keep its existing host-aware
middleware and loader until a replacement is tested against its decoy hosts.

## Verification and follow-up

Run `npm --prefix npm/estrogen run test:cloak` for the ESM/CJS, encryption,
React SSR and adapter compilation tests. Rust injector, CLI and config tests
run with `cargo test -p estrogen-core injector --lib` and
`cargo test -p estrogen-cli`. The source module tests validate HTML insertion,
copy and source-file checking. Browser tests must verify the actual frontend,
keyboard behavior and asset loading before declaring framework-wide overlay
compatibility. The included Chrome smoke test exercises a compiled React app
and a separate module-based frontend with CSS inside the injector overlay;
an additional browser test mounts the Preact, Vue, Solid and Svelte text
components plus Preact, Vue and Solid encrypted links. The Astro static build
fixture (`npm --prefix npm/estrogen run test:astro`) also passes and ships the
sample ciphertext without its server-side plaintext. Its built output passes
another Chrome test for decrypted text and links. Full applications still
require broader framework-specific integration checks.

After building the npm package and Rust CLI, use an existing Chrome DevTools
endpoint to run the browser checks:

```sh
ESTROGEN_CDP=http://127.0.0.1:9357 npm --prefix npm/estrogen run test:browser
```

These checks open and close isolated tabs in the existing browser. They skip
when `ESTROGEN_CDP` is unset; no new browser process is started.
The VM parity browser check also needs the sibling Fracital and powerMouse
build artifacts and checks that their startup behavior matches before and
after obfuscation.

The Fracital and website2 sibling checkouts now have uncommitted source
migrations to these APIs. website2's full Astro build and an SSR ciphertext
roundtrip passed; Fracital's isolated React SSR and server AES tests passed.
Fracital's complete protected build and clean `npm ci` passed with an archive
URL pinned to the same EpoxyTransport Git commit. Its built JS and wasm were
byte-identical to the original Git dependency. See
[migrations](./migrations/README.md) for details.
The separate VM browser check passed for Fracital's `filer.min.js` globals
and powerMouse's `serviceWorker.js` registration and activation. Deeper
browser functionality still needs coverage in the consuming sites.
