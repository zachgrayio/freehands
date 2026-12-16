"""Check the recorded native pilot offline. Does not construct prompts or call a model."""

import argparse
import csv
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def read(name):
    with (ROOT / name).open(newline='', encoding='utf-8') as f:
        return list(csv.DictReader(f))


def replay(threshold):
    sessions = defaultdict(list)
    tasks = {r['id']: r for r in read('native-linux-pilot.csv') if r['arm'] == 'self'}
    for row in read('native-linux-context.csv'):
        sessions[row['id'], row['checkpoint']].append(row)
    calls = sum(map(len, sessions.values()))
    tools = sum(int(rows[0]['session_tools']) for rows in sessions.values())
    print(f'{len(tasks)} tasks / {len(sessions)} sessions / {calls} requests / {tools} tool calls')
    if (len(tasks), len(sessions), calls, tools) != (26, 33, 459, 426):
        raise ValueError('Incomplete pilot')
    print('ID  Step           Calls    Peak  First input above threshold  Task')
    largest = (0, '', 0)
    totals = defaultdict(int)
    for (key, step), rows in sorted(sessions.items()):
        counts = [int(r['input_tokens']) for r in rows]
        cumulative = 0
        for i, (r, n) in enumerate(zip(rows, counts), 1):
            cumulative += n
            delta = n - counts[i - 2] if i > 1 else 0
            if (
                int(r['request']) != i
                or int(r['meter_input']) != n
                or int(r['meter_total']) != cumulative
                or int(r['meter_window']) != 272_000
                or delta != int(r['delta'] or 0)
                or delta < 0
                or r['task'] != tasks[key]['task']
                or r['final_tools_intact'] != 'True'
                or r['server_compacted'] != 'False'
                or r['auto_enabled'] != 'False'
                or any(int(r[k]) for k in ('local_starts', 'local_successes', 'local_failures'))
            ):
                raise ValueError(f'Unexpected baseline: {key} {step} request {i}')
            largest = max(largest, (delta, key, i))
        totals[key] += cumulative
        crossing = next((f'#{i} ({n:,})' for i, n in enumerate(counts, 1) if n > threshold), '-')
        print(
            f'{key:3} {step or "-":14} {len(rows):5} {max(counts):7,}  {crossing:27}  {rows[0]["task"]}'
        )
    if totals != {k: int(r['input']) for k, r in tasks.items()}:
        raise ValueError('Request totals differ from the paired pilot CSV')
    growth, task, i = largest
    print(f'Largest next-request increase: {task} #{i - 1} -> #{i}: +{growth:,}')
    print('All meters matched the previous API response. No observed compaction or context drops.')
    print(f'{threshold:,} is a diagnostic cutoff for measured inputs, NOT the original policy.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--threshold', type=int, default=64_000)
    replay(parser.parse_args().threshold)
