# Design decisions

## Structure

**The runner owns the session, and the UIs are stateless.**
The runner holds the conversation and runs the agent loop; the chat client and web page only render what it sends. A client can reconnect or be replaced without losing anything, and the runner can live on a device without a screen.

**The agent loop and the clients meet only at the `Hub` (`runner/src/hub.rs`).**
It owns the session, wakes the agent when a message arrives, and broadcasts every change to the clients. The protocol's rules on the runner's side sit in a sans-io state machine, `ui_protocol::server::Server`, that the hub holds: whether a turn is running or the runner is detached, which client is current, which messages are refused or queued, the blocks streamed so far (so a client joining mid-turn gets them in its `History`), and which `ServerMsg` each step produces. The hub adds only locking, saving and broadcasting. Checking a message and starting its turn are separate calls, so the hub can save the message in between and start no turn it failed to save. Per-connection relaying (`runner/src/connection.rs`) stays async and is shared by both runners, which only adapt their sockets to it.

**The client and server state machines are tested together (`ui-protocol/tests/client_and_server.rs`).**
A simulated world runs one `Server`, its saved session and several `Client`s, with messages in flight both ways, through a thousand seeded random walks of connects, reconnects, submissions, resets, streaming, saves, lagging clients, refusals, queueing and detaching. After every step, each settled client must show exactly the server's `History` and agree with it on whether a turn is running and on what is queued, every delta must have a block to land in, and the messages the agent has read must be the accepted ones in the order they arrived. That last check exists because agreement alone cannot see order: a server that let a new message jump the queue still agreed with every client. Resets are marked in both lists, so a message that slipped past a queued reset fails it too. The walk asserts how many settled checks it made, so it cannot quietly stop testing. Each machine's own unit tests still cover its branches; this catches the two drifting apart.

**One client at a time; a new client replaces the old one.**
A single-session agent has no need for several writers, and this stops two windows from talking over each other.

**The wire protocol between the runner and its clients lives in its own crate (`ui-protocol`).**
The runner, chat client and wasm page share these types, so they can't drift apart. A message carries only what some client uses: `TurnDone` has no stop reason, since none showed it, and the agent reports refusals and step limits as notices. It is `no_std` so the firmware can use it too.

**Clients and runner speak protobuf, in binary WebSocket frames.**
The schema (`ui-protocol/messages.proto`) is the contract, so a client in another language can be generated from it, and the messages are smaller than JSON. `buffa` generates the bindings in `build.rs`: it is pure Rust, `no_std`, and makes both owned types and zero-copy views. `protox` compiles the schema, so building needs no `protoc`. On the ESP32-C3, `bytes` and `once_cell` reach their atomics through `portable-atomic`.

**The rest of the code uses hand-written Rust enums; the generated types stay inside `ui-protocol`.**
Generated messages wrap each oneof in an `Option` and each enum in an open `EnumValue`, so every match would need arms for "missing" and "unknown". `ui-protocol` checks those once, at decode, and converts. Encoding moves the strings into the generated types, so nothing is copied.

**The runner reads a client message as a borrowed view.**
`ClientMsgRef` points into the received frame, so a user's text is not copied before the hub takes it, which matters on the C3's small heap. The C3 still copies each frame out of picoserve's read buffer once, because the frame stream must yield owned items to stay cancel-safe inside `select`. The client side decodes into owned types, since it keeps what it receives.

**A client's protocol state lives in a sans-io state machine, `ui_protocol::client::Client`.**
It tracks the phase (connecting, idle, watching a turn, or replaced), whether its own request is still unanswered, and the messages queued for the agent, so every client agrees on when it may send and what is waiting. `receive` updates them from each `ServerMsg`, and `submit` returns the `ClientMsg` to send or says why not. A client has at most one request unanswered: the runner answers each with `TurnStarted`, `Queued` or `Refused`, and a resent `History` answers it too, since it holds whatever the runner took. Clients render the `ServerMsg`s themselves, with no event type in between: the page and terminal style a block from its `BlockStart`, and `ask`, the one reader that drops thinking, remembers the current block itself. Waiting for acceptance is a phase of its own because piped chat input must not read its next line until the last one is accepted. A blank message is refused by `Client::submit`, after connecting, so the check lives in one place on each side; the runner refuses one too, with `Refused` like its other refusals. Doing no I/O, it sits in `no_std` `ui-protocol`, where a device or another agent acting as a client can reuse it, and is tested without sockets. A client submits only after the runner's history arrives.

**A message sent while the agent is busy is queued, and read between model calls.**
The runner never turns a message away for being busy: `Server` queues it and broadcasts `Queued`, and `History` lists the queue, so every client can show it waiting. Before each model call the agent takes everything queued into the conversation, each with an `Inserted`, and a turn does not end while anything is queued, so a message sent mid-turn steers the work already under way rather than waiting for it to finish. While anything is queued, a new message queues behind it even if the agent is idle, so messages are read in the order they came. A queued message is saved only when it is inserted, which keeps the saved session a conversation the model actually saw. Refusals got their own `Refused` message because, once requests can arrive mid-turn, an `Error` from the turn could no longer be told apart from a refusal. `TurnStarted` answers only a message that starts a turn at once; one that leaves the queue is always `Inserted`, even when it starts the next turn. This is also how replies from other agents will arrive.

**An agent asks the agents under it through `ui_protocol::delegations::Delegations`, a sans-io machine beside `Server`.**
`Server` tracks what is waiting for the agent; `Delegations` tracks what the agent is waiting for. It holds one `Client` per peer asked, and follows each request from connecting to its reply: on the peer's history it sends `Reset`, on the empty history that answers the reset it sends the request, and once the request has entered it collects the reply's text and errors until the turn ends or a later message from the user enters. A reply from one of the peer's own peers entering mid-turn is part of its answer, so a tree of agents waiting on each other passes each whole answer up. A refusal, a takeover, a lost connection or a missed deadline ends the request too, with a failure, so the agent is never left waiting. One request per peer at a time; a second is refused. The peer is reset before every request, so each one starts from a clean conversation and no context leaks between unrelated tasks. A runner with no peers simply has nothing in its `Delegations`. The reply text is collected by `reply::ReplyText`, shared with `ask`, which prints the same text as it streams.

The hub holds `Delegations` beside `Server`, and the glue is small: a finished request becomes a message queued in `Server`, from that peer, and wakes the agent like any other. Relaying a request over a socket (`runner::peer::relay`) is async and generic, like `connection.rs`, so it is tested without a network; `ask_agent` (`runner::tools::ask_agent`) is shared too, and each runner adds only a `Link` that connects: tokio-tungstenite on Linux, a WebSocket client of its own on the ESP32. One connection per request, since every request starts the peer afresh anyway. The tool returns as soon as the request is on its way, so the agent can ask several agents at once and keep working. A detached runner waits until nothing is outstanding before it stops, so no reply it asked for is lost.

`wait_for_agents` lets the agent wait for replies within its turn, so a runner serving a client can gather its peers' work before handing control back. It lives in `runner`, since it needs only the hub, and blocks until none of the named peers (by default, all of them) is outstanding in `Delegations`. It returns a short summary rather than the replies: they still arrive as the usual queued peer messages, inserted before the next model call, so they show the same way in the session, the chat and the page whether or not the agent waited. Naming a peer with nothing outstanding is not an error, because its reply may simply have arrived first. A message from the user ends the wait early, so the user can steer the agent rather than wait out its peers' deadlines; the per-peer deadlines already bound the wait, so the tool takes no timeout of its own. It shares the agent's wake signal, which is safe because the agent is in its turn while it waits and `next_work` checks the state before it sleeps.

**A reply from another agent is marked with where it came from, not given a role of its own.**
The APIs know only the user and the assistant, so a reply is a user message with `from` set: in the session (`Message::from`), on `Entry`, and on `Incoming`, the queued and inserted message. The UIs label it with the sender, and the model sees a header naming it, added when a request is built (`conversation::as_sent`) so the session keeps the text as it came. `from` is empty for the user, so a user's message costs nothing extra on the wire.

**`Reset` clears a runner's conversation; one sent while the agent is busy or anything is queued waits in the queue.**
Pulling the conversation out from under a turn would leave the agent's next request without the messages it was built on, and refusing made the user's "new session" fail exactly when they most want it. So `Server` queues the reset beside messages (`Pending`), in order: messages queued before it are still read in the current turn, a queued reset holds back the messages behind it, the turn ends, the agent applies the reset (`Work::Reset`), and the messages behind it start the new conversation. `History` and `Queued` carry the reset, so every client shows it waiting. A reset that goes ahead clears the stored session and broadcasts the empty history, which is also how clients clear their display and how the asking agent knows it happened; that history goes out even if clearing fails, so no client keeps showing the reset as queued. A queued reset counts as the user's, so it interrupts `wait_for_agents`. A detached runner refuses it, like a message.

**Consecutive user messages are joined before a request is built (`conversation::with_user_messages_joined`).**
A message inserted mid-turn lands right after the tool results, as a second user message in a row, and the APIs expect roles to alternate. The session keeps them apart, as they were sent; every adapter accepts tool results and text in one user message.

**Each kind of client wraps `Client` in a thin I/O layer of the same shape: `ui_lib::async_client::AsyncClient` for futures transports, `PageClient` in `ui-web` for the browser.**
Both own the transport and the state machine and offer `submit`, a way to receive the next event, and a way to notice a disconnect. `AsyncClient` also has `request` (wait for the history, submit, wait for acceptance), `reset`, `detach` and `send_and_detach`. It is generic over the transport's error type, which must absorb its `Failure`s, so `anyhow` callers need no glue, and its `next_message` is cancel-safe, so the terminal chat can `select!` on it against stdin. The page's WebSocket delivers frames through callbacks rather than a stream, so `PageClient` is called from them and sends through a `Socket` trait that the browser bindings implement for `WebSocket`. The state machine stays in `ui-protocol`, which keeps no I/O dependencies.

**Client logic for Linux lives in a library (`ui-lib`); `ui-linux` adds only its transport and I/O.**
`ui-lib` holds `AsyncClient`, ask and the terminal renderer. They take an `AsyncClient` over any `Sink`/`Stream`, so the tokio-tungstenite client in `ui-linux` and tests share them, and the logic is tested once. It targets `std` only; no device needs to be a client yet, and `no_std` would add constraints for nothing.

**What the terminal chat and the page show is shared in `ui_lib::chat`; each draws it its own way.**
The two UIs had each turned the runner's messages into a log, and drifted apart. `chat::transcript::Transcript` is the log as data (messages, replies with their blocks, notes), and `receive` returns a `Change` saying what changed, so the page updates only that element while a reply streams and the terminal simply redraws. `chat::editor` edits the text being typed, for a UI with no text box of its own. Smaller rules, such as the status line's wording and what Enter does, stay in each UI: sharing them cost more code than keeping them in step by hand. One renderer for both (egui, or ratatui in the browser via ratzilla) was rejected: egui cannot draw in a terminal, and a ratatui page loses native text selection, find and input-method support. The ratatui drawing lives in `ui-linux` (`tui/`), the only crate that needs it, so `ui-lib` builds for the page with no terminal code and needs no feature flag for it. The page's own glue (`page.rs`, `page_client.rs`) stays plain Rust, unit tested natively; only `main.rs` and `src/browser/` touch `web_sys`. The `config.json` format the page and `ui-linux web` share lives in `ui-protocol` (`page_config`), like the messages.

**The browser page (`ui-web`) talks to the runner directly; `ui-linux web` only serves files.**
The runner may be on another device, and a relay added a hop and a process the conversation depended on. The page reads the runner's address from `?runner=` if present, otherwise from `config.json` served next to it (filled from `[ui].runner_url`). Keeping the address in `agent.toml` avoids putting it in every bookmark, and the override lets one page reach another runner, or be hosted without `ui-linux`.

**The runners admit a browser only from an origin in `[runner].allowed_origins`.**
CORS does not apply to WebSockets, so any website in the browser could otherwise open one to the runner, read the history and drive the agent. Browsers always send `Origin` and pages cannot forge it, so both runners check it before upgrading (`runner/src/clients.rs`) and answer 403 otherwise. Clients with no `Origin` (not browsers) are admitted. This is not authentication: anything else on the network that reaches the port can still connect, so the Linux runner warns at startup when it listens on anything but loopback. The list is empty unless set, so no page gets in until someone lists it.

**A client can detach, which makes the runner finish its work and stop.**
`ui-linux send` sends a message, waits only for the runner to accept it, and then sends `detach`. From then on the runner refuses new messages. The agent runs every turn already started, tool calls included, and then `Agent::run` returns, so the process exits (the ESP32 restarts). The client waits for the turn to start rather than sending `detach` at once, so a refused message is reported to the user instead of silently stopping the runner.

**Ending a session from a chat is a detach; starting a new one is a reset.**
The page's red x and the terminal chat's Ctrl+D send `Detach` and close the connection, so the runner finishes what it is doing and stops; the page's refresh arrow and Ctrl+R send `Reset`. Ctrl+C only disconnects, leaving the runner and its session as they are. No new message was needed: ending means the runner stops, which is what `Detach` already did. The page asks for confirmation before either, since both lose something; the terminal keys act at once, as terminal keys do. A page that ended its session does not reconnect, and it tries `window.close()`, which browsers honour only for tabs a script opened, so otherwise it stays and says the session ended.

**An interactive terminal chat is full screen, with ratatui; piped input keeps the line mode.**
Ctrl+R and Ctrl+D need raw key events, and a line-mode terminal delivers keys only on Enter (and turns Ctrl+D into end of input). ratatui draws the log, the queue, a status line and an input box, and keeps output and the line being typed from overwriting each other while a reply streams. Its state, key handling and drawing (`ui-linux`'s `tui/app.rs` and `tui/transcript.rs`, over the shared `ui_lib::chat`) are tested against ratatui's `TestBackend`; `tui/mod.rs` only joins crossterm's key events and the connection in a `select!`, which takes the runner's messages first so a key acts on what is on screen. The cost is the terminal's own scrollback (the log scrolls with the arrow and page keys instead). In both UIs Enter sends and Shift+Enter or Alt+Enter starts a new line; the page inserts the line itself, since browsers type nothing for Alt+Enter. The chat asks the terminal for the kitty keyboard protocol, without which Shift+Enter arrives as a plain Enter, and Alt+Enter, which every terminal tells apart, works everywhere. Scripts and pipes still get the plain line chat, which exits at end of input without detaching.

**Asking and sending are separate subcommands.**
`ui-linux ask` waits for the reply and prints it, and leaves the runner running. `ui-linux send` leaves as soon as the message is accepted and stops the runner. They differ in output, exit condition and what happens to the runner, so a flag on one command would have options that only apply in one mode. Both share the wait-for-history, send and wait-for-acceptance steps in `AsyncClient::request`; a queued message counts as accepted. When its message is queued, `ask` prints nothing until it is inserted: it is the newest message in the queue, so the queue emptying means it has entered. Its reply ends at the turn's end or when the next queued message from the user enters; a reply from an agent it asked does not end it. If `ask` falls behind and the runner resends the history, it prints the reply text it missed from there, and ends if the turn finished meanwhile.

## Model providers

**The model interface and the providers live in their own crate (`llm`), apart from the agent.**
`llm` holds the `Model` trait, the neutral conversation types, the provider adapters, the shared transport and the platform ports they need (HTTP, credentials, timer). `runner` keeps the agent loop, session, hub and storage, and only calls a `Model`. The platforms build the model (`llm::build_model`) and hand it to `Agent::new`, so the runner never sees a transport or a provider. The model's settings (`LlmConfig`) are flattened into `[agent]` beside the agent's own `max_steps_per_turn`, so `agent.toml` did not change. `llm` is `no_std` with the same `send` feature, and `runner`'s `send` turns it on. `MaybeSend`/`MaybeSync` are defined there and re-exported by `runner`.

**The runner can talk to Anthropic, OpenAI (Chat Completions) or Gemini, chosen by `provider` in `agent.toml`.**
Each provider is an adapter behind the `Model` trait (`llm/src/providers/`). The agent loop, session and UI see only provider-neutral types (`conversation.rs`), so switching provider changes one setting. OpenAI is spoken through Chat Completions rather than the Responses API because most compatible servers (vLLM, Ollama, OpenRouter, LiteLLM) offer only that.

**Everything provider-specific stays in `llm/src/providers/`.**
Each provider module exports a `Profile`: its default API base, where its credentials come from, the variable naming its CA certificate and how to build its `Model`. `Provider::profile()` is the only list of providers. Config, the Linux credential lookup and the ESP32 build script (which takes `llm` as a build-dependency for this) read the profile instead of matching on providers, so adding one touches nothing outside that folder except the docs.

**The session is stored in the neutral format, not in any provider's wire format.**
A conversation can then continue after the provider changes. Fields only one provider understands (thinking signatures, citations, Gemini thought signatures) are kept on the block as `extra`, tagged with that provider, and sent back only to it. Blocks with no neutral meaning are kept whole as `Opaque`. Thinking from another provider is shown but not sent, because the APIs only accept thinking they signed. Gemini gets its documented placeholder signature on tool calls it didn't make. Sessions in the old Anthropic-shaped format aren't migrated.

**Retries, SSE parsing and credential refresh are shared (`llm/src/transport/`); each provider only supplies a URL, headers and a `StreamDecoder`.**
The retry rules and bounds on network input then apply to every provider alike. A provider is a unit struct implementing `Api` (path, headers, auth header, body, decoder), and one generic `ApiModel<A: Api>` implements `Model` for all of them, so calling a model is written once. What the decoders share (parsing a chunk and its `error`, starting a block when the kind of text changes, spotting tool calls) sits in `providers/decoding.rs`.

**Anthropic's server-side fallback is resolved inside its adapter.**
Thinking before a fallback is kept unsigned, and redacted thinking and tool calls from the declining model are dropped as the reply is read. The agent loop needs no provider-specific rules.

**`effort` is passed to the provider unchanged and is optional.**
The providers' effort scales don't line up, so mapping between them would be guesswork.

## Portability

**The core `runner` crate is `no_std` + `alloc`.**
So the same agent runs on constrained devices (ESP32-C3) as well as on Linux. Each platform supplies a minimal `main` of its own.

**Everything platform-specific sits behind a trait, in `runner/src/platform/` and `llm/src/platform/`.**
This keeps tokio, reqwest and axum out of the core, and makes every piece replaceable with a test double. Each platform crate implements them in its own `platform/` folder, one file per trait.

**`Http` pushes the response body into a `BodySink` instead of returning a stream.**
On the ESP32, the TCP and TLS buffers are borrowed from the request's stack frame, so a `'static` byte stream can't be returned. Pushing chunks works on both platforms. `post` returns `Ok(())` once the body is delivered, or one `PostError`: not sent (retried if transient), an error status (retried if retryable), or a failure while reading the body (never retried, since output may already have been streamed).

**State is shared as `&'static` (leaked once at startup), not `Arc`.**
The ESP32-C3 (`riscv32imc`) has no atomic compare-and-swap, so `Arc` isn't available. The `Hub` lives as long as the process, so leaking it costs nothing. Both runners leak through `runner::leak` and build the hub and agent with `Hub::start`, `llm::build_model` and `Agent::new`, so their `main`s hold only platform wiring.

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

## Tools

**The agent sets wake-ups that arrive as messages, rather than sleeping inside a tool (`runner::wake_ups`, `wake_after`).**
An idle agent already wakes on any message, so a sleep that ends early on one would only hold the turn open, hold back a reset and keep the clients showing it busy. What the agent lacked was waking with nothing arriving. The tool returns at once; when the time is up the hub queues a message from `timer`, through the same path as a peer's reply, so it starts a turn or is read mid-turn. The model sees it under the peer header, with text saying it is the wake-up it set. The deadlines are kept by `wake_ups::keep`, which `Agent::run` runs beside the turns, as a list of deadlines on a `Clock` port: `FuturesUnordered` needs atomics the C3 lacks, and a clock is what lets a new, sooner wake-up interrupt a long wait. At most 8 at once and a day each, in memory only. A detached runner waits for them like it waits for replies, since the agent asked for them.

**`wake_at` takes an RFC 3339 time and is kept as a delay, on a `WallClock` port separate from the `Clock`.**
The `Clock` counts from start so the core needs no epoch; the time of day is a second port, `WallClock`, that may not know the time yet and says why (`TimeReading::Unknown`). `wake_at` turns its time into seconds from now and schedules it like `wake_after`, sharing its limits of 8 and a day, so a clock that is corrected later does not move it. Times are RFC 3339 with an offset rather than in a named zone: the runners hold no time zone database, and the model can write the offset. `runner::calendar` parses and formats them by hand, since a date crate would add more to the chip than the few functions needed. Linux reads the system clock, which the OS keeps synced, so `wake_at` is always on there and `get_time` is the `[tools.time]` kit. The chip has no clock, so on the ESP32 `[tools.time]` turns on background SNTP and only then offers `wake_at` and `get_time`, rather than offering tools that could never work.

**The ESP32 asks SNTP for the time in the background, every 4 hours (`runner_esp32::time`).**
A task asks the server once DHCP is up, retries each minute until it answers, then every 4 hours; the C3's crystal drifts well under a second in that time. The answer is kept as the Unix time at which the chip started, so the time is the uptime plus that and needs no ticking state. A failed resync keeps the last answer; before the first one, `get_time`, `wake_at` and `chip_status` say syncing is in progress, or give the last error. SNTP is unauthenticated, so the time is not yet used to check certificate expiry; NTS would be needed for that.

**While the agent waits for work, the platform may save power through `PowerSaving`.**
The agent tells the port before it waits and after work arrives, and not at all when work is already waiting. The ESP32 turns on Wi-Fi modem power saving at `Minimum`, which keeps it reachable a beacon interval later at most, rather than `Maximum`, which may sleep through several. Deep sleep is left out: it drops Wi-Fi, so no message could wake it, and the session lives only in RAM. Linux has nothing to save: a waiting tokio task uses no CPU, and suspending the machine would drop the network (and the Pi Zero 2 W cannot suspend).

**The `read`, `service_logs` and `service_status` tools are Linux only and live in `runner-linux` (`src/tools/`).**
They need a file system, a journal or systemd, which the ESP32 lacks. Each implements the core's `Tool` trait, so the agent loop is unchanged.

**Linux tools come in kits, each turned on by its own `[tools.<name>]` section, which the kit parses itself.**
A kit (`ToolKit`) is a group of tools that share settings and are turned on together: `read`, `memory`, `services` (logs and status), `agents` (`ask_agent` and `wait_for_agents`) and `network` (`dns_lookup` and `ping`). It names its section, deserializes it and builds its tools from it and a `Deps` holding what the runner shares, so a kit's settings live beside its code, and adding one touches only its folder and the `KITS` list; `config.rs` keeps `[tools]` as an untyped table. A section present turns the kit on, even an empty one; a separate list of enabled tools was rejected because it splits a tool's setup across two places that can disagree. An unknown section is refused at startup, naming the kits there are. Sections are read when the tools are built rather than when the config is parsed, which is still before the runner serves anyone. Each agent under `agents` is keyed by its name, which keeps names unique; the agents are therefore listed to the model in name order. The `services` kit requires its `services` setting, `"all"` or a list of units, because logs often hold secrets: the kit refuses to start until someone chooses, rather than quietly allowing everything. A bare name in the list means `name.service`, as it does for `systemctl`, and the tools' descriptions name the listed units so the model does not guess.

**Settings that decide who can reach the agent or what it can touch have no default; the rest do.**
The model, the address the runner listens on (`[runner].listen`, or `[runner].listen_port` in `esp32.toml`), the session file, which holds everything the agent read, and the folders the `read` and `memory` kits use must be written down, so exposing the agent on a network or choosing where its data lands is always a choice someone made; `allowed_origins` defaults to no browser at all. Everything else defaults to what was shipped: 32000 output tokens, summarized thinking, the stock system prompt and Anthropic's fallbacks on. `thinking_display` is an enum, so a misspelt value fails at startup instead of at the first request (Anthropic) or by quietly hiding the thinking (Gemini). The model has no default because any default would go stale.

**The agent's memory is a `Memory` port with four tools (`memory_list`, `_get`, `_set`, `_delete`) in `runner::tools::memory`; each platform stores the notes its own way.**
Notes are named text that outlives the session, so the agent can keep what it learned across restarts and resets. A key is a `Key`, checked as the tool input is parsed, and the tools check sizes and the key count against the port's `Limits`, so a store only stores. A key is letters, digits, `_ - .` and `/`, with no empty, `.` or `..` part, so on Linux it is also a safe relative path: one file per note under `[tools.memory].folder`, written aside and renamed into place, which a person can read and edit; files whose names are not keys are ignored. The ESP32 keeps them in a `memory` flash partition (`partitions.csv`, 256 KiB at the top of a 4 MB flash) as a `sequential-storage` map, which wear-levels and survives power loss mid-write; 64 notes of 1 KiB leave room for its garbage collection. A partition that cannot be read as a map, such as one holding an older image, is erased at boot. Its listing skips a page whose state cannot be read rather than failing, a `sequential-storage` choice we accept since the chip's own flash does not fail reads.

**`dns_lookup` and `ping` are shared tools over a `Network` port (`runner::tools::network`), turned on by a `[tools.network]` kit on both platforms.**
The tools hold the input checks (`Host`, a DNS name or IP literal), the de-duplication and the wording; a platform only resolves and sends one echo. Linux resolves with tokio's `lookup_host` (getaddrinfo, so `/etc/hosts` counts) and pings through an unprivileged ICMP datagram socket, which needs no root or `CAP_NET_RAW`, only the runner's group in `net.ipv4.ping_group_range`, and lets the kernel set the identifier and checksum and deliver only this socket's replies; running the `ping` binary was rejected because its output differs between iputils and busybox. The ESP32 uses embassy-net's DNS socket and `PingManager`, which needs the `icmp` feature; its stack has no IPv6, so it looks up A records only and refuses an IPv6 address rather than reach `PingManager`'s `unreachable!`. Both send at most one echo a second, as `PingManager` does. A ping with no reply says that silence does not prove a host is down.

**Each tool implements `Tool` (a name, a description, an `Input` type and a `run` that takes it); the agent holds a `Toolbox`, a plain collection that finds a tool by name.**
A tool then only knows about itself, and name lookup and the unknown-tool error live in one place. Each platform fills the toolbox with the tools it can offer. The toolbox holds `dyn AnyTool`, which every `Tool` gets from a blanket impl, since a trait with an associated `Input` type cannot be a trait object.

**A tool's input is parsed into its `Input` type, and the schema the model sees is generated from that same type (`runner::tools::input`).**
The model's tool input is untrusted. Checking fields by hand in each tool beside a hand-written JSON Schema let the two drift, and nothing checked the schema itself. Now `Input` derives serde's `Deserialize` and schemars' `JsonSchema`, so a value that reaches `run` is already well formed, and the model is shown exactly what the parser accepts. Every input refuses unknown fields. Limits live in types that check them while parsing and write them into their own schema: `WholeNumber<MIN, MAX>` for counts and durations, `ServiceName` for unit names. A schemars attribute such as `range` only changes the schema, so it is not used for limits. Optional fields are `Option`s, which accept `null` as well, and their schema says so. Validating against the schema with a JSON Schema library was rejected: it needs `std`, and the tool would still have to pull fields out of a `Value` afterwards. The schema is always the derived one, with nothing patched in at runtime: the agent names `ask_agent` and `wait_for_agents` accept are not listed as an `enum`, since `ask_agent`'s description already names every agent, and the parsed name is checked against them. serde's error messages are plainer than the hand-written ones were, which the model copes with.

**A tool is generic over the trait that hides its hardware or OS access (`SniffTool<S: Sniffer>`), rather than holding a `Box<dyn …>`.**
All of the tool's logic sits in the one `impl<S: Sniffer> Tool for SniffTool<S>`, which the tests run with a spy and the platform runs with the real port. A blanket `impl<S: Sniffer> Tool for S` is not possible: `Tool` belongs to `runner`, so the orphan rule forbids it, and two such impls would overlap. Each tool has one real port, so the generic costs no code size and saves a box and a vtable call per tool.

**`service_logs` runs `journalctl` rather than reading journal files itself.**
journalctl already knows the journal format and enforces who may read what, so the agent sees no more than the runner's user could. The unit name is passed as one `--unit=` argument and restricted to systemd's unit-name characters, so it cannot become an option or a glob. To read from the end it runs `--reverse` and puts the lines back in time order, keeping indented continuation lines with their entry. Either way the runner stops reading after `limit` lines or 256 KiB and kills journalctl, so a large journal is never read whole.

**`service_status` runs `systemctl show` with a fixed list of properties and turns them into labelled lines.**
`systemctl status` mixes in log lines and its layout changes between versions, while `show` prints stable `key=value` pairs. Asking only for named properties keeps the output small. Unknown counters (`[not set]` or the largest u64), a zero main PID and a process that has not yet ended are left out rather than shown as noise, and an unknown unit is reported as such instead of as an inactive one. The unit name is checked as for `service_logs` and passed after `--`.

**A path is allowed if, once canonicalized, it lies inside the canonicalized folder.**
The threat is the model asking for a path outside the folder, not someone changing the folder while it reads, so a plain `canonicalize` and prefix check is enough; races with symlinks or renames made by others are out of scope. Absolute paths and `..` steps that climb above the folder are refused from the text alone, before the disk is touched, so the agent can't probe whether files outside exist. Anything that is neither a regular file nor a folder is refused before it is opened, so a FIFO or device can't hang a read. The agent only sees relative paths and errors carry no absolute path, so it is never told where the folder is.

**The ESP32 asks other agents through a WebSocket client of its own, over plain `ws://`.**
No client crate fit: picoserve only serves, and the others need `std` or another I/O stack. The client (`runner-esp32`'s `agents/`) is generic over `embedded-io-async`, so its handshake and frames are tested on the host against byte slices, and the firmware only opens the TCP socket. It skips checking `Sec-WebSocket-Accept`, which would cost a SHA-1 for little: a 101 already shows a WebSocket server took the upgrade. It takes whole messages only (neither runner fragments), at most 16 KiB each, since a message is held in RAM. A runner first sends its whole conversation, which can be larger; asking only needs to see that it came, so a first message too large to hold stands in as an empty history, and a later one ends the request as lost. Each agent gets a task of its own, woken by a `Signal` when it is asked, so requests to different agents run at once; at most 4 agents, checked when building, as each running request holds up to about 20 KiB of TCP buffers and message. `wss://` is refused at build time: peers sit on the local network, and TLS would need a certificate and buffers per connection.

**The ESP32's network tools live in the firmware's `src/tools/`, with the socket and radio behind traits, and are unit tested on the host.**
Only the chip can build the `esp-*` dependencies, so they are declared for `cfg(target_arch = "riscv32")` alone. The tools form the crate's `no_std` library, which then builds for the host too, and the check script runs its tests with an explicit host `--target`, overriding the chip target the crate's cargo config sets. This keeps the firmware laid out like `runner-linux` without losing the tests, as Espressif's Rust book recommends; on-device tests with `embedded-test` would need a board plugged in for every check. The firmware implements just the three ports.

**There is no vendor (OUI) list.**
The full IEEE list is about 1 MB, too much flash for what it adds. The sniff tool reports raw MACs, marks randomised ones, and tells the model that any vendor it names from a prefix is a guess.

**Discovery queries actively from an ephemeral port and never joins a multicast group.**
mDNS treats a query from a port other than 5353 as a legacy unicast query and answers it straight back, and SSDP always answers an `M-SEARCH` that way, so one ordinary UDP socket is enough and no multicast feature is needed. Passive announcements are missed, which is fine for an on-demand tool.

**Discovery reads DNS with `simple-dns` and SSDP replies with `httparse`, not parsers of our own.**
Both are `no_std`, widely used and already handle the wire formats' edge cases (name compression and pointer loops, header syntax). They are stricter than the old parsers: a reply with one malformed record, or an SSDP reply without its closing blank line, is skipped whole. The cost is about 60 KB of flash.

**The radio tools take no lock.**
The agent runs a turn's tool calls one after another, so a scan can never move the channel during a sniff. The Wi-Fi task owns the controller and answers requests (`platform/requests.rs`) for a scan or for the connected access point's details between its waits for a disconnect. `chip_status` waits at most 500 ms for that answer, because the task only listens while connected, and the status should come back at once.

**The sniffer counts frames in a fixed-size static table.**
The radio driver calls a bare `fn` from its own task, so the frames can only reach a static, and recording one must not allocate. The table holds 64 radios and 16 network names; frames from radios beyond that are only counted.

## Errors

**Panics are avoided; errors are returned, and a failure ends the turn but not the session.**
A device in the field must be able to report a failure, not just stop, and one bad API call shouldn't cost the conversation. Panics remain only where nothing sane is left (out of heap memory).

**Input from outside is capped.**
SSE event size, content block count and backoff arithmetic are bounded so bad data can't exhaust memory or cause a panic.

## Targets

**`rust-toolchain.toml` pins the repo to stable, with the wasm, ESP32-C3 and Pi targets.**
Every crate, the C3 firmware included, builds on stable. Tools such as espup can make another toolchain (`esp`, for Xtensa chips) the machine default, and that one lacks components and targets the build needs.

**The Pi Zero 2 W gets a static `aarch64-unknown-linux-musl` binary built with `cargo zigbuild`.**
It is the same Linux runner, with nothing extra to install on the Pi. Zig supplies the C cross compiler that `aws-lc-sys` needs.

**The ESP32-C3 uses the esp-hal 1.2 family, embassy, reqwless + embedded-tls, and picoserve.**
These crates are pure Rust and async, and need no ESP-IDF. esp-hal stays on 1.2 until esp-radio supports 1.3.

**schemars is patched until a release builds without atomics (`crates/patched/schemars`).**
schemars 1.2.3 implements `JsonSchema` for `alloc::sync::Arc`, which does not exist on the C3. The patched copy puts those impls behind `cfg(target_has_atomic = "ptr")`, as `alloc` does; `[patch.crates-io]` in the workspace and firmware manifests points at it, and `PATCHED.md` says what changed. It is excluded from the workspace and from coverage. Derived schemas add about 93 KB to the firmware, well within its partition.

**The firmware crate sits outside the workspace.**
Its binary only builds for the chip, with its own target, linker script and dependencies. Keeping it separate stops it from breaking host builds of the workspace; the check script tests its library on the host separately.

**The firmware's secrets and config are fixed at build time, and the config is compiled in as Rust.**
The device has no file system or setup UI yet. It has a config file of its own, `package/esp32.toml`, laid out like `agent.toml` (`[agent]`, `[runner]`, `[tools.<name>]`), because the chip needs settings of its own (a smaller `max_tokens`, its kits, a port rather than an address) and a shared file made each runner refuse or ignore the other's sections. `build.rs` includes the firmware's `config` module, parses the file into its `Config` with `toml` (which needs atomics the C3 lacks), checks it, and writes a `built_in()` that builds that `Config` from literals, which the firmware compiles in. So a missing, unknown or misspelt setting fails the build with the line it is on, the chip parses nothing, and building cannot fail at boot. A `static` was rejected: it would need `&'static str` or `Cow` in the config types `llm` and `runner` share with Linux, and Linux would have to leak its file to fill them, all to save a few hundred bytes of heap. `ToRust` takes each struct apart field by field, so a setting added to a shared config type breaks the firmware build until it is written out. The catch of the whole approach is that the API key is embedded in the image.

**On the device, TLS must verify against a CA supplied at build time; there is no insecure fallback.**
Sending an API key over an unverified connection isn't acceptable. Known gaps: the chip has no clock, so certificate expiry isn't checked, and embedded-tls checks the hostname only against the certificate's Common Name.

**Each piece of firmware that opens sockets declares how many (`SOCKETS`), and `network.rs` sums them for the stack.**
embassy-net takes its socket count as a constant, and smoltcp panics when a socket is opened into a full set, so a socket user nobody counted restarts the chip only when every socket happens to be open at once. One hand-kept total in `network.rs` had already fallen six short (DHCP, `ping` and the agent links were missing). Declaring each count beside the code that opens the sockets keeps it in view when that code changes, and the sum names every user. Every user is counted as if all run at once, even tools that in practice run one at a time: a slot costs 352 bytes, which is cheaper than a restart.

**On a fatal error or panic, the firmware restarts the chip.**
An unattended device is more useful restarted than halted.

**On the device, a `max_tokens` above 4096 fails the build.**
A whole reply is held in RAM, and the C3 has about 300 KiB in total. The default of 32000 is refused too rather than lowered quietly, so the limit is written in `esp32.toml` where it can be seen.

**The firmware's tools come in kits too, off unless `esp32.toml` lists them.**
`discover`, `scan`, `sniff`, `status`, `memory`, `network` and `time` each turn on with a `[tools.<name>]` section, as on Linux; `wake_after` is always on. The network kits and `time` reach the network, so like everything the agent can touch they are a choice someone writes down, and the shipped `esp32.toml` leaves them out. Only `agents` and `time` take settings, the peers and the time server: the others' limits are set by RAM and flash, and making them settings would only let the chip be configured into running out of memory. A kit left out is not built, so its hardware is not touched: without `memory` the flash partition is not opened, and without `sniff` the receive callback is not set. The kits are a typed struct of `Option`s rather than the Linux table of `ToolKit`s, since each needs different hardware from `main` and none parses settings.

## Testing

**The end-to-end tests run the real binaries on a stub model that replies from a script and records every call.**
So the chat client and web page are tested as a user would use them, without network access or cost, and the tests assert on what the model was sent in the neutral format rather than in one provider's wire format. The stub (`llm::stub`) is compiled only for unit tests or with the `stub` feature, which the e2e build turns on through `runner-linux/stub`, so release binaries cannot be configured to use it. It is not a `Provider`: it has no API, credentials or CA certificate, and it needs file access that the `no_std` crate lacks. So `runner-linux` selects it from a `[stub]` section naming the script and the record file, and writes the record through a `Recorder` port. Each call is recorded before the reply streams, as a JSON line, so a test in another process can read it at once. One test still talks to a fake Anthropic API over HTTP, so the request, credentials and SSE path keep an end-to-end test.

**The demo (`script/demo.sh`) runs the real runner on a fake Anthropic API that picks tools by keyword (`e2e::keyword_model`).**
`script/demo.sh term` swaps the page for the terminal chat, run in the foreground so it owns the terminal. It shows the page, the agent loop and the Linux tools working without an API key or cost. Speaking the Anthropic API over HTTP, rather than adding a stub mode, keeps the runner's real model path in play and needs no change to it. The fake decides from the request alone (offered tools, latest message, earlier tool calls), so it keeps no state and copes with any order of messages, wake-ups included. It lives in `e2e` beside the scripted fake, whose server it shares through a `Responder` trait. To show delegation, the demo starts a second runner, `helper`, on the same fake model and lists it as the first runner's only peer. The helper is offered no `ask_agent`, so the fake never delegates from it and a request cannot loop. After a successful `ask_agent` the fake calls `wait_for_agents`, so `ask` and the page see the helper's answer within the same turn, and it passes on any message that carries the peer header, whichever request it arrives with. The demo puts the runners and web server in process groups of their own, so the terminal's Ctrl-C reaches only the demo, which sends each of them `SIGTERM`, waits, and removes its temporary folder.

**Runner tests spy on `Model` with `#[autospy(external)]`.**
autospy emits a spy only under the defining crate's `cfg(test)`, and feature unification turns its `test` feature back on, so `llm` cannot export its spies. The tests that need one declare it on the external trait instead.

**`script/check.sh` fails when unit tests cover less than 99% of lines or regions.**
Coverage is measured with `cargo llvm-cov`. Regions count each branch, so the gate catches untested `match` arms and error paths that line coverage misses. The bar is 99% rather than 100% because some regions can't be reached usefully: each `tracing` macro's "logging is off" branch, `?` on calls that can't fail, a binary's `main`, and the `panic!` in a test's `let ... else`.

**Coverage leaves out the e2e crate and the web page's browser bindings (`crates/ui-web/src/main.rs` and `src/browser/`).**
The e2e crate is test code. The bindings only wrap `web_sys` calls that run inside a browser, so native unit tests can't reach them. The end-to-end test drives them in headless Firefox. The page's logic sits beside them in `page.rs` and `page_client.rs`, which are covered.

**Log output is asserted in tests through a capturing logger installed once per test binary.**
A per-test scoped `tracing` subscriber misses events when tests run in parallel, because callsite interest is cached globally. So one global subscriber (or `log` logger in `runner`) writes into a thread-local buffer, and each test reads its own thread's lines.

**The web page is dark only.**
It no longer follows the system's light or dark preference. The terminal chat sets no colours of its own beyond bold, dim and red, so it already follows the terminal's (dark) theme.

## Documentation

**What a crate or tool is for, and how to work in it, lives in its `//!` doc comment; the README only shows how to run things and points there.**
Prose kept apart from the code drifted: the README listed files that no longer existed. A doc comment sits beside what it describes, and `script/check.sh` runs `cargo doc` with warnings denied, so an intra-doc link to a renamed or removed item fails the check. What a tool does is said once, in its `Tool::description`, for the model; its module doc adds only what an operator needs, such as the setting that enables it. Settings are explained in `package/agent.toml`'s own comments.

## Development

**Each worktree has its own build cache, a reflink copy of the main checkout's (`script/new-worktree.sh`).**
Several agents work at once, each in a worktree. Symlinking every worktree's `target` to one folder avoided cold builds but cost more than it saved. Cargo locks the build folder for each profile, so one agent's 1 s test waited 35 s behind another's build. Cargo names a workspace crate's output by its path relative to the workspace, so worktrees overwrite each other's crates and rebuild them on every switch. And one `cargo clean` wiped every worktree's cache. On a filesystem with reflinks (this machine's XFS) copying 23 GB of cache takes 3 s and shares disk blocks until a build rewrites them. A full `script/check.sh` in a fresh copy takes about 80 s, against about 6 minutes cold. Elsewhere the script falls back to a cold build. sccache was measured and left out: it cut a cold debug build from 46 s to 26 s, but the copy already makes that build warm, and filling the cache made cold builds slower. mold was left out too: Rust's default lld links `runner-linux` just as fast.
