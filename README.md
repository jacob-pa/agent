# agent

A minimal single-session Claude agent in Rust, split into three parts that share one wire protocol:

| Crate | What it is |
|---|---|
| `crates/llm` | The interface to the model and the providers behind it, `no_std` + `alloc`. The `Model` trait and the provider-neutral conversation types (`model.rs`, `conversation.rs`), adapters that stream replies from Anthropic, OpenAI (or any Chat Completions server) or Gemini (`src/providers/`), and the shared retries and SSE parsing (`src/transport/`). HTTP, credentials and timers sit behind traits in `src/platform/`. With the `stub` feature it also offers `StubModel` (`src/stub.rs`), which replies from a script and records every call, for end-to-end tests. |
| `crates/runner` | The agent itself, as a `no_std` + `alloc` library so it can run on embedded devices such as the ESP32-C3. Owns the session, calls a `Model` from `llm`, runs the agent loop and its tool calls (`src/tools.rs`). Storage, the clock and power saving sit behind traits in `src/platform/`. |
| `crates/runner-linux` | The `runner` binary for Linux and other `std` platforms: implements the platform traits of `llm` and `runner` with reqwest, tokio and axum (`src/platform/`). Serves one WebSocket client on `127.0.0.1:7801`, and appends each message to `session.jsonl` as it happens. Offers the agent a `read` tool for one folder (`src/tools/read/`) when `[runner].read_folder` is set, a `service_logs` tool (`src/tools/logs/`) when `[runner].service_logs` is true, a `service_status` tool (`src/tools/status/`) when `[runner].service_status` is true, and, when `[[peers]]` lists other runners, an `ask_agent` tool (`src/tools/ask_agent/`) and the generic `wait_for_agents` tool from `runner`. |
| `crates/runner-esp32` | Firmware for the ESP32-C3: the same runner over Wi-Fi, with HTTPS through reqwless and embedded-tls, and the WebSocket served by picoserve. Offers the agent tools that look at the local network (`src/tools/`): `discover_devices`, `scan_wifi` and `sniff_stations`, plus `chip_status` for the device itself. They hold all the parsing and reporting; the socket and radio sit behind traits that the firmware implements (`src/platform/`). Kept outside the workspace because the firmware only builds for the chip; the tools and their tests also build on the host. |
| `crates/ui-lib` | A library for talking to a remote runner over any futures transport, with no state of its own beyond the protocol's. `AsyncClient` (`async_client.rs`) puts the protocol's state machine over a `Sink<ClientMsg>` and a `Stream` of `ServerMsg`, so any transport fits. On top of it: printing a reply (`ask.rs`), sending and detaching (`send.rs`), and rendering the chat as terminal text (`terminal.rs`). |
| `crates/ui-linux` | The `ui-linux` binary, built on `ui-lib` with tokio-tungstenite. `ui-linux web` is an HTTP server on `127.0.0.1:7800` that serves the chat page and a `config.json` naming the runner; the page then talks to the runner itself. `ui-linux chat` is a chat in your terminal. `ui-linux ask "<message>"` prints the reply to one message and exits. `ui-linux send "<message>"` sends one message and leaves, and the runner stops once it has answered. |
| `crates/ui-web` | The chat page: Rust compiled to wasm (web-sys) and built with `trunk`. It connects straight to the runner's WebSocket. The chat logic (`page.rs`, behind a `View` trait) and the client (`page_client.rs`, behind a `Socket` trait) are plain Rust; `main.rs` and `src/browser/` hold the browser bindings. |
| `crates/ui-protocol` | The messages exchanged between the ui clients and the runner, sent as protobuf in binary WebSocket frames. The schema is `messages.proto`; `buffa` generates the bindings at build time. Also the sans-io state machines for both ends, `client.rs` that every client drives and `server.rs` that the runner's hub drives, tested together in `tests/client_and_server.rs`, and the page's `config.json` format (`page_config.rs`). `no_std`. |

## Run

```sh
export ANTHROPIC_API_KEY=...
(cd crates/ui-web && trunk build --release)
cargo run --bin runner                     # terminal 1
cargo run --bin ui-linux -- web            # terminal 2, then open http://127.0.0.1:7800/
# or, instead of the browser:
cargo run --bin ui-linux -- chat
```

The page asks the server it came from for `config.json`, which holds `[ui].runner_url`, and opens its own WebSocket to that runner. Add `?runner=ws://<host>:<port>/ws` to the page's address to point it at another runner without changing the config. Because the browser connects directly, the runner must be reachable from the browser's machine: to use it from another device, set `[runner].listen` to a network address such as `0.0.0.0:7801`, `runner_url` to an address the browser can reach, and add the page's origin to `[clients].allowed_origins`.

### Which pages may connect

A browser lets any web page open a WebSocket to any address, so without a check any website open in your browser could read the conversation and drive the agent. Browsers always say which page opened a connection in the `Origin` header, and pages can't forge it. Both runners refuse a connection whose origin is not in `[clients].allowed_origins` (with `403 Forbidden`). Clients that are not browsers, such as `ui-linux chat`, send no origin and are let in. The origin is the page's scheme, host and port, such as `http://192.168.1.20:7800`, with no path. This keeps other websites out; it does not authenticate anything else on the network that can reach the port.

`package/agent.toml` sets the provider, model, effort, system prompt, thinking display, ports and session file. To reset the session, stop the runner and delete `session.jsonl`.

### Demo without an API key

```sh
script/demo.sh       # or: script/demo.sh web
script/demo.sh term
```

builds everything and starts two runners on free ports, one asking the other for help. With `web` (the default) it also serves the web page and prints the address to open; with `term` it opens the terminal chat (`ui-linux chat`) right there. The runner's model is a fake (`crates/e2e/src/keyword_model.rs`) that looks for keywords and calls the matching tool as if it had decided to: "read your status" runs `service_status`, "logs of sshd" runs `service_logs`, "list the files" or "read README.md" runs `read` on this repository, and "remind me in 10 seconds to stretch" sets a wake-up. It then shows the tool's output. A second runner on the same fake model, `helper`, is the first one's sub agent: "ask the helper to read README.md" hands "read README.md" to it with `ask_agent`, waits for its answer with `wait_for_agents`, and passes the answer on. Anything else gets a list of what it understands. Ctrl-C (or Ctrl-D in the terminal chat) stops the runner and any web server and removes their temporary files. The web demo needs `trunk`, like the end-to-end tests.

## Providers

Set `provider` in `[agent]` to `anthropic` (the default), `openai` or `gemini`, and `model` to one of that provider's models. The runner reads `ANTHROPIC_API_KEY` (or `ANTHROPIC_AUTH_TOKEN`), `OPENAI_API_KEY`, or `GEMINI_API_KEY` (or `GOOGLE_API_KEY`).

| Provider | API | Default `api_base` |
|---|---|---|
| `anthropic` | Messages, `POST /v1/messages` | `https://api.anthropic.com` |
| `openai` | Chat Completions, `POST /chat/completions` | `https://api.openai.com/v1` |
| `gemini` | `POST /models/<model>:streamGenerateContent?alt=sse` | `https://generativelanguage.googleapis.com/v1beta` |

`openai` works with any server that offers Chat Completions (vLLM, Ollama, OpenRouter, LiteLLM): set `api_base` to its `/v1` URL. `effort` is passed through as Anthropic's `effort`, OpenAI's `reasoning_effort` or Gemini's `thinkingLevel`, so it must be a value the model accepts; leave it out to use the model's default. `fallbacks` only applies to Anthropic.

The session is stored in a provider-neutral format (`crates/llm/src/conversation.rs`), so you can change `provider` and restart without losing the conversation. Each adapter in `crates/llm/src/providers/` translates it into its API's format and back. Data that only one provider understands, such as thinking signatures, is kept with the block and sent back only to that provider. Thinking from another provider is still shown, but isn't sent, and Gemini gets a placeholder signature for tool calls it didn't make. Sessions saved before this format was introduced can't be loaded: delete `session.jsonl`.

Both binaries read `package/agent.toml` (relative to the working directory) by default. To use another file, pass the path as the runner's first argument, or `-c <path>` to `ui-linux`.

In `ui-linux chat`, a line entered while the agent is working is queued: the chat says so, and the agent reads it before its next model call, so you can steer it mid-turn. Piped input waits instead: each line is sent once the previous turn finishes, and the client exits when the input ends. That makes it handy for scripted tests, for example `printf 'hello\n' | cargo run --bin ui-linux -- chat`.

`ui-linux ask "<message>"` sends one message, prints the text of the reply to stdout without the thinking, and exits when the turn is done. If the agent is busy, the message waits in the queue and only the reply to it is printed. Notices and errors during the turn go to stderr. The runner keeps running, so this is the one to use from scripts.

`ui-linux send "<message>"` sends one message and exits once the runner has accepted it, without waiting for the reply. It then tells the runner it has detached and won't come back. The runner refuses any further messages, finishes the turn, including every tool call, saves it to the session, and exits. On the ESP32 the chip restarts instead. A message sent while the agent is busy is queued, and counts as accepted. The client exits with an error, and the runner keeps running, if the message is refused, for example because another client already detached.

## Behaviour

- Replies stream token by token. The model's summarised thinking appears in grey italics.
- While the agent is working, a message you send is queued: the page shows it waiting under the conversation until the agent reads it, before its next model call.
- There is one client at a time: a new window takes over the session and the old one is told so. Reloading or reopening the page replays the history, including a reply that is still streaming.
- Requests use adaptive thinking, automatic prompt caching, and server-side `fallbacks: "default"`, which retries on another model if a request is declined. A refusal that can't fall back is discarded and shown as a notice.

## Testing

`script/install-dev-deps.sh` installs the toolchain, targets and tools the build needs. `script/check.sh` runs formatting, lints and all tests, then builds every binary, including the wasm page and the ESP32 cross compile. It runs the unit tests under `cargo llvm-cov` and fails if they cover less than 99% of lines or regions; the uncovered lines are listed in its output.

`cargo test` also runs `crates/e2e/tests/end_to_end.rs`. That test builds the real `runner` (with the `stub` feature) and `ui-linux` binaries and the wasm page. Most tests run the runner on the stub model: a `[stub]` section in `agent.toml` names a JSON script of replies and a file that the runner appends each model call to, as JSON Lines, with the messages and tools it was given and the reply. A scripted human then chats through `ui-linux chat` and through the page in headless Firefox, and the test checks what each interface renders and what the model was sent. One test instead points the runner at a fake Anthropic API (`crates/e2e/src/fake_anthropic.rs`), so the HTTP path and credentials are exercised too. Another test checks that the runner refuses a browser connection from a foreign origin and admits the served page's. `crates/e2e/tests/agent_tree.rs` runs seven runners as a tree, each on its own stub: the lead asks two agents, each of which asks two more, every agent waits for its helpers with `wait_for_agents`, and the test checks that each request reaches its agent and each answer comes back up to the one that asked. It needs `trunk` and `firefox` on the `PATH`.

## Embedded targets

### Raspberry Pi Zero 2 W

The Linux runner cross compiles to a static binary. `cargo zigbuild` uses zig as the C cross compiler that `aws-lc-sys` needs:

```sh
cargo zigbuild --release -p runner-linux --target aarch64-unknown-linux-musl
scp target/aarch64-unknown-linux-musl/release/runner package/agent.toml pi@<pi>:
```

### ESP32-C3

The firmware takes its secrets when it is built, and they end up inside the image:

```sh
export WIFI_SSID=... WIFI_PASSWORD=... ANTHROPIC_API_KEY=...
export ANTHROPIC_CA_CERT=/path/to/root-ca.der   # DER root certificate of api.anthropic.com's chain
cd crates/runner-esp32
cargo run --release                             # flashes with espflash and opens the serial monitor
```

The serial log prints the device's address once DHCP is done; point `ui-linux chat` or the web page (with `?runner=ws://<address>:7801/ws`, or through `runner_url`) at `ws://<address>:7801/ws`. The page's origin must be in `[clients].allowed_origins` when the firmware is built. It reads `[agent]`, `[esp32]` and `[clients]` from `package/agent.toml` at build time, and a broken file fails the build.

The build embeds the key and CA certificate of the provider set in `agent.toml`: `ANTHROPIC_API_KEY` and `ANTHROPIC_CA_CERT`, `OPENAI_API_KEY` and `OPENAI_CA_CERT`, or `GEMINI_API_KEY` and `GEMINI_CA_CERT`. Only Anthropic has been tried on the chip. Gemini's certificate names a wildcard host (`*.googleapis.com`), which embedded-tls's Common Name check may reject.

Without the CA certificate, the device refuses to call the API rather than connecting without verification. To find the right root, run `openssl s_client -connect <api host>:443 -showcerts` on a network without a TLS-inspecting proxy, then convert the last certificate in the chain with `openssl x509 -outform der`. embedded-tls checks the chain, and checks the hostname against the certificate's Common Name only (not its alternative names). The chip has no clock, so it doesn't check expiry. TLS 1.3 only.

Limits on the chip:

- The session is kept in RAM (`MemoryStore`), so a restart loses it.
- `[esp32].max_tokens` replaces `[agent].max_tokens`, because a whole reply is held in memory.
- Running out of heap is the one failure that can't be returned as an error. The panic handler prints a backtrace and restarts the chip, and so does any startup error, after a 10 second pause.

The core `runner` crate must keep building without `std`. The C3 has no atomic compare-and-swap, so the core shares state through `&'static` references instead of `Arc`, and its locks come from `embassy-sync`. Its network stack is not `Send`, so the firmware turns off the core's default `send` feature, which makes the platform traits drop their `Send` bounds.

## Reading files (Linux)

Set `read_folder` under `[runner]` in `package/agent.toml` and the Linux runner gives the agent a `read` tool. It reads a text file, with numbered lines and an optional `offset` and `limit`, or lists a folder, and takes paths relative to that folder; the agent is never told the folder's real location. Absolute paths and `..` steps that climb above the folder are refused without touching the disk. Any other path is resolved (following symbolic links) and refused unless it ends up inside the folder; anything that is not a regular file or a folder is refused too. One read returns at most 256 KiB.

## Reading service logs (Linux)

Set `service_logs = true` under `[runner]` and the Linux runner gives the agent a `service_logs` tool. It takes a systemd unit name (`service`), reads from the `end` (the newest lines, the default) or the `start` (the oldest), and returns at most `limit` lines (200 by default), always oldest first, through `journalctl`. The agent sees only what the runner's user may read in the journal; add that user to the `systemd-journal` group to show it every service's logs. Unit names may only hold letters, digits and `: - _ . @ \`, so globs and anything that looks like an option are refused. One read returns at most 256 KiB.

## Reading service status (Linux)

Set `service_status = true` under `[runner]` and the Linux runner gives the agent a `service_status` tool. It takes a systemd unit name (`service`) and runs `systemctl show` for a fixed set of properties, returning the unit's description, its active and sub state and since when, whether it is enabled, its result, its main PID, how its main process last ended (exit status or signal), its restart count, and its current memory, CPU time and tasks. Unit names are checked as for `service_logs`.

## Asking other agents (Linux)

List other runners under `[[peers]]`, each with a `name`, the `url` of its WebSocket, a `description` the agent reads, and an optional `deadline_seconds` (600 by default), and the Linux runner gives the agent an `ask_agent` tool. It takes an `agent` and a `message`, and returns at once: the agent carries on, or ends its turn to wait. The runner connects to that agent, resets its conversation, sends the message and collects the text of its reply. The reply then arrives as a message from that agent, queued like a message from you and marked with its name in the chat and on the page. If the other agent refuses, hangs up, cannot be reached or misses its deadline, a message saying so arrives instead, so the agent is never left waiting. An agent takes one request at a time. With it comes a `wait_for_agents` tool, which waits until every agent asked has answered, or only the `agents` it lists, so the agent can collect the replies before it hands control back to you. Their replies then arrive as messages as usual. A message from you ends the wait early, and the tool result says who is still outstanding. A runner told to detach waits for every reply it asked for, and reads them, before it stops.

Because each request resets the other agent's conversation, and a new client takes over a runner, give each peer a runner of its own. Agents can have peers of their own, so they can form a tree; avoid loops, as nothing stops one.

## Waking later (Linux and ESP32)

Both runners give the agent a `wake_after` tool (`crates/runner/src/tools/wake_after.rs`). It takes `seconds` (1 to 86400) and a `note`, and returns at once. When the time is up, a message from `timer` carrying the note is queued like any other message, so it starts a new turn if the agent is idle. A message that arrives sooner wakes the agent as usual, and the wake-up still comes later. At most 8 may be set at once. They live in memory only, so a restart forgets them. A runner told to detach waits for every wake-up it set before it stops.

While the agent waits for work, the ESP32 turns on Wi-Fi modem power saving (`Minimum`: the radio sleeps between DTIM beacons), and turns it off when a turn starts. It stays connected and still hears clients, a beacon interval later at most. Deep sleep isn't offered: it drops Wi-Fi and loses the session, which lives only in RAM.

## Network tools (ESP32)

The firmware gives the agent three tools for looking at the network it is on. Use them only on networks you own or may test.

- `discover_devices` (`seconds`, 1 to 10, default 3) asks over mDNS for the service types on the network, then for the instances of each, then sends an SSDP search. Every device that answers is listed by IP address with its host names, services and descriptive details (TXT keys such as `md` or `ty`, the SSDP `SERVER` and description URL). It needs no multicast group membership: both protocols answer a query from an ordinary port straight back to that port.
- `scan_wifi` lists up to 20 nearby access points, strongest first, with SSID, BSSID, channel, signal and security. The connection may stall for the second or two the scan takes.
- `sniff_stations` (`seconds`, 1 to 60, default 10) puts the radio in promiscuous mode on its current channel and lists every radio it hears: access points (named from their beacons), stations talking to one, and phones probing for networks, each with frame count, average signal and whether its MAC is randomised. Payloads are encrypted, so it sees only headers. It records at most 64 radios and 16 network names. There is no vendor list, to save flash; the tool tells the model that any vendor it names from a MAC prefix is a guess.

## Device status (ESP32)

`chip_status` reports what the chip can read about itself at once: model and revision, CPU clock, station MAC address, the temperature inside the chip (above room temperature, and higher while the radio is busy), uptime, why it last reset (power-on, software restart, watchdog, brownout and so on), heap used and free, and the access point it is connected to with channel, signal and IP address. Slow or unhelpful readings such as stack use and the random number generator are left out. The chip cannot measure its own supply voltage without wiring a pin to it.

## Adding a tool

Linux-only tools live in their own folder under `crates/runner-linux/src/tools/`, each implementing `Tool`; add one to the `Toolbox` in `build_tools` (`crates/runner-linux/src/main.rs`). Every tool implements `Tool` from `crates/runner/src/tools.rs`: a `ToolSpec` (name, description, JSON Schema for its input) and an async `run`. Each platform builds a `Toolbox` from the tools it offers and hands it to `Agent::new`. ESP32 tools live in `crates/runner-esp32/src/tools/`, `no_std` and with their hardware behind a trait so they build and test on the host; add one to the `Toolbox` in `device_tools` (`crates/runner-esp32/src/main.rs`).

The agent loop (`Agent::run_turn` in `crates/runner/src/agent.rs`) already handles a reply that stops for tool use. It runs every tool call, sends all the results back in one user message, and continues until the model stops.

## Adding a provider

1. Add a module under `crates/llm/src/providers/` with a type that implements `Model`, and a `PROFILE` naming its default API base, credential variables, CA certificate variable and how to build the model.
2. Add a variant to `Provider` in `crates/llm/src/providers/mod.rs`, with its config name, and return its `PROFILE` from `Provider::profile()`.

Nothing outside that folder needs to change, apart from listing the provider in this README and in `package/agent.toml`.


## To do

- Try the ESP32 network tools on a real board. So far they have only been unit tested and built.
- `sniff_stations`: check that promiscuous mode works while the device stays connected to Wi-Fi, and that it doesn't drop the connection.
- `discover_devices`: check that devices answer mDNS queries sent from an ordinary port rather than 5353 (legacy unicast). Replies too big for one packet are lost, because the network stack doesn't reassemble IP fragments.
- `scan_wifi`: check how long the connection stalls while a scan runs.
- Wi-Fi power saving: measure the current drawn while idle, and check clients still connect promptly.
- `chip_status`: check the temperature sensor reads sensibly alongside the radio, and that a software restart reports as one.
