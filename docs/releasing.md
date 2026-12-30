# Releasing

All released artifacts are built from the same commit and share one version
(`workspace.package.version` in [`Cargo.toml`]).

## Cutting a release

1. Bump `workspace.package.version` in [`Cargo.toml`] — together with the
   `pwsh-parser`/`pwsh-formatter` version strings right below it in
   `[workspace.dependencies]`, both npm package manifests, and the root npm
   lockfile — regenerate [`schema.json`] (its `$id` embeds the version), commit,
   merge to `master`.
2. Tag that commit with the **bare semver** version (`0.2.0` — no `v`, no
   dash) and push the tag.

[`release.yml`] does the rest: it refuses a tag that differs from the
workspace version, rebuilds `plugin.wasm` + `schema.json`, runs the dprint
CLI end-to-end test and both packages' test suites, and then publishes
every channel below. Publish steps skip versions that already exist, so a
partially failed run is fixed by re-running it — never by mutating what
already shipped.

The same workflow can be **dispatched by hand** (Actions → Release → Run
workflow) to publish one channel — or all of them — for a version that
already shipped: a channel added after that release, or one that failed.

A dispatch builds the ref it is dispatched from, not the tag. A channel
whose packaging landed after the tag is absent from that tag's tree, so
building the tag could never publish it. The version check is the guard
instead: every manifest in the dispatched tree must still declare the
version named in the `tag` input, so a dispatch can only ship the version
it actually built — dispatch from `master` while it still carries that
version, or from a branch off the tag with the new packaging applied.
Picking a single channel leaves this repo's GitHub release untouched.

Publishing runs in four [deployment environments] — `dprint`, `npm`, `jsr`,
and `crates-io` (auto-created on first run; one job per published artifact,
each linking the versioned page it published). Configure protection rules
there if releases should wait for approval, and prefer scoping the secrets
to their environment over repo-level:

- `dprint`: `DPRINT_PLUGIN_PWSH` (fine-grained PAT for the mirror repo;
  see below).
- `npm`: `NPM_TOKEN` (automation token that can publish both packages;
  provenance is attached automatically while the repo is public).
- `jsr`: no secret at all — [JSR] authenticates GitHub Actions over OIDC,
  which is why the job carries `id-token: write`. It works only once each
  package is linked to this repository in its JSR settings (see below).
- `crates-io`: the workflow first mints a short-lived token via crates.io
  [trusted publishing] (configure it per crate for this repo +
  `release.yml`); `CARGO_REGISTRY_TOKEN` is the fallback when that isn't
  set up. Publishes retry through crates.io rate limits by honoring the
  server's `try again after <date>` response.

## Artifacts

| Artifact           | Build                                                 | Ship as                                                      |
| ------------------ | ----------------------------------------------------- | ------------------------------------------------------------ |
| `psfmt` native CLI | `cargo build --release -p psfmt`                      | platform binaries (not yet automated)                        |
| dprint plugin      | `cargo wasm-plugin` (alias in [`.cargo/config.toml`]) | `plugin.wasm` + `schema.json` release on the artifact mirror |
| npm: rich JS API   | `make wasm-formatter`                                 | `pwsh-formatter`, `@kjanat/pwsh-formatter` on JSR            |
| npm: wasm carrier  | `make wasm-plugin`                                    | `dprint-plugin-pwsh`, `@kjanat/dprint-plugin-pwsh` on JSR    |
| Rust crates        | `cargo publish` (dependency order)                    | crates.io: `pwsh-parser`, `pwsh-formatter`, `psfmt`          |

## dprint plugin conventions

- **This monorepo is the source of truth for code; the release mirror
  [`kjanat/dprint-plugin-pwsh`](https://github.com/kjanat/dprint-plugin-pwsh)
  is the artifact home.** The release workflow publishes `plugin.wasm` +
  `schema.json` to the mirror cross-repo (`gh release create --repo
  kjanat/dprint-plugin-pwsh`, authenticated by the `DPRINT_PLUGIN_PWSH`
  Actions secret — a fine-grained PAT scoped to that repo with
  `Contents: read and write`).
- The release asset **must** be named `plugin.wasm` (copy
  `target/wasm32-unknown-unknown/wasm-release/dprint_plugin_pwsh.wasm`).
- Regenerate and publish [`schema.json`]
  (`cargo run -p dprint-plugin-pwsh --features schema --bin generate-schema`);
  its `$id` embeds the version.
- The canonical public identity is the
  [plugins.dprint.dev](https://github.com/dprint/plugins) shorthand
  `kjanat/pwsh` (the proxy strips `dprint-plugin-`). Users install with
  `dprint add kjanat/pwsh`. URLs baked into the plugin and the schema `$id`:
  - `https://plugins.dprint.dev/kjanat/pwsh-<tag>.wasm`
  - `https://plugins.dprint.dev/kjanat/pwsh/<tag>/schema.json`
  - `https://plugins.dprint.dev/kjanat/pwsh/latest.json` — **generated by
    the proxy** from the mirror's newest GitHub release, sha256 checksum
    included; no hand-built `latest.json` asset is needed.
    They start resolving with the mirror's first release (the proxy fetches
    from GitHub releases, so an empty or private repo yields 404s).
- The mirror was created as `dprint-plugin-powershell` and renamed to
  `dprint-plugin-pwsh`, so GitHub redirects the old name. That alias is an **undocumented courtesy
  only**: `kjanat/powershell` must never appear in anything durable —
  embedded URLs, docs, registry entries, or release chains — because the
  redirect's behavior through the proxy is not contractual.
- Tag releases with **bare semver** (`0.2.0`, no `v` prefix, and no dash —
  the proxy splits `<repo_name>-<tag>` on the dash) — the tag must equal
  the crate version, because URLs embed `CARGO_PKG_VERSION`. Tags on the
  monorepo and the mirror carry the same version.
- Published versions are immutable twice over: dprint installs cache
  aggressively, and the proxy caches a fetched URL forever. Never re-upload
  an asset to an existing release — bump and re-release, on both repos.

## npm packages

Two packages, one pipeline, deliberately not deduplicated — each Wasm build
is shaped for its consumer:

- **`pwsh-formatter`** ([`packages/formatter`]) — the
  wasm-bindgen build with the rich API (`format`, `formatRange`, structured
  diagnostics, catalog injection); zero runtime dependencies.
- **`dprint-plugin-pwsh`** ([`packages/dprint-plugin`]) — the
  dprint-ABI `plugin.wasm` plus `getPath()`/`getBuffer()`, the
  `@dprint/json`-style carrier for [`@dprint/formatter`] hosts. Bonus: the
  packaged wasm is a valid dprint **CLI** install source via the npm CDN
  mirrors (`https://cdn.jsdelivr.net/npm/dprint-plugin-pwsh@<version>/plugin.wasm`)
  or a local `node_modules` path.

Both package manifests are bumped alongside the Cargo workspace; the release
workflow stamps the tag version at publish time (`npm version
--no-git-tag-version`) and rejects drift. The `plugin.wasm` inside
`packages/dprint-plugin` is generated output — gitignored, rebuilt by
`make wasm-plugin`; CI verifies the publishable file set with `npm pack --dry-run`
(see the package's `test/pack.test.mjs`). npm publishes are immutable too.

## JSR

Both npm packages are cross-published to [JSR] under the `@kjanat` scope,
from the same commit and at the same version: `@kjanat/pwsh-formatter` and
`@kjanat/dprint-plugin-pwsh`. Each package carries a `jsr.json` next to its
`package.json`; the release workflow refuses a tag that disagrees with
either manifest, and `make jsr-check` (run in CI) dry-runs the publish so
the file set, ESM rules, and ["slow types"] are verified before a tag exists.

Both packages export a JSR-only `universal.ts`, because the registry
serves **one** entry point to every runtime and each package's npm entries
assume one:

- `pwsh-formatter` fetches its wasm relative to itself in the browser
  entry (Node has no `fetch` for `file:` URLs) and reads it from disk in
  the Node entry (Deno loads JSR modules over https). Its
  [`universal.ts`] picks bytes-from-disk or fetch by URL scheme.
- `dprint-plugin-pwsh` hands out an on-disk path and its bytes, which only
  exist when the module itself was loaded from disk — over https both
  accessors throw. Its [`universal.ts` accessors] read or fetch by the same
  rule, and `getPath()` rejects with a clear message rather than returning
  a path that does not exist.

Both were verified against a served copy of the exact published file set,
under Deno over https and Node on disk. npm keeps its own entries
untouched; neither `universal.ts` matches the npm `files` globs.

Two further JSR behaviours worth knowing, both established by dry run
rather than assumption:

- **`package.json` is published too** (JSR's default; it is in each
  `publish.include` for that reason). Static specifiers like `#wasm` are
  rewritten at publish time, but a *runtime* string — for example
  `import.meta.resolve('#wasm/bg')` — is not, and package.json `imports`
  do not apply to modules loaded over https. That is the failure the
  universal entries route around, not a missing manifest.
- **The JSR entries are TypeScript**, which is what the registry is built
  for: declared types instead of a `.d.ts` sidecar and a
  `@ts-self-types` pragma, and JSR's npm build generates the `.d.ts` that
  Node consumers of the JSR variant get. Nothing npm ships is touched —
  both `universal.ts` files exist only for this channel.

One-time setup per package, before the first release can publish: create
the package under the scope at [jsr.io/new], then link it to this
repository in its settings (Settings → GitHub Repository). OIDC publishing
fails until that link exists — no token can substitute for it.

## Pinned toolchain pieces

- `wasm-bindgen-cli` must match the `wasm-bindgen` version pinned in
  [`Cargo.toml`]'s `[workspace.dependencies]` (currently 0.2.130);
  `make wasm-formatter` refuses to build on a mismatch.
- Oracle fixtures record their generators: pwsh version in
  [`tests/powershell-oracle/fixtures/VERSION`], PSScriptAnalyzer version in
  [`tests/pssa-parity/expected/VERSION`] (the generators and CI install
  exactly that analyzer build). Follow the [PowerShell regeneration steps](oracles.md#upgrading-powershell)
  for a shell bump. Review the generated diff before merging.

## Size expectations (x86_64-linux baseline)

Measured while this was written; re-measure at the release tag rather than
trusting these numbers:

```text
psfmt (release, stripped)             659 KB
dprint plugin.wasm (raw / gzip)       282 KB / 105 KB
browser wasm (raw / gzip)             188 KB / 74 KB
npm package tarball                    82 KB
```

CI enforces a 1 MB raw budget on both wasm artifacts (see [`ci.yml`]).

[deployment environments]: https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments
[trusted publishing]: https://crates.io/docs/trusted-publishing
[JSR]: https://jsr.io/docs/publishing-packages
["slow types"]: https://jsr.io/docs/about-slow-types
[jsr.io/new]: https://jsr.io/new
[`universal.ts`]: ../packages/formatter/universal.ts
[`universal.ts` accessors]: ../packages/dprint-plugin/universal.ts
[`Cargo.toml`]: ../Cargo.toml
[`.cargo/config.toml`]: ../.cargo/config.toml
[`release.yml`]: ../.github/workflows/release.yml
[`packages/formatter`]: ../packages/formatter
[`packages/dprint-plugin`]: ../packages/dprint-plugin
[`@dprint/formatter`]: https://github.com/dprint/js-formatter
[`schema.json`]: ../crates/dprint-plugin-pwsh/deployment/schema.json
[`tests/powershell-oracle/fixtures/VERSION`]: ../tests/powershell-oracle/fixtures/VERSION
[`tests/pssa-parity/expected/VERSION`]: ../tests/pssa-parity/expected/VERSION
[`ci.yml`]: ../.github/workflows/ci.yml
