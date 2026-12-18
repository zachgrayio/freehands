"""Export native Linux sample trials without commands, prompts or machine paths."""

import argparse
import csv
import json
import sys
from datetime import datetime
from pathlib import Path
from statistics import mean

from summarize import cost, measurement

ARMS = ('self', 'api', 'codex')
TASKS = (
    'build-cython-ext',
    'chess-best-move',
    'configure-git-webserver',
    'log-summary-date-ranges',
    'polyglot-c-py',
    'qemu-alpine-ssh',
    'qemu-startup',
    'regex-log',
    'sqlite-with-gcov',
)


def extract(root):
    rows = []
    for rnd in (1, 2):
        for task in TASKS:
            triple = []
            for arm in ARMS:
                job = root / f'{rnd}-{task}-{arm}'
                (path,) = job.glob('*/result.json')
                data = json.loads(path.read_text())
                agent = data['agent_info']
                kwargs = data['config']['agent']['kwargs']
                assert agent['name'] in ({'codex'} if arm == 'codex' else {'freehand-rust', 'freehands'})
                assert kwargs.get('memory_mode', 'codex') == arm
                assert data['task_name'].split('/')[-1] == task
                m = measurement(path, data)
                stage = data['agent_setup']
                setup = (
                    datetime.fromisoformat(stage['finished_at'])
                    - datetime.fromisoformat(stage['started_at'])
                ).total_seconds()
                reward = ((data.get('verifier_result') or {}).get('rewards') or {}).get('reward')
                status = (
                    'setup_error'
                    if m['error'] and not data['agent_execution']
                    else 'exception'
                    if m['error']
                    else 'missing_uv'
                    if m['verifier_missing_uv']
                    else 'pass'
                    if m['passed']
                    else 'fail'
                )
                triple.append(
                    dict(
                        round=rnd,
                        task=task,
                        arm=arm,
                        version=agent['version'],
                        model=agent['model_info']['name'],
                        effort=kwargs['reasoning_effort'],
                        status=status,
                        reward=reward,
                        setup_s=round(setup, 3),
                        flat_usd=f'{cost(m):.6f}' if m['input'] else None,
                        **m,
                    )
                )
            matched = all(r['status'] in ('pass', 'fail') for r in triple)
            rows.extend(dict(r, matched=matched) for r in triple)
    return rows


def summary(rows):
    for arm in ARMS:
        all_arm = [r for r in rows if r['arm'] == arm]
        paired = [r for r in all_arm if r['matched']]
        print(
            arm,
            'raw',
            sum(r['passed'] for r in all_arm),
            '/',
            len(all_arm),
            'matched',
            sum(r['passed'] for r in paired),
            '/',
            len(paired),
            'flat, input, output, seconds:',
            *(
                round(mean(float(r[k]) for r in paired), 4)
                for k in ('flat_usd', 'input', 'output', 'seconds')
            ),
            'total measured flat',
            round(sum(float(r['flat_usd'] or 0) for r in all_arm), 4),
            file=sys.stderr,
        )


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('jobs', type=Path)
    rows = extract(parser.parse_args().jobs)
    summary(rows)
    writer = csv.DictWriter(sys.stdout, fieldnames=rows[0], lineterminator='\n')
    writer.writeheader()
    writer.writerows(rows)
