"""Preflight or run the frozen native Linux comparisons. Invoke with python -m evals.harbor.runner."""

import argparse
import asyncio
import fcntl
import json
import math
import os
import random
import sys
import warnings
from pathlib import Path

import harbor
from dotenv import dotenv_values
from harbor.models.task.task import Task

from ..distribution import CODEX_FILES, digest, distribution_files, installed_binary
from .export import arms_for, extract
from ..meter import (
    CLAUDE, CLAUDE_CONTEXT, EFFORT, MODEL, PROXY_URL, Meter, check_plan, check_proxy, gateway,
    proxy_url, spent,
)

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
HARBOR = Path(sys.executable).with_name('harbor')


def model_options(parser):
    parser.add_argument('--model', choices=(MODEL, *CLAUDE), default=MODEL,
                        help='Claude models run Freehands only, through a host CLIProxyAPI')
    parser.add_argument('--proxy-url', type=proxy_url, metavar='URL',
                        help=f'Loopback CLIProxyAPI for Claude models (default: {PROXY_URL})')


def check_model(parser, args):
    if args.model not in CLAUDE:
        if args.proxy_url:
            parser.error('--proxy-url is only for Claude models')
        return
    if args.codex or args.include_python or args.chatgpt_helper or getattr(args, 'python_only', False):
        parser.error('Claude models run Freehands only, without Codex, Python or --chatgpt-helper')
    args.proxy_url = args.proxy_url or PROXY_URL


def proxy_key(args):
    key = os.getenv('CLIPROXYAPI_KEY') or dotenv_values(REPO / '.env').get('CLIPROXYAPI_KEY')
    if not key:
        raise SystemExit('Set CLIPROXYAPI_KEY to the client key of the host proxy')
    check_proxy(args.proxy_url, key, args.model)
    return key


def check_harbor():
    if harbor.__version__ != '0.28.0' or not HARBOR.is_file():
        raise SystemExit('Use the Harbor 0.28.0 virtualenv')


def check_tasks(args, checks):
    check_harbor()
    if args.only:
        if not set(args.only) <= set(checks['selected']):
            raise SystemExit('Unknown or ineligible task ID')
        checks['selected'] = [k for k in checks['selected'] if k in args.only]
    for k in checks['selected']:
        task = Task((args.tasks / k).resolve(strict=True))
        # Compare against the exact directory hash used by the 0.28 controls.
        with warnings.catch_warnings():
            warnings.filterwarnings('ignore', 'Task.checksum', DeprecationWarning)
            checksum = task.checksum
        for control in ('oracle', 'nop'):
            recorded = checks['controls'][k][control]
            if recorded['status'] != 'ok' or recorded['checksum'] != checksum:
                raise SystemExit(f'Control or task mismatch: {k}')


def check_helper(args, checks):
    if args.chatgpt_helper is not None:
        if not args.chatgpt_helper.is_file() or not os.access(args.chatgpt_helper, os.X_OK):
            raise SystemExit('Build the host pilot_plan helper first')
        args.chatgpt_helper = args.chatgpt_helper.resolve()
        checks.update(auth='chatgpt', helper_sha256=digest(args.chatgpt_helper))
        print('Host ChatGPT login: shared quota, API-equivalent USD, no output token cap')


def preflight(args, checks=None):
    is_dabstep = getattr(args, 'dabstep', False)
    model = getattr(args, 'model', MODEL)
    if is_dabstep:
        from . import dabstep

        check_harbor()
        if args.tasks.resolve().is_relative_to(REPO):
            raise SystemExit('Keep downloaded tasks outside the checkout')
        checks = dabstep.prepare(args.tasks, args.only, fetch=args.fetch, harbor=HARBOR)
    else:
        if checks is None:
            checks = json.loads((HERE / 'controls.json').read_text())
            if digest(HERE / 'selection.json') != checks['selection_sha256']:
                raise SystemExit('Frozen selection changed')
        check_tasks(args, checks)
    if args.codex or not (is_dabstep or model in CLAUDE):
        for name, expected in CODEX_FILES.items():
            if digest(args.codex / name) != expected:
                raise SystemExit(f'Wrong Codex distribution: {name}')
        if is_dabstep:
            checks['codex_version'] = '0.178.0'
    try:
        files = distribution_files(args.binary, args.tool)
    except (OSError, ValueError) as exc:
        raise SystemExit(f'{exc}. Use bazel build -c opt //evals') from exc
    checks.update(tool=args.tool, self_continuation=args.self_continuation,
                  freehands_sha256=digest(files.pop('freehands')), transport='exec',
                  provider_sha256={name: digest(path) for name, path in files.items()})
    checks['override_cpus'] = args.override_cpus
    check_helper(args, checks)
    if model in CLAUDE:
        checks.update(auth='cliproxyapi', context_window=CLAUDE_CONTEXT)
    bridge = gateway()
    comparison = 'vs Codex 0.178.0' if args.codex else ''
    if is_dabstep:
        comparison = (comparison + ' on DABstep').strip()
    print(f'{model} {EFFORT}, Rust self ({args.tool}) {comparison}, Docker bridge {bridge}')
    if args.include_python:
        from .pinned_freehand import VERSION

        checks['python_freehand_version'] = VERSION
        print('Including Python Freehand', VERSION)
    selected = checks['selected']
    print(len(selected), 'tasks:', *selected[:30], '...' if len(selected) > 30 else '', flush=True)
    return checks, bridge


async def launch(args, key, bridge, task, arm, *, meter_type=Meter):
    root = args.run
    job = f'{task}-{arm}'
    model = getattr(args, 'model', MODEL)
    meter = meter_type(
        root, job, key, args.budget, plan_helper=args.chatgpt_helper, codex=arm == 'codex',
        python=arm == 'python', expected_tool=args.tool if arm == 'self' else None,
        model=model, url=args.proxy_url if model in CLAUDE else None,
    )
    port = await meter.start(bridge)
    try:
        # Do not pass the provider credential (or other host auth) to Harbor.
        env = {
            'PATH': os.environ['PATH'],
            'HOME': os.environ['HOME'],
            'PYTHONPATH': str(REPO),
            'DOCKER_CONFIG': str(root / 'docker'),
            'FREEHANDS_METER_TOKEN': meter.token,
            'OPENAI_API_KEY': meter.token,
            'OPENAI_BASE_URL': f'http://{bridge}:{port}/v1',
        }
        is_dabstep = getattr(args, 'dabstep', False)
        tasks = args.tasks / 'dabstep' if is_dabstep else args.tasks
        if arm == 'self':
            env['FREEHANDS_BINARY'] = str(args.binary.resolve())
            env['FREEHANDS_SELF_CONTINUATION'] = '1' if args.self_continuation else '0'
            adapter = 'dabstep:DABstepAgent' if is_dabstep else 'agent:RustAgent'
            agent = [f'evals.harbor.{adapter}', '--ak', 'memory_mode=self', '--ak', f'tool={args.tool}']
            if model in CLAUDE:
                agent += ['--ak', f'context_window={CLAUDE_CONTEXT}']
        elif arm == 'python':
            import freehand

            env['PYTHONPATH'] += os.pathsep + str(Path(freehand.__file__).resolve().parents[1])
            adapter = 'DABstepFreehand' if is_dabstep else 'PinnedFreehand'
            agent = [f'evals.harbor.pinned_freehand:{adapter}']
            if args.chatgpt_helper:
                agent += ['--ak', 'stream=true', '--ak', 'prompt_cache_key=true']
        else:
            env['PILOT_CODEX'] = str(args.codex.resolve())
            adapter = 'dabstep:DABstepCodex' if is_dabstep else 'pinned_codex:PinnedCodex'
            agent = [f'evals.harbor.{adapter}']
        cmd = [
            HARBOR,
            'run',
            '-p',
            (tasks / task).resolve(),
            '-n',
            '1',
            '-r',
            '0',
            '-o',
            root / 'jobs',
            '--job-name',
            job,
            '-m',
            'openai/' + model,
            '--ak',
            'reasoning_effort=' + EFFORT,
            '-a',
            *agent,
        ]
        if args.override_cpus is not None:
            cmd += ['--override-cpus', str(args.override_cpus)]
        print('Starting', job, flush=True)
        with (root / f'{job}.log').open('x') as log:
            proc = await asyncio.create_subprocess_exec(
                *cmd, stdout=log, stderr=log, env=env, cwd=root
            )
            rc = await proc.wait()
    finally:
        meter.active = False
        await meter.runner.cleanup()
    if rc or meter.pending.exists():
        raise SystemExit(f'Stopped: inspect {job}.log and usage before continuing')


def audit(root):
    rows = extract(root, partial=True)
    model = json.loads((root / 'extended-checks.json').read_text()).get('model', MODEL)
    for row in rows:
        if (
            row['model'] != model
            or row['effort'] != EFFORT
            or (row['arm'] == 'codex' and row['version'] != '0.178.0')
        ):
            raise SystemExit('Unexpected agent settings')
    return {f'{r["id"]}-{r["arm"]}': r for r in rows}


async def run(args, checks, bridge, key):
    root = args.run.resolve()
    args.run = root
    if root.is_relative_to(REPO):
        raise SystemExit('Keep private runs outside the checkout')
    root.mkdir(parents=True, exist_ok=True)
    with (root / 'pilot.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        plan = root / 'extended-checks.json'
        checks.update(model=args.model, effort=EFFORT)
        if plan.exists():
            if json.loads(plan.read_text()) != checks:
                raise SystemExit('Different run settings or binary; choose a new directory')
        else:
            if any(p.name != 'pilot.lock' for p in root.iterdir()):
                raise SystemExit('Expected an empty run directory')
            (root / 'docker').mkdir()
            (root / 'jobs').mkdir()
            (root / 'usage.jsonl').touch()
            plan.write_text(json.dumps(checks, indent=2))
        done = audit(root)
        tasks = checks['selected'].copy()
        random.Random(42).shuffle(tasks)
        for task in tasks:
            arms = list(arms_for(checks))
            random.Random('42:' + task).shuffle(arms)
            for arm in arms:
                job = f'{task}-{arm}'
                if job in done:
                    continue
                if spent(root) >= args.budget:
                    raise SystemExit('Estimated run budget reached')
                await launch(args, key, bridge, task, arm)
                done = audit(root)
                print(
                    job,
                    'score',
                    done[job]['score'],
                    'total API-equivalent USD' if args.chatgpt_helper else 'total estimated USD',
                    round(spent(root), 4),
                    flush=True,
                )
        print('Complete:', root)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tasks', type=Path, required=True, help='Directory containing task ID links or dabstep/')
    parser.add_argument('--dabstep', action='store_true', help='Run DABstep with optional Codex (default tool: sql)')
    parser.add_argument('--fetch', action='store_true', help='Download DABstep into a new --tasks path')
    parser.add_argument(
        '--codex', type=Path, help='Codex vendor/x86_64-unknown-linux-musl directory'
    )
    parser.add_argument('--include-python', action='store_true', help='Add freehand-ai 0.1.6 to each task')
    parser.add_argument(
        '--chatgpt-helper', type=Path, metavar='PATH',
        help='Use a trusted host pilot_plan binary and shared ChatGPT quota instead of an API key',
    )
    parser.add_argument('--tool', help='Bundled code mode ID (default: ocaml, or sql for DABstep)')
    parser.add_argument(
        '--self-continuation', action=argparse.BooleanOptionalAction, default=True,
        help='Reuse the previous SELF response on a live WebSocket (default: enabled)',
    )
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--override-cpus', type=int, help='CPU quota per agent (default: task specification)')
    parser.add_argument('--only', nargs='+', metavar='ID', help='Subset of retained task IDs')
    parser.add_argument('--run', type=Path, help='Enable paid execution in this private directory')
    parser.add_argument(
        '--budget', type=float, help='Estimated USD stop threshold for the whole run'
    )
    model_options(parser)
    args = parser.parse_args()
    check_model(parser, args)
    if not args.dabstep and (args.fetch or not (args.codex or args.model in CLAUDE)):
        parser.error('Paired runs require --codex; --fetch is only for --dabstep')
    args.tool = args.tool or ('sql' if args.dabstep else 'ocaml')
    if args.override_cpus is not None and args.override_cpus < 1:
        parser.error('--override-cpus must be positive')
    if args.run and not (args.budget and math.isfinite(args.budget) and args.budget > 0):
        parser.error('--run requires a finite positive --budget')
    args.binary = args.binary or installed_binary()
    checks, bridge = preflight(args)
    if args.run:
        if args.model in CLAUDE:
            key = proxy_key(args)
        elif args.chatgpt_helper is not None:
            check_plan(args.chatgpt_helper)
            key = None
        else:
            key = os.getenv('OPENAI_API_KEY') or dotenv_values(REPO / '.env').get('OPENAI_API_KEY')
            if not key:
                parser.error('Set OPENAI_API_KEY')
        asyncio.run(run(args, checks, bridge, key))


if __name__ == '__main__':
    main()
