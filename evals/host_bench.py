# /// script
# requires-python = ">=3.10"
# dependencies = ["websockets==12.0"]
# ///
"""Paired Linux end-to-end host benchmarks. No accounts or external model calls."""

import argparse
import csv
import errno
import fcntl
import json
import os
from contextlib import contextmanager
from pathlib import Path
import queue
import select
import shutil
import statistics
import struct
import subprocess
import tempfile
import termios
import threading
import time
import uuid

from websockets.sync.server import serve


CELLS = {
    'bash': 'echo $((6 * 7))',
    'starlark': 'print(6 * 7)',
    'javascript': '6 * 7',
    'ocaml': '6 * 7;;',
    'sql': 'SELECT 6 * 7 AS answer;',
    'cpp': '6 * 7',
    'blood': '6 * 7',
}
FIRST = str(uuid.UUID(int=1))


def require(valid, detail):
    if not valid:
        raise ValueError(str(detail)[:500])


MCP_SERVER = '''
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    if request['method'] == 'initialize':
        result = dict(protocolVersion='2025-06-18', capabilities={'tools': {}},
                      serverInfo=dict(name='bench', version='1'))
    elif request['method'] == 'tools/list':
        result = {'tools': [dict(name=f'fixture_{i}', inputSchema=dict(type='object')) for i in range(100)]}
    else:
        raise ValueError(request['method'])
    print(json.dumps(dict(jsonrpc='2.0', id=request['id'], result=result)), flush=True)
'''


def prepare(root, workers, builds):
    for host in ('rust', 'blood'):
        shutil.copy2(builds / host, root / host)
    for file in ('code_modes', 'optional_code_modes', 'clang_resources', *('freehands_' + m for m in CELLS)):
        path = workers / file
        require(path.exists(), path)
        (root / file).symlink_to(path)
    work = root / 'work'
    work.mkdir()
    for i in range(256):
        (work / f'{i:03}.txt').write_text('normal line\n' * 1024 + f'needle-{i:03}\n')
        session = root / 'populated' / 'sessions' / str(uuid.UUID(int=i + 1))
        session.mkdir(parents=True)
        meta = dict(id=session.name, cwd=str(work), mode='self', model='gpt-5.4', effort='medium',
                    title=f'trial-{i:03}', started=1700000000, updated=1700000000000 + i,
                    calls=1, input=32, cached=0, output=16, context=48, cost=0.0)
        (session / 'session.json').write_text(json.dumps(meta))
        if not i:
            with (session / 'journal.jsonl').open('w') as stream:
                for n in range(2048):
                    msg = dict(ts=1700000000 + n, role=('user', 'assistant')[n % 2],
                               text=f'row-{n:04} ' + 'word ' * 48)
                    print(json.dumps(msg), file=stream)
    subprocess.run(['git', 'init', '-q'], cwd=work, check=True)
    subprocess.run(['git', 'add', '.'], cwd=work, check=True)
    subprocess.run(['git', '-c', 'user.email=local@example.org', '-c', 'user.name=Bench',
                    'commit', '-qm', 'fixture'], cwd=work, check=True)
    return work


def exchange(ws, results):
    """Read every tool result before answering. Never treat an early exit as fast."""
    try:
        request = json.loads(ws.recv())
        name = request['tools'][0]['name']
        task = request['input'][-1]['content'][0]['text']
        count = int(task.split(':')[1])
        for i in range(count + 1):
            if i:
                items = [v for v in request['input'] if v.get('call_id') == f'c{i-1}' and
                         v['type'] == 'function_call_output']
                require(len(items) == 1 and '42' in items[0]['output'], request['input'][-2:])
            if i == count:
                answer = 'complete' + ('!' * 65536 if task.startswith('large:') else '')
                item = dict(type='message', role='assistant', id='msg',
                            content=[dict(type='output_text', text=answer)])
            else:
                code = CELLS[name]
                args = (dict(command=code) if name == 'bash' and not task.startswith('peer-')
                        else dict(action='eval', code=code))
                if task.startswith(('snapshot:', 'undo:')):
                    require(name == 'bash', name)
                    args = dict(action='eval', description='Modify a tracked file and add a second file',
                                code='echo 42 > new.txt; echo changed > 255.txt; cat new.txt',
                                editing=['255.txt', 'new.txt'])
                item = dict(type='function_call', name=name, call_id=f'c{i}', arguments=json.dumps(args))
            response = dict(id=f'r{i}', output=[item], usage=dict(input_tokens=64, output_tokens=16,
                                                                  input_tokens_details=dict(cached_tokens=0)))
            if i == count:
                results.put((name, task))
            ws.send(json.dumps(dict(type='response.completed', response=response)))
            if i != count:
                request = json.loads(ws.recv())
    except Exception as exc:
        results.put(exc)
        raise


def idle_metrics(group, master):
    """Two seconds of quiescent PTY, not a readiness delay or a test timeout."""
    def cpu_us():
        return int(dict(line.split() for line in (group / 'cpu.stat').read_text().splitlines())['usage_usec'])

    start = time.monotonic_ns()
    previous = cpu_us()
    output = 0
    while (remaining := 2_000_000_000 - (time.monotonic_ns() - start)) > 0:
        if select.select([master], [], [], remaining / 1e9)[0]:
            data = os.read(master, 8192)
            require(data, 'terminal closed during idle measurement')
            output += len(data)
    cpu_ms = (cpu_us() - previous) / 1000
    interval_ms = (time.monotonic_ns() - start) / 1e6
    return dict(idle_ms=interval_ms, idle_cpu_ms=cpu_ms, idle_output_bytes=output,
                idle_bytes=int((group / 'memory.current').read_text()))


def terminal(master, task, start, group, metrics):
    buf = bytearray()
    script = [(b'\033[?u\033[c', b'\033[?1;2c'), (b'Trust this folder', b'n')]
    # A slow startup can draw a trust banner before the composer is live.
    # Wait for both, not just the first text fragment of a partial frame.
    script.append((b'Untrusted folder', b''))
    ready = '↑ Send'.encode()
    if task == b'undo':
        script.extend([(ready, b'undo:1\r'), (b'Worked for', b'/undo\r'),
                       (b'Undo these changes?', b'\033[B\r'), (b'Undone:', b'/quit\r')])
    else:
        script.append((ready, b'/quit\r'))
    for marker, answer in script:
        while marker not in buf:
            block = os.read(master, 8192)
            require(block, buf[-250:])
            buf.extend(block)
        del buf[:buf.index(marker) + len(marker)]
        if marker == ready:
            metrics['ready_ms'] = (time.perf_counter_ns() - start) / 1e6
            if task == b'idle':
                metrics.update(idle_metrics(group, master))
        if answer:
            os.write(master, answer)
    return b'ready'


def delegate():
    # Run under systemd-run --user -p Delegate=yes. Keep the fixture server,
    # Git setup and Python allocator outside the measured subtree.
    path = Path('/proc/self/cgroup').read_text().strip().split('::', 1)[1]
    group = Path('/sys/fs/cgroup' + path)
    require((group / 'cgroup.procs').read_text().split() == [str(os.getpid())],
            'Run in a dedicated delegated systemd unit, not an interactive shell')
    driver = group / 'controller'
    driver.mkdir()
    (driver / 'cgroup.procs').write_text(str(os.getpid()))
    (group / 'cgroup.subtree_control').write_text('+memory')
    return group


@contextmanager
def trial_group(parent):
    group = parent / 'trial'
    group.mkdir()
    try:
        yield group
    finally:
        if 'populated 1' in (group / 'cgroup.events').read_text():
            (group / 'cgroup.kill').write_text('1')
        group.rmdir()


def finish(group):
    # wait4 alone misses detached/reparented children. Wait for the whole
    # group before reading CPU. No periodic polling or memory sampling.
    with (group / 'cgroup.events').open() as events:
        changed = select.poll()
        changed.register(events, select.POLLPRI)
        while 'populated 1' in events.read():
            changed.poll()
            events.seek(0)
    usage = dict(line.split() for line in (group / 'cpu.stat').read_text().splitlines())
    return dict(cpu_ms=int(usage['usage_usec']) / 1000,
                user_ms=int(usage['user_usec']) / 1000, system_ms=int(usage['system_usec']) / 1000,
                peak_bytes=int((group / 'memory.peak').read_text()))


def measure(parent, binary, args, env, data):
    with trial_group(parent) as group, tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        # Move before exec: even a very short-lived helper is accounted for.
        argv = ['/bin/sh', '-ec', 'echo 0 > "$1"; shift; exec "$@"', 'bench', str(group / 'cgroup.procs')]
        reader = writer = slave = None
        if 'tui' in args:
            reader, slave = os.openpty()
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 30, 100, 0, 0))
            argv += ['/usr/bin/setsid', '--ctty']
            fds = (slave, slave, slave)
        elif 'acp' in args:
            inp, writer = os.pipe()
            reader, stdout = os.pipe()
            fds = (inp, stdout, err.fileno())
        else:
            fds = (os.open(os.devnull, os.O_RDONLY), out.fileno(), err.fileno())
        actions = [(os.POSIX_SPAWN_DUP2, fd, n) for n, fd in enumerate(fds)]
        argv += [str(binary), *args]
        metrics = dict(ready_ms=None, idle_ms=None, idle_cpu_ms=None, idle_output_bytes=None, idle_bytes=None)
        start = time.perf_counter_ns()
        pid = os.posix_spawn(argv[0], argv, env, file_actions=actions)
        os.close(fds[0])
        raw = None
        try:
            if writer is not None:
                os.close(stdout)
                with os.fdopen(reader, 'rb', closefd=False) as pipe:
                    replies = []
                    for message in data.splitlines():
                        os.write(writer, message + b'\n')
                        while True:
                            line = pipe.readline()
                            require(line, 'ACP closed before replying')
                            reply = json.loads(line)
                            replies.append(line)
                            if 'id' in reply:
                                require(reply['id'] == json.loads(message)['id'] and 'result' in reply, reply)
                                break
                    raw = b''.join(replies)
            elif slave is not None:
                raw = terminal(reader, data, start, group, metrics)
        finally:
            if writer is not None:
                os.close(writer)
            if slave is not None:
                # Drain exit output, including terminal mode restoration.
                try:
                    while os.read(reader, 8192):
                        pass
                except OSError as exc:
                    if exc.errno != errno.EIO:  # EIO on PTY slave close
                        raise
            if reader is not None:
                os.close(reader)
            _, status = os.waitpid(pid, 0)
        wall = time.perf_counter_ns() - start
        stats = finish(group)
        out.seek(0)
        err.seek(0)
        if status:
            raise RuntimeError((argv, status, err.read(1024), out.read(1024)))
        return (out.read() if raw is None else raw), dict(wall_ms=wall / 1e6, **stats, **metrics)


def cases(controls=False):
    yield 'empty-list', ['sessions', 'list', '--all'], b'', b'No sessions yet.'
    yield 'list-256', ['sessions', 'list', '--all', '--limit', '256'], b'', b'trial-255'
    for fmt in ('md', 'html'):
        yield 'export-' + fmt, ['sessions', 'export', FIRST] + (['--html'] if fmt == 'html' else []), b'', b'row-2047'
    yield 'mcp-100', ['mcp', 'tools', 'bench'], b'', b'fixture_99'
    yield 'discovery', ['code_mode', 'list'], b'', b'starlark'
    yield 'search', ['rg', '-l', 'needle-', '.'], b'', b'255.txt'
    yield 'worktree', ['worktree', 'list'], b'', b'work'
    acp = b''.join(json.dumps(dict(jsonrpc='2.0', id=i, method=m, params=p)).encode() + b'\n'
                   for i, (m, p) in enumerate([('initialize', {'protocolVersion': 1}), ('session/list', {})], 1))
    for case in ('tui', 'idle', 'undo'):
        yield case, ['--auth', 'api', '--tool', 'bash', 'tui'], case.encode(), b'ready'
    yield 'worktree-add', ['worktree', 'add', 'trial'], b'', b'trial'
    editor = ['--auth', 'api', '--memory', 'self', '--tool', 'bash', 'acp']
    yield 'acp-list', editor, acp, b'sessions'
    load = dict(jsonrpc='2.0', id=2, method='session/load',
                params=dict(cwd=str(Path.cwd()), sessionId=FIRST, mcpServers=[]))
    yield 'acp-load', editor, b'\n'.join([acp.splitlines()[0], json.dumps(load).encode()]), b'row-2047'
    for peers in (1, 4):
        messages = acp.splitlines()[:1]
        for i in range(peers):
            params = dict(cwd=str(Path.cwd()), mcpServers=[])
            messages.append(json.dumps(dict(jsonrpc='2.0', id=i+2, method='session/new', params=params)).encode())
        yield f'acp-{peers}', editor, b'\n'.join(messages), b'sessionId'
    yield 'snapshot', ['--auth', 'api', '--memory', 'self', '--tool', 'bash', 'exec', '--peer',
                       '--json', 'snapshot:1'], b'', b'complete'
    for mode, n, task in [('bash', 0, 'text'), ('bash', 0, 'large'),
                          *((m, 1, m) for m in CELLS), ('javascript', 10, 'js-10')]:
        yield task, ['--auth', 'api', '--memory', 'self', '--model', 'gpt-5.4', '--tool', mode,
                     'exec', '--json', f'{task}:{n}'], b'', b'complete'
    if controls:
        # Keep the normal solo measurements. Compare the same payload with
        # checkpointing guaranteed on both hosts, and separately with neither.
        for mode, n, task in [*((m, 1, m) for m in CELLS), ('javascript', 10, 'js-10')]:
            for prefix, flags in [('peer-', ['--peer']), ('no-snapshot-', [])]:
                yield prefix + task, ['--auth', 'api', '--memory', 'self', '--model', 'gpt-5.4',
                                      '--tool', mode, 'exec', *flags, '--json', f'{prefix}{task}:{n}'], b'', b'complete'
        yield 'worktree-256', ['worktree', 'list'], b'', b'work'


def check(name, args, raw, marker, results):
    require(marker in raw, (name, raw[-340:]))
    if 'exec' in args:
        reply = json.loads(raw)
        count = int(args[-1].split(':')[1])
        require(reply['tool_calls'] == count and reply['usage']['calls'] == count + 1, reply)
        require(reply['answer'] == 'complete' + ('!' * 65536 if name == 'large' else ''), name)
        result = results.get_nowait()
        require(result == (args[args.index('--tool') + 1], args[-1]), result)
    elif name == 'undo':
        require(results.get_nowait() == ('bash', 'undo:1'), name)
        require(not Path('new.txt').exists() and Path('255.txt').read_text() == 'normal line\n' * 1024 + 'needle-255\n', name)
    elif name == 'worktree-add':
        dest = Path(raw.decode().strip())
        require(dest.name == 'trial' and (dest / '.git').is_file() and len(list(dest.glob('*.txt'))) == 256, raw)
    elif name == 'acp-load':
        require(raw.count(b'row-') == 2048, raw[:250])
    elif name in ('acp-1', 'acp-4'):
        replies = (json.loads(line) for line in raw.splitlines()[1:])
        opened = {reply['result']['sessionId'] for reply in replies if 'id' in reply}
        require(len(opened) == int(name[-1]), opened)
    elif name == 'list-256':
        require(raw.count(b'trial-') == 256, raw[:250])
    elif name.startswith('export-'):
        require(raw.count(b'row-') == 2048, raw[:250])
    elif name == 'search':
        require(len(set(raw.splitlines())) == 256, raw[:250])
    elif name == 'discovery':
        require(all(m.encode() in raw for m in CELLS), raw)
    elif name == 'acp-list':
        messages = [json.loads(line) for line in raw.splitlines()]
        require(any(m.get('result', {}).get('sessions') for m in messages), messages)


def run(opts, root, port, results, parent):
    builds = opts.builds.resolve()
    workers = opts.workers.resolve()
    work = prepare(root, workers, builds)
    env = dict(HOME=str(root), PATH='/usr/bin:/bin', LANG='C.UTF-8', OPENAI_API_KEY='fixture',
               OPENAI_BASE_URL=f'http://127.0.0.1:{port}/v1', TERM='xterm-256color', COLORTERM='truecolor', FREEHANDS_IMAGES='blocks')
    with opts.out.open('x', newline='') as stream:
        writer = None
        os.chdir(work)
        for name, args, data, marker in cases(opts.controls):
            if opts.only and name not in opts.only:
                continue
            if name.startswith('no-snapshot-'):
                env['FREEHANDS_NO_SNAPSHOTS'] = '1'
            else:
                env.pop('FREEHANDS_NO_SNAPSHOTS', None)
            samples = {'rust': [], 'blood': []}
            for trial in range(opts.runs + 1):
                for host in (('rust', 'blood') if trial % 2 else ('blood', 'rust')):
                    with tempfile.TemporaryDirectory(dir=root) as empty:
                        if name == 'mcp-100':
                            spec = dict(command='/usr/bin/python3', args=['-I', '-S', '-c', MCP_SERVER])
                            (Path(empty) / 'config.json').write_text(json.dumps({'mcp_servers': {'bench': spec}}))
                        populated = name in ('list-256', 'export-md', 'export-html', 'acp-list', 'worktree-256')
                        env['FREEHANDS_HOME'] = str(root / 'populated') if populated else empty
                        if name == 'acp-load':
                            base = Path('sessions') / FIRST
                            shutil.copytree(root / 'populated' / base, Path(empty) / base)
                        # Copying this fresh repo, including Git metadata, and validating the
                        # on-disk results are outside the timed subtree and clock.
                        if name in ('snapshot', 'undo', 'worktree-add') or name.startswith('peer-'):
                            env['FREEHANDS_HOME'] = str(Path(empty) / 'profile')
                            os.chdir(shutil.copytree(work, Path(empty) / 'project'))
                        try:
                            raw, stats = measure(parent, root / host, args, env, data)
                            check(name, args, raw, marker, results)
                            if name == 'snapshot':
                                require(Path('new.txt').read_text() == '42\n' and Path('255.txt').read_text() == 'changed\n', name)
                            if '--peer' in args or name.startswith('no-snapshot-'):
                                checkpoints = list(Path(env['FREEHANDS_HOME']).glob('sessions/*/snapshots.json'))
                                if '--peer' in args:
                                    require(len(checkpoints) == 1 and json.loads(checkpoints[0].read_text())[-1].get('end'), checkpoints)
                                else:
                                    require(not checkpoints, checkpoints)
                        finally:
                            os.chdir(work)
                    if not trial:
                        continue
                    samples[host].append(stats['wall_ms'])
                    row = dict(case=name, host=host, trial=trial, **stats)
                    if writer is None:
                        writer = csv.DictWriter(stream, list(row), lineterminator='\n')
                        writer.writeheader()
                    writer.writerow(row)
            stream.flush()
            print(name, *(f'{host} {statistics.median(s):.2f} ms' for host, s in samples.items()), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('builds', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('--workers', type=Path, default=Path('bazel-bin/src/bin'))
    parser.add_argument('--runs', type=int, default=10)
    parser.add_argument('--controls', action='store_true', help='also run matched tool protection and populated worktrees')
    parser.add_argument('--only', nargs='+', choices=[c[0] for c in cases(True)])
    opts = parser.parse_args()
    require(opts.runs > 0, 'runs must be positive')
    if opts.only and not set(opts.only).issubset(c[0] for c in cases(opts.controls)):
        parser.error('use --controls to select additional workloads')
    parent = delegate()
    results = queue.Queue()
    old = Path.cwd()
    with tempfile.TemporaryDirectory() as tmp, serve(lambda ws: exchange(ws, results), '127.0.0.1', 0,
                                                     compression=None, max_size=8 << 20) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            run(opts, Path(tmp), server.socket.getsockname()[1], results, parent)
        finally:
            os.chdir(old)
            server.shutdown()
            thread.join()


if __name__ == '__main__':
    main()
