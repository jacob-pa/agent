# As a developer I can trust `chip_status` readings on a real board so that the agent reports the chip's health correctly

`chip_status` (`crates/runner-embedded/src/tools/status.rs`, turned on by `[tools.status]` in `package/esp32.toml`) reports heap, uptime, the reset reason and the internal temperature sensor (`TSENS`). Whether the temperature sensor reads sensibly while the radio is busy is unknown. A software restart (`software_reset`) should be reported as one. Neither has been checked on a board.

How to try it on a board: put `WIFI_SSID`, `WIFI_PASSWORD` and `ANTHROPIC_API_KEY` in `~/.config/agent/esp32.env` or the environment (see the crate docs in `crates/runner-esp32/src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `script/deploy-esp32.sh`, which builds and flashes the board, waits for it to report its address and opens the terminal chat with it. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`.

## Acceptance criteria

- Given a board at room temperature, when the agent reads `chip_status` while idle and again during a scan or a streaming turn, then the temperature reads sensibly both times (roughly 20–60 °C). If it doesn't, the reading is corrected or its limits are stated in the tool's description.
- Given a board restarted by software, when `chip_status` is read after boot, then the reset reason says software restart.
- Given a board powered on from cold, when `chip_status` is read, then the reset reason says power-on.
