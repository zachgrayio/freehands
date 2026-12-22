"""Build the embedded bytecode as C source. Bazel owns the C compilation and link."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main(sdk, output, *sources):
    sdk = sdk.resolve()
    if sdk.is_file():
        sdk = sdk.parent
    stdlib = sdk / "ocaml"
    exe = ".exe" if os.name == "nt" else ""
    compiler = sdk / ("ocamlc.opt" + exe)
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as tmp:
        for source in sources:
            shutil.copyfile(source, Path(tmp) / source.name)

        def run(*args):
            subprocess.run(args, cwd=tmp, env=dict(os.environ, OCAMLLIB=str(stdlib)), check=True)

        run(compiler, "-without-runtime", "-I", "+compiler-libs", "ocamlcommon.cma", "pack.ml", "-o", "pack.byte")
        runtime = (sdk / "runtime.txt").read_text().splitlines()
        run(sdk / ("ocamlrun" + exe), "pack.byte", stdlib, *(sdk / d for d in runtime))
        args = []
        for line in (sdk / "link.txt").read_text().splitlines():
            directory, archive = line.split("|", 1)
            args.extend(["-I", sdk / directory, archive])
        run(compiler, "-thread", *args, "-linkall", "-output-obj", "-o", output.absolute(),
            "interfaces.ml", "notebook.ml")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
