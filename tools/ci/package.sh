#!/usr/bin/env bash
# Run at the checkout root on the same native target as the tests.
set -euo pipefail
case "$(uname -s):$(uname -m)" in
    Linux:x86_64) target=x86_64-unknown-linux-gnu; archive=freehands-linux-x86_64.tar.gz ;;
    Darwin:arm64) target=aarch64-apple-darwin; archive=freehands-macos-arm64.tar.gz ;;
    MINGW*:x86_64|MSYS*:x86_64) target=x86_64-pc-windows-msvc; archive=freehands-windows-x64.zip ;;
    *) echo 'Unsupported release platform' >&2; exit 1 ;;
esac
cargo build --locked --release --bin freehands
bin="${CARGO_TARGET_DIR:-target}/$target/release"
notices=(THIRD_PARTY_NOTICES.md ocaml/NOTICES.md gui/README.md)
if [[ $archive == *.zip ]]; then
    "$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -a -cf "$archive" "${notices[@]}" -C "$bin" freehands.exe
else
    tar -czf "$archive" "${notices[@]}" -C "$bin" freehands
fi
# Linux uses artifact_paths because its container has no Buildkite agent.
if [[ $target != x86_64-unknown-linux-gnu ]]; then
    buildkite-agent artifact upload "$archive"
fi
