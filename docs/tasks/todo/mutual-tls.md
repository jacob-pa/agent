# As a developer I can connect UIs and runners, and runners to each other, over mutual TLS so that only paired devices can read or drive an agent

Today the UI ↔ runner link and the runner ↔ runner link (`ask_agent`) are plain `ws://`, with no encryption or authentication ([`docs/architecture.md`](../../architecture.md), "Links"). Anyone on the path can read the conversation, and anyone who reaches a runner's port can drive it. Browsers are held back only by `[runner].allowed_origins`, and other clients are let in. That is fine on one machine, but not across a network. It matters more once a UI can drive runners and push firmware ([`ui-drives-runners.md`](../done/ui-drives-runners.md), [`ota-updates.md`](ota-updates.md)). The provider link is already HTTPS and is out of scope: providers don't take client certificates.

## Design already decided

- **Mutual TLS on both links.** Each side presents a certificate and checks the other's against a trusted set. A peer that can't present a trusted certificate is refused before any protocol message.
- **Pairing.** Use a small private CA, or pinned self-signed certificates per device. Pick one and record it in `docs/decisions.md`. Provisioning must work for the ESP32, where secrets are baked in at build time (`crates/runner-embedded/src/secrets.rs`, the `build.rs` pattern used for the provider CA certificate), and for Linux, where paths go in `package/agent.toml`. Keys stay out of the repo.
- **Config.** `wss://` URLs, plus certificate, key and trust settings in `[runner]`, `[ui]` and each `[tools.agents.<name>]`. Plain `ws://` remains allowed only for `127.0.0.1`, and the runner keeps warning at startup when it listens on a network address.

## Constraints and gaps

- **ESP32 as a TLS server.** `embedded-tls` (used for the provider) is client-only, and the WebSocket is served by picoserve in plain text (`crates/runner-embedded/src/websocket.rs`). Options:
  - The C3 dials out as the TLS client. This fits driven mode, where the runner dials the UI.
  - Find or build a TLS 1.3 server for `no_std` that fits the heap. `HEAP_BYTES` is 160 KB plus 64 KB reclaimed, in `src/main.rs`.

  Decide and record why. Check that `embedded-tls` supports client certificates.
- **The web page.** A browser can't present a client certificate from wasm. It can only rely on one installed in the browser or OS. Options:
  - The page's own server (`ui-linux web`) terminates mTLS toward the runner.
  - A pairing token, sent after `wss://`, for browsers.

  If parity is impossible, record why in `docs/decisions.md` (UI parity rule).
- **Linux.** tokio-tungstenite with rustls, in `runner-linux`, `ui-linux` and the `ask_agent` `Link`.
- The ESP32 has no clock, so certificate expiry can't be checked there, as with the provider today. Say so.

## Work

- TLS setup for each transport behind the existing socket traits, so `runner::connection`, `runner::peer::relay` and `ui_lib::async_client` stay transport-agnostic and testable.
- A script or documented steps to create the CA or certificates and pair a new device.
- The e2e tests and demo run over mTLS with throwaway certificates generated at test time, plus a test that an untrusted client is refused.
- Update `package/agent.toml`, `package/esp32.toml`, the crate docs and `docs/decisions.md`.

## Acceptance criteria

- Given a runner configured for mTLS, when a UI with a trusted certificate connects, then the session works as it does today.
- Given the same runner, when a client with no certificate or an untrusted one connects, then the TLS handshake fails and no protocol message is exchanged.
- Given two runners paired as peers, when one calls `ask_agent`, then the request travels over mTLS and the answer comes back. With an unpaired peer, it fails with a clear error.
- Given an ESP32 runner, when it is reached by (or reaches) a paired UI over mTLS, then the link works within the C3's heap.
- Given a runner listening on a network address with plain `ws://`, when it starts, then it warns, as it does today.
- Given the web page, when it connects to a runner over mTLS (or the documented alternative), then it works, or the gap is recorded in `docs/decisions.md`.
