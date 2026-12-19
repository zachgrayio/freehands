"""Black-box installation/launch checks. No model or Docker required."""

import json
import os
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase
from unittest.mock import AsyncMock, Mock, patch

from evals.harbor_agent import BINARY, RustAgent


def result(stdout='', code=0):
    return SimpleNamespace(stdout=stdout, return_code=code)


class ExecTests(IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        folder = Path(tmp.name)
        binary = folder / 'freehands'
        binary.write_bytes(b'production-cli')
        self.enterContext(patch.dict(os.environ, {
            'FREEHANDS_BINARY': str(binary), 'OPENAI_API_KEY': 'never-forward-host-key',
            'FREEHANDS_METER_TOKEN': 'one-trial', 'OPENAI_BASE_URL': 'http://172.17.0.1:1234/v1',
            'FREEHANDS_SELF_CONTINUATION': '1',
        }, clear=True))
        self.options = dict(logs_dir=folder, model_name='openai/gpt-6.3-astra', logger=Mock())
        self.agent = RustAgent(**self.options)
        self.context = SimpleNamespace()
        self.files = {}

        async def upload(src, dst):
            self.files[dst] = Path(src).read_bytes()

        self.env = SimpleNamespace(exec=AsyncMock(), upload_file=upload)
        self.report = dict(
            session_id='session', tool='ocaml', tool_calls=2, transcript_edits=1,
            usage=dict(input=100, cached=90, output=10, cost=None, calls=3),
        )

    async def test_install_and_run_once(self):
        self.env.exec.side_effect = [result(), result('freehands 0.1.0'),
                                    result(json.dumps(self.report)), result()]
        await self.agent.setup(self.env)
        self.assertEqual(list(self.files.values()), [b'production-cli'])
        prompt = "$(echo no); 'quotes'\n--tool bash\n" + 'a' * 150000
        await self.agent.run(prompt, self.env, self.context)
        self.assertEqual(list(self.files.values()), [b'production-cli', prompt.encode()])
        install, version, launch, cleanup = self.env.exec.call_args_list
        self.assertEqual(install.kwargs, {'user': 'root'})
        self.assertEqual(version.args[0], BINARY + ' --version')
        self.assertTrue(launch.args[0].startswith(BINARY + ' exec --json'))
        self.assertNotIn('echo no', launch.args[0])
        self.assertNotIn('one-trial', launch.args[0])
        self.assertNotIn('user', launch.kwargs)
        self.assertNotIn('cwd', launch.kwargs)
        self.assertEqual(launch.kwargs['env']['OPENAI_API_KEY'], 'one-trial')
        self.assertIn('rm -f', cleanup.args[0])
        self.assertEqual(self.context.n_input_tokens, 100)
        self.assertEqual(self.context.n_output_tokens, 10)
        self.assertEqual(self.context.n_cache_tokens, 90)
        self.assertIsNone(self.context.cost_usd)
        self.assertEqual(self.context.metadata['transcript_edits'], 1)

    async def test_no_fallback_to_provider_key(self):
        del os.environ['FREEHANDS_METER_TOKEN']
        with self.assertRaises(ValueError):
            await self.agent.run('test', self.env, self.context)
        self.env.exec.assert_not_called()
        self.assertFalse(self.files)

    async def test_nonzero_exit_is_not_a_score(self):
        self.env.exec.side_effect = [result(code=1), result()]
        with self.assertRaisesRegex(RuntimeError, 'exited 1'):
            await self.agent.run('test', self.env, self.context)
        self.assertFalse(vars(self.context))
        self.assertIn('rm -f', self.env.exec.call_args.args[0])

    async def test_invalid_version_fails_setup(self):
        self.env.exec.side_effect = [result(), result('wrong-build')]
        with self.assertRaises(RuntimeError):
            await self.agent.setup(self.env)

    async def test_options(self):
        with self.assertRaises(ValueError):
            RustAgent(**self.options, memory_mode='api', compaction_threshold=64000)
        with self.assertRaises(ValueError):
            RustAgent(**self.options, max_parallel_reads=0)
        self.report['tool'] = 'bash'
        self.env.exec.side_effect = [result(json.dumps(self.report)), result()]
        agent = RustAgent(**self.options, tool='bash', max_parallel_reads=3,
                          max_turns=12, compaction_threshold=64000)
        await agent.run('test', self.env, self.context)
        command = self.env.exec.call_args_list[0].args[0]
        for flag in ('--tool bash', '--max-turns 12', '--parallel-reads 3', '--compaction-threshold 64000'):
            self.assertIn(flag, command)
