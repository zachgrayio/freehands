# Workspace peer stress test

This test checks [peer coordination](../../docs/peering.md) across real processes with a scripted model. It measures correctness under contention, not agent performance. For task-level comparisons, see [PeerBench](../../evals/peerbench/README.md).

## Run locally

From the repository root with Bash, Git and [Bazel](../../docs/getting-started.md#development):

```sh
bazel test //tests:peer_stress //tests:blood_peer_stress   # 12 participants per group
```

On Windows use `//tests:peer_stress_windows` and `//tests:blood_peer_stress_windows`. For the extra 16/12/16 capacity trials on Unix, run:

```sh
bazel test //tests:peer_stress //tests:blood_peer_stress --nocache_test_results --test_arg=--ignored --test_arg=--exact --test_arg=capacity_rollover
```

## What the test verifies

Each participant runs a real local agent, session and IPC worker. Its model is a loopback WebSocket fixture. No external provider or API key is needed. The Rust target calls Agent directly; the Blood target runs a separate test-only executable with the same session lane as the editor, not a Rust Agent. Both use the same model, phase barriers, predicates and Rust CLI observer. A loopback rendezvous synchronizes phases; it does not carry peer messages. The parent collects child logs and terminates unfinished children on failure.

The test checks simultaneous joins, four rounds of intent replacement (including a 20-draft burst), current 1 KiB notes in the public view and CLI, handoffs in model input, simultaneous disjoint reservations, reads during an active write reservation, one winning writer, withdrawal and exit. Half the sessions restart with their original session IDs and new instances. At 16 participants it also checks rejection of a seventeenth.
