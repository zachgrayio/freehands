#!/usr/bin/env bash
# One-time setup inside an existing, dedicated OCaml 5.3 MSVC switch. Git Bash.
set -euo pipefail
unset MSYSTEM
root=$(cd "$(dirname "$0")" && pwd)
if [[ $(opam exec -- ocamlc -config-var system) != win64 ]]; then
    echo 'Select a 64-bit Windows MSVC switch first.' >&2
    exit 1
fi
prefix=$(cygpath -u "$(opam var prefix | tr -d '\r')")
# Keep the pins outside Cargo's disposable target/ and the project workspace.
src="$prefix/freehands-src"
mkdir -p "$src"
cd "$src"
if [[ ! -e shexp ]]; then
    rev=d7c292e917c1f4d9547d1d325684bb157a40325f
    curl -fLsS "https://github.com/janestreet/shexp/archive/$rev.tar.gz" -o shexp.tgz
    echo 'd89b751c86e268e8a530b440ce6f57c26d37d3293dcef30f4359c2e0f8c1bbcc  shexp.tgz' | sha256sum -c -
    tar -xf shexp.tgz
    (cd "shexp-$rev" && git apply --unidiff-zero "$root/shexp-windows.patch")
    mv "shexp-$rev" shexp
fi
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
for pkg in base posixat shexp; do
    opam pin add "$pkg" "./$pkg" --kind=path --no-action -y
done
opam install -y ocamlfind shexp yojson ppx_let ppx_string ppx_sexp_conv
