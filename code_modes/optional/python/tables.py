"""Bounded v1 table previews and the host-owned newline-delimited row cache."""

import json
import sys
from contextlib import nullcontext
from itertools import islice
from typing import Any


def preview(value: Any, path: str | None) -> str | None:
    # Inspect loaded modules only. Ordinary cells must not import NumPy or Polars.
    pl = sys.modules.get("polars")
    np = sys.modules.get("numpy")
    if pl and type(value) is getattr(pl, "DataFrame", None):
        frame = value[:, :64]
        columns = frame.columns
        numeric = [dtype.is_numeric() for dtype in frame.dtypes]
        rows = frame.iter_rows()
    elif np and type(value) is getattr(np, "ndarray", None) and value.ndim == 2:
        columns = [str(i) for i in range(min(64, value.shape[1]))]
        numeric = [value.dtype.kind in "iuf"] * len(columns)
        rows = iter(value[:, :64])
    else:
        return None
    height, width = value.shape
    remaining = 65536 - sum(len(name.encode()) for name in columns)
    if not columns or remaining < 0:
        return None
    shown = []
    cached = size = 0
    limit = 500_000 // len(columns) if path else 50
    with open(path, "wb") if path else nullcontext() as cache:
        for row in islice(rows, limit):
            fields = [None if v is None else str(v) for v in row]
            lengths = [len(v.encode()) for v in fields if v is not None]
            if max(lengths, default=0) > 65536:
                break
            if len(shown) < 50:
                remaining -= sum(lengths)
                if remaining >= 0:
                    shown.append(fields)
            if cache:
                line = (
                    json.dumps(
                        fields, ensure_ascii=False, separators=(",", ":")
                    ).encode()
                    + b"\n"
                )
                size += len(line)
                if size > 16 * 1024 * 1024:
                    break
                cache.write(line)
                cached += 1
    # A nonempty table with no displayable row is unusable in the worksheet.
    if height and not shown:
        return None
    return json.dumps(
        {
            "columns": columns,
            "numeric": numeric,
            "rows": shown,
            "total_rows": height,
            "total_columns": width,
            "cached_rows": cached,
        }
    )
