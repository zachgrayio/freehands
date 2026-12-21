#!/usr/bin/env bash
# Restore to the producer's exact prefix: opam embeds absolute paths.
set -euo pipefail
case "$(uname -s):$(uname -m)" in
    Darwin:arm64)
        root=/Users/Shared/freehands-ci
        prefix=$root
        checksum=(shasum -a 256)
        unpack=tar
        platform=macos
        cache=$(cd toolchain-cache && pwd -P)
        ;;
    MINGW*:x86_64|MSYS*:x86_64)
        root=/c/fhci
        prefix=$(cygpath -m "$root")
        checksum=(sha256sum)
        platform=windows
        # Git Bash tar emulates symlinks by copying. Rustup shims and Cygwin
        # aliases can precede their targets, so use Windows' native bsdtar.
        unpack="$(cygpath -u "$SYSTEMROOT")/System32/tar.exe"
        export FREEHANDS_BASH
        FREEHANDS_BASH=$(cygpath -w "$(command -v bash)")
        ;;
    *) echo 'Expected Apple Silicon or Windows x64 with Git Bash.' >&2; exit 1 ;;
esac

archive="$TOOLCHAIN_PACKAGE-0.0.0-g$TOOLCHAIN_COMMIT.tgz"
url="https://packages.buildkite.com/zachgray/freehands-toolchains/files/$archive"
# Keep one verified archive in the macOS cache volume. Its stable path
# replaces the previous pin; never extract an unverified cache entry.
if [[ $platform == macos ]]; then archive="$cache/toolchain.tgz"; fi
verified() {
    local digest
    digest=$("${checksum[@]}" < "$1") || return 1
    [[ ${digest%% *} == "$TOOLCHAIN_SHA256" ]]
}
if [[ $platform == macos && -f $archive ]] && verified "$archive"; then
    echo 'Restoring verified toolchain from the hosted cache'
else
    echo "Restoring $TOOLCHAIN_PACKAGE at $TOOLCHAIN_COMMIT from Packages"
    tmp=$(mktemp "$archive.XXXXXXXX")
    trap 'rm -f "$tmp"' EXIT
    token=$(buildkite-agent secret get PACKAGES_TOKEN)
    printf 'Authorization: Bearer %s\n' "$token" | curl --fail --silent --show-error \
        --location --retry 3 --header @- --output "$tmp" "$url"
    unset token
    verified "$tmp" || { echo 'Toolchain checksum mismatch' >&2; exit 1; }
    mv -f "$tmp" "$archive"
    trap - EXIT
fi
mkdir "$root"
"$unpack" -xzf "$archive" -C "$root"
if [[ $platform == windows ]]; then rm "$archive"; fi
export RUSTUP_HOME="$prefix/rustup" CARGO_HOME="$prefix/cargo"
export FREEHANDS_OPAM_ROOT="$prefix/opam" RUSTUP_AUTO_INSTALL=0
export PATH="$root/cargo/bin:$PATH"
rustc -Vv
cargo nextest --version
bash tools/ci/test.sh run
if [[ -n ${BUILDKITE_TAG:-} ]]; then
    archive=$(CARGO_NET_OFFLINE=true bash tools/ci/v8.sh cargo xtask package)
    buildkite-agent artifact upload "$archive"
fi
