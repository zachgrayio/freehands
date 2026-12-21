"""Small trusted, unsandboxed v1 worker. No Freehands package required."""
import json
import os
import struct
import sys
import traceback

# Reserve the original pipes for the protocol, even when a cell starts a child.
source = os.fdopen(os.dup(0), "rb")
sink = os.fdopen(os.dup(1), "wb")
with open(os.devnull, "rb+") as null:
    os.dup2(null.fileno(), 0)
    os.dup2(null.fileno(), 1)


def send(**message):
    data = json.dumps(message).encode()
    sink.write(struct.pack(">I", len(data)) + data)
    sink.flush()


cwd = os.getcwd()
baseline = dict(os.environ)
namespace = {"__name__": "__main__"}
depth = 0
while header := source.read(4):
    size, = struct.unpack(">I", header)
    if size > 16 * 1024 * 1024:
        raise ValueError("oversized frame")
    request = json.loads(source.read(size))
    if request == {"type": "prompt", "protocol": 1}:
        send(type="prompt", protocol=1, name="python",
             instructions="Evaluate Python in a persistent interpreter. Use print for output.")
        break
    if request["type"] == "initialize" and request["protocol"] == 1:
        send(type="ready", pid=os.getpid(), protocol=1, name="python", capabilities={"persistent": True, "bindings": True, "diagnostics": True})
        continue
    if request["type"] == "check":
        code = request["code"]
        errors = []
        try:
            compile(code, "<draft>", "exec")
        except SyntaxError as exc:
            lines = code.split("\n")
            row = min(max(0, (exc.lineno or 1) - 1), len(lines) - 1)
            col = max(0, (exc.offset or 1) - 1)
            start = sum(len(s.encode()) + 1 for s in lines[:row]) + len(lines[row][:col].encode())
            end = start + len(lines[row][col:col+1].encode())
            errors.append(dict(start=start, end=end, message=exc.msg))
        send(type="diagnostics", errors=errors)
        continue
    if request["type"] != "execute" or request["action"] != "eval":
        send(type="error", message="unsupported request")
        break
    with open(request["output"], "wb") as out:
        os.dup2(out.fileno(), 1)
        os.dup2(out.fileno(), 2)
    os.environ.update(request["env"])
    try:
        exec(request["code"], namespace)
        depth += 1
        status = 0
    except BaseException:
        traceback.print_exc()
        status = 1
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        with open(os.devnull, "wb") as null:
            os.dup2(null.fileno(), 1)
            os.dup2(null.fileno(), 2)
        os.chdir(cwd)
        os.environ.clear()
        os.environ.update(baseline)
    bindings = [["Values", k[:160], type(v).__name__[:160]]
                for k, v in namespace.items() if not k.startswith("_")]
    send(type="completed", depth=depth, status=status, bindings=bindings[:512])
