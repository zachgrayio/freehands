"""End-to-end test against the real supervised-worker wire format."""
import json
import pathlib
import subprocess
import sys
import tempfile

with tempfile.TemporaryDirectory() as tmp:
    output = pathlib.Path(tmp) / 'cell.txt'
    with subprocess.Popen([sys.argv[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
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
            text = output.read_text(encoding='utf-8')
            output.unlink()
            assert reply == {'type': 'completed', 'status': status}, (code, reply, text[:500])
            assert expected in text, (code, text[:500])

        assert send(type='initialize', protocol=1)['type'] == 'ready'
        cell('int x = 21;', '')
        cell('x * 2', '42')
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
        reply = send(type='execute', action='inspect', code='x', description='',
                     output=str(output), env=[])
        assert reply['type'] == 'error' and not output.exists()
        proc.stdin.close()
        assert proc.wait(timeout=10) != 0
