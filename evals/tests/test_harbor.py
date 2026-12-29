"""Black-box installation/launch checks. No model or Docker required."""

import io
import json
import os
import tarfile
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase
from unittest.mock import AsyncMock, Mock, patch

from evals.distribution import digest, matrix_modes
from evals.harbor.agent import RustAgent


def result(stdout='', code=0):
    return SimpleNamespace(stdout=stdout, return_code=code)


class ExecTests(IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        folder = Path(tmp.name)
        binary = folder / 'freehands'
        binary.write_bytes(b'production-cli')
        binary.chmod(0o755)
        (folder / 'code_modes').mkdir()
        self.manifest = folder / 'code_modes/ocaml.toml'
        self.manifest.write_text('name = "ocaml"\ncommand = "../freehands_ocaml"\n')
        self.worker = folder / 'freehands_ocaml'
        self.worker.write_bytes(b'provider')
        self.worker.chmod(0o755)
        (folder / 'other-private-file').write_bytes(b'never-upload')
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
        self.env.exec.side_effect = [
            result(), result('freehands 0.2.0'), result(), result(json.dumps(self.report)), result(),
        ]
        await self.agent.setup(self.env)
        distribution = [b'production-cli', self.manifest.read_bytes(), b'provider']
        self.assertCountEqual(self.files.values(), distribution)
        prompt = "$(echo no); 'quotes'\n--tool bash\n" + 'a' * 150000
        await self.agent.run(prompt, self.env, self.context)
        self.assertCountEqual(self.files.values(), [*distribution, prompt.encode()])
        install, version, check, launch, cleanup = self.env.exec.call_args_list
        self.assertEqual(install.kwargs, {'user': 'root'})
        self.assertIn(self.agent.bin_dir + '/code_modes/ocaml.toml', install.args[0])
        self.assertIn(self.agent.bin_dir + '/freehands_ocaml', install.args[0])
        self.assertEqual(version.args[0], self.agent.binary + ' --version')
        self.assertTrue(check.args[0].endswith('code_mode check ocaml'))
        self.assertFalse(check.kwargs)
        self.assertTrue(launch.args[0].startswith(self.agent.binary + ' exec --json'))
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

    async def test_python_only_stages_cli_and_locked_archive(self):
        agent = RustAgent(**self.options, tool='python')
        bundle = self.worker.with_name('python.tar.gz')
        with patch('evals.harbor.agent.PYTHON_BUNDLE', bundle):
            with self.assertRaisesRegex(ValueError, 'python_bundle'):
                await agent.setup(self.env)
            bundle.symlink_to(self.worker)
            with self.assertRaisesRegex(ValueError, 'python_bundle'):
                await agent.setup(self.env)
            self.assertFalse(self.files)
            bundle.unlink()
            bundle.write_bytes(b'locked runtime')
            self.env.exec.side_effect = [result(), result('freehands 0.2.0'), result()]
            await agent.setup(self.env)
        self.assertCountEqual(self.files.values(), [b'production-cli', b'locked runtime'])
        install, _, check = self.env.exec.call_args_list
        for option in ('--without-pip', '--no-index', '--require-hashes', '--no-deps'):
            self.assertIn(option, install.args[0])
        self.assertTrue(check.args[0].endswith('code_mode check python'))

    def stage_cpp_resources(self):
        resources = self.worker.parent / 'clang_resources'
        headers = resources / 'include'
        headers.mkdir(parents=True)
        (headers / 'stddef.h').write_text('header')
        sdk = resources / 'sysroot/include'
        sdk.mkdir(parents=True)
        (sdk / 'vector').write_text('header')
        licenses = resources / 'licenses'
        licenses.mkdir()
        inventory = Path(__file__).resolve().parents[2] / 'code_modes/cpp/licenses.json'
        groups = json.loads(inventory.read_text())
        for name in groups['common'] + groups['linux']:
            (licenses / name).write_text(name)
        return headers, licenses

    async def test_auto_installs_and_checks_each_real_provider(self):
        modes = ('bash', 'ocaml', 'javascript', 'starlark', 'cpp', 'sql', 'blood')
        agent = RustAgent(**self.options, tool='auto')
        with self.assertRaisesRegex(ValueError, 'Missing bundled manifest'):
            await agent.setup(self.env)
        self.assertFalse(self.files)
        for mode in modes:
            self.manifest.with_name(f'{mode}.toml').write_text(
                f'name = "{mode}"\ncommand = "../freehands_{mode}"\n'
            )
            worker = self.worker.with_name(f'freehands_{mode}')
            worker.write_bytes(mode.encode())
            worker.chmod(0o755)
        self.stage_cpp_resources()
        self.env.exec.side_effect = [result(), result('freehands 0.2.0'), *(result() for _ in modes)]
        await agent.setup(self.env)
        self.assertEqual(len(self.files), 4 + 2 * len(modes))
        self.assertNotIn(b'never-upload', self.files.values())
        checks = self.env.exec.call_args_list[2:]
        self.assertCountEqual([call.args[0].split('code_mode check ')[1] for call in checks], modes)

    async def test_cpp_stages_headers_and_notices(self):
        binary = self.worker.with_name('freehands')
        self.assertNotIn('cpp', matrix_modes(binary))
        self.assertEqual(matrix_modes(binary, 'cpp'), ('cpp',))
        self.manifest.with_name('cpp.toml').write_text('name = "cpp"\ncommand = "../freehands_cpp"\n')
        self.worker.rename(self.worker.with_name('freehands_cpp'))
        self.assertIn('cpp', matrix_modes(binary))
        agent = RustAgent(**self.options, tool='cpp')
        with self.assertRaisesRegex(ValueError, 'Clang headers'):
            await agent.setup(self.env)
        headers, licenses = self.stage_cpp_resources()
        link = headers / 'unexpected'
        link.symlink_to(binary.parent / 'other-private-file')
        with self.assertRaisesRegex(ValueError, 'Clang resource'):
            await agent.setup(self.env)
        self.assertFalse(self.files)
        link.unlink()
        original = digest(headers)
        (headers / 'stddef.h').write_text('changed')
        self.assertNotEqual(original, digest(headers))
        self.env.exec.side_effect = [result(), result('terminal 0.2.0'), result()]
        await agent.setup(self.env)
        self.assertEqual(len(self.files), 6)
        contents = []
        for data in self.files.values():
            if len(data) > 1024:
                with tarfile.open(fileobj=io.BytesIO(data)) as tar:
                    contents.extend(tar.getnames())
        self.assertCountEqual(contents, [
            'clang_resources/include', 'clang_resources/include/stddef.h',
            'clang_resources/sysroot/include', 'clang_resources/sysroot/include/vector',
            'clang_resources/licenses',
            *(f'clang_resources/licenses/{entry.name}' for entry in licenses.iterdir()),
        ])
        self.assertIn('tar xf ', self.env.exec.call_args_list[0].args[0])
        self.assertTrue(self.env.exec.call_args.args[0].endswith('code_mode check cpp'))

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

    async def test_manifest_selects_worker_for_new_mode(self):
        manifest = self.manifest.with_name('new-mode.toml')
        manifest.write_text('name = "new-mode"\ncommand = "../freehands_worker"\n')
        self.worker.rename(self.worker.with_name('freehands_worker'))
        self.env.exec.side_effect = [result(), result('freehands 0.2.0'), result()]
        await RustAgent(**self.options, tool='new-mode').setup(self.env)
        self.assertCountEqual(self.files.values(), [b'production-cli', manifest.read_bytes(), b'provider'])
        self.assertTrue(self.env.exec.call_args.args[0].endswith('code_mode check new-mode'))

    async def test_reject_invalid_install_before_upload(self):
        for tool in ('../ocaml', 'missing', 'ocaml; id'):
            with self.subTest(tool=tool), self.assertRaises(ValueError):
                await RustAgent(**self.options, tool=tool).setup(self.env)
        for command in ('/bin/sh', '../../freehands_ocaml', '../freehands_missing'):
            self.manifest.write_text(f'name = "ocaml"\ncommand = "{command}"\n')
            with self.subTest(command=command), self.assertRaises(ValueError):
                await self.agent.setup(self.env)
        self.assertFalse(self.files)
        self.env.exec.assert_not_called()

    async def test_failed_handshake_stops_setup(self):
        self.env.exec.side_effect = [result(), result('freehands 0.2.0'), result(code=1)]
        with self.assertRaisesRegex(RuntimeError, 'provider: ocaml'):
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
