"""Keep the OCaml runtime and all its subprocesses inside a Harbor task."""

import json
import os
import shlex
import subprocess
from pathlib import Path
from uuid import uuid4


def cargo_worker(profile='debug'):
    if worker := os.getenv('FREEHANDS_WORKER'):
        return Path(worker)
    root = Path(__file__).resolve().parents[1]
    target = Path(os.getenv('CARGO_TARGET_DIR', root / 'target'))
    host = subprocess.check_output(['rustc', '--print', 'host-tuple'], cwd=root, text=True).strip()
    return target / host / profile / 'examples/harbor'


def binaries(worker: Path):
    # Cargo places the host worker and container companion in examples/.
    return (worker.parent.parent / 'freehands', worker.with_name('harbor_notebook'))


class Notebook:
    def __init__(self, session):
        self.session = session
        self.directory = f'{session}/notebook-{uuid4().hex}'
        self.client = f'{self.directory}/harbor_notebook submit'

    async def start(self, env, worker, cwd):
        root = self.directory
        result = await env.exec(f'mkdir -m700 {root}')
        if result.return_code:
            raise RuntimeError('Cannot create notebook directory')
        for binary in binaries(worker):
            await env.upload_file(binary, f'{root}/{binary.name}')
        # Docker copies as root. Only installation needs elevated permissions.
        result = await env.exec(f'chmod 755 {root}/freehands {root}/harbor_notebook', user='root')
        if result.return_code:
            raise RuntimeError('Cannot install notebook binaries')
        # Check the actual embedded runtime before the first model call. Start
        # a fresh Local runner for this checkpoint, as the native task user.
        result = await env.exec(
            f"""set -eo pipefail
export FREEHANDS_SESSION={self.session}
ready=$({root}/freehands --internal-ocaml </dev/null | od -An -tu1)
test "$ready" -eq 2
{root}/harbor_notebook serve </dev/null >{root}/server.log 2>&1 &
for i in {{1..100}}; do
    test -S {root}/notebook.sock && exit 0
    kill -0 $!
    sleep .05
done
exit 1""",
            cwd=cwd,
            timeout_sec=15,
        )
        if result.return_code:
            raise RuntimeError(f'Cannot start embedded notebook: {result.stderr}')

    async def submit(self, env, req):
        # Neither the executable nor the shell command comes from the model.
        # Only JSON travels over stdin; the notebook decodes one typed cell.
        data = json.dumps({'cell': req['cell'], 'output': req['output']}, ensure_ascii=False)
        result = await env.exec(
            f'printf %s {shlex.quote(data)} | {self.client}',
            timeout_sec=req['timeout'] + 6,
        )
        if result.return_code:
            raise RuntimeError(f'Notebook bridge stopped: {result.stderr}')
        reply = json.loads(result.stdout)
        if not isinstance(reply['text'], str) or not isinstance(reply['code'], int):
            raise TypeError('Invalid notebook reply')
        return {
            'text': reply['text'],
            'code': reply['code'],
            'reset': reply['reset'] is True,
        }

    async def stop(self, env):
        # EOF shuts down the Local runner and its child before verification.
        result = await env.exec(
            f'{self.client} </dev/null && rm -rf {self.directory}', timeout_sec=10
        )
        if result.return_code:
            raise RuntimeError('Cannot stop notebook')
