# As a developer porting the runner to a new chip I can write its build script in a few lines so that every board bakes in its config and secrets the same way

`crates/runner-esp32/build.rs` parses and checks `package/esp32.toml`, writes it out as Rust (`config.rs` in `OUT_DIR`, through `runner_embedded::config::ToRust`), and embeds the provider's API key and CA certificate for `runner_embedded::built_in_secrets!`. None of that is ESP32 specific. Today it pulls `runner-embedded`'s `config` module and `agents/url.rs` in with `#[path]`, so a second board would copy the whole script.

Move the logic into `runner-embedded` so a board's `build.rs` only names its config file, for example `runner_embedded_build::embed("../../package/pico-w.toml")`. Options: a small `std` crate (`crates/runner-embedded-build`) that the boards take as a build dependency and that includes the config module the same way, or a `build` feature on `runner-embedded`; the first keeps embassy out of build scripts. Test the logic on the host like the rest: reading, checking, the Rust written, and which variables are watched and embedded.

Constraints: `toml` needs atomics the C3 lacks, so parsing stays in the build script. The config file per board stays a choice for when a second board exists (see "The firmware's secrets and config are fixed at build time" in `docs/decisions.md`).

## Acceptance criteria

- Given the ESP32 firmware, when it is built, then its `build.rs` only names `package/esp32.toml` and calls the shared code.
- Given a config with a misspelt setting, when the firmware is built, then the build fails naming the file and the setting.
- Given no `<PROVIDER>_CA_CERT`, when the firmware is built, then it builds and refuses to call the API at boot, as today.
- Given the shared build code, when `script/check.sh` runs, then its tests run under the coverage gate.
