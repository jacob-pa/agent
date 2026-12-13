# As a developer I know what the ESP32-C3 draws while idle so that battery-powered boards can be sized

While idle, the firmware turns on Wi-Fi modem power saving, so the radio sleeps between DTIM beacons (`crates/runner-embedded/src/radio.rs`, `Radio::power_saving`, applied in `crates/runner-esp32/src/wifi.rs`). Neither the current drawn nor the delay it adds to clients connecting has been measured. Measuring needs a USB power meter or a current probe in series with the board's supply.

How to try it on a board: in `crates/runner-esp32`, export `WIFI_SSID`, `WIFI_PASSWORD`, `ANTHROPIC_API_KEY` and `ANTHROPIC_CA_CERT` (see the crate docs in `src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `cargo run --release`, which flashes the board and opens the serial monitor. The log prints the device's address. Point `[ui].runner_url` in `package/agent.toml` at `ws://<address>:<listen_port>/ws` and talk to it with `cargo run --bin ui-linux -- chat`. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`.

## Acceptance criteria

- Given an idle board on Wi-Fi with power saving on, when the current is measured over a minute, then the average and peak are recorded in the `runner-esp32` crate docs, together with the same figures with power saving off.
- Given an idle board, when a UI connects, then the time until it receives the history is measured. If it is over about one second, the trade-off is written into `docs/decisions.md`.
- Given a turn running, when the agent is busy, then power saving is off and streaming is not slowed.
