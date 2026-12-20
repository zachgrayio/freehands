#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PYTHONPATH="$PWD"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/freehands-target}"
export FREEHANDS_BINARY="$CARGO_TARGET_DIR/$(rustc --print host-tuple)/release/freehands"
: "${FREEHANDS_METER_TOKEN:?supply a scoped proxy token, not an OpenAI key}"
: "${OPENAI_BASE_URL:?supply the proxy URL reachable from task containers}"
HARBOR="${HARBOR:-$HOME/.venvs/harbor/bin/harbor}"
DATASET="${DATASET:-$HOME/harbor-datasets/tb-sample/terminal-bench-sample}"
OUT="${1:?supply a fresh output directory}"
PREVIOUS="${2:-}"
if [[ -n "$PREVIOUS" ]]; then test -d "$PREVIOUS/rust-api"; fi
mkdir -p "$(dirname "$OUT")"
mkdir "$OUT" "$OUT/tasks"
TASKS=(build-cython-ext chess-best-move configure-git-webserver log-summary-date-ranges polyglot-c-py qemu-alpine-ssh qemu-startup regex-log sqlite-with-gcov)
for task in "${TASKS[@]}"; do
    test -f "$DATASET/$task/task.toml"
    ln -s "$DATASET/$task" "$OUT/tasks/$task"
done
cargo build --locked --release --no-default-features --bin freehands
for mode in self api; do
    slice="$OUT/tasks"
    if [[ -n "$PREVIOUS" ]]; then
        # One diagnostic attempt per disconnected trial. Never overwrite the primary run.
        slice="$OUT/$mode-recheck"
        mkdir "$slice"
        for task in "${TASKS[@]}"; do
            if grep -Fxq 'Error: WebSocket closed' "$PREVIOUS/rust-$mode"/*/"${task}__"*/agent/worker.log 2>/dev/null; then
                ln -s "$DATASET/$task" "$slice/$task"
            fi
        done
        if ! compgen -G "$slice/*" >/dev/null; then continue; fi
    fi
    "$HARBOR" run -p "$slice" -n 3 -a evals.harbor_agent:RustAgent \
        -m openai/gpt-6.3-astra --ak tool=bash --ak "memory_mode=$mode" --ak reasoning_effort=medium \
        -o "$OUT/rust-$mode"
done
