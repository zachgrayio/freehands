"""Offline checks for Claude models behind a host CLIProxyAPI. No paid calls."""

import asyncio
import csv
import json
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase
from unittest.mock import AsyncMock, Mock, patch

import aiohttp
from aiohttp import web
from aiohttp.test_utils import TestServer

from evals.harbor import export, matrix, runner
from evals.harbor.agent import RustAgent
from evals.meter import CLAUDE, MODEL, PROXY_URL, Meter, check_proxy, proxy_url, token_cost

FABLE, OPUS, SONNET = 'claude-fable-5-2', 'claude-opus-5-6', 'claude-sonnet-5-6'
KEY = 'host-proxy-key'


def request(model, **changes):
    return {'type': 'response.create', 'model': model, 'reasoning': {'effort': 'high'}} | changes


def completed(i, c, o, **changes):
    return {'type': 'response.completed', 'response': {'usage': {
        'input_tokens': i, 'input_tokens_details': {'cached_tokens': c}, 'output_tokens': o,
        'output_tokens_details': {'reasoning_tokens': 0},
    }} | changes}


class ClaudeTests(IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()

    def meter(self, model=OPUS, budget=1, **kwargs):
        return Meter(self.root, 'v22-self', KEY, budget, model=model, url=PROXY_URL, **kwargs)

    def test_prices(self):
        million = 1_000_000
        for model, prices in {FABLE: (10, 0.2, 40), OPUS: (5, 0.2, 20), SONNET: (2.5, 0.1, 10)}.items():
            for tokens, expected in zip([(million, 0, 0, 0), (million, million, 0, 0), (0, 0, 0, million)], prices):
                self.assertAlmostEqual(token_cost(model, *tokens), expected)
            # Reported writes are already charged, and there is no long-context rate.
            self.assertEqual(token_cost(model, 500_000, 0, 400_000, 0), prices[0] / 2)
        self.assertAlmostEqual(token_cost(MODEL, 100_000, 50_000, 20_000, 1000), 0.5)
        self.assertAlmostEqual(token_cost(MODEL, 300_000, 0, 0, 1000), 4.86)

    def test_ledger_records_model_and_unknown_reasoning(self):
        meter = self.meter()
        meter.prepare(request(OPUS))
        meter.account(completed(10_000, 8000, 100))
        row = json.loads(meter.ledger.read_text())
        self.assertEqual((row['model'], row['reasoning_tokens'], row['output_cap']), (OPUS, None, 32_768))
        self.assertAlmostEqual(row['usd'], 0.0136)
        self.assertAlmostEqual(meter.remaining, 1 - 0.0136)

    def test_refusal_is_charged_and_budget_stops_the_next_request(self):
        meter = self.meter(FABLE, budget=0.01)
        meter.prepare(request(FABLE))
        meter.account(completed(1000, 0, 10, incomplete_details={'reason': 'content_filter'})
                      | {'type': 'response.incomplete'})
        self.assertEqual(json.loads(meter.ledger.read_text())['incomplete_reason'], 'content_filter')
        with self.assertRaises(web.HTTPPaymentRequired):
            meter.prepare(request(FABLE))

    def test_meter_accepts_only_its_own_model_and_route(self):
        for changes in ({'model': FABLE}, {'model': MODEL}, {'reasoning': {'effort': 'medium'}}):
            with self.assertRaises(web.HTTPBadRequest):
                self.meter().prepare(request(OPUS) | changes)
        astra = Meter(self.root, 'v22-self', KEY, 1)
        self.assertIsNone(astra.url)
        with self.assertRaises(web.HTTPBadRequest):
            astra.prepare(request(OPUS))
        for options in (dict(model=OPUS), dict(url=PROXY_URL), dict(model='other'),
                        dict(model=OPUS, url=PROXY_URL, codex=True),
                        dict(model=OPUS, url=PROXY_URL, python=True),
                        dict(model=OPUS, url='http://192.168.1.2:8317/v1')):
            with self.subTest(options=options), self.assertRaises(ValueError):
                Meter(self.root, 'v22-self', KEY, 1, **options)

    def test_proxy_must_be_on_this_host(self):
        self.assertEqual(proxy_url('http://localhost:8318/v1/'), 'http://localhost:8318/v1')
        for bad in ('https://api.openai.com/v1', 'http://10.0.0.1:8317/v1', 'http://127.0.0.1:8317',
                    'http://127.0.0.1@example.com/v1', 'http://127.0.0.1.example.com/v1'):
            with self.subTest(url=bad), self.assertRaises(ValueError):
                proxy_url(bad)

    async def test_proxy_round_trip_keeps_the_key_on_the_host(self):
        received = []

        async def models(req):
            if req.headers.get('Authorization') != 'Bearer ' + KEY:
                raise web.HTTPUnauthorized()
            return web.json_response({'data': [{'id': OPUS}]})

        async def responses(req):
            ws = web.WebSocketResponse()
            await ws.prepare(req)
            async for msg in ws:
                received.append((req.headers['Authorization'], json.loads(msg.data)))
                await ws.send_json(completed(100, 0, 10))
            return ws

        app = web.Application()
        app.router.add_get('/v1/models', models)
        app.router.add_get('/v1/responses', responses)
        server = TestServer(app)
        await server.start_server()
        self.addAsyncCleanup(server.close)
        url = str(server.make_url('/v1'))
        await asyncio.to_thread(check_proxy, url, KEY, OPUS)
        for key, model, error in ((KEY, FABLE, 'does not offer'), ('wrong', OPUS, '401')):
            with self.assertRaisesRegex(SystemExit, error):
                await asyncio.to_thread(check_proxy, url, key, model)
        self.assertFalse(received)

        meter = Meter(self.root, 'v22-self', KEY, 1, model=OPUS, url=url)
        port = await meter.start('127.0.0.1')
        self.addAsyncCleanup(meter.runner.cleanup)
        marked = [{'role': 'user', 'content': [
            {'type': 'input_text', 'text': 'x', 'cache_control': {'type': 'ephemeral', 'ttl': '5m'}}]}]
        async with aiohttp.ClientSession() as client, client.ws_connect(
            f'http://127.0.0.1:{port}/v1/responses', headers={'Authorization': 'Bearer ' + meter.token},
        ) as ws:
            await ws.send_json(request(OPUS, input=marked))
            self.assertEqual((await ws.receive_json())['type'], 'response.completed')
        (auth, body), = received
        self.assertEqual(auth, 'Bearer ' + KEY)
        self.assertEqual((body['input'], body['max_output_tokens']), (marked, 32_768))

    def fixture(self, tool, model=OPUS):
        """Write the files left by one finished trial of the Flask matrix task."""
        task = next(t for t in json.loads(matrix.MANIFEST.read_text()) if t['id'] == 'v22')
        folder = self.root / 'jobs/v22-self/trial'
        folder.mkdir(parents=True)
        times = dict(started_at='2026-01-01T00:00:00', finished_at='2026-01-01T00:00:05')
        (folder / 'result.json').write_text(json.dumps(dict(
            task_name=task['task'], task_checksum=task['checksum'], exception_info=None, reward_valid=True,
            verifier_result={'rewards': {'reward': 1}}, agent_execution=times,
            agent_info={'version': '0.1.0', 'model_info': {'name': model}},
            config={'agent': {'kwargs': {'reasoning_effort': 'high'}}},
            agent_result=dict(n_input_tokens=10_000, n_cache_tokens=8000, n_output_tokens=100,
                              metadata={'tool': tool, 'transcript_edits': 0}),
        )))
        (self.root / 'extended-checks.json').write_text(json.dumps(dict(
            matrix=True, selection_sha256=runner.digest(matrix.MANIFEST), selected=['v22'], model=model,
            controls={'v22': {'nop': {'status': 'ok', 'checksum': task['checksum']}}}, tool=tool,
        )))
        meter = self.meter(model)
        meter.prepare(request(model))
        meter.account(completed(10_000, 8000, 100))

    def test_complete_export_needs_no_codex_arm(self):
        for tool in ('auto', 'ocaml'):
            with self.subTest(tool=tool), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp)
                self.fixture(tool)
                (row,) = export.extract(self.root)
                self.assertEqual((row['model'], row['tool'], row['arm']), (OPUS, tool, 'self'))
                self.assertEqual((row['estimated_usd'], row['flat_usd']), (0.0136, 0.0136))
                self.assertEqual(list(runner.audit(self.root)), ['v22-self'])
                plan = self.root / 'extended-checks.json'
                plan.write_text(json.dumps(json.loads(plan.read_text()) | {'model': FABLE}))
                with self.assertRaisesRegex(ValueError, 'model does not match'):
                    export.extract(self.root)

    async def test_harbor_gets_the_model_but_not_the_key(self):
        started = {}

        async def spawn(*cmd, env, **_):
            started.update(cmd=[str(c) for c in cmd], env=env)
            return SimpleNamespace(wait=AsyncMock(return_value=0))

        for dabstep, tool, adapter in ((False, 'auto', 'agent:RustAgent'), (False, 'ocaml', 'agent:RustAgent'),
                                       (True, 'sql', 'dabstep:DABstepAgent'), (True, 'auto', 'dabstep:DABstepAgent')):
            args = SimpleNamespace(run=self.root, budget=1, chatgpt_helper=None, tool=tool, model=FABLE,
                                   proxy_url=PROXY_URL, tasks=self.root, binary=Path('cli'), codex=None,
                                   dabstep=dabstep, self_continuation=True, override_cpus=4)
            with self.subTest(dabstep=dabstep, tool=tool), \
                    patch.dict('os.environ', CLIPROXYAPI_KEY=KEY, ANTHROPIC_API_KEY='anthropic-key'), \
                    patch('asyncio.create_subprocess_exec', spawn):
                await runner.launch(args, KEY, '127.0.0.1', f'{dabstep}-{tool}', 'self')
            self.assertNotIn(KEY, str(started))
            self.assertNotIn('anthropic-key', str(started))
            self.assertIn('openai/' + FABLE, started['cmd'])
            self.assertIn('evals.harbor.' + adapter, started['cmd'])
            self.assertIn('tool=' + tool, started['cmd'])
            self.assertIn('context_window=1000000', started['cmd'])

    async def test_agent_passes_context_window_to_exec(self):
        agent = RustAgent(logs_dir=self.root, model_name='openai/' + OPUS, logger=Mock(),
                          tool='auto', reasoning_effort='high', context_window=1_000_000)
        env = SimpleNamespace(upload_file=AsyncMock(), exec=AsyncMock(
            return_value=SimpleNamespace(stdout='', return_code=1)))
        with patch.dict('os.environ', FREEHANDS_METER_TOKEN='trial', OPENAI_BASE_URL='http://172.17.0.1:1/v1'), \
                self.assertRaises(RuntimeError):
            await agent.run('task', env, SimpleNamespace())
        command = env.exec.call_args_list[0].args[0]
        self.assertIn(f'--model {OPUS} --effort high', command)
        self.assertIn('--context-window 1000000', command)

    def preflight(self, module, *argv):
        with patch.object(sys, 'argv', ['evals', '--tasks', str(self.root), *argv]), \
                patch.object(runner, 'check_tasks'), patch.object(runner, 'gateway', return_value='bridge'), \
                patch('evals.harbor.dabstep.prepare', return_value={'dabstep': {}, 'selected': ['1']}), \
                patch.object(runner, 'check_harbor'), patch('os.umask'), \
                patch.object(runner, 'distribution_files', return_value={'freehands': Path(__file__)}), \
                patch.object(module, 'run', Mock()) as run, patch('asyncio.run'), \
                patch.object(runner, 'check_proxy') as check, patch.dict('os.environ', CLIPROXYAPI_KEY=KEY):
            module.main()
        return run, check

    def test_preflight_needs_no_codex_and_live_runs_check_the_proxy(self):
        for module, *argv in (
            (matrix, '--tool', 'auto'), (matrix, '--tool', 'ocaml'), (runner, '--tool', 'auto'),
            (runner, '--dabstep'), (runner, '--dabstep', '--tool', 'auto'),
        ):
            with self.subTest(module=module.__name__, argv=argv):
                run, check = self.preflight(module, '--model', OPUS, *argv)
                run.assert_not_called()
                check.assert_not_called()
        run, check = self.preflight(runner, '--dabstep', '--model', OPUS, '--run', 'out', '--budget', '1')
        check.assert_called_once_with(PROXY_URL, KEY, OPUS)
        args, checks, _, key = run.call_args.args
        self.assertEqual((args.model, checks['auth'], checks['context_window'], key),
                         (OPUS, 'cliproxyapi', 1_000_000, KEY))
        self.assertNotIn(KEY, json.dumps(checks))

    def test_reject_unsupported_combinations(self):
        for module, *argv in (
            (matrix, '--model', OPUS),
            (matrix, '--model', OPUS, '--python-only'),
            (matrix, '--model', OPUS, '--tool', 'auto', '--codex', 'vendor'),
            (runner, '--model', OPUS, '--chatgpt-helper', 'helper'),
            (runner, '--model', OPUS, '--proxy-url', 'https://example.com/v1'),
            (runner, '--model', 'claude-other'),
            (runner, '--dabstep', '--proxy-url', PROXY_URL),
            (runner,), (matrix, '--tool', 'auto'),  # the default model still needs Codex
        ):
            with self.subTest(module=module.__name__, argv=argv), patch('sys.stderr'), \
                    self.assertRaises(SystemExit) as stop:
                self.preflight(module, *argv)
            self.assertEqual(stop.exception.code, 2)

    async def test_matrix_results_name_the_model(self):
        tasks = [t for t in json.loads(matrix.MANIFEST.read_text()) if t['id'] == 'v22']
        base = json.dumps(dict(reasoning_tokens=None, usd=0.01)) + '\n'

        async def launch(args, key, *_, **__):
            self.assertEqual(key, KEY)
            (args.run / 'usage.jsonl').write_text(base)

        audited = {'v22-self': dict(task='flask', score=1, execution_s=5, calls=1, input=10, output=1,
                                    estimated_usd=0.01)}
        args = SimpleNamespace(run=self.root / 'out', budget=1, chatgpt_helper=None, model=OPUS)
        with patch.object(runner, 'launch', launch), patch.object(runner, 'audit', return_value=audited), \
                patch.object(runner, 'proxy_key', return_value=KEY):
            await matrix.run(args, tasks, {'auto': {}}, 'bridge')
        with (args.run / 'results.csv').open() as f:
            (row,) = csv.DictReader(f)
        self.assertEqual((row['model'], row['arm'], row['reasoning_tokens']), (OPUS, 'auto', ''))
        self.assertEqual(set(CLAUDE), {OPUS, FABLE, SONNET})
