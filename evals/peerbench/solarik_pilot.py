"""Run one three-agent PeerBench trial. Offline fixture by default; --paid enables live inference."""

import argparse
import asyncio
import hashlib
import json
import math
import os
import secrets
import subprocess
import time
from contextlib import AsyncExitStack
from pathlib import Path

from aiohttp import web

from ..distribution import distribution_files, installed_binary
from ..pilot_meter import EFFORT, LIMIT, MODEL, Meter, check_plan, spent
from ..pinned_codex import FILES
from .scenarios import SCENARIOS

HERE = Path(__file__).resolve().parent
WORK = '/tmp/peerbench-work'


class Participant(Meter):
    budget_stopped = False

    def check_budget(self):
        # Check both new ChatGPT sockets and requests on an existing connection.
        try:
            super().check_budget()
        except web.HTTPPaymentRequired:
            if self.remaining <= 0 and not self.pending.exists():
                self.budget_stopped = True
            raise

    def prepare(self, obj):
        payload = super().prepare(obj)
        row = {
            'time': time.time(),
            'peer_digest': 'workspace peers' in payload,
            'incremental': bool(obj.get('previous_response_id')),
        }
        with (self.ledger.parent / 'wire.jsonl').open('a') as f:
            print(json.dumps(row), file=f)
        return payload

    async def probe(self, request):
        # Check real agent requests and roster discovery without contacting a provider.
        if request.headers.get('Authorization') != 'Bearer ' + self.token:
            raise web.HTTPUnauthorized()
        ws = web.WebSocketResponse()
        await ws.prepare(request)
        async for msg in ws:
            obj = msg.json()
            self.prepare(obj)
            answer = {
                'type': 'message',
                'role': 'assistant',
                'id': 'msg_fixture',
                'content': [{'type': 'output_text', 'text': 'ok', 'annotations': []}],
            }
            response = {
                'id': 'resp_' + secrets.token_hex(12),
                'object': 'response',
                'status': 'completed',
                'output': [] if obj.get('generate') is False else [answer],
                'usage': {'input_tokens': 0, 'output_tokens': 0, 'total_tokens': 0},
            }
            event = {'type': 'response.completed', 'response': response}
            self.account(event)
            await ws.send_json(event)
        return ws


def docker(args, source, mounts):
    cmd = [
        'docker',
        'run',
        '--init',
        '--rm',
        '--pull=never',
        '--network=none',
        '--cap-drop=ALL',
        '--security-opt=no-new-privileges',
        f'--user={os.getuid()}:{os.getgid()}',
        '--pids-limit=768',
        '--cpus=6',
        '--memory=12g',
        '--shm-size=256m',
        '-w',
        '/tmp',
        '-e',
        'PATH=/opt/rust/bin:/usr/local/bin:/usr/bin:/bin',
        '-e',
        'HOME=/tmp',
        '-e',
        'CARGO_HOME=/tmp/pb-cargo',
        '-e',
        'CARGO_TARGET_DIR=/tmp/pb-build',
        '-e',
        'CARGO_NET_OFFLINE=true',
        '-e',
        'CARGO_PROFILE_DEV_DEBUG=0',
        '-e',
        'CARGO_BUILD_JOBS=5',
    ]
    if getattr(args, 'case', None) == 'submit':
        cmd.extend(['--entrypoint=', '-e', 'npm_config_offline=true', '-e', 'PB_NODE=1'])
    if args.seccomp:
        cmd.append('--security-opt=seccomp=' + str(args.seccomp.resolve(strict=True)))
    if args.scenario in ('streams', 'cooper'):
        cmd.extend(['-e', f'PYTHONPATH={WORK}/src', '-e', 'PYTHONDONTWRITEBYTECODE=1'])
    else:
        mounts = [*mounts, (args.rust, '/opt/rust'), (args.registry, '/registry')]
    for path, dest in [
        (source, '/source.tar'),
        (HERE / 'solarik_box.py', '/box.py'),
        *mounts,
    ]:
        cmd.extend(['-v', f'{path.resolve(strict=True)}:{dest}:ro'])
    return cmd


async def capture(cmd, path):
    with path.open('wb') as f:
        proc = await asyncio.create_subprocess_exec(*cmd, stdout=f, stderr=asyncio.subprocess.PIPE)
        _, err = await proc.communicate()
    if proc.returncode:
        raise RuntimeError(f'{path.name}: {err[-600:]!r}')


async def agent(client, ticket, meter, barrier, done, out, prompt):
    folder = out / ticket
    (folder / 'prompt.txt').write_text(prompt)
    with (folder / 'events.jsonl').open('wb') as events, (folder / 'stderr').open('wb') as err:
        proc = await asyncio.create_subprocess_exec(
            *client,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=err,
            limit=8 << 20,
        )

        async def rpc(num, method, params):
            msg = {'id': num, 'jsonrpc': '2.0', 'method': method, 'params': params}
            proc.stdin.write((json.dumps(msg) + '\n').encode())
            await proc.stdin.drain()
            while line := await proc.stdout.readline():
                events.write(line)
                events.flush()
                reply = json.loads(line)
                if reply.get('id') == num:
                    if 'error' in reply:
                        raise RuntimeError(reply['error'])
                    return reply['result']
            raise RuntimeError(f'{ticket}: ACP closed during {method}')

        if client[-1] == 'acp':
            await rpc(1, 'initialize', {'protocolVersion': 1})
            session = await rpc(2, 'session/new', {'cwd': WORK, 'mcpServers': []})
            await barrier.wait()
            try:
                result = await rpc(
                    3,
                    'session/prompt',
                    {
                        'sessionId': session['sessionId'],
                        'prompt': [{'type': 'text', 'text': prompt}],
                    },
                )
                if result['stopReason'] != 'end_turn':
                    raise RuntimeError(result)
            except RuntimeError:
                if not meter.budget_stopped:
                    raise
        else:
            await barrier.wait()
            proc.stdin.write(prompt.encode())
            await proc.stdin.drain()
            proc.stdin.close()
            while line := await proc.stdout.readline():
                events.write(line)
                events.flush()
            if await proc.wait() and not meter.budget_stopped:
                raise RuntimeError(f'{ticket}: Codex exited nonzero')
        if meter.pending.exists() or not meter.ledger.exists():
            raise RuntimeError(f'{ticket}: unresolved usage')
        await done(ticket, meter.budget_stopped)
        if client[-1] == 'acp':
            # Keep all sessions alive until the last handoff.
            await barrier.wait()
            proc.stdin.close()
            if await asyncio.wait_for(proc.wait(), 15):
                raise RuntimeError(f'{ticket}: ACP shutdown failed')


def client_command(mode, base, port, ticket, token, tool):
    home = f'/tmp/agent-{ticket}'
    shared = '/tmp/peer' if mode == 'peered' else home + '/fh'
    env = {
        'HOME': home,
        'FREEHANDS_HOME': shared,
        'CODEX_HOME': home + '/.codex',
        'OPENAI_API_KEY': token,
        'OPENAI_BASE_URL': f'http://127.0.0.1:{port}/v1',
    }
    cmd = base[:-1] + [v for k, val in env.items() for v in ('-e', f'{k}={val}')] + base[-1:]
    subprocess.run(
        cmd
        + [
            'python3',
            '-c',
            """import json,os
from pathlib import Path
Path(os.environ['FREEHANDS_HOME']).mkdir(parents=True,exist_ok=True)
p=Path(os.environ['CODEX_HOME']);p.mkdir(parents=True,exist_ok=True)
(p/'auth.json').write_text(json.dumps({'OPENAI_API_KEY':os.environ['OPENAI_API_KEY']}))
(p/'config.toml').write_text('openai_base_url = '+json.dumps(os.environ['OPENAI_BASE_URL']))
""",
        ],
        check=True,
    )
    if mode == 'codex':
        # Outer container is the sandbox; no provider key, network, or writable host mounts.
        return cmd + [
            'codex',
            'exec',
            '--dangerously-bypass-approvals-and-sandbox',
            '--skip-git-repo-check',
            '--model',
            MODEL,
            '--json',
            '--enable',
            'unified_exec',
            '-c',
            f'model_reasoning_effort="{EFFORT}"',
            '--',
            '-',
        ]
    return cmd + [
        'freehands',
        '--auth',
        'api',
        '--model',
        MODEL,
        '--effort',
        EFFORT,
        '--tool',
        tool,
        'acp',
    ]


def add_trial_options(parser):
    parser.add_argument('--binary', type=Path, help='Host executable from cargo xtask install')
    parser.add_argument('--tool', default='ocaml', help='Bundled Freehands code mode (default: ocaml)')
    parser.add_argument(
        '--ticket-budget', type=float, default=2.0,
        help='Estimated USD stop threshold per participant (default: 2)',
    )
    parser.add_argument('--paid', action='store_true', help='Enable live inference')
    parser.add_argument('--chatgpt-helper', type=Path, help='Trusted host pilot_plan executable')


async def trial(args, scenario=None):
    if not math.isfinite(args.ticket_budget) or args.ticket_budget <= 0:
        raise ValueError('--ticket-budget must be finite and positive')
    tool = None if args.mode == 'codex' else args.tool
    files = {} if tool is None else distribution_files(args.binary or installed_binary(), tool)
    if scenario is None:
        scenario = SCENARIOS[args.scenario]
    helper = args.chatgpt_helper
    if helper is not None:
        if not args.paid:
            raise ValueError('ChatGPT login requires --paid')
        helper = helper.resolve(strict=True)
        check_plan(helper)
    key = os.environ['OPENAI_API_KEY'] if args.paid and helper is None else None
    out = args.output.resolve()
    out.mkdir()
    metadata = {
        'mode': args.mode,
        'tool': tool,
        'ticket_budget': args.ticket_budget,
        'paid': args.paid,
        'auth': ('chatgpt' if helper else 'api') if args.paid else 'fixture',
        'repository': scenario.repository,
        'revision': scenario.revision,
        'reference': scenario.reference,
        'scenario': args.scenario,
        'image': args.image,
        'model': MODEL,
        'effort': EFFORT,
        'codex': '0.178.0',
    }
    if helper:
        with helper.open('rb') as f:
            metadata['helper_sha256'] = hashlib.file_digest(f, 'sha256').hexdigest()
    if files:
        hashes = {}
        for name, path in files.items():
            with path.open('rb') as f:
                hashes[name] = hashlib.file_digest(f, 'sha256').hexdigest()
        metadata['freehands_sha256'] = hashes.pop('freehands')
        metadata['provider_sha256'] = hashes
    (out / 'run.json').write_text(json.dumps(metadata, indent=2))
    links = out / 'links'
    links.mkdir()
    source = out / 'source.tar'
    await capture(['git', '-C', args.source, 'archive', scenario.revision], source)
    mounts = [(links, '/links')]
    mounts.extend((path, '/usr/local/bin/' + name) for name, path in files.items())
    for name, digest in FILES.items():
        path = args.codex / name
        with path.open('rb') as f:
            if hashlib.file_digest(f, 'sha256').hexdigest() != digest:
                raise ValueError(f'Wrong Codex distribution: {name}')
        mounts.append((path, '/usr/local/bin/' + path.name))
    cid = 'peerbench-' + secrets.token_hex(6)
    base = ['docker', 'exec', '-i', '-w', WORK, cid]
    archive = [*base, 'tar', 'cf', '-', '--exclude=.git', '.']
    if getattr(args, 'case', None) == 'submit':
        archive.insert(-1, '--exclude=./node_modules')
    async with AsyncExitStack() as stack:
        cmd = docker(args, source, mounts)
        startup = await asyncio.create_subprocess_exec(
            *cmd,
            '--name',
            cid,
            args.image,
            'python3',
            '-I',
            '/box.py',
            str(len(scenario.tasks)),
            args.scenario,
            *scenario.test,
            stdout=asyncio.subprocess.PIPE,
            stderr=stack.enter_context((out / 'startup').open('wb')),
        )
        stack.push_async_callback(startup.wait)
        stack.callback(
            subprocess.run,
            ['docker', 'rm', '-f', cid],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        while line := await startup.stdout.readline():
            if line.strip() == b'ready':
                break
        else:
            raise RuntimeError('Baseline failed; see startup')
        if tool is not None:
            await capture([*base, 'freehands', 'code_mode', 'check', tool], out / 'provider-check')
        clients = []
        for port, ticket in enumerate(scenario.tasks, start=8111):
            folder = out / ticket
            folder.mkdir()
            meter = Participant(
                folder, ticket, key, args.ticket_budget, plan_helper=helper,
                codex=args.mode == 'codex', expected_tool=tool,
            )
            app = web.Application(client_max_size=LIMIT)
            app.router.add_route('*', '/v1/responses', meter.handle if args.paid else meter.probe)
            runner = web.AppRunner(app, access_log=None, shutdown_timeout=3)
            await runner.setup()
            stack.push_async_callback(runner.cleanup)
            await web.UnixSite(runner, str(links / str(port))).start()
            cmd = client_command(args.mode, base, port, ticket, meter.token, tool)
            clients.append((cmd, ticket, meter))
        barrier = asyncio.Barrier(len(scenario.tasks))
        start = time.monotonic()
        (out / 'start').write_text(str(time.time()))

        async def handoff(ticket, budget_stopped):
            elapsed = round(time.monotonic() - start, 2)
            # Only a fully metered budget stop is local to one ticket. Let peers
            # finish without counting this ticket as a completed handoff.
            if budget_stopped:
                (out / ticket / 'budget-stop').write_text(str(elapsed))
                return
            (out / ticket / 'elapsed').write_text(str(elapsed))
            unit = 'API-equivalent USD' if helper else 'USD'
            print(ticket, elapsed, 's', spent(out / ticket), unit, flush=True)
            if args.paid:
                await capture(archive, out / f'{ticket}.tar')

        try:
            async with asyncio.TaskGroup() as group:
                for cmd, ticket, meter in clients:
                    group.create_task(
                        agent(cmd, ticket, meter, barrier, handoff, out, scenario.prompt(ticket))
                    )
            stopped = [ticket for _, ticket, meter in clients if meter.budget_stopped]
            if stopped:
                raise RuntimeError(f'Incomplete arm: budget reached for {stopped}')
        except (Exception, asyncio.CancelledError):
            if args.paid:
                await capture(archive, out / 'interrupted.tar')
            raise
        for _, ticket, _ in clients:
            rows = (out / ticket / 'wire.jsonl').read_text().splitlines()
            if any(json.loads(row)['peer_digest'] for row in rows) != (args.mode == 'peered'):
                raise RuntimeError(f'Unexpected peer visibility: {ticket}')
        if args.paid:
            await capture(archive, out / 'final.tar')
            await capture([*base, 'git', 'status', '--short'], out / 'status')
            await capture([*base, 'git', 'diff', '--no-ext-diff'], out / 'diff')
            await capture([*base, *scenario.test], out / 'tests')


if __name__ == '__main__':
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['peered', 'isolated', 'codex', 'grade'])
    parser.add_argument('source', type=Path, help='Git clone, or a captured tar for grade')
    parser.add_argument('--scenario', choices=SCENARIOS, default='dlss')
    parser.add_argument('--output', type=Path)
    parser.add_argument('--image', required=True)
    parser.add_argument('--rust', type=Path)
    parser.add_argument('--registry', type=Path)
    parser.add_argument('--seccomp', type=Path)
    parser.add_argument('--codex', type=Path)
    add_trial_options(parser)
    args = parser.parse_args()
    if args.chatgpt_helper and (not args.paid or args.mode == 'grade'):
        parser.error('--chatgpt-helper requires a live --paid trial')
    if os.getuid() == 0:
        parser.error('Run as a non-root user')
    if args.scenario != 'streams' and not (args.rust and args.registry):
        parser.error('Rust scenarios require --rust and --registry')
    if args.mode == 'grade':
        mounts = [(HERE / f, '/' + f) for f in SCENARIOS[args.scenario].checks]
        cmd = docker(args, args.source, mounts)
        raise SystemExit(
            subprocess.call([*cmd, args.image, 'python3', '-I', '/box.py', 'grade', args.scenario])
        )
    if not args.output or not args.codex:
        parser.error('Trials require --output and --codex')
    asyncio.run(asyncio.wait_for(trial(args), 1500))
