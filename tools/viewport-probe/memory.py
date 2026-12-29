"""Linux live SELF memory probe. Uses real Bash, an isolated PTY and a loopback model."""

import argparse
import base64
import csv
import fcntl
import json
import os
from pathlib import Path
import pty
import random
import select
import struct
import subprocess
import sys
import tempfile
import termios
import threading
from time import monotonic

from websockets.sync.server import serve

from compare import seed

# Include a control that doesn't reward compression of repetitive tool output.
CASES = {
    "cells": (512, 100),
    "entropy": (512, 100),
    "large": (8192, 5),
}


def memory(pid):
    fields = {}
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in ("VmRSS", "RssAnon", "VmHWM", "VmSwap"):
            fields[key] = int(value.split()[0])
    return [fields[k] for k in ("VmRSS", "RssAnon", "VmHWM", "VmSwap")]


def wait_for(fd, marker):
    # Watchdog for this manual benchmark only. Synchronize on actual output.
    deadline = monotonic() + 120
    tail = b""
    while marker not in tail:
        if not select.select([fd], [], [], max(0, deadline - monotonic()))[0]:
            raise RuntimeError(f"missing PTY marker {marker!r}")
        data = os.read(fd, 65536)
        if not data:
            raise RuntimeError("unexpected EOF")
        tail = tail[-len(marker) :] + data


def terminal():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def trial(binary, root, case):
    home, cwd = root / "home", root / "project"
    home.mkdir()
    cwd.mkdir()
    subprocess.run(["git", "init", "-qb", "main"], cwd=cwd, check=True)
    seed(home, cwd, "chat")
    session = next((home / "sessions").iterdir())
    size, count = CASES[case]
    doc = json.loads((session / "transcript.json").read_bytes())
    doc["items"][0]["content"][0]["text"] = "payload" * (size * 1024 // 7)
    for name in ("last_good.json", "transcript.json"):
        (session / name).write_text(json.dumps(doc))
    code = 'printf "%0*d" 18000 42'
    expected = "42".zfill(18000)
    if case == "entropy":
        code = "python3 -c 'import random,base64;print(base64.b64encode(random.Random(42).randbytes(13500)).decode())'"
        expected = base64.b64encode(random.Random(42).randbytes(13500)).decode()

    measured = threading.Event()

    def exchange(ws):
        for turn in (1, 2):
            for i in range(count + 1):
                request = json.loads(ws.recv())
                if i:
                    results = [
                        item["output"]
                        for item in request["input"]
                        if item.get("type") == "function_call_output"
                        and item["call_id"] == f"c{turn}_{i-1}"
                    ]
                    if len(results) != 1 or expected not in results[0]:
                        raise RuntimeError(f"invalid Bash output for {turn}/{i}")
                if i == count:
                    item = dict(
                        type="message",
                        role="assistant",
                        id=f"m{turn}",
                        content=[dict(type="output_text", text=f"MARKDONE{turn}")],
                    )
                else:
                    args = dict(action="eval", code=code, description="Verify cell")
                    item = dict(
                        type="function_call",
                        name="bash",
                        call_id=f"c{turn}_{i}",
                        arguments=json.dumps(args),
                    )
                response = dict(
                    id=f"r{turn}_{i}",
                    output=[item],
                    usage=dict(input_tokens=64, output_tokens=16),
                )
                ws.send(json.dumps(dict(type="response.completed", response=response)))
        measured.wait()

    with serve(exchange, "127.0.0.1", 0, max_size=40 << 20, compression=None) as server:
        port = server.socket.getsockname()[1]
        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(home),
            TERM="xterm-256color",
            COLORTERM="truecolor",
            LC_ALL="C.UTF-8",
            FREEHANDS_HOME=str(home),
            OPENAI_API_KEY="fixture",
            OPENAI_BASE_URL=f"http://127.0.0.1:{port}/v1",
        )
        args = [
            binary,
            "--auth",
            "api",
            "--model",
            "gpt-5.4",
            "tui",
            "--tool",
            "bash",
            "-c",
        ]
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        try:
            with subprocess.Popen(
                args,
                env=env,
                cwd=cwd,
                stdin=slave,
                stdout=slave,
                stderr=slave,
                preexec_fn=terminal,
            ) as proc:
                listener = threading.Thread(target=server.serve_forever)
                listener.start()
                try:
                    wait_for(master, b"Resumed")
                    start = monotonic()
                    for turn in (1, 2):
                        os.write(master, b"run my task\r")
                        wait_for(master, f"MARKDONE{turn}".encode())
                    elapsed = round(1000 * (monotonic() - start))
                    return [*memory(proc.pid), elapsed]
                finally:
                    measured.set()
                    proc.terminate()
                    server.shutdown()
                    listener.join()
        finally:
            os.close(slave)
            os.close(master)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rust", type=Path)
    parser.add_argument("blood", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(
        [
            "case",
            "round",
            "host",
            "rss_kib",
            "anon_kib",
            "peak_rss_kib",
            "swap_kib",
            "elapsed_ms",
        ]
    )
    hosts = ["rust", "blood"] + (["baseline"] if args.baseline else [])
    for rnd in range(args.runs):
        for case in CASES:
            for host in hosts:
                with tempfile.TemporaryDirectory() as root:
                    stats = trial(getattr(args, host).absolute(), Path(root), case)
                    writer.writerow([case, rnd, host, *stats])
                    sys.stdout.flush()
        hosts.append(hosts.pop(0))


if __name__ == "__main__":
    main()
