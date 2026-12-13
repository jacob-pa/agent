# agent

A minimal single-session Claude agent in Rust: a runner on Linux or an ESP32-C3, and clients that talk to it over one WebSocket protocol. How they fit together, and who runs the agent: [`docs/architecture.md`](docs/architecture.md).

Each crate's entry file (`src/lib.rs` or `src/main.rs`) opens with a doc comment saying what the crate is for and how to work in it, and so do the tool modules. `script/check.sh` builds them with `cargo doc` and fails on a link to an item that no longer exists.

| Crate | In short |
|---|---|
| [`llm`](crates/llm/src/lib.rs) | The model interface and its providers |
| [`runner`](crates/runner/src/lib.rs) | The agent, `no_std` |
| [`runner-linux`](crates/runner-linux/src/lib.rs) | The `runner` and `executor` binaries |
| [`runner-embedded`](crates/runner-embedded/src/lib.rs) | The runner on any embassy chip, tested on the host |
| [`runner-esp32`](crates/runner-esp32/src/main.rs) | The ESP32-C3 firmware |
| [`ui-protocol`](crates/ui-protocol/src/lib.rs) | The messages between clients and runner |
| [`ui-lib`](crates/ui-lib/src/lib.rs) | A client library for any transport |
| [`ui-host`](crates/ui-host/src/lib.rs) | The tools of executors, for an agent that runs in a UI |
| [`ui-linux`](crates/ui-linux/src/main.rs) | The `ui-linux` binary: terminal clients and the page's server |
| [`ui-web`](crates/ui-web/src/main.rs) | The chat page, in wasm |
| [`e2e`](crates/e2e/src/lib.rs) | End-to-end tests and the demo |

## Run

```sh
export ANTHROPIC_API_KEY=...
(cd crates/ui-web && trunk build --release)
cargo run --bin runner                     # terminal 1
cargo run --bin ui-linux -- web            # terminal 2, then open http://127.0.0.1:7800/
# or, instead of the browser:
cargo run --bin ui-linux -- chat
```

In the page, the red arrow starts a new session and the red x ends it, after which the runner stops. In the terminal chat, Ctrl+R and Ctrl+D do the same, and Ctrl+C only disconnects.

Settings, including the provider, ports and which tools the agent gets, are in [`package/agent.toml`](package/agent.toml), and the ESP32 firmware's in [`package/esp32.toml`](package/esp32.toml), whose comments explain each one.

To try it without an API key, run `script/demo.sh` (the web page) or `script/demo.sh term` (the terminal chat); [`crates/e2e/src/bin/demo.rs`](crates/e2e/src/bin/demo.rs) says what it does.

To run it on an ESP32-C3 plugged into USB, run [`script/deploy-esp32.sh`](script/deploy-esp32.sh): it builds and flashes the firmware, waits for the board to report its address and opens the terminal chat with it. Under WSL it shares the board from Windows with usbipd-win first. `script/deploy-esp32.sh --connect` reopens the chat with the chip still running, without flashing it. It reads the Wi-Fi and API secrets from the environment or from `~/.config/agent/esp32.env`, as `NAME=value` lines; the script's header lists them.

## Where to look

- Tools: each module under `crates/runner/src/tools/`, `crates/runner-linux/src/tools/` and `crates/runner-embedded/src/tools/` describes its tool to the model in its `Tool` impl: a description and a typed `Input` whose schema is generated. Adding one: the `runner` crate docs.
- Adding a provider: the `llm` crate docs.
- Raspberry Pi and ESP32 builds: the `runner-linux`, `runner-embedded` and `runner-esp32` crate docs.
- Checks and tests: `script/install-dev-deps.sh`, then `script/check.sh`.
- How the provider, runner and UIs connect: [`docs/architecture.md`](docs/architecture.md).
- Why things are the way they are: [`docs/decisions.md`](docs/decisions.md).
- Work still to do: one file per task in [`docs/tasks/todo/`](docs/tasks/todo/).
