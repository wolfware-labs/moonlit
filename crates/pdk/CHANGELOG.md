# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0](https://github.com/wolfware-labs/moonlit/compare/moonlit-pdk-v0.2.0...moonlit-pdk-v0.3.0) - 2027-01-02

### Added

- *(pdk)* [**breaking**] return a Result from middleware execution ([#138](https://github.com/wolfware-labs/moonlit/pull/138))
- *(pdk)* resolve file paths in the plugin working directory ([#134](https://github.com/wolfware-labs/moonlit/pull/134))
- *(engine)* accept a tested range of plugin contract versions ([#125](https://github.com/wolfware-labs/moonlit/pull/125))
- [**breaking**] let plugins declare permissions and add search/add/update/doctor ([#52](https://github.com/wolfware-labs/moonlit/pull/52))

### Fixed

- *(pdk)* deliver HTTP request bodies over 4 KiB ([#123](https://github.com/wolfware-labs/moonlit/pull/123))
- *(deps)* bump wasmtime to 52.0.1 and repair plugin HTTPS requests ([#74](https://github.com/wolfware-labs/moonlit/pull/74))
- *(engine)* refuse a drive-relative program on Windows ([#73](https://github.com/wolfware-labs/moonlit/pull/73))

### Other

- *(pdk)* show the output syntax the engine reads ([#95](https://github.com/wolfware-labs/moonlit/pull/95))
- Merge commit from fork
- *(pdk)* move pre-rename release notes out of the changelogs ([#30](https://github.com/wolfware-labs/moonlit/pull/30))

## [0.2.0](https://github.com/wolfware-labs/moonlit/compare/moonlit-pdk-v0.1.0...moonlit-pdk-v0.2.0) - 2026-09-28

### Other

- [**breaking**] restructure the engine around Pipeline and a WASI-agnostic Engine ([#24](https://github.com/wolfware-labs/moonlit/pull/24))
- *(pdk)* name the step key `config:`, not `with:` ([#14](https://github.com/wolfware-labs/moonlit/pull/14))
- comment cleanup, SDK docs, and .idea ([#13](https://github.com/wolfware-labs/moonlit/pull/13))
- tighten the prose in the README files ([#11](https://github.com/wolfware-labs/moonlit/pull/11))
- group the workspace crates under crates/

## [0.1.0](https://github.com/wolfware-labs/moonlit/releases/tag/moonlit-pdk-v0.1.0) - 2026-08-31

### Other

- *(pdk)* [**breaking**] rename moonlit-sdk to moonlit-pdk

Earlier releases, from before the rename from `moonlit-sdk`, are in [CHANGELOG-moonlit-sdk.md](CHANGELOG-moonlit-sdk.md).
