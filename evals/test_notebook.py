"""Opt-in Docker check of the installed OCaml notebook, without a model or API key."""

import asyncio
import os
import json
import secrets
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase, skipUnless
from unittest.mock import Mock, patch

from aiohttp import web

from evals.harbor_agent import RustAgent
from evals.pilot_meter import gateway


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
    async def exec(self, command, *, user='nobody', env=None):
        flags = [part for k, v in (env or {}).items() for part in ('-e', f'{k}={v}')]
        return await docker('exec', '-u', user, '-w', '/tmp', *flags, self.container, 'bash', '-c', command)

    async def upload_file(self, path, dest):
        result = await docker('cp', str(path), f'{self.container}:{dest}')
        self.assertEqual(result.return_code, 0, result.stderr)

    async def test_persistence_pop_timeout_and_reset(self):
        result = await docker(
            'run',
            '--pull=never',
            '--network=bridge',
            '--rm',
            '-d',
            '-e',
            'HOME=/tmp/notebook-home',
            '-e',
            'VIRTUAL_ENV=',
            '-e',
            'CONDA_PREFIX=',
            '--entrypoint',
            'sleep',
            os.environ['FREEHANDS_TEST_IMAGE'],
            '120',
        )
        self.assertEqual(result.return_code, 0, result.stderr)
        self.container = result.stdout.strip()
        self.addAsyncCleanup(docker, 'rm', '-f', self.container)
        await self.exec('mkdir -p /tmp/logs')
        # Only the production login probe should see this profile. Its noisy
        # stdout and arbitrary exports must not enter the notebook or prompt.
        result = await self.exec('''
mkdir -p "$HOME/bin" && ln -s /bin/echo "$HOME/bin/cargo"
cat > "$HOME/.bash_profile" <<'PROFILE'
echo profile-chatter
echo login >> "$HOME/count"
export PATH="$HOME/bin:$PATH" VIRTUAL_ENV="$HOME" OPENAI_API_KEY=not-a-real-key
PROFILE
''')
        self.assertEqual(result.return_code, 0, result.stderr)
        batches = []
        requests = []
        token = secrets.token_hex(32)

        async def respond(req):
            if req.headers.get('Authorization') != 'Bearer ' + token:
                raise web.HTTPUnauthorized()
            ws = web.WebSocketResponse()
            await ws.prepare(req)
            async for msg in ws:
                i = len(requests)
                requests.append(msg.json())
                answer = {'type': 'message', 'role': 'assistant',
                          'content': [{'type': 'output_text', 'text': 'Done'}]}
                await ws.send_json({'type': 'response.completed', 'response': {
                    'id': f'r{i}', 'output': batches[i] if i < len(batches) else [answer],
                    'usage': {'input_tokens': 10, 'output_tokens': 5},
                }})
            return ws

        def cell(code='', action='eval', timeout=5, suffix=''):
            args = dict(action=action, description='test', timeout_s=timeout)
            if code:
                args['code'] = code
            return dict(type='function_call', name='ocaml', call_id=f'c{len(batches)}{suffix}',
                        arguments=json.dumps(args))

        batches.append([cell('''let x =
          assert (Sys.getenv_opt "OPENAI_API_KEY" = None);
          assert (Sys.getenv "VIRTUAL_ENV" = Sys.getenv "HOME");
          assert (capture (cmd "cargo" ["login-tool"]) = "login-tool\n");
          40;;''')])
        probe = (
            'let t = Unix.gettimeofday () in Unix.sleepf 1.; '
            'Printf.printf "%.6f %.6f\n" t (Unix.gettimeofday ());;'
        )
        batches.append([cell(probe, 'inspect', suffix=str(i)) for i in range(2)])
        batches.append([cell('x + 2;;')])
        batches.append([cell(action='stack')])
        batches.append([cell(action='pop')])
        batches.append([cell('run "sleep" ["5"];;', timeout=1)])
        batches.append([cell('x;;')])

        app = web.Application()
        app.router.add_get('/v1/responses', respond)
        runner = web.AppRunner(app)
        await runner.setup()
        self.addAsyncCleanup(runner.cleanup)
        host = gateway()
        await web.TCPSite(runner, host, 0).start()
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, {
            'FREEHANDS_METER_TOKEN': token, 'FREEHANDS_SELF_CONTINUATION': '0',
            'OPENAI_BASE_URL': f'http://{host}:{runner.addresses[0][1]}/v1',
        }):
            agent = RustAgent(logs_dir=Path(tmp), environment_logs_dir=Path('/tmp/logs'),
                              logger=Mock(), model_name='openai/gpt-6.3-astra')
            await agent.setup(self)
            # The independent code_mode check also probes the login environment.
            self.assertEqual((await self.exec('cat "$HOME/count"')).stdout, 'login\n')
            await self.exec('rm "$HOME/count"')
            context = SimpleNamespace()
            try:
                await agent.run('Exercise the notebook', self, context)
            except Exception:
                print((await self.exec('cat /tmp/logs/worker.log')).stdout)
                raise
        self.assertEqual(context.metadata['tool_calls'], 8)
        summary = json.dumps(requests[0])
        self.assertIn('.git in cwd or ancestors: absent', summary)
        self.assertNotIn('profile-chatter', summary)
        self.assertRegex(summary, r'On PATH: [^\\]*cargo')
        outputs = [x['output'] for x in requests[-1]['input'] if x.get('type') == 'function_call_output']
        self.assertIn('new notebook 0', outputs[0])
        intervals = [list(map(float, out.splitlines()[0].split())) for out in outputs[1:3]]
        self.assertLess(max(a for a, _ in intervals), min(b for _, b in intervals))
        self.assertIn('42', outputs[3])
        self.assertIn('2 cells', outputs[4])
        self.assertIn('Removed', outputs[5])
        self.assertIn('124', outputs[6])
        self.assertIn('Unbound value', outputs[7])
        self.assertEqual((await self.exec('cat "$HOME/count"')).stdout, 'login\n')
