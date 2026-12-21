#!/usr/bin/env bash
# Run at the checkout root on the same native target as the tests.
set -euo pipefail
case "$(uname -s):$(uname -m)" in
    Linux:x86_64) target=x86_64-unknown-linux-gnu; archive=freehands-linux-x86_64.tar.gz ;;
    Darwin:arm64) target=aarch64-apple-darwin; archive=freehands-macos-arm64.tar.gz ;;
    MINGW*:x86_64|MSYS*:x86_64) target=x86_64-pc-windows-msvc; archive=freehands-windows-x64.zip ;;
    *) echo 'Unsupported release platform' >&2; exit 1 ;;
esac
# Exercise the same archive layout on PRs without publishing or rebuilding release.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [[ ${1:-} == --check ]]; then
    profile=debug
    archive="$work/$archive"
else
    profile=release
    cargo build --locked --release --workspace --bins
fi
bin="${CARGO_TARGET_DIR:-target}/$target/$profile"
suffix=
tar_cmd=tar
if [[ $archive == *.zip ]]; then
    suffix=.exe
    tar_cmd="$(cygpath -u "$SYSTEMROOT")/System32/tar.exe"
fi
# Enumerate source manifests, never stale executables in the shared target cache.
files=("freehands$suffix")
modes=()
for manifest in code_modes/*/plugin.toml; do
    dir=${manifest%/*}
    mode=${dir##*/}
    modes+=("$mode")
    cmp "$manifest" "$bin/code_modes/$mode.toml"
    files+=("code_modes/$mode.toml" "freehands_$mode$suffix")
done
notices=(THIRD_PARTY_NOTICES.md code_modes/ocaml/NOTICES.md code_modes/ocaml/PCRE2-LICENCE.md gui/README.md)
if [[ $archive == *.zip ]]; then
    "$tar_cmd" -a -cf "$archive" "${notices[@]}" -C "$bin" "${files[@]}"
else
    tar -czf "$archive" "${notices[@]}" -C "$bin" "${files[@]}"
fi
mkdir "$work/dist"
"$tar_cmd" -xf "$archive" -C "$work/dist"
(
    cd "$work/dist"
    export FREEHANDS_HOME="$PWD/private_home"
    if [[ $suffix == .exe ]]; then FREEHANDS_HOME=$(cygpath -w "$FREEHANDS_HOME"); fi
    for mode in "${modes[@]}"; do
        "./freehands$suffix" code_mode check "$mode"
        # Prove each worker can ship without its siblings, including Bash.
        mkdir -p ../single/code_modes
        cp "freehands$suffix" "freehands_$mode$suffix" ../single/
        cp "code_modes/$mode.toml" ../single/code_modes/
        "../single/freehands$suffix" code_mode check "$mode"
        rm -rf ../single
    done
)
if [[ $profile == debug ]]; then exit 0; fi
# Linux uses artifact_paths because its container has no Buildkite agent.
if [[ $target != x86_64-unknown-linux-gnu ]]; then
    buildkite-agent artifact upload "$archive"
fi
