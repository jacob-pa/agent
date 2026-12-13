# As a developer I can let the agent write, run and save Lua scripts as new tools on a runner so that it can quickly try out new hardware and keep what works

This is stage 2 of the path in [`docs/architecture.md`](../../architecture.md) ("From prototype to product"):
- a seed runner with generic hardware bindings
- the agent explores the device and writes small Lua tools for it
- later, the scripts and their call log become the spec for plain Rust tools, flashed by [`ota-updates.md`](ota-updates.md)

Scripts must run **with no compile step**, on the device itself, in autonomous mode. They must also work when a UI drives the runner ([`ui-drives-runners.md`](../done/ui-drives-runners.md)).

## Design already decided

- **Lua 5.4, the real C implementation.** LLMs write Lua well. Rhai was rejected because models know it less well. Pure-Rust Lua VMs (`piccolo`, `hematita`) were rejected as experimental or abandoned. MicroQuickJS (JavaScript) is the fallback if the Lua output turns out shaky. Record this in `docs/decisions.md`.
- **ESP32 (`no_std`, esp-hal, no libc).** Build the Lua core from source with `cc` and clang targeting `riscv32imc`, against picolibc headers. Then:
  - Route `lua_newstate`'s allocator to the `esp_alloc` heap, with a hard byte cap per state.
  - Take `setjmp`/`longjmp` and the missing libc functions from picolibc or the chip's ROM.
  - Write a thin FFI layer of our own, since `mlua` needs std; reusing `mlua-sys`'s declarations is fine.
  - Expect about 150 KB of flash and 20–40 KB of heap per state. Check this against `HEAP_BYTES` in `crates/runner-esp32/src/main.rs` and the image size check.
  - Add the toolchain to `script/install-dev-deps.sh`.
- **Linux.** `mlua` with Lua 5.4 vendored, exposing the same bindings.
- **Sandbox.** Open only `base` (minus `load`/`dofile`/`loadfile`), `string`, `table`, `math` and `utf8`, never `io`, `os` or `debug`. Cap memory in the allocator. Set an instruction budget with a `lua_sethook` count hook. A script over its budget or its memory cap is stopped with an error the model can read, and the runner stays up.
- **One hardware API for Lua and Rust.** Put the hardware behind Rust traits (`Gpio`, `I2c`, `Spi`, `Pwm`, `Adc`, `Timer`, plus `files` through the existing files kit), implemented by `runner-esp32` and mocked in tests. Lua bindings are thin wrappers over these traits, and later native tools call the same traits. That turns stage 3 into a near line-by-line translation. Radio bindings come later in the same way. Pins the firmware needs itself (USB, flash, the radio) are refused.
- **Tools given to the model** (a new `lua` kit turned on by `[tools.lua]`):
  - `lua_run`: run a snippet with JSON input and get its result and printed output
  - `lua_tool_save`: name, description, input JSON schema and source
  - `lua_tool_list`
  - `lua_tool_delete`
- **Saved scripts become tools.** They are listed to the model beside the built-in tools from the next model call. They live in the `files` partition (Linux: a folder from `[tools.lua]`) with a manifest of name, description, schema and `api` version, so firmware updates keep them.
- **Versioned binding API.** The runner states the binding API version it supports, and each saved script declares the version it was written for. Adding a function needs no new version. Removing or changing one bumps the version. At startup the runner lists saved scripts it can't run and tells the model, instead of failing.
- **Call log.** Each call of a saved tool (input, output, errors, duration) is appended to a bounded log in `files`. The UI can fetch it with the scripts as the spec and test fixtures for the Rust rewrite.

## Work

- A Lua host crate, or a module in `runner` behind a trait, so the kit's logic is testable on the host.
- The hardware traits and their ESP32 implementations, with mocks (`autospy`) for unit tests.
- Build plumbing for the firmware, plus `script/check.sh` coverage: clippy on all targets, unit tests and the image size check.
- The e2e demo: enable `[tools.lua]`, and add a keyword rule in `crates/e2e/src/keyword_model.rs` that saves a script tool and then calls it, exercised in `tests/demo.rs`.
- Update `docs/decisions.md`, `package/agent.toml`, `package/esp32.toml` and the crate docs.

## Acceptance criteria

- Given a runner with `[tools.lua]`, when the agent calls `lua_run` with `return input.a + input.b` and `{"a": 2, "b": 3}`, then it gets `5`.
- Given a script with an endless loop, when it runs, then it is stopped at its instruction budget with a readable error, and the runner keeps serving.
- Given a script that allocates without bound, when it runs, then it stops at its memory cap with an error, and the ESP32 does not panic.
- Given a script that tries `io.open`, `os.execute` or `load`, when it runs, then those are unavailable.
- Given the agent saves a tool `blink(pin, times)` that uses the GPIO binding, when the next model call is made, then `blink` is offered as a tool with its schema, and calling it drives the pin (checked with the mock on the host, and on a real board).
- Given saved tools, when the runner restarts or its firmware is updated, then they are still offered.
- Given a saved tool declaring an `api` version the runner no longer supports, when the runner starts, then that tool is not offered and the model is told why.
- Given saved tools have been called, when the UI fetches the call log, then each call's input, output and duration is there, and the log stays within its size bound.
- Given the ESP32 firmware with Lua, when `script/check.sh` runs, then it builds, fits its partition and passes coverage.
