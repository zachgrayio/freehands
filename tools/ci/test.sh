#!/usr/bin/env bash
set -euo pipefail
platform=${1:?expected linux, macos or windows}
targets=(//...)
case $platform in
    linux)
        # The image includes Bazelisk. Also lint the manual Rust targets.
        bazel=(bazel)
        targets+=(--config=checks //:terminal //code_modes/cpp:prelude //tools/worker_bench:protocol //tools/worker_bench:helpers)
        ;;
    macos)
        asset=bazelisk-darwin-arm64
        digest=c3e737c6728970d967a9b0a06d1314fe1b829224f13ffc2360b9b97dae8db0d8
        checksum=(shasum -a 256)
        ;;
    windows)
        asset=bazelisk-windows-amd64.exe
        digest=19ec714cfaae7bffbf9379c4f19cf7f7b22fce7f2573950f6815cb0da977e398
        checksum=(sha256sum)
        # Keep paths short and stop Git Bash converting Bazel labels to UNC paths.
        export FREEHANDS_OPAM_ROOT=C:/fhci/opam MSYS2_ARG_CONV_EXCL='//'
        export FREEHANDS_BASH
        FREEHANDS_BASH=$(cygpath -w "$(command -v bash)")
        # Windows agents may only run hooks with Windows file extensions.
        if [[ ! -f .bazelrc.buildbuddy ]]; then
            bash .buildkite/hooks/pre-command
            trap 'bash .buildkite/hooks/post-command' EXIT
        fi
        ;;
    *) echo "Unknown platform: $platform" >&2; exit 1 ;;
esac

if [[ $platform != linux ]]; then
    exe="$(mktemp -d)/$asset"
    curl -fsSL --retry 3 "https://github.com/bazelbuild/bazelisk/releases/download/v1.31.0/$asset" -o "$exe"
    echo "$digest  $exe" | "${checksum[@]}" -c -
    chmod +x "$exe"
    bazel=("$exe")
    if [[ $platform == windows ]]; then
        bazel+=(--output_user_root=C:/b)
    fi
fi

bz() { "${bazel[@]}" "$1" "--config=ci_$platform" "${@:2}"; }

bz test "${targets[@]}"

# These repetitions must actually run, including both 16-peer samples.
if [[ $platform != windows ]]; then
    for n in 16 12 16; do
        bz test --nocache_test_results --test_env="FREEHANDS_STRESS_COUNT=$n" \
            --test_arg=--exact --test_arg=concurrent_agents //:dist/peer_stress_integration
    done
fi

shopt -s nocasematch
message=${BUILDKITE_MESSAGE:-}
if [[ -n ${BUILDKITE_TAG:-} || ( $platform == linux && ( ${BUILDKITE_BRANCH:-} == main || $message == *'[postmerge]'* ) ) ]]; then
    bz run -c opt //xtask:standard -- package
else
    bz run //xtask:standard -- package --check
fi

if [[ $message =~ \[(cpp|all-platforms)\] || ( $platform == windows && $message == *'[windows-cpp]'* ) ]]; then
    bz test //code_modes/cpp:smoke
    bz run //:freehands_full -- code_mode check cpp
fi
if [[ $platform == linux && $message == *'[bench-modes]'* ]]; then
    export CRITERION_HOME="$PWD/criterion"
    bz build -c opt //:freehands_full
    for bench in protocol inspectors helpers; do
        bz run -c opt "//tools/worker_bench:$bench" -- --bench
    done
fi
