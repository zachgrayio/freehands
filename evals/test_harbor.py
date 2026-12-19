"""Offline bridge checks. Run with the Harbor venv, not a live model or Docker."""

import asyncio
import hashlib
import json
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase
from unittest.mock import AsyncMock, Mock
from uuid import uuid4

from evals.harbor_agent import TRANSCRIPT, RustAgent


class Environment:
    def __init__(self):
        self.files = {}
        self.commands = []
        self.output = 'ok'
        self.edit = None

    async def upload_file(self, src, dst):
        self.files[dst] = Path(src).read_bytes()

    async def download_file(self, src, dst):
        Path(dst).write_bytes(self.files[src])

    async def exec(self, command, cwd=None, timeout_sec=None):
        if command.startswith('test -f '):
            return SimpleNamespace(stdout=hashlib.sha256(self.files[TRANSCRIPT]).hexdigest())
        self.commands.append((command, cwd, timeout_sec))
        if self.edit:
            self.files[TRANSCRIPT] = self.edit
        if self.output is None:
            raise TimeoutError()
        return SimpleNamespace(return_code=0, stdout=self.output, stderr='')


class BridgeTests(IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        (self.folder / 'outputs').mkdir()
        self.env = Environment()
        self.req = {'command': 'echo hello', 'timeout': 120, 'output': 'c1.txt'}
        self.agent = RustAgent(
            logs_dir=self.folder, model_name='openai/gpt-6.3-astra', logger=Mock()
        )

    def test_threshold_is_opt_in_and_self_only(self):
        self.assertIsNone(self.agent.threshold)
        opts = {
            'logs_dir': self.folder,
            'model_name': 'openai/gpt-6.3-astra',
            'logger': Mock(),
        }
        self.assertEqual(RustAgent(**opts, compaction_threshold='64000').threshold, 64000)
        with self.assertRaises(ValueError):
            RustAgent(**opts, compaction_threshold=0)
        with self.assertRaises(ValueError):
            RustAgent(**opts, memory_mode='api', compaction_threshold=64000)

    async def test_ocaml_requires_matching_worker_before_accepting_calls(self):
        self.agent.tool = 'ocaml'
        reader = asyncio.StreamReader()
        # A pre-notebook worker has no tool in its ready frame and only supports Bash.
        reader.feed_data(b'{"op":"ready"}\n')
        proc = SimpleNamespace(stdout=reader, stdin=SimpleNamespace(write=Mock(), drain=AsyncMock()))
        with self.assertRaises(ExceptionGroup) as caught:
            await self.agent._serve(proc, self.env, self.folder, {}, Mock())
        self.assertIn('tool mismatch', str(caught.exception.exceptions[0]))
        self.assertFalse(self.env.commands)

    async def test_self_edits_roundtrip(self):
        self.env.output = '/testbed\n'
        await self.agent.setup(self.env)
        self.env.commands.clear()
        local = self.folder / 'transcript.json'
        local.write_bytes(b'{"items":[]}')
        self.env.edit = b'{"items":[{"role":"user","content":"test"}]}'
        result = await self.agent.execute(self.env, self.folder, self.req)
        self.assertEqual(result['code'], 0)
        self.assertEqual(
            self.env.commands,
            [
                (
                    "FREEHANDS_SESSION=/tmp/.assistant1 ASSISTANT_SESSION=/tmp/.assistant1 bash -lc 'echo hello'",
                    '/testbed',
                    120,
                )
            ],
        )
        self.assertEqual(local.read_bytes(), self.env.edit)
        self.assertEqual(self.agent.edits, 1)
        await self.agent.execute(self.env, self.folder, self.req)
        self.assertEqual(self.agent.edits, 1)

    async def test_api_does_not_upload_history(self):
        self.agent.mode = 'api'
        self.env.output = 'head' + 'x' * 50000 + 'tail'
        result = await self.agent.execute(self.env, self.folder, self.req)
        self.assertIn('head', result['text'])
        self.assertIn('tail', result['text'])
        self.assertIn('truncated', result['text'])
        self.assertEqual(
            self.env.files,
            {'/tmp/.assistant1/outputs/c1.txt': self.env.output.encode()},
        )

    async def test_nul_is_rejected_without_executing_a_prefix_and_next_call_works(self):
        (self.folder / 'transcript.json').write_bytes(b'{"items":[]}')
        bad = dict(self.req, command='echo prefix\x00suffix')
        result = await self.agent.execute(self.env, self.folder, bad)
        self.assertEqual(result['code'], 2)
        self.assertIn('NUL', result['text'])
        self.assertEqual(self.env.commands, [])
        self.assertIn('NUL', (self.folder / 'outputs' / 'c1.txt').read_text())
        result = await self.agent.execute(self.env, self.folder, self.req)
        self.assertEqual(result['code'], 0)
        self.assertEqual(len(self.env.commands), 1)

    async def test_timeout_becomes_a_tool_result(self):
        self.agent.mode = 'api'
        self.env.output = None
        result = await self.agent.execute(self.env, self.folder, self.req)
        self.assertEqual(result['code'], 124)

    async def test_overlapping_calls_share_sync_and_reply_in_completion_order(self):
        sid = str(uuid4())
        folder = self.folder / 'sessions' / sid
        (folder / 'outputs').mkdir(parents=True)
        (folder / 'transcript.json').write_bytes(b'{}')
        self.env.upload_file = AsyncMock(wraps=self.env.upload_file)
        self.env.download_file = AsyncMock(wraps=self.env.download_file)
        self.env.edit = b'{"items":[]}'
        run = self.env.exec
        started = asyncio.Event()
        replied = asyncio.Event()

        async def overlap(command, **kwargs):
            if kwargs:
                if 'slow' in command:
                    started.set()
                    await replied.wait()
                else:
                    await started.wait()
            return await run(command, **kwargs)

        self.env.exec = overlap
        reader = asyncio.StreamReader()
        replies = []

        def write(data):
            frame = json.loads(data)
            if 'id' in frame:
                replies.append(frame['id'])
                replied.set()

        proc = SimpleNamespace(
            stdout=reader,
            stdin=SimpleNamespace(write=write, drain=AsyncMock()),
            wait=AsyncMock(return_value=0),
        )
        for frame in [
            {'op': 'ready', 'session_id': sid},
            dict(self.req, op='bash', id=1, command='echo slow'),
            dict(self.req, op='bash', id=2, output='c2.txt'),
            {
                'op': 'done',
                'usage': {'input': 1, 'cached': 0, 'output': 1, 'calls': 1, 'cost': 0},
            },
        ]:
            reader.feed_data((json.dumps(frame) + '\n').encode())
        await asyncio.wait_for(self.agent._serve(proc, self.env, self.folder, {}, Mock()), 5)
        self.assertEqual(replies, [2, 1])
        self.env.upload_file.assert_awaited_once()
        self.env.download_file.assert_awaited_once()
        self.assertEqual((folder / 'transcript.json').read_bytes(), self.env.edit)
