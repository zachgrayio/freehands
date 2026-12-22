"""Export only relocatable compiler inputs from a private, locked opam switch."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
RUNTIME = "shexp.process,base,yojson,re,ppx_string.runtime,ppx_sexp_conv.runtime-lib,ppx_compare.runtime-lib,ppx_here.runtime-lib"
EXTENSIONS = "ppx_let,ppx_string,ppx_sexp_conv,ppx_sexp_value,ppx_sexp_message,ppx_compare"


def export(prefix, sdk, headers, archives):
    bin_dir = prefix / "bin"
    lib = prefix / "lib"
    sdk.mkdir(parents=True, exist_ok=True)
    for tool in ("ocamlrun", "ocamlc.opt"):
        shutil.copy(bin_dir / (tool + EXE), sdk / (tool + EXE))

    # Resolve findlib metadata once, before discarding the absolute switch prefix.
    def query(*args):
        return subprocess.check_output(
            [bin_dir / ("ocamlfind" + EXE), "query", "-recursive", *args],
            text=True,
        ).splitlines()

    runtime = [Path(p).relative_to(lib).as_posix() for p in query(RUNTIME)]
    (sdk / "runtime.txt").write_text("\n".join(runtime))
    packages = query(
        "-predicates", "byte,mt,mt_posix,ppx_driver,custom_ppx", "-format", "%d|%a",
        f"compiler-libs.toplevel,{RUNTIME},{EXTENSIONS}",
    )
    link = []
    for line in packages:
        directory, archive = line.split("|", 1)
        link.append(Path(directory).relative_to(lib).as_posix() + "|" + archive)
    (sdk / "link.txt").write_text("\n".join(link))
    for path in lib.rglob("*"):
        if path.suffix in (".cma", ".cmi", ".cmo"):
            dest = sdk / path.relative_to(lib)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(path, dest)
    shutil.copytree(lib / "ocaml/caml", headers, dirs_exist_ok=True)
    for archive in archives:
        (source,) = lib.rglob(archive.name)
        archive.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(source, archive)


def main(bootstrap, sdk, headers, *archives):
    # A fresh switch cannot leak the user's opam config, package pins or credentials
    # into the cached SDK. Keep Windows paths short by working at the execroot.
    bash = os.environ.get("FREEHANDS_BASH", "bash")
    if WINDOWS and "FREEHANDS_BASH" not in os.environ:
        git = Path(subprocess.check_output(["git", "--exec-path"], text=True).strip())
        bash = git.parents[2] / "bin/bash.exe"
    with tempfile.TemporaryDirectory(dir=Path.cwd(), prefix="o") as tmp:
        root = Path(tmp).resolve()
        env = dict(os.environ, OPAMROOT=root.as_posix())
        if WINDOWS:
            db = Path(env.pop("FREEHANDS_CYGWIN_DB")).resolve(strict=True)
            env["FREEHANDS_CYGWIN"] = str(db.parents[2])
            # Python uppercases Windows environment keys. Cygwin's msvs-detect
            # uses case-sensitive printenv to locate Visual Studio's vswhere.exe.
            env["ProgramFiles(x86)"] = env.pop("PROGRAMFILES(X86)")
            scratch = root / "tmp"
            scratch.mkdir()
            env.update(TEMP=str(scratch), TMP=str(scratch))
        subprocess.run([bash, bootstrap.as_posix(), "--prepare"], check=True, env=env)
        export(root / ("win" if WINDOWS else "5.3.0"), sdk, headers, archives)


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
