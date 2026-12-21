#!/usr/bin/env bash
# Pin the native part of v8 alongside the Cargo.lock pin. The generated Rust
# binding is in the checksummed crate. Only the static archive needs fetching.
set -euo pipefail
prepare_v8() {
    local version=158.1.0 target asset dir archive sha tmp
    local -a checksum
    target=$(rustc --print host-tuple)
    asset="librusty_v8_release_$target.a.gz"
    checksum=(sha256sum)
    case $target in
        x86_64-unknown-linux-gnu) sha=c5182b69b5530da17d086a99deb595509af439cc26cc3612713087ebd75b7894 ;;
        aarch64-apple-darwin)
            sha=f122dc10a7007ed2f7473c3f99abef18d728f78b12bbc110ebf3254bd5d21985
            checksum=(shasum -a 256)
            ;;
        x86_64-pc-windows-msvc)
            sha=6eda664328789d105601de0388a136ab603c291a1ae2b77e6be99faae0b71745
            asset="rusty_v8_release_$target.lib.gz"
            ;;
        *) echo "No pinned rusty_v8 archive for $target" >&2; exit 1 ;;
    esac
    tr -d '\r' < Cargo.toml | grep -Fx "v8 = \"=$version\"" >/dev/null || { echo 'Update the CI V8 pins' >&2; exit 1; }
    dir="${CARGO_HOME:-$HOME/.cargo}/freehands-v8/$version"
    mkdir -p "$dir"
    archive="$dir/$asset"
    verify() {
        local got
        got=$("${checksum[@]}" < "$1") || return 1
        [[ ${got%% *} == "$sha" ]]
    }
    if ! [[ -f $archive ]] || ! verify "$archive"; then
        tmp=$(mktemp "$dir/download.XXXXXXXX")
        trap "rm -f $(printf '%q' "$tmp")" EXIT
        curl --fail --silent --show-error --location --retry 3 -o "$tmp" \
            "https://github.com/denoland/rusty_v8/releases/download/v$version/$asset"
        verify "$tmp"
        mv -f "$tmp" "$archive"
        trap - EXIT
    fi
    if [[ $target == *windows* ]]; then archive=$(cygpath -m "$archive"); fi
    export RUSTY_V8_ARCHIVE="$archive" RUSTY_V8_ARCHIVE_SHA256="$sha"
}
prepare_v8
if [[ ${BASH_SOURCE[0]} == "$0" ]]; then exec "$@"; fi
