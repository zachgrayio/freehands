"""Offline checks for Harbor's DABstep path."""

import hashlib
import json
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase
from unittest.mock import AsyncMock, Mock, patch

from evals.harbor import dabstep, export, runner


class DABstepTests(IsolatedAsyncioTestCase):
    def test_preflight_defaults_to_sql_without_codex_or_inference(self):
        with patch.object(sys, 'argv', ['runner', '--dabstep', '--tasks', '/tasks', '--only', '1']), \
                patch.object(runner, 'preflight', return_value=({}, 'bridge')) as preflight, \
                patch.object(runner, 'run') as run, patch('os.umask'):
            runner.main()
        (args,) = preflight.call_args.args
        self.assertEqual((args.tool, args.codex, args.only), ('sql', None, ['1']))
        run.assert_not_called()

    def test_include_python_does_not_require_codex(self):
        with patch.object(sys, 'argv', ['runner', '--dabstep', '--tasks', '/tasks', '--include-python']), \
                patch.object(runner, 'preflight', return_value=({}, 'bridge')) as preflight, patch('os.umask'):
            runner.main()
        (args,) = preflight.call_args.args
        self.assertTrue(args.include_python)
        self.assertIsNone(args.codex)

    def test_pinned_split_and_selection(self):
        index = {'1': dict(checksum='a', difficulty='easy'), '178': dict(checksum='b', difficulty='hard')}
        pin = hashlib.sha256(json.dumps(index, sort_keys=True).encode()).hexdigest()

        def task(path):
            entry = index[path.name]
            return SimpleNamespace(name='adyen/' + path.name, checksum=entry['checksum'],
                                   config=SimpleNamespace(metadata=entry))

        with tempfile.TemporaryDirectory() as tmp, patch.object(dabstep, 'Task', task), \
                patch.object(dabstep, 'INDEX_SHA256', pin):
            root = Path(tmp)
            for key in index:
                (root / 'dabstep' / key).mkdir(parents=True)
            checks = dabstep.prepare(root, ['178'], fetch=False, harbor=None)
            self.assertEqual(checks['selected'], ['178'])
            self.assertEqual(export.arms_for(checks), ('self',))
            paired = dict(checks, codex_version='0.178.0')
            self.assertEqual(export.arms_for(paired), ('self', 'codex'))
            python = {'python_freehand_version': '0.1.6'}
            self.assertEqual(export.arms_for({**checks, **python}), ('self', 'python'))
            self.assertEqual(export.arms_for({**paired, **python}), ('self', 'codex', 'python'))
            self.assertEqual(export.task_names(checks)['178'], 'adyen/178')
            self.assertTrue(export.valid_checksum(checks, '178', 'b'))
            self.assertFalse(export.valid_checksum(checks, '178', 'a'))
            with self.assertRaisesRegex(SystemExit, 'Unknown'):
                dabstep.prepare(root, ['999'], fetch=False, harbor=None)
            index['1']['checksum'] = 'changed'
            with self.assertRaisesRegex(ValueError, 'modified'):
                dabstep.prepare(root, ['178'], fetch=False, harbor=None)

    async def test_bad_input_files_stop_before_agent_installation(self):
        with tempfile.TemporaryDirectory() as tmp:
            agent = dabstep.DABstepAgent(logs_dir=Path(tmp), model_name='openai/test', logger=Mock(), tool='sql')
            environment = AsyncMock()
            environment.exec.return_value = SimpleNamespace(return_code=0, stdout='wrong  -')
            with self.assertRaisesRegex(RuntimeError, 'input files'):
                await agent.setup(environment)
            environment.upload_file.assert_not_called()
