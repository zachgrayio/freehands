"""Audit local Harbor control pairs against the frozen draw. No model calls."""

import argparse
import hashlib
import json
import tomllib
from pathlib import Path


def control(jobs, candidate, agent, steps):
    key = candidate['id']
    paths = list((jobs / f'{key}-{agent}').glob('*/result.json'))
    if not paths:
        return {'status': 'pending'}
    if len(paths) != 1:
        raise ValueError(f'Ambiguous trial for {key}-{agent}')
    trial = json.loads(paths[0].read_text())
    if trial['task_name'] != candidate['task'] or trial['config']['agent']['name'] != agent:
        raise ValueError(f'Unexpected task or agent for {key}-{agent}')
    result = {'checksum': trial['task_checksum']}
    rewards = (trial['verifier_result'] or {}).get('rewards') or {}
    scores = [rewards.get('reward')]
    if trial.get('step_results'):
        scores = [
            ((step.get('verifier_result') or {}).get('rewards') or {}).get('strict_pass_rate')
            for step in trial['step_results']
        ]
    for part in [trial, *(trial.get('step_results') or [])]:
        if part['exception_info']:
            return dict(result, status=part['exception_info']['exception_type'], scores=scores)
    expected = 1 if agent == 'oracle' else 0
    ok = (
        trial.get('reward_valid') is True
        and all(s == expected for s in scores)
        and len(scores) == steps
    )
    return dict(result, status='ok' if ok else 'check', scores=scores)


def report(jobs, extended=False):
    data = Path(__file__).with_name('selection.json').read_bytes()
    draw = json.loads(data)
    out = {'selection_sha256': hashlib.sha256(data).hexdigest(), 'controls': {}, 'selected': []}
    if extended:
        plan = json.loads(Path(__file__).with_name('extension.json').read_text())
        if (
            plan['selection_sha256'] != out['selection_sha256']
            or sum(plan['quotas'].values()) != plan['target']
        ):
            raise ValueError('Extension does not match frozen draw')
        for name, count in plan['quotas'].items():
            draw['suites'][name]['quota'] = count
    for suite in draw['suites'].values():
        left = suite['quota']
        for candidate in suite['candidates']:
            if not left:
                break
            key = candidate['id']
            steps = 1
            if (jobs / f'{key}-oracle').exists():
                path = jobs.parent / 'tasks' / candidate['task'].split('/')[1] / 'task.toml'
                config = tomllib.loads(path.read_text())
                # Oracle and nop can pass even when the benchmark agent cannot start.
                if config.get('environment', {}).get('mcp_servers'):
                    out.setdefault('excluded', {})[key] = 'Rust Harbor bridge lacks MCP support'
                    continue
                if key.startswith('s'):
                    steps = len(config['steps'])
            pair = {a: control(jobs, candidate, a, steps) for a in ('oracle', 'nop')}
            out['controls'][key] = pair
            if any(c['status'] == 'pending' for c in pair.values()):
                left -= 1  # Never promote a reserve ahead of a pending control.
            elif all(c['status'] == 'ok' for c in pair.values()):
                if (
                    not pair['oracle']['checksum']
                    or pair['oracle']['checksum'] != pair['nop']['checksum']
                ):
                    raise ValueError(f'Mismatched control inputs: {key}')
                out['selected'].append(key)
                left -= 1
    out['ready'] = len(out['selected']) == sum(s['quota'] for s in draw['suites'].values())
    return out


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('jobs', type=Path)
    parser.add_argument('--extended', action='store_true')
    args = parser.parse_args()
    result = report(args.jobs, args.extended)
    print(json.dumps(result, indent=2))
    raise SystemExit(0 if result['ready'] else 1)
