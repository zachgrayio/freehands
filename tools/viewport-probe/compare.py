"""Manual side-by-side instrument, not a timing-based test. See README.md."""

import argparse
import codecs
from contextlib import contextmanager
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
from threading import Event, Thread
from time import monotonic

import pyte
from wcwidth import wcswidth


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
    "resume_all": ["\x01"],
    "resume_empty": ["not-in-this-project"],
    "resume_rename": ["\x12"],
    "resume_trash": ["\x04"],
    "resume_cancel": ["\x04", "\x1b"],
    "resume_cleanup": ["\x17"],
    "resume_folder": ["\x06"],
    "chat": [],
    "slash": ["/"],
    "slash_next": ["/", DOWN],
    "shortcuts": ["?"],
    "commands": ["/help\r"],
    "viewer_document": [("Guide", "NextPage")],
    "viewer_end": [("Guide", "NextPage"), "\x1b[F"],
    "viewer_link": [("Guide", "NextPage"), ("NextPage", "Followed link")],
    "viewer_back": ["unsent draft", ("Guide", "NextPage"), "\x1b"],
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
    "limits": ["\x1b[17~"],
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
    "recorded_processes": ["/subprocesses\r"],
    "recorded_open": ["/subprocesses\r", DOWN, "\x1b[C"],
    "recorded_cpu": ["/subprocesses\r", "c", DOWN, "\x1b[C"],
    "recorded_active": ["/subprocesses\r", "a"],
    "recorded_children": [
        ("Collect samples", "Processes (2)"),
        ("Processes (2)", "aggregate"),
    ],
    "classic": ["/notebook\r"],
    "files": ["@lat"],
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
    "settings_text": ["/settings\r", DOWN * 2 + "\r", "4"],
    "settings_discard": ["/settings\r", DOWN * 2 + "\r", "4\r", "\x1b"],
    "settings_map": ["/settings\r", DOWN * 9 + "\r"],
    "context_delete": ["/context\r", "\x1b[3~"],
    "context_instructions": ["/context\r", "\x1b[H"],
    "worktree_create": ["/worktree\r", "\r", "experiment"],
    "worktree_invalid": ["/worktree\r", "\r", "bad..branch\r"],
    "sheet_draft": ["/code\r", "latency_ms = 42"],
    "sheet_error": ["/code\r", "value = 42 // 0", ("Run cell", "draft retained")],
    "sheet_table": [
        "/code\r",
        "\x1b2",
        "select 'east' as region, 39 as p50 union all select 'west', 45",
        ("Run cell", "1–2/2 rows"),
    ],
}
# Exercise actual editing effects. A shortcut label in the help sheet says
# nothing about what happens to the underlying draft, focus or undo stack.
DRAFT = "\x1b[200~first line\n猫 and e\u0301\x1b[201~"
CASES.update({
    "draft_select": [DRAFT, "\x01"],
    "draft_replace": [DRAFT, "\x01Z"],
    "draft_paste": [DRAFT, "\x01\x1b[200~replacement\x1b[201~"],
    "draft_cut": [DRAFT, "\x01\x18"],
    "draft_cancel": [DRAFT, "\x01", "\x1b", "!"],
    "draft_word": ["one two three", "\x1b[1;5D\x1b[1;6D!"],
    "draft_shift": [DRAFT, "\x1b[1;2D!"],
    "draft_undo": ["alpha", "\x01Z\x15"],
    "draft_redo": ["alpha", "\x17\x15\x12"],
    "draft_yank": ["alpha beta", "\x17\x19"],
    "draft_ends": ["abcdef", "\x1b[H\x06\x04\x05\x02!"],
    "draft_lines": [DRAFT, "\x10\x0b\x0e!"],
    "draft_wrap": ["word " * 32, "\x1b[A!"],
    "draft_slash": ["/the", "\x01Z"],
    "draft_help": ["?", "\x01Z"],
    "draft_search": ["draft", "\x1bOS", "filter", "\x01!"],
    "settings_undo": ["/settings\r", "\t", "\x01Z\x15"],
    "resume_replace": ["\x12", "\x01Z\x15"],
    "sheet_undo": ["/code\r", "abc", "\x15"],
    "cell_undo": [INPUT, DOWN, "\r", "abc", "\x15"],
})
# Actions after a successful cell use the same worker, not fabricated output.
CELL = ["/code\r", "latency_ms = 6 * 7", ("Run cell", "int = 42")]
CASES.update(
    {
        "sheet_binding": CELL,
        "sheet_fold": [*CELL, ("You  ", "▸ [1]")],
        "sheet_pop": [*CELL, ("Pop", "Pop last cell?")],
        "sheet_history": [*CELL, "next_value = 7", "\x1b[17~"],
        "dock_binding": [*CELL, "\x1b"],
        "dock_cells": [*CELL, "\x1b", ("Cells", "")],
    }
)
ORIGINAL = "region,p50\neast,39\nwest,45\n"
CHANGED = "region,p50,p95\neast,39,62\nwest,45,74\n"
LIVE = {
    "waiting": [],
    "streaming": [],
    "queued": ["compare by hour\r", "keep this draft"],
    "busy_context": ["/context\r"],
    "timings": [("ws ", "First WS event")],
    "patch_turn": [],
    "patch_edits": ["/edits\r"],
    "patch_diff": ["/diff\r"],
    "patch_undo": ["/undo\r"],
    "patch_declined": ["/undo\r", "\r"],
    "patch_undone": ["/undo\r", DOWN, "\r"],
    "tool_tree": [],
    "tool_expanded": [("Calculate latency", "")],
    "tool_group": ["/notebook\r"],
}
CASES.update({key: ["Recheck the numbers\r", *steps] for key, steps in LIVE.items()})


@contextmanager
def fixture(name):
    if name not in LIVE:
        yield "http://127.0.0.1:1/v1"
        return
    from websockets.sync.server import serve

    stop = Event()

    def handle(ws):
        def emit(kind, **data):
            ws.send(json.dumps(dict(type=kind, **data)))

        def complete(key, item):
            emit(
                "response.completed",
                response=dict(
                    id=key,
                    output=[item],
                    usage=dict(input_tokens=1600, output_tokens=12),
                ),
            )

        ws.recv()
        if name.startswith(("tool_", "patch_")):
            args = dict(
                action="eval",
                description="Calculate latency",
                code="latency_ms = 6 * 7\nprint(latency_ms)",
            )
            if name.startswith("patch_"):
                args.update(
                    description="Add the p95 column",
                    editing=["latency.csv"],
                    code=f'write("latency.csv", {json.dumps(CHANGED)})',
                )
            complete(
                "cell",
                dict(
                    type="function_call",
                    name="starlark",
                    call_id="c1",
                    arguments=json.dumps(args),
                ),
            )
            ws.recv()
        if name != "waiting":
            text = "The median remains 42 ms.\n\nMore detail follows.\n"
            emit("response.created", response=dict(id="result", output=[]))
            emit("response.output_text.delta", delta=text)
            if name == "timings" or name.startswith(("tool_", "patch_")):
                complete(
                    "result",
                    dict(
                        type="message",
                        role="assistant",
                        content=[dict(type="output_text", text=text)],
                    ),
                )
        stop.wait()

    with serve(handle, "127.0.0.1", 0, compression=None, close_timeout=1) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.socket.getsockname()[1]}/v1"
        finally:
            stop.set()
            server.shutdown()
            thread.join()


def seed(home, cwd, name):
    config = {"theme": "midnight"}
    if name != "trust":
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
    if name.startswith("viewer_"):
        docs = cwd / "docs"
        docs.mkdir(exist_ok=True)
        (docs / "my guide.md").write_text(
            "# Heading\n\n[NextPage](next.md)\n\n" + "Text\n\n" * 80 + "Last line"
        )
        (docs / "next.md").write_text("**Followed link**")
        answer = "See [Guide](docs/my%20guide.md#heading)"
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
    events = []
    if name.startswith("recorded_"):
        # Same resource join as replay_joins_reversed_samples_by_output_file.
        # No processes or commands are started to create these fixtures.
        call = dict(
            command="echo samples",
            output_file="sample.txt",
            exit_code=0,
            duration_s=0.3,
        )
        members = [
            dict(
                pid=pid,
                created=pid,
                parent=parent,
                image=image,
                bytes=512,
                command="not-for-display",
                running=False,
            )
            for pid, parent, image in [(77, None, "collect"), (78, 77, "aggregate")]
        ]
        events = [
            dict(
                ts=timestamp,
                kind="resources",
                data=dict(**call, cpu=0.5, ram=2, members=members),
            ),
            dict(ts=timestamp, kind="tool_call", data=call),
        ]
        with (session / "journal.jsonl").open("a") as file:
            print(
                json.dumps(
                    dict(
                        role="tool",
                        ts=timestamp,
                        tool="bash",
                        command=call["command"],
                        output="samples\n[eval 0]",
                        exit=0,
                        text="Collect samples · exit 0 · 0.3s",
                    )
                ),
                file=file,
            )
    (session / "events.jsonl").write_text(
        "".join(json.dumps(event) + "\n" for event in events)
    )


def capture(binary, home, cwd, name, width, height, out, endpoint, *, after_ready=None):
    args = [
        binary,
        "--auth",
        "api",
        "--model",
        "gpt-5.4",
        "tui",
        "--auto-providers",
        "starlark,sql,bash" if name.startswith("recorded_") else "starlark,sql",
    ]
    if name.startswith("resume"):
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
        OPENAI_BASE_URL=endpoint,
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

    def record(expected=""):
        # A quiet period samples the view; the CI test, not this recorder,
        # synchronizes on specific rendered cells.
        start = len(raw)
        # A busy spinner may never become quiet. Stop once a complete
        # frame with the requested marker has settled, or fail explicitly.
        deadline = monotonic() + 8
        first = None
        while monotonic() < deadline:
            if first is not None and monotonic() - first > 0.3:
                break
            if not select.select([master], [], [], 0.15 if first else 2)[0]:
                if expected and first is None:
                    continue
                break
            try:
                chunk = os.read(master, 65536)
            except OSError:
                break
            if not chunk:
                break
            raw.extend(chunk)
            stream.feed(decode.decode(chunk))
            if first is None and (
                not expected or expected in "\n".join(screen.display)
            ):
                first = monotonic()
            if len(raw) - start > 2**20:
                break
        if expected and expected not in "\n".join(screen.display):
            raise RuntimeError(
                f"{binary} {name} missing {expected!r}:\n" + "\n".join(screen.display)
            )

    def click(label):
        for y, row in enumerate(screen.display, 1):
            if label in row:
                x = wcswidth(row[: row.index(label)]) + 1
                return f"\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m"
        raise RuntimeError(
            f"{binary} {name} cannot click {label!r}:\n" + "\n".join(screen.display)
        )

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
        # The DA reply and a quiet frame do not imply input is accepted:
        # a slow provider probe paints the composer before opening the lane.
        ready = {
            "trust": "Trust this folder?",
            "new": "Optional code modes:",
            "resume": "Resume a session",
        }.get("resume" if name.startswith("resume_") else name, "Resumed")
        if ready not in "\n".join(screen.display):
            record(ready)
        if after_ready is not None:
            return after_ready(master, stream, screen, decode)
        for i, key in enumerate(CASES[name]):
            expected = ""
            if name == "viewer_end" and key == "\x1b[F":
                expected = "Last line"
            if name == "viewer_back" and key == "\x1b":
                expected = "unsent draft"
            if i == 0 and key == "/subprocesses\r":
                expected = (
                    "1 jobs" if name.startswith("recorded_") else "No recorded commands"
                )
            if key == "\x1b[C" and name.startswith("recorded_"):
                expected = "last seen"
            if i == 0 and key == "/settings\r":
                expected = "Fields ·"
            if i == 0 and key == "/code\r":
                expected = "Run cell"
            if isinstance(key, tuple):
                label, expected = key
                # Narrow layouts tuck the dock behind a disclosure handle.
                if label == "Cells" and not any(
                    "Cells" in row for row in screen.display
                ):
                    os.write(master, click("‹").encode())
                    record("Cells")
                key = click(label)
            if key == "/undo\r" and name.startswith("patch_"):
                expected = "Undo these changes?"
            if key == "\r" and name in ("patch_declined", "patch_undone"):
                expected = "Kept." if name == "patch_declined" else "Undone:"
            if name in LIVE and i == 0:
                if name.startswith(("tool_", "patch_")) or name == "timings":
                    expected = "Worked for"
                elif name != "waiting":
                    expected = "median remains"
            os.write(master, key.encode())
            record(expected)
        if name.startswith("patch_"):
            state = (cwd / "latency.csv").read_text()
            if state != (ORIGINAL if name == "patch_undone" else CHANGED):
                raise RuntimeError(f"{binary} {name}: unexpected file state: {state!r}")
        if name.startswith("recorded_") and "not-for-display" in "\n".join(
            screen.display
        ):
            raise RuntimeError(
                "recorded command arguments leaked into the session frame"
            )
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
                    (cwd / "latency.csv").write_text(ORIGINAL)
                    home.mkdir()
                    try:
                        seed(home, cwd, name)
                        with fixture(name) as endpoint:
                            frames.append(
                                capture(
                                    getattr(opts, host).absolute(),
                                    home,
                                    cwd,
                                    name,
                                    w,
                                    h,
                                    opts.output / host / size,
                                    endpoint,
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
