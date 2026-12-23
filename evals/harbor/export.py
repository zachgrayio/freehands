"""Export sanitized per-trial scores and metered usage from a completed run."""

import argparse
import csv
import hashlib
import json
import sys
from datetime import datetime
from pathlib import Path
from statistics import mean, median

from ..meter import CLAUDE, MODEL, token_cost

SUITES = {
    't': 'Terminal-Bench',
    'v': 'SWE-bench Verified',
    'r': 'SWE-Gen Rust',
    'f': 'FeatureBench Lite',
    's': 'SlopCodeBench',
}
ARMS = ('self', 'codex')


def arms_for(checks):
    solo = checks.get('model') in CLAUDE or ('dabstep' in checks and 'codex_version' not in checks)
    arms = ('self',) if solo else ARMS
    return (*arms, 'python') if 'python_freehand_version' in checks else arms


def seconds(stage):
    return (
        datetime.fromisoformat(stage['finished_at']) - datetime.fromisoformat(stage['started_at'])
    ).total_seconds()


def codex_version(folder, trial):
    version = trial['agent_info']['version']
    # Harbor 0.28 takes the first nonempty line of `codex --version`. In
    # SlopCodeBench this can be a PATH warning, not the CLI version line.
    if not str(version).startswith(
        'WARNING: proceeding, even though we could not create PATH aliases:'
    ):
        return version
    versions = set()
    for step in trial['step_results']:
        sessions = folder / 'steps' / step['step_name'] / 'agent' / 'sessions'
        (rollout,) = sessions.rglob('rollout-*.jsonl')
        with rollout.open() as f:
            header = json.loads(f.readline())
        if header['type'] != 'session_meta':
            raise ValueError(f'Missing Codex session metadata: {rollout}')
        versions.add(header['payload']['cli_version'])
    if len(versions) != 1:
        raise ValueError(f'Inconsistent Codex checkpoint versions: {versions}')
    return versions.pop()


def task_names(checks):
    if 'dabstep' in checks:
        from . import dabstep

        dabstep.validate(checks['dabstep'])
        if checks['dataset'] != dabstep.DATASET:
            raise ValueError('Unexpected DABstep dataset')
        return {key: f'adyen/{key}' for key in checks['dabstep']}

    matrix = checks.get('matrix', False)
    draw = Path(__file__).with_name('matrix.json' if matrix else 'selection.json').read_bytes()
    if hashlib.sha256(draw).hexdigest() != checks['selection_sha256']:
        raise ValueError('Selection hash mismatch')
    tasks = json.loads(draw)
    if not matrix:
        tasks = [x for suite in tasks['suites'].values() for x in suite['candidates']]
    return {x['id']: x['task'] for x in tasks}


def valid_checksum(checks, key, checksum):
    if 'dabstep' in checks:
        return checks['dabstep'][key]['checksum'] == checksum
    return all(c['status'] == 'ok' and c['checksum'] == checksum for c in checks['controls'][key].values())


def extract(root, *, partial=False):
    checks = json.loads((root / 'extended-checks.json').read_text())
    names = task_names(checks)
    dabstep = checks.get('dabstep')
    usage = [json.loads(line) for line in (root / 'usage.jsonl').read_text().splitlines()]
    plan = checks.get('auth') == 'chatgpt'
    if any((r.get('auth') == 'chatgpt') != plan for r in usage):
        raise ValueError('Meter authentication does not match the run plan')
    model = checks.get('model', MODEL)
    if any(r.get('model', MODEL) != model for r in usage):
        raise ValueError('Metered model does not match the run plan')
    arms = arms_for(checks)
    jobs = {f'{key}-{arm}' for key in checks['selected'] for arm in arms}
    actual = {f.name for f in (root / 'jobs').iterdir() if f.is_dir()}
    if (
        (root / 'unresolved').exists()
        or not actual <= jobs
        or (not partial and actual != jobs)
        or (partial and any(r['job'] not in actual for r in usage))
    ):
        raise ValueError('Incomplete or unmatched run')
    rows = []
    for key in checks['selected']:
        for arm in arms:
            job = f'{key}-{arm}'
            if job not in actual:
                continue
            (path,) = (root / 'jobs' / job).glob('*/result.json')
            trial = json.loads(path.read_text())
            parts = trial.get('step_results') or [trial]
            if (
                trial['task_name'] != names[key]
                or trial['exception_info']
                or not trial['reward_valid']
                or any(x['exception_info'] for x in parts)
                or not valid_checksum(checks, key, trial['task_checksum'])
            ):
                raise ValueError(f'Invalid trial: {job}')
            calls = [r for r in usage if r['job'] == job]
            if not calls:
                raise ValueError(f'Missing metered calls: {job}')
            metric = 'strict_pass_rate' if key.startswith('s') else 'reward'
            score = trial['verifier_result']['rewards'][metric]
            counts = {k: sum(c[k] for c in calls) for k in ('input', 'cached', 'write', 'output')}
            for k, field in [
                ('input', 'n_input_tokens'),
                ('cached', 'n_cache_tokens'),
                ('output', 'n_output_tokens'),
            ]:
                if counts[k] != sum(p['agent_result'][field] for p in parts):
                    raise ValueError(f'Usage mismatch for {job}: {k}')
            agent = trial['agent_info']
            # Preserve the original raw version field in historical CSVs.
            version = agent['version']
            if arm == 'python' and version != checks['python_freehand_version']:
                raise ValueError(f'Unexpected Python Freehand version for {job}')
            if arm == 'codex' and ('worker_sha256' in checks or 'freehands_sha256' in checks) and trial.get('step_results'):
                version = codex_version(path.parent, trial)
            meta = [(p['agent_result'].get('metadata') or {}) for p in parts]
            if arm == 'self' and any(
                m.get('tool', 'bash') != checks.get('tool', 'bash') for m in meta
            ):
                raise ValueError(f'Unexpected tool for {job}')
            rows.append(
                dict(
                    id=key,
                    suite='DABstep' if dabstep else SUITES[key[0]],
                    **({'difficulty': dabstep[key]['difficulty']} if dabstep else {}),
                    task=names[key],
                    arm=arm,
                    **({'auth': 'chatgpt', 'usd_basis': 'api_equivalent'} if plan else {}),
                    **(
                        {'tool': checks['tool'] if arm == 'self' else ''}
                        if 'tool' in checks
                        else {}
                    ),
                    version=version,
                    model=agent['model_info']['name'],
                    effort=trial['config']['agent']['kwargs']['reasoning_effort'],
                    metric=metric,
                    score=score,
                    checkpoints=len(parts),
                    execution_s=round(sum(seconds(p['agent_execution']) for p in parts), 4),
                    calls=len(calls),
                    **counts,
                    estimated_usd=round(sum(c['usd'] for c in calls), 7),
                    flat_usd=round(
                        token_cost(model, *counts.values()) if model in CLAUDE else
                        (10 * counts['input'] - 9 * counts['cached'] + 50 * counts['output']) / 1e6,
                        7,
                    ),
                    edits=sum(m['transcript_edits'] for m in meta) if arm == 'self' else None,
                )
            )
    if partial:
        return rows
    unit = 'API-equivalent USD' if plan else 'metered USD'
    print(f'All {unit}:', sum(c['usd'] for c in usage), file=sys.stderr)
    for job in sorted({c['job'] for c in usage} - jobs):
        print('Excluded:', job, sum(c['usd'] for c in usage if c['job'] == job), file=sys.stderr)
    return rows


def summarize(rows):
    arms = list(dict.fromkeys(r['arm'] for r in rows))
    if rows and rows[0]['suite'] == 'DABstep':
        for arm in arms:
            trials = [r for r in rows if r['arm'] == arm]
            label = trials[0]['tool'] or arm
            for level in ('all', 'easy', 'hard'):
                scores = [r['score'] for r in trials if level == 'all' or r['difficulty'] == level]
                if scores:
                    print(f'DABstep {label} {level}: {sum(scores):g}/{len(scores)} ({mean(scores):.1%})',
                          file=sys.stderr)
        return
    for suite in [None, *SUITES.values()]:
        for arm in arms:
            x = [r for r in rows if r['arm'] == arm and (not suite or r['suite'] == suite)]
            if not x:
                continue
            print(
                suite or 'all',
                arm,
                len(x),
                'sum score',
                round(sum(r['score'] for r in x), 5),
                'USD, flat, sec, calls, input, cache, write, output:',
                *(
                    round(sum(r[k] for r in x), 5)
                    for k in (
                        'estimated_usd',
                        'flat_usd',
                        'execution_s',
                        'calls',
                        'input',
                        'cached',
                        'write',
                        'output',
                    )
                ),
                'med cost/time',
                *(round(median(r[k] for r in x), 4) for k in ('estimated_usd', 'execution_s')),
                file=sys.stderr,
            )
    by_task = {(r['id'], r['arm']): r for r in rows}
    for arm in arms:
        if arm == 'self':
            continue
        for k in ('estimated_usd', 'execution_s', 'input', 'score'):
            deltas = [by_task[r['id'], 'self'][k] - r[k] for r in rows if r['arm'] == arm]
            print(
                k,
                f'self vs {arm} lower/equal/higher',
                sum(x < 0 for x in deltas),
                deltas.count(0),
                sum(x > 0 for x in deltas),
                'mean diff',
                mean(deltas),
                file=sys.stderr,
            )


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('run', type=Path)
    rows = extract(parser.parse_args().run)
    summarize(rows)
    writer = csv.DictWriter(sys.stdout, fieldnames=rows[0], lineterminator='\n')
    writer.writeheader()
    writer.writerows(rows)
