"""Drive the distributed worker over real v1 pipes. No user Python or mise."""

import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path


def stage(dest: Path) -> None:
    if len(sys.argv) == 2 and Path(sys.argv[1]).is_dir():
        shutil.copytree(sys.argv[1], dest)
    else:
        from python.runfiles import runfiles  # ty: ignore[import-not-found] - Bazel only

        files = runfiles.Create()
        dest.mkdir()
        for path in sys.argv[1:]:
            shutil.copy(files.Rlocation(path, source_repo=""), dest)


class Worker(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        cls.plugin = Path(directory.name) / "plugin"
        stage(cls.plugin)
        cls.manifest = tomllib.loads((cls.plugin / "plugin.toml").read_text())

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.output = self.root / "output"
        self.cache = self.root / "table"
        args = [v.replace("{plugin}", str(self.plugin)) for v in self.manifest["args"]]
        # Bazel wheels reside on the test's import path, not in the interpreter.
        # Forward only these roots to the isolated interpreter, not the workspace.
        roots = [p for p in sys.path if Path(p).name == "site-packages"]
        args[-1:] = [
            "-c",
            f"import runpy,sys; sys.path.extend({roots!r}); runpy.run_path(sys.argv[1],run_name='__main__')",
            args[-1],
        ]
        self.errors = self.root / "stderr"
        self.expected_exit = 0
        errors = self.errors.open("wb")
        self.addCleanup(errors.close)
        env = os.environ.copy()
        env["FREEHANDS_FS_ACTIVITY"] = "1"
        if sys.platform == "win32":
            env.pop("PROCESSOR_ARCHITECTURE", None)
            env.pop("PROCESSOR_ARCHITEW6432", None)
        self.child = subprocess.Popen(
            [sys.executable, *args],
            cwd=self.root,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=errors,
        )
        assert self.child.stdin and self.child.stdout
        self.sink = self.child.stdin
        self.source = self.child.stdout
        self.addCleanup(self.close)

    def test_helper_paths_are_bounded_and_per_cell(self):
        self.initialize()
        result = self.execute("for i in range(33): write(f'item{i}', 'private content')")
        self.assertEqual(result["status"], 0)
        self.assertTrue(result["writes"]["truncated"])
        self.assertEqual(len(result["writes"]["paths"]), 32)
        self.assertEqual(result["writes"]["fingerprints"], ["11648191440146193265"] * 32)
        self.assertEqual(Path(result["writes"]["paths"][0]), self.root.resolve() / "item0")
        self.assertNotIn("private content", str(result["writes"]))
        self.assertNotIn("writes", self.execute("write('missing/item', 'hidden')"))

    def close(self):
        self.sink.close()
        self.source.close()
        self.assertEqual(
            self.child.wait(), self.expected_exit, self.errors.read_bytes()
        )

    def request(self, kind, **fields):
        body = json.dumps({"type": kind, **fields}).encode()
        self.sink.write(struct.pack(">I", len(body)) + body)
        self.sink.flush()
        (size,) = struct.unpack(">I", self.source.read(4))
        self.assertLessEqual(size, 2_000_000)
        return json.loads(self.source.read(size))

    def initialize(self, checking=False):
        ready = self.request("initialize", protocol=1, check_only=checking)
        self.assertEqual(ready["type"], "ready")
        self.assertEqual(ready["name"], self.manifest["name"])
        self.assertEqual(ready["capabilities"], self.manifest["capabilities"])

    def execute(self, code="", action="eval", **fields):
        return self.request(
            "execute",
            action=action,
            code=code,
            description=code[:30],
            output=str(self.output),
            env=fields.pop("env", []),
            **fields,
        )

    def cell(self, code="", action="eval", status=0, **fields):
        reply = self.execute(code, action, **fields)
        self.text = self.output.read_text(encoding="utf8")
        self.assertEqual(reply["type"], "completed", reply)
        self.assertEqual(reply["status"], status, self.text)
        return reply

    def test_prompt(self):
        prompt = self.request("prompt", protocol=1)
        self.assertEqual(prompt["name"], "python")
        for term in (
            "parallel_capture",
            "NumPy",
            "Polars",
            "pl.scan_parquet",
            "write_csv",
        ):
            self.assertIn(term, prompt["instructions"])
        for term in ("NumPy", "Polars"):
            self.assertIn(term, self.manifest["auto_description"])
        self.assertIn("spawn", prompt["jobs"])

    def test_draft(self):
        self.initialize(True)
        self.assertFalse(
            self.request("check", code="raise Exception()\nawait f()")["errors"]
        )
        code = "a = '🦀'\nπ = )"
        (error,) = self.request("check", code=code)["errors"]
        self.assertEqual(code.encode()[error["start"] : error["end"]], b")")

        code = "π = 1\nreturn (\nπ + 4\n)"
        (error,) = self.request("check", code=code)["errors"]
        self.assertEqual(
            code.encode()[error["start"] : error["end"]],
            code.split("\n", 1)[1].encode(),
        )

    def test_history(self):
        self.initialize()
        self.cell(action="pop", status=1)
        state = self.cell(
            "assert 'numpy' not in sys.modules and 'polars' not in sys.modules\nx=21\nxs=[]\ndef f(): return x*2"
        )
        self.assertIn(["Functions", "f", "function"], state["bindings"])
        self.assertEqual(state["depth"], 1)
        self.cell("x=8; del xs; y=1; f()")
        self.assertEqual(self.text, "16\n")
        self.cell("assert 'x' not in globals(); x=99", "inspect")
        self.cell(action="stack")
        self.assertIn("x=8", self.text)
        self.assertIn("2 cells", self.text)
        self.assertEqual(self.cell(action="pop")["depth"], 1)
        failed = self.cell("x=2; z=3; xs.append(1); raise SystemExit(1)", status=1)
        self.assertEqual(failed["depth"], 1)
        self.cell("assert 'z' not in globals() and 'y' not in globals(); (f(),xs)")
        self.assertEqual(self.text, "(42, [1])\n")
        self.cell("import pickle\nassert pickle.loads(pickle.dumps(f)) is f")
        self.cell("import asyncio\nasync def answer(): return f()\nawait answer()")
        self.assertEqual(self.text, "42\n")
        self.cell(
            "class NoRepr:\n def __repr__(self): raise AssertionError()\nhidden = NoRepr()"
        )

    def test_output_cleanup(self):
        self.initialize()
        self.cell(
            "sys.stdout.close(); sys.stderr.close(); os.chdir('..'); raise ValueError('oops')",
            status=1,
            env=[["FH_TEST", "value"]],
        )
        self.assertIn("oops", self.text)
        self.cell("assert 'FH_TEST' not in os.environ; print(Path.cwd())")
        self.assertEqual(Path(self.text.strip()).resolve(), self.root.resolve())
        self.cell(
            "import io; wrapped = sys.stdout = io.TextIOWrapper(sys.stdout.buffer); print('buffered', end='')"
        )
        self.assertEqual(self.text, "buffered")
        self.cell(
            "print('stdout'); print('stderr', file=sys.stderr); os.write(1,b'raw\\n'); None"
        )
        self.assertEqual(self.output.read_bytes(), b"stdout\nstderr\nraw\n")

    def test_tracebacks_use_cell_line_endings(self):
        self.initialize()
        # Emulate Windows startup streams, even on Unix.
        self.cell(r"sys.__stderr__.reconfigure(newline='\r\n')")
        self.cell("sys.stderr.close(); raise ValueError('cell error')", status=1)
        self.assertIn(b"ValueError: cell error\nCell failed.", self.output.read_bytes())
        self.cell(
            "class Bad:\n def __repr__(self): raise ValueError('display error')\nBad()"
        )
        self.assertIn(b"ValueError: display error\n", self.output.read_bytes())
        self.assertNotIn(b"\r\n", self.output.read_bytes())

    def test_fatal_stderr_after_cell(self):
        self.initialize()
        self.cell("pass")
        self.expected_exit = 1
        self.sink.write(struct.pack(">I", 1) + b"!")  # invalid JSON
        self.sink.close()
        self.assertEqual(self.child.wait(), self.expected_exit)
        self.assertIn(b"Traceback", self.errors.read_bytes())

    def test_environment_delta(self):
        self.initialize()
        self.cell("""changes = []
def record(event, args):
 if event in ('os.putenv', 'os.unsetenv'): changes.append(event)
sys.addaudithook(record)""")
        self.cell("baseline = os.environ.copy()")
        self.cell("assert changes == [], changes")
        self.cell(
            "assert os.getenv('FH_TEST') == 'ok'; os.environ['FH_TEST'] = 'new'; del os.environ[next(iter(os.environ))]",
            env=[["FH_TEST", "ok"]],
        )
        self.cell("assert os.environ.copy() == baseline")

    def test_async_cleanup(self):
        self.initialize()
        code = """import asyncio
async def pending():
 try:
  started.set()
  await asyncio.Event().wait()
 finally:
  Path('finalized').touch()
async def start():
 global started
 started = asyncio.Event()
 task = asyncio.create_task(pending())
 await started.wait()
 return task
task = await start()"""
        self.cell(code, "inspect")
        marker = self.root / "finalized"
        self.assertTrue(marker.is_file())
        marker.unlink()
        self.cell(code)
        self.assertFalse(marker.exists())
        self.sink.close()
        self.assertEqual(self.child.wait(), 0)
        self.assertTrue(marker.is_file())

    def test_display_failure_keeps_bindings(self):
        self.initialize()
        reply = self.cell(
            "class Bad:\n def __repr__(self): raise ValueError('bad display')\nx = Bad()\nx"
        )
        self.assertEqual(reply["depth"], 1)
        self.assertIn("bad display", self.text)
        self.cell("assert isinstance(x, Bad); arr = np.array([[x]], dtype=object); arr")
        self.cell("assert arr[0, 0] is x")
        self.cell(
            "class BadStr:\n def __str__(self): raise ValueError('bad table')\ny = np.array([[BadStr()]], dtype=object)\ny"
        )
        self.assertIn("bad table", self.text)
        self.cell("assert y.shape == (1,1)")
        self.cell("wide = pl.DataFrame({'s':['π'*40000]}); wide")
        self.assertIsNone(self.cell("wide", table_path=str(self.cache)).get("table"))

    def test_render_interrupt_keeps_computation(self):
        self.initialize()
        self.cell(
            "class Stop:\n def __repr__(self): raise KeyboardInterrupt\nx = Stop()\nx",
            status=1,
        )
        self.assertIn("KeyboardInterrupt", self.text)
        self.assertIn("Cell bindings were saved", self.text)
        self.cell(
            "class StopTable:\n def __str__(self): raise KeyboardInterrupt\ny = np.array([[StopTable()]], dtype=object)\ny",
            status=1,
        )
        self.assertIn("KeyboardInterrupt", self.text)
        self.assertIn("Cell bindings were saved", self.text)
        self.assertEqual(self.cell(action="pop")["depth"], 1)
        self.cell("assert isinstance(x, Stop) and 'y' not in globals()")

    def test_lazy_modules(self):
        self.initialize()
        reply = self.cell("alias = np; assert 'numpy' not in sys.modules")
        self.assertIn(["Modules", "alias", "module"], reply["bindings"])
        if sys.platform == "win32":
            self.cell("import platform; assert platform.machine(), sys.version")
        self.cell("assert 'arange' in dir(np) and 'DataFrame' in dir(pl)")

    def test_file_errors(self):
        self.initialize()
        self.cell(
            """import errno
p = Path('missing') / 'α.txt'
for op in (read, read_lines, lambda p: write(p, 'text')):
    try:
        op(p)
    except FileNotFoundError as error:
        assert error.errno == errno.ENOENT and error.filename == str(p), error
    else:
        raise AssertionError('missing path did not raise')"""
        )
        self.cell("read_lines('missing', start=0)", status=1)
        self.assertIn("start >= 1", self.text)

    def test_native_prelude(self):
        self.initialize()
        result = self.cell(
            """p = Path('a.txt')
write(p, 'α\\n1\\n')
assert read_lines(p, start=2) == '1\\n'
assert count_matches('aaaa','aa') == 2
read_many([p])
write(p, replace_once(read(p), '1', '2'))
assert fh.read(p) == 'α\\n2\\n'
os.environ["FH_TEST"] = "changed"
cmd = [Path(sys.executable), '-I', '-c', 'import os;print(os.environ["FH_TEST"])']
result = run(cmd[0], [*cmd[1:], p])
assert result.code == 0 and result.stdout.strip() == 'ok'
assert parallel_capture([cmd, cmd])[1].output.strip() == 'ok'
parallel([cmd])
import subprocess
os.write(1,b'raw\\n')
subprocess.run([sys.executable,'-I','-c', 'import sys;print("inherited",file=sys.stderr)'],check=True)
os.chdir('..')""",
            env=[["FH_TEST", "ok"]],
        )
        self.assertEqual(len(result["launches"]), 4)
        for part in ["--- a.txt ---", "α", "[1: exit 0]", "ok", "raw", "inherited"]:
            self.assertIn(part, self.text)
        self.cell("assert 'FH_TEST' not in os.environ and Path(p).is_file()")
        self.assertEqual(self.text, "")
        self.cell("read_many('a.txt')", status=1)
        self.assertIn("TypeError:", self.text)
        self.assertIn("paths", self.text)
        self.cell("replace_once('aaa','aa','b')", status=1)
        self.assertIn("multiple matches", self.text)

    def test_jobs(self):
        self.initialize()
        frame = self.execute(
            "j=spawn(Path('build'), [Path('a')]); assert poll(j); print(wait(j).output); cancel(spawn('other'))"
        )
        for op, result in [
            ("spawn", 7),
            ("poll", True),
            ("await", {"code": 0, "output": "collected"}),
            ("spawn", 8),
            ("cancel", None),
        ]:
            self.assertEqual(frame["request"]["op"], op)
            frame = self.request("job_result", result=result)
        self.assertEqual(frame["status"], 0)
        self.assertIn("collected", self.output.read_text())

    def test_tables(self):
        self.initialize()
        table = self.cell(
            "a = np.arange(120).reshape(60,2)\na", table_path=str(self.cache)
        )["table"]
        self.assertEqual((len(table["rows"]), table["cached_rows"]), (50, 60))
        self.assertEqual(
            json.loads(self.cache.read_bytes().splitlines()[-1]), ["118", "119"]
        )
        table = self.cell("df=pl.DataFrame({'n':[1, None], 's':['π','b']})\ndf")[
            "table"
        ]
        self.assertEqual(table["rows"], [["1", "π"], [None, "b"]])
        self.assertEqual(table["numeric"], [True, False])
        self.assertEqual(table["cached_rows"], 0)
        table = self.cell("np.zeros((1,65))")["table"]
        self.assertEqual((len(table["columns"]), table["total_columns"]), (64, 65))


if __name__ == "__main__":
    unittest.main(argv=sys.argv[:1])
