"""Install the pinned Linux x64 Codex distribution without npm in task images."""

import os
from pathlib import Path

from harbor.agents.installed.codex import Codex

from ..distribution import CODEX_FILES


class PinnedCodex(Codex):
    async def install(self, environment):
        root = Path(os.environ['PILOT_CODEX'])
        for src in CODEX_FILES:
            name = Path(src).name
            temp = f'/tmp/pilot-{name}'
            await environment.upload_file(root / src, temp)
            res = await environment.exec(
                f'install -m755 {temp} /usr/local/bin/{name} && rm {temp}', user='root'
            )
            if res.return_code:
                raise RuntimeError(f'Cannot install {name}')
        version = await environment.exec('codex --version')
        if (version.stdout or '').split()[-1:] != ['0.178.0']:
            raise RuntimeError('Codex version mismatch')
