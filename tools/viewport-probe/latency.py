"""Manual Linux PTY benchmark. Measures key-to-output latency, not GPU paint."""

import argparse
import csv
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import termios
from time import perf_counter_ns

from compare import capture, seed


def history(home, cwd, turns):
    seed(home, cwd, "chat")
    session = next((home / "sessions").iterdir())
    journal = session / "journal.jsonl"
    journal.write_bytes(journal.read_bytes() * turns)
    for name in ("transcript.json", "last_good.json"):
        path = session / name
        doc = json.loads(path.read_text())
        doc["items"] *= turns
        path.write_text(json.dumps(doc))
    meta = session / "session.json"
    data = json.loads(meta.read_text())
    data["calls"] = turns
    meta.write_text(json.dumps(data))


def measure(master, stream, screen, decode):
    if termios.tcgetattr(master)[3] & termios.ECHO:
        raise RuntimeError("terminal still echoes input")
    samples = []
    # A distinct two-cell glyph each time: neither spinner updates nor an
    # unfinished previous frame can count as the response to the next key.
    for i in range(168):
        glyph = chr(0x4E00 + i)
        key = glyph.encode()
        output = bytearray()
        start = perf_counter_ns()
        os.write(master, key)
        while key not in output:
            chunk = os.read(master, 65536)
            if not chunk:
                raise RuntimeError("host exited during draft")
            output.extend(chunk)
        elapsed = perf_counter_ns() - start
        # Decode outside the timed region. Check actual painted draft text,
        # not just the same bytes somewhere in an escape sequence.
        stream.feed(decode.decode(output))
        if not any(glyph in row for row in screen.display[-14:]):
            raise RuntimeError(f"missing draft marker {i}: {screen.display[-10:]}")
        if i >= 8:
            samples.append((i - 8, elapsed))
    return samples


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rust", type=Path)
    parser.add_argument("blood", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["host", "turns", "round", "key", "elapsed_ns"])
    with tempfile.TemporaryDirectory(prefix="fh-keys-") as root:
        cwd = Path(root) / "air_quality"
        cwd.mkdir()
        subprocess.run(["git", "init", "-qb", "main"], cwd=cwd, check=True)
        home = Path(root) / "profile"
        for n in range(args.rounds):
            for turns in (1, 100, 1000):
                order = ("rust", "blood")
                for host in reversed(order) if n % 2 else order:
                    home.mkdir()
                    history(home, cwd, turns)
                    samples = capture(
                        getattr(args, host).absolute(),
                        home,
                        cwd,
                        "chat",
                        120,
                        40,
                        None,
                        "http://127.0.0.1:1/v1",
                        after_ready=measure,
                    )
                    writer.writerows((host, turns, n, *row) for row in samples)
                    sys.stdout.flush()
                    shutil.rmtree(home)


if __name__ == "__main__":
    main()
