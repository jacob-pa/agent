# As a developer I can have the UI run the agent and use the tools of one or more executors so that devices need no internet access and one agent can control several devices

This is "driven mode" in [`docs/architecture.md`](../../architecture.md): provider ↔ host ↔ executors. The host (`ui-linux host`) holds the session, calls the provider and runs the agent loop. Executors only run tools. The decisions are in [`docs/decisions.md`](../../decisions.md), "Driven mode".

Done:
- `ui-protocol`: `HostMsg` and `RunnerMsg` in `messages.proto`, and the `tool_host::host::Host` and `tool_host::executor::Executor` state machines, with unit tests and a random-walk test (`tests/tool_host.rs`).
- `runner::executor::serve`: serves a `Toolbox` over the link, one call at a time, with cancel.
- `runner-linux`: a library with the `runner` and `executor` binaries; `Deps.hub` is optional.
- `ui-host`: `ExecutorLink` (many callers, cancel on drop, disconnect errors naming the executor) and `RemoteTool`.
- `ui-linux host`: runs `runner_linux::drive` with the `[executors.<name>]` of the config file, redialling dropped executors.
- The e2e demo: executors `alpha` and `beta` driven by a `ui-linux host`, with keyword rules in `keyword_model.rs` and a test in `tests/demo.rs`.

Left for other tasks:
- [`esp32-executor.md`](../todo/esp32-executor.md): the chip's executor build, and the image size against the autonomous build.
- [`web-agent-loop.md`](../todo/web-agent-loop.md): the same host in the page (wasm), with `localStorage` for the session.
- An executor dialling out to the host, for NATs and the C3's client-only TLS stack ([`mutual-tls.md`](../todo/mutual-tls.md)). The link code takes any sink and stream of frames, so this needs only a listener on the host.

## Acceptance criteria
- Given an executor and a UI host configured with it, when the host starts, then the model is offered that executor's tools, prefixed with its name. (`ui-linux` `executors` tests, e2e demo.)
- Given a host driving executors A and B, when the user asks for something needing a tool on each, then each call runs on the right executor and the results reach the model. (e2e demo.)
- Given executor B disconnects mid-session, when the model calls one of B's tools, then it gets an error naming B, and A's tools keep working. When B reconnects, its tools work again. (`ui-host` `link` tests, `ui-linux` `executors` tests.)
- Given a long tool call, when its turn is cancelled, then the executor receives a cancel and drops the call. (`ui-host` `link` tests.)
- Given the `runner` binary, when it runs, then everything behaves as before.
- Given the terminal chat and the web page, when either is attached to a host, then both show the same session and controls: the host is a runner to them.
