# As a developer I can build the ESP32-C3 firmware as an executor so that a board needs no provider key, CA certificate or TLS client

Follows [`ui-drives-runners.md`](../done/ui-drives-runners.md), which added the executor protocol and `runner::executor::serve`, and the `executor` binary for Linux (`crates/runner-linux/src/executor.rs`). This is the same for the chip. It shrinks the image, which [`ota-updates.md`](ota-updates.md) needs.

## Design already decided
- A different build, not a mode: a Cargo feature `executor` on `runner-esp32` (and `runner-embedded` where needed) swaps the agent for `runner::executor::serve`. No runtime setting, and no "both".
- It serves `/tools` on `[executor].listen_port` (picoserve WebSocket, beside `ClientServer` in `crates/runner-embedded/src/websocket.rs`), using `runner::executor::serve` with the same `binary_sink` and `frames` as `Client`.
- Tools: the ones that need the device, from `runner_embedded::firmware::device_tools`: `network`, `discover`, `scan`, `sniff`, `status`, `time`, `files`, `memory`. Not `wake_after`, `wake_at`, `ask_agent` or `shutdown`: they need the agent, and they run on the host. `shutdown` on a device is [`shutdown-on-board.md`](shutdown-on-board.md).
- No `[agent]` section, no `Hub`, no `Session`, no `llm` provider code, no API key or CA certificate at build time. `crates/runner-esp32/build.rs` must not require them with the feature on, and `package/esp32.toml` needs an executor variant of the file or a section for it.
- `crates/runner-embedded/src/firmware/mod.rs` builds its tools from a `Hub` now; split the part that does not need one.

## Constraints
- The C3 has no atomic compare-and-swap, so use the `leak` and `embassy-sync` patterns of the rest of `runner-embedded`. `runner::executor::serve` already needs only `embassy_futures`.
- `script/check.sh` must build both firmwares, run `espflash save-image` on both and check each fits its partition.
- Add the executor to the demo only if the host can run it; the chip cannot, so `crates/runner-embedded` tests it over its loopback stack, like `websocket.rs`.

## Acceptance criteria
- Given the firmware built with `executor` and no provider key or CA certificate, when `script/check.sh` builds it, then it builds.
- Given that build, when the image is compared with the autonomous build (the upper bound), then it is smaller, and both sizes are recorded in `docs/decisions.md`.
- Given an executor build on a network, when a `ui-linux host` lists `[executors.board] url = "ws://<address>:<port>/tools"`, then the model is offered `board_<tool>` for each tool in its config.
- Given the `runner-embedded` tests, when the tool server is given a call, a cancel and a bad frame, then each is answered or ignored as in `runner::executor`'s tests.
