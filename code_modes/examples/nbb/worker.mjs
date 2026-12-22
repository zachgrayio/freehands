// Small trusted, unsandboxed protocol v1 worker for nbb (ClojureScript on Node.js).
// Framing, output redirection and child-process stdio live here; notebook
// semantics live in notebook.cljs. Works on macOS, Linux and Windows.
import fs from 'node:fs';
import path from 'node:path';
import module from 'node:module';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { loadString } from 'nbb';

const here = path.dirname(fileURLToPath(import.meta.url));
const require = createRequire(import.meta.url);
const NAME = 'nbb';
const CAPABILITIES = { persistent: true, bindings: true, diagnostics: true, inspect: true, stack: true, pop: true };

// --- Control frames. Writes bypass process.stdout so cell output can never
// interleave with them.
function writeAll(fd, buf) {
  let off = 0;
  while (off < buf.length) {
    try {
      off += fs.writeSync(fd, buf, off, buf.length - off);
    } catch (e) {
      if (e.code !== 'EAGAIN') throw e;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1);
    }
  }
}
function send(message) {
  const body = Buffer.from(JSON.stringify(message), 'utf8');
  const header = Buffer.alloc(4);
  header.writeUInt32BE(body.length);
  writeAll(1, Buffer.concat([header, body]));
}

let pending = Buffer.alloc(0);
let waiting = null;
let ended = false;
process.stdin.on('data', (chunk) => { pending = Buffer.concat([pending, chunk]); wake(); });
process.stdin.on('end', () => { ended = true; wake(); });
function wake() { if (waiting) { const w = waiting; waiting = null; w(); } }
async function receive() {
  for (;;) {
    if (pending.length >= 4) {
      const size = pending.readUInt32BE(0);
      if (size > 16 * 1024 * 1024) throw new Error('oversized frame');
      if (pending.length >= 4 + size) {
        const body = pending.subarray(4, 4 + size);
        pending = pending.subarray(4 + size);
        return JSON.parse(body.toString('utf8'));
      }
    }
    if (ended) return null;
    await new Promise((resolve) => { waiting = resolve; });
  }
}

// --- Cell output. stdout/stderr writes go to the current output file, or are
// dropped between cells.
let outFd = null;
function capture(stream) {
  stream.write = (chunk, encoding, cb) => {
    if (typeof encoding === 'function') { cb = encoding; encoding = undefined; }
    if (outFd !== null) writeAll(outFd, Buffer.isBuffer(chunk) ? chunk : Buffer.from(String(chunk), encoding || 'utf8'));
    if (cb) cb();
    return true;
  };
}
capture(process.stdout);
capture(process.stderr);

// Children must not inherit the control pipes. Map inherited stdin to
// /dev/null and inherited stdout/stderr to the cell output file.
const cp = require('node:child_process');
function childStdio(stdio) {
  const out = outFd ?? 'ignore';
  const fix = (s, i) => (s === 'inherit' || s === i || s === process.stdin || s === process.stdout || s === process.stderr)
    ? (i === 0 ? 'ignore' : out) : s;
  if (stdio === undefined) return undefined;
  if (typeof stdio === 'string') return [0, 1, 2].map((i) => fix(stdio, i));
  return stdio.map(fix);
}
for (const name of ['spawn', 'spawnSync', 'execFile', 'execFileSync', 'exec', 'execSync', 'fork']) {
  const original = cp[name];
  cp[name] = function (...args) {
    const at = args.findIndex((a, i) => i > 0 && a && typeof a === 'object' && !Array.isArray(a));
    if (at >= 0 && args[at].stdio !== undefined) args[at] = { ...args[at], stdio: childStdio(args[at].stdio) };
    else if (name === 'execSync' || name === 'execFileSync' || name === 'spawnSync') {
      // These default to inheriting stderr.
      const opts = { stdio: ['ignore', 'pipe', outFd ?? 'ignore'] };
      if (at >= 0) args[at] = { ...opts, ...args[at] }; else args.push(...(name === 'execSync' ? [opts] : (Array.isArray(args[1]) ? [opts] : [[], opts])));
    }
    return original.apply(this, args);
  };
}
module.syncBuiltinESMExports();

// --- Notebook.
const nb = await loadString(fs.readFileSync(path.join(here, 'notebook.cljs'), 'utf8'), { file: 'notebook.cljs' });
const cwd = process.cwd();
const cells = []; // [title, checkpoint before]

function byteRange(code, row, col) {
  const lines = code.split('\n');
  const r = Math.max(0, Math.min(lines.length - 1, (row || 1) - 1));
  const line = lines[r];
  const chars = Array.from(line);
  const c = Math.max(0, Math.min(chars.length, (col || 1) - 1));
  const start = lines.slice(0, r).reduce((n, l) => n + Buffer.byteLength(l) + 1, 0) + Buffer.byteLength(chars.slice(0, c).join(''));
  return [start, start + Buffer.byteLength(chars.slice(c, c + 1).join(''))];
}

async function execute({ action, code, description, output, env }) {
  outFd = fs.openSync(output, 'w');
  const print = (s) => process.stdout.write(s + '\n');
  const baseline = { ...process.env };
  try {
    if (action === 'stack') {
      cells.forEach(([title], i) => print(`#${i + 1} ${title}`));
      print(`${cells.length} cells`);
      return 0;
    }
    if (action === 'pop') {
      if (!cells.length) { print('Nothing to pop'); return 1; }
      nb.restore(cells.pop()[1]);
      print(`Restored ${cells.length} cells`);
      return 0;
    }
    for (const [k, v] of env) process.env[k] = v;
    const before = nb.checkpoint();
    try {
      nb.show(await loadString(code, {}));
      cells.push([description || code.trim().slice(0, 80), before]);
      return 0;
    } catch (e) {
      print(nb.describe_error(e));
      nb.restore(before);
      return 1;
    }
  } finally {
    for (const k of Object.keys(process.env)) if (!(k in baseline)) delete process.env[k];
    Object.assign(process.env, baseline);
    process.chdir(cwd);
    fs.fsyncSync(outFd);
    fs.closeSync(outFd);
    outFd = null;
  }
}

for (;;) {
  const request = await receive();
  if (!request) break;
  if (request.type === 'prompt') {
    send({ type: 'prompt', protocol: 1, name: NAME, instructions: fs.readFileSync(path.join(here, 'prompt.md'), 'utf8') });
    break;
  } else if (request.type === 'initialize') {
    send({ type: 'ready', protocol: 1, name: NAME, pid: process.pid, capabilities: CAPABILITIES });
  } else if (request.type === 'check') {
    const errors = nb.check(request.code).map(([row, col, message]) => {
      const [start, end] = byteRange(request.code, row, col);
      return { start, end, message: message.slice(0, 4000) };
    });
    send({ type: 'diagnostics', errors });
  } else if (request.type === 'execute') {
    const status = await execute(request);
    send({ type: 'completed', status, depth: cells.length, bindings: nb.bindings() });
  } else {
    send({ type: 'error', message: 'unsupported request' });
    break;
  }
}
process.exit(0);
