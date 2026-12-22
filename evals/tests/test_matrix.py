"""Check the published comparison plans without Docker, downloads or provider calls."""

import csv
import json
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase
from unittest.mock import patch

from aiohttp import web

from evals.distribution import CODE_MODES
from evals.harbor import matrix
from evals.peerbench.matrix import commands, groups


class MatrixTests(IsolatedAsyncioTestCase):
    def test_published_coverage(self):
        def rows(name):
            path = Path(__file__).resolve().parents[1] / 'results' / (name + '.csv')
            with path.open() as f:
                return list(csv.DictReader(f))

        tasks = json.loads(matrix.MANIFEST.read_text())
        self.assertCountEqual(
            [(t['task'].split('/')[1], mode) for t in tasks for mode in (*CODE_MODES, 'codex')],
            [(r['task'], r['arm']) for r in rows('harbor-code-modes')],
        )
        self.assertCountEqual(groups('code-modes'), [(r['case'], r['arm']) for r in rows('peerbench-code-modes')])
        self.assertCountEqual(groups('peering'), [
            (r['case'], 'isolated' if r['mode'] == 'unpeered' else r['mode']) for r in rows('peering')
        ])

    def test_python_only_needs_no_native_binaries_and_pins_login(self):
        args = SimpleNamespace(only=['v22'], fetch=False, python_only=True, include_python=False,
                               override_cpus=4, chatgpt_helper=Path(sys.executable))
        with patch.dict(sys.modules, {'evals.harbor.pinned_freehand': SimpleNamespace(VERSION='0.1.6')}), \
                patch.object(matrix.runner, 'check_tasks'), patch.object(matrix, 'gateway'):
            tasks, configs, _ = matrix.plans(args)
        self.assertEqual([task['id'] for task in tasks], ['v22'])
        self.assertEqual(list(configs), ['python'])
        self.assertEqual(configs['python']['auth'], 'chatgpt')
        self.assertEqual(configs['python']['helper_sha256'], matrix.runner.digest(args.chatgpt_helper))

    def test_rust_probe_is_offline_and_grade_uses_same_scenario(self):
        args = SimpleNamespace(preset='code-modes', binary='cli', codex='vendor', sources=Path('repos'),
                               ticket_budget=8, paid=False, seccomp=None, rust_image='rust', rust='sysroot',
                               surface_registry='registry', chatgpt_helper='helper')
        out = Path('run')
        probe, = commands(args, 'surface', 'codex', out)
        self.assertNotIn('--paid', probe)
        self.assertNotIn('--chatgpt-helper', probe)
        args.paid = True
        live, grade = commands(args, 'surface', 'javascript', out)
        self.assertIn('--paid', live)
        self.assertIn('javascript', live)
        self.assertIn(out / 'final.tar', grade)
        self.assertIn('surface', grade)
        self.assertNotIn('--paid', grade)

    async def test_budget_is_shared_and_incomplete_batch_stops(self):
        tasks = json.loads(matrix.MANIFEST.read_text())[:2]
        started = []
        blocked = []

        async def launch(args, key, bridge, tid, arm, *, meter_type):
            started.append(tid)
            meter = meter_type(args.run, tid, key, args.budget)
            if len(started) == 1:
                meter.check_budget()
                meter.ledger.write_text('{"usd": 1.0}\n')
            else:
                try:
                    meter.check_budget()
                except web.HTTPPaymentRequired:
                    blocked.append(tid)
            raise SystemExit('scripted stop')

        with tempfile.TemporaryDirectory() as tmp:
            args = SimpleNamespace(run=Path(tmp) / 'out', budget=1, chatgpt_helper='fixture')
            with patch.object(matrix.runner, 'launch', launch), patch.object(matrix, 'check_plan'), \
                    patch('asyncio.sleep'), self.assertRaisesRegex(SystemExit, 'incomplete'):
                await matrix.run(args, tasks, dict.fromkeys((*CODE_MODES, 'codex'), {}), 'fixture')
            self.assertEqual(len(blocked), 4)
            self.assertEqual(started, [tasks[0]['id']] * 5)
