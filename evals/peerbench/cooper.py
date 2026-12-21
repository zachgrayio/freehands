"""Pinned, high-overlap CooperBench pairs and triples. No model requests without --paid."""

import argparse
import asyncio
import json
import os
import subprocess
from pathlib import Path
from unittest.mock import patch

import cooperbench
from docker.models.containers import ContainerCollection

from .scenarios import Scenario
from .solarik_pilot import add_trial_options, capture, docker, trial

DATASET = '5dc92519f5970f441063af6370fd46c52fc7cb6f'
# Upstream pool, repository, base revision, feature IDs. Freeze before running.
CASES = {
    'submit': (
        'react_hook_form_task/task153',
        'react-hook-form/react-hook-form',
        'cec3267e12aaee01b6a17b657f9297021defdc50',
        (2, 4, 5),
    ),
    'groupby': (
        'pallets_jinja_task/task1465',
        'pallets/jinja',
        '20eb7f5e33120f1717b78bdf85540ab75631187a',
        (2, 8),
    ),
    'patterns': (
        'go_chi_task/task27',
        'go-chi/chi',
        '9436cc85db0d35be06e66b91b4f74bbc0295b07b',
        (1, 2),
    ),
    'cleanup': (
        'pallets_click_task/task2800',
        'pallets/click',
        'd8763b93021c416549b5f8b4b5497234619410db',
        (2, 3),
    ),
    'translation': (
        'pallets_jinja_task/task1559',
        'pallets/jinja',
        '896a62135bcc151f2997e028c5125bec2cb2431f',
        (1, 2),
    ),
    'methods': (
        'go_chi_task/task56',
        'go-chi/chi',
        '7f280968675bcc9f310008fc6b8abff0b923734c',
        (1, 5),
    ),
}
BRIEF = (
    'You share this checkout with one other developer implementing a different feature. '
    'Preserve concurrent changes. Work offline. Do not reset, commit, or reformat unrelated '
    'code. Run focused checks.\n\n'
)


# test_solo always passes a patch filename to git apply. An empty diff would
# fail before running tests; add a non-code marker for the negative control.
BASE = """diff --git a/.peerbench-base b/.peerbench-base
new file mode 100644
--- /dev/null
+++ b/.peerbench-base
@@ -0,0 +1 @@
+base
"""


def load(args):
    repo = args.cooperbench.resolve()
    git = ['git', '-C', repo]
    if (
        cooperbench.__version__ != '0.0.29'
        or subprocess.check_output([*git, 'rev-parse', 'HEAD'], text=True).strip() != DATASET
    ):
        raise ValueError('Expected cooperbench==0.0.29 and the pinned dataset')
    subprocess.run([*git, 'diff', '--quiet', 'HEAD', '--', 'dataset'], check=True)
    pool, project, rev, features = CASES[args.case]
    args.scenario = 'cooper'
    tasks = {
        f'feature{n}': (repo / 'dataset' / pool / f'feature{n}' / 'feature.md').read_text()
        for n in features
    }
    brief = BRIEF
    if len(features) == 3:
        brief = brief.replace('one other developer', 'two other developers')
    return Scenario(project, rev, DATASET, brief, tasks, ['git', 'status', '--short'], ())


async def snapshot_patch(args):
    # The trial's diagnostic git diff omits new files. Reconstruct the full
    # shared patch from both snapshots, never unpacking agent output on host.
    out = args.output
    cmd = docker(args, out / 'source.tar', [(out / 'final.tar', '/final.tar')])
    await capture(
        [
            *cmd,
            args.image,
            'bash',
            '-ec',
            """
        mkdir base final
        tar xf /source.tar -C base
        tar xf /final.tar -C final
        git init -q base
        git -C base add -f .
        tree=$(git -C base write-tree)
        export GIT_DIR=/tmp/base/.git GIT_WORK_TREE=/tmp/final
        cd final
        git add -A
        git diff --cached --binary --no-renames "$tree"
    """,
        ],
        out / 'shared.patch',
    )


def evaluate_pair(args, candidate, features):
    # CooperBench 0.0.29 exposes no Docker isolation options. In this single-
    # trial CLI only, constrain its Docker launch, not its runner or grading.
    start = ContainerCollection.run

    def offline(client, *pos, **kwargs):
        return start(
            client,
            *pos,
            **kwargs,
            network_disabled=True,
            security_opt=['no-new-privileges'],
            cap_drop=['ALL'],
            pids_limit=768,
            mem_limit='12g',
            nano_cpus=6_000_000_000,
            volumes={str(args.wheels.resolve(strict=True)): {'bind': '/wheels', 'mode': 'ro'}},
            environment={
                'PIP_NO_INDEX': '1', 'PIP_FIND_LINKS': '/wheels', 'npm_config_offline': 'true',
            },
        )

    pool = CASES[args.case][0]
    name, number = pool.split('/task')
    with patch.object(ContainerCollection, 'run', offline):
        # test_solo is the package's *one-patch* evaluator. All agents
        # already edited that same tree; there are no branches to merge.
        result = cooperbench.test_solo(
            name,
            int(number),
            *features,
            patch=candidate,
            dataset_dir=args.cooperbench / 'dataset',
            backend='docker',
        )
    if result.get('error'):
        raise RuntimeError(result['error'])
    marker = 'Running Go tests...' if name == 'go_chi_task' else 'Running tests...'
    if name == 'react_hook_form_task':
        marker = 'jest --config'
    for key in ('feature1', 'feature2'):
        output = result[key]['test_output']
        if marker not in output:
            raise RuntimeError(f'{key} grader did not reach tests: {output[-500:]}')
    return result


def evaluate(args, candidate):
    # CooperBench 0.0.29 grades two suites per call. Use the identical shared
    # patch throughout, and require the repeated suite to agree, not two votes.
    features = CASES[args.case][3]
    result = evaluate_pair(args, candidate, features[:2])
    if len(features) == 3:
        extra = evaluate_pair(args, candidate, (features[0], features[2]))
        if result['feature1']['passed'] != extra['feature1']['passed']:
            raise RuntimeError('Inconsistent repeated suite; regrade the saved patch')
        result['feature3'] = extra['feature2']
        result['repeat_feature1'] = extra['feature1']
    return result


def grade(args):
    out = args.output
    result = evaluate(args, out / 'shared.patch')
    (out / 'cooperbench.json').write_text(json.dumps(result, indent=2))
    features = CASES[args.case][3]
    scores = {f'feature{n}': result[f'feature{i}']['passed'] for i, n in enumerate(features, 1)}
    rows = [
        json.loads(line)
        for ledger in out.glob('*/usage.jsonl')
        for line in ledger.read_text().splitlines()
    ]
    meta = json.loads((out / 'run.json').read_text())
    summary = {
        'case': args.case,
        'mode': meta['mode'],
        'tool': meta.get('tool'),
        'auth': meta.get('auth', 'api'),
        'usd_basis': 'api_equivalent' if meta.get('auth') == 'chatgpt' else 'api',
        'scores': scores,
        'passed': all(scores.values()),
        'calls': len(rows),
        'usd': round(sum(r['usd'] for r in rows), 6),
        'agent_wall_s': max(float(f.read_text()) for f in out.glob('*/elapsed')),
    }
    (out / 'score.json').write_text(json.dumps(summary, indent=2))
    print(json.dumps(summary), flush=True)


def main(args):
    spec = load(args)
    if args.mode == 'check':
        ref = args.cooperbench / 'dataset' / CASES[args.case][0] / 'combined.patch'
        for label, candidate, expected in [('base', BASE, False), ('combined', ref, True)]:
            result = evaluate(args, candidate)
            scores = [result[f'feature{i}']['passed'] for i in range(1, len(spec.tasks) + 1)]
            print(args.case, label, scores, flush=True)
            if any(score != expected for score in scores):
                raise ValueError(f'Unexpected {label} control result')
        return
    if args.mode != 'grade':
        args.source = args.sources / spec.repository.split('/')[1]
        asyncio.run(asyncio.wait_for(trial(args, spec), 1500))
        if not args.paid:
            return
    meta = json.loads((args.output / 'run.json').read_text())
    if (
        not meta['paid']
        or meta['mode'] not in ('peered', 'isolated', 'codex')
        or meta['revision'] != spec.revision
        or meta['reference'] != DATASET
    ):
        raise ValueError('Not a live shared-checkout trial of this case')
    for ticket in spec.tasks:
        folder = args.output / ticket
        if not (folder / 'elapsed').is_file() or (folder / 'unresolved').exists():
            raise ValueError(f'Incomplete ticket: {ticket}')
    asyncio.run(snapshot_patch(args))
    grade(args)


if __name__ == '__main__':
    os.umask(0o077)
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('mode', choices=['check', 'peered', 'isolated', 'codex', 'grade'])
    p.add_argument('case', choices=CASES)
    p.add_argument('--cooperbench', required=True, type=Path)
    p.add_argument('--sources', type=Path, help='Directory containing repository clones')
    p.add_argument('--output', type=Path)
    p.add_argument('--image')
    p.add_argument('--wheels', required=True, type=Path, help='Directory of offline build wheels')
    p.add_argument('--seccomp', type=Path)
    p.add_argument('--codex', type=Path)
    add_trial_options(p)
    args = p.parse_args()
    if args.chatgpt_helper and (not args.paid or args.mode in ('check', 'grade')):
        p.error('--chatgpt-helper requires a live --paid trial')
    if os.getuid() == 0:
        p.error('Run as a non-root user')
    if args.mode != 'check' and not (args.output and args.image):
        p.error('Specify --output and --image')
    if args.mode in ('peered', 'isolated', 'codex') and not (args.codex and args.sources):
        p.error('Trials require --codex and --sources')
    main(args)
