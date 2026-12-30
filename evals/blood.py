"""Small paired Blood notebook trials. Without --run, only validate the fixture."""

import argparse
import asyncio
import csv
import json
import math
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

from .distribution import digest, distribution_files
from .meter import EFFORT, MODEL, Meter, check_plan, gateway

# Use public, immutable source rather than exposing a working tree to the agent.
REV = '0aed074323de8af9239768013ac1a1d32b780d4a'
FILES = {
    'src/session/mod.rs': ('Transcript', 'rollback_prefix', '.items', 'Vec<Value>',
                           r'\bToolPairs\b', r'\.into_iter\(',
                           ('accept', 'append', 'is_empty', 'rollback')),
    'src/agent/request/body.rs': ('Request', 'worker_tools', 'Option<', 'Interface::',
                                  r'\["type"\]', r'\bimpl Request \{',
                                  ('supports', 'remove', 'terminator', 'as_array_mut')),
    'src/shell/plugin.rs': ('Plugin', 'discover_with', '.sort_by_key(', '#[serde(',
                            r'\.push\(', r'\bstruct Registry\b',
                            ('sort_by_key', 'get_or_init', 'is_ascii_digit', 'join')),
    'src/bin/freehands/exec.rs': ('Args', 'execute', '.await', 'ensure!(',
                                  r'#\[arg\(', r'\.read_line\(',
                                  ('join_workspace', 'checkpoint', 'read_line', 'flush')),
}


def cases(root, batch=False):
    for path, (struct, function, a, b, x, y, methods) in FILES.items():
        source = subprocess.check_output(['git', 'show', f'{REV}:{path}'])
        file = root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(source)
        lines = source.decode().splitlines()
        queries = [
            (f'defining the struct {struct}', rf'\bstruct {struct}\b'),
            (f'declaring the function {function}', rf'\bfn {function}\('),
            (f'containing the literal `{a}`', re.escape(a)),
            (f'containing the literal `{b}`', re.escape(b)),
            (f'matching the regex `{x}`', x), (f'matching the regex `{y}`', y),
        ]
        if batch:
            for i, method in enumerate(methods):
                targets = [queries[i % 2], (f'calling the method {method}', rf'\.{method}\('),
                           queries[2 + i // 2]]
                numbers = [next(n for n, line in enumerate(lines, 1) if re.search(pat, line))
                           for _, pat in targets]
                descriptions = '; '.join(desc for desc, _ in targets)
                yield (f'Check {path} for these three sites: {descriptions}. For each, give the first '
                       'matching 1-based line number. Return only three comma-separated numbers in order.',
                       ','.join(map(str, numbers)))
            continue
        for desc, pattern in queries:
            number = next(i for i, line in enumerate(lines, 1) if re.search(pattern, line))
            yield f'In {path}, find the first line {desc}. Return only its 1-based line number.', number
        for token in (a, b):
            yield (f'How many lines in {path} contain `{token}` literally? Reply with just the count.',
                   sum(token in line for line in lines))


def cells(session):
    def read(path):
        if not path.resolve().is_relative_to(session.resolve()) or not path.is_file():
            raise ValueError('Invalid cell log')
        return path.read_text(errors='replace')

    for line in read(session / 'events.jsonl').splitlines():
        event = json.loads(line)
        if event['kind'] != 'tool_call':
            continue
        data = event['data']
        if data['provider'] != 'blood' or data['action'] not in ('eval', 'inspect'):
            continue
        failed = data['exit_code'] != 0
        output = read(session / 'outputs' / Path(data['output_file']).name) if failed else ''
        yield data['command'], failed, output.partition('\n')[0]


def metrics(attempts):
    rows = list(attempts)
    codes = [code for code, _, _ in rows]
    syntax = [msg.startswith('rejected syntax_error') for _, _, msg in rows]
    escapes = [bad and ('is not an escape' in msg or 'unknown literal escape' in msg)
               for bad, (_, _, msg) in zip(syntax, rows)]
    failed = [bad for _, bad, _ in rows]

    def count(pattern):
        return sum(bool(re.search(pattern, code)) for code in codes)

    return dict(cells=len(rows), first_syntax_ok=int(bool(rows) and not syntax[0]),
                first_ok=int(bool(rows) and not failed[0]), errors=sum(failed), syntax=sum(syntax),
                escapes=sum(escapes), first_escape=int(any(escapes[:1])),
                recovered=sum(a and not b for a, b in zip(failed, failed[1:])),
                raw=count(r'\br#*"'), reads=count(r'\bread(?:_many|_lines)?\s*\('),
                edits=count(r'\b(?:write|replace_once)\s*\('),
                commands=count(r'\bfh\.(?:run|parallel(?:_capture)?|argv)\s*\('),
                rg=count(r'\[\s*(?:r#*)?"rg"'),
                shell=count(r'(?<![.\w])shell\s*\(|\[\s*(?:r#*)?"(?:/bin/)?(?:ba)?sh"'))


async def trial(args, bridge, image, mounts, case, job):
    prompt, expected = case
    root = args.run / job
    root.mkdir()
    meter = Meter(root, job, None, args.budget, plan_helper=args.chatgpt_helper, expected_tool='blood')
    port = await meter.start(bridge)
    try:
        with tempfile.TemporaryDirectory() as tmp:
            start = time.monotonic()
            proc = await asyncio.create_subprocess_exec(
                'docker', 'run', '--rm', '--pull=never', '--read-only', '--tmpfs', '/tmp',
                '--cap-drop=ALL', '--security-opt=no-new-privileges', '--memory=1g', '--pids-limit=128',
                '--user', f'{os.getuid()}:{os.getgid()}', '-v', f'{tmp}:/home/agent',
                *mounts, '-w', '/work', '-e', 'HOME=/home/agent', '-e', 'FREEHANDS_SELF_CONTINUATION=1',
                '-e', 'OPENAI_API_KEY', '-e', f'OPENAI_BASE_URL=http://{bridge}:{port}/v1',
                image, 'timeout', '-k', '5', '120', '/opt/freehands', 'exec', '--json',
                '--home', '/home/agent/fh', '--auth', 'api', '--allow-private-http', '--memory', 'self',
                '--tool', 'blood', '--model', MODEL, '--effort', EFFORT, '--max-turns', '8', '--', prompt,
                env={'PATH': os.environ['PATH'], 'HOME': os.environ['HOME'], 'OPENAI_API_KEY': meter.token},
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
            stdout, stderr = await proc.communicate()
            seconds = round(time.monotonic() - start, 3)
            if meter.pending.exists() or not meter.ledger.exists():
                (root / 'worker.log').write_bytes(stderr)
                raise RuntimeError(f'Check usage and worker.log in {root} before proceeding')
            session, = (Path(tmp) / 'fh/sessions').iterdir()
            if not session.resolve().is_relative_to(Path(tmp).resolve()):
                raise ValueError('Invalid session directory')
            stats = metrics(cells(session))
    finally:
        await meter.runner.cleanup()
    usage = [json.loads(line) for line in meter.ledger.read_text().splitlines()]
    answer = json.loads(stdout)['answer'].strip() if not proc.returncode else ''
    correct = re.sub(r'\s*,\s*', ',', answer) == str(expected)
    return dict(complete=int(not proc.returncode), correct=int(correct), **stats,
                seconds=seconds, calls=len(usage),
                **{k: round(sum(u[k] for u in usage), 7) for k in ('input', 'cached', 'output', 'usd')})


async def run(args, tasks, fixture):
    check_plan(args.chatgpt_helper)
    bridge = gateway()
    image = subprocess.check_output(['docker', 'image', 'inspect', 'ubuntu:24.04', '-f', '{{.Id}}'],
                                    text=True).strip()
    bundles = [distribution_files(binary, 'blood') for binary in args.binary]
    hashes = [{k: digest(v) for k, v in files.items()} for files in bundles]
    if hashes[0]['freehands'] != hashes[1]['freehands']:
        raise ValueError('Use the same host in both arms')
    if args.run.resolve().is_relative_to(Path(__file__).resolve().parents[1]):
        raise ValueError('Keep private runs outside the checkout')
    args.run.mkdir(parents=True)
    meta = dict(model=MODEL, effort=EFFORT, image=image, rev=REV, bundles=hashes,
                repeats=args.repeats, batch=args.batch, helper=digest(args.chatgpt_helper))
    (args.run / 'setup.json').write_text(json.dumps(meta, indent=2))
    ca = Path('/etc/ssl/certs/ca-certificates.crt').resolve(strict=True)

    async def pair(rep, i):
        for arm in ((0, 1) if (rep + i) % 2 == 0 else (1, 0)):
            mounts = ['-v', f'{fixture}:/work:ro', '-v', f'{ca}:/etc/ssl/certs/ca-certificates.crt:ro']
            for name, path in bundles[arm].items():
                mounts.extend(['-v', f'{path}:/opt/{name}:ro'])
            job = f'{rep}-{i:02}-{arm}'
            result = await trial(args, bridge, image, mounts, tasks[i], job)
            row = dict(repeat=rep, task=i, arm=arm, **result)
            with (args.run / 'results.csv').open('a', newline='') as f:
                writer = csv.DictWriter(f, fieldnames=row)
                if not f.tell():
                    writer.writeheader()
                writer.writerow(row)
            print(job, result, flush=True)

    for rep in range(args.repeats):
        for start in range(0, len(tasks), args.jobs):
            batch = range(start, min(start + args.jobs, len(tasks)))
            # Drain outstanding requests before stopping on a failed trial.
            results = await asyncio.gather(*(pair(rep, i) for i in batch), return_exceptions=True)
            for result in results:
                if isinstance(result, BaseException):
                    raise result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--batch', action='store_true', help='16 three-site searches instead of 32 single queries')
    parser.add_argument('--run', type=Path)
    parser.add_argument('--binary', type=Path, nargs=2, metavar=('CONTROL', 'CANDIDATE'))
    parser.add_argument('--chatgpt-helper', type=Path)
    parser.add_argument('--budget', type=float, help='API-equivalent USD stop threshold per trial')
    parser.add_argument('--repeats', type=int, default=2)
    parser.add_argument('--jobs', type=int, default=1)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        tasks = list(cases(Path(tmp), args.batch))
        print(f'{len(tasks)} tasks, {args.repeats * len(tasks) * 2} trials')
        if args.run:
            if not (args.binary and args.chatgpt_helper and args.budget and math.isfinite(args.budget)
                    and args.budget > 0 and min(args.jobs, args.repeats) > 0):
                parser.error('Live trials require two binaries, helper, positive budget, repeats and jobs')
            asyncio.run(run(args, tasks, Path(tmp)))


if __name__ == '__main__':
    main()
