# CI and release workflows

Two workflows build and ship estrogen.

## ci.yml

Runs on every push and pull request. One matrix job builds, tests, and lints the
Rust workspace on each shipped target, each on a native runner:

| Target                    | Runner                           |
| ------------------------- | -------------------------------- |
| x86_64-unknown-linux-gnu  | self-hosted, labels `divide, ci` |
| aarch64-unknown-linux-gnu | ubuntu-24.04-arm                 |
| x86_64-apple-darwin       | macos-15-intel                   |
| aarch64-apple-darwin      | macos-14                         |
| x86_64-pc-windows-msvc    | windows-latest                   |

Native runners mean `cargo test` runs the real binary for each target, not an
emulated one. The linux arm64 job uses the hosted ubuntu arm runner, which is
free for public repos; if the repo goes private, switch that row to cross or
qemu.

Steps per target: checkout, install the stable toolchain plus the target, cargo
build --release, cargo test, cargo clippy with warnings denied, cargo fmt
--check.

A second job, on the self-hosted runner, runs `npm run format:check`,
typechecks and builds `npm/estrogen`, and runs its node tests that need no
browser.

## release.yml

Runs in two modes, release and nightly. Both are in one file because an npm
trusted publisher names one workflow file per package.

- Release: a pushed tag matching `v*`. The published version is the tag with
  the leading `v` removed, which must equal the `version` in `Cargo.toml`, and
  it goes out under the npm dist-tag `latest`.
- Nightly: daily at 06:17 UTC and on manual dispatch, from `main` only. The
  version is `Cargo.toml`'s with the UTC time and the short commit as its
  prerelease, such as `0.5.7-nightly.202611230617.g1a2b3c4`, under the dist-tag
  `nightly`. A commit some nightly already carries is skipped, and ci.yml must
  have passed on the commit (the gate waits up to 45 minutes for a running
  one).

Nothing bumps the number in `Cargo.toml` automatically. After tagging a
release, bump it by hand to the next version, since `0.5.4-nightly.*` sorts
below `0.5.4`.

1. A gate job picks the version and dist-tag and decides whether to publish.
2. A build matrix compiles the release binary for each of the five targets on
   its native runner, checks that `estrogen --version` prints the version being
   published (a nightly writes its version into `Cargo.toml` first), and
   uploads each binary as an artifact named after its npm package.
3. A publish job downloads every binary, drops it into the matching
   `npm/estrogen-<os>-<cpu>/bin/` (`estrogen.exe` for windows), sets every
   package version, pins the launcher's optionalDependencies to that version,
   then publishes with `--tag latest` or `--tag nightly`. Per-target packages
   publish first, the launcher last. A version already on the registry is
   skipped, so a rerun continues a partial publish.

Triple to npm package:

| Rust triple               | npm package                  | binary           |
| ------------------------- | ---------------------------- | ---------------- |
| x86_64-unknown-linux-gnu  | @sysce/estrogen-linux-x64    | bin/estrogen     |
| aarch64-unknown-linux-gnu | @sysce/estrogen-linux-arm64  | bin/estrogen     |
| x86_64-apple-darwin       | @sysce/estrogen-darwin-x64   | bin/estrogen     |
| aarch64-apple-darwin      | @sysce/estrogen-darwin-arm64 | bin/estrogen     |
| x86_64-pc-windows-msvc    | @sysce/estrogen-win32-x64    | bin/estrogen.exe |

## Trusted publishing

Publishing uses npm trusted publishing over OIDC from this repo's Actions. No npm
token lives in CI. The publish job declares `id-token: write`, upgrades npm to
11+, and runs `npm publish` with no `NODE_AUTH_TOKEN`; npm exchanges the OIDC
token for publish rights and records provenance.

Set this up once on npmjs.com: for the launcher and each per-target package, add
a trusted publisher pointing at `Fracital/estrogen` and the `release.yml` workflow.

## First publish is manual

Trusted publishing needs the package record to exist first. So the first version
of the launcher (`@sysce/estrogen`) and of every per-target package
(`@sysce/estrogen-<os>-<cpu>`) is published by hand as the `e9x` npm login:

```
cd npm/<package> && npm publish --access public
```

Do that for all six packages once. After the records exist and the trusted
publishers are configured, release.yml handles every later release and
nightly.
