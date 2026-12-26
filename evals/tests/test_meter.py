"""Offline regression checks for the paired runner (no Docker or API key)."""

import json
import tempfile
from pathlib import Path
from unittest import IsolatedAsyncioTestCase
from unittest.mock import patch

import aiohttp
from aiohttp import web
from aiohttp.test_utils import TestServer

from evals.harbor.export import codex_version, extract
from evals.meter import MODEL, Meter, spent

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

    def test_require_selected_provider_before_forwarding(self):
        meter = Meter(self.root, 'v0-self', 'fake-key', 1, expected_tool='javascript')
        for tools in (
            [], [{'type': 'function', 'name': 'bash'}], [{'type': 'custom', 'name': 'javascript'}],
        ):
            with self.subTest(tools=tools), self.assertRaises(web.HTTPBadRequest):
                meter.prepare(REQUEST | {'tools': tools})
        self.assertFalse(meter.pending.exists())
        meter.prepare(REQUEST | {'tools': [{'type': 'function', 'name': 'javascript'}]})
        self.assertTrue(meter.pending.exists())

    def test_auto_requires_exact_provider_set_and_records_only_routes(self):
        meter = Meter(self.root, 'v0-self', 'fake-key', 1, expected_tool='auto')
        names = ['sql', 'javascript', 'bash', 'starlark', 'ocaml', 'cpp', 'blood']
        tools = [{'type': 'function', 'name': name} for name in names]
        for bad in ([], tools[:-1], tools + tools[:1], tools[:-1] + tools[:1],
                    [{'type': 'function', 'name': 'auto'}], tools + [{'type': 'local_shell'}]):
            with self.subTest(tools=bad), self.assertRaises(web.HTTPBadRequest):
                meter.prepare(REQUEST | {'tools': bad})
        self.assertFalse(meter.pending.exists())
        meter.prepare(REQUEST | {'tools': tools})
        output = [dict(type='function_call', name=name, arguments=json.dumps(dict(action=action, code='private')))
                  for name, action in [('bash', 'inspect'), ('sql', 'help'), ('sql', 'eval')]]
        output.append(dict(type='function_call', name='private', arguments='{'))
        meter.account(COMPLETED | {'response': COMPLETED['response'] | {'output': output}})
        self.assertNotIn('private', meter.ledger.read_text())
        self.assertEqual(json.loads(meter.ledger.read_text())['routes'], [
            dict(provider='bash', action='inspect'), dict(provider='sql', action='help'),
            dict(provider='sql', action='eval'), dict(provider='unknown', action='invalid'),
        ])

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

    def test_incomplete_response_records_only_bounded_tool_tail(self):
        for kind, field in [('function_call', 'arguments'), ('custom_tool_call', 'input')]:
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as tmp:
                meter = Meter(Path(tmp), 'v0-self', 'fake-key', 1)
                meter.prepare(REQUEST)
                text = 'private prefix' + 'λ' * 500
                response = {
                    'usage': {'input_tokens': 100, 'output_tokens': 32768,
                              'output_tokens_details': {'reasoning_tokens': 123}},
                    'incomplete_details': {'reason': 'max_output_tokens'},
                    'output': [
                        {'type': kind, 'status': 'incomplete', field: text},
                        {'type': kind, 'status': 'completed', field: 'private completed call'},
                        {'type': 'reasoning', 'encrypted_content': 'private reasoning'},
                    ],
                }
                self.assertTrue(meter.account({'type': 'response.incomplete', 'response': response}))
                row = json.loads(meter.ledger.read_text())
                self.assertEqual(row['reasoning_tokens'], 123)
                self.assertEqual(row['incomplete_reason'], 'max_output_tokens')
                self.assertEqual(row['partial_tool_chars'], len(text))
                self.assertEqual(row['partial_tool_tail'], 'λ' * 500)
                self.assertNotIn('private', meter.ledger.read_text())
                self.assertFalse(meter.pending.exists())
                self.assertAlmostEqual(spent(Path(tmp)), 1.31152)

    def test_no_partial_tool_content_for_success(self):
        self.meter.prepare(REQUEST)
        response = COMPLETED['response'] | {
            'output': [{'type': 'function_call', 'arguments': 'private'}]
        }
        self.meter.account(COMPLETED | {'response': response})
        row = json.loads(self.meter.ledger.read_text())
        self.assertIsNone(row['reasoning_tokens'])
        self.assertNotIn('incomplete_reason', row)
        self.assertNotIn('partial_tool_tail', row)
        self.assertNotIn('private', self.meter.ledger.read_text())

    def test_reasoning_diagnostics_are_private_and_request_scoped(self):
        meter = Meter(self.root, 'v0-self', 'fake-key', 1)
        request = REQUEST | {'reasoning': {'effort': 'high', 'context': 'all_turns'},
                             'previous_response_id': 'private id'}
        meter.prepare(request)
        removed = {'type': 'reasoning', 'action': 'removed', 'id': 'private item'}
        transformations = [
            removed | {'reason': 'prefix_mismatch'},
            removed | {'reason': 'prefix_mismatch'},
            removed | {'reason': 'turn_boundary'},
            removed | {'reason': 'private unknown'},
            removed | {'reason': ['malformed']},
            removed | {'action': 'kept'},
            removed | {'type': 'message'},
            None,
        ]
        reported = {'reasoning': {'context': 'current_turn'},
                    'input_transformations': transformations}
        self.assertFalse(meter.account({'type': 'response.created', 'response': reported}))
        meter.account({'type': 'response.incomplete',
                       'response': COMPLETED['response'] | reported})
        meter.prepare(REQUEST)
        meter.account({'type': 'response.failed', 'response': COMPLETED['response'] | {
            'reasoning': ['private'], 'input_transformations': {'private': 1}}})
        first, second = map(json.loads, meter.ledger.read_text().splitlines())
        self.assertEqual(first['requested_reasoning_context'], 'all_turns')
        self.assertTrue(first['previous_response_id_used'])
        self.assertEqual(first['reasoning_context'], 'current_turn')
        self.assertEqual(first['input_transformations_count'], 8)
        self.assertEqual(first['reasoning_removals'],
                         {'prefix_mismatch': 2, 'turn_boundary': 1, 'other': 2})
        self.assertIsNone(second['requested_reasoning_context'])
        self.assertFalse(second['previous_response_id_used'])
        self.assertIsNone(second['reasoning_context'])
        self.assertIsNone(second['input_transformations_count'])
        self.assertIsNone(second['reasoning_removals'])
        self.assertNotIn('private', meter.ledger.read_text())
        self.assertAlmostEqual(spent(self.root), 0.0024)

    async def test_nonstreaming_python_control(self):
        result = COMPLETED['response'] | {'status': 'completed', 'input_transformations': []}

        async def upstream(req):
            self.assertEqual(req.headers['Authorization'], 'Bearer fake-key')
            self.assertEqual((await req.json())['max_output_tokens'], 32768)
            return web.json_response(result)

        app = web.Application()
        app.router.add_post('/responses', upstream)
        server = TestServer(app)
        await server.start_server()
        self.addAsyncCleanup(server.close)
        port = await self.meter.start('127.0.0.1')
        self.addAsyncCleanup(self.meter.runner.cleanup)
        url = f'http://127.0.0.1:{port}/v1/responses'
        headers = {'Authorization': 'Bearer ' + self.meter.token}
        with patch('evals.meter.URL', str(server.make_url('/responses'))):
            async with aiohttp.ClientSession() as client:
                async with client.post(url, headers=headers, json=REQUEST | {'stream': False}) as res:
                    self.assertEqual(await res.json(), result)
        row = json.loads(self.meter.ledger.read_text())
        self.assertEqual(row['input_transformations_count'], 0)
        self.assertAlmostEqual(spent(self.root), 0.0012)
        self.assertFalse(self.meter.pending.exists())

    async def test_streamed_reasoning_context_is_observed_without_changing_sse(self):
        created = {'type': 'response.created', 'response': {
            'reasoning': {'context': 'all_turns'}, 'input_transformations': []}}
        stream = ''.join(f'data: {json.dumps(e)}\n\n' for e in (created, COMPLETED))

        async def upstream(req):
            return web.Response(text=stream, content_type='text/event-stream')

        app = web.Application()
        app.router.add_post('/responses', upstream)
        server = TestServer(app)
        await server.start_server()
        self.addAsyncCleanup(server.close)
        port = await self.meter.start('127.0.0.1')
        self.addAsyncCleanup(self.meter.runner.cleanup)
        url = f'http://127.0.0.1:{port}/v1/responses'
        headers = {'Authorization': 'Bearer ' + self.meter.token}
        with patch('evals.meter.URL', str(server.make_url('/responses'))):
            async with aiohttp.ClientSession() as client:
                async with client.post(url, headers=headers, json=REQUEST | {'stream': True}) as res:
                    self.assertEqual(await res.text(), stream)
        row = json.loads(self.meter.ledger.read_text())
        self.assertIsNone(row['requested_reasoning_context'])
        self.assertEqual(row['reasoning_context'], 'all_turns')
        self.assertEqual(row['input_transformations_count'], 0)
        self.assertEqual(row['reasoning_removals'], {})

    def test_partial_is_not_a_complete_export(self):
        checks = Path(__file__).resolve().parents[1] / 'harbor/controls.json'
        (self.root / 'extended-checks.json').write_bytes(checks.read_bytes())
        (self.root / 'jobs').mkdir()
        self.meter.ledger.touch()
        self.assertEqual(extract(self.root, partial=True), [])
        with self.assertRaises(ValueError):
            extract(self.root)
        self.meter.pending.touch()
        with self.assertRaises(ValueError):
            extract(self.root, partial=True)

    def test_export_rejects_mixed_auth(self):
        checks = Path(__file__).resolve().parents[1] / 'harbor/controls.json'
        (self.root / 'extended-checks.json').write_bytes(checks.read_bytes())
        self.meter.ledger.write_text(json.dumps({'auth': 'chatgpt'}))
        with self.assertRaisesRegex(ValueError, 'authentication'):
            extract(self.root, partial=True)

    def test_plan_requires_self_and_no_fallback(self):
        with self.assertRaises(ValueError):
            Meter(self.root, 'plan', 'real-key', 1, plan_helper='helper')
        meter = Meter(self.root, 'plan', None, 1, plan_helper='helper')
        for change in (
            {'store': True}, {'conversation': 'other'}, {'stream_id': 'other'},
            {'input': [{'type': 'item_reference', 'id': 'private'}]},
            {'input': [{'role': 'user', 'content': [{'type': 'input_file', 'file_id': 'other'}]}]},
            {'tools': [{'type': 'namespace'}]},
        ):
            with self.assertRaises(web.HTTPBadRequest):
                meter.prepare(REQUEST | {'input': [], 'store': False} | change)
        self.assertFalse(meter.pending.exists())

    def test_plan_codex_rejects_nonlocal_tools_and_overrides(self):
        meter = Meter(self.root, 'v0-codex', None, 1, plan_helper='helper', codex=True)
        for change in (
            {'tools': [{'type': 'namespace', 'tools': [{'type': 'web_search'}]}]},
            {'input': [{'type': 'tool_search_output', 'tools': [{'type': 'file_search'}]}]},
            {'tools': [{'type': 'namespace'}]},
            {'tool_choice': 'required'},
            {'input': [{'type': 'configuration_update', 'reasoning': {'effort': 'low'}}]},
            {'generate': False, 'input': [{'role': 'user', 'content': 'generate'}]},
        ):
            with self.subTest(change=change), self.assertRaises(web.HTTPBadRequest):
                meter.prepare(REQUEST | {'input': [], 'store': False} | change)
        self.assertFalse(meter.pending.exists())

    async def test_plan_codex_warmup_and_continuation(self):
        # Scripted host relay: a local warmup must never reach the provider or ledger.
        helper = self.root / 'relay'
        helper.write_text('''#!/usr/bin/env python3
import json, sys
print('ready', flush=True)
for n, line in enumerate(sys.stdin):
    obj = json.loads(line)
    assert obj['input'] == [{'role':'user', 'content':'question'}]
    assert obj['reasoning'] == {'effort':'high'}
    assert obj.get('previous_response_id') == ('real' if n else None)
    print(json.dumps({'type':'response.completed', 'response':{'id':'real',
        'usage':{'input_tokens':10, 'output_tokens':2}}}), flush=True)
''')
        helper.chmod(0o700)
        meter = Meter(self.root, 'v0-codex', None, 1, plan_helper=helper, codex=True)
        port = await meter.start('127.0.0.1')
        self.addAsyncCleanup(meter.runner.cleanup)
        url = f'http://127.0.0.1:{port}/v1/responses'
        headers = {'Authorization': 'Bearer ' + meter.token}
        base = REQUEST | {'store': False, 'stream': True, 'input': []}
        async with aiohttp.ClientSession() as client:
            async with client.ws_connect(url, headers=headers) as ws:
                await ws.send_json(base | {'generate': False})
                warmup = (await ws.receive_json())['response']
                self.assertEqual(warmup['usage']['total_tokens'], 0)
                self.assertFalse(meter.ledger.exists() or meter.pending.exists())
                for parent in (warmup['id'], 'real'):
                    await ws.send_json(base | {
                        'previous_response_id': parent,
                        'input': [{'type': 'configuration_update', 'reasoning': {'effort': 'high'}},
                                  {'role': 'user', 'content': 'question'}],
                        'tools': [{'type': 'namespace', 'tools': [{'type': 'custom'}]}],
                        'tool_choice': 'auto',
                    })
                    self.assertEqual((await ws.receive_json())['response']['id'], 'real')
        rows = [json.loads(line) for line in meter.ledger.read_text().splitlines()]
        self.assertEqual([r['previous_response_id_used'] for r in rows], [False, True])
        for row in rows:
            self.assertEqual(row['events'], 1)
            self.assertGreaterEqual(row['total_s'], row['first_s'])
            self.assertGreaterEqual(row['dispatch_s'], 0)
        self.assertNotIn('question', meter.ledger.read_text())

    async def test_python_plan_stream(self):
        helper = self.root / 'helper'
        helper.write_text('''#!/usr/bin/env python3
import json, os, sys
assert 'OPENAI_API_KEY' not in os.environ
print('ready ping', flush=True)
for n, line in enumerate(sys.stdin):
    if line.strip() == 'ping':
        print('pong', flush=True)
        continue
    obj = json.loads(line)
    assert obj['type'] == 'response.create' and obj['instructions'] == 'fixture'
    assert 'stream' not in obj and 'max_output_tokens' not in obj
    print(json.dumps({'type':'response.completed', 'response':{'id':str(n),
        'usage':{'input_tokens':100, 'output_tokens':10}}}), flush=True)
''')
        helper.chmod(0o700)
        meter = Meter(self.root, 'v0-python', None, 1, plan_helper=helper, python=True)
        port = await meter.start('127.0.0.1')
        self.addAsyncCleanup(meter.runner.cleanup)
        url = f'http://127.0.0.1:{port}/v1/responses'
        headers = {'Authorization': 'Bearer ' + meter.token}
        body = dict(model=MODEL, reasoning={'effort': 'high'}, input=[], instructions='fixture',
                    stream=True, store=False, max_output_tokens=10)
        async with aiohttp.ClientSession() as client:
            for change in ({'store': True}, {'previous_response_id': 'x'}, {'stream': False},
                           {'tools': [{'type': 'web_search'}]}, {'instructions': {}}):
                async with client.post(url, headers=headers, json=body | change) as res:
                    self.assertEqual(res.status, 400)
            self.assertFalse(meter.pending.exists())
            for i in range(2):
                meter.last_use -= 102
                async with client.post(url, headers=headers, json=body) as res:
                    self.assertEqual(res.content_type, 'text/event-stream')
                    event = json.loads((await res.text()).removeprefix('data: '))
                    self.assertEqual(event['response']['id'], str(i * 2))  # ping between POSTs
        rows = [json.loads(line) for line in meter.ledger.read_text().splitlines()]
        self.assertEqual([r['auth'] for r in rows], ['chatgpt', 'chatgpt'])
        self.assertNotIn('fixture', meter.ledger.read_text())

    async def test_plan_socket(self):
        helper = self.root / 'helper'
        helper.write_text('''#!/usr/bin/env python3
import json, os, sys
assert 'OPENAI_API_KEY' not in os.environ
assert sys.argv[1:] == ['--relay']
print('ready ping', flush=True)
pinged = False
for line in sys.stdin:
    if line.strip() == 'ping':
        pinged = True
        print('pong', flush=True)
        continue
    assert ('previous_response_id' in line) == pinged
    obj = json.loads(line)
    assert 'stream_id' not in obj and 'max_output_tokens' not in obj
    print(json.dumps({'type':'response.completed', 'response':{'id':'local',
        'usage':{'input_tokens':100, 'output_tokens':10}}}), flush=True)
''')
        helper.chmod(0o700)
        meter = Meter(self.root, 'plan', None, 1, plan_helper=helper)
        port = await meter.start('127.0.0.1')
        self.addAsyncCleanup(meter.runner.cleanup)
        url = f'http://127.0.0.1:{port}/v1/responses'
        headers = {'Authorization': 'Bearer ' + meter.token}
        request = REQUEST | {'input': [], 'store': False, 'stream_id': 'main', 'max_output_tokens': 4}
        async with aiohttp.ClientSession() as client:
            async with client.post(url, headers=headers) as response:
                self.assertEqual(response.status, 400)
            async with client.ws_connect(url, headers=headers, autoping=False) as ws:
                await ws.send_json(request)
                self.assertEqual((await ws.receive_json())['response']['id'], 'local')
                await ws.ping(b'idle')
                pong = await ws.receive(timeout=3)
                self.assertEqual((pong.type, pong.data), (aiohttp.WSMsgType.PONG, b'idle'))
                self.assertFalse(meter.pending.exists())
                await ws.send_json(request | {'previous_response_id': 'local'})
                self.assertEqual((await ws.receive_json())['response']['id'], 'local')
                await ws.send_json(request | {'previous_response_id': 'other'})
                self.assertEqual((await ws.receive()).data, 1008)
        self.assertFalse(meter.pending.exists())
        rows = [json.loads(line) for line in meter.ledger.read_text().splitlines()]
        self.assertEqual(len(rows), 2)
        self.assertEqual(rows[0]['auth'], 'chatgpt')
        self.assertEqual(rows[0]['usd_basis'], 'api_equivalent')
        self.assertFalse(rows[0]['cache_write_reported'])
        self.assertIsNone(rows[0]['output_cap'])

    async def test_proxy_does_not_acknowledge_a_dead_provider(self):
        async def upstream(req):
            ws = web.WebSocketResponse(autoping=False)
            await ws.prepare(req)
            await ws.receive()
            await ws.close()
            return ws

        app = web.Application()
        app.router.add_get('/responses', upstream)
        server = TestServer(app)
        await server.start_server()
        self.addAsyncCleanup(server.close)
        port = await self.meter.start('127.0.0.1')
        self.addAsyncCleanup(self.meter.runner.cleanup)
        url = f'http://127.0.0.1:{port}/v1/responses'
        headers = {'Authorization': 'Bearer ' + self.meter.token}
        with patch('evals.meter.URL', str(server.make_url('/responses'))):
            async with aiohttp.ClientSession() as client:
                async with client.ws_connect(url, headers=headers, autoping=False) as ws:
                    await ws.ping(b'idle')
                    self.assertEqual((await ws.receive(timeout=3)).type, aiohttp.WSMsgType.CLOSE)
        self.assertFalse(self.meter.pending.exists())
        self.assertFalse(self.meter.ledger.exists())

    async def test_proxy(self):
        received = []
        completed = COMPLETED | {'response': COMPLETED['response'] | {
            'reasoning': {'context': 'all_turns'},
            'input_transformations': [
                {'type': 'reasoning', 'action': 'removed', 'reason': 'model_mismatch'}
            ],
        }}

        async def upstream(req):
            ws = web.WebSocketResponse()
            await ws.prepare(req)
            async for msg in ws:
                body = json.loads(msg.data)
                received.append((req.headers['Authorization'], body['max_output_tokens']))
                if body.get('generate') is False:
                    await ws.send_json({'type': 'response.completed', 'response': {}})
                else:
                    await ws.send_json(completed)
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
            with patch('evals.meter.URL', str(server.make_url('/responses'))):
                async with client.get(url) as denied:
                    self.assertEqual(denied.status, 401)
                async with client.ws_connect(url, headers=headers, autoping=False) as ws:
                    await ws.ping(b'idle')
                    self.assertEqual((await ws.receive(timeout=3)).data, b'idle')
                    await ws.send_json(REQUEST | {'generate': False})
                    await ws.receive_json()
                    self.assertFalse(self.meter.ledger.exists())
                    await ws.send_json(REQUEST)
                    self.assertEqual(await ws.receive_json(), completed)
                    await ws.send_json(REQUEST)
                    closed = await ws.receive()
                    self.assertEqual(closed.type, aiohttp.WSMsgType.CLOSE)
                    self.assertEqual(closed.data, 1008)
        self.assertEqual(received, [('Bearer fake-key', 32_768)] * 2)
        row = json.loads(self.meter.ledger.read_text())
        self.assertEqual(row['reasoning_context'], 'all_turns')
        self.assertEqual(row['reasoning_removals'], {'model_mismatch': 1})
        self.assertAlmostEqual(spent(self.root), 0.0012)
        self.assertFalse(self.meter.pending.exists())
