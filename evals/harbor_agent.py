"""Harbor 0.28 interface only. The Rust process owns all model calls and memory."""

import asyncio
import hashlib
import json
import os
import shlex
import tempfile
import time
from pathlib import Path
from uuid import UUID

from harbor.agents.base import AgentCapabilities, BaseAgent

ROOT = Path(__file__).resolve().parents[1]
REMOTE = '/tmp/.assistant1'
TRANSCRIPT = REMOTE + '/transcript.json'


def _digest(path):
    digest = hashlib.sha256()
    with path.open('rb') as source:
        while chunk := source.read(128 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


class RustAgent(BaseAgent):
    SUPPORTS_ATIF = False
    capabilities = AgentCapabilities(reasoning_effort=True)

    def __init__(
        self,
        *args,
        memory_mode='self',
        reasoning_effort='medium',
        max_turns=1000,
        max_parallel_reads=None,
        compaction_threshold=None,
        **kwargs,
    ):
        super().__init__(*args, **kwargs)
        self.cwd = None
        self.mode = memory_mode
        self.effort = reasoning_effort
        self.max_turns = int(max_turns)
        self.threshold = None if compaction_threshold is None else int(compaction_threshold)
        if self.threshold is not None and (self.threshold < 1 or self.mode != 'self'):
            raise ValueError('compaction_threshold requires self mode and a positive token count')
        self.sync_seconds = self.edits = self.tools = 0
        self.digest = None
        if max_parallel_reads is None:
            max_parallel_reads = os.environ.get('FREEHAND_PARALLEL_READS', '1')
        self.max_parallel_reads = int(max_parallel_reads)
        if self.max_parallel_reads < 1:
            raise ValueError('max_parallel_reads must be positive')
        self.sync_lock = asyncio.Lock()

    @staticmethod
    def name():
        return 'freehand-rust'

    def version(self):
        return '0.1.0'

    async def setup(self, environment):
        # Use the task image's native working directory, just like installed agents.
        result = await environment.exec('pwd')
        cwd = (result.stdout or '').rstrip('\n')
        if result.return_code or not cwd.startswith('/') or '\n' in cwd:
            raise RuntimeError('Cannot determine benchmark working directory')
        self.cwd = cwd

    async def bash(self, env, folder, req):
        start = time.monotonic()
        local = folder / 'transcript.json'
        if self.mode == 'self':
            async with self.sync_lock:
                digest = await asyncio.to_thread(_digest, local)
                if digest != self.digest:
                    await env.upload_file(local, TRANSCRIPT)
                    self.digest = digest
        self.tools += 1
        before = time.monotonic()
        # Docker passes the command as an argv string. Never truncate or rewrite it.
        if '\x00' in req['command']:
            code, text = (
                2,
                'Command not executed: embedded NUL byte. Use an escaped representation instead.',
            )
        else:
            try:
                result = await env.exec(
                    f'FREEHAND_SESSION={REMOTE} ASSISTANT_SESSION={REMOTE} bash -lc '
                    + shlex.quote(req['command']),
                    cwd=self.cwd,
                    timeout_sec=req['timeout'],
                )
                code = int(result.return_code)
                text = (result.stdout or '') + (result.stderr or '')
            except TimeoutError:
                code, text = 124, 'Command timed out'
        after = time.monotonic()
        output = folder / 'outputs' / Path(req['output']).name
        output.write_text(text)
        if len(text) > 40000:
            remote = f'{REMOTE}/outputs/{output.name}'
            await env.upload_file(output, remote)
            text = text[:20000] + f'\n[truncated; full output: {remote}]\n' + text[-20000:]
        if self.mode == 'self':
            async with self.sync_lock:
                # Only pull regular, changed files into a staging directory. Never
                # follow a task-controlled link or execute the command on the host.
                probe = await env.exec(
                    f'test -f {TRANSCRIPT} && test ! -L {TRANSCRIPT} && sha256sum {TRANSCRIPT}'
                )
                digest = (probe.stdout or '').split()
                if digest and digest[0] != self.digest:
                    with tempfile.TemporaryDirectory(dir=folder) as temp:
                        staged = Path(temp) / 'transcript.json'
                        await env.download_file(TRANSCRIPT, staged)
                        if staged.is_symlink() or not staged.is_file():
                            raise ValueError('Invalid transcript file')
                        self.digest = await asyncio.to_thread(_digest, staged)
                        staged.replace(local)
                        self.edits += 1
        self.sync_seconds += before - start + (time.monotonic() - after)
        return {'code': code, 'text': f'{text}\n[exit {code}]'}

    async def run(self, instruction, environment, context):
        home = self.logs_dir.resolve() / 'rust'
        user = (await environment.exec('id -un || id -u')).stdout.strip()
        await environment.exec(f'mkdir -p {REMOTE}/outputs && chmod 777 {REMOTE} {REMOTE}/outputs')
        init = {
            'home': str(home),
            'cwd': self.cwd,
            'instruction': instruction,
            'memory_mode': self.mode,
            'model': self.model_name,
            'effort': self.effort,
            'max_turns': self.max_turns,
            'max_parallel_reads': self.max_parallel_reads,
            'context': f'<context>\n<environment>\ncwd: {self.cwd} (benchmark container; user={user})\nshell: bash (bash -lc)\n</environment>\n</context>',
        }
        if self.threshold is not None:
            init['compaction_threshold'] = self.threshold
        with (self.logs_dir / 'worker.log').open('wb') as log:
            proc = await asyncio.create_subprocess_exec(
                os.environ['FREEHAND_WORKER'],
                cwd=ROOT,
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
                stderr=log,
                limit=4 * 1024 * 1024,
            )
            try:
                await self._serve(proc, environment, home, init, context)
            finally:
                if proc.returncode is None:
                    proc.kill()
                    await proc.wait()

    async def _serve(self, proc, environment, home, init, context):
        write_lock = asyncio.Lock()

        async def send(frame):
            async with write_lock:
                proc.stdin.write((json.dumps(frame) + '\n').encode())
                await proc.stdin.drain()

        async def execute(folder, req):
            reply = await self.bash(environment, folder, req)
            await send(dict(id=req['id'], **reply))

        await send(init)
        folder = None
        # Propagate task failures and cancel outstanding requests on bridge loss.
        async with asyncio.TaskGroup() as tasks:
            while raw := await proc.stdout.readline():
                req = json.loads(raw)
                if req['op'] == 'ready':
                    folder = home / 'sessions' / str(UUID(req['session_id']))
                elif req['op'] == 'bash' and folder:
                    tasks.create_task(execute(folder, req))
                elif req['op'] == 'done':
                    m = req['usage']
                    break
                else:
                    raise ValueError('Unexpected worker operation')
            else:
                raise RuntimeError('Rust worker stopped; see agent/worker.log')
        context.n_input_tokens = m['input']
        context.n_cache_tokens = m['cached']
        context.n_output_tokens = m['output']
        context.cost_usd = None if m.get('cost_unknown') else m['cost']
        context.metadata = dict(harness='rust', turns=m['calls'], tool_calls=self.tools,
            transcript_edits=self.edits, sync_ms_total=round(1000 * self.sync_seconds, 2))
        if await proc.wait():
            raise RuntimeError('Rust worker failed at shutdown')
