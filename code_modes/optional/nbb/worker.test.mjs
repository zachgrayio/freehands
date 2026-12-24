import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const worker = fileURLToPath(new URL('worker.mjs', import.meta.url));
function frame(message) {
  const data = Buffer.from(JSON.stringify(message));
  const header = Buffer.alloc(4);
  header.writeUInt32BE(data.length);
  return Buffer.concat([header, data]);
}

function run(t, code, jobs = []) {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'nbb-'));
  t.after(() => fs.rmSync(cwd, { recursive: true, force: true }));
  const output = path.join(cwd, 'output');
  fs.writeFileSync(path.join(cwd, 'child.cjs'), `
    console.log('child stdout');
    console.error('child stderr');
    if (process.send) process.send('ipc ok');
  `);
  const input = Buffer.concat([
    frame({ type: 'initialize', protocol: 1 }),
    frame({ type: 'execute', action: 'eval', code, description: 'test', output, env: [] }),
    ...jobs.map(([, result]) => frame({ type: 'job_result', result })),
    frame({ type: 'execute', action: 'stack', code: '', description: '', output: output + '.stack', env: [] }),
  ]);
  const args = process.env.FREEHANDS_NBB_BIN ? [worker, process.env.FREEHANDS_NBB_BIN] : [worker];
  const { status, stdout, stderr } = spawnSync(process.execPath, args, { cwd, input, timeout: 10000 });
  assert.equal(status, 0, stderr.toString());
  assert.equal(stderr.length, 0, stderr.toString());
  let offset = 0;
  function reply() {
    const size = stdout.readUInt32BE(offset);
    offset += 4;
    const body = stdout.subarray(offset, offset + size);
    offset += size;
    return JSON.parse(body.toString());
  }
  const text = fs.readFileSync(output, 'utf8');
  const ready = reply();
  assert.equal(ready.type, 'ready');
  assert.equal(ready.capabilities.managed_jobs, true);
  for (const [request] of jobs) assert.deepEqual(reply(), { type: 'job', request });
  assert.equal(reply().status, 0, text);
  assert.equal(reply().status, 0);
  assert.equal(offset, stdout.length);
  return text;
}

test('fork captures inherited output and retains IPC and silent mode', (t) => {
  const text = run(t, `
    (require '["node:child_process" :as cp])
    (defn child [opts]
      (js/Promise. (fn [resolve reject]
        (let [p (if opts (cp/fork "child.cjs" opts) (cp/fork "child.cjs"))]
          (.on p "message" println)
          (.on p "error" reject)
          (when (.-stdout p) (.on (.-stdout p) "data" #(println "silent" (str %))))
          (.on p "close" resolve)))))
    (-> (child nil)
        (.then (fn [] (child #js {:stdio "inherit"})))
        (.then (fn [] (child #js {:silent true}))))`);
  assert.equal(text.match(/ipc ok/g)?.length, 3, text);
  assert.equal(text.match(/child stderr/g)?.length, 2, text);
  assert.equal(text.match(/child stdout/g)?.length, 3, text);
  assert.match(text, /silent child stdout/);
});

test('cross-mapped descriptors cannot write to the protocol or raw stderr', (t) => {
  const text = run(t, `
    (require '["node:child_process" :as cp])
    (cp/spawnSync js/process.execPath #js ["child.cjs"] #js {:stdio #js ["ignore" 2 1]})
    nil`);
  assert.match(text, /child stdout/);
  assert.match(text, /child stderr/);
});

test('multi-chunk UTF-8 frame followed by a second request', (t) => {
  assert.match(run(t, `(count "${'λ'.repeat(500000)}")`), /500000/);
});

test('concurrent job calls preserve reply order across a host refusal', (t) => {
  const text = run(t, `
    (def results (await (js/Promise.all #js [(.catch (poll 1) #(.-message %)) (poll 2)])))
    (prn (js->clj results))
    (wait-job 2)`, [
    [{ op: 'poll', id: 1 }, { error: 'collected' }],
    [{ op: 'poll', id: 2 }, true],
    [{ op: 'await', id: 2 }, { code: 7, output: 'combined\n' }],
  ]);
  assert.match(text, /\["collected" true\]\s+combined\s+7/);
});

test('a job promise saved without await cannot consume the next cell request', (t) => {
  run(t, `(def pending (spawn "git" ["status"]))`, [
    [{ op: 'spawn', program: 'git', args: ['status'], timeout_s: 120 }, 3],
  ]);
});

test('standalone rg reports the missing fallback executable', (t) => {
  const text = run(t, `
    (aset js/process.env "PATH" "")
    (js-delete js/process.env "FREEHANDS_EXE")
    (try (run "rg" "--version") (catch :default e (println (ex-message e))))`);
  assert.match(text, /Missing FREEHANDS_EXE/);
});

test('rg resolves a quoted Windows PATH entry', { skip: process.platform !== 'win32' }, (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rg bin '));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const program = path.join(dir, 'rg.exe');
  fs.writeFileSync(program, ''); // Only the mock host sees the resolved command.
  run(t, `
    (aset js/process.env "PATH" ${JSON.stringify(`"${dir}"`)})
    (spawn "rg" ["--version"])`, [
    [{ op: 'spawn', program, args: ['--no-require-git', '--version'], timeout_s: 120 }, 1],
  ]);
});
