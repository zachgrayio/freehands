"""Container entrypoint. No provider credentials or later Git revisions here."""

import asyncio
import hashlib
import os
import shutil
import subprocess
import sys
from pathlib import Path


async def pump(source, target):
    try:
        while block := await source.read(65536):
            target.write(block)
            await target.drain()
    finally:
        target.close()


async def relay(port, reader, writer):
    upstream, downstream = await asyncio.open_unix_connection(f'/links/{port}')
    await asyncio.gather(pump(reader, downstream), pump(upstream, writer), return_exceptions=True)


async def serve(count):
    servers = []
    for port in range(8111, 8111 + count):
        servers.append(
            await asyncio.start_server(lambda r, w, p=port: relay(p, r, w), '127.0.0.1', port)
        )
    print('ready', flush=True)
    await asyncio.gather(*(s.serve_forever() for s in servers))


def run(*cmd):
    subprocess.run(cmd, check=True)


def prepare(scenario):
    if scenario == 'cooper':
        if os.environ.get('PB_NODE') == '1':
            run('cp', '-r', '/workspace/node_modules_cache', 'node_modules')
        return
    if scenario == 'streams':
        # Normally provided by hatch-vcs.
        version = Path('src/urllib3/_version.py')
        if not version.exists():
            version.write_text('__version__ = "2.5.0"\n')
        return

    home = Path(os.environ['CARGO_HOME'])
    home.mkdir()
    (home / 'registry').symlink_to('/registry')
    if scenario != 'dlss':
        return
    # The baseline manifest already includes this path dependency, its lockfile does not.
    lock = Path('Cargo.lock')
    original = '5aecee43d93ffd8b8a7f7594aa5c7f32f14f65a3dda193226198f8f83f03ee2f'
    if hashlib.sha256(lock.read_bytes()).hexdigest() == original:
        before = ' "dlss_wgpu",\n "tracing",\n "uuid",'
        after = ' "dlss_wgpu",\n "solarik-streamline-wgpu",\n "tracing",\n "uuid",'
        lock.write_text(lock.read_text().replace(before, after))


def grade(scenario):
    if scenario == 'middleware':
        shutil.copyfile('/middleware_checks.rs', 'tests/peerbench.rs')
        run('cargo', 'check', '--offline', '--no-default-features')
        result = subprocess.run(
            [
                'cargo',
                'test',
                '--offline',
                '--no-default-features',
                '--features',
                'cookies,gzip,blocking',
                '--test',
                'peerbench',
                '--',
                '--test-threads=1',
            ],
            check=False,
            stdout=subprocess.PIPE,
            text=True,
            timeout=600,
        )
        print(result.stdout)
        if result.returncode:
            raise SystemExit(result.returncode)
        if 'test result: ok. 4 passed;' not in result.stdout:
            raise SystemExit('Expected all four middleware checks to run')
    else:
        verifier = '/verify_streams.py' if scenario == 'streams' else '/verify_solarik.py'
        os.execv(sys.executable, [sys.executable, '-I', verifier])


if __name__ == '__main__':
    mode, scenario, *test = sys.argv[1:]
    Path('/tmp/peerbench-work').mkdir()
    os.chdir('/tmp/peerbench-work')
    run('tar', 'xf', '/source.tar', '--touch')
    prepare(scenario)
    if mode == 'grade':
        grade(scenario)
        sys.exit(0)
    run('git', 'init', '-q')
    run('git', 'add', '.')
    run(
        'git',
        '-c',
        'user.name=fixture',
        '-c',
        'user.email=fixture@localhost',
        'commit',
        '-qm',
        'PeerBench baseline',
    )
    run(*test)
    asyncio.run(serve(int(mode)))
