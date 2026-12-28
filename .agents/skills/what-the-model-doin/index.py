"""Index candidate notebook sessions. Never print commands or output bodies."""

import argparse
import json
import os
import re
from collections import Counter, defaultdict
from pathlib import Path

NOTEBOOKS = {'ocaml', 'javascript', 'starlark', 'cpp', 'sql', 'python'}


def records(path):
    with path.open('rb') as f:
        for line in f:
            try:
                yield json.loads(line)
            except ValueError:
                # An active session can have an incomplete final line.
                if line.endswith(b'\n'):
                    raise


def discover(root, prefix):
    # Personal sessions are opt-in. Never turn user input into a path.
    if prefix:
        local = Path(os.getenv('FREEHANDS_HOME', Path.home() / '.freehands')) / 'sessions'
        if local.is_dir():
            for entry in local.iterdir():
                if entry.name.startswith(prefix) and not entry.is_symlink():
                    yield entry.name, entry / 'events.jsonl'
    for directory, dirs, files in os.walk(root):
        path = Path(directory)
        if path.parts[-3:] == ('agent', 'rust', 'sessions'):
            for name in dirs:
                if name.startswith(prefix) and not (path / name).is_symlink():
                    yield name, path / name / 'events.jsonl'
            dirs.clear()
        elif 'wire.jsonl' in files and 'events.jsonl' in files:
            # PeerBench ACP exports start with initialize and session/new.
            # Modern exec summaries have no code; don't treat them as traces.
            log = path / 'events.jsonl'
            if log.is_symlink():
                continue
            handshake = records(log)
            header = next(handshake, {}).get('result') or {}
            if header.get('agentInfo', {}).get('name') != 'freehands':
                continue
            sid = (next(handshake, {}).get('result') or {}).get('sessionId')
            if sid and sid.startswith(prefix):
                yield sid, log


def legacy_evals(path):
    # Old events lacked provider/action. Match submitted code, not the session
    # default: Auto can change providers and inspect has no shared bindings.
    transcript = path.with_name('transcript.json')
    if not transcript.is_file() or transcript.is_symlink():
        return {}
    routes = defaultdict(set)
    for item in json.loads(transcript.read_bytes())['items']:
        if item.get('type') != 'function_call':
            continue
        try:
            args = json.loads(item['arguments'])
        except (KeyError, TypeError, ValueError):
            continue
        if isinstance(args, dict) and isinstance(args.get('code'), str):
            routes[args['code']].add((item.get('name'), args.get('action')))
    result = {}
    for code, pairs in routes.items():
        if len(pairs) == 1:
            lang, action = pairs.pop()
            if action == 'eval' and lang in NOTEBOOKS:
                result[code] = lang
    return result


def peer_calls(sid, path):
    run = path.parents[1] / 'run.json'
    meta = json.loads(run.read_bytes()) if run.is_file() and not run.is_symlink() else {}
    if meta.get('paid') is False:
        return
    lang = meta.get('tool') or meta.get('backend')
    if lang not in NOTEBOOKS:
        return
    pending = {}
    for r in records(path):
        params = r.get('params', {})
        if params.get('sessionId') != sid:
            continue
        u = params['update']
        key = u.get('toolCallId')
        if u['sessionUpdate'] == 'tool_call':
            args = u.get('rawInput') or {}
            if args.get('action') == 'eval':
                pending[key] = args.get('code')
        elif key in pending and 'rawOutput' in u:
            code = pending.pop(key)
            if code and u['rawOutput'].get('exitCode') == 0:
                yield lang, code, key, None


def evaluations(sid, path):
    if path.parent.name != sid:
        yield from peer_calls(sid, path)
        return
    fallback = None
    for r in records(path):
        if r.get('kind') != 'tool_call':
            continue
        d = r['data']
        name = Path(d['output_file']).name
        code = d.get('command', '')
        if name.startswith('user-') or d.get('exit_code') != 0 or not code.strip():
            continue
        lang, action = d.get('provider'), d.get('action')
        if lang is not None and lang not in NOTEBOOKS:
            continue
        if action is not None and action != 'eval':
            continue
        if lang is None or action is None:
            if fallback is None:
                fallback = legacy_evals(path)
            inferred = fallback.get(code)
            if not inferred or (lang and lang != inferred):
                continue
            lang = inferred
        # Container paths in the event are not host paths.
        out = path.parent / 'outputs' / name
        size = None
        if not out.parent.is_symlink() and not out.is_symlink() and out.is_file():
            size = out.stat().st_size
        yield lang, code, name, size


def calls(sid, path):
    """Candidate cells only. Reuse requires two successful evals in one provider."""
    cells = list(evaluations(sid, path))
    counts = Counter(cell[0] for cell in cells)
    return [cell for cell in cells if counts[cell[0]] >= 2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('session', nargs='?')
    args = parser.parse_args()
    prefix = (args.session or '').lower()
    uuid = 'xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx'
    if args.session is not None and not (
        8 <= len(prefix) <= len(uuid) and re.fullmatch(uuid[:len(prefix)].replace('x', '[0-9a-f]'), prefix)
    ):
        parser.error('expected a session ID or at least its first eight hex digits')
    root = Path(os.getenv('RUNS', Path.home() / 'benchmark-runs'))
    logs = {}
    for sid, log in discover(root, prefix):
        if any(p.startswith('scripted-') for p in log.parts):
            continue
        if log.is_file() and not log.is_symlink():
            # Resumed runs can retain multiple copies of the same session.
            if sid not in logs or log.stat().st_size > logs[sid].stat().st_size:
                logs[sid] = log
    if prefix and len(logs) != 1:
        parser.error(f'{len(logs)} matching sessions; supply a unique ID')
    found = False
    for sid, log in sorted(logs.items()):
        cells = calls(sid, log)
        if cells:
            counts = Counter(cell[0] for cell in cells)
            captures = sum(cell[3] is not None for cell in cells)
            found = True
            print(json.dumps(dict(id=sid, log=str(log), counts=counts, captures=captures)))
    if not found:
        parser.error('no qualifying notebook cells; need two successful evals in one provider')


if __name__ == '__main__':
    main()
