"""Install the pilot's Linux x64 Codex distribution without npm in task images."""

import os
from pathlib import Path

from harbor.agents.installed.codex import Codex

FILES = {
    'bin/codex': 'fd1a66f8a2b9da897fab5da8918ed8fa34c821e16ab15c1ecf3dc82dce89d3f4',
    'bin/codex-code-mode-host': '306aa18f40b8c03bf9198300eba0bc9f19c59db4303c68a469dfe4fcf4541f31',
    'codex-path/rg': 'a60f4ad2206cb0234c077d9789231fd8a0f9895ff2e2dbbb3d2c944dc14b2613',
}


class PinnedCodex(Codex):
    async def install(self, environment):
        root = Path(os.environ['PILOT_CODEX'])
        for src in FILES:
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
