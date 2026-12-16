"""Check public benchmark metadata only. Never import or run downloaded tasks."""

import argparse
import ast
import asyncio
import hashlib
import json
from pathlib import Path

import httpx
from harbor.api.client import create_client
from harbor.api.packages import task_version
from harbor.models.task.config import TaskConfig
from harbor.registry.client.package import PackageDatasetClient

PINS = json.loads(Path(__file__).with_name('releases.json').read_text())


def require(ok, what):
    if not ok:
        raise ValueError(f'Release mismatch: {what}')


async def check_configs(ids):
    client = create_client()
    limit = asyncio.Semaphore(4)

    async def validate(org, name, ref):
        async with limit:
            task = await task_version(client, organization=org, name=name, ref=ref)
            require(
                task is not None
                and task.content_hash.removeprefix('sha256:') == ref.removeprefix('sha256:'),
                f'{org}/{name} digest',
            )
            TaskConfig.model_validate(task.config)

    await asyncio.gather(*(validate(*item) for item in ids))
    print(f'Validated {len(ids)} distinct task configuration schemas')


async def harbor(configs):
    client = PackageDatasetClient()
    manifests = {}
    for name, pin in PINS['harbor'].items():
        data = await client.get_dataset_metadata(name + '@latest')
        ids = {(item.org, item.name, item.ref) for item in data.task_ids}
        require(data.version == pin['digest'], f'{name}: latest is now {data.version}')
        require(len(ids) == len(data.task_ids) == pin['count'], name)
        manifests[name] = ids
        print(name, len(ids), data.version)
    require(
        manifests['terminal-bench/terminal-bench-cpu-only']
        < manifests['terminal-bench/terminal-bench'],
        'CPU revision subset',
    )
    if configs:
        await check_configs(set().union(*manifests.values()))


def get(url):
    return web.get(url).raise_for_status().content


def github(repo, rev, path):
    return get(f'https://raw.githubusercontent.com/{repo}/{rev}/{path}')


def ale():
    rev = PINS['ale']
    repo = 'rdi-berkeley/agents-last-exam'
    meta = json.loads(github(repo, rev, 'releases/v1.1/assets.json'))
    lists = {}
    for key in ['full', 'cpu', 'gpu', 'docker_support', 'ale_cli']:
        path = f'selected_tasks/{key}.txt'
        pin = meta['selected_task_lists'][path]
        raw = github(repo, rev, path)
        require(hashlib.sha256(raw).hexdigest() == pin['sha256'], path)
        lists[key] = {
            s.strip() for s in raw.decode().splitlines() if s.strip() and not s.startswith('#')
        }
        require(len(lists[key]) == pin['count'], path)
    require(
        lists['cpu'] | lists['gpu'] == lists['full'] and lists['cpu'].isdisjoint(lists['gpu']),
        'ALE partition',
    )
    print('ALE', {k: len(v) for k, v in lists.items()})


def osworld():
    repo = 'xlang-ai/OSWorld-V2'
    rev = PINS['osworld']
    meta = json.loads(github(repo, rev, 'benchmark_releases/osworld-v2.1.json'))
    pin = meta['task_hash_manifest']
    raw = github(repo, rev, pin['path'])
    require('sha256:' + hashlib.sha256(raw).hexdigest() == pin['sha256'], 'OSWorld hash list')
    files = json.loads(raw)['files']
    require(len(files) == pin['task_count'] == 108, 'OSWorld count')
    for key in ['tasks', 'assets']:
        dep = meta[key]
        url = f'https://huggingface.co/api/datasets/{dep["repository"]}/revision/{dep["tag"]}'
        data = json.loads(get(url))
        require(data['sha'] == dep['commit'], key)
        if key == 'tasks':
            require(
                set(files)
                == {
                    Path(f['rfilename']).name
                    for f in data['siblings']
                    if f['rfilename'].endswith('.py')
                },
                'OSWorld filenames',
            )
        print('OSWorld', key, data['sha'], 'gated:', data['gated'])


def automation():
    repo = 'zapier/AutomationBench'
    rev = PINS['automation']
    tree = json.loads(get(f'https://api.github.com/repos/{repo}/git/trees/1.5.0.1?recursive=1'))
    require(tree['sha'] == rev and not tree['truncated'], 'AutomationBench tree')
    blobs = {item['path']: item['sha'] for item in tree['tree']}
    for domain in ['finance', 'hr', 'marketing', 'operations', 'sales', 'support']:
        path = f'automationbench/domains/{domain}/tasks.py'
        raw = github(repo, rev, path)
        require(hashlib.sha1(b'blob %d\0' % len(raw) + raw).hexdigest() == blobs[path], path)
        names = {
            node.name
            for node in ast.parse(raw).body
            if isinstance(node, ast.FunctionDef)
            and node.name.startswith('get_')
            and node.name.endswith('_task')
        }
        require(len(names) == 5, domain)
    print('AutomationBench: 6 domains x 5 task factories')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        '--configs', action='store_true', help='Resolve and parse every Harbor task config'
    )
    asyncio.run(harbor(parser.parse_args().configs))
    with httpx.Client(timeout=30, follow_redirects=True) as web:
        ale()
        osworld()
        automation()
