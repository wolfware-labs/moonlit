# test-plugin: Moonlit host test fixture

A wit-bindgen guest implementing `world plugin` (`moonlit:plugin@0.4.0`), built to a
`wasm32-wasip2` component and used by the engine's `host` integration tests. This
fixture stays outside the workspace so the engine can use the checked-in
component without building it from source.

## Regenerate the committed artifact

    cd fixtures/test-plugin
    cargo build --target wasm32-wasip2 --release
    cp target/wasm32-wasip2/release/test_plugin.wasm ../../crates/engine/tests/fixtures/test_plugin.wasm

`test_plugin_v0_4.wasm` is a copy of that build on `moonlit:plugin@0.4.0`, the oldest contract
the engine loads. Never rebuild it. When the contract's minor version changes, replace it with
a build on the new version.

The engine benchmarks load the default build. The log delivery tests use the
`log-lines` feature, which adds the `log-lines` middleware and the `logLines` plugin setting.

    cargo build --target wasm32-wasip2 --release --features log-lines
    cp target/wasm32-wasip2/release/test_plugin.wasm ../../crates/engine/tests/fixtures/test_plugin_logs.wasm

The `host_filesystem` test uses the `fs-probe` feature, which adds the `fs-probe` and
`fs-raw-open` middlewares.

    cargo build --target wasm32-wasip2 --release --features fs-probe
    cp target/wasm32-wasip2/release/test_plugin.wasm ../../crates/engine/tests/fixtures/test_plugin_fs.wasm

The Ctrl-C and CPU limit tests use the `spin` feature. With the `spinOnInit` plugin setting,
the plugin logs one line and then spins. The `spin` middleware computes for `rounds` rounds, or
forever without that setting.

    cargo build --target wasm32-wasip2 --release --features spin
    cp target/wasm32-wasip2/release/test_plugin.wasm ../../crates/engine/tests/fixtures/test_plugin_spin.wasm

Requires: `rustup target add wasm32-wasip2`. Verify with `wasm-tools validate` and
`wasm-tools print <wasm> | head -1` (must start with `(component`).
