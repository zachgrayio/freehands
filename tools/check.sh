#!/usr/bin/env bash
# Optional offline checks, including Clippy and a parallel WSL run.
set -euo pipefail
cd "$(dirname "$0")/.."

# Keep test binaries separate from a running Windows harness.
if [[ ${OS:-} == Windows_NT ]]; then
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/windows-check}"
fi

run_tests() {
    if command -v cargo-nextest >/dev/null; then
        cargo nt --offline "$@"
    else
        cargo test --locked --offline "$@"
    fi
}

suite() {
    run_tests --all-targets
}

verify() {
    cargo clippy --locked --offline --all-targets -- -D warnings && suite
}

case ${1:-suite} in
    fast)
        shift
        if (( $# == 0 )); then
            echo 'Specify a test target or name, e.g. fast --lib session::undo' >&2
            exit 2
        fi
        run_tests "$@"
        ;;
    suite) suite ;;
    verify) verify ;;
    full)
        cargo fmt --all -- --check
        git diff --check
        if [[ -z ${2:-} ]]; then
            verify
            exit
        fi
        # WSL runs from the same checkout, but never shares host artifacts.
        MSYS_NO_PATHCONV=1 wsl -d "$2" -- bash -lc '
            export CARGO_TARGET_DIR="$HOME/.cache/freehands-target"
            exec bash tools/check.sh verify
        ' &
        guest=$!
        status=0
        verify || status=$?
        wait "$guest" || status=$?
        exit "$status"
        ;;
    *)
        echo 'Usage: bash tools/check.sh [suite | fast <test arguments> | verify | full [WSL distro]]' >&2
        exit 2
        ;;
esac
