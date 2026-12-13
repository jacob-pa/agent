# As a user I can run the agent in the web page so that I need no install beyond opening the page

Follows [`ui-drives-runners.md`](../done/ui-drives-runners.md), which runs the agent loop on the `ui-linux` host. This moves the same host logic into the page (wasm).

## Context
- The page calls the provider directly with the `anthropic-dangerous-direct-browser-access` header and holds the key in the page.
- The session and memory are stored in `localStorage` behind the same store trait the Linux file store implements. Not cookies: they go out with every request.
- A page served over `https://` cannot open `ws://` to a LAN executor (mixed content; `localhost` is exempt). Serve the page over `http://`, or use Web Serial (its own task).
- `ui-drives-runners` must keep the host logic free of tokio, the filesystem and Linux-only code, so this port is a new front, not a rewrite.

## Open questions
- Where the user enters the provider key, and how it is cleared.
- How the page reaches executors from an `https://` origin.

## Acceptance criteria
- Given the page open with a provider key set, when the user sends a message, then the agent replies with no `ui-linux` host running.
- Given a reload, when the page loads, then the session and memory are restored from `localStorage`.
- Given an executor on the LAN and the page served over `http://`, when the model calls its tool, then the call runs and the result reaches the model.
- Given the terminal chat and the web page, when both drive the same executors, then they offer the same session and controls (parity).
