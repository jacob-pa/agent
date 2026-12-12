# agent

A minimal single-session Claude agent in Rust: a runner that holds the session and runs the agent loop, on Linux or an ESP32-C3, and clients that talk to it over one WebSocket protocol.

Each crate's entry file (`src/lib.rs` or `src/main.rs`) opens with a doc comment saying what the crate is for and how to work in it, and so do the tool modules. `script/check.sh` builds them with `cargo doc` and fails on a link to an item that no longer exists.

| Crate | In short |
|---|---|
| [`llm`](crates/llm/src/lib.rs) | The model interface and its providers |
| [`runner`](crates/runner/src/lib.rs) | The agent, `no_std` |
| [`runner-linux`](crates/runner-linux/src/main.rs) | The `runner` binary |
| [`runner-esp32`](crates/runner-esp32/src/main.rs) | The ESP32-C3 firmware |
| [`ui-protocol`](crates/ui-protocol/src/lib.rs) | The messages between clients and runner |
| [`ui-lib`](crates/ui-lib/src/lib.rs) | A client library for any transport |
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

## Where to look

- Tools: each module under `crates/runner/src/tools/`, `crates/runner-linux/src/tools/` and `crates/runner-esp32/src/tools/` describes its tool to the model in its `Tool` impl: a description and a typed `Input` whose schema is generated. Adding one: the `runner` crate docs.
- Adding a provider: the `llm` crate docs.
- Raspberry Pi and ESP32 builds: the `runner-linux` and `runner-esp32` crate docs.
- Checks and tests: `script/install-dev-deps.sh`, then `script/check.sh`.
- Why things are the way they are: [`docs/decisions.md`](docs/decisions.md).

## To do

- Try the ESP32 network tools and `ask_agent` on a real board. So far they have only been unit tested and built.
- `sniff_stations`: check that promiscuous mode works while the device stays connected to Wi-Fi, and that it doesn't drop the connection.
- `discover_devices`: check that devices answer mDNS queries sent from an ordinary port rather than 5353 (legacy unicast). Replies too big for one packet are lost, because the network stack doesn't reassemble IP fragments.
- `dns_lookup` and `ping` on the ESP32: check they work on a real board; the platform side is not unit tested.
- `scan_wifi`: check how long the connection stalls while a scan runs.
- Wi-Fi power saving: measure the current drawn while idle, and check clients still connect promptly.
- `shutdown` on the ESP32: check that it deep sleeps until reset with no `restart_after_seconds`, and that a timed sleep wakes and boots on time.
- `chip_status`: check the temperature sensor reads sensibly alongside the radio, and that a software restart reports as one.
