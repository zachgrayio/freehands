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
        asset=bazelisk-darwin-arm64
        digest=c3e737c6728970d967a9b0a06d1314fe1b829224f13ffc2360b9b97dae8db0d8
        # Buildkite mounts a sparse bundle at the declared checkout-relative path.
        cache=$(cd bazel-cache && pwd -P)
        export BAZELISK_HOME="$cache/bazelisk"
        ;;
    MINGW*:x86_64|MSYS*:x86_64)
        root=/c/fhci
        prefix=$(cygpath -m "$root")
        checksum=(sha256sum)
        platform=windows
        asset=bazelisk-windows-amd64.exe
        digest=19ec714cfaae7bffbf9379c4f19cf7f7b22fce7f2573950f6815cb0da977e398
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
# Restore the locked opam switch now, defer Cargo until after Bazel cleanup.
"$unpack" -xzf "$archive" -C "$root" opam
export FREEHANDS_OPAM_ROOT="$prefix/opam"
# The bootstrap shell owns the restored PATH, MSVC and opam prefix. Never
# expose credentials to Bazel, its repository rules, or the tests.
bazel="$root/bazel"
if [[ $platform == windows ]]; then bazel+=.exe; fi
curl -fsSL --retry 3 "https://github.com/bazelbuild/bazelisk/releases/download/v1.31.0/$asset" -o "$bazel"
echo "$digest  $bazel" | "${checksum[@]}" -c -
chmod +x "$bazel"
# Git Bash must not convert //package:target to a UNC path.
export MSYS2_ARG_CONV_EXCL='//'
config=("--config=ci_$platform")
startup=()
if [[ $platform == macos ]]; then
    # Bazel rejects a repository contents cache under the checkout. Keep
    # the download and action caches on the mounted volume, not expanded repos.
    config+=("--disk_cache=$cache/actions" "--repository_cache=$cache/repos" --repo_contents_cache=)
else
    # Use the largest local volume. Keep the output prefix short on Windows.
    drive=$(powershell.exe -NoProfile -Command '(Get-PSDrive -PSProvider FileSystem | Where-Object { $_.Free -gt 0 } | Sort-Object Free -Descending | Select-Object -First 1).Name' | tr -d '\r')
    [[ $drive =~ ^[A-Za-z]$ ]]
    startup+=("--output_user_root=$drive:/fhbz")
    config+=(--repository_cache= --nokeep_going)
    df -h
fi
bz() { "$bazel" "${startup[@]}" "$@"; }
bz build "${config[@]}" //:freehands
bz test "${config[@]}" //code_modes/... //gui:gui_test //tools/ci:pipeline_test //xtask:package_test
bz run "${config[@]}" //xtask:standard -- package --check
if [[ -n ${BUILDKITE_TAG:-} ]]; then
    release=$(bz run "${config[@]}" -c opt //xtask:standard -- package)
    buildkite-agent artifact upload "$release"
fi
if [[ ${BUILDKITE_MESSAGE:-} =~ \[(cpp|all-platforms)\] ]]; then
    if [[ $platform == windows ]]; then bz clean; fi
    bz test "${config[@]}" //code_modes/cpp:smoke
fi
if [[ $platform == windows ]]; then bz clean --expunge; fi
unset MSYS2_ARG_CONV_EXCL
"$unpack" -xzf "$archive" -C "$root" rustup cargo/bin
rm "$archive"
export RUSTUP_HOME="$prefix/rustup" CARGO_HOME="$prefix/cargo" RUSTUP_AUTO_INSTALL=0
export PATH="$root/cargo/bin:$PATH"
bash tools/ci/test.sh run
