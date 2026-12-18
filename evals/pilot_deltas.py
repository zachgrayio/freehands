"""Paired SELF minus Codex deltas from a sanitized Harbor pilot CSV (offline)."""

import argparse
import csv
import random
from collections import defaultdict
from pathlib import Path
from statistics import median

METRICS = ('time_s', 'meter_usd', 'paper_usd', 'input', 'output')


def measurements(row):
    i, c, w, o = (int(row[k]) for k in ('input', 'cached', 'write', 'output'))
    # The paper's short-context GPT-6-Astra rates, not a GPT-6.3 invoice.
    # A cache write is a subset of noncached input, not additional input.
    if min(i - c - w, c, w, o) < 0:
        raise ValueError('Inconsistent cache counters')
    paper = (10 * (i - c - w) + c + 12.5 * w + 50 * o) / 1e6
    return float(row['execution_s']), float(row['estimated_usd']), paper, i, o


def paired(path):
    groups = defaultdict(dict)
    with path.open(newline='') as f:
        for row in csv.DictReader(f):
            key, arm = row['id'], row['arm']
            if arm in groups[key]:
                raise ValueError(f'Duplicate trial: {key}-{arm}')
            groups[key][arm] = row
    if not groups:
        raise ValueError('No trials')
    settings = set()
    for key, arms in groups.items():
        if set(arms) != {'self', 'codex'}:
            raise ValueError(f'Unpaired task: {key}')
        a, b = arms['self'], arms['codex']
        if any(a[k] != b[k] for k in ('task', 'suite', 'effort', 'model', 'metric')):
            raise ValueError(f'Unmatched task or model: {key}')
        settings.add((a['model'], a['effort']))
        if len(settings) > 1:
            raise ValueError('Do not pool different models or reasoning efforts')
        yield key, a['suite'], measurements(a), measurements(b)


def totals(rows):
    return tuple(tuple(map(sum, zip(*(r[j] for r in rows)))) for j in (2, 3))


def delta(a, b):
    return 100 * (a / b - 1)


def report(path, tasks):
    rows = list(paired(path))
    suites = defaultdict(list)
    for row in rows:
        suites[row[1]].append(row)
    print('SELF relative to Codex; negative = less time, cost, or tokens')
    print(f'{"Group":23} {"N":>3}', *(f'{k:>10}' for k in METRICS))
    means = []
    for suite, group in suites.items():
        a, b = totals(group)
        means.append((suite, suite, [v / len(group) for v in a], [v / len(group) for v in b]))
    for label, group in [('All tasks', rows), *suites.items(), ('Equal suite means', means)]:
        a, b = totals(group)
        print(f'{label:23} {len(group):3}', *(f'{delta(x, y):+9.1f}%' for x, y in zip(a, b)))
    if tasks:
        for key, _, a, b in rows:
            print(f'{key:23}   1', *(f'{delta(x, y):+9.1f}%' for x, y in zip(a, b)))
    print('\nTotals, paired wins and descriptive 95% task-bootstrap intervals:')
    a, b = totals(rows)
    rng = random.Random(42)
    samples = [totals(rng.choices(rows, k=len(rows))) for _ in range(4000)]
    for j, name in enumerate(METRICS):
        ratios = [delta(x[j], y[j]) for _, _, x, y in rows]
        boot = sorted(delta(x[j], y[j]) for x, y in samples)
        print(
            f'{name:10} {a[j]:,.2f} vs {b[j]:,.2f}  '
            f'{delta(a[j], b[j]):+.1f}% [{boot[100]:+.1f}%, {boot[3899]:+.1f}%]  '
            f'median pair {median(ratios):+.1f}%  lower {sum(v < 0 for v in ratios)}/{len(rows)}'
        )


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        'csv', type=Path, nargs='?', default=Path(__file__).with_name('native-linux-high.csv')
    )
    parser.add_argument('--tasks', action='store_true')
    args = parser.parse_args()
    report(args.csv, args.tasks)
