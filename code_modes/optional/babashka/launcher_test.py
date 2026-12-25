"""The launcher must stop on a broken output pipe even with stdin open."""

from pathlib import Path
import subprocess
import sys
import tempfile

from python.runfiles import Runfiles

launcher = Runfiles.Create().Rlocation(sys.argv[1], source_repo="")
with tempfile.TemporaryDirectory() as directory:
    echo = Path(directory) / "echo.py"
    echo.write_text('''import socket
port, token = input().split()
with socket.create_connection(('127.0.0.1', int(port))) as sock:
    sock.sendall(token.encode())
    while data := sock.recv(1024):
        sock.sendall(data)
''')
    with subprocess.Popen(
        [launcher, sys.executable, echo], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as child:
        child.stdin.write(b"a")
        child.stdin.flush()
        if child.stdout.read(1) != b"a":
            sys.exit("launcher did not echo the first byte")
        child.stdout.close()
        child.stdin.write(b"b")
        child.stdin.flush()
        if child.wait() == 0:
            sys.exit("launcher ignored broken stdout")
