#!/usr/bin/env bash
# Restore to the producer's exact prefix: opam embeds absolute paths.
set -euo pipefail
case "$(uname -s):$(uname -m)" in
    Darwin:arm64)
        root=/Users/Shared/freehands-ci
        prefix=$root
        checksum=(shasum -a 256)
        unpack=tar
        ;;
    MINGW*:x86_64|MSYS*:x86_64)
        root=/c/fhci
        prefix=$(cygpath -m "$root")
        checksum=(sha256sum)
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
echo "Restoring $archive"
# Do not pass the registry credential to Cargo, tests or the redirected host.
token=$(buildkite-agent secret get PACKAGES_TOKEN)
printf 'Authorization: Bearer %s\n' "$token" | curl --fail --silent --show-error \
    --location --retry 3 --header @- --output "$archive" "$url"
unset token
echo "$TOOLCHAIN_SHA256  $archive" | "${checksum[@]}" -c -
mkdir "$root"
"$unpack" -xzf "$archive" -C "$root"
rm "$archive"
export RUSTUP_HOME="$prefix/rustup" CARGO_HOME="$prefix/cargo"
export FREEHANDS_OPAM_ROOT="$prefix/opam" RUSTUP_AUTO_INSTALL=0
export PATH="$root/cargo/bin:$PATH"
rustc -Vv
cargo nextest --version
# Preserve pipefail and the original failure code even if GitHub reporting
# isn't configured. The toolchain download above must never be captured.
log=$(mktemp)
trap 'rm -f "$log"' EXIT
if bash tools/ci/test.sh run 2>&1 | tee "$log"; then
    :
else
    status=$?
    bash tools/ci/native-failure.sh < "$log" || echo 'Native status notification unavailable' >&2
    exit "$status"
fi
if [[ -n ${BUILDKITE_TAG:-} ]]; then
    CARGO_NET_OFFLINE=true bash tools/ci/package.sh
fi
