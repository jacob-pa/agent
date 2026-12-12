# As a developer I can have the UI run the agent and use the tools of one or more runners so that runners need no internet access and one agent can control several devices

This is "driven mode" in [`docs/architecture.md`](../../architecture.md): provider ↔ UI ↔ runners. In driven mode:
- the UI side holds the session, calls the provider and runs the agent loop
- runners only serve their tools

A driven runner needs no provider key, CA certificate or provider TLS. That shrinks the ESP32 image, which [`ota-updates.md`](ota-updates.md) needs. The runner can sit on a network with no internet that the UI bridges. Autonomous mode (today) must keep working. A runner is configured for autonomous mode, driven mode or both.

## Current state

- The runner owns the session and the loop: `runner::agent::Agent`, `runner::hub::Hub`, and `ui_protocol::server::Server` for the protocol rules. Clients are stateless views ([`docs/decisions.md`](../../decisions.md), "Structure").
- Tools implement `runner::tools::Tool` (`crates/runner/src/tools/mod.rs`) and are grouped into kits (`ToolKit`) turned on by `[tools.<kit>]` sections.
- The wire format is `crates/ui-protocol/messages.proto` (protobuf over binary WebSocket frames, generated with buffa). The firmware uses it too, so it stays `no_std`.
- `runner`, `llm` and `ui-protocol` are `no_std`. `Agent::new` takes a `Model` built by `llm::build_model`.

## Design already decided

- **Tool-host messages** are added to `messages.proto`: list tools (name, description, input schema), call a tool (call id, name, input JSON), result (call id, output or error), cancel. They get their own sans-io state machine in `ui-protocol`, tested like `client::Client` and `server::Server` (`crates/ui-protocol/tests/client_and_server.rs`).
- **The driving side reuses the existing agent.** The UI host runs an `Agent` and `Hub` in-process. Each remote tool is a `Tool` impl that forwards calls over the tool-host link. The terminal chat and the page stay plain views of that hub. This keeps the UI parity rule cheap and reuses the session, queueing and history logic unchanged. First host: `ui-linux` (both `chat` and `web` sit on it).
- **Several runners.** Each runner is named in the UI's config. Its tools are listed to the model as `<runner>_<tool>`, so names stay unique. A runner that disconnects has its tools refused with a clear error until it is back.
- **Runner config.** Add a setting in `[runner]` (and `package/esp32.toml`): `mode = "autonomous" | "driven" | "both"`. A driven-only build may drop the `llm` provider code behind a Cargo feature, so the firmware shrinks. Record the image size before and after.
- **Who dials whom.** First version: the UI dials the runner's address, as clients do today. A runner dialling out to the UI is wanted later. It suits NATs and the C3, whose TLS stack is client-only ([`mutual-tls.md`](mutual-tls.md)). Keep the link code direction-agnostic so that can be added.

## Open questions to settle and record in `docs/decisions.md`

- Can the agent loop also run inside the web page (wasm)? It would call the provider from the browser with the `anthropic-dangerous-direct-browser-access` header, holding the key in the page. The goal is a hosted page that needs no install. Note: a page served over `https://` cannot open `ws://` to a LAN device (mixed content). That path needs Web Serial (USB) and is a separate task.
- Where the driven session is stored on the UI host (a session file in `[ui]`).

## Work

- Protocol messages and state machine in `ui-protocol`, with unit and random-walk tests.
- A tool-host server in `runner` shared by both runners (like `runner::connection`), plus `mode` handling in `runner-linux` and `runner-esp32`.
- A remote-tool adapter and multi-runner config in `ui-linux` / `ui-lib`.
- The e2e demo: a `ui-linux` host driving two stub runners (the demo already starts a second runner, `helper`). Add a keyword rule in `crates/e2e/src/keyword_model.rs` that calls a tool on each, and test it in `tests/demo.rs`.
- Update `docs/architecture.md`, `docs/decisions.md`, `package/agent.toml`, `package/esp32.toml` and the crate docs.

## Acceptance criteria

- Given a runner with `mode = "driven"` and no provider key, when a UI host configured with it starts, then the model is offered that runner's tools, prefixed with its name.
- Given a UI host driving runners A and B, when the user asks for something needing a tool on each, then each call runs on the right runner and the results reach the model.
- Given runner B disconnects mid-session, when the model calls one of B's tools, then it gets an error naming B, and A's tools keep working. When B reconnects, its tools work again.
- Given a long tool call, when the user interrupts or the turn is cancelled, then the runner receives a cancel.
- Given a runner with `mode = "autonomous"`, when it runs, then everything behaves as today.
- Given a runner with `mode = "both"`, when a UI drives it while its own agent is idle, then both work, and the runner refuses tool calls that clash with a turn it is running (or the rule chosen is recorded).
- Given the terminal chat and the web page, when either is attached to a driving UI host, then both show the same session and controls (parity).
- Given the ESP32 firmware built driven-only, when `script/check.sh` builds it, then it is smaller than the autonomous build, and the figures are recorded.
