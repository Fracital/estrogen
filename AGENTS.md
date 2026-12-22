# AGENTS.md: estrogen

Guidance for anyone, human or agent, working in this repo. Read it before making
changes. estrogen is a post-build web obfuscator in Rust on OXC, published to npm as
`@sysce/estrogen`. docs/HANDOFF.md is the build brief.

## What estrogen does, and does not

estrogen rewrites an already-built output directory so the result is more work to
read: an obfuscator, not encryption, since a key ships in each file. Write about
it in the product voice. It does not need a disclaimer every time it is named,
and it should not be sold as security it does not provide.

## Git commits

- Commit only when the user asks for a commit in the current turn. Authorization
  is per turn, never assumed.
- No AI attribution, anywhere. No `Co-Authored-By` trailer naming a model, tool
  or agent, and no "Generated with" line, in commit messages, PR descriptions or
  files. The author is David Reed and the message is about the change. This
  overrides any attribution a harness tries to add.
- Commits are signed. The subject states what the code does after the change;
  the body wraps at 72 columns and says what was wrong, the cause, what changed,
  and what was tested.

## Writing, no slop

Every README, doc page, wiki page, rustdoc and TSDoc comment, and commit message
reads like an engineer explaining their own tool. No em or en dashes anywhere.

- Sentence case headings. Plain verbs: is, has, does. Not "serves as",
  "functions as", "offers", "boasts".
- None of: delve, pivotal, crucial, seamless, robust, testament, landscape,
  leverage, showcase, underscore, tapestry, vibrant, foster, garner, interplay,
  meticulous, additionally, ensuring, highlighting, empower, unlock, elevate,
  "not just X but Y".
- No trailing -ing analysis clauses, no vague attributions, no hedging
  ("it's important to note"), no "In summary" or "Overall" section that restates
  the page, no chat residue ("Let's", "Here's how", "you're all set").
- Name the file, the option, the default, the number. If a sentence cannot be
  specific, cut it.
- Before you report, run this and fix every hit outside code:

  ```
  grep -rnEi "delve|pivotal|crucial|seamless|robust|testament|landscape|leverage|showcase|underscore|tapestry|vibrant|foster|garner|interplay|meticulous|boasts|serves as|stands as|not just|not only|in summary|in conclusion|it's important to note|worth noting|additionally|ensuring|highlighting|empower|unlock|elevate|game.changer|cutting.edge|—|–|“|”|’" README.md AGENTS.md docs/ npm/ .github/
  ```

## Style and formatting

- JavaScript, TypeScript, JSON, YAML and Markdown go through Prettier, with the
  config in `.prettierrc.json`: tabs, single quotes, and import sorting
  (`@ianvs/prettier-plugin-sort-imports`). This is powerMouse's style. Run
  `npm run format`; CI and `npm run format:check` enforce it. Code in the docs
  follows the same style, so Prettier formats the fenced blocks too.
- Rust goes through `cargo fmt` and clippy with warnings denied. Both stay
  clean.

## Build gates

Before handing work off: `cargo build`, `cargo test`, and
`cargo clippy --all-targets -- -D warnings` green; the npm package typechecks
(`npm --prefix npm/estrogen run typecheck`); and `npm run format:check` passes.

## Publishing (npm and pm.eli.gift)

CI runs on pure C11 `holywisp ci` at `https://ci.eli.gift/` (configured in
`.holywisp-ci.json`, triggered automatically on `git push`). Track runs with
`holywisp ci latest estrogen`, `holywisp ci watch <runId>`, or
`holywisp ci logs <runId>` (or `hw_ci` in `holywisp-mcp`).

When shipping or publishing `@sysce/estrogen`, publish to both registries:

- `npmjs.org`: wait for `holywisp ci` to pass on `main`, then dispatch
  `.github/workflows/release.yml` on `main` (or push a `v*` tag for a
  release). Verify with `npm view @sysce/estrogen@nightly version` (or `latest`).
- `https://pm.eli.gift`: after the local build and checks pass, call
  `hw_npm_publish` with `dir: "/home/dev/src/estrogen/npm/estrogen"`,
  `registry: "https://pm.int.eli.gift"`, `nightly: true`, and `tag: "nightly"`
  (or `tag: "latest"` for tagged releases), then run `hw_pm_deploy` and verify
  the published version with `hw_npm_info` on `@sysce/estrogen`.

## Do not hand-edit

- Generated or build output: `target/`, each npm package's `dist/` and `bin/`.
- The obfuscation engine is built and tested against Fracital's
  `scripts/obfuscate-build.mjs`, cited per module: the ChaCha20 string and
  template pool, the proxy and store name transform, the wasm name and base64
  mapping, and the HTML and SVG markup pass. Keep it that way. A pass works and
  is tested against that spec, or it does not land. Do not regress one to a stub
  or ship a half-built pass, and check parity by decoding the output in node,
  not by shape.

## Firewall dev fallback

`@sysce/estrogen/firewall/server` supports an opt-in, dev-only fallback screen
configured via `devGate: true` on `FirewallServerConfig` (default `false`) or
`ESTROGEN_FIREWALL_DEV_GATE=1` in the environment. Both are active only when
`NODE_ENV !== 'production'` and are strictly ignored in production.

`devGate` is not a CAPTCHA or anti-bot gate: it runs zero proof-of-work, zero
bot detection, and zero `navigator.webdriver` checks, and skips bot User-Agent
blocking in `checkRequest(...)` and `hasClearance(...)`. It exists outside
`NODE_ENV=production` so local development and automated agent workflows can
test the interstitial, `__estrogen_fw` cookie, and reload flow end to end.

Browser steps to clear the `devGate` screen:

1. Click the checkbox container (`.cb-container`) to open `.challenge-popup`.
2. Click any `.option[data-traitor]` card inside `.challenge-popup`.
3. Wait for the `POST` to `devConfirmPath` (default `/__estrogen_fw/dev-confirm`)
   to set the `__estrogen_fw` cookie and reload into the site.

For non-browser integration tests, `POST` JSON directly to `devConfirmPath`
(handled by `fw.verifyDevGate(body, userAgent)`) with
`{ "confirmed": true, "choice": "israel" }` (or `"ukraine"`, or
`{ "confirmed": true }`). Invalid selections or calls when `devGate` is
disabled return `{ ok: false }` (HTTP `403`).
