"""Run with a built Freehands path. No mise installation or user files needed."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class Reset(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="freehands reset ")
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.config = self.home / "config.json"
        self.modes = self.home / "code_modes"
        self.modes.mkdir()
        for name, worker in [("babashka", "worker.clj"), ("nbb", "worker.mjs")]:
            source = EXE.parent / "optional_code_modes" / name / worker
            (self.modes / f"{name}.toml").write_text(
                f'name="{name}"\nprotocol=1\ncommand={json.dumps(str(EXE))}\n'
                f'args=[{json.dumps(str(source))}]\n', encoding="utf-8"
            )

    def reset(self, *args, ok=True):
        result = subprocess.run(
            [sys.executable, "-I", "-B", SCRIPT, "--exe", EXE, "--home", self.home, *args],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        if not ok:
            self.assertIn("Reset stopped:", result.stderr)
            self.assertNotIn("Traceback", result.stderr)
        return result.stdout

    def test_preview_single_both_and_repeat(self):
        before = {"tool": "babashka", "auto_providers": ["nbb", "bash", "babashka"], "other": {"x": 1}}
        self.config.write_text(json.dumps(before))
        self.assertIn("Would remove: babashka, nbb", self.reset())
        self.assertEqual(json.loads(self.config.read_bytes()), before)
        self.assertTrue((self.modes / "babashka.toml").exists())
        self.reset("--apply", "babashka")
        self.assertEqual(json.loads(self.config.read_bytes()), {"auto_providers": ["nbb", "bash"], "other": {"x": 1}})
        self.assertTrue((self.modes / "nbb.toml").exists())
        self.assertFalse((self.modes / "babashka.toml").exists())
        for _ in range(2):
            self.assertIn("Pending: babashka, nbb", self.reset("--apply"))
        self.assertEqual(json.loads(self.config.read_bytes()), {"auto_providers": ["bash"], "other": {"x": 1}})

    def test_no_config_or_registrations_needed(self):
        for path in self.modes.iterdir():
            path.unlink()
        self.assertIn("Pending: babashka, nbb", self.reset("--apply"))
        self.assertFalse(self.config.exists())

    def test_last_selection_restores_defaults(self):
        self.config.write_text('{"tool":"sql","auto_providers":["nbb"]}')
        self.reset("--apply", "nbb")
        self.assertEqual(json.loads(self.config.read_bytes()), {"tool": "sql"})
        self.assertTrue((self.modes / "babashka.toml").exists())

    def test_invalid_args_refused_before_changes(self):
        before = '{"auto_providers":["babashka","nbb"]}'
        self.config.write_text(before)
        registration = self.modes / "nbb.toml"
        for args in ('42', '"nbb"', '[false]', '["optional_code_modes/nbb/worker.mjs", 42]'):
            with self.subTest(args=args):
                registration.write_text(f'name="nbb"\nargs={args}')
                self.reset("--apply", ok=False)
                self.assertTrue(registration.exists())
                self.assertTrue((self.modes / "babashka.toml").exists())
                self.assertEqual(self.config.read_text(), before)

    def test_refuse_dropin_or_unrelated_registration_before_changes(self):
        dropin = self.modes / "nbb"
        dropin.mkdir()
        self.reset("--apply", ok=False)
        dropin.rmdir()
        (self.modes / "nbb.toml").write_text('name="nbb"\nargs=["other/worker.mjs"]')
        self.reset("--apply", ok=False)
        self.assertTrue((self.modes / "babashka.toml").exists())
        self.assertFalse(self.config.exists())


if __name__ == "__main__":
    if len(sys.argv) == 3:
        from python.runfiles import Runfiles

        files = Runfiles.Create()
        EXE = Path(files.Rlocation(sys.argv.pop(1), source_repo=""))
        SCRIPT = Path(files.Rlocation(sys.argv.pop(1), source_repo=""))
        os.environ["FREEHANDS_TEST_HOST"] = str(EXE.absolute())
    else:
        EXE = Path(sys.argv.pop(1)).resolve(strict=True)
        SCRIPT = Path(__file__).with_name("reset.py")
    unittest.main()
