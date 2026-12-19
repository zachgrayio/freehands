#!/usr/bin/env bash
# Private native toolchain for build.rs. Never change the user's opam switch.
set -euo pipefail
unset MSYSTEM OPAMSWITCH OPAM_SWITCH_PREFIX
export OPAMYES=1 OPAMNOENVNOTICE=1 OPAMASSUMEDEPEXTS=1
root=$(cd "$(dirname "$0")" && pwd)
cache=$OPAMROOT
switch=5.3.0
init=(--bare --no-setup)
compiler=(ocaml-base-compiler.5.3.0)
case "$(uname -s):$(uname -m)" in
    MINGW*:x86_64|MSYS*:x86_64)
        platform=x86_64-windows.exe
        digest=2548f0592abfa728432c85ef6d08bf97c295c1859ddca61876e33884336c130c
        cache=$(cygpath -u "$OPAMROOT")
        switch=win
        compiler+=(system-msvc)
        init+=(--cygwin-internal-install --git-location="$(cygpath -w /cmd)") ;;
    Linux:x86_64) platform=x86_64-linux; digest=b533d393a6967150d6ef41cb3d71e147e93ecbabeb59e921aa412c0ae79ebe3d ;;
    Linux:aarch64) platform=arm64-linux; digest=8b24ef2f3f44a31763f54878454fb52afa1f2db7e00abed58b8d4e7ee7e290a6 ;;
    Darwin:x86_64) platform=x86_64-macos; digest=c5bb19c813ae9a4317b5ff2845ba52a51c96648c08faa0ecc14900fb61b198c7 ;;
    Darwin:arm64) platform=arm64-macos; digest=3e7f67bda3ba0bf72f597917b17dc337ed5a1bd48224df8b747bb35ce05c569e ;;
    *) echo 'Unsupported bootstrap platform. Supply a prepared OCaml 5.3 switch.' >&2; exit 1 ;;
esac

fetch() {
    local url=$1 file=$2 sha=$3
    local check=(sha256sum)
    command -v sha256sum >/dev/null || check=(shasum -a 256)
    curl -fsSL --retry 3 "$url" -o "$file.tmp"
    echo "$sha  $file.tmp" | "${check[@]}" -c -
    mv "$file.tmp" "$file"
}

opam="$cache/opam-2.6.1-$platform"
prepare() {
    if [[ ${CARGO_NET_OFFLINE:-false} == true ]]; then
        echo 'OCaml build cache is empty. Run cargo build once with networking enabled.' >&2
        exit 1
    fi
    if [[ ! -x $opam ]]; then
        fetch "https://github.com/ocaml/opam/releases/download/2.6.1/${opam##*/}" "$opam" "$digest"
        chmod +x "$opam"
    fi
    if [[ ! -f $cache/config ]]; then
        "$opam" init "${init[@]}"
    fi
    if [[ ! -f $cache/$switch/.opam-switch/switch-config ]]; then
        "$opam" switch create "$switch" "${compiler[@]}" --no-switch
    fi
    export OPAMSWITCH=$switch
    local src="$cache/$switch/freehands-src"
    mkdir -p "$src"
    cd "$src"
    if [[ ! -e shexp ]]; then
        local rev=d7c292e917c1f4d9547d1d325684bb157a40325f
        fetch "https://github.com/janestreet/shexp/archive/$rev.tar.gz" shexp.tgz d89b751c86e268e8a530b440ce6f57c26d37d3293dcef30f4359c2e0f8c1bbcc
        tar -xf shexp.tgz
        if [[ $switch == win ]]; then
            git -C "shexp-$rev" apply --unidiff-zero < "$root/shexp-windows.patch"
        fi
        mv "shexp-$rev" shexp
    fi
    if [[ $switch == win ]]; then
        # Fix a GCC-only attribute and the missing Windows readlinkat stub.
        if [[ ! -e base ]]; then
            "$opam" source base.v0.17.3 --dir=base
            sed -i 's/__attribute__((unused)) value blk/value blk/' base/src/obj_stubs.c
        fi
        if [[ ! -e posixat ]]; then
            "$opam" source posixat.v0.17.0 --dir=posixat
            sed -i '/^NA(readlinkat);/d; /^NA(fstatat);/a NA(readlinkat);' posixat/src/posixat_stubs.c
        fi
        for pkg in base posixat; do
            "$opam" pin add "$pkg" "./$pkg" --kind=path --no-action
        done
    fi
    "$opam" pin add shexp ./shexp --kind=path --no-action
    "$opam" install ocamlfind shexp base yojson ppx_let ppx_string ppx_sexp_conv
}

# Only the nested build script writes Cargo directives on stdout.
if [[ ! -x $opam ]] || ! "$opam" exec --switch="$switch" -- ocamlfind query shexp.process,base,yojson,ppx_let,ppx_string,ppx_sexp_conv &>/dev/null; then
    echo 'Preparing cached OCaml 5.3 build tools. The first build may take several minutes.' >&2
    (prepare) >&2
fi
exec "$opam" exec --switch="$switch" -- "$FREEHANDS_BUILD_SCRIPT" --compile-notebook
