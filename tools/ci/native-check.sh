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
mkdir "$root"
archive="$root/$archive"
# Do not pass the registry credential to Cargo, tests or the redirected host.
token=$(buildkite-agent secret get PACKAGES_TOKEN)
printf 'Authorization: Bearer %s\n' "$token" | curl --fail --silent --show-error \
    --location --retry 3 --header @- --output "$archive" "$url"
unset token
echo "$TOOLCHAIN_SHA256  $archive" | "${checksum[@]}" -c -
# Only the locked opam switch is needed; Bazel supplies Rust.
"$unpack" -xzf "$archive" -C "$root" opam
rm "$archive"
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
if [[ $platform == windows ]]; then
    # Use the largest local volume. Keep the output prefix short on Windows.
    drive=$(powershell.exe -NoProfile -Command '(Get-PSDrive -PSProvider FileSystem | Where-Object { $_.Free -gt 0 } | Sort-Object Free -Descending | Select-Object -First 1).Name' | tr -d '\r')
    [[ $drive =~ ^[A-Za-z]$ ]]
    startup+=("--output_user_root=$drive:/fhbz")
    df -h
fi
bz() { "$bazel" "${startup[@]}" "$@"; }
if [[ $platform == windows ]]; then trap 'bz clean --expunge || bz shutdown || true' EXIT; fi
bz build "${config[@]}" //:freehands
bz test "${config[@]}" //code_modes/... //gui:gui_test //tools/ci:pipeline_test //xtask:package_test
if [[ $platform == windows ]]; then
    bz test "${config[@]}" //:host_tests_windows
else
    bz test "${config[@]}" //:host_tests
    source tools/ci/test.sh
fi
bz run "${config[@]}" //xtask:standard -- package --check
if [[ -n ${BUILDKITE_TAG:-} ]]; then
    release=$(bz run "${config[@]}" -c opt //xtask:standard -- package)
    buildkite-agent artifact upload "$release"
fi
shopt -s nocasematch
if [[ $platform == windows && ${BUILDKITE_MESSAGE:-} =~ \[(windows-cpp|all-platforms)\] ]]; then
    # The agent verifies the hash and defaults to the current build only.
    buildkite-agent artifact download freehands_cpp.exe "$prefix" --step cpp-windows
    export FREEHANDS_WINDOWS_CPP="$prefix/freehands_cpp.exe"
    config+=(--config=prebuilt_cpp)
    check_cpp=true
elif [[ $platform == macos && ${BUILDKITE_MESSAGE:-} =~ \[(cpp|all-platforms)\] ]]; then
    check_cpp=true
fi
if [[ ${check_cpp:-false} == true ]]; then
    bz test "${config[@]}" //code_modes/cpp:smoke
    bz run "${config[@]}" //:freehands_cpp_dist -- code_mode check cpp
fi
