#!/usr/bin/env bash
# Private native OCaml 5.3 toolchain for Bazel and standalone SDK builds.
# Never change the user's opam switch.
set -euo pipefail
unset MSYSTEM OPAMSWITCH OPAM_SWITCH_PREFIX
export OPAMYES=1 OPAMNOENVNOTICE=1 OPAMASSUMEDEPEXTS=1
root=$(cd "$(dirname "$0")" && pwd)
cache=$OPAMROOT
switch=5.3.0
init=(--bare --no-setup)
# Docker already isolates the CI build. Nested bubblewrap namespaces are
# unavailable there; keep opam's normal sandbox for every host installation.
if [[ ${FREEHANDS_CI_CONTAINER:-} == 1 && -f /.dockerenv ]]; then
    init+=(--disable-sandboxing)
fi
compiler=(ocaml-base-compiler.5.3.0)
case "$(uname -s):$(uname -m)" in
    MINGW*:x86_64|MSYS*:x86_64)
        platform=x86_64-windows.exe
        digest=2548f0592abfa728432c85ef6d08bf97c295c1859ddca61876e33884336c130c
        cache=$(cygpath -u "$OPAMROOT")
        switch=win
        compiler+=(system-msvc)
        init+=(--git-location="$(cygpath -w /cmd)") ;;
    Linux:x86_64) platform=x86_64-linux; digest=b533d393a6967150d6ef41cb3d71e147e93ecbabeb59e921aa412c0ae79ebe3d ;;
    Linux:aarch64) platform=arm64-linux; digest=8b24ef2f3f44a31763f54878454fb52afa1f2db7e00abed58b8d4e7ee7e290a6 ;;
    Darwin:x86_64) platform=x86_64-macos; digest=c5bb19c813ae9a4317b5ff2845ba52a51c96648c08faa0ecc14900fb61b198c7 ;;
    Darwin:arm64) platform=arm64-macos; digest=3e7f67bda3ba0bf72f597917b17dc337ed5a1bd48224df8b747bb35ce05c569e ;;
    *) echo 'Unsupported bootstrap platform. Build on Windows x64, macOS or Linux (x64 or arm64).' >&2; exit 1 ;;
esac

check=(sha256sum)
command -v sha256sum >/dev/null || check=(shasum -a 256)
# Two checkouts can share one switch. Reconcile it whenever their inputs differ.
key=$(cat "$root"/{bootstrap.sh,freehands.opam,freehands.opam.locked,windows.patch} | "${check[@]}" | cut -c1-64)
stamp="$cache/$switch/freehands.lock"

fetch() {
    local url=$1 file=$2 sha=$3
    curl -fsSL --retry 3 "$url" -o "$file.tmp"
    echo "$sha  $file.tmp" | "${check[@]}" -c -
    mv "$file.tmp" "$file"
}

setup_cygwin() {
    local tools=$1 sha file
    mkdir -p "$tools/cache" "$tools/tmp"
    read -r sha file < "$root/cygwin.sha256"
    fetch "https://cygwin.com/setup/$file" "$tools/setup-x86_64.exe" "$sha"
    # Opam's --cygwin-internal-install uses noinput, which still displays
    # setup's progress window. Use hidden instead.
    (
        cd "$tools"
        export TEMP=$(cygpath -w "$PWD/tmp")
        export TMP=$TEMP
        ./setup-x86_64.exe --quiet-mode hidden --no-admin --no-write-registry \
            --no-desktop --no-shortcuts --no-startmenu --no-replaceonreboot --no-version-check \
            --root "$(cygpath -w "$PWD/root")" --local-package-dir "$(cygpath -w "$PWD/cache")" \
            --only-site --site https://cygwin.mirror.constant.com/ --packages make,tar,unzip,rsync
        # Match opam's private Cygwin mount policy. Don't rewrite Windows file ACLs.
        sed -i 's/ binary,/ noacl,binary,/' root/etc/fstab
        for tool in cygcheck make tar unzip rsync; do
            test -f "root/bin/$tool.exe" || { echo "Missing Cygwin tool: $tool" >&2; exit 1; }
        done
        rm -rf cache tmp setup-x86_64.exe
    )
}

opam="$cache/opam-2.6.1-$platform"
prepare() {
    if [[ ! -x $opam ]]; then
        fetch "https://github.com/ocaml/opam/releases/download/2.6.1/${opam##*/}" "$opam" "$digest"
        chmod +x "$opam"
    fi
    if [[ ! -f $cache/config ]]; then
        if [[ $switch == win ]]; then
            local tools="$cache/.cygwin"
            setup_cygwin "$tools"
            init+=(--cygwin-location="$(cygpath -w "$tools/root")")
        fi
        "$opam" init "${init[@]}"
    fi
    if [[ ! -f $cache/$switch/.opam-switch/switch-config ]]; then
        "$opam" switch create "$switch" "${compiler[@]}" --no-switch
    fi
    rm -f "$stamp"
    export OPAMSWITCH=$switch
    local src="$cache/$switch/src-${key:0:12}"
    mkdir -p "$src"
    cd "$src"
    local rev=d7c292e917c1f4d9547d1d325684bb157a40325f
    unpack shexp "$rev" d89b751c86e268e8a530b440ce6f57c26d37d3293dcef30f4359c2e0f8c1bbcc
    if [[ $switch == win ]]; then
        unpack base v0.17.3 3f3f64789ab25bb5cb7f5f907dd651dec9cc9440981822fe75df6b94344b7208
        unpack posixat v0.17.0 6f45df31dccb16b014243b1c155d5dbc59de3184562f4869cd9f6e3d05be03cc
        git apply --unidiff-zero < "$root/windows.patch"
        "$opam" pin add base.v0.17.3 ./base --kind=path --no-action
        "$opam" pin add posixat.v0.17.0 ./posixat --kind=path --no-action
    fi
    "$opam" pin add shexp.dev ./shexp --kind=path --no-action
    cp "$root"/freehands.opam{,.locked} .
    "$opam" install --locked --deps-only ./freehands.opam
}

unpack() {
    local name=$1 rev=$2 sha=$3
    fetch "https://github.com/janestreet/$name/archive/$rev.tar.gz" "$name.tgz" "$sha"
    mkdir -p "$name"
    tar -xf "$name.tgz" --strip-components=1 -C "$name"
}

# Only publish the stamp after a successful install. Never reuse a partially
# updated switch, even if another branch switches back to the previous lock.
if [[ ! -x $opam || ! -f $stamp || $(cat "$stamp") != "$key" ]]; then
    echo 'Preparing cached OCaml 5.3 build tools. The first build may take several minutes.' >&2
    (prepare) >&2
    echo "$key" > "$stamp"
fi
