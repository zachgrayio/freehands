# Sourced by native-check.sh on Windows. No Bazel server or Rust toolchain.
# Only a miss in the native worker registry needs the locked opam switch.
registry=freehands-toolchains
worker="$root/dist/freehands_ocaml.exe"
registry_request() {
    local token
    token=$(buildkite-agent secret get PACKAGES_TOKEN) || return 1
    printf 'Authorization: Bearer %s\n' "$token" | curl -sS --header @- --write-out '%{http_code}' "$@"
}

restore_worker() {
    local key package url status
    # Hash Git objects, not checkout line endings, timestamps or the entire commit.
    key=$({
        echo "$TOOLCHAIN_SHA256"
        git ls-tree -r HEAD -- code_modes/ocaml/{build.rs,src,toolchain,*.txt,BUILD.bazel} \
            code_modes/{bundle.rs,protocol/rg.bash} bazel/opam.bzl rust-toolchain.toml
    } | sha256sum | cut -c1-64)
    package="freehands-ocaml-windows-x64-msvc-0.0.0-g$key.tgz"
    url="https://packages.buildkite.com/zachgray/$registry/files/$package"
    status=$(registry_request --location --retry 3 --output "$root/$package" "$url")
    case "$status" in
        200)
            echo "Restoring $package"
            "$unpack" -xzf "$root/$package" -C "$root/dist" freehands_ocaml.exe
            ;;
        404)
            echo "Building $package"
            restore_opam
            "$root/code_modes/ocaml/bootstrap.exe" --bazel "$worker"
            "$root/dist/freehands.exe" code_mode check ocaml
            "$unpack" -czf "$root/$package" -C "$root/dist" freehands_ocaml.exe
            status=$(registry_request --output /dev/null --form "file=@$root/$package" \
                "https://api.buildkite.com/v2/packages/organizations/zachgray/registries/$registry/packages")
            case "$status" in
                2??) echo "Published $package" ;;
                409) echo "Another job published $package" ;;
                *) echo "Worker upload failed: HTTP $status" >&2; exit 1 ;;
            esac
            ;;
        *) echo "Worker lookup failed: HTTP $status" >&2; exit 1 ;;
    esac
}

buildkite-agent artifact download windows_tests.tar.gz "$prefix" --step build-windows
"$unpack" -xzf "$root/windows_tests.tar.gz" -C "$root"
restore_worker
export PYTHON3="$prefix/python/python.exe"
export PATH="$root/python:$PATH"
# Recreate the one runfile consumed by xtask. Tests resolve dist/ from cwd.
export BUILD_WORKSPACE_DIRECTORY
BUILD_WORKSPACE_DIRECTORY=$(pwd -W)
printf '_main/dist/freehands.exe %s/dist/freehands.exe\n' "$prefix" > "$root/xtask/standard.exe.runfiles_manifest"
if [[ -n ${BUILDKITE_TAG:-} ]]; then
    release=$("$root/xtask/standard.exe" package)
    buildkite-agent artifact upload "$release"
else
    "$root/xtask/standard.exe" package --check
fi
(
    cd "$root"
    for suite in dist/*_test.exe dist/*_integration.exe gui/*_test.exe code_modes/*/*_test.exe xtask/*_test.exe; do
        echo "--- $suite"
        "$PYTHON3" "$BUILD_WORKSPACE_DIRECTORY/windows_test.py" "$prefix/$suite"
    done
)
shopt -s nocasematch
if [[ ${BUILDKITE_MESSAGE:-} =~ \[(windows-cpp|all-platforms)\] ]]; then
    buildkite-agent artifact download windows_cpp_tests.tar.gz "$prefix" --step cpp-windows
    "$unpack" -xzf "$root/windows_cpp_tests.tar.gz" -C "$root"
    cp "$root/dist/freehands.exe" "$root/cpp_dist/"
    "$PYTHON3" code_modes/cpp/smoke.py "$prefix/cpp_dist/freehands_cpp.exe" --jitlink
    "$root/cpp_dist/freehands.exe" code_mode check cpp
fi
