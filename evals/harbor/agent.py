"""Harbor 0.28 adapter: install and invoke the unmodified production CLI."""

import json
import os
import shlex
import tarfile
import tempfile
from pathlib import Path
from uuid import uuid4

from harbor.agents.base import AgentCapabilities, BaseAgent

from ..distribution import distribution_files, installed_binary, providers


class RustAgent(BaseAgent):
    SUPPORTS_ATIF = False
    capabilities = AgentCapabilities(reasoning_effort=True)

    def __init__(
        self, *args, memory_mode='self', tool='ocaml', reasoning_effort='medium',
        max_turns=1000, max_parallel_reads=None, compaction_threshold=None,
        context_window=None, **kwargs,
    ):
        super().__init__(*args, **kwargs)
        if memory_mode not in ('self', 'api'):
            raise ValueError('Unexpected memory mode')
        self.bin_dir = f'/opt/freehands-{uuid4().hex}'
        self.binary = f'{self.bin_dir}/freehands'
        self.tool = tool
        self.mode = memory_mode
        self.effort = reasoning_effort
        self.max_turns = int(max_turns)
        self.threshold = None if compaction_threshold is None else int(compaction_threshold)
        if self.threshold is not None and (self.threshold < 1 or self.mode != 'self'):
            raise ValueError('compaction_threshold requires self mode and a positive token count')
        self.context_window = None if context_window is None else int(context_window)
        if self.context_window is not None and self.context_window < 1:
            raise ValueError('context_window requires a positive token count')
        self.reads = max_parallel_reads if max_parallel_reads is not None else os.getenv('FREEHANDS_PARALLEL_READS')
        if self.max_turns < 1 or (self.reads is not None and int(self.reads) < 1):
            raise ValueError('Expected positive step and read limits')

    @staticmethod
    def name():
        return 'freehands'

    def version(self):
        return '0.1.0'

    async def setup(self, environment):
        files = distribution_files(installed_binary(), self.tool)
        commands = [f'install -d -m755 {self.bin_dir}/code_modes']
        for name, path in files.items():
            tmp = f'/tmp/freehands-{uuid4().hex}'
            if path.is_dir():
                # Transfer each validated header or license tree in one upload.
                with tempfile.TemporaryDirectory() as folder:
                    archive = Path(folder) / 'headers.tar'
                    with tarfile.open(archive, 'w') as tar:
                        tar.add(path, arcname=name)
                    await environment.upload_file(archive, tmp)
                commands.append(f'tar xf {tmp} -C {self.bin_dir} && rm {tmp}')
                continue
            await environment.upload_file(path, tmp)
            mode = '644' if name.endswith('.toml') else '755'
            commands.append(f'install -m{mode} {tmp} {self.bin_dir}/{name} && rm {tmp}')
        result = await environment.exec(' && '.join(commands), user='root')
        if result.return_code:
            raise RuntimeError('Cannot install Freehands distribution')
        version = await environment.exec(f'{self.binary} --version')
        if version.return_code or (version.stdout or '').split()[-1:] != [self.version()]:
            raise RuntimeError('Freehands version mismatch or incompatible task image')
        # Check as the task user, with the same isolated home as exec, before metered work.
        for provider in providers(self.tool):
            check = await environment.exec(shlex.join([
                self.binary, '--home', str(self.environment_logs_dir / 'rust'),
                'code_mode', 'check', provider,
            ]))
            if check.return_code:
                raise RuntimeError(f'Cannot start Freehands provider: {provider}')

    async def run(self, instruction, environment, context):
        # Fail closed: never fall back to a host credential or a task image's .env.
        token = os.environ.get('FREEHANDS_METER_TOKEN')
        base = os.environ.get('OPENAI_BASE_URL')
        if not token or not base or not self.model_name:
            raise ValueError('Expected a scoped meter token, API base URL and model')
        env = {'OPENAI_API_KEY': token, 'OPENAI_BASE_URL': base}
        if 'FREEHANDS_SELF_CONTINUATION' in os.environ:
            env['FREEHANDS_SELF_CONTINUATION'] = os.environ['FREEHANDS_SELF_CONTINUATION']
        args = [
            self.binary, 'exec', '--json', '--auth', 'api', '--home', str(self.environment_logs_dir / 'rust'),
            '--memory', self.mode, '--tool', self.tool, '--model', self.model_name.removeprefix('openai/'),
            '--effort', self.effort, '--max-turns', str(self.max_turns),
        ]
        if self.reads is not None:
            args += ['--parallel-reads', str(int(self.reads))]
        if self.threshold is not None:
            args += ['--compaction-threshold', str(self.threshold)]
        if self.context_window is not None:
            args += ['--context-window', str(self.context_window)]
        if base.startswith('http://'):
            args.append('--allow-private-http')
        # Like codex exec, read the original prompt on stdin, never as shell syntax.
        prompt = f'/tmp/freehands-instruction-{uuid4().hex}.txt'
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'instruction.txt'
            path.write_text(instruction, encoding='utf-8')
            path.chmod(0o644)
            await environment.upload_file(path, prompt)
        log = shlex.quote(str(self.environment_logs_dir / 'worker.log'))
        try:
            result = await environment.exec(
                f'{shlex.join(args)} -- - <{prompt} 2>{log}', env=env
            )
        finally:
            await environment.exec(f'rm -f {prompt}')
        if result.return_code:
            raise RuntimeError(f'freehands exec exited {result.return_code}; see agent/worker.log')
        report = json.loads(result.stdout)
        if report['tool'] != self.tool:
            raise ValueError('Unexpected Freehands tool')
        usage = report['usage']
        context.n_input_tokens = usage['input']
        context.n_cache_tokens = usage['cached']
        context.n_output_tokens = usage['output']
        context.cost_usd = usage['cost']
        context.metadata = {
            'harness': 'rust', 'tool': report['tool'], 'session_id': report['session_id'],
            'turns': usage['calls'], 'tool_calls': report['tool_calls'],
            'transcript_edits': report['transcript_edits'],
        }
