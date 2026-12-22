#!/usr/bin/env bash
# Capacity checks must actually rerun, including both 16-peer samples.
set -euo pipefail
if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    config=(--config=ci_linux)
    bz() { bazel "$@"; }
fi
for n in 16 12 16; do
    bz test "${config[@]}" --nocache_test_results --test_env="FREEHANDS_STRESS_COUNT=$n" \
        --test_arg=--exact --test_arg=concurrent_agents //:dist/peer_stress_integration
done
