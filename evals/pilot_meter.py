"""One-use Harbor Responses proxy. Only the proxy holds the provider key."""

import asyncio
import hmac
import json
import os
import secrets
import subprocess
from collections import Counter
from pathlib import Path

import aiohttp
import zstandard
from aiohttp import WSMsgType, web

MODEL = 'gpt-6.3-astra'
EFFORT = 'high'
URL = 'https://api.openai.com/v1/responses'
LIMIT = 32 << 20
OUTPUT_CAP = 32_768


def cargo_binary():
    if binary := os.getenv('FREEHANDS_BINARY'):
        return Path(binary)
    root = Path(__file__).resolve().parents[1]
    target = Path(os.getenv('CARGO_TARGET_DIR', root / 'target'))
    host = subprocess.check_output(['rustc', '--print', 'host-tuple'], cwd=root, text=True).strip()
    return target / host / 'release/freehands'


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


class Meter:
    def __init__(self, root, job, key, budget):
        self.job = job
        self.key = key
        self.token = secrets.token_hex(32)
        self.lock = asyncio.Lock()
        self.pending = root / 'unresolved'
        self.ledger = root / 'usage.jsonl'
        self.remaining = budget - spent(root)
        self.active = True
        self.diagnostics = {}

    def prepare(self, obj):
        if not self.active or self.pending.exists() or self.remaining <= 0:
            raise web.HTTPPaymentRequired(text='Meter stopped: budget or unresolved usage')
        if (
            obj.get('model') != MODEL
            or (obj.get('reasoning') or {}).get('effort') != EFFORT
            or obj.get('service_tier') not in (None, 'auto', 'default')
            or obj.get('prompt_cache_retention') not in (None, 'in_memory')
            or any(
                t.get('type')
                not in ('function', 'custom', 'namespace', 'local_shell', 'tool_search')
                for t in obj.get('tools', [])
            )
        ):
            raise web.HTTPBadRequest(text='Unexpected model, effort, tier, retention or tools')
        obj['max_output_tokens'] = min(obj.get('max_output_tokens') or OUTPUT_CAP, OUTPUT_CAP)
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
        cost = (
            (max(0, i - c - w) * 8 + c * 0.4 + w * 10) * (2 if i > 272000 else 1)
            + o * (60 if i > 272000 else 40)
        ) / 1e6
        row = {'job': self.job, 'input': i, 'cached': c, 'write': w, 'output': o, 'usd': cost}
        row.update(self.diagnostics)
        row['output_cap'] = OUTPUT_CAP
        row['reasoning_tokens'] = (u.get('output_tokens_details') or {}).get('reasoning_tokens')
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

    async def websocket(self, req, upstream):
        ws = web.WebSocketResponse(max_msg_size=LIMIT, compress=False)
        await ws.prepare(req)
        # After upgrade, never let aiohttp send an HTTP error as WebSocket bytes.
        try:
            async for msg in ws:
                obj = json.loads(msg.data)
                if obj.get('type') != 'response.create':
                    break
                async with self.lock:
                    await upstream.send_str(self.prepare(obj))
                    async for m in upstream:
                        if m.type not in (WSMsgType.TEXT, WSMsgType.BINARY):
                            break
                        event = json.loads(m.data)
                        end = self.account(event, warmup=obj.get('generate') is False)
                        await ws.send_str(m.data if isinstance(m.data, str) else m.data.decode())
                        if end or event.get('type') == 'error':
                            break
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
                    URL,
                    headers=headers,
                    max_msg_size=LIMIT,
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
                    URL, data=payload.encode(), headers=headers, allow_redirects=False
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

    async def start(self, host):
        app = web.Application(client_max_size=LIMIT)
        app.router.add_get('/v1/responses', self.handle, allow_head=False)
        app.router.add_post('/v1/responses', self.handle)
        self.runner = web.AppRunner(app, access_log=None, shutdown_timeout=5)
        await self.runner.setup()
        site = web.TCPSite(self.runner, host, 0)
        await site.start()
        return self.runner.addresses[0][1]
