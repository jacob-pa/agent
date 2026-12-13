# Architecture

How the provider, the runner and the UIs connect, and who runs the agent in each mode. Why each piece is built the way it is lives in [`decisions.md`](decisions.md).

## Roles

- **Provider**: the model's API (Anthropic, OpenAI or Gemini), reached over HTTPS through the `llm` crate.
- **Runner**: a device that has tools: a Linux machine (`runner-linux`) or an ESP32-C3 (`runner-esp32`, on `runner-embedded`). In autonomous mode it also holds the session and runs the agent loop (`runner`).
- **UI**: the terminal chat and the web page (`ui-linux`, `ui-web`, sharing `ui-lib`). Today it only shows what the runner sends. In driven mode it will run the agent loop.
- **Peers**: other runners that a runner asks for help with `ask_agent`, as one client of theirs.

## Modes

### Autonomous: provider ↔ runner ↔ UI (today)

```
provider ◄─HTTPS─ runner ◄─WebSocket─ UI
                    │
                    └─WebSocket─► peer runners (ask_agent)
```

The runner owns the session and runs the loop. It calls the provider, runs its tools and broadcasts every change to its client. The UI is stateless: it connects, receives the history and sends the user's messages. It can drop and reconnect without losing anything. One client at a time: a new one replaces the old. The runner keeps working with no UI connected, waking itself with `wake_after` and `wake_at`. It needs internet access and the provider's key and CA certificate.

### Driven: provider ↔ UI ↔ runners (planned)

```
provider ◄─HTTPS─ UI ◄─WebSocket─► runner A
                    └─WebSocket─► runner B
```

The UI owns the session and runs the loop, and calls tools on one or more runners. A runner then needs no internet access, no provider key and no TLS client to the provider. It can sit on an isolated network bridged by the UI, and the firmware shrinks. The agent stops when the UI stops. See [`tasks/todo/ui-drives-runners.md`](tasks/todo/ui-drives-runners.md).

A runner is configured for autonomous mode, driven mode or both. A runner that does both runs its own loop and also serves its tools to a UI that drives it.

## Links

- **UI ↔ runner**: protobuf messages ([`ui-protocol/messages.proto`](../crates/ui-protocol/messages.proto)) in binary WebSocket frames. The UI dials `ws://<runner>/ws`. Each side's rules are a sans-io state machine in `ui-protocol`: `server::Server` on the runner and `client::Client` in each UI.
- **Runner ↔ peer**: the same protocol. The asking runner is the client, and opens one connection per request.
- **Runner or UI ↔ provider**: HTTPS with server-sent events, through `llm`'s shared transport.
- **Security today**: the UI and peer links are plain `ws://`, with no encryption or authentication. Browsers are admitted only from `[runner].allowed_origins`. Mutual TLS for both links: [`tasks/todo/mutual-tls.md`](tasks/todo/mutual-tls.md).

## From prototype to product

The modes support a planned path for building new hardware:

1. **Seed runner**: a small firmware with generic hardware bindings.
2. **Scripted runner**: the agent writes Lua tools for the device as it explores it ([`tasks/todo/lua-scripting.md`](tasks/todo/lua-scripting.md)).
3. **Product**: once the behaviour is known, the scripts and their call log become the spec for plain Rust tools. The new image goes on the device over the air ([`tasks/todo/ota-updates.md`](tasks/todo/ota-updates.md)), with or without an agent.
