"""Read the retained Freehands pilot sessions; emit counts only, never conversation text."""

import argparse
import csv
import json
import re
import sys
from collections import Counter
from pathlib import Path

METER = re.compile(r'\[harness\] turn (\d+) \| context (\d+) / (\d+) tokens \| total in (\d+)')


def audit(jobs):
    events = Counter()
    rows = []
    for job in sorted(jobs.glob('*-self')):
        (result_path,) = job.glob('*/result.json')
        trial = json.loads(result_path.read_text())
        for step in trial.get('step_results') or [trial]:
            label = step.get('step_name', '')
            folder = result_path.parent
            if label:
                folder = folder / 'steps' / label
            (session,) = (folder / 'agent/rust/sessions').glob('*/session.json')
            meta = json.loads(session.read_text())
            history = json.loads(session.with_name('transcript.json').read_text())['items']
            meters = {}
            for item in history:
                if item.get('role') == 'developer':
                    match = METER.match(item['content'][0]['text'])
                    if match:
                        turn, size, window, total = map(int, match.groups())
                        meters[turn] = (size, window, total)
            journal = [
                json.loads(line)
                for line in session.with_name('journal.jsonl').read_text().splitlines()
            ]
            tools = [x for x in journal if x['role'] == 'tool']
            commands = [
                json.loads(x['arguments'])['command']
                for x in history
                if x['type'] == 'function_call'
            ]
            outputs = [x['output'] for x in history if x['type'] == 'function_call_output']
            intact = commands == [x['command'] for x in tools] and outputs == [
                x['output'] for x in tools
            ]
            log = [
                json.loads(line)
                for line in session.with_name('events.jsonl').read_text().splitlines()
            ]
            kinds = Counter(event['kind'] for event in log)
            events.update(kinds)
            calls = [event['data'] for event in log if event['kind'] == 'api_response']
            stats = step['agent_result']
            if (
                len(calls) != meta['calls']
                or len(tools) != kinds['tool_call']
                or sum(c['usage']['input_tokens'] for c in calls) != stats['n_input_tokens']
            ):
                raise ValueError(f'Incomplete trace: {job.name} {label}')
            if len(meters) != len(calls) or meta['context'] != calls[-1]['usage']['input_tokens']:
                raise ValueError(f'Expected complete baseline meters: {job.name} {label}')
            previous = None
            for i, call in enumerate(calls, 1):
                usage = call['usage']
                details = usage['input_tokens_details']
                count = usage['input_tokens']
                size, window, total = meters[i]
                rows.append(
                    {
                        'id': job.name.removesuffix('-self'),
                        'task': trial['task_name'],
                        'checkpoint': label,
                        'request': i,
                        'meter_input': size,
                        'meter_window': window,
                        'meter_total': total,
                        'session_tools': len(tools),
                        'input_tokens': count,
                        'delta': '' if previous is None else count - previous,
                        'cached_tokens': details['cached_tokens'],
                        'cache_write_tokens': details.get('cache_write_tokens'),
                        'output_tokens': usage['output_tokens'],
                        'server_compacted': call['server_compacted'],
                        'auto_enabled': meta['compaction']['enabled'],
                        'local_starts': kinds['compaction_start'],
                        'local_successes': kinds['compaction'],
                        'local_failures': kinds['compaction_failed'],
                        'session_edits': stats['metadata']['transcript_edits'],
                        'final_tools_intact': intact,
                    }
                )
                previous = count
    print('Events:', dict(events), file=sys.stderr)
    return rows


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('jobs', type=Path)
    rows = audit(parser.parse_args().jobs)
    writer = csv.DictWriter(sys.stdout, fieldnames=rows[0], lineterminator='\n')
    writer.writeheader()
    writer.writerows(rows)
