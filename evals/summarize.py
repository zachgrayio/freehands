"""Extract sanitized metrics, then compare the same tasks in all five arms.

python evals/summarize.py --extract ~/harbor-runs/freehand-rust-9 > evals/results.json
python evals/summarize.py > evals/tables.md
"""
import argparse
from datetime import datetime
import json
from math import sqrt
from pathlib import Path
from random import Random
from statistics import mean

ARMS = ['rust-self', 'rust-api', 'assistant1-self', 'assistant1-api', 'codex']


def measurement(path,data):
    agent = data.get('agent_result') or {}
    meta = agent.get('metadata') or {}
    rewards = (data.get('verifier_result') or {}).get('rewards') or {}
    error = (data.get('exception_info') or {}).get('exception_type')
    stage = data.get('agent_execution') or {}
    duration = None
    if stage.get('started_at') and stage.get('finished_at'):
        duration = (datetime.fromisoformat(stage['finished_at']) -
                    datetime.fromisoformat(stage['started_at'])).total_seconds()
    if not error and (duration is None or 'reward' not in rewards or not agent.get('n_input_tokens')):
        raise ValueError(f'Missing measurements for {path}')
    output = path.parent / 'verifier' / 'test-stdout.txt'
    missing_uv = output.exists() and 'uv: command not found' in output.read_text(errors='replace')
    return dict(
        verifier_missing_uv=missing_uv,
        passed=rewards.get('reward', 0) >= 1, error=error,
        seconds=duration, input=agent.get('n_input_tokens'),
        cached=agent.get('n_cache_tokens'), output=agent.get('n_output_tokens'),
        edits=meta.get('transcript_edits'), sync_ms=meta.get('sync_ms_total'),
        calls=meta.get('turns'), tools=meta.get('tool_calls'),
    )


def diagnostic(root):
    """Keep post-fix samples separate. Record the actual gap between model calls."""
    rows = {}
    for path in sorted(root.glob('rust-*/*/*/result.json')):
        arm = path.parents[2].name
        data = json.loads(path.read_text())
        task = data['task_name']
        row = measurement(path,data)
        record = next(path.parent.glob('agent/rust/sessions/*/events.jsonl'))
        events = [json.loads(line) for line in record.read_text().splitlines()]
        tools = [e['data']['duration_s'] for e in events if e['kind']=='tool_call']
        row['longest_tool_s'] = max(tools,default=0)
        row['websocket_closed'] = any(e['kind']=='api_error' and 'WebSocket closed' in e['data']['error'] for e in events)
        rows.setdefault(arm,{})[task]=row
    if not rows:
        raise ValueError('No diagnostic trials found')
    return rows


def extract(root, reference):
    tasks = sorted(p.name for p in (root / 'tasks').iterdir() if p.is_dir())
    if len(tasks) != 9:
        raise ValueError('Expected nine tasks in this comparison')
    results = {}
    for arm in ARMS:
        runs = [root] if arm.startswith('rust-') else [reference / s for s in ('smoke3', 'rest7')]
        records = {}
        for run in runs:
            for path in sorted((run / arm).glob('*/*/result.json')):
                data = json.loads(path.read_text())
                name = data['task_name']
                if name not in tasks:
                    continue
                if name in records:
                    raise ValueError(f'Duplicate result {name} for {arm}')
                records[name] = measurement(path,data)
        if set(records) != set(tasks):
            raise ValueError(f'{arm} missing {set(tasks) - set(records)}')
        results[arm] = records
    return results


def cost(r):
    cached = r['cached'] or 0
    return (10 * (r['input'] - cached) + cached + 50 * r['output']) / 1_000_000


def wilson(wins, n, z=1.96):
    center = (wins + z*z/2) / (n + z*z)
    margin = z * sqrt(wins*(1-wins/n) + z*z/4) / (n + z*z)
    return f'{center-margin:.0%}–{center+margin:.0%}'


def paired(diff):
    rng = Random(42)
    means = sorted(mean(rng.choices(diff, k=len(diff))) for _ in range(4000))
    return f'{mean(diff):+.3f} [{means[100]:+.3f}, {means[3900]:+.3f}]'


def table(results, tasks):
    print('| Arm | Pass | Wilson 95% | Exceptions | Measured | Flat $/task | Mean in | Mean out | Cache | Exec | Edits | Sync |')
    print('|---|' + '---:|'*11)
    for arm in ARMS:
        rows = [results[arm][t] for t in tasks]
        wins = sum(r['passed'] for r in rows)
        measured = [r for r in rows if not r['error']]
        n = len(rows)
        m = len(measured)
        hit = sum(r['cached'] or 0 for r in measured)/sum(r['input'] for r in measured)
        edits = sum(r['edits'] or 0 for r in measured)
        sync = mean(r['sync_ms'] or 0 for r in measured)/1000
        detail = f'{edits} | {sync:.2f}s' if arm != 'codex' else '— | —'
        print(f'| {arm} | {wins}/{n} ({wins/n:.0%}) | {wilson(wins,n)} | {n-m} | {m} | '
              f'${mean(map(cost,measured)):.3f} | {mean(r["input"] for r in measured):,.0f} | '
              f'{mean(r["output"] for r in measured):,.0f} | {hit:.1%} | '
              f'{mean(r["seconds"] for r in measured):.1f}s | {detail} |')


def report(results):
    tasks = sorted(results['rust-self'])
    clean = [t for t in tasks if all(not results[a][t]['error'] and not results[a][t]['verifier_missing_uv'] for a in ARMS)]
    print('## All tasks\n\nPass includes exceptions as failures. Resource means use measured runs only.\n')
    table(results,tasks)
    print('\n## Shared exception-free tasks\n\n' + ', '.join(clean) + '\n')
    table(results,clean)
    assessed = [t for t in tasks if not any(results[a][t]['verifier_missing_uv'] for a in ARMS)]
    print('''
## Sensitivity: omit tasks with a missing verifier runtime
''')
    table(results,assessed)
    print('\n## Paired differences (A minus B)\n\nAll exception-free pairs for each comparison. Mean [95% paired bootstrap interval].\n')
    print('| A | B | N | Flat cost Δ (USD) | Execution Δ (seconds) |\n|---|---|---:|---:|---:|')
    for a,b in [('rust-self','assistant1-self'),('rust-api','assistant1-api'),('rust-self','rust-api'),
                ('rust-self','codex'),('rust-api','codex')]:
        pairs = [(results[a][t],results[b][t]) for t in tasks if not (results[a][t]['error'] or results[b][t]['error'])]
        money = paired([cost(x)-cost(y) for x,y in pairs])
        seconds = paired([x['seconds']-y['seconds'] for x,y in pairs])
        print(f'| {a} | {b} | {len(pairs)} | {money} | {seconds} |')
    print('\n## Task results\n\n| Task | ' + ' | '.join(ARMS) + ' |\n|---|' + '---|'*len(ARMS))
    for task in tasks:
        cells = []
        for arm in ARMS:
            r = results[arm][task]
            status = 'PASS' if r['passed'] else 'FAIL'
            if r['verifier_missing_uv']:
                status = 'NO UV'
            cells.append(r['error'] or f'{status} · ${cost(r):.3f} · {r["seconds"]:.0f}s')
        print(f'| {task} | ' + ' | '.join(cells) + ' |')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    source = parser.add_mutually_exclusive_group()
    source.add_argument('--diagnostic', type=Path, help='Post-fix output directory')
    source.add_argument('--extract', type=Path, help='Rust output directory')
    parser.add_argument('--reference', type=Path, default=Path.home() / 'harbor-runs')
    args = parser.parse_args()
    if args.diagnostic:
        print(json.dumps(diagnostic(args.diagnostic),indent=2,sort_keys=True))
    elif args.extract:
        print(json.dumps(extract(args.extract, args.reference), indent=2, sort_keys=True))
    else:
        report(json.loads(Path(__file__).with_name('results.json').read_text()))
