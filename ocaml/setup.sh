#!/usr/bin/env bash
# Run once inside a dedicated OCaml 5.3 switch (Git Bash on Windows).
set -euo pipefail
unset MSYSTEM
root=$(cd "$(dirname "$0")" && pwd)
system=$(opam exec -- ocamlc -config-var system | tr -d '\r')
prefix=$(opam var prefix | tr -d '\r')
if [[ ${OS:-} == Windows_NT ]]; then
    if [[ $system != win64 ]]; then
        echo 'Select a 64-bit Windows MSVC switch first.' >&2
        exit 1
    fi
    prefix=$(cygpath -u "$prefix")
fi
# Store the pinned sources with the switch, outside Cargo's disposable target/.
src="$prefix/freehands-src"
mkdir -p "$src"
cd "$src"
if [[ ! -e shexp ]]; then
    rev=d7c292e917c1f4d9547d1d325684bb157a40325f
    curl -fLsS "https://github.com/janestreet/shexp/archive/$rev.tar.gz" -o shexp.tgz
    if command -v sha256sum >/dev/null; then
        check=(sha256sum)
    else
        check=(shasum -a 256)
    fi
    echo 'd89b751c86e268e8a530b440ce6f57c26d37d3293dcef30f4359c2e0f8c1bbcc  shexp.tgz' | "${check[@]}" -c -
    tar -xf shexp.tgz
    if [[ $system == win64 ]]; then
        patch -d "shexp-$rev" -p1 < "$root/shexp-windows.patch"
    fi
    mv "shexp-$rev" shexp
fi
if [[ $system == win64 ]]; then
    # MSVC doesn't understand GCC's unused attribute. Posixat omits the Windows
    # unsupported-operation stub for readlinkat, required when statically linked.
    if [[ ! -e base ]]; then
        opam source base.v0.17.3 --dir=base
        sed -i 's/__attribute__((unused)) value blk/value blk/' base/src/obj_stubs.c
    fi
    if [[ ! -e posixat ]]; then
        opam source posixat.v0.17.0 --dir=posixat
        sed -i '/^NA(readlinkat);/d; /^NA(fstatat);/a NA(readlinkat);' posixat/src/posixat_stubs.c
    fi
    for pkg in base posixat; do
        opam pin add "$pkg" "./$pkg" --kind=path --no-action -y
    done
fi
opam pin add shexp ./shexp --kind=path --no-action -y
opam install -y ocamlfind shexp base yojson ppx_let ppx_string ppx_sexp_conv
