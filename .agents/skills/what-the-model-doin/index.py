"""Index Freehands tool evidence locally. Never print commands or output bodies."""

import argparse
import json
import os
import re
from collections import Counter
from pathlib import Path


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


def legacy_language(path):
    # Older events lack a provider. Only infer one for a single-tool session.
    journal = path.with_name('journal.jsonl')
    if journal.is_file() and not journal.is_symlink():
        names = {r['tool'] for r in records(journal) if r.get('role') == 'tool' and r.get('tool')}
        if names:
            return names.pop() if len(names) == 1 else 'unknown'
    transcript = path.with_name('transcript.json')
    if transcript.is_file() and not transcript.is_symlink():
        names = {it['name'] for it in json.loads(transcript.read_bytes())['items']
                 if it.get('type') == 'function_call'}
        if len(names) == 1:
            return names.pop()
    return 'unknown'


def peer_calls(sid, path):
    run = path.parents[1] / 'run.json'
    meta = json.loads(run.read_bytes()) if run.is_file() and not run.is_symlink() else {}
    if meta.get('paid') is False:
        return
    lang = meta.get('tool') or meta.get('backend') or 'unknown'
    pending = {}
    for r in records(path):
        params = r.get('params', {})
        if params.get('sessionId') != sid:
            continue
        u = params['update']
        key = u.get('toolCallId')
        if u['sessionUpdate'] == 'tool_call':
            pending[key] = u['rawInput'].get('code')
        elif key in pending and 'rawOutput' in u:
            code = pending.pop(key)
            if code:
                yield lang, code, u['rawOutput'].get('exitCode'), key, None


def calls(sid, path):
    """Yield (language, command, exit, capture basename or ACP key, bytes)."""
    if path.parent.name != sid:
        yield from peer_calls(sid, path)
        return
    fallback = None
    for r in records(path):
        if r.get('kind') not in ('tool_call', 'notebook_job'):
            continue
        d = r['data']
        name = Path(d['output_file']).name
        code = d.get('command', '')
        if name.startswith('user-') or not code.strip():
            continue
        if d.get('action') in ('help', 'stack', 'pop'):
            continue
        # Container paths in the event are not host paths.
        out = path.parent / 'outputs' / name
        size = None
        if not out.parent.is_symlink() and not out.is_symlink() and out.is_file():
            size = out.stat().st_size
        lang = 'job' if r['kind'] == 'notebook_job' else d.get('provider')
        if not lang:
            fallback = fallback or legacy_language(path)
            lang = fallback
        yield lang, code, d['exit_code'], name, size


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
        if not prefix and any(p.startswith('scripted-') for p in log.parts):
            continue
        if log.is_file() and not log.is_symlink():
            # Resumed runs can retain multiple copies of the same session.
            if sid not in logs or log.stat().st_size > logs[sid].stat().st_size:
                logs[sid] = log
    if prefix and len(logs) != 1:
        parser.error(f'{len(logs)} matching sessions; supply a unique ID')
    found = False
    for sid, log in sorted(logs.items()):
        counts = Counter()
        captures = 0
        for lang, _, _, _, size in calls(sid, log):
            counts[lang] += 1
            captures += size is not None
        if counts:
            found = True
            print(json.dumps(dict(id=sid, log=str(log), counts=counts, captures=captures)))
    if not found:
        parser.error('no recorded tool calls; check RUNS or the session ID')


if __name__ == '__main__':
    main()
