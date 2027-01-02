<div align="center">

<img src="assets/moonlit.png" alt="Moonlit" width="128" height="128" />

# Moonlit

**Build and release automation in Rust, with sandboxed WebAssembly plugins.**

Pipelines are declared in YAML and executed by a `wasmtime` host that runs every plugin
as an isolated WebAssembly component. It has no ambient access to your network, filesystem,
environment, or subprocesses unless the pipeline grants it.

[![Main](https://github.com/wolfware-labs/moonlit/actions/workflows/main.yml/badge.svg)](https://github.com/wolfware-labs/moonlit/actions/workflows/main.yml)
[![Coverage](https://img.shields.io/codecov/c/github/wolfware-labs/moonlit?logo=codecov&label=coverage)](https://codecov.io/gh/wolfware-labs/moonlit)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

<table align="center">
<tr>
<td align="right"><b>Moonlit&nbsp;CLI</b></td>
<td>
<a href="https://github.com/wolfware-labs/moonlit/releases/latest"><img alt="GitHub release" src="https://img.shields.io/github/v/release/wolfware-labs/moonlit?logo=github&label=release"></a>
<a href="https://github.com/wolfware-labs/homebrew-tap"><img alt="Homebrew" src="https://img.shields.io/badge/dynamic/regex?url=https%3A%2F%2Fraw.githubusercontent.com%2Fwolfware-labs%2Fhomebrew-tap%2Fmain%2FFormula%2Fmoonlit.rb&search=version%20%22%28%5B%5E%22%5D%2B%29%22&replace=%241&label=homebrew&logo=homebrew&color=blue"></a>
<a href="https://www.npmjs.com/package/@moonlitbuild/cli"><img alt="npm" src="https://img.shields.io/npm/v/%40moonlitbuild%2Fcli?logo=npm&label=npm"></a>
<a href="https://community.chocolatey.org/packages/moonlit"><img alt="Chocolatey" src="https://img.shields.io/chocolatey/v/moonlit?logo=chocolatey&label=chocolatey"></a>
<a href="https://hub.docker.com/r/wolfware/moonlit"><img alt="Docker" src="https://img.shields.io/docker/v/wolfware/moonlit?logo=docker&label=docker&sort=semver"></a>
</td>
</tr>
<tr>
<td align="right"><b>Moonlit&nbsp;PDK</b></td>
<td>
<a href="https://crates.io/crates/moonlit-pdk"><img alt="moonlit-pdk" src="https://img.shields.io/crates/v/moonlit-pdk?logo=rust&label=moonlit-pdk"></a>
<a href="https://crates.io/crates/moonlit-pdk-macros"><img alt="moonlit-pdk-macros" src="https://img.shields.io/crates/v/moonlit-pdk-macros?logo=rust&label=moonlit-pdk-macros"></a>
<a href="https://docs.rs/moonlit-pdk"><img alt="docs.rs" src="https://img.shields.io/docsrs/moonlit-pdk?logo=docsdotrs&label=docs.rs"></a>
</td>
</tr>
</table>

</div>

## Why Moonlit

A plugin is a WebAssembly component with no capabilities by default. Each pipeline
declares, per plugin, which hosts it may reach, which programs it may execute, which
environment variables it may read, and whether it may touch the working directory at all.

- **Sandboxed by default.** Capabilities are granted in the pipeline file.
  A program granted under `exec` is a native process with your own access, though: `filesystem`
  and `network` do not limit it.
- **Portable plugins.** Components are architecture-independent and cached by content.
- **One file to read.** Plugins, permissions, stages, and conditions all live in a
  single YAML document.

## Installation

Shell one-liner, PowerShell, Windows MSI, Homebrew, Chocolatey, npm, or Docker: see [INSTALL.md](INSTALL.md).

```sh
brew install wolfware-labs/tap/moonlit
```

Or run it without installing anything:

```sh
docker run --rm -v "$PWD:/work" wolfware/moonlit:latest run
```

## Quick start

Write a `release.yml`:

```yaml
name: demo

plugins:
  - name: github
    url: oci://registry.moonlit.rs/wolfware/github:2.0.0
    permissions:
      network: ["api.github.com"]   # hosts reachable via wasi:http
      exec: []                      # programs the plugin may spawn
      env: ["GITHUB_*"]             # env vars it may read
      filesystem: read-only         # none | read-only | read-write

stages:
  release:
    - name: publish
      run: github.create-release    # plugin alias . middleware name
      config:
        name: v1.2.3
        tag: v1.2.3
```

Then run it:

```sh
moonlit run              # execute the pipeline
moonlit validate         # resolve plugins and check middleware refs, without executing
```

A step may also carry `condition:` and `haltIf:` expressions and `continueOnError:`, and
each step's output is published under its name for later steps to read.

A plugin may use 15 minutes of CPU time in one step. A step that needs more sets its own limit,
such as `cpuTimeLimit: 20m`. The limit counts work on the thread that runs the plugin: its own
code and what Moonlit does for it there. Waiting, work on other threads and the programs a plugin
starts do not count. Use `moonlit run --step-timeout 20m` to limit how long each step takes in all.

## Plugin permissions

A plugin declares the permissions it needs, each with a reason, in its own code. The
declaration is part of the component, so `moonlit add` reads it from the plugin that will
run:

```sh
moonlit search github              # find plugins and see their middlewares
moonlit add wolfware/github        # show what the plugin asks for, then write it to release.yml
moonlit update                     # bump registry plugins; asks again only for new required permissions
moonlit doctor                     # check the release file and offer to fix what is wrong
```

`add` prints what the plugin wants in plain sentences (connect to the internet, run programs,
read environment variables, read or change files), with the author's reason for each, the
change it will make to `release.yml`, and asks `Allow and add?` (default No). Permissions the
plugin marks optional are listed separately and are not granted unless you say so. The
`permissions:` block it writes holds the required permissions plus any optional ones you allowed.

| Command | Flags worth knowing |
| --- | --- |
| `moonlit search <text>` | `--limit` (default 10), `--registry` |
| `moonlit add <plugin>` | `org/name`, `org/name@version`, or an `oci://`, `file://`, `http(s)://` URL. `-f/--file-path`, `--name`, `-y/--yes`, `--with-optional`, `--registry` |
| `moonlit update [plugin]` | `-f/--file-path`, `-y/--yes`, `--major`, `--pre` |
| `moonlit doctor` | `-f/--file-path`, `-y/--yes`, `--major` |

Without a terminal, `add` refuses unless you pass `--yes`, and `update` and `doctor` refuse
only when a change would grant new permissions. `--yes` alone accepts required permissions and
never grants optional ones. These commands exit 0 when done, 1 when you decline or `doctor`
leaves a problem, 2 for usage or file errors, and 3 for registry or plugin resolution errors.

`run` and `validate` refuse to start when `release.yml` does not grant a plugin's required
permissions, or when a plugin was built for a plugin contract this CLI does not support;
`moonlit doctor` fixes the second case by moving to the newest compatible version. A CLI
supports its own contract, `moonlit:plugin@0.4.0`, and earlier patch versions of the same
minor version: a CLI on `0.4.2` would load plugins built for `0.4.0`, `0.4.1` and `0.4.2`.
Plugins built for an earlier minor version, such as `0.3.0`, do not load and must be rebuilt.
At runtime, a network call or program the sandbox blocks fails the step, even if the plugin
would otherwise report success.

## Workspace

| Crate | Published as | What it does |
| --- | --- | --- |
| **`cli`** | [`moonlit`](https://github.com/wolfware-labs/moonlit/releases/latest) (GitHub, Homebrew, npm, Chocolatey) | The `moonlit` binary: `run`, `validate`, `plugin` (scaffold/build/inspect/publish), `login`/`logout` for OCI registries, `search`/`add`/`update`/`doctor` for finding and maintaining the plugins in a release file, and `cache`. Renders pipeline execution live in the terminal, with a plain mode for CI. |
| **`engine`** | not published (internal library) | The runtime. Parses and validates pipeline YAML, evaluates the expression language, resolves plugins from `oci://`, `file://`, and `http(s)://`, instantiates them on `wasmtime` (WASI Preview 2), enforces the declared permissions, and drives stages and steps to completion. |
| **`pdk`** | [`moonlit-pdk`](https://crates.io/crates/moonlit-pdk) | The plugin development kit. Write a plugin as typed `Middleware` structs with JSON-Schema `Input`/`Output` types; the crate supplies the host bindings (HTTP, process, env, filesystem, clock, randomness, changelog and state helpers) plus test doubles for unit-testing a plugin off-host. |
| **`pdk-macros`** | [`moonlit-pdk-macros`](https://crates.io/crates/moonlit-pdk-macros) | The `moonlit_plugin!` procedural macro that turns those structs into an exported WebAssembly component. Pulled in automatically by `moonlit-pdk`. |

The CLI and engine share one version and ship together. The two
plugin crates are versioned independently and published to crates.io, because plugin authors
depend on them directly.

## How it works

```mermaid
flowchart LR
    yaml["release.yml"] --> cfg["engine::config<br/>parse, validate"]
    cfg --> res["engine::resolve<br/>fetch, content-cache"]
    reg["plugin sources<br/>oci, file, https"] --> res
    res --> run["engine::pipeline<br/>stages, steps, expressions"]

    subgraph sandbox["engine::host: wasmtime, WASI Preview 2"]
        plug["plugin component<br/>network, exec, env, filesystem<br/>only as the pipeline grants"]
    end

    run -- "step config as JSON" --> plug
    plug -- "step output as JSON" --> run
```

The plugin ABI is authored in WIT at `crates/pdk/wit/moonlit-plugin.wit`. Dynamic config and
step outputs cross that boundary as JSON and are bridged to a typed value tree on the Rust
side. A plugin never sees host memory or host handles it was not granted.

## Writing a plugin

```sh
moonlit plugin new my-plugin      # scaffold a crate wired to moonlit-pdk
moonlit plugin build --release    # compile to a WASI-P2 component
moonlit plugin inspect ./my.wasm  # print its metadata and middlewares
moonlit plugin publish oci://ghcr.io/acme/my-plugin:1.0.0
```

API reference for the plugin crate: [docs.rs/moonlit-pdk](https://docs.rs/moonlit-pdk).

## Documentation

- [INSTALL.md](INSTALL.md): every installation method
- [CONTRIBUTING.md](CONTRIBUTING.md): development setup and workflow
- [SECURITY.md](SECURITY.md): reporting a vulnerability
- [moonlit.rs](https://moonlit.rs/): guides and reference

## Contributing

Issues and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Moonlit is dual-licensed under either of

- [Apache License 2.0](LICENSE-APACHE)
- [MIT license](LICENSE-MIT)

at your option. You may use, copy, modify, and distribute it freely, including in commercial
and closed-source products. See [NOTICE](NOTICE) for trademark terms.

A managed cloud service is planned at moonlitbuild.cloud.

## Trademarks

"Moonlit" and the Moonlit logo are trademarks of Wolfware LLC. See
[TRADEMARKS.md](TRADEMARKS.md) and [NOTICE](NOTICE).
