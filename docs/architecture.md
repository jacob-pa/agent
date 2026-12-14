# Architecture

How the provider, the runner and the UIs connect, and who runs the agent in each mode. Why each piece is built the way it is lives in [`decisions.md`](decisions.md).

## Roles

- **Provider**: the model's API (Anthropic, OpenAI or Gemini), reached over HTTPS through the `llm` crate.
- **Runner**: a device that has tools and runs the agent loop on them: a Linux machine (`runner-linux`) or an ESP32-C3 (`runner-esp32`, on `runner-embedded`). It holds the session (`runner`).
- **Executor**: a device that only runs tools for an agent somewhere else: the `executor` binary of `runner-linux`, or the ESP32 firmware built with `--features executor` (`package/esp32-executor.toml`). It has no session, model or provider key.
- **UI**: the terminal chat and the web page (`ui-linux`, `ui-web`, sharing `ui-lib`). They show what a runner sends. `ui-linux host` also runs the agent itself, with executors' tools (`ui-host`).
- **Peers**: other runners that a runner asks for help with `ask_agent`, as one client of theirs.

## Modes

### Autonomous: provider ↔ runner ↔ UI (today)

```
provider ◄─HTTPS─ runner ◄─WebSocket─ UI
                    │
                    └─WebSocket─► peer runners (ask_agent)
```

The runner owns the session and runs the loop. It calls the provider, runs its tools and broadcasts every change to its client. The UI is stateless: it connects, receives the history and sends the user's messages. It can drop and reconnect without losing anything. One client at a time: a new one replaces the old. The runner keeps working with no UI connected, waking itself with `wake_after` and `wake_at`. It needs internet access and the provider's key and CA certificate.

### Driven: provider ↔ host ↔ executors

```
provider ◄─HTTPS─ host ◄─WebSocket─► executor A
                    └─WebSocket─► executor B
```

`ui-linux host` runs a full runner in-process: the session, the loop, and the tools that need them (`ask_agent`, `wait_for_agents`, `wake_after`, `wake_at`, `memory_*`). Beside those it offers the tools of one or more executors, each named `<executor>_<tool>`. The chat and the page connect to the host like to any runner. An executor needs no internet access, no provider key and no TLS client to the provider, so it can sit on an isolated network the host bridges, and its image is smaller. The agent stops when the host stops. A runner and an executor are different builds, chosen when compiling; there is no mode setting.

The host asks each executor for its tools at startup, and fails if one does not answer. If an executor drops out later, its tools return an error naming it, and work again once the host reconnects. The host dials the executors, as clients dial runners. A call that is dropped, because its turn ended, is cancelled on the executor.

## Links

- **UI ↔ runner**: protobuf messages ([`ui-protocol/messages.proto`](../crates/ui-protocol/messages.proto)) in binary WebSocket frames. The UI dials `ws://<runner>/ws`. Each side's rules are a sans-io state machine in `ui-protocol`: `server::Server` on the runner and `client::Client` in each UI.
- **Host ↔ executor**: `HostMsg` and `RunnerMsg` in the same `messages.proto`: list tools, call, cancel and result, matched by call id, at `ws://<executor>/tools`. They are separate from the UI messages. Sans-io rules in `ui-protocol::tool_host` (`host::Host` and `executor::Executor`); `runner::executor` serves a toolbox with them and `ui-host` is the client.
- **Runner ↔ peer**: the same protocol. The asking runner is the client, and opens one connection per request.
- **Runner or UI ↔ provider**: HTTPS with server-sent events, through `llm`'s shared transport.
- **Security today**: the UI and peer links are plain `ws://`, with no encryption or authentication. Browsers are admitted only from `[runner].allowed_origins`. Mutual TLS for both links: [`tasks/todo/mutual-tls.md`](tasks/todo/mutual-tls.md).

## From prototype to product

The modes support a planned path for building new hardware:

1. **Seed runner**: a small firmware with generic hardware bindings.
2. **Scripted runner**: the agent writes Lua tools for the device as it explores it ([`tasks/todo/lua-scripting.md`](tasks/todo/lua-scripting.md)).
3. **Product**: once the behaviour is known, the scripts and their call log become the spec for plain Rust tools. The new image goes on the device over the air ([`tasks/todo/ota-updates.md`](tasks/todo/ota-updates.md)), with or without an agent.
