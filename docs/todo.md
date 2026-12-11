# To do

- **Secure the link between agents.** `ask_agent` connects to its peers over plain `ws://`, with
  no encryption and no authentication, so anyone on the path can read the requests and replies,
  and anyone who reaches a peer's port can drive it. Fine on one machine; across a network it
  needs `wss://` and a shared secret or similar.
