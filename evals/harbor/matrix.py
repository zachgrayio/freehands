"""Preflight the Harbor code-mode matrix with optional Python Freehand. Only --run enables inference."""

import argparse
import asyncio
import csv
import json
import math
import os
import random
import subprocess
from pathlib import Path

from aiohttp import web

from ..distribution import MATRIX_TOOLS, installed_binary, matrix_modes
from ..meter import CLAUDE, EFFORT, MODEL, Meter, check_plan, gateway, spent
from . import runner

MANIFEST = Path(__file__).with_suffix('.json')


def download(root, tasks):
    root.mkdir(parents=True, exist_ok=False)
    for task in tasks:
        name = task['task']
        dest = root / 'tasks'
        subprocess.run([runner.HARBOR, 'tasks', 'download', f"{name}@{task['ref']}", '-o', dest], check=True)
        folder = dest / name.split('/')[1]
        if name == 'abundant/rayon-rs__rayon-304':
            # The stock verifier passes the no-op. Preflight pins the corrected tree.
            verifier = folder / 'tests/test.sh'
            text = verifier.read_text().replace(
                'rayon=target/debug/librayon.rlib', "rayon=$(find target/debug/build/rayon/ -name '*.rmeta')"
            ).replace('-L target/debug/deps', "$(find target/debug/build -name out -type d -printf '-L dependency=%p ')")
            verifier.write_text(text)
        (root / task['id']).symlink_to(folder.resolve(strict=True))


def plans(args):
    tasks = json.loads(MANIFEST.read_bytes())
    if args.only:
        if not set(args.only) <= {t['id'] for t in tasks}:
            raise SystemExit('Unknown matrix task ID')
        tasks = [t for t in tasks if t['id'] in args.only]
    if args.fetch:
        if args.tasks.resolve().is_relative_to(runner.REPO):
            raise SystemExit('Keep downloaded tasks outside the checkout')
        download(args.tasks, tasks)
    # Each pin is the common checksum of the successful oracle and no-op controls.
    controls = {
        t['id']: {arm: {'status': 'ok', 'checksum': t['checksum']} for arm in ('oracle', 'nop')}
        for t in tasks
    }
    base = dict(matrix=True, selection_sha256=runner.digest(MANIFEST),
                selected=list(controls), controls=controls,
                model=getattr(args, 'model', MODEL), effort=EFFORT)
    configs = {}
    if args.python_only or args.include_python:
        from .pinned_freehand import VERSION

        checks = dict(base, python_freehand_version=VERSION, override_cpus=args.override_cpus)
        runner.check_tasks(args, checks)
        runner.check_helper(args, checks)
        bridge = gateway()
        print(f'{MODEL} {EFFORT}, Python Freehand {VERSION}, Docker bridge {bridge}')
        configs['python'] = checks
    if not args.python_only:
        for tool in matrix_modes(args.binary, args.tool):
            trial = argparse.Namespace(**(vars(args) | dict(tool=tool)))
            configs[tool], bridge = runner.preflight(trial, base.copy())
        if not args.tool:
            configs['codex'] = configs['ocaml']
    return tasks, configs, bridge


async def run(args, tasks, configs, bridge):
    root = args.run.resolve()
    if root.is_relative_to(runner.REPO):
        raise SystemExit('Keep private runs outside the checkout')
    model = getattr(args, 'model', MODEL)
    if model in CLAUDE:
        key = runner.proxy_key(args)
    else:
        key = None if args.chatgpt_helper else os.environ.get('OPENAI_API_KEY')
    if not key and not args.chatgpt_helper:
        raise SystemExit('Set OPENAI_API_KEY or pass --chatgpt-helper')
    if args.chatgpt_helper:
        check_plan(args.chatgpt_helper)
    root.mkdir(parents=True, exist_ok=False)
    total = 0
    active = []

    class MatrixMeter(Meter):
        def check_budget(self):
            super().check_budget()
            if total + sum(spent(path) for path in active) >= args.budget:
                raise web.HTTPPaymentRequired(text='Matrix budget reached')

    async def attempt(task, mode, index):
        tid = task['id']
        arm = 'self' if mode in MATRIX_TOOLS else mode
        path = root / f'{tid}-{mode}'
        path.mkdir()
        active.append(path)
        for subdir in ('jobs', 'docker'):
            (path / subdir).mkdir()
        (path / 'usage.jsonl').touch()
        plan = dict(configs[mode], selected=[tid])
        (path / 'extended-checks.json').write_text(json.dumps(plan))
        trial = argparse.Namespace(**(vars(args) | dict(tool=mode, run=path)))
        await asyncio.sleep(index * 0.35)
        try:
            await runner.launch(trial, key, bridge, tid, arm, meter_type=MatrixMeter)
            row = runner.audit(path)[f'{tid}-{arm}']
        except (Exception, SystemExit) as exc:
            print(path.name, exc, flush=True)
            return [task['task'], mode, 'incomplete', *([None] * 6)]
        usage = [json.loads(line) for line in (path / 'usage.jsonl').read_text().splitlines()]
        reasoning = [u['reasoning_tokens'] for u in usage]
        return [row['task'], mode, 'pass' if row['score'] == 1 else 'fail', row['execution_s'],
                row['calls'], row['input'], row['output'], sum(reasoning) if None not in reasoning else None,
                row['estimated_usd']]

    with (root / 'results.csv').open('x', newline='') as out:
        writer = csv.writer(out)
        header = 'task arm status seconds calls input output reasoning_tokens usd'.split()
        # Keep the published columns for the default model.
        label = [model] if model in CLAUDE else []
        writer.writerow(header + ['model'] * len(label))
        for task in tasks:
            if total >= args.budget:
                raise SystemExit('Matrix budget reached')
            active.clear()
            modes = list(configs)
            random.Random('42:' + task['id']).shuffle(modes)
            rows = await asyncio.gather(*(attempt(task, m, i) for i, m in enumerate(modes)))
            writer.writerows(row + label for row in rows)
            out.flush()
            total += sum(spent(path) for path in active)
            print(task['id'], 'cumulative estimated USD:', round(total, 4), flush=True)
            if any(row[2] == 'incomplete' for row in rows):
                raise SystemExit('Inspect incomplete trials before starting further tasks')


def main():
    os.umask(0o077)
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--tasks', required=True, type=Path)
    p.add_argument('--fetch', action='store_true', help='Download pinned tasks into a new --tasks path')
    p.add_argument('--only', nargs='+', metavar='ID')
    p.add_argument('--codex', type=Path)
    python = p.add_mutually_exclusive_group()
    python.add_argument('--include-python', action='store_true', help='Add Python Freehand to the matrix')
    python.add_argument('--python-only', action='store_true', help='Run only Python Freehand on the same tasks')
    p.add_argument('--tool', choices=MATRIX_TOOLS, help='Select one Freehands mode instead of all modes and Codex')
    p.add_argument('--binary', type=Path, default=installed_binary())
    p.add_argument('--chatgpt-helper', type=Path)
    p.add_argument('--run', type=Path, help='Enable live execution in a new private directory')
    p.add_argument('--budget', type=float, help='Shared estimated USD threshold across all trials')
    p.set_defaults(self_continuation=True, override_cpus=4)
    runner.model_options(p)
    args = p.parse_args()
    runner.check_model(p, args)
    if args.model in CLAUDE and not args.tool:
        p.error('Claude models require --tool, one mode per run directory')
    if args.tool and args.python_only:
        p.error('--tool cannot be combined with --python-only')
    if not args.python_only and not args.codex and args.model not in CLAUDE:
        p.error('--codex is required unless using --python-only')
    if args.run and not (args.budget and math.isfinite(args.budget) and args.budget > 0):
        p.error('--run requires a finite positive --budget')
    inputs = plans(args)
    print(len(inputs[0]) * len(inputs[1]), 'trials')
    if args.run:
        asyncio.run(run(args, *inputs))


if __name__ == '__main__':
    main()
