# Patched schemars 1.2.3

A copy of [schemars](https://github.com/GREsau/schemars) 1.2.3 from crates.io, with its examples,
tests and dev-dependencies left out. It builds for targets without atomic compare-and-swap, such as
the ESP32-C3 (`riscv32imc-unknown-none-elf`):

- `src/json_schema_impls/wrapper.rs`: the `Arc` and `Weak` impls are behind
  `#[cfg(target_has_atomic = "ptr")]`, as `alloc::sync` is.
- `src/json_schema_impls/atomic.rs`: the `core::sync::atomic` import is behind the same `cfg`s as the
  impls that use it, so it is not an unused import when there are none.

Delete this folder and the `[patch.crates-io]` entries in `Cargo.toml`,
`crates/runner-embedded/Cargo.toml` and `crates/runner-esp32/Cargo.toml` once a release carries
the fix.
