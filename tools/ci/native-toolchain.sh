#!/usr/bin/env bash
# Run only on a fresh native hosted worker. opam embeds absolute paths.
set -euo pipefail
case "$(uname -s):$(uname -m)" in
    Darwin:arm64)
        target=aarch64-apple-darwin
        root=/Users/Shared/freehands-ci
        init_sha=20ef5516c31b1ac2290084199ba77dbbcaa1406c45c1d978ca68558ef5964ef5
        nextest=universal-apple-darwin
        nextest_sha=0418664e66de28e13d9e2cf8c3e0db947b2f59c6d5133c593538aef4e23f4ca8
        checksum=(shasum -a 256)
        exe=
        xcrun --find clang
        ;;
    MINGW*:x86_64|MSYS*:x86_64)
        target=x86_64-pc-windows-msvc
        # Git Bash prepends /usr/bin, whose link.exe is a hard-link utility.
        # Keep the vcvars64 compiler directory ahead of it for rustc and opam.
        compiler=$(command -v cl.exe)
        export PATH="${compiler%/*}:$PATH"
        [[ $(command -v link.exe) == "${compiler%/*}/link.exe" ]] || {
            echo 'Expected link.exe next to cl.exe' >&2; exit 1
        }
        root=/c/fhci
        init_sha=88d8258dcf6ae4f7a80c7d1088e1f36fa7025a1cfd1343731b4ee6f385121fc0
        nextest=$target
        nextest_sha=f87b8ed439cdcee1a9d623a9535babf964ab02854904c8a25380d8bded267b40
        checksum=(sha256sum)
        exe=.exe
        ;;
    *) echo 'Expected Apple Silicon or Windows x64 with Git Bash.' >&2; exit 1 ;;
esac

# Files requires BASENAME-SEMVER.EXT. Prefix the SHA with 'g' so even an
# all-numeric commit is a valid SemVer prerelease identifier.
commit=$(git rev-parse HEAD)
archive="${TOOLCHAIN_PACKAGE:?missing package name}-0.0.0-g${commit}.tgz"
registry=freehands-toolchains
url="https://packages.buildkite.com/zachgray/$registry/files/$archive"

# Keep the credential out of the build environment, command arguments and archive.
registry_request() {
    local token
    token=$(buildkite-agent secret get PACKAGES_TOKEN) || return 1
    printf 'Authorization: Bearer %s\n' "$token" | curl --silent --show-error \
        --header @- --output /dev/null --write-out '%{http_code}' "$@"
}

status=$(registry_request --head "$url")
case "$status" in
    200|302|307) echo "Already published: $url"; exit 0 ;;
    404) ;;
    *) echo "Registry lookup failed: HTTP $status" >&2; exit 1 ;;
esac

fetch() {
    curl --fail --location --silent --show-error --retry 3 "$1" -o "$2"
    echo "$3  $2" | "${checksum[@]}" -c -
}

# Fail rather than mix a previous installation or credentials into an archive.
mkdir "$root"
prefix=$root
if [[ -n $exe ]]; then prefix=$(cygpath -m "$root"); fi
export RUSTUP_HOME="$prefix/rustup" CARGO_HOME="$prefix/cargo"
export FREEHANDS_OPAM_ROOT="$prefix/opam"
export PATH="$root/cargo/bin:$PATH"
fetch "https://static.rust-lang.org/rustup/archive/1.28.2/$target/rustup-init$exe" \
    "rustup-init$exe" "$init_sha"
chmod +x "rustup-init$exe"
"./rustup-init$exe" -y --no-modify-path --default-toolchain none
rustup set auto-self-update disable
# Read the version and components from the checkout's rust-toolchain.toml.
rustup show active-toolchain
rustc -Vv
version=0.9.154
fetch "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$version/cargo-nextest-$version-$nextest.tar.gz" \
    nextest.tar.gz "$nextest_sha"
tar -xzf nextest.tar.gz -C "$root/cargo/bin"
cargo nextest --version

# Exercise build.rs, linking and the embedded interpreter, not just rustc.
cargo nt --no-default-features --test protocol -- --exact \
    notebook::inspector_snapshots_follow_the_actual_interpreter_stack

# Include only the installed tools, never Cargo credentials, sources or targets.
# opam's command logs can contain environment dumps. Never publish them.
tar -czf "$archive" --exclude='opam/log' --exclude='opam/download-cache' \
    --exclude='*/.opam-switch/build' -C "$root" rustup cargo/bin opam

status=$(registry_request --form "file=@$archive" \
    "https://api.buildkite.com/v2/packages/organizations/zachgray/registries/$registry/packages")
case "$status" in
    2??) echo "Published: $url" ;;
    *) echo "Upload failed for $archive: HTTP $status" >&2; exit 1 ;;
esac
