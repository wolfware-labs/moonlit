# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0](https://github.com/wolfware-labs/moonlit/compare/moonlit-pdk-macros-v0.2.0...moonlit-pdk-macros-v0.3.0) - 2027-01-02

### Added

- *(pdk)* [**breaking**] return a Result from middleware execution ([#138](https://github.com/wolfware-labs/moonlit/pull/138))
- [**breaking**] let plugins declare permissions and add search/add/update/doctor ([#52](https://github.com/wolfware-labs/moonlit/pull/52))

### Fixed

- *(deps)* bump wasmtime to 52.0.1 and repair plugin HTTPS requests ([#74](https://github.com/wolfware-labs/moonlit/pull/74))

### Other

- *(pdk)* move pre-rename release notes out of the changelogs ([#30](https://github.com/wolfware-labs/moonlit/pull/30))

## [0.2.0](https://github.com/wolfware-labs/moonlit/compare/moonlit-pdk-macros-v0.1.0...moonlit-pdk-macros-v0.2.0) - 2026-09-28

### Other

- [**breaking**] restructure the engine around Pipeline and a WASI-agnostic Engine ([#24](https://github.com/wolfware-labs/moonlit/pull/24))
- tighten the prose in the README files ([#11](https://github.com/wolfware-labs/moonlit/pull/11))
- revive the pdk-macros ABI doc guard
- group the workspace crates under crates/

## [0.1.0](https://github.com/wolfware-labs/moonlit/releases/tag/moonlit-pdk-macros-v0.1.0) - 2026-08-31

### Other

- *(pdk)* [**breaking**] rename moonlit-sdk to moonlit-pdk

Earlier releases, from before the rename from `moonlit-sdk-macros`, are in [CHANGELOG-moonlit-sdk-macros.md](CHANGELOG-moonlit-sdk-macros.md).
