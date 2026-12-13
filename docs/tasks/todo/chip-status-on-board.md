# As a developer I can trust `chip_status` readings on a real board so that the agent reports the chip's health correctly

`chip_status` (`crates/runner-embedded/src/tools/status.rs`, turned on by `[tools.status]` in `package/esp32.toml`) reports heap, uptime, the reset reason and the internal temperature sensor (`TSENS`). Whether the temperature sensor reads sensibly while the radio is busy is unknown. A software restart (`software_reset`) should be reported as one. Neither has been checked on a board.

How to try it on a board: in `crates/runner-esp32`, export `WIFI_SSID`, `WIFI_PASSWORD`, `ANTHROPIC_API_KEY` and `ANTHROPIC_CA_CERT` (see the crate docs in `src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `cargo run --release`, which flashes the board and opens the serial monitor. The log prints the device's address. Point `[ui].runner_url` in `package/agent.toml` at `ws://<address>:<listen_port>/ws` and talk to it with `cargo run --bin ui-linux -- chat`. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`.

## Acceptance criteria

- Given a board at room temperature, when the agent reads `chip_status` while idle and again during a scan or a streaming turn, then the temperature reads sensibly both times (roughly 20–60 °C). If it doesn't, the reading is corrected or its limits are stated in the tool's description.
- Given a board restarted by software, when `chip_status` is read after boot, then the reset reason says software restart.
- Given a board powered on from cold, when `chip_status` is read, then the reset reason says power-on.
