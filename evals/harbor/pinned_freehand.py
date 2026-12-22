"""Run the released Python Freehand Harbor adapter behind the pilot meter."""

import os
import shlex
from uuid import uuid4

import freehand
from freehand.integrations import harbor as upstream
from harbor.agents.base import AgentCapabilities

from .dabstep import DABstepData

VERSION = '0.1.6'
if freehand.__version__ != VERSION:
    raise RuntimeError(f'Install freehand-ai=={VERSION} for the Python control')


class _MeteredEnvironment:
    """Upstream passes only FREEHAND_SESSION to the runtime, not host env vars."""

    def __init__(self, environment):
        self.environment = environment

    def __getattr__(self, name):
        return getattr(self.environment, name)

    async def exec(self, cmd, *args, **kwargs):
        env = kwargs.get('env')
        if env and 'FREEHAND_SESSION' in env:
            kwargs['env'] = {**env, 'FREEHANDS_METER_TOKEN': os.environ['FREEHANDS_METER_TOKEN']}
        return await self.environment.exec(cmd, *args, **kwargs)


class PinnedFreehand(upstream.FreehandAgent):
    capabilities = AgentCapabilities(reasoning_effort=True)

    async def setup(self, environment):
        await super().setup(environment)
        self.session_parent = self.root
        result = await environment.exec('pwd')
        cwd = (result.stdout or '').strip()
        if result.return_code or not cwd.startswith('/') or '\n' in cwd:
            raise RuntimeError('Cannot determine task working directory')
        self.overrides.update(workdir=cwd, api_base=os.environ['OPENAI_BASE_URL'],
                              api_key_env='FREEHANDS_METER_TOKEN')
        # The released adapter hardcodes /app in its environment note. Each
        # pilot trial runs in a dedicated Harbor process with one task image.
        upstream.ENV_NOTE = upstream.ENV_NOTE.replace('/app', cwd.replace('{', '{{').replace('}', '}}'))

    async def run(self, instruction, environment, context):
        # A new session per checkpoint, even when the workspace is reused.
        self.root = f'{self.session_parent}/step-{uuid4().hex}'
        result = await environment.exec('mkdir -p ' + shlex.quote(self.root))
        if result.return_code:
            raise RuntimeError('Cannot create Python Freehand session')
        await super().run(instruction, _MeteredEnvironment(environment), context)
        if (context.metadata or {}).get('status') != 'done':
            raise RuntimeError('Python Freehand did not finish; check the harness log')


class DABstepFreehand(DABstepData, PinnedFreehand):
    pass
