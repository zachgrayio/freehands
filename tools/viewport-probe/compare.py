"""Manual side-by-side instrument, not a timing-based test. See README.md."""

import argparse
import codecs
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shutil
import struct
import subprocess
import tempfile
import termios

import pyte


# Blood uses DECSTBM with SU/SD to move already drawn rows. Ignoring SU
# leaves ghost copies of the composer in the middle of a recording.
class Screen(pyte.Screen):
    def scroll(self, n, down):
        pos = self.cursor.y
        if down:
            self.cursor.y = self.margins.top if self.margins else 0
        else:
            self.cursor.y = self.margins.bottom if self.margins else self.lines - 1
        for _ in range(n or 1):
            self.reverse_index() if down else self.index()
        self.cursor.y = pos

    def su(self, n=1, **kw):
        self.scroll(n, False)

    def sd(self, n=1, **kw):
        self.scroll(n, True)


pyte.Stream.csi.update(S="su", T="sd")
DOWN = "\x1b[B"
INPUT = "\x1b[1;3B"
CASES = {
    "trust": [],
    "new": [],
    "resume": [],
    "chat": [],
    "slash": ["/"],
    "slash_next": ["/", DOWN],
    "shortcuts": ["?"],
    "commands": ["/help\r"],
    "settings": ["/settings\r"],
    "settings_tool": ["/settings\r", "\r"],
    "settings_auto": ["/settings\r", DOWN + "\r"],
    "settings_json": ["/settings\r", "\t"],
    "settings_theme": ["/settings\r", DOWN * 7 + "\r"],
    "settings_project": ["/settings\r", DOWN * 10 + "\r"],
    "suggest": ["/settings"],
    "code": ["/code "],
    "model": ["/model "],
    "theme": ["/theme "],
    "themes": ["/theme\r"],
    "diff": ["/diff\r"],
    "copy": ["/copy\r"],
    "history": ["\x1b[17~"],
    "peers": ["\x1bOQ"],
    "warnings": ["\x1b[15~"],
    "search": ["\x1bOS", "median"],
    "context": ["/context\r"],
    "processes": ["/subprocesses\r"],
    "undo": ["/undo\r"],
    "picker": [INPUT],
    "worktree": ["/worktree\r"],
    "sheet": ["/code\r"],
    "sheet_sql": ["/code\r", "\x1b2"],
    "context_json": ["/context\r", "\x1bOQ"],
    "processes_active": ["/subprocesses\r", "a"],
    "classic": ["/notebook\r"],
    "files": ["@"],
    "multiline": ["\x1b[200~line one\nline two\x1b[201~"],
    "effort": ["/effort\r"],
    "quit": ["\x03"],
    "activity": ["/peers\r"],
    "project": ["/trust\r"],
    "mode": ["/mode\r"],
    "cell": [INPUT, DOWN, "\r", "23 + 19"],
    "edits": ["/edits\r"],
    "trace": ["/trace\r"],
    "usage": ["/usage\r"],
    "skills": ["/skills\r"],
    "mcp": ["/mcp\r"],
}


def seed(home, cwd, trust):
    config = {"theme": "midnight"}
    if trust:
        config["projects"] = {str(cwd): "trusted"}
    (home / "config.json").write_text(json.dumps(config))
    sid = "e1e434db-b2d2-4434-8ac3-b36a2b5b058e"
    session = home / "sessions" / sid
    session.mkdir(parents=True)
    timestamp = 1704067200
    meta = dict(
        id=sid,
        cwd=str(cwd),
        mode="self",
        model="gpt-5.4",
        effort="medium",
        updated=timestamp * 1000,
        started=timestamp,
        calls=1,
        input=1598,
        cached=1024,
        output=120,
        context=1598,
        cost=0.0,
        cost_unknown=True,
    )
    (session / "session.json").write_text(json.dumps(meta))
    prompt = "How do the latency samples compare?"
    answer = "The median response is **42 ms**. The peak is 74 ms.\n\n| Region | p50 | p95 |\n|---|---:|---:|\n| East | 39 | 62 |\n| West | 45 | 74 |\n\n- West is slower at both percentiles.\n- Check the cache hit rate next."
    items = []
    with (session / "journal.jsonl").open("w") as file:
        for role, text in [("user", prompt), ("assistant", answer)]:
            print(json.dumps(dict(ts=timestamp, role=role, text=text)), file=file)
            kind = "input_text" if role == "user" else "output_text"
            items.append(
                dict(type="message", role=role, content=[dict(type=kind, text=text)])
            )
    for file in ["last_good.json", "transcript.json"]:
        (session / file).write_text(json.dumps(dict(items=items)))
    (session / "events.jsonl").write_text("")


def capture(binary, home, cwd, name, width, height, out):
    args = [
        binary,
        "--auth",
        "api",
        "--model",
        "gpt-5.4",
        "tui",
        "--auto-providers",
        "starlark,sql",
    ]
    if name == "resume":
        args += ["--resume"]
    elif name not in ("trust", "new"):
        args += ["-c"]
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TERM="xterm-256color",
        COLORTERM="truecolor",
        LC_ALL="C.UTF-8",
        FREEHANDS_HOME=str(home),
        FREEHANDS_IMAGES="blocks",
        OPENAI_API_KEY="fixture",
        OPENAI_BASE_URL="http://127.0.0.1:1/v1",
    )
    master, slave = pty.openpty()

    def controlling_terminal():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)

    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
    screen = Screen(width, height)
    stream = pyte.Stream(screen)
    decode = codecs.getincrementaldecoder("utf8")()
    raw = bytearray()

    def record():
        # A quiet period samples the view; the CI test, not this recorder,
        # synchronizes on specific rendered cells.
        start = len(raw)
        while select.select([master], [], [], 0.15 if len(raw) > start else 2)[0]:
            try:
                chunk = os.read(master, 65536)
            except OSError:
                break
            if not chunk:
                break
            raw.extend(chunk)
            stream.feed(decode.decode(chunk))
            if len(raw) - start > 2**20:
                break

    proc = subprocess.Popen(
        args,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        cwd=cwd,
        preexec_fn=controlling_terminal,
    )
    os.close(slave)
    try:
        record()
        if b"\x1b[c" in raw:
            os.write(master, b"\x1b[?1;2c")
            record()
        for key in CASES[name]:
            os.write(master, key.encode())
            record()
        if proc.poll() is not None or not any(row.strip() for row in screen.display):
            raise RuntimeError(
                f"{binary} exited or failed to paint {name}: {raw[-300:]!r}"
            )
        cells = [[screen.buffer[y][x] for x in range(width)] for y in range(height)]
        out.mkdir(parents=True, exist_ok=True)
        (out / f"{name}.txt").write_text(
            "\n".join(row.rstrip() for row in screen.display) + "\n"
        )
        (out / f"{name}.json").write_text(json.dumps(cells))
        (out / f"{name}.ansi").write_bytes(raw)
        return cells
    finally:
        proc.kill()
        proc.wait()
        os.close(master)


def visible_style(cell):
    # Erased blank cells retain arbitrary foreground and weight after ECH/SU.
    # Preserve every attribute when ink or underline/strike could be visible.
    if cell.data == " " and not (cell.reverse or cell.underscore or cell.strikethrough):
        return (cell.bg,)
    return cell[1:]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rust", type=Path)
    parser.add_argument("blood", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--sizes", default="80x24,100x30,140x42")
    parser.add_argument("--states", default=",".join(CASES))
    opts = parser.parse_args()
    print("size,state,different_characters,different_styles,visible_style_deltas")
    with tempfile.TemporaryDirectory(prefix="fh-ui-") as root:
        cwd = Path(root) / "air_quality"
        cwd.mkdir()
        subprocess.run(["git", "init", "-qb", "main"], cwd=cwd, check=True)
        for size in opts.sizes.split(","):
            w, h = map(int, size.split("x"))
            for name in opts.states.split(","):
                frames = []
                for host in ("rust", "blood"):
                    # Replay both hosts at the same path so the displayed config
                    # path is comparable. Never let one inherit the other's files.
                    home = Path(root) / "profile"
                    home.mkdir()
                    try:
                        seed(home, cwd, name != "trust")
                        frames.append(
                            capture(
                                getattr(opts, host).absolute(),
                                home,
                                cwd,
                                name,
                                w,
                                h,
                                opts.output / host / size,
                            )
                        )
                    finally:
                        shutil.rmtree(home)
                pairs = [(a, b) for lines in zip(*frames) for a, b in zip(*lines)]
                print(
                    size,
                    name,
                    sum(a.data != b.data for a, b in pairs),
                    sum(a[1:] != b[1:] for a, b in pairs),
                    sum(visible_style(a) != visible_style(b) for a, b in pairs),
                    sep=",",
                    flush=True,
                )


if __name__ == "__main__":
    main()
