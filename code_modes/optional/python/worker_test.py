"""Drive the distributed worker over real v1 pipes. No user Python or mise."""

import json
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
            shutil.copy(files.Rlocation(path), dest)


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
        self.child = subprocess.Popen(
            [sys.executable, *args],
            cwd=self.root,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )
        assert self.child.stdin and self.child.stdout
        self.sink = self.child.stdin
        self.source = self.child.stdout
        self.addCleanup(self.close)

    def close(self):
        self.sink.close()
        self.source.close()
        self.assertEqual(self.child.wait(), 0)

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
        self.assertIn("parallel_capture", prompt["instructions"])
        self.assertIn("spawn", prompt["jobs"])

    def test_draft(self):
        self.initialize(True)
        self.assertFalse(
            self.request("check", code="raise Exception()\nawait f()")["errors"]
        )
        code = "a = '🦀'\nπ = )"
        (error,) = self.request("check", code=code)["errors"]
        self.assertEqual(code.encode()[error["start"] : error["end"]], b")")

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
cmd = [sys.executable, '-I', '-c', 'import os;print(os.environ["FH_TEST"])']
result = run(cmd[0], cmd[1:])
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
        self.cell("replace_once('aaa','aa','b')", status=1)
        self.assertIn("multiple matches", self.text)

    def test_jobs(self):
        self.initialize()
        frame = self.execute(
            "j=spawn('build', ['a']); assert poll(j); print(wait(j).output); cancel(spawn('other',[]))"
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
