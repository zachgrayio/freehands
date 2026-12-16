#!/usr/bin/env bash
# Local development checks. CI also exercises the plain Cargo runner.
set -euo pipefail
cd "$(dirname "$0")/.."

# Keep test binaries separate from a running Windows harness.
if [[ ${OS:-} == Windows_NT ]]; then
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/windows-check}"
fi

suite() {
    if command -v cargo-nextest >/dev/null; then
        cargo nextest run --locked --offline --all-targets
    else
        cargo test --locked --offline --all-targets
    fi
}

verify() {
    cargo clippy --locked --offline --all-targets -- -D warnings && suite
}

case ${1:-} in
    fast)
        shift
        if (( $# == 0 )); then
            echo 'Specify a test target or name, e.g. fast --lib session::undo' >&2
            exit 2
        fi
        cargo test --locked --offline "$@"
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
            export CARGO_TARGET_DIR="$HOME/.cache/freehand-rust-target"
            exec bash tools/check.sh verify
        ' &
        guest=$!
        status=0
        verify || status=$?
        wait "$guest" || status=$?
        exit "$status"
        ;;
    *)
        echo 'Usage: bash tools/check.sh fast <cargo test arguments> | suite | verify | full [WSL distro]' >&2
        exit 2
        ;;
esac
