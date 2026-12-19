"""Offline regression checks for the paired runner (no Docker or API key)."""

import json
import tempfile
from pathlib import Path
from unittest import IsolatedAsyncioTestCase
from unittest.mock import patch

import aiohttp
from aiohttp import web
from aiohttp.test_utils import TestServer

from evals.export_pilot import codex_version, extract
from evals.pilot_meter import MODEL, Meter, spent

REQUEST = {'type': 'response.create', 'model': MODEL, 'reasoning': {'effort': 'high'}}
COMPLETED = {
    'type': 'response.completed',
    'response': {'usage': {'input_tokens': 100, 'output_tokens': 10}},
}


class PilotTests(IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.meter = Meter(self.root, 'v0-self', 'fake-key', 0.001)

    def test_codex_warning_requires_consistent_rollouts(self):
        warning = 'WARNING: proceeding, even though we could not create PATH aliases: tmp'
        trial = {'agent_info': {'version': warning}, 'step_results': []}
        for step in ('a', 'b'):
            trial['step_results'].append({'step_name': step})
            folder = self.root / 'steps' / step / 'agent' / 'sessions'
            folder.mkdir(parents=True)
            rollout = folder / 'rollout-test.jsonl'
            header = {'type': 'session_meta', 'payload': {'cli_version': '0.178.0'}}
            rollout.write_text(json.dumps(header))
        self.assertEqual(codex_version(self.root, trial), '0.178.0')
        header['payload']['cli_version'] = '0.177.0'
        rollout.write_text(json.dumps(header))
        with self.assertRaises(ValueError):
            codex_version(self.root, trial)
        trial['agent_info']['version'] = '0.176.0'
        self.assertEqual(codex_version(self.root, trial), '0.176.0')

    def test_high_only_and_unresolved_usage(self):
        for changes in (
            {'reasoning': {'effort': 'medium'}},
            {'model': 'other'},
            {'tools': [{'type': 'web_search'}]},
        ):
            with self.assertRaises(web.HTTPBadRequest):
                self.meter.prepare(REQUEST | changes)
        self.meter.prepare(REQUEST)
        with self.assertRaises(ValueError):
            self.meter.account({'type': 'response.completed'})
        with self.assertRaises(web.HTTPPaymentRequired):
            self.meter.prepare(REQUEST)
        self.assertTrue(self.meter.pending.exists())

    def test_output_ceiling_preserves_smaller_requested_limits(self):
        for requested, expected in [(4096, 4096), (65_536, 32_768)]:
            with self.subTest(requested=requested), tempfile.TemporaryDirectory() as tmp:
                meter = Meter(Path(tmp), 'v0-self', 'fake-key', 1)
                body = json.loads(meter.prepare(REQUEST | {'max_output_tokens': requested}))
                self.assertEqual(body['max_output_tokens'], expected)
                meter.account(COMPLETED)
                self.assertEqual(json.loads(meter.ledger.read_text())['output_cap'], 32_768)

    def test_partial_is_not_a_complete_export(self):
        checks = Path(__file__).with_name('pilot-extended-controls.json')
        (self.root / 'extended-checks.json').write_bytes(checks.read_bytes())
        (self.root / 'jobs').mkdir()
        self.meter.ledger.touch()
        self.assertEqual(extract(self.root, partial=True), [])
        with self.assertRaises(ValueError):
            extract(self.root)
        self.meter.pending.touch()
        with self.assertRaises(ValueError):
            extract(self.root, partial=True)

    async def test_proxy(self):
        received = []

        async def upstream(req):
            ws = web.WebSocketResponse()
            await ws.prepare(req)
            async for msg in ws:
                body = json.loads(msg.data)
                received.append((req.headers['Authorization'], body['max_output_tokens']))
                if body.get('generate') is False:
                    await ws.send_json({'type': 'response.completed', 'response': {}})
                else:
                    await ws.send_json(COMPLETED)
            return ws

        app = web.Application()
        app.router.add_get('/responses', upstream)
        server = TestServer(app)
        await server.start_server()
        self.addAsyncCleanup(server.close)
        async with aiohttp.ClientSession() as client:
            port = await self.meter.start('127.0.0.1')
            self.addAsyncCleanup(self.meter.runner.cleanup)
            url = f'http://127.0.0.1:{port}/v1/responses'
            headers = {'Authorization': 'Bearer ' + self.meter.token}
            with patch('evals.pilot_meter.URL', str(server.make_url('/responses'))):
                async with client.get(url) as denied:
                    self.assertEqual(denied.status, 401)
                async with client.ws_connect(url, headers=headers) as ws:
                    await ws.send_json(REQUEST | {'generate': False})
                    await ws.receive_json()
                    self.assertFalse(self.meter.ledger.exists())
                    await ws.send_json(REQUEST)
                    self.assertEqual(await ws.receive_json(), COMPLETED)
                    await ws.send_json(REQUEST)
                    closed = await ws.receive()
                    self.assertEqual(closed.type, aiohttp.WSMsgType.CLOSE)
                    self.assertEqual(closed.data, 1008)
        self.assertEqual(received, [('Bearer fake-key', 32_768)] * 2)
        self.assertAlmostEqual(spent(self.root), 0.0012)
        self.assertFalse(self.meter.pending.exists())
