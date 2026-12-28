---
name: code-review
description: Repository context for reviewing moonlit pull requests: the sandbox boundary, the WIT contract, release-commit semantics, and what makes a test here worth trusting.
---

# Reviewing moonlit

Moonlit runs release pipelines defined in YAML, executed by a Rust engine that
loads plugins as sandboxed WebAssembly components. The workspace lives under
`crates/`: `engine` (library), `cli` (the `moonlit` binary), and `pdk` /
`pdk-macros` (the plugin SDK, published to crates.io).

## Security boundary

The plugin host lives in `crates/engine/src/plugin/host/`. Review changes to how
it enforces filesystem, environment, subprocess and network grants.

- In `crates/engine/src/pipeline/loader.rs`, `reject_ungranted` checks the
  required permissions each plugin declared. A missing grant must stop
  pipeline loading before any plugin's `init` runs.
- In `auth.rs`, `build_wasi_ctx` filters the environment and preopens the
  working directory only when the filesystem grant permits it.
- `Plugin::instantiate` in `crates/engine/src/plugin/mod.rs` builds the
  executable allowlist with `build_globset` and passes it to `HostState`.
  In `state.rs`, both `spawn` and `run` go through `start`. Review
  `refuse_exec` for program path and allowlist checks and `refuse_variable`
  for variables the plugin supplies.
- In `child_process.rs`, `ChildSandbox::new` builds the child environment.
  `ChildSandbox::folder` checks the starting directory before the child
  launches. Once launched, a native child runs with the host account's
  filesystem and network access.
- In `net.rs`, `AllowlistHooks::send_request` checks the destination host
  against the network grant. A denied request must return before it reaches
  the network.

Plugins are untrusted. A change that lets one reach the filesystem, the network,
or a subprocess beyond its declared grants is a defect regardless of tests.

## The WIT contract

The host and guest bindings share the WIT contract in `crates/pdk/wit/`.
The engine selects the `plugin-host` world in `crates/engine/src/plugin/wit.rs`.
The guest SDK selects the `plugin` world in `crates/pdk/src/lib.rs`.
Run `cargo test -p moonlit-engine --test wit_contract` to check the shipped WIT
package against the identifier used in published plugin metadata.

The header of `crates/pdk/wit/moonlit-plugin.wit` says which contract versions the CLI
loads and what a patch version may change. The test checks both against the WIT recorded
per version in `crates/engine/tests/fixtures/contracts/`. It takes those files and the
WASI files in `crates/pdk/wit/deps/` as correct, so flag an edit to either. It cannot see
a new meaning for an existing item, so flag one that keeps the minor version.

If a PR changes the WIT package version, `PLUGIN_WORLD` in
`crates/engine/src/plugin/world.rs` must move with it, a patch version adds its record,
a minor version replaces the records and `test_plugin_v0_4.wasm`, and the registry must
accept the new version in the same deploy window. Flag that explicitly.

Every new contract version also needs a new minor version of `moonlit-pdk`, and
`release-plz.toml` gives it one only for a squash title of type `feat`. Use a scope other
than `pdk`, `pdk-macros` and `macro`, or the CLI is not released. A new minor contract
version is breaking, so its title has `!`; a patch version's title has none.

## Commit messages drive releases

On a push to `main`, `main.yml` runs CI and then the releases, so a commit whose
CI fails releases nothing. semantic-release analyzes the Conventional Commits
since the last `moonlit-v*` tag. If none of them warrants a release it stops there.
Otherwise it writes the new version and changelog and tags `moonlit-v<version>`.
It publishes nothing itself.

The tag triggers `release.yml`, which builds the artifacts and publishes them to
GitHub Releases, Homebrew, npm, Chocolatey and Docker Hub. That handoff depends
on the tag being pushed with `RELEASE_PAT`; GitHub suppresses tag-triggered
workflows for pushes made with the built-in `GITHUB_TOKEN`, so the fallback path
tags without building. The PDK crates are versioned separately by
`release-plz.yml`.

The `!` marker means breaking for a moonlit user, such as a changed CLI flag,
config schema, plugin ABI or default. It overrides the commit type, so
`chore(deps)!` cuts a major release of the CLI. Most dependency upgrades are not
breaking for a user, so flag a `!` that does not match something a user must
react to. The exception worth thinking about is a runtime or toolchain
dependency: if the bump changes observable CLI behaviour or the supported
environment, the `!` is right.

Commits carry no AI or co-author attribution.

## Tests

The project is test-driven, and the bar is whether a test can fail. When
reviewing one, ask what edit to the production code it would catch. A test whose
only assertion is a hard-coded constant, or that checks a warning was logged
without checking the behaviour it describes, has shipped here before and is
worth calling out. A test that derives its expectation from the source of truth
is not: `crates/engine/tests/wit_contract.rs` compares `PLUGIN_WORLD` against the
resolved WIT package, which is the right shape.

`crates/engine/tests/host_network.rs` is the model: it allowlists one host, requests
another, and expects the mock for that request to be called **zero times**, so other
local traffic is not counted.

## Dependencies

`wasmtime`, `wasmtime-wasi` and `wasmtime-wasi-http` must share an exact version,
and `wasmparser` / `wit-parser` / `wit-component` must match what that wasmtime requires. A PR
moving one of them alone is wrong even when it builds.

Third-party Actions are pinned to a commit SHA with the version in a trailing
comment, and Dependabot moves both together. The local reusable workflows that
`main.yml` and `release.yml` call (`./.github/workflows/*.yml`) are referenced by
relative path and travel with the commit, so they are not pinned and are not a
finding.
