"""Check stored names, not the paths a tolerant extractor produces (#98)."""

import sys
from zipfile import ZipFile

from python.runfiles import runfiles


files = runfiles.Create()
for path in sys.argv[1:]:
    with ZipFile(files.Rlocation(path, source_repo="")) as archive:
        names = archive.namelist()
    for name in names:
        parts = name.removesuffix("/").split("/")
        if "\\" in name or ":" in name or any(p in ("", ".", "..") for p in parts):
            raise ValueError(f"Invalid Windows ZIP entry: {name!r}")
    if "freehands.exe" not in names:
        raise ValueError("Missing freehands.exe at archive root")
