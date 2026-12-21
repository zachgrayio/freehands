#!/usr/bin/env bash
# Build the real provider executables before the offline Nextest harnesses.
set -euo pipefail
# Prepare the native archive before entering Cargo's offline phase.
source tools/ci/v8.sh
cargo fetch --locked
if [[ -n ${FREEHANDS_OPAM_ROOT:-} ]]; then export CARGO_NET_OFFLINE=true; fi
export NEXTEST_HIDE_PROGRESS_BAR=1
if [[ ${1:-run} == build ]]; then
    cargo xtask build
    CARGO_NET_OFFLINE=true cargo nt --offline --workspace --exclude worker_bench --all-targets --no-run
    exit 0
fi
echo '--- Verify the distribution outside the Cargo tree'
cargo xtask package --check
export CARGO_NET_OFFLINE=true
echo '--- Workspace tests'
cargo nt --offline --workspace --exclude worker_bench --all-targets --no-fail-fast
# Windows exercises concurrent_agents in the suite, not the capacity repeats.
case $(uname -s) in MINGW*|MSYS*) exit 0 ;; esac
echo '--- Peer stress tests'
for n in 16 12 16; do
    FREEHANDS_STRESS_COUNT=$n cargo nt --offline --test peer_stress -- --exact concurrent_agents
done
