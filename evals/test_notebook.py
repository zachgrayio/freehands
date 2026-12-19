"""Opt-in Docker check of the real embedded notebook, without a model or API key."""

import asyncio
import os
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase, skipUnless

from evals.harbor_agent import REMOTE
from evals.notebook import Notebook


async def docker(*args):
    proc = await asyncio.create_subprocess_exec(
        'docker', *args, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE
    )
    stdout, stderr = await asyncio.wait_for(proc.communicate(), 30)
    return SimpleNamespace(
        return_code=proc.returncode, stdout=stdout.decode(), stderr=stderr.decode()
    )


@skipUnless(os.getenv('FREEHANDS_TEST_IMAGE'), 'Set FREEHANDS_TEST_IMAGE to a local Linux image')
class NotebookTests(IsolatedAsyncioTestCase):
    async def exec(self, command, *, cwd='/tmp', user='nobody', timeout_sec=None):
        return await docker('exec', '-u', user, '-w', cwd, self.container, 'bash', '-c', command)

    async def upload_file(self, path, dest):
        result = await docker('cp', str(path), f'{self.container}:{dest}')
        self.assertEqual(result.return_code, 0, result.stderr)

    async def test_persistence_pop_timeout_and_reset(self):
        result = await docker(
            'run',
            '--pull=never',
            '--network=none',
            '--rm',
            '-d',
            '--entrypoint',
            'sleep',
            os.environ['FREEHANDS_TEST_IMAGE'],
            '120',
        )
        self.assertEqual(result.return_code, 0, result.stderr)
        self.container = result.stdout.strip()
        self.addAsyncCleanup(docker, 'rm', '-f', self.container)
        await self.exec(f'mkdir -p {REMOTE}/outputs')
        notebook = Notebook(REMOTE)
        worker = Path(os.getenv('FREEHANDS_WORKER', 'target/release/examples/harbor'))
        await notebook.start(self, worker, '/tmp')
        self.addAsyncCleanup(notebook.stop, self)

        async def call(code='', action='eval', timeout=5, output='test.txt'):
            cell = {
                'action': action,
                'description': 'test',
                'code': code,
                'timeout_s': timeout,
            }
            return await notebook.submit(
                self, {'cell': cell, 'output': output, 'timeout': timeout}
            )

        first = await call('let x = 40;;')
        self.assertIn('new notebook 0', first['text'])
        probe = (
            'let t = Unix.gettimeofday () in Unix.sleepf 1.; '
            'Printf.printf "%.6f %.6f\\n" t (Unix.gettimeofday ());;'
        )
        replies = await asyncio.gather(
            *(call(probe, 'inspect', output=f'{i}.txt') for i in range(2))
        )
        intervals = [list(map(float, r['text'].splitlines()[0].split())) for r in replies]
        self.assertLess(max(a for a, _ in intervals), min(b for _, b in intervals))
        self.assertIn('42', (await call('x + 2;;'))['text'])
        self.assertIn('2 cells', (await call(action='stack'))['text'])
        self.assertIn('Removed', (await call(action='pop'))['text'])
        slow = await call('run "sleep" ["5"];;', timeout=1)
        self.assertEqual(slow['code'], 124)
        self.assertTrue(slow['reset'])
        self.assertIn('Unbound value', (await call('x;;'))['text'])
