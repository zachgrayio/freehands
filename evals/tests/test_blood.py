"""Offline tests of the Blood prompt benchmark, independent of Docker and model access."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase

from evals.blood import cells, metrics


class BloodMetricsTests(TestCase):
    def test_invalid_then_valid(self):
        with TemporaryDirectory() as tmp:
            session = Path(tmp)
            (session / 'outputs').mkdir()
            (session / 'outputs/failure').write_text(
                r'rejected syntax_error at 22..22: `\b` is not an escape' + '\nsource')
            calls = [
                dict(action='help'),
                dict(action='eval', command=r'fh.run(["rg", "\bMap\b"])', exit_code=1,
                     output_file='/container/outputs/failure'),
                dict(action='inspect', command=r'fh.parallel([[r"rg", r"\bMap\b"]])', exit_code=0),
            ]
            (session / 'events.jsonl').write_text('\n'.join(
                json.dumps(dict(kind='tool_call', data=dict(provider='blood', **c))) for c in calls))
            row = metrics(cells(session))
        self.assertEqual((row['cells'], row['raw'], row['rg'], row['commands']), (2, 1, 2, 2))
        self.assertEqual((row['first_syntax_ok'], row['first_ok'], row['first_escape']), (0, 0, 1))
        self.assertEqual((row['syntax'], row['escapes'], row['recovered']), (1, 1, 1))

    def test_runtime_failure_is_not_a_parser_error(self):
        row = metrics([('read_lines(r"missing", 1, 1)', True, 'missing file'),
                       ('shell("ls")', False, ''), ('fh.run([r"/bin/bash", r"-c", r"ls"])', False, ''),
                       ('write("path", text)', True, 'rejected syntax_error: unknown literal escape')])
        self.assertEqual((row['first_syntax_ok'], row['first_ok'], row['recovered']), (1, 0, 1))
        self.assertEqual((row['shell'], row['reads'], row['edits'], row['escapes']), (2, 1, 1, 1))
        self.assertFalse(metrics([])['first_syntax_ok'])

    def test_rust_shell_method_in_source_is_not_delegation(self):
        row = metrics([('let source = r"gctx.shell().status()"', False, ''),
                       ('fn errors() -> str { shell(r"ls") }', False, '')])
        self.assertEqual(row['shell'], 1)
