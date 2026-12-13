# As a developer I know how long `scan_wifi` stalls the board's connection so that the agent and its users can decide when to scan

`scan_wifi` (`crates/runner-embedded/src/tools/scan.rs`, turned on by `[tools.scan]` in `package/esp32.toml`) scans channels while the board stays associated. The radio leaves the home channel during a scan, so traffic, including the UI's WebSocket and any model call streaming at the time, stalls. How long that lasts hasn't been measured.

How to try it on a board: put `WIFI_SSID`, `WIFI_PASSWORD` and `ANTHROPIC_API_KEY` in `~/.config/agent/esp32.env` or the environment (see the crate docs in `crates/runner-esp32/src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `script/deploy-esp32.sh`, which builds and flashes the board, waits for it to report its address and opens the terminal chat with it. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`. Measure, for example, by pinging the board from a PC during a scan and noting the longest gap.

## Acceptance criteria

- Given a board with a UI attached, when the agent runs `scan_wifi`, then the longest stall in traffic is measured and recorded in the tool's doc comment.
- Given the measured stall, when it is long enough to break a connection (WebSocket or a streaming model call), then the scan is shortened or split (for example by scanning fewer channels, or with a shorter dwell per channel) until it doesn't.
- Given a scan, when it ends, then the UI's connection is still open.
