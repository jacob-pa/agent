# agent

A minimal single-session Claude agent in Rust, split into three parts that share one wire protocol:

| Crate | What it is |
|---|---|
| `crates/runner` | Owns the session, calls `POST /v1/messages` (streaming), runs the agent loop, and will run tool calls (`src/tools.rs`). Serves one WebSocket client on `127.0.0.1:7801`. Saves the history to `session.json` after every message. |
| `crates/ui` | Front ends, with no state of their own. `ui web` is an HTTP server on `127.0.0.1:7800` that serves the chat page and relays its WebSocket to the runner. `ui terminal` is a chat in your terminal that connects to the runner directly. |
| `crates/web` | The chat page: Rust compiled to wasm (web-sys) and built with `trunk`. |
| `crates/protocol` | The JSON messages exchanged between browser and runner. |

## Run

```sh
ant auth login                 # or: export ANTHROPIC_API_KEY=...
(cd crates/web && trunk build --release)
cargo run --bin runner         # terminal 1
cargo run --bin ui -- web      # terminal 2, then open http://127.0.0.1:7800/
# or, instead of the browser:
cargo run --bin ui -- terminal
```

`package/agent.toml` sets the model, effort, system prompt, thinking display, ports and session file. To reset the session, stop the runner and delete `session.json`.

Both binaries read `package/agent.toml` (relative to the working directory) by default. To use another file, pass the path as the runner's first argument, or `-c <path>` to `ui`.

In `ui terminal`, a line entered while the agent is working is not sent. Piped input waits instead: each line is sent once the previous turn finishes, and the client exits when the input ends. That makes it handy for scripted tests, for example `printf 'hello\n' | cargo run --bin ui -- terminal`.

## Behaviour

- Replies stream token by token. The model's summarised thinking appears in grey italics.
- While the agent is working, pressing Enter does nothing, so you can keep typing.
- There is one client at a time: a new window takes over the session and the old one is told so. Reloading or reopening the page replays the history, including a reply that is still streaming.
- Requests use adaptive thinking, automatic prompt caching, and server-side `fallbacks: "default"`, which retries on another model if a request is declined. A refusal that can't fall back is discarded and shown as a notice.

## Testing

`cargo test` also runs `crates/e2e/tests/end_to_end.rs`. That test builds the real `runner` and `ui` binaries and the wasm page, and points them at a fake Anthropic API (`crates/e2e/src/fake_anthropic.rs`). A scripted human then chats through `ui terminal` and through the page in headless Firefox, and the test checks what each interface renders. It needs `trunk` and `firefox` on the `PATH`.

## Adding a tool

1. Add its JSON definition to `Toolbox::definitions()` in `crates/runner/src/tools.rs`.
2. Add a match arm for it in `Toolbox::run()`.

The agent loop (`Agent::run_turn` in `crates/runner/src/agent.rs`) already handles `stop_reason: "tool_use"`. It runs every `tool_use` block, sends all the results back in one user message, and continues until the model stops.
