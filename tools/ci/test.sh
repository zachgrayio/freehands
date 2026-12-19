#!/usr/bin/env bash
# Each agent must be able to start with an empty volume. Fetch both workspaces
# and let build.rs prepare OCaml before switching to the offline suite.
set -euo pipefail
cargo fetch --locked
cargo fetch --locked --manifest-path gui/Cargo.toml
cargo build --locked --bin freehands
export CARGO_NET_OFFLINE=true
export NEXTEST_HIDE_PROGRESS_BAR=1
if [[ ${1:-run} == build ]]; then
    cargo nt --offline --all-targets --no-run
    cargo nt --offline --manifest-path gui/Cargo.toml --all-targets --no-run
    exit 0
fi
cargo nt --offline --all-targets
cargo nt --offline --manifest-path gui/Cargo.toml --all-targets
for n in 16 12 16; do
    FREEHANDS_STRESS_COUNT=$n cargo nt --offline --test peer_stress -- --exact concurrent_agents
done
