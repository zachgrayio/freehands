"""Pinned Harbor DABstep split. Keep the registry tasks and verifier unmodified."""

import hashlib
import json
import subprocess
import warnings

from harbor.models.task.task import Task

from .agent import RustAgent
from .pinned_codex import PinnedCodex

DATASET = 'adyen/dabstep@sha256:0edf62c0bdf7003b1d1f934f1547df1c051877e076d5b6f6a2d99caf8b6432b3'
# One pin for all 450 Harbor 0.28 task checksums, keyed by the original numeric IDs.
INDEX_SHA256 = '5d177bef8cb6240f05194b09a78c47b802b44c6cdc6c72d6794612a0ec70fa51'
# adyen/DABstep data/context at 736314b6cd44807404d65311e59a650c5b78e868.
DATA_SHA256 = '0a1a814c17e35d8b64c7e6e371a286918070e050254717e8e128060b2bec22c5'


def validate(index):
    if hashlib.sha256(json.dumps(index, sort_keys=True).encode()).hexdigest() != INDEX_SHA256:
        raise ValueError('Missing or modified DABstep tasks; fetch the pinned dataset into a new directory')


def prepare(root, only, *, fetch, harbor):
    if fetch:
        root.mkdir(parents=True, exist_ok=False)
        subprocess.run([harbor, 'datasets', 'download', DATASET, '-o', root], check=True)
    index = {}
    with warnings.catch_warnings():
        warnings.filterwarnings('ignore', 'Task.checksum', DeprecationWarning)
        for folder in (root / 'dabstep').iterdir():
            task = Task(folder)
            if task.name != f'adyen/{folder.name}':
                raise ValueError(f'Unexpected DABstep task: {task.name}')
            index[folder.name] = dict(checksum=task.checksum, difficulty=task.config.metadata['difficulty'])
    validate(index)
    if only and not set(only) <= index.keys():
        raise SystemExit('Unknown DABstep task ID')
    return dict(dataset=DATASET, dabstep=index, selected=sorted(set(only or index), key=int))


class DABstepData:
    async def setup(self, environment):
        # The stock Dockerfile fetches from a mutable URL with curl -sL (no --fail).
        result = await environment.exec('cd /app/data && export LC_ALL=C && sha256sum * | sha256sum')
        if result.return_code or (result.stdout or '').split()[:1] != [DATA_SHA256]:
            raise RuntimeError('DABstep input files missing or changed; check the Docker build')
        await super().setup(environment)


class DABstepAgent(DABstepData, RustAgent):
    pass


class DABstepCodex(DABstepData, PinnedCodex):
    pass
