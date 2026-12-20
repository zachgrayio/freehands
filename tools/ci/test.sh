#!/usr/bin/env bash
# Each agent must be able to start with an empty volume. Fetch both workspaces
# and let build.rs prepare OCaml before switching to the offline suite.
set -euo pipefail
echo '--- Fetch dependencies'
cargo fetch --locked
cargo fetch --locked --manifest-path gui/Cargo.toml
# A restored native switch must work offline, never silently rebuild it.
if [[ -n ${FREEHANDS_OPAM_ROOT:-} ]]; then export CARGO_NET_OFFLINE=true; fi
echo '--- Compile application'
cargo build --locked --bin freehands
export CARGO_NET_OFFLINE=true
export NEXTEST_HIDE_PROGRESS_BAR=1
if [[ ${1:-run} == build ]]; then
    cargo nt --offline --all-targets --no-run
    cargo nt --offline --manifest-path gui/Cargo.toml --all-targets --no-run
    exit 0
fi
echo '--- Application tests'
cargo nt --offline --all-targets --no-fail-fast
echo '--- GUI tests'
cargo nt --offline --manifest-path gui/Cargo.toml --all-targets
# Windows exercises concurrent_agents in the suite, not the capacity repeats.
case $(uname -s) in MINGW*|MSYS*) exit 0 ;; esac
echo '--- Peer stress tests'
for n in 16 12 16; do
    FREEHANDS_STRESS_COUNT=$n cargo nt --offline --test peer_stress -- --exact concurrent_agents
done
