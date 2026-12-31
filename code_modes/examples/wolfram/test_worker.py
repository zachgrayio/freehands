"""Opt-in, local integration tests. Python 3.11+, compiled pipe.so and activated kernel."""
import json
import signal
import struct
import subprocess
import tempfile
import tomllib
import unittest
from fractions import Fraction
from pathlib import Path

ROOT = Path(__file__).resolve().parent
SPEC = tomllib.loads((ROOT / "plugin.toml").read_text())
COMMAND = [SPEC["command"], *(s.replace("{plugin}", str(ROOT)) for s in SPEC["args"])]


class Worker(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.output = Path(tmp.name) / "cell α.txt"
        self.p = subprocess.Popen(COMMAND, cwd=tmp.name, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE)
        self.addCleanup(self.stop)
        self.addCleanup(signal.alarm, 0)
        signal.alarm(40)

    def stop(self):
        self.p.stdin.close()
        try:
            self.p.wait(timeout=5)
        finally:
            if self.p.poll() is None:
                self.p.kill()
                self.p.wait()
            self.p.stdout.close()

    def reply(self):
        size, = struct.unpack(">I", self.p.stdout.read(4))
        self.assertLessEqual(size, 2_000_000)
        return json.loads(self.p.stdout.read(size))

    def call(self, **request):
        data = json.dumps(request, ensure_ascii=False).encode()
        self.p.stdin.write(struct.pack(">I", len(data)) + data)
        self.p.stdin.flush()
        return self.reply()

    def start(self):
        ready = self.call(type="initialize", protocol=1)
        self.assertEqual(ready, dict(type="ready", name="wolfram", protocol=1,
                                     pid=self.p.pid, capabilities=SPEC["capabilities"]))

    def cell(self, code, status=0, env=()):
        r = self.call(type="execute", action="eval", output=str(self.output),
                      description="test", code=code, env=env)
        self.assertEqual(r["type"], "completed")
        self.bindings = r["bindings"]
        text = self.output.read_text(encoding="utf-8").strip()
        self.assertEqual(r["status"], status, text)
        return text

    def test_prompt(self):
        r = self.call(type="prompt", protocol=1)
        self.assertEqual((r["type"], r["protocol"], r["name"]), ("prompt", 1, "wolfram"))
        self.assertTrue(r["instructions"].strip())
        self.assertEqual(self.p.wait(timeout=5), 0)

    def test_session(self):
        self.start()
        self.assertEqual(self.cell('α = 21; twice[t_] := 2 t; lazy := (α = 0);'), '')
        self.assertIn(["Values", "α", ""], self.bindings)
        self.assertIn(["Functions", "twice", ""], self.bindings)
        self.assertIn("α", self.cell('Print["α"]; twice[α]'))
        self.assertEqual(self.cell('(*' + 'a' * 100_000 + '*) twice[α]'), '42')
        self.assertEqual(self.cell('Null'), '')
        self.assertIn('test', self.cell('Environment["FH_TEST"]', env=[["FH_TEST", "test"]]))
        self.cell('SetEnvironment["FH_OTHER" -> "value"]; SetDirectory[$TemporaryDirectory]; Abort[]', 1)
        self.assertEqual(self.cell('{DirectoryStack[], Environment["FH_TEST"], Environment["FH_OTHER"]}'),
                         '{{}, $Failed, $Failed}')
        for code in ['α = 0;\n1+', '$Failed', 'Failure["bad", <||>]', 'Throw[0]',
                     'Throw[0, "tag"]', 'Continue[]', 'Break[]']:
            self.cell(code, 1)
        self.cell('ImportString["a,1", "CSV"]')
        self.assertEqual(self.call(type="drain"), {"type": "drained"})
        self.assertEqual(self.cell('twice[α]'), '42')
        self.p.stdin.close()
        self.assertEqual(self.p.wait(timeout=5), 0)

    def test_scheduler(self):
        self.start()
        cells = (ROOT / "scheduler.wl").read_text().strip().split("\n\n")
        results = [self.cell(code) for code in cells]
        self.assertEqual(results[0], '-1/75')
        self.assertEqual(self.cell('Resolve[ForAll[p, Equivalent[safe, 0 <= p <= 1/4] && '
                                   'Equivalent[grid, 0 <= p <= 5/19]], Reals]'), 'True')
        self.assertEqual(results[3], '{False, True}')

        # Independent exact arithmetic: coarse steps pass; 99% -> 100% fails.
        def score(c, m):
            return (c + m) / 2 - Fraction(13, 50) * (c - m)**2

        for i in range(10):
            for j in range(11):
                c, m = Fraction(i, 10), Fraction(j, 10)
                self.assertGreaterEqual(score(c + Fraction(1, 10), m), score(c, m))
        delta = score(Fraction(1), 0) - score(Fraction(99, 100), 0)
        self.assertLess(delta, 0)
        self.assertEqual(Fraction(results[4]), delta)

    def test_oversize(self):
        self.p.stdin.write(struct.pack(">I", 16 * 1024**2 + 1))
        self.p.stdin.flush()
        self.assertEqual(self.reply()["type"], "error")
        self.assertNotEqual(self.p.wait(timeout=5), 0)

    def test_truncated(self):
        self.p.stdin.write(b'\x00\x00\x00\x04{')
        self.p.stdin.close()
        self.assertNotEqual(self.p.wait(timeout=8), 0)


if __name__ == "__main__":
    unittest.main()
