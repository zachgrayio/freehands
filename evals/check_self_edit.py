"""Exercise SELF edits in t7 with a scripted loopback provider. No API or grader."""

import argparse
import asyncio
import json
import os
import tempfile
import tomllib
from pathlib import Path

from aiohttp import web

if __package__:
    from .notebook import cargo_worker
else:
    from notebook import cargo_worker

ROOT = Path(__file__).resolve().parents[1]
# Read the shipped checkout (not tests or solutions) and retain only a note.
READ = (
    'cd /app/sglang && find python/sglang/srt -type f -name "*.py" | LC_ALL=C sort | head -c 24000'
)
EDIT = """python3 - <<'PYCODE'
import json, os, pathlib
p = pathlib.Path(os.environ['FREEHANDS_SESSION']) / 'transcript.json'
d = json.loads(p.read_text())
x, = [x for x in d['items'] if x.get('type') == 'function_call_output']
x['output'] = 'Inspected SGLang runtime file list; rerun listing if needed.'
p.write_text(json.dumps(d))
print('edit complete')
PYCODE"""


async def main(task, tool):
    config = tomllib.loads((task / 'task.toml').read_text())
    if config['task']['name'] != 'terminal-bench/sglang-qwen-burst':
        raise ValueError('Expected the pinned t7 task directory')
    requests = []

    async def respond(request):
        ws = web.WebSocketResponse()
        await ws.prepare(request)
        async for msg in ws:
            req = msg.json()
            i = len(requests)
            requests.append(req)
            if i < 2:
                args = {'description': ['List runtime files', 'Trim listing'][i]}
                if tool == 'ocaml':
                    # The second cell requires the live binding created by the first.
                    args['action'] = 'eval'
                    args['code'] = [
                        (
                            'let shell = let f s = run "bash" ["-c"; s] in '
                            f'ignore (f {{|{READ}|}}); f;;'
                        ),
                        f'shell {{|{EDIT}|}};;',
                    ][i]
                else:
                    args['command'] = [READ, EDIT][i]
                item = {
                    'type': 'function_call',
                    'name': tool,
                    'call_id': f'call{i}',
                    'arguments': json.dumps(args),
                }
            else:
                item = {
                    'type': 'message',
                    'role': 'assistant',
                    'content': [{'type': 'output_text', 'text': 'Done'}],
                }
            # Synthetic telemetry, not tokenization. The first reading is t7's peak.
            usage = {'input_tokens': [113591, 119591, 113900][i], 'output_tokens': 50}
            await ws.send_json(
                {
                    'type': 'response.completed',
                    'response': {'id': f'r{i}', 'output': [item], 'usage': usage},
                }
            )
        return ws

    app = web.Application()
    app.router.add_get('/v1/responses', respond)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, '127.0.0.1', 0).start()
        env = {
            'PATH': os.environ['PATH'],
            'HOME': os.environ['HOME'],
            'PYTHONPATH': str(ROOT),
            'FREEHANDS_WORKER': str(cargo_worker()),
            'FREEHANDS_METER_PORT': str(runner.addresses[0][1]),
            'FREEHANDS_METER_TOKEN': 'loopback-test',
            'OPENAI_API_KEY': 'loopback-test',
        }
        with tempfile.TemporaryDirectory() as tmp:
            docker = Path(tmp) / 'docker'
            docker.mkdir()
            env['DOCKER_CONFIG'] = str(docker)
            proc = await asyncio.create_subprocess_exec(
                'harbor',
                'run',
                '-p',
                str(task),
                '-a',
                'evals.harbor_agent:RustAgent',
                '-n',
                '1',
                '-r',
                '0',
                '-m',
                'openai/gpt-6.3-astra',
                '--ak',
                'memory_mode=self',
                '--ak',
                f'tool={tool}',
                '--ak',
                'max_turns=3',
                '--disable-verification',
                '-o',
                tmp,
                '--job-name',
                'edit',
                env=env,
                cwd=ROOT,
            )
            if await proc.wait():
                raise RuntimeError('Harbor failed')
            (result,) = Path(tmp).glob('edit/*/result.json')
            trial = json.loads(result.read_text())
            if trial['exception_info']:
                raise RuntimeError(trial['exception_info']['exception_message'])
            assert trial['agent_result']['metadata']['tool'] == tool
            assert trial['agent_result']['metadata']['transcript_edits'] == 1
    finally:
        await runner.cleanup()
    assert all([t['name'] for t in r['tools']] == [tool] for r in requests)
    if tool == 'ocaml':
        assert all(r['parallel_tool_calls'] is False for r in requests)
    assert all(not r.get('context_management') for r in requests)
    initial, full, trimmed = [r['input'] for r in requests]
    assert initial == full[: len(initial)] == trimmed[: len(initial)]

    def outputs(items):
        return [x['output'] for x in items if x.get('type') == 'function_call_output']

    (listing,) = outputs(full)
    note, tail = outputs(trimmed)
    assert len(listing) > 20000 and 'python/sglang/srt/' in listing
    assert note.startswith('Inspected SGLang') and 'edit complete' in tail
    assert 'Loaded edited transcript' in json.dumps(trimmed)
    print('Listing characters before/after:', len(listing), len(note))
    meter = full[-1]['content'][0]['text']
    print(meter)
    assert (
        'context 113591 /' in meter
        and f'new tool output ~{(len(listing) + 3) // 4} tokens' in meter
    )


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('task', type=Path)
    parser.add_argument('--tool', choices=('bash', 'ocaml'), default='bash')
    args = parser.parse_args()
    asyncio.run(main(args.task.resolve(), args.tool))
