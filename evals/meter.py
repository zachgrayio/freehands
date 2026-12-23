"""Per-agent Responses proxy. The provider credential stays on the host."""

import asyncio
import hmac
import json
import os
import secrets
import subprocess
import time
import urllib.request
from collections import Counter
from contextlib import AsyncExitStack, asynccontextmanager
from urllib.parse import urlsplit

import aiohttp
import zstandard
from aiohttp import WSMsgType, web

from .distribution import AUTO_PROVIDERS

MODEL = 'gpt-6.3-astra'
EFFORT = 'high'
URL = 'https://api.openai.com/v1/responses'
# Optional models, reached through a CLIProxyAPI on the host's loopback interface.
# USD per million tokens: uncached input (at the 5-minute cache write rate), cached, output.
CLAUDE = {
    'claude-fable-5-2': (10, 0.2, 40),
    'claude-opus-5-6': (5, 0.2, 20),
    'claude-sonnet-5-6': (2.5, 0.1, 10),
}
# Freehands does not know this limit, and without it never compacts automatically.
CLAUDE_CONTEXT = 1_000_000
PROXY_URL = 'http://127.0.0.1:8317/v1'
LIMIT = 32 << 20
OUTPUT_CAP = 32_768


def auto_routes(output):
    routes = []
    for item in output:
        if not isinstance(item, dict) or item.get('type') != 'function_call':
            continue
        try:
            args = json.loads(item.get('arguments'))
        except (TypeError, ValueError):
            args = None
        action = args.get('action') if isinstance(args, dict) else None
        provider = item.get('name')
        routes.append({
            'provider': provider if provider in AUTO_PROVIDERS else 'unknown',
            'action': action if action in ('eval', 'inspect', 'help', 'stack', 'pop') else 'invalid',
        })
    return routes


def token_cost(model, i, c, w, o):
    if model in CLAUDE:
        # The proxy reports cache writes as ordinary input. Charge all uncached
        # input at the write rate, so the budget can only stop early.
        uncached, cached, output = CLAUDE[model]
        return ((i - c) * uncached + c * cached + o * output) / 1e6
    return (
        (max(0, i - c - w) * 8 + c * 0.4 + w * 10) * (2 if i > 272000 else 1)
        + o * (60 if i > 272000 else 40)
    ) / 1e6


def proxy_url(value):
    """Accept only a proxy on this host, so its key never crosses a network."""
    url = urlsplit(value)
    if (url.scheme != 'http' or url.hostname not in ('127.0.0.1', 'localhost', '::1')
            or url.path.rstrip('/') != '/v1' or url.query or url.fragment or url.username):
        raise ValueError('Expected a loopback URL such as ' + PROXY_URL)
    return value.rstrip('/')


def check_proxy(url, key, model):
    # Lists the local catalog. This does not send an inference request.
    request = urllib.request.Request(url + '/models', headers={'Authorization': 'Bearer ' + key})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=10) as res:
            models = {m['id'] for m in json.load(res)['data']}
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise SystemExit(f'Cannot list CLIProxyAPI models: {exc}') from exc
    if model not in models:
        raise SystemExit(f'CLIProxyAPI does not offer {model}')


def gateway():
    return subprocess.check_output(
        ['docker', 'network', 'inspect', 'bridge', '-f', '{{(index .IPAM.Config 0).Gateway}}'],
        text=True,
    ).strip()


def spent(root):
    ledger = root / 'usage.jsonl'
    if not ledger.exists():
        return 0
    return sum(json.loads(line)['usd'] for line in ledger.read_text().splitlines())


def reasoning_context(obj):
    reasoning = obj.get('reasoning')
    value = reasoning.get('context') if isinstance(reasoning, dict) else None
    return value if value in ('auto', 'current_turn', 'all_turns') else None


def reasoning_removals(transformations):
    # Keep only counts, never opaque items, item IDs or provider-supplied text.
    known = ('prefix_mismatch', 'turn_boundary', 'end_user_mismatch',
             'model_mismatch', 'organization_mismatch')
    counts = Counter()
    for item in transformations:
        if (isinstance(item, dict) and item.get('type') == 'reasoning'
                and item.get('action') == 'removed'):
            reason = item.get('reason')
            counts[reason if reason in known else 'other'] += 1
    return dict(counts)


def plan_env():
    return {k: os.environ[k] for k in ('HOME', 'FREEHANDS_HOME') if k in os.environ}


def check_plan(helper):
    subprocess.run([helper, '--check', MODEL], check=True, env=plan_env(), timeout=90)


def local_tools(tools, codex):
    if not isinstance(tools, list):
        return False
    for tool in tools:
        if not isinstance(tool, dict):
            return False
        kind = tool.get('type')
        if codex and kind == 'namespace':
            if not local_tools(tool.get('tools'), codex):
                return False
        elif kind != 'function' and not (codex and kind == 'custom'):
            return False
    return True


def local_input(value, codex):
    # Local text trials do not need remote files, images or stored item references.
    if isinstance(value, list):
        return all(local_input(item, codex) for item in value)
    if isinstance(value, dict):
        if value.get('type') in ('item_reference', 'input_file', 'input_image'):
            return False
        if 'file_id' in value or ('tools' in value and not local_tools(value['tools'], codex)):
            return False
        return all(local_input(item, codex) for item in value.values())
    return True


def prepare_plan(obj, codex, python=False):
    # Do not allow stored conversations, hosted tools or remote files on the host login.
    allowed = {
        'type', 'model', 'stream_id', 'reasoning', 'tools', 'text', 'input', 'store',
        'include', 'parallel_tool_calls', 'prompt_cache_key', 'previous_response_id',
        'max_output_tokens',
    }
    if codex:
        allowed.update(('client_metadata', 'stream', 'generate', 'tool_choice'))
    if python:
        if not isinstance(obj.get('instructions'), str) or 'previous_response_id' in obj:
            raise web.HTTPBadRequest(text='Expected a self-contained Python request')
        allowed.add('instructions')
    items = obj.get('input')
    if (
        obj.get('store') is not False or obj.keys() - allowed
        or obj.get('stream_id') not in (None, 'main')
        or obj.get('tool_choice') not in (None, 'auto')
        or obj.get('generate', True) is not True
        or not isinstance(items, list) or not local_input(items, codex)
        or not local_tools(obj.get('tools', []), codex)
    ):
        raise web.HTTPBadRequest(text='Expected a non-stored local text request')
    # Codex 0.178 repeats the effort in an input item unsupported by the plan.
    # Only remove an exact duplicate of the already validated top-level effort.
    duplicate = {'type': 'configuration_update', 'reasoning': {'effort': EFFORT}}
    for item in items:
        if isinstance(item, dict) and item.get('type') == 'configuration_update':
            if not codex or item != duplicate:
                raise web.HTTPBadRequest(text='Unexpected configuration update')
    if codex:
        obj['input'] = [item for item in items if item != duplicate]
    obj.pop('stream_id', None)
    obj.pop('max_output_tokens', None)


class PlanSocket:
    """One host-only, fixed-origin Responses WebSocket per client connection."""

    def __init__(self, proc, supports_ping):
        self.proc = proc
        self.supports_ping = supports_ping

    async def send_str(self, payload):
        self.proc.stdin.write(payload.encode() + b'\n')
        await self.proc.stdin.drain()

    async def __aiter__(self):
        while data := await asyncio.wait_for(self.proc.stdout.readline(), 600):
            yield data.decode().rstrip('\n')


async def probe(upstream):
    # Only between requests. A local pong alone would hide a dead provider
    # until after submission, when retrying would no longer be safe.
    try:
        async with asyncio.timeout(2):
            if isinstance(upstream, PlanSocket):
                if not upstream.supports_ping:
                    return False
                await upstream.send_str('ping')
                return await upstream.proc.stdout.readline() == b'pong\n'
            nonce = secrets.token_bytes(16)
            await upstream.ping(nonce)
            for _ in range(8):
                msg = await upstream.receive()
                if msg.type == WSMsgType.PING:
                    await upstream.pong(msg.data)
                elif msg.type == WSMsgType.PONG:
                    if msg.data == nonce:
                        return True
                else:
                    break
    except (aiohttp.ClientError, OSError, ValueError):
        pass
    return False


@asynccontextmanager
async def plan_socket(helper):
    # Only the Rust process resolves a login. Never pass credentials as arguments,
    # through the pipes or in the environment. No HTTP or API-key fallback.
    proc = await asyncio.create_subprocess_exec(
        helper, '--relay', stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        limit=LIMIT, env=plan_env(),
    )
    try:
        ready = await asyncio.wait_for(proc.stdout.readline(), 90)
        if ready not in (b'ready\n', b'ready ping\n'):
            raise web.HTTPBadGateway(text='ChatGPT plan connection failed')
        yield PlanSocket(proc, ready == b'ready ping\n')
    finally:
        proc.stdin.close()
        try:
            await asyncio.wait_for(proc.communicate(), 5)
        except TimeoutError:
            if proc.returncode is None:
                proc.kill()
            await proc.wait()


class Meter:
    output_cap = OUTPUT_CAP

    def __init__(self, root, job, key, budget, *, plan_helper=None, codex=False, python=False, expected_tool=None,
                 model=MODEL, url=None):
        if plan_helper is not None and key is not None:
            raise ValueError('Choose one authentication route')
        if (model in CLAUDE) != (url is not None):
            raise ValueError('Claude models, and only those, require a proxy URL')
        if model not in (MODEL, *CLAUDE) or (model in CLAUDE and (plan_helper or codex or python)):
            raise ValueError('Unsupported model or arm')
        self.model = model
        self.url = None if url is None else proxy_url(url) + '/responses'
        self.plan_helper = plan_helper
        self.codex = codex
        self.python = python
        self.relay = None
        self.last_use = 0.0
        self.relay_stack = AsyncExitStack()
        self.expected_tool = expected_tool
        self.job = job
        self.key = key
        self.token = secrets.token_hex(32)
        self.lock = asyncio.Lock()
        self.pending = root / 'unresolved'
        self.ledger = root / 'usage.jsonl'
        self.remaining = budget - spent(root)
        self.active = True
        self.diagnostics = {}

    def check_budget(self):
        if not self.active or self.pending.exists() or self.remaining <= 0:
            raise web.HTTPPaymentRequired(text='Meter stopped: budget or unresolved usage')

    def prepare(self, obj):
        self.check_budget()
        if (
            obj.get('model') != self.model
            or not isinstance(obj.get('reasoning'), dict)
            or obj['reasoning'].get('effort') != EFFORT
            or obj.get('service_tier') not in (None, 'auto', 'default')
            or obj.get('prompt_cache_retention') not in (None, 'in_memory')
            or not isinstance(obj.get('tools', []), list)
            or any(
                not isinstance(t, dict)
                or t.get('type') not in ('function', 'custom', 'namespace', 'local_shell', 'tool_search')
                for t in obj.get('tools', [])
            )
        ):
            raise web.HTTPBadRequest(text='Unexpected model, effort, tier, retention or tools')
        if self.expected_tool == 'auto':
            tools = obj.get('tools', [])
            names = [t.get('name') for t in tools if t['type'] == 'function']
            if len(tools) != len(AUTO_PROVIDERS) or not all(p in names for p in AUTO_PROVIDERS):
                raise web.HTTPBadRequest(text='Expected all bundled auto providers')
        elif self.expected_tool is not None and not any(
            t.get('type') == 'function' and t.get('name') == self.expected_tool
            for t in obj.get('tools', [])
        ):
            raise web.HTTPBadRequest(text='Missing selected Freehands tool')
        if self.plan_helper is not None:
            prepare_plan(obj, self.codex, self.python)
        else:
            obj['max_output_tokens'] = min(obj.get('max_output_tokens') or self.output_cap, self.output_cap)
        if obj.get('service_tier') == 'auto':
            obj['service_tier'] = 'default'
        # Both transports hold the meter lock for the entire request/response.
        # Reset on every request, including Codex's unbilled socket warmup.
        self.diagnostics = {
            'requested_reasoning_context': reasoning_context(obj),
            'previous_response_id_used': bool(obj.get('previous_response_id')),
            'reasoning_context': None,
            'input_transformations_count': None,
            'reasoning_removals': None,
        }
        with self.pending.open('x') as f:
            f.write(self.job)
        return json.dumps(obj, ensure_ascii=False)

    def account(self, event, *, warmup=False):
        # A stream may provide diagnostics on creation, completion or both.
        # Use the latest snapshot, never sum repeated reports of the same input.
        response = event.get('response')
        if isinstance(response, dict):
            context = reasoning_context(response)
            if context is not None:
                self.diagnostics['reasoning_context'] = context
            transformations = response.get('input_transformations')
            if isinstance(transformations, list):
                self.diagnostics['input_transformations_count'] = len(transformations)
                self.diagnostics['reasoning_removals'] = reasoning_removals(transformations)
        if event.get('type') not in (
            'response.completed',
            'response.incomplete',
            'response.failed',
        ):
            return False
        response = response or {}
        u = response.get('usage')
        # Codex can probe the socket with generate=false before its first turn.
        if (
            warmup
            and event['type'] == 'response.completed'
            and (not u or (u['input_tokens'] == 0 and u['output_tokens'] == 0))
        ):
            self.pending.unlink()
            return True
        if not u:
            raise ValueError('No terminal usage')
        i, o = u['input_tokens'], u['output_tokens']
        detail = u.get('input_tokens_details') or {}
        c, w = detail.get('cached_tokens', 0), detail.get('cache_write_tokens', 0)
        if not (0 <= c <= i and 0 <= w <= i and o >= 0):
            raise ValueError('Invalid token counts')
        cost = token_cost(self.model, i, c, w, o)
        row = {'job': self.job, 'input': i, 'cached': c, 'write': w, 'output': o, 'usd': cost}
        row.update(self.diagnostics)
        if self.expected_tool == 'auto':
            # Keep ordered routing decisions, never the model's code or descriptions.
            row['routes'] = auto_routes(response.get('output') or [])
        row['output_cap'] = self.output_cap if self.plan_helper is None else None
        if self.plan_helper is not None:
            row.update(
                auth='chatgpt', usd_basis='api_equivalent',
                cache_write_reported='cache_write_tokens' in detail,
            )
        row['reasoning_tokens'] = (u.get('output_tokens_details') or {}).get('reasoning_tokens')
        if self.model in CLAUDE:
            # The proxy guesses reasoning from visible thinking text, which is usually
            # empty. Output tokens already include it, so record the split as unknown.
            row.update(model=self.model, reasoning_tokens=None)
        if event['type'] != 'response.completed':
            row['incomplete_reason'] = (response.get('incomplete_details') or {}).get('reason')
            # Only the last unfinished tool call, never messages or reasoning content.
            for item in reversed(response.get('output') or []):
                if not isinstance(item, dict) or item.get('status') == 'completed':
                    continue
                field = {'function_call': 'arguments', 'custom_tool_call': 'input'}.get(
                    item.get('type')
                )
                text = item.get(field) if field else None
                if isinstance(text, str):
                    row['partial_tool_chars'] = len(text)
                    row['partial_tool_tail'] = text[-500:]
                    break
        with self.ledger.open('a') as f:
            print(json.dumps(row), file=f, flush=True)
            os.fsync(f.fileno())
        self.remaining -= cost
        self.pending.unlink()
        return True

    async def forward(self, upstream, payload, send, received, *, warmup=False):
        parent = None
        start = last = time.monotonic()
        self.diagnostics.update(dispatch_s=start - received, events=0, gap_s=0)
        await upstream.send_str(payload)
        async for m in upstream:
            if isinstance(m, str):
                data = m
            elif m.type == WSMsgType.PING:
                await upstream.pong(m.data)
                continue
            elif m.type == WSMsgType.PONG:
                continue
            elif m.type in (WSMsgType.TEXT, WSMsgType.BINARY):
                data = m.data if isinstance(m.data, str) else m.data.decode()
            else:
                break
            now = time.monotonic()
            self.diagnostics.setdefault('first_s', now - start)
            self.diagnostics['events'] += 1
            self.diagnostics.update(
                total_s=now - start, ended=time.time(),
                gap_s=max(self.diagnostics['gap_s'], now - last),
            )
            last = now
            event = json.loads(data)
            end = self.account(event, warmup=warmup)
            if end:
                parent = (event.get('response') or {}).get('id')
            await send(data)
            if end or event.get('type') == 'error':
                break
        return parent

    async def python_stream(self, req):
        # Upstream Harbor uses HTTP. Only this metered Python arm may translate
        # local SSE requests to the same fixed-origin WebSocket as the other arms.
        if req.method != 'POST':
            raise web.HTTPBadRequest(text='Expected a streaming POST')
        obj = await req.json()
        if not isinstance(obj, dict) or obj.pop('stream', None) is not True or 'type' in obj:
            raise web.HTTPBadRequest(text='Expected a streaming Responses request')
        obj['type'] = 'response.create'
        received = time.monotonic()
        async with self.lock:
            payload = self.prepare(obj)
            if self.relay is None or (
                time.monotonic() - self.last_use >= 25 and not await probe(self.relay)
            ):
                await self.relay_stack.aclose()
                self.relay = await self.relay_stack.enter_async_context(plan_socket(self.plan_helper))
            response = web.StreamResponse(headers={'Content-Type': 'text/event-stream'})
            await response.prepare(req)

            async def send(data):
                await response.write(f'data: {data}\n\n'.encode())

            try:
                await self.forward(self.relay, payload, send, received)
            except ConnectionResetError:
                # Harbor may stop the container mid-response. Never reuse that
                # stream or clear the pending marker without terminal usage.
                await self.close_relay()
                response.force_close()
            self.last_use = time.monotonic()
            return response

    async def websocket(self, req, upstream):
        ws = web.WebSocketResponse(max_msg_size=LIMIT, compress=False, autoping=False)
        await ws.prepare(req)
        parent = None
        first_request = True
        warmup_id = None
        # After upgrade, never let aiohttp send an HTTP error as WebSocket bytes.
        try:
            async for msg in ws:
                if msg.type == WSMsgType.PING:
                    if not await probe(upstream):
                        await ws.close(code=1011)
                        break
                    await ws.pong(msg.data)
                    continue
                if msg.type == WSMsgType.PONG:
                    continue
                obj = json.loads(msg.data)
                if not isinstance(obj, dict) or obj.get('type') != 'response.create':
                    break
                if self.plan_helper is not None:
                    # The plan rejects Codex's empty socket probe. Acknowledge it
                    # locally once; the synthetic ID is never an upstream parent.
                    if (self.codex and first_request and obj.get('generate') is False
                            and obj.get('input') == [] and obj.get('store') is False
                            and not obj.get('tools') and obj.get('previous_response_id') is None):
                        first_request = False
                        warmup_id = 'resp_' + secrets.token_hex(12)
                        await ws.send_json({'type': 'response.completed', 'response': {
                            'id': warmup_id, 'object': 'response', 'status': 'completed',
                            'output': [], 'usage': {
                                'input_tokens': 0, 'output_tokens': 0, 'total_tokens': 0,
                            },
                        }})
                        continue
                    first_request = False
                    if warmup_id and obj.get('previous_response_id') == warmup_id:
                        obj.pop('previous_response_id')
                    warmup_id = None
                    if obj.get('previous_response_id') not in (None, parent):
                        raise web.HTTPBadRequest(text='Invalid continuation')
                received = time.monotonic()
                async with self.lock:
                    payload = self.prepare(obj)
                    parent = await self.forward(upstream, payload, ws.send_str, received,
                                                warmup=obj.get('generate') is False)
                    if self.pending.exists():
                        break
        except web.HTTPException as e:
            print(e.text, flush=True)
            await ws.close(code=1008, message=e.text.encode())
        except (aiohttp.ClientError, OSError, ValueError, TypeError, KeyError) as e:
            print('Meter socket failure:', type(e).__name__, flush=True)
            await ws.close(code=1011)
        return ws

    async def handle(self, req):
        if not hmac.compare_digest(req.headers.get('Authorization', ''), 'Bearer ' + self.token):
            raise web.HTTPUnauthorized()
        if self.plan_helper is not None:
            if self.python:
                return await self.python_stream(req)
            if req.method != 'GET' or not web.WebSocketResponse().can_prepare(req).ok:
                raise web.HTTPBadRequest(text='ChatGPT benchmarks require WebSockets')
            self.check_budget()
            async with plan_socket(self.plan_helper) as upstream:
                return await self.websocket(req, upstream)
        headers = {'Authorization': 'Bearer ' + self.key}
        for k in [
            'session_id',
            'OpenAI-Beta',
            'x-codex-turn-state',
            'originator',
            'x-client-request-id',
            'User-Agent',
        ]:
            if k in req.headers:
                headers[k] = req.headers[k]
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=600)) as client:
            if req.method == 'GET':
                async with client.ws_connect(
                    self.url or URL,
                    headers=headers,
                    max_msg_size=LIMIT,
                    autoping=False,
                    timeout=aiohttp.ClientWSTimeout(ws_receive=600),
                ) as upstream:
                    return await self.websocket(req, upstream)
            blob = await req.read()
            if blob.startswith(b'\x28\xb5\x2f\xfd'):
                blob = zstandard.ZstdDecompressor().decompress(blob, max_output_size=LIMIT)
            obj = json.loads(blob)
            async with self.lock:
                payload = self.prepare(obj)
                headers['Content-Type'] = 'application/json'
                async with client.post(
                    self.url or URL, data=payload.encode(), headers=headers, allow_redirects=False
                ) as res:
                    # Python Freehand's upstream Harbor runtime requests plain JSON.
                    if not obj.get('stream'):
                        data = await res.read()
                        if res.status != 200:
                            raise web.HTTPBadGateway()
                        result = json.loads(data)
                        event = {'type': 'response.' + result['status'], 'response': result}
                        if not self.account(event):
                            raise web.HTTPBadGateway()
                        return web.Response(body=data, content_type='application/json')
                    response = web.StreamResponse(
                        status=res.status,
                        headers={
                            k: v
                            for k, v in res.headers.items()
                            if k.lower()
                            in (
                                'content-type',
                                'x-request-id',
                                'x-codex-turn-state',
                                'openai-model',
                            )
                        },
                    )
                    await response.prepare(req)
                    async for line in res.content:
                        if line.startswith(b'data:') and line[5:].strip().startswith(b'{'):
                            self.account(json.loads(line[5:]))
                        await response.write(line)
                    return response

    async def close_relay(self, app=None):
        self.relay = None
        await self.relay_stack.aclose()

    async def start(self, host):
        app = web.Application(client_max_size=LIMIT)
        app.on_cleanup.append(self.close_relay)
        app.router.add_get('/v1/responses', self.handle, allow_head=False)
        app.router.add_post('/v1/responses', self.handle)
        self.runner = web.AppRunner(app, access_log=None, shutdown_timeout=5)
        await self.runner.setup()
        site = web.TCPSite(self.runner, host, 0)
        await site.start()
        return self.runner.addresses[0][1]
