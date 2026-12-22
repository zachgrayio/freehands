"""PeerBench runner checks without Docker, model credentials or CooperBench."""

import asyncio
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase
from unittest.mock import patch

from aiohttp import web

from evals.peerbench.runner import Participant, agent, client_command, trial


class PeerBenchTests(IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_shared_checkout_does_not_require_shared_home(self):
        base = ['docker', 'exec', '-i', '-w', '/work', 'container']

        def launch(mode, ticket):
            with patch('evals.peerbench.runner.subprocess.run'):
                cmd = client_command(mode, base, 8111, ticket, 'fixture', 'javascript')
            self.assertEqual(cmd[:5], base[:5])
            self.assertEqual(cmd[cmd.index('--tool'):], [
                '--tool', 'javascript', 'exec', '--json', '--sync',
                *(['--peer'] if mode == 'peered' else []),
            ])
            return dict(cmd[i + 1].split('=', 1) for i, arg in enumerate(cmd) if arg == '-e')

        for mode in ('peered', 'isolated'):
            a, b = launch(mode, 'a'), launch(mode, 'b')
            self.assertNotEqual(a['HOME'], b['HOME'])
            self.assertEqual(a['FREEHANDS_HOME'] == b['FREEHANDS_HOME'], mode == 'peered')

    async def test_budget_stopped_session_waits_for_last_handoff(self):
        folder = self.root / 'a'
        folder.mkdir()
        meter = Participant(folder, 'a', 'fixture', 1)
        meter.ledger.touch()
        meter.budget_stopped = True
        client = [sys.executable, '-c', r'''
import json, sys
print('{"ready":true}', flush=True)
assert json.loads(input()) == 'one\ntwo'
print('{"failed":true}', flush=True)
assert not sys.stdin.read()
sys.exit(1)
''']
        barrier = asyncio.Barrier(2)
        handoffs = []

        async def done(ticket, stopped):
            handoffs.append((ticket, stopped))

        async with asyncio.timeout(5), asyncio.TaskGroup() as group:
            group.create_task(agent(client, 'a', meter, barrier, done, self.root, 'one\ntwo'))
            # Stand in for a second participant at both barriers.
            await barrier.wait()
            await barrier.wait()
        self.assertEqual(handoffs, [('a', True)])

    async def test_probe_cannot_use_host_login(self):
        args = SimpleNamespace(
            scenario='surface', mode='codex', ticket_budget=2, paid=False,
            chatgpt_helper=self.root / 'helper',
        )
        with patch('evals.peerbench.runner.check_plan') as check:
            with self.assertRaisesRegex(ValueError, 'requires --paid'):
                await trial(args)
            check.assert_not_called()

    async def test_invalid_budget_rejected_before_setup(self):
        for amount in (0, -1, float('nan'), float('inf')):
            with self.subTest(amount=amount), self.assertRaisesRegex(ValueError, 'ticket-budget'):
                await trial(SimpleNamespace(ticket_budget=amount))

    def test_budget_stop_on_reconnect(self):
        # The host login route checks the budget before opening a new socket,
        # not just when preparing a request on an existing one.
        meter = Participant(self.root, 'a', None, 1, plan_helper=self.root / 'helper')
        meter.remaining = 0
        with self.assertRaises(web.HTTPPaymentRequired):
            meter.check_budget()
        self.assertTrue(meter.budget_stopped)

    def test_unresolved_usage_is_not_a_clean_budget_stop(self):
        meter = Participant(self.root, 'a', 'fixture', 1)
        meter.remaining = 0
        meter.pending.touch()
        with self.assertRaises(web.HTTPPaymentRequired):
            meter.prepare({})
        self.assertFalse(meter.budget_stopped)
