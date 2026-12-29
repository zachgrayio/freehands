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
from time import monotonic, sleep

from websockets.sync.server import serve

from compare import seed

# Include a control that doesn't reward compression of repetitive tool output.
CASES = {
    "cells": (512, 100),
    "entropy": (512, 100),
    "large": (8192, 5),
    "artifacts": (512, 100),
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


def cpu(pid, group):
    # /proc/<pid>/stat includes every host thread but not reaped children.
    # Also capture the cgroup, including short-lived or detached helpers.
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()
    ticks = int(fields[11]) + int(fields[12])
    counters = dict(row.split() for row in (group / "cpu.stat").read_text().splitlines())
    tree = [int(counters[k]) / 1000 for k in ("usage_usec", "user_usec", "system_usec")]
    return [ticks * 1000 / os.sysconf("SC_CLK_TCK"), *tree]


def desktop_window(proc):
    # Never type into the focused window: address only our child's X11 ID.
    # X_QueryTree can report BadWindow if an unrelated window disappears
    # during discovery. Retry discovery only, never the measured turn.
    deadline = monotonic() + 20
    while True:
        found = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--pid", str(proc.pid)],
            text=True, capture_output=True, timeout=5,
        )
        if not found.returncode:
            window, = found.stdout.splitlines()
            break
        if proc.poll() is not None or monotonic() >= deadline:
            raise RuntimeError(f"cannot locate desktop: {found.stderr}")
        sleep(0.1)
    subprocess.run(["xdotool", "windowsize", window, "3684", "2032"], check=True)
    # Exclude shader warmup and layout from active CPU. This is a manual probe.
    sleep(1)
    geometry = subprocess.check_output(["xdotool", "getwindowgeometry", "--shell", window], text=True)
    if not {"WIDTH=3684", "HEIGHT=2032"}.issubset(geometry.splitlines()):
        raise RuntimeError(f"unexpected desktop size: {geometry}")
    return window


def desktop_turn(window, proc, journal, marker):
    subprocess.run(["xdotool", "key", "--window", window, "w", "o", "r", "k", "Return"], check=True)
    deadline = monotonic() + 120
    while marker not in journal.read_bytes():
        if proc.poll() is not None or monotonic() >= deadline:
            raise RuntimeError(f"missing desktop journal marker {marker!r}")
        sleep(0.02)


def trial(binary, root, case, group=None, no_login=False, desktop=False):
    home, cwd = root / "home", root / "project"
    home.mkdir()
    cwd.mkdir()
    subprocess.run(["git", "init", "-qb", "main"], cwd=cwd, check=True)
    if case == "artifacts":
        # Same payload as cells, but exercise the private snapshot's ignore
        # rules and the checkout's .gitignore rather than an empty tree.
        (cwd / ".gitignore").write_text("target/\nbazel-*\n")
        for name in ("target/debug", "node_modules/lib", ".venv", "bazel-out", "__pycache__"):
            folder = cwd / name
            folder.mkdir(parents=True)
            (folder / "generated").write_text("content")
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
        if desktop:
            for key in ("DISPLAY", "XAUTHORITY", "XDG_RUNTIME_DIR"):
                if key in os.environ:
                    env[key] = os.environ[key]
            env["XDG_CACHE_HOME"] = str(Path.home() / ".cache")
        if no_login:
            env["FREEHANDS_NOTEBOOK_LOGIN"] = "0"
        args = [
            binary,
            "--auth",
            "api",
            "--model",
            "gpt-5.4",
            "--gui" if desktop else "tui",
            "--tool",
            "bash",
            "-c",
        ]
        if group:
            args = [
                "/bin/sh", "-ec", 'echo 0 > "$1"; shift; exec "$@"',
                "bench", group / "cgroup.procs", *args,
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
                    if desktop:
                        window = desktop_window(proc)
                    else:
                        wait_for(master, b"Resumed")
                    before = cpu(proc.pid, group) if group else []
                    start = monotonic()
                    for turn in (1, 2):
                        marker = f"MARKDONE{turn}".encode()
                        if desktop:
                            desktop_turn(window, proc, session / "journal.jsonl", marker)
                        else:
                            os.write(master, b"run my task\r")
                            wait_for(master, marker)
                    elapsed = round(1000 * (monotonic() - start))
                    after = cpu(proc.pid, group) if group else []
                    delta = [round(b - a, 3) for a, b in zip(before, after)]
                    return [*memory(proc.pid), elapsed, *delta]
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
    parser.add_argument("--cpu", action="store_true", help="Linux: run in a delegated user unit with PYTHONPATH=evals")
    parser.add_argument("--no-login", action="store_true", help="pass FREEHANDS_NOTEBOOK_LOGIN=0 to all hosts")
    parser.add_argument("--desktop", action="store_true", help="visible X11 GPU session, needs xdotool")
    parser.add_argument("--cases", nargs="+", choices=list(CASES), default=["cells", "entropy", "large"])
    args = parser.parse_args()
    extra = []
    if args.cpu:
        from host_bench import delegate, trial_group
        parent = delegate()
        extra = ["host_cpu_ms", "tree_cpu_ms", "tree_user_ms", "tree_system_ms"]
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
            *extra,
        ]
    )
    hosts = ["rust", "blood"] + (["baseline"] if args.baseline else [])
    for rnd in range(args.runs):
        for case in args.cases:
            for host in hosts:
                with tempfile.TemporaryDirectory() as root:
                    binary = getattr(args, host).absolute()
                    if args.cpu:
                        with trial_group(parent) as group:
                            stats = trial(binary, Path(root), case, group, args.no_login, args.desktop)
                    else:
                        stats = trial(binary, Path(root), case, no_login=args.no_login, desktop=args.desktop)
                    writer.writerow([case, rnd, host, *stats])
                    sys.stdout.flush()
        hosts.append(hosts.pop(0))


if __name__ == "__main__":
    main()
