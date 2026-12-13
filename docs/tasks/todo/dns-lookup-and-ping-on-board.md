# As a developer I can use `dns_lookup` and `ping` on an ESP32-C3 so that the agent can diagnose the board's network

`dns_lookup` and `ping` (`crates/runner/src/tools/network/`, turned on by `[tools.network]` in `package/esp32.toml`) are shared with Linux. On the ESP32, their platform side lives in `crates/runner-embedded/src/platform/network.rs`. It is tested over a loopback embassy-net stack but has never run on a board.

How to try it on a board: put `WIFI_SSID`, `WIFI_PASSWORD` and `ANTHROPIC_API_KEY` in `~/.config/agent/esp32.env` or the environment (see the crate docs in `crates/runner-esp32/src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `script/deploy-esp32.sh`, which builds and flashes the board, waits for it to report its address and opens the terminal chat with it. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`.

## Acceptance criteria

- Given a board on Wi-Fi, when the agent looks up `example.com`, then it gets that name's addresses.
- Given a name that doesn't exist, when the agent looks it up, then it gets a clear "not found" error, not a timeout or a crash.
- Given a reachable host, when the agent pings it, then it gets round-trip times. Given an unreachable address, it gets a timeout reported as such.
- Given the platform code involved, when the task is done, then whatever can be put behind a trait is unit tested, so coverage stays at 99%.
