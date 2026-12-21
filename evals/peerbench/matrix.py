"""List the PeerBench matrix, run fixture probes with --output, or add --paid for live trials."""

import argparse
import csv
import json
import os
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from ..distribution import CODE_MODES, installed_binary
from .scenarios import SCENARIOS

PAIRS = ('groupby', 'patterns', 'translation', 'cleanup', 'methods')


def groups(preset, only=None):
    if preset == 'peering':
        cases, modes = PAIRS, ('peered', 'isolated')
    else:
        cases, modes = ('methods', 'surface', 'middleware'), (*CODE_MODES, 'codex')
    if only and not set(only) <= set(cases):
        raise ValueError(f'Choose from {cases}')
    return [(case, mode) for case in cases if not only or case in only for mode in modes]


def commands(args, case, mode, out):
    pairing = args.preset == 'peering'
    arm = mode if pairing or mode == 'codex' else 'peered'
    common = ['--binary', args.binary, '--codex', args.codex, '--output', out,
              '--ticket-budget', str(args.ticket_budget)]
    if arm != 'codex':
        common += ['--tool', 'ocaml' if pairing else mode]
    if args.paid:
        common.append('--paid')
        if args.chatgpt_helper:
            common += ['--chatgpt-helper', args.chatgpt_helper]
        elif pairing:
            common += ['--api-output-cap', '2048' if case == 'groupby' else '8192']
    security = ['--seccomp', args.seccomp] if args.seccomp else []
    if case in PAIRS:
        return [[sys.executable, '-m', 'evals.peerbench.cooper', arm, case,
                 '--cooperbench', args.cooperbench, '--sources', args.sources,
                 '--wheels', args.wheels, '--image', args.image, *security, *common]]
    source = args.sources / SCENARIOS[case].repository.rsplit('/', 1)[1].removesuffix('.git')
    runner = [sys.executable, '-m', 'evals.peerbench.runner']
    box = ['--scenario', case, '--image', args.rust_image, '--rust', args.rust,
           '--registry', getattr(args, case + '_registry'), *security]
    cmds = [[*runner, arm, source, *box, *common]]
    if args.paid:
        cmds.append([*runner, 'grade', out / 'final.tar', *box])
    return cmds


def summary(out, case, mode):
    if case in PAIRS:
        scores = json.loads((out / 'score.json').read_text())['scores']
        passed, checks = sum(scores.values()), len(scores)
    else:
        log = (out / 'grade.log').read_text()
        match = re.search(r'^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed;', log, re.M)
        if not match or sum(map(int, match.groups())) != 4:
            raise ValueError(f'Incomplete Rust grade: {out}')
        passed, checks = int(match[1]), 4
    elapsed = [float(p.read_text()) for p in out.glob('*/elapsed')]
    usage = [json.loads(line) for p in out.glob('*/usage.jsonl') for line in p.read_text().splitlines()]
    reasoning = [r['reasoning_tokens'] for r in usage]
    return [case, mode, passed, checks, max(elapsed), len(usage), sum(r['input'] for r in usage),
            sum(r['output'] for r in usage), sum(reasoning) if None not in reasoning else None,
            round(sum(r['usd'] for r in usage), 7)]


def execute(args, jobs):
    root = args.output.resolve()
    if root.is_relative_to(Path(__file__).resolve().parents[2]):
        raise SystemExit('Keep private runs outside the checkout')
    root.mkdir(parents=True, exist_ok=False)

    def one(job):
        case, mode = job
        out = root / f'{case}-{mode}'
        print('Starting', out.name, flush=True)
        run, *grade = commands(args, case, mode, out)
        with out.with_suffix('.log').open('xb') as log:
            subprocess.run(run, stdout=log, stderr=subprocess.STDOUT, check=True)
        if grade:
            with (out / 'grade.log').open('xb') as log:
                result = subprocess.run(grade[0], stdout=log, stderr=subprocess.STDOUT)
            if result.returncode and 'test result: FAILED.' not in (out / 'grade.log').read_text():
                result.check_returncode()
        if args.paid:
            return summary(out, case, mode)

    width = 2 if args.preset == 'peering' else 3
    with ThreadPoolExecutor(width) as pool:
        for start in range(0, len(jobs), width):
            # Finish the current batch, but never queue more work after a failure.
            rows = list(pool.map(one, jobs[start:start + width]))
            if args.paid:
                with (root / 'results.csv').open('a', newline='') as f:
                    writer = csv.writer(f)
                    if start == 0:
                        writer.writerow('case arm passed checks seconds calls input output reasoning_tokens usd'.split())
                    writer.writerows(rows)


def main():
    os.umask(0o077)
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('preset', choices=('peering', 'code-modes'))
    p.add_argument('--only', nargs='+', metavar='CASE')
    for name in ('sources', 'cooperbench', 'wheels', 'rust', 'surface-registry', 'middleware-registry',
                 'codex', 'seccomp', 'output', 'chatgpt-helper'):
        p.add_argument('--' + name, type=Path)
    p.add_argument('--binary', type=Path, default=installed_binary())
    p.add_argument('--image', help='CooperBench agent image')
    p.add_argument('--rust-image')
    p.add_argument('--paid', action='store_true')
    args = p.parse_args()
    try:
        jobs = groups(args.preset, args.only)
    except ValueError as exc:
        p.error(str(exc))
    args.ticket_budget = 2 if args.preset == 'peering' else 8
    print(f'{len(jobs)} groups, ${args.ticket_budget} per agent (estimated stop threshold)')
    if args.chatgpt_helper and not args.paid:
        p.error('--chatgpt-helper requires --paid')
    if not args.output:
        if args.paid:
            p.error('--paid requires --output')
        for job in jobs:
            print(*job)
        return
    required = {'codex', 'sources'}
    for case, _ in jobs:
        if case in PAIRS:
            required.update(('cooperbench', 'wheels', 'image'))
        else:
            required.update(('rust', 'rust_image', case + '_registry'))
    for field in sorted(required):
        if not getattr(args, field):
            p.error('Missing --' + field.replace('_', '-'))
    execute(args, jobs)


if __name__ == '__main__':
    main()
