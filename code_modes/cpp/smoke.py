"""End-to-end test against the real supervised-worker wire format."""
import json
import os
import pathlib
import signal
import subprocess
import sys
import tempfile


def worker_exit(code):
    if code < 0 and sys.platform != 'win32':
        return f'signal {-code} ({signal.strsignal(-code)})'
    return f'exit {code} (0x{code & 0xffffffff:08x})'


worker = pathlib.Path(sys.argv[1]).absolute()
jitlink = '--jitlink' in sys.argv[2:]

with tempfile.TemporaryDirectory() as tmp:
    cwd = pathlib.Path(tmp) / 'work'
    cwd.mkdir()
    (cwd / 'folder').mkdir()
    (cwd / 'file.txt').touch()
    output = pathlib.Path(tmp) / 'cell-π.txt'

    def raw(payload):
        proc = subprocess.run([worker], input=len(payload).to_bytes(4, 'big') + payload,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
        if len(proc.stdout) < 4 or len(proc.stdout)-4 != int.from_bytes(proc.stdout[:4], 'big'):
            raise AssertionError(f'{worker_exit(proc.returncode)}: stdout={proc.stdout[:512]!r}, '
                                 f'stderr={proc.stderr[-4096:]!r}')
        reply = json.loads(proc.stdout[4:])
        expected = 1 if reply['type'] == 'error' else 0
        assert proc.returncode == expected, (worker_exit(proc.returncode), proc.stderr[-4096:])
        return reply

    def once(**message):
        return raw(json.dumps(message).encode())

    assert raw(b'{')['type'] == 'error'
    assert once(type='prompt', protocol=1)['name'] == 'cpp'
    assert once(type='initialize', protocol=99)['type'] == 'error'
    ready = once(type='initialize', protocol=1)  # clean EOF shutdown
    assert ready['type'] == 'ready', ready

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

        def cell(code, expected, status=0, env=None):
            reply = send(type='execute', action='eval', code=code, description='',
                         output=str(output), env=env or [])
            assert output.stat().st_size <= 4 * 1024 * 1024
            text = output.read_text(encoding='utf-8')
            output.unlink()
            assert reply == {'type': 'completed', 'status': status}, (code, reply, text[:500])
            assert expected in text, (code, text[:500])
            return text

        assert send(type='initialize', protocol=1)['type'] == 'ready'
        if jitlink:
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
        cell(f'fh::write({path}, "one\\ntwo\\n");', '')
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
        # Windows RTDyld cannot reliably resolve JIT-local thrown type metadata.
        if sys.platform != 'win32' or jitlink:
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
        if sys.platform != 'win32' or jitlink:
            cell('throw 42;', 'C++ exception', 1)
        cell('std::stoi("abc");', 'C++ exception', 1)
        cell('v.at(200);', 'C++ exception', 1)
        if jitlink:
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
        cell('fh::read("no-such-file"); puts(fh::take_error() ? "handled" : "oops");', 'handled')
        cell('fh::read("no-such-file"); printf("%zu",fh::parallel_capture(jobs).size());', '2', 1)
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
        cell('puts("alive");', 'alive')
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
