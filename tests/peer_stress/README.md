# Workspace peer stress test

This test checks [peer coordination](../../docs/peering.md) across real processes with a scripted model. It measures correctness under contention, not agent performance. For task-level comparisons, see [PeerBench](../../evals/peerbench/README.md).

## Run locally

From the repository root with Bash, Git and [Nextest](../../docs/getting-started.md#development):

```sh
cargo xtask build
cargo nt --test peer_stress concurrent_agents   # 12 participants by default
```

For repeated capacity and rollover trials in Bash:

```sh
for n in 12 16 12 16; do
  FREEHANDS_STRESS_COUNT=$n cargo nt --test peer_stress concurrent_agents || exit 1
done
```

## What the test verifies

Each participant runs a real local agent, session and IPC worker. Its model is a loopback WebSocket fixture. No external provider or API key is needed. Files under a temporary directory synchronize test phases; they do not carry peer messages. The parent collects child logs and terminates unfinished children on failure.

The test checks simultaneous joins, four rounds of intent replacement (including a 20-draft burst), current 1 KiB notes in the public view and CLI, handoffs in model input, simultaneous disjoint reservations, reads during an active write reservation, one winning writer, withdrawal and exit. Half the sessions restart with their original session IDs and new instances. At 16 participants it also checks rejection of a seventeenth.
