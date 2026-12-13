# As a developer I can rely on `ask_agent` running on an ESP32-C3 so that a board can delegate work to other agents

`ask_agent` and `wait_for_agents` (`crates/runner/src/tools/ask_agent.rs`, `wait_for_agents.rs`) run on the ESP32 through its own WebSocket client (`crates/runner-embedded/src/agents/link.rs`). So far they have only been unit tested and built, never run on a real board. Peers are configured as `[tools.agents.<name>]` in `package/esp32.toml`. A Linux runner (`cargo run --bin runner`) on the same network makes a good peer. The ESP32's other network tools each have a task of their own.

How to try it on a board: put `WIFI_SSID`, `WIFI_PASSWORD` and `ANTHROPIC_API_KEY` in `~/.config/agent/esp32.env` or the environment (see the crate docs in `crates/runner-esp32/src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `script/deploy-esp32.sh`, which builds and flashes the board, waits for it to report its address and opens the terminal chat with it. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`.

## Acceptance criteria

- Given a board configured with a Linux runner as a peer, when the board's agent is asked to delegate a question with `ask_agent`, then the peer receives the request and the board's agent gets the peer's answer through `wait_for_agents`.
- Given a board asking two peers at once, when both answer, then both answers arrive and neither request is lost.
- Given a peer that is switched off, when the board's agent asks it, then the agent gets a failure reply instead of hanging, and the board stays responsive.
