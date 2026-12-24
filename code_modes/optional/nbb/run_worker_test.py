"""Run nbb's worker.test.mjs with the locked Node.js and nbb from mise.lock."""

import os
from pathlib import Path
import subprocess
import sys
from python.runfiles import Runfiles

files = Runfiles.Create()
node = Path(files.Rlocation(sys.argv[1], source_repo=""))
nbb_bin = Path(files.Rlocation(sys.argv[2], source_repo=""))
test_file = Path(files.Rlocation(sys.argv[3], source_repo=""))

for label, path in [("node", node), ("nbb", nbb_bin), ("test", test_file)]:
    if not path.is_file():
        sys.exit(f"Missing {label} runfile: {path}")

env = dict(os.environ, FREEHANDS_NBB_BIN=str(nbb_bin.resolve()))
sys.exit(subprocess.run([str(node.resolve()), "--test", str(test_file.resolve())], env=env).returncode)
