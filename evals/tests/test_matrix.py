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

from evals.distribution import CODE_MODES, MATRIX_TOOLS, matrix_modes, providers
from evals.harbor import matrix
from evals.peerbench.matrix import commands, groups, summary


class MatrixTests(IsolatedAsyncioTestCase):
    def test_published_coverage(self):
        def rows(name):
            path = Path(__file__).resolve().parents[1] / 'results' / (name + '.csv')
            with path.open() as f:
                return list(csv.DictReader(f))

        published = (*CODE_MODES, 'auto', 'codex')
        tasks = json.loads(matrix.MANIFEST.read_text())
        self.assertCountEqual(
            [(t['task'].split('/')[1], mode) for t in tasks for mode in (*published, 'python')],
            [(r['task'], r['arm']) for r in rows('harbor-code-modes')],
        )
        data = rows('dabstep')
        questions = {r['task'] for r in data}
        self.assertEqual(len(questions), 9)
        self.assertCountEqual(
            [(q, arm) for q in questions for arm in ('codex', 'freehand', 'sql', 'bash', 'ocaml', 'blood', 'python', 'auto')],
            [(r['task'], r['arm']) for r in data],
        )
        modes = rows('peerbench-code-modes')
        self.assertCountEqual(groups('code-modes', tools=published), [(r['case'], r['arm']) for r in modes])
        pairs = rows('peering')
        expected_pairs = [
            (case, tool, mode) for case, mode in groups('peering') for tool in ('ocaml', 'cpp', 'auto', 'bash', 'blood')
        ] + [(case, 'codex', 'shared') for case, mode in groups('peering') if mode == 'peered']
        self.assertCountEqual(
            expected_pairs,
            [(r['case'], r['tool'], 'isolated' if r['mode'] == 'unpeered' else r['mode']) for r in pairs],
        )

        # Both comparisons reuse the peered Chi methods trial for these modes.
        for tool in ('cpp', 'auto', 'bash', 'blood'):
            chi, = [r for r in modes if (r['case'], r['arm']) == ('methods', tool)]
            pair, = [r for r in pairs if (r['case'], r['tool'], r['mode']) == ('methods', tool, 'peered')]
            self.assertEqual(pair['score'], f"{chi['passed']}/{chi['checks']}")
            self.assertEqual(pair['reasoning'], chi['reasoning_tokens'])
            for key in ('seconds', 'calls', 'input', 'output', 'usd'):
                self.assertEqual(pair[key], chi[key])

    def test_blood_is_bundled_in_matrix_and_auto(self):
        self.assertIn('blood', CODE_MODES)
        self.assertIn('blood', MATRIX_TOOLS)
        self.assertEqual(matrix_modes(Path('cli'), 'blood'), ('blood',))
        self.assertIn('blood', matrix_modes(Path('cli')))
        self.assertIn('blood', providers('auto'))

    async def test_python_provider_and_freehand_control_are_distinct(self):
        args = SimpleNamespace(only=['v22'], fetch=False, python_only=False, include_python=True,
                               override_cpus=4, binary=Path(sys.executable), tool=None, budget=1,
                               chatgpt_helper=Path(sys.executable))
        with patch.dict(sys.modules, {'evals.harbor.pinned_freehand': SimpleNamespace(VERSION='0.1.6')}), \
                patch.object(matrix.runner, 'check_tasks'), patch.object(matrix, 'gateway'), \
                patch.object(matrix.runner, 'preflight', return_value=({}, 'bridge')):
            tasks, configs, bridge = matrix.plans(args)
        self.assertCountEqual(configs, (*CODE_MODES, 'python', 'freehand', 'codex'))
        with tempfile.TemporaryDirectory() as tmp, patch.object(matrix, 'check_plan'), \
                patch.object(matrix.runner, 'launch', side_effect=SystemExit('stop')) as start:
            args.run = Path(tmp) / 'out'
            with self.assertRaisesRegex(SystemExit, 'incomplete'):
                await matrix.run(args, tasks, {m: configs[m] for m in ('python', 'freehand')}, bridge)
            self.assertEqual({c.args[0].tool: c.args[-1] for c in start.await_args_list},
                             {'python': 'self', 'freehand': 'python'})

    def test_native_python_selection_needs_no_codex(self):
        argv = ['matrix', '--tasks', 'tasks', '--tool', 'python', '--only', 'v22']
        with patch.object(sys, 'argv', argv), patch('os.umask'), \
                patch.object(matrix.runner, 'preflight', return_value=({}, 'bridge')) as preflight:
            matrix.main()
        args = preflight.call_args.args[0]
        self.assertEqual(args.tool, 'python')
        self.assertIsNone(args.codex)

    def test_single_tool_skips_other_modes_and_codex(self):
        args = SimpleNamespace(only=['v22'], fetch=False, python_only=False, include_python=False,
                               binary=Path('cli'), tool='cpp')
        with patch.object(matrix.runner, 'preflight', return_value=({}, 'bridge')) as preflight:
            _, configs, _ = matrix.plans(args)
        self.assertEqual(list(configs), ['cpp'])
        self.assertEqual(preflight.call_count, 1)
        self.assertEqual(preflight.call_args.args[0].tool, 'cpp')
        self.assertEqual(groups('code-modes', ['methods'], ('cpp',)), [('methods', 'cpp')])

    async def test_auto_is_one_self_trial_and_one_peered_group(self):
        args = SimpleNamespace(only=['v22'], fetch=False, python_only=False, include_python=False,
                               binary=Path('cli'), tool='auto', budget=1, chatgpt_helper='fixture')
        with patch.object(matrix.runner, 'preflight', return_value=({}, 'bridge')):
            tasks, configs, bridge = matrix.plans(args)
        self.assertEqual(list(configs), ['auto'])
        self.assertEqual(groups('code-modes', ['methods'], tuple(configs)), [('methods', 'auto')])
        with tempfile.TemporaryDirectory() as tmp, patch.object(matrix, 'check_plan'), \
                patch.object(matrix.runner, 'launch', side_effect=SystemExit('stop')) as start:
            args.run = Path(tmp) / 'out'
            with self.assertRaisesRegex(SystemExit, 'incomplete'):
                await matrix.run(args, tasks, configs, bridge)
            self.assertEqual(start.await_args.args[-1], 'self')

    def test_peering_uses_same_selected_worker_for_both_arms(self):
        args = SimpleNamespace(preset='peering', binary='cli', codex='vendor', sources=Path('repos'),
                               ticket_budget=8, paid=False, seccomp=None, cooperbench='tasks',
                               wheels='wheels', image='image', tool='cpp')
        for case, arm in groups('peering', ['methods']):
            cmd, = commands(args, case, arm, Path('out'))
            self.assertIn(arm, cmd)
            self.assertEqual(cmd[cmd.index('--tool') + 1], 'cpp')
            self.assertEqual(cmd[cmd.index('--ticket-budget') + 1], '8')

    def test_peering_summary_labels_provider_and_counts_both_agents(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out / 'run.json').write_text('{"tool":"cpp"}')
            (out / 'score.json').write_text('{"scores":{"a":true,"b":false}}')
            for name, seconds in [('a', '1'), ('b', '3')]:
                agent = out / name
                agent.mkdir()
                (agent / 'elapsed').write_text(seconds)
                (agent / 'wire.jsonl').write_text('{"incremental":true}\n')
                (agent / 'usage.jsonl').write_text(json.dumps(dict(
                    input=10, cached=7, output=4, reasoning_tokens=2, usd=0.1,
                )))
            row = summary(out, 'methods', 'isolated')
            self.assertEqual(row, dict(case='methods', tool='cpp', mode='unpeered', score='1/2',
                                       seconds=3, calls=2, input=20, cached=14, output=8,
                                       reasoning=4, usd=0.2, incremental=2))

    def test_python_only_needs_no_native_binaries_and_pins_login(self):
        args = SimpleNamespace(only=['v22'], fetch=False, python_only=True, include_python=False,
                               override_cpus=4, chatgpt_helper=Path(sys.executable))
        with patch.dict(sys.modules, {'evals.harbor.pinned_freehand': SimpleNamespace(VERSION='0.1.6')}), \
                patch.object(matrix.runner, 'check_tasks'), patch.object(matrix, 'gateway'):
            tasks, configs, _ = matrix.plans(args)
        self.assertEqual([task['id'] for task in tasks], ['v22'])
        self.assertEqual(list(configs), ['freehand'])
        self.assertEqual(configs['freehand']['auth'], 'chatgpt')
        self.assertEqual(configs['freehand']['helper_sha256'], matrix.runner.digest(args.chatgpt_helper))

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
            self.assertEqual(len(blocked), len(CODE_MODES))
            self.assertEqual(started, [tasks[0]['id']] * (len(CODE_MODES) + 1))
