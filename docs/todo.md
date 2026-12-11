# To do

- **Let `[tools.services]` name the services the agent may look at.** Today it may read the logs
  and status of any service the runner's user can see, and logs often hold tokens and other
  secrets. An optional list, such as `services = ["nginx", "myapp"]`, would refuse every other
  unit; leaving it out would keep today's behaviour.
- **Secure the link between agents.** `ask_agent` connects to its peers over plain `ws://`, with
  no encryption and no authentication, so anyone on the path can read the requests and replies,
  and anyone who reaches a peer's port can drive it. Fine on one machine; across a network it
  needs `wss://` and a shared secret or similar.
