"""End-to-end test against the real supervised-worker wire format."""
import json
import os
import pathlib
import subprocess
import sys
import tempfile

with tempfile.TemporaryDirectory() as tmp:
    output = pathlib.Path(tmp) / 'cell-π.txt'
    def raw(payload):
        proc = subprocess.run([sys.argv[1]], input=len(payload).to_bytes(4, 'big') + payload,
                              stdout=subprocess.PIPE, timeout=30)
        assert len(proc.stdout) >= 4 and len(proc.stdout)-4 == int.from_bytes(proc.stdout[:4], 'big')
        return json.loads(proc.stdout[4:])

    def once(**message):
        return raw(json.dumps(message).encode())

    assert raw(b'{')['type'] == 'error'
    assert once(type='prompt', protocol=1)['name'] == 'cpp'
    assert once(type='initialize', protocol=99)['type'] == 'error'
    with subprocess.Popen([sys.argv[1]], env=dict(os.environ, FH_ORIGINAL='π', FH_EMPTY=''),
                          start_new_session=sys.platform != 'win32', stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        def send(**msg):
            frame = json.dumps(msg).encode()
            proc.stdin.write(len(frame).to_bytes(4, 'big') + frame)
            proc.stdin.flush()
            size = int.from_bytes(proc.stdout.read(4), 'big')
            assert 0 < size <= 2_000_000, size
            payload = proc.stdout.read(size)
            assert len(payload) == size
            return json.loads(payload)

        def cell(code, expected, status=0, env=None):
            reply = send(type='execute', action='eval', code=code, description='',
                         output=str(output), env=env or [])
            assert output.stat().st_size <= 4 * 1024 * 1024
            text = output.read_text(encoding='utf-8')
            output.unlink()
            assert reply == {'type': 'completed', 'status': status}, (code, reply, text[:500])
            assert expected in text, (code, text[:500])

        assert send(type='initialize', protocol=1)['type'] == 'ready'
        cell('int x = 21;', '')
        cell('x * 2', '42')
        # Displaying a scalar must still destroy temporaries in the expression.
        cell('int destroyed = 0; struct Temp { ~Temp() { ++destroyed; } int n; };', '')
        cell('Temp{37}.n + 5', '42')
        cell('destroyed', '1')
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
        if sys.platform != 'win32':
            cell('try { throw 42; } catch (int n) { printf("value=%d",n); }', 'value=42')
        cell('try { (void)std::stoi("abc"); } catch (...) { puts("handled"); }', 'handled')
        if sys.platform != 'win32':
            cell('throw 42;', 'C++ exception', 1)
        cell('std::stoi("abc");', 'C++ exception', 1)
        cell('v.at(200);', 'C++ exception', 1)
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
        assert proc.wait(timeout=10) != 0

    with subprocess.Popen([sys.argv[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        assert send(type='initialize', protocol=1)['type'] == 'ready'
        assert send(type='execute', action='inspect', code='int private_value = 99;',
                    description='', output=str(output), env=[])['status'] == 0
        output.unlink()
        assert send(type='execute', action='eval', code='private_value', description='',
                    output=str(output), env=[])['type'] == 'error'
        assert not output.exists()
        assert proc.wait(timeout=10) != 0
