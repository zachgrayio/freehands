"""Coordinate single-turn Freehands exec processes without changing their prompts."""

import asyncio
import json
from contextlib import asynccontextmanager


@asynccontextmanager
async def synchronized(command, *, events=None, **options):
    """Enter after workspace registration; release the session on context exit."""
    proc = await asyncio.create_subprocess_exec(
        *command,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        limit=8 << 20,
        **options,
    )
    failed = False

    async def record():
        line = await proc.stdout.readline()
        if not line:
            raise RuntimeError('Freehands exec closed before sending a record; check stderr')
        if events is not None:
            events.write(line)
            events.flush()
        return json.loads(line)

    async def submit(prompt):
        nonlocal failed
        proc.stdin.write((json.dumps(prompt) + '\n').encode())
        await proc.stdin.drain()
        result = await record()
        failed = result == {'failed': True}
        if not failed and not isinstance(result.get('answer'), str):
            raise RuntimeError('Invalid Freehands exec result')
        return result

    try:
        if await record() != {'ready': True}:
            raise RuntimeError('Expected Freehands exec readiness')
        yield submit
    finally:
        proc.stdin.close()
        try:
            status = await asyncio.wait_for(proc.wait(), 15)
        except TimeoutError:
            proc.kill()
            await proc.wait()
            raise
    if status != (1 if failed else 0):
        raise RuntimeError(f'Unexpected Freehands exec exit status {status}')
