# As a developer I can push a new firmware image to an ESP32-C3 over the network from the UI, after approving it, so that a deployed board can be upgraded without a USB cable

This is the step that turns a scripted prototype into its final form ([`docs/architecture.md`](../../architecture.md), "From prototype to product"). The board is replaced by a new image built off the device: from the Lua tools it wrote, or as a plain Rust build with no agent. The ESP32 can't compile, so the image is always built elsewhere (a developer machine, or later a server) and sent by the UI. A human approves every update in the UI. The agent may propose one but never applies it alone.

## Current state

- `crates/runner-esp32/partitions.csv` has one `factory` app partition (0x2B0000), `files` (1 MB) and `memory` (256 KB) on 4 MB of flash. The image is about 1,318,432 bytes.
- `script/check.sh` ("Building the ESP32 firmware and checking it fits its partition") reads the `factory` size from `partitions.csv`.
- The bootloader comes from `esp-bootloader-esp-idf` (`crates/runner-esp32/Cargo.toml`), which supports `otadata` and OTA app slots. Flash is written through `esp-storage`.

## Design already decided

- **One partition table for every stage, set now.** OTA swaps app slots but cannot safely move partition boundaries. So the seed, scripted and final images must all boot on the same layout: `nvs`, `phy_init`, `otadata`, `ota_0`, `ota_1`, `files`, `memory`.
- **Space is tight.** Two slots sized for today's image, plus 1 MB of `files` and 256 KB of `memory`, overshoot 4 MB by about 64 KB. Choose and record in `docs/decisions.md` one of:
  - shrink `files`
  - shrink the image (a driven-only build, with no provider TLS, is much smaller; see [`ui-drives-runners.md`](ui-drives-runners.md))
  - target 8 MB boards
- **Signed images.** Images are signed with ed25519. The private key stays with the developer or UI host. The public key is built into the firmware. The board refuses any image whose signature fails. The signing key stays outside the repo, like the API keys today.
- **Safe swap.** The board:
  - streams the image into the inactive slot
  - checks its length, hash and signature
  - marks the slot to boot, and reboots

  The new image boots unconfirmed. It marks itself valid only after it reconnects to the UI. Otherwise the bootloader rolls back to the previous slot on the next reset, with a watchdog or a timeout forcing that reset.
- **Data survives.** `files` and `memory` are never touched by an update, so saved Lua tools and notes persist.
- **Transport.** The image travels over the existing UI ↔ runner WebSocket, as new messages in `ui-protocol/messages.proto`, in chunks small enough for the C3's heap. Updates over Web Serial can come later.
- **Linux runners are out of scope.**

## Work

- New `partitions.csv` and `espflash.toml` settings. Change `script/check.sh` to compare the image against the OTA slot size.
- An update receiver in `runner-esp32`: messages, flash writes, verification, setting the boot slot, and confirming after reconnect. Keep the logic in the testable library (`crates/runner-esp32/src/lib.rs`), behind traits for flash and reboot.
- In both UIs (parity rule): choose an image file, show its version and size, ask for approval, send it with progress, and report the result. Shared logic goes in `ui_lib::chat`.
- A signing tool or script, and where the key lives, in the `runner-esp32` crate docs.
- Add to the e2e demo whatever can run without hardware: the protocol flow, using a fake flash.
- Record the decisions in `docs/decisions.md`.

## Acceptance criteria

- Given a board running image A and a UI connected to it, when the user picks a signed image B and approves it, then the board writes B to its inactive slot, reboots into B, reconnects, confirms B and reports its new version.
- Given an image with a bad signature or hash, when it is sent, then the board refuses it, keeps running A, and the UI shows why.
- Given image B that boots but never reconnects to the UI, when the confirmation timeout passes, then the board resets and comes back running A.
- Given the connection drops halfway through sending, when the UI reconnects, then the board is still running A and the update can be retried from the start.
- Given saved files and memory notes, when an update succeeds or rolls back, then they are all still there.
- Given the agent proposes an update, when the user has not approved it, then nothing is written to flash.
- Given the new partition table, when `script/check.sh` runs, then it fails if the image outgrows an OTA slot.
