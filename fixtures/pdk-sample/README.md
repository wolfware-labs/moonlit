# pdk-sample: Moonlit SDK integration fixture

This plugin uses `moonlit-pdk` and builds as a `wasm32-wasip2` component.
The kit tests in `crates/engine/tests/pdk_sample.rs` and
`crates/engine/tests/pdk_utils.rs` load this component. The sample stays
outside the workspace.
CI's `check` job builds it from source before running the tests.

The `fail` step always fails. When `label` is nonempty, the step first parses
it as a config object and reports the config error if the input does not bind.

The `read-file` step takes a relative `path` and reads a small text file
through `Context::file_path`. It returns the guest `path`, the file's `text`
and the host's `working_dir` string. The tests grant read-only access to
the working directory, then repeat the read without a filesystem grant.

## Regenerate the committed artifact

The checked-in component uses Rust 1.97.0. Rebuild it with the same toolchain
in the same checkout and with the default Cargo home (`~/.cargo`), so the diff
reflects source changes. The file holds both paths.

    rustup target add wasm32-wasip2 --toolchain 1.97.0
    cd fixtures/pdk-sample
    cargo +1.97.0 update --workspace
    cargo +1.97.0 build --locked --target wasm32-wasip2 --release
    cp target/wasm32-wasip2/release/pdk_sample.wasm ../../crates/engine/tests/fixtures/pdk_sample.wasm

Verify with `wasm-tools validate`
and `wasm-tools print <wasm> | head -1` (must start with `(component`).
Commit the refreshed `Cargo.lock` with the component.
