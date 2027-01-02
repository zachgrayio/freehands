"""End-to-end test against the real supervised-worker wire format."""
import json
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import tomllib

from python.runfiles import Runfiles


def worker_exit(code):
    if code < 0 and sys.platform != 'win32':
        return f'signal {-code} ({signal.strsignal(-code)})'
    return f'exit {code} (0x{code & 0xffffffff:08x})'


def template_recovery(cell):
    # Keep these in one live notebook. In particular, don't exercise string
    # concatenation before the invalid lambda: it masks the missing symbol.
    cell('std::string word = "world";', '')
    cell('auto bad = [&]() { return word + word; };', 'error:', 1)
    cell('std::string both = word + word;', '')
    cell('word = "hello " + word; std::cout << word;', 'hello world')

    # LLVM #146770: correcting a typo must emit the previously discarded pow.
    cell('#include <cmath>', '')
    cell('(10-) * std::pow(2, 2);', 'error:', 1)
    cell('std::cout << "power=" << (10-1) * std::pow(2, 2);', 'power=36')

    # Force first use from an ill-formed function, then actually call a valid
    # one. Merely parsing the second definition doesn't force JIT linkage.
    cell('template<class T> T twice(T x) { return x + x; }', '')
    cell('double broken_twice(double x) { return twice(x) + missing; }', 'error:', 1)
    cell('double valid_twice(double x) { return twice(x); }', '')
    cell('std::cout << "twice=" << valid_twice(21);', 'twice=42')
    cell('template<class T> struct Holder { static T value; }; '
         'template<class T> T Holder<T>::value = T(7);', '')
    cell('int bad_holder() { return Holder<int>::value + missing; }', 'error:', 1)
    cell('std::cout << "value=" << Holder<int>::value;', 'value=7')

    # An invalid overload must not stay bound to a template across retries.
    cell('struct Tag {}; template<class T> int lookup(T t) { return resolve(t); }', '')
    cell('int resolve(Tag) { return missing; } int bad_lookup() { return lookup(Tag{}); }',
         'error:', 1)
    cell('int still_bad() { return lookup(Tag{}); }', 'error:', 1)
    cell('int resolve(const Tag &) { return 8; }', '')
    cell('std::cout << "lookup=" << lookup(Tag{});', 'lookup=8')
    cell('std::cout << word << ":" << both;', 'hello world:worldworld')


def bundled_session(cell):
    # Keep the same process and interpreter throughout. Each iteration must
    # compile and run a new cell, not loop inside a single JIT function.
    cell('''#include <span>
#include <typeinfo>
#include <vector>
struct CellError : std::runtime_error { using std::runtime_error::runtime_error; };
std::vector<int> history;
int append_value(int n) {
    history.push_back(n);
    return std::span<const int>(history).back();
}
void fail_cell() { throw CellError("from earlier cell"); }''', '')
    for n in range(1, 2049):
        cell(f'printf("value=%d;", append_value({n}));', f'value={n};')
        if n % 256 == 0:
            cell('append_value(-1); unknown_value;', 'error:', 1)
            cell('try { fail_cell(); } catch (const std::exception &e) { '
                 'if (typeid(e) == typeid(CellError)) puts(dynamic_cast<const CellError &>(e).what()); }',
                 'from earlier cell')
            cell('fail_cell();', 'C++ exception', 1)
            cell('printf("size=%d;", int(history.size()));', f'size={n};')
    cell('for (int i = 0; i < 2048; ++i) if (history.at(i) != i + 1) fail_cell(); '
         'puts("history intact");', 'history intact')


def failed_cell_recovery(cell):
    # Neither global initializers nor top-level statements from a rejected
    # cell should run with the next valid input. Earlier lazy code must live.
    cell('int counter = 0; inline int previous() { return 17; }', '')
    cell('int rejected = ++counter + previous(); int bad_init = missing;', 'error:', 1)
    cell('++counter; missing;', 'error:', 1)
    cell('std::cout << "count=" << counter;', 'count=0')
    cell('int retry() { return 1; } int bad_fn() { return missing; }', 'error:', 1)
    cell('int retry() { return 2; }', '')
    cell('std::cout << "retry=" << retry();', 'retry=2')

    # Rejected out-of-line definitions must not hide the original declaration.
    cell('struct Example { static int member(); };', '')
    cell('inline int Example::member() { return 1; } int rejected_member = missing;',
         'error:', 1)
    cell('inline int Example::member() { return 2; }', '')
    cell('std::cout << "member=" << Example::member();', 'member=2')

    if sys.platform.startswith('linux'):
        # An undefined ELF alias fails during CodeGen, after vtable emission.
        cell('struct Virtual { virtual int key(); };', '')
        cell('int Virtual::key() { return 1; } '
             'extern "C" int bad_alias() __attribute__((alias("no_target")));',
             'error:', 1)
        cell('int Virtual::key() { return 2; }', '')
        cell('std::cout << "virtual=" << Virtual().key();', 'virtual=2')

    # A deferred diagnostic arrives after the call has emitted IR.
    cell('template<class T> int narrow(T x) { static_assert(sizeof(T) == 1); return 42; }', '')
    cell('narrow(3.14);', 'error:', 1)
    cell('std::cout << "previous=" << previous();', 'previous=17')
    cell('std::cout << "narrow=" << narrow(char{});', 'narrow=42')


# Windows uses a manifest instead of a runfiles directory.
runfiles = Runfiles.Create()
worker = pathlib.Path(runfiles.Rlocation(sys.argv[1], source_repo=''))
inventory = pathlib.Path(runfiles.Rlocation(sys.argv[2], source_repo=''))
licenses = json.loads(inventory.read_text(encoding='utf-8'))
manifest = pathlib.Path(runfiles.Rlocation(sys.argv[3], source_repo=''))
startup_timeout = tomllib.loads(manifest.read_text(encoding='utf-8'))['startup_timeout_s']
platform = {'linux': 'linux', 'darwin': 'macos', 'win32': 'windows'}[sys.platform]
resources = worker.parent / 'clang_resources'
assert (resources / 'sysroot/include/c++/v1/vector').is_file()
for name in licenses['common'] + licenses[platform]:
    notice = resources / 'licenses' / name
    assert notice.is_file() and notice.stat().st_size, f'Missing or empty C++ notice: {notice}'

# A developer SDK must not be needed on the target machine.
for key in ('INCLUDE', 'LIB', 'CPATH', 'CPLUS_INCLUDE_PATH', 'VCINSTALLDIR', 'WindowsSdkDir'):
    os.environ.pop(key, None)
os.environ['SDKROOT'] = str(worker.parent / 'missing-sdk')


with tempfile.TemporaryDirectory() as tmp:
    cwd = pathlib.Path(tmp) / 'work'
    cwd.mkdir()
    (cwd / 'folder').mkdir()
    (cwd / 'file.txt').touch()
    output = pathlib.Path(tmp) / 'cell-π.txt'

    def raw(payload, timeout):
        try:
            proc = subprocess.run([worker], input=len(payload).to_bytes(4, 'big') + payload,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
        except subprocess.TimeoutExpired as exc:
            raise AssertionError(f'{payload!r} timed out after {timeout}s: '
                                 f'stdout={(exc.stdout or b"")[:512]!r}, '
                                 f'stderr={(exc.stderr or b"")[-4096:]!r}') from exc
        if len(proc.stdout) < 4 or len(proc.stdout)-4 != int.from_bytes(proc.stdout[:4], 'big'):
            raise AssertionError(f'{worker_exit(proc.returncode)}: stdout={proc.stdout[:512]!r}, '
                                 f'stderr={proc.stderr[-4096:]!r}')
        reply = json.loads(proc.stdout[4:])
        expected = 1 if reply['type'] == 'error' else 0
        assert proc.returncode == expected, (worker_exit(proc.returncode), proc.stderr[-4096:])
        return reply

    def once(*, timeout=30, **message):
        return raw(json.dumps(message).encode(), timeout)

    assert raw(b'{', timeout=30)['type'] == 'error'
    prompt = once(type='prompt', protocol=1)
    assert prompt['name'] == 'cpp' and 'fh::spawn' in prompt['jobs']
    assert 'fh::spawn' not in prompt['instructions']
    assert once(type='initialize', protocol=99)['type'] == 'error'
    # Unlike the supervisor's startup deadline, run() includes clean EOF
    # shutdown. Allow the same 10 seconds for exit as the persistent workers.
    ready = once(type='initialize', protocol=1, timeout=startup_timeout + 10)
    assert ready['type'] == 'ready' and ready['capabilities']['managed_jobs'], ready

    def send(**msg):
        def read_exact(size):
            data = proc.stdout.read(size)
            if len(data) != size:
                raise EOFError(f'received {len(data)} of {size} bytes')
            return data

        frame = json.dumps(msg).encode()
        try:
            proc.stdin.write(len(frame).to_bytes(4, 'big') + frame)
            proc.stdin.flush()
            size = int.from_bytes(read_exact(4), 'big')
            assert 0 < size <= 2_000_000, size
            return json.loads(read_exact(size))
        except (BrokenPipeError, EOFError) as exc:
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise AssertionError('worker hung after closing its pipe') from exc
            stderr.seek(max(0, stderr.tell() - 4096))
            partial = output.read_bytes()[-4096:] if output.exists() else None
            raise AssertionError(f'{exc}: {worker_exit(proc.returncode)} during '
                                 f'{msg.get("code", msg["type"])!r}; stderr={stderr.read()!r}; '
                                 f'partial cell output={partial!r}') from exc

    with tempfile.TemporaryFile() as stderr, subprocess.Popen(
            [worker], cwd=cwd, env=dict(os.environ, FH_ORIGINAL='π', FH_EMPTY=''),
            start_new_session=sys.platform != 'win32', stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=stderr) as proc:

        bindings = {}

        def cell(code, expected, status=0, env=None, jobs=(), writes=None):
            reply = send(type='execute', action='eval', code=code, description='',
                         output=str(output), env=env or [])
            for request, result in jobs:
                assert reply == {'type': 'job', 'request': request}, (code, reply)
                reply = send(type='job_result', result=result)
            assert output.stat().st_size <= 4 * 1024 * 1024
            text = output.read_text(encoding='utf-8')
            output.unlink()
            bindings.clear()
            bindings.update((name, (group, detail)) for group, name, detail in reply.pop('bindings'))
            if writes is not None:
                assert reply.pop('writes') == writes, code
            assert reply == {'type': 'completed', 'status': status}, (code, reply, text[:500])
            assert expected in text, (code, text[:500])
            return text

        assert send(type='initialize', protocol=1)['type'] == 'ready'
        template_recovery(cell)
        assert bindings['word'][0] == 'Values' and bindings['twice'][0] == 'Functions', bindings
        assert bindings['Holder'][0] == 'Types' and 'broken_twice' not in bindings, bindings
        assert 'std' not in bindings and 'fh' not in bindings, bindings
        cell('auto list_project = [] { return 7; };', '')
        assert bindings['list_project'][0] == 'Functions', bindings
        cell('int failed_helper() { return missing; }', 'error:', 1)
        assert 'failed_helper' not in bindings and 'list_project' in bindings
        failed_cell_recovery(cell)
        cell('''#ifndef _LIBCPP_VERSION
#error bundled cells require libc++
#endif
#if defined(_WIN32) && !defined(__MINGW32__)
#error bundled Windows cells require MinGW
#endif
#include <thread>
int joined = 0;
std::thread child([] { joined = 42; }); child.join(); std::cout << joined;''', '42')
        cell('''#include <filesystem>
try { (void)std::filesystem::file_size("missing"); }
catch (const std::filesystem::filesystem_error &) { puts("caught from runtime"); }''',
             'caught from runtime')
        cell('try { throw 1; } catch (double) { puts("wrong catch"); }', 'C++ exception', 1)
        cell('std::cout << joined;', '42')
        listing = cell('''#include <filesystem>
#include <set>
std::set<std::string> entries;
for (auto &e : std::filesystem::directory_iterator("."))
    entries.insert(e.path().filename().string() + (e.is_directory() ? "/" : ""));
for (auto &s : entries) puts(s.c_str());''', 'folder/')
        assert listing.splitlines() == ['file.txt', 'folder/'], listing
        cell('int x = 21;', '')
        cell('x * 2', '42')
        # Printing a scalar can defer a temporary's destructor until Clang
        # finishes the top-level statement. It must run once, in this cell.
        cell('int destroyed = 0; struct Temp { ~Temp() { ++destroyed; } int n; }; '
             'int use(const Temp &) { return 42; }', '')
        cell('use(Temp{})', '42')
        cell('printf("destroyed=%d;", destroyed);', 'destroyed=1;')
        cell('Temp{37}.n + 5', '42')
        cell('printf("destroyed=%d;", destroyed);', 'destroyed=2;')
        cell('int broken = ;', 'error:', 1)
        cell('x + 2', '23')
        cell('#include <stdio.h>\n#include <stdlib.h>', '')
        cell('puts(getenv("FH_CPP_TEST"));', 'hello', env=[['FH_CPP_TEST','hello']])
        cell('getenv("FH_CPP_TEST") == nullptr', 'true')
        cell('#include <vector>\n#include <numeric>', '')
        cell('std::vector<int> v = {10, 20, 12};', '')
        cell('std::accumulate(v.begin(), v.end(), 0)', '42')
        cell('#include <iostream>', '')
        cell('std::cout << "hello from C++" << std::endl;', 'hello from C++')
        path = json.dumps((pathlib.Path(tmp) / 'text.txt').as_posix())
        cell(f'fh::write({path}, "one\\ntwo\\n");', '', writes={
            'paths': [str((pathlib.Path(tmp) / 'text.txt').resolve())],
            'fingerprints': ['8907130258221289207'], 'truncated': False})
        cell(f'puts(fh::read_lines({path}, 2, 1).c_str());', 'two')
        cell(f'fh::count_matches(fh::read({path}), "o")', '2')
        cell(f'fh::write({path}, fh::replace_once("aaa", "aa", "b"));', 'multiple matches', 1)
        cell(f'fh::read_many({{{path}}});', 'one\ntwo')
        python = json.dumps(pathlib.Path(sys.executable).as_posix())
        cmd = '{' + python + ', "--version"}'
        cell(f'puts(fh::run({cmd}).output.c_str());', 'Python')
        cell(f'fh::parallel({{{cmd}, {cmd}}});', '[2: exit 0]')
        cell('fprintf(stderr, "stderr test");', 'stderr test')
        cell('struct alignas(64) Aligned { int x; }; Aligned *a = new Aligned[4];', '')
        cell('delete[] a;', '')
        cell('try { throw 42; } catch (int n) { printf("value=%d;", n); }', 'value=42;')
        cell('try { throw std::string("typed string"); } '
             'catch (const std::string &s) { printf("caught=%s;", s.c_str()); }',
             'caught=typed string;')
        cell('int unwound = 0, attempts = 0; '
             'struct Guard { ~Guard() { ++unwound; } }; '
             'void earlier() { Guard guard; throw 42; }', '')
        cell('try { try { earlier(); } catch (int &) { throw; } } '
             'catch (int n) { printf("outer=%d,unwound=%d;", n, unwound); }',
             'outer=42,unwound=1;')
        for _ in range(3):
            cell('++attempts; earlier();', 'C++ exception', 1)
        cell('printf("attempts=%d,unwound=%d,x=%d;", attempts, unwound, x);',
             'attempts=3,unwound=4,x=21;')
        cell('try { (void)std::stoi("abc"); } catch (...) { puts("handled"); }', 'handled')
        cell('throw 42;', 'C++ exception', 1)
        cell('std::stoi("abc");', 'C++ exception', 1)
        cell('v.at(200);', 'C++ exception', 1)
        if sys.platform == 'win32':
            cell('try { (void)std::stoi("bad"); } '
                 'catch (const std::invalid_argument &) { puts("invalid argument"); }',
                 'invalid argument')
            cell('try { (void)v.at(999); } '
                 'catch (const std::out_of_range &) { puts("out of range"); }',
                 'out of range')
            names = [f'missing_symbol_{i:04}' for i in range(300)]
            missing = ''.join(f'extern void {name}(); {name}();\n' for name in names)
            diagnostic = cell(missing, 'missing_symbol_', 1)
            assert len(diagnostic) < 4096, diagnostic[:500]
        cell('x * 3', '63')
        cell(f'std::vector<std::string> args = {cmd};', '')
        cell('puts(fh::run(args).output.c_str());', 'Python')
        cell('std::vector<std::vector<std::string>> jobs{args, args};', '')
        cell('fh::parallel_capture(jobs).size()', '2')
        cell('fh::parallel(std::vector<std::vector<std::string>>(9,args));', 'at most eight', 1)
        script = json.dumps("import os; print(os.environ['FH_ORIGINAL'].encode().hex(), len(os.environ['FH_EMPTY']))")
        check = f'puts(fh::run({{{python}, "-c", {script}}}).output.c_str());'
        cell(check, 'cebb 0', env=[['FH_ORIGINAL','λ'], ['FH_EMPTY','']])
        cell(check, 'cf80 0')
        # Helper failures unwind through ordinary C++ code, not just other helpers.
        text = cell('fh::read("no-such-file"); puts("unreachable");', 'no-such-file', 1)
        assert 'unreachable' not in text, text
        cell('try { fh::read("missing"); } catch (const std::runtime_error &e) { '
             'if (std::string(e.what()).find("missing") != std::string::npos) '
             f'std::cout << "recovered:" << fh::read({path}); }}', 'recovered:one\ntwo')
        cell(f'auto failed = fh::run({{{python}, "-c", "import sys; sys.exit(7)"}}); '
             'std::cout << "exit=" << failed.code;', 'exit=7')
        cell(f'std::vector<std::string> paths{{{path}}};', '')
        cell('std::cout << "before"; fh::read_many(paths);', 'before')
        cell('for(int i=0;i<4097;++i) printf("%1024s","X");', 'Cell output exceeded', 1)
        cell('std::string chunk; for(int i=0;i<2048;i++) chunk += "π"; puts("xx"); for(int i=0;i<1025;i++) fputs(chunk.c_str(),stdout);', 'Cell output exceeded', 1)
        cell('std::cout.setstate(std::ios::failbit);', '')
        cell('std::cout << "reset";', 'reset')
        if sys.platform != 'win32':
            assert send(type='drain')['type'] == 'drained'
            cell('#include <unistd.h>\nclose(0);', '')
        else:
            cell('#include <io.h>\n_close(0);', '')
        # Use the protocol after closing ordinary stdin. Job IDs must not be
        # narrowed to int, and a failed command is not a failed helper.
        job = 2**33 + 5
        start = dict(op='spawn', program='cargo', args=['test', 'a b'], timeout_s=600)
        cell('auto build = fh::spawn({"cargo", "test", "a b"}, 600);', '', jobs=[(start, job)])
        cell('std::cout << "poll=" << int(fh::poll(build));', 'poll=0',
             jobs=[(dict(op='poll', id=job), False)])
        cell('if (fh::poll(build)) puts("finished");', 'finished',
             jobs=[(dict(op='poll', id=job), True)])
        cell('auto done = fh::wait(build); std::cout << done.code << ":" << done.output;',
             '7:combined π', jobs=[(dict(op='await', id=job), dict(code=7, output='combined π'))])
        cell('fh::wait(build);', 'collected', 1,
             jobs=[(dict(op='await', id=job), {'error': 'already collected'})])
        cell('auto other = fh::spawn(args); fh::cancel(other);', '', jobs=[
            (dict(op='spawn', program=json.loads(python), args=['--version'], timeout_s=120), 3),
            (dict(op='cancel', id=3), None),
        ])
        cell('fh::spawn({});', 'empty command', 1)
        bundled_session(cell)
        cell('puts("alive");', 'alive')
        # Refresh one name, then evict the next oldest. A code-only input must
        # not bring any evicted names back from earlier translation units.
        cell(''.join(f'extern int binding_{i};' for i in range(512)), '')
        assert len(bindings) == 512 and 'binding_0' in bindings
        cell('extern int binding_0; extern int binding_512;', '')
        assert len(bindings) == 512 and 'binding_1' not in bindings
        assert list(bindings)[-2:] == ['binding_0', 'binding_512']
        snapshot = list(bindings.items())
        cell('puts("done");', 'done')
        assert list(bindings.items()) == snapshot
        reply = send(type='execute', action='inspect', code='x', description='',
                     output=str(output), env=[])
        assert reply['type'] == 'error' and not output.exists()
        proc.stdin.close()
        assert proc.wait(timeout=10) == 1, worker_exit(proc.returncode)

    with tempfile.TemporaryFile() as stderr, subprocess.Popen(
            [worker], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr) as proc:
        assert send(type='initialize', protocol=1)['type'] == 'ready'
        assert send(type='execute', action='inspect', code='int private_value = 99;',
                    description='', output=str(output), env=[])['status'] == 0
        output.unlink()
        assert send(type='execute', action='eval', code='private_value', description='',
                    output=str(output), env=[])['type'] == 'error'
        assert not output.exists()
        assert proc.wait(timeout=10) == 1, worker_exit(proc.returncode)
