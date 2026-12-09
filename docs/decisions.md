# Design decisions

## Structure

**The runner owns the session, and the front ends are stateless.**
The runner holds the conversation and runs the agent loop; the terminal and web UIs only render what it sends. A client can reconnect or be replaced without losing anything, and the runner can live on a device without a screen.

**One client at a time; a new client replaces the old one.**
A single-session agent has no need for several writers, and this stops two windows from talking over each other.

**The wire protocol lives in its own crate (`protocol`).**
The runner, terminal UI and wasm page share these types, so they can't drift apart. It is `no_std` so the firmware can use it too.

## Portability

**The core `runner` crate is `no_std` + `alloc`.**
So the same agent runs on constrained devices (ESP32-C3) as well as on Linux. Each platform supplies a minimal `main` of its own.

**Everything platform-specific sits behind a trait.**
This keeps tokio, reqwest and axum out of the core, and makes every piece replaceable with a test double.

**`Http` pushes the response body into a `BodySink` instead of returning a stream.**
On the ESP32, the TCP and TLS buffers are borrowed from the request's stack frame, so a `'static` byte stream can't be returned. Pushing chunks works on both platforms.

**State is shared as `&'static` (leaked once at startup), not `Arc`.**
The ESP32-C3 (`riscv32imc`) has no atomic compare-and-swap, so `Arc` isn't available. The app lives as long as the process, so leaking it costs nothing.

**Locks and signals come from `embassy-sync`, backed by `critical-section`.**
It works without `std` or atomics, and on both tokio and embassy executors.

**There is a custom heap-backed `Broadcast` with lag detection.**
`tokio::sync::broadcast` isn't available in `no_std`. A client that falls behind is resent the full state, so it can never hold an inconsistent view and nothing has to track what each client missed.

**A default `send` feature controls the `Send`/`Sync` bounds (via `MaybeSend`/`MaybeSync`).**
Linux needs `Send` for tokio's multi-threaded runtime. The embassy network stack is `!Send`, so the firmware turns the feature off.

## Storage

**The session is stored as append-only records: JSON Lines on Linux, RAM only on the ESP32.**
Appending one message at a time is cheap and survives a crash: a partial last line is dropped on load. ESP32 persistence is undecided; it keeps the session in RAM for now.

**A message that fails to save is retried or rolled back, never silently lost.**

## Errors

**Panics are avoided; errors are returned, and a failure ends the turn but not the session.**
A device in the field must be able to report a failure, not just stop, and one bad API call shouldn't cost the conversation. Panics remain only where nothing sane is left (out of heap memory).

**Input from outside is capped.**
SSE event size, content block count and backoff arithmetic are bounded so bad data can't exhaust memory or cause a panic.

## Targets

**The Pi Zero 2 W gets a static `aarch64-unknown-linux-musl` binary built with `cargo zigbuild`.**
It is the same Linux runner, with nothing extra to install on the Pi. Zig supplies the C cross compiler that `aws-lc-sys` needs.

**The ESP32-C3 uses the esp-hal 1.2 family, embassy, reqwless + embedded-tls, and picoserve.**
These crates are pure Rust and async, and need no ESP-IDF. esp-hal stays on 1.2 until esp-radio supports 1.3.

**The firmware crate sits outside the workspace.**
It only builds for the chip, with its own target, linker script and dependencies. Keeping it separate stops it from breaking host builds and tests.

**The firmware's secrets and config are fixed at build time.**
The device has no file system or setup UI yet. `agent.toml` is converted to JSON in `build.rs`, because the `toml` crate needs atomics the C3 lacks, and this way a broken config fails the build, not the boot. The catch is that the API key is embedded in the image.

**On the device, TLS must verify against a CA supplied at build time; there is no insecure fallback.**
Sending an API key over an unverified connection isn't acceptable. Known gaps: the chip has no clock, so certificate expiry isn't checked, and embedded-tls checks the hostname only against the certificate's Common Name.

**On a fatal error or panic, the firmware restarts the chip.**
An unattended device is more useful restarted than halted.

**On the device, `[esp32].max_tokens` replaces `[agent].max_tokens`.**
A whole reply is held in RAM, and the C3 has about 300 KiB in total.

## Testing

**The end-to-end test runs the real binaries against a fake Anthropic API.**
So the terminal UI and web page are tested as a user would use them, without network access or cost.
