"""Embed the pinned ordinary std sources, not a platform/compiler store."""

from pathlib import Path
import sys
import tarfile


with tarfile.open(sys.argv[1]) as archive, Path(sys.argv[2]).open("wb") as out:
    for file in archive:
        path = file.name.partition("/")[2]
        if (not path.startswith("std/") or not path.endswith(".blood")
                or path.endswith("_tests.blood") or path == "std/package.blood"):
            continue
        source = archive.extractfile(file).read()
        if b"\0" in source:
            raise ValueError(f"Unexpected NUL in {path}")
        out.write(path.encode() + b"\0" + source + b"\0")
