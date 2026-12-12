# As a developer I can rely on `shutdown` putting an ESP32-C3 into deep sleep so that a board can save power until it is next needed

`shutdown` (`crates/runner/src/tools/shutdown.rs`, turned on by `[tools.shutdown]` in `package/esp32.toml`) deep sleeps the chip (`crates/runner-esp32/src/main.rs`, `RtcSleepConfig`). With no `restart_after_seconds` it should sleep until reset. With one it should wake on a timer and boot again. Neither has been tried on a board. The session lives in RAM, so it is lost across the sleep.

How to try it on a board: in `crates/runner-esp32`, export `WIFI_SSID`, `WIFI_PASSWORD`, `ANTHROPIC_API_KEY` and `ANTHROPIC_CA_CERT` (see the crate docs in `src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `cargo run --release`, which flashes the board and opens the serial monitor. The log prints the device's address. Point `[ui].runner_url` in `package/agent.toml` at `ws://<address>:<listen_port>/ws` and talk to it with `cargo run --bin ui-linux -- chat`. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`.

## Acceptance criteria

- Given a board, when the agent calls `shutdown` with no `restart_after_seconds`, then the board stops answering, draws deep-sleep current, and boots normally only when reset.
- Given a board, when the agent calls `shutdown` with `restart_after_seconds` set to 60, then the board boots again 60 seconds later, within a few seconds, and a UI can connect.
- Given a timed wake, when `chip_status` is asked for the reset reason, then it reports a deep-sleep wake.
