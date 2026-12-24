// Small trusted, unsandboxed protocol v1 worker for nbb (ClojureScript on Node.js).
// Framing, output redirection and child-process stdio live here; notebook
// semantics live in notebook.cljs. Works on macOS, Linux and Windows.
import { AsyncLocalStorage } from 'node:async_hooks';
import fs from 'node:fs';
import path from 'node:path';
import module from 'node:module';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
// Resolve from mise's nbb binary, not from the user's project. Direct source
// tests omit this argument and use the example's local node_modules instead.
const require = createRequire(process.argv[2] ?? import.meta.url);
const { loadString, registerModule } = await import(pathToFileURL(require.resolve('nbb')).href);
const NAME = 'nbb';
const CAPABILITIES = { persistent: true, bindings: true, diagnostics: true, inspect: true, stack: true, pop: true, managed_jobs: true };
const JOBS = [
  'Overlap slow builds or tests with independent work. Start a job in a live `eval` without edits:',
  '`(def build (await (spawn "cargo" ["test"] 600)))`',
  'Pass a vector of string arguments. The optional timeout defaults to 120 seconds. All job helpers return promises.',
  '',
  'In a later cell, end with `(wait-job build)` to print combined output and return the exit code.',
  '`(poll build)` reports completion. Do not poll in a loop. Use `(cancel build)` to stop and collect the job instead.',
  '',
  'Collect or cancel each job in this notebook during this turn. You can have up to eight outstanding jobs.',
  'Turn completion, interruption or reset stops the remaining jobs.',
].join('\n');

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
  if (body.length > 2_000_000) throw new Error('Worker frame exceeds 2 MB');
  const header = Buffer.alloc(4);
  header.writeUInt32BE(body.length);
  writeAll(1, Buffer.concat([header, body]));
}

// Fill one header or payload at a time. A chunk can span multiple frames.
async function* requests() {
  const header = Buffer.alloc(4);
  let target = header;
  let used = 0;
  for await (const chunk of process.stdin) {
    let offset = 0;
    while (offset < chunk.length) {
      const n = chunk.copy(target, used, offset);
      offset += n;
      used += n;
      if (used !== target.length) continue;
      used = 0;
      if (target === header) {
        const size = header.readUInt32BE();
        if (!size || size > 16 * 1024 * 1024) throw new Error('invalid frame size');
        target = Buffer.allocUnsafe(size);
      } else {
        const request = JSON.parse(target.toString('utf8'));
        target = header;
        yield request;
      }
    }
  }
  if (used || target !== header) throw new Error('truncated frame');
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
function childStdio(stdio, fork) {
  const out = outFd ?? 'ignore';
  if (typeof stdio === 'string') {
    // Node adds the IPC channel for fork's string shorthand, not for arrays.
    if (stdio !== 'inherit') return stdio;
    stdio = fork ? [0, 1, 2, 'ipc'] : [0, 1, 2];
  }
  return stdio.map((s, i) => {
    // Check the parent descriptor, even when mapped to another child slot.
    const fd = s === 'inherit' ? i : (s?.fd ?? s);
    if (fd === 0) return 'ignore';
    if (fd === 1 || fd === 2) return out;
    return s;
  });
}
for (const name of ['spawn', 'spawnSync', 'execFile', 'execFileSync', 'exec', 'execSync', 'fork']) {
  const original = cp[name];
  cp[name] = function (...args) {
    const hasArgv = name !== 'exec' && name !== 'execSync';
    const at = hasArgv && (Array.isArray(args[1]) || args[1] == null) ? 2 : 1;
    const opts = args[at];
    if (opts?.stdio != null) {
      args[at] = { ...opts, stdio: childStdio(opts.stdio, name === 'fork') };
    } else if (name === 'fork' && !opts?.silent) {
      args[at] = { ...opts, stdio: childStdio('inherit', true) };
    } else if (name.endsWith('Sync')) {
      args[at] = { ...opts, stdio: ['ignore', 'pipe', outFd ?? 'ignore'] };
    }
    return original.apply(this, args);
  };
}
module.syncBuiltinESMExports();

// The host sends a job_result before the next request. Serialize calls, even
// from Promise.all, and drain them before returning control to the main loop.
const input = requests();
const evaluations = new AsyncLocalStorage();
function job(request) {
  const cell = evaluations.getStore();
  if (!cell?.active) throw new Error('Job request outside the active cell');
  const reply = cell.pending.then(async () => {
    send({ type: 'job', request });
    const { value } = await input.next();
    if (value?.type !== 'job_result') throw new Error('Expected job_result');
    const result = value.result;
    if (result?.error) throw new Error(result.error);
    if (request.op === 'await') {
      process.stdout.write(result.output);
      return result.code;
    }
    return result;
  });
  // Keep the queue usable after a host refusal. The caller gets the rejection.
  cell.pending = reply.catch(() => {});
  return reply;
}

function findRg() {
  const name = process.platform === 'win32' ? 'rg.exe' : 'rg';
  for (const entry of (process.env.PATH ?? '').split(path.delimiter)) {
    const dir = process.platform === 'win32' ? entry.replace(/^"(.*)"$/, '$1') : entry;
    if (!dir) continue;
    const file = path.resolve(dir, name);
    try {
      fs.accessSync(file, fs.constants.X_OK);
      if (fs.statSync(file).isFile()) return file;
    } catch { /* Not executable here; try the next PATH entry. */ }
  }
  return null;
}

// --- Notebook.
registerModule({ job, findRg }, 'freehands');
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
    const cell = { active: true, pending: Promise.resolve() };
    try {
      nb.show(await evaluations.run(cell, () => loadString(code, {})));
      cells.push([description || code.trim().slice(0, 80), before]);
      return 0;
    } catch (e) {
      print(nb.describe_error(e));
      nb.restore(before);
      return 1;
    } finally {
      cell.active = false;
      await cell.pending;
    }
  } finally {
    for (const k of Object.keys(process.env)) if (!(k in baseline)) delete process.env[k];
    Object.assign(process.env, baseline);
    process.chdir(cwd);
    fs.closeSync(outFd);
    outFd = null;
  }
}

for await (const request of input) {
  if (request.type === 'prompt') {
    send({ type: 'prompt', protocol: 1, name: NAME, jobs: JOBS, instructions: fs.readFileSync(path.join(here, 'prompt.md'), 'utf8') });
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
