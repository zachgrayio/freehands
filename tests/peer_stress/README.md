# Workspace peer stress test

Run `cargo nt --test peer_stress concurrent_agents` (12 processes by default).
For repeated capacity and rollover trials in Bash:

```sh
for n in 12 16 12 16; do
  FREEHANDS_STRESS_COUNT=$n cargo nt --test peer_stress concurrent_agents || exit 1
done
```

Each participant runs a real local agent, session and IPC worker. Its model is a loopback WebSocket fixture. The test requires Bash and Git, but no external provider or API key. Files under a temporary directory synchronize test phases; they do not carry peer messages. The parent collects child logs and terminates unfinished children on failure.

The test checks simultaneous joins, four rounds of intent replacement (including a 20-draft burst), current 1 KiB notes in the public view and CLI, handoffs in model input, simultaneous disjoint reservations, reads during an active write reservation, one winning writer, withdrawal and exit. Half the sessions restart with their original session IDs and new instances. At 16 participants it also checks rejection of a seventeenth.
