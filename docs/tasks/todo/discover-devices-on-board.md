# As a developer I can trust `discover_devices` to find devices on the local network so that the agent knows what it can talk to

`discover_devices` (`crates/runner-embedded/src/tools/discover/`, turned on by `[tools.discover]` in `package/esp32.toml`) sends mDNS queries (`mdns.rs`) from an ordinary port rather than 5353. That makes it a legacy unicast query (RFC 6762 §6.7), which responders should answer by unicast to that port. It also sends SSDP (`ssdp.rs`). Two things are unverified: whether real devices (phones, printers, Chromecasts, Linux with Avahi, macOS) answer legacy unicast queries, and how often replies are lost because embassy-net/smoltcp doesn't reassemble IP fragments. A reply bigger than one packet is lost.

How to try it on a board: put `WIFI_SSID`, `WIFI_PASSWORD` and `ANTHROPIC_API_KEY` in `~/.config/agent/esp32.env` or the environment (see the crate docs in `crates/runner-esp32/src/main.rs`), turn the tool's section on in `package/esp32.toml`, and run `script/deploy-esp32.sh`, which builds and flashes the board, waits for it to report its address and opens the terminal chat with it. Fix any bug you find, with a unit test where the code allows. A limit that can't be fixed goes into the tool's description, so the model knows it, and into `docs/decisions.md`.

## Acceptance criteria

- Given a network with an Avahi host, a macOS or iOS device and a printer or media device, when the agent runs `discover_devices`, then each of them that advertises over mDNS is listed.
- Given a device whose mDNS reply needs more than one IP fragment, when it answers, then the loss is known: either fixed (for example by asking for fewer records per query) or written into the tool's description and `docs/decisions.md`.
- Given SSDP devices on the network, when the tool runs, then they are listed alongside the mDNS ones.
