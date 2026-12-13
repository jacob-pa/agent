# As a developer I can run `sniff_stations` while the board stays on Wi-Fi so that the agent can count nearby devices without losing its connection

`sniff_stations` (`crates/runner-embedded/src/tools/sniff/`, turned on by `[tools.sniff]` in `package/esp32.toml`) puts the radio into promiscuous mode, using `esp_radio::wifi::sniffer`, while the station stays associated. Nobody has yet checked on a real board that promiscuous mode works while connected, or that it doesn't drop the connection or the UI's WebSocket.

How to try it on a board: put `WIFI_SSID`, `WIFI_PASSWORD` and `ANTHROPIC_API_KEY` in `~/.config/agent/esp32.env` or the environment (see the crate docs in `crates/runner-esp32/src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `script/deploy-esp32.sh`, which builds and flashes the board, waits for it to report its address and opens the terminal chat with it. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`.

## Acceptance criteria

- Given a board connected to Wi-Fi with a UI attached, when the agent runs `sniff_stations`, then it reports stations seen nearby (at least the access point and one other device known to be active).
- Given the same board, when the sniff ends, then the board is still associated, the UI's connection is still open, and the next message gets an answer.
- Given several sniffs in a row, when each finishes, then the board neither crashes nor leaks heap (the free heap in `chip_status` stays steady).
