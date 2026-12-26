"""Compare warm Blood protocol round trips. See docs/native-blood.md for builds."""

import argparse
from contextlib import ExitStack
import csv
import json
import os
from pathlib import Path
import random
import statistics
import struct
import subprocess
import tempfile
import time


def call(worker, **request):
    body = json.dumps(request).encode()
    worker.stdin.write(struct.pack(">I", len(body)) + body)
    worker.stdin.flush()
    size, = struct.unpack(">I", worker.stdout.read(4))
    return json.loads(worker.stdout.read(size))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("old_worker", "ffi_worker", "native_worker", "old_cli", "new_cli"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--samples", type=int, default=51)
    parser.add_argument("--csv", type=Path, default=Path("times.csv"))
    args = parser.parse_args()
    rng = random.Random(404)
    root = Path(__file__).resolve().parents[2]
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
        out = Path(tmp) / "output"
        rows = csv.writer(stack.enter_context(args.csv.open("w", newline="")))
        rows.writerow(["case", "trial", "variant", "ms"])

        def start(binary, cli, cwd):
            # Never accidentally measure a system rg or a persistent index.
            env = dict(os.environ, PATH=tmp, FREEHANDS_EXE=str(cli.resolve()), BGREP_NO_CACHE="1")
            for key in ("RIPGREP_CONFIG_PATH", "BGREP_CONFIG_PATH", "BGREP_CACHE"):
                env.pop(key, None)
            worker = stack.enter_context(subprocess.Popen(
                [binary.resolve()], cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            ))
            if call(worker, type="initialize", protocol=1)["type"] != "ready":
                raise RuntimeError("worker initialization failed")
            return worker

        def execute(worker, code):
            t = time.perf_counter_ns()
            reply = call(worker, type="execute", action="eval", code=code, output=str(out),
                         description="bench", env=[])
            ms = (time.perf_counter_ns() - t) / 1e6
            data = out.read_bytes()
            if reply.get("status") != 0:
                raise RuntimeError((code, reply, data[:300]))
            return ms, data

        def compare(label, pair, code, expected):
            times = [[], []]
            for trial in range(-5, args.samples):
                for idx in rng.sample(range(2), 2):
                    ms, data = execute(pair[idx], code)
                    if sorted(data.splitlines()) != expected:
                        raise ValueError((label, idx, data[:200]))
                    if trial >= 0:
                        times[idx].append(ms)
                        rows.writerow([label, trial, ("rust", "blood")[idx], ms])
            a, b = map(statistics.median, times)
            print(f"{label:24} {a:7.3f} {b:7.3f} {100 * (b / a - 1):+6.1f}%", flush=True)

        old = start(args.old_worker, args.old_cli, tmp)
        ffi = start(args.ffi_worker, args.new_cli, tmp)
        native = start(args.native_worker, args.new_cli, tmp)
        print("case                     Rust ms Blood ms  delta")
        for kib in (64, 1024):
            text = b"let item = 123;\n" * (kib * 64) + b"XYZ"
            (Path(tmp) / "input").write_bytes(text)
            edit = 'replace_once(read("input"), "XYZ", "updated")'
            for worker in (old, native):
                if execute(worker, edit)[1] != text[:-3] + b"updated\n":
                    raise ValueError("incorrect edit")
            compare(f"{kib} KiB replace", (old, native), edit + ".len", [str(len(text) + 4).encode()])
            for label, pat in [("LF", "\n"), ("pair", " ="), ("four", "let "), ("miss", "UnknownSymbol")]:
                code = f'count_matches(read("input"), {json.dumps(pat)})'
                compare(f"{kib} KiB count {label}", (ffi, native), code, [str(text.count(pat.encode())).encode()])

        # Force each worker’s fallback: Rust in the host vs bgrep in Blood only.
        pair = [start(args.old_worker, args.old_cli, root), start(args.native_worker, args.new_cli, root)]
        for worker, version in zip(pair, (b"ripgrep ", b"bgrep ")):
            if not execute(worker, 'run("rg --version")')[1].startswith(version):
                raise ValueError("unexpected search engine")
        for label, flags in [("literal", ["-nF", "struct Transcript"]),
                             ("regex", ["-n", r"fn (begin|finish|cancel)\("]),
                             ("miss", ["-nF", "UnknownSymbol0123456789"]),
                             ("files", ["--files"])]:
            argv = json.dumps(["rg", *flags, "src"])
            if label == "miss":
                code = f'capture(r#"{argv}"#)'
                expected = [b'[1,""]']
            else:
                code = f'run(r#"{argv}"#)'
                expected = sorted(execute(pair[0], code)[1].splitlines())
                if not expected:
                    raise ValueError(label)
            compare("src/ " + label, pair, code, expected)


if __name__ == "__main__":
    main()
