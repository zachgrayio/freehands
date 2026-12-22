"""Keep IPC socket names short without sharing a temp root across tests."""
import os
from pathlib import Path
import subprocess
import sys
from contextlib import contextmanager
import secrets
import shutil
from python.runfiles import runfiles

files = runfiles.Create()
exe = files.Rlocation(sys.argv[1], source_repo="")
host = files.Rlocation(sys.argv[2], source_repo="")

if not exe or not Path(exe).is_file():
    sys.exit(f'Missing test executable: {sys.argv[1]}')

# ACP adds a home directory below each fixture. Keep the entire wake path
# below the 46-byte socket prefix budget even with that extra component.
@contextmanager
def short_temp():
    # Iceoryx2 Directory::create reconstructs absolute paths from C:\ on
    # Windows. Keep only test fixtures here, not Bazel's output tree or SDK.
    parent = Path("C:/fh")
    try:
        parent.mkdir(exist_ok=True)
    except PermissionError:
        parent = Path.home()
    for _ in range(32):
        root = parent / secrets.token_hex(2)
        try:
            root.mkdir(mode=0o700)
        except FileExistsError:
            continue
        try:
            yield str(root)
        finally:
            shutil.rmtree(root, ignore_errors=True)
        return
    raise FileExistsError("Cannot reserve short test directory")


with short_temp() as root:
    env = dict(os.environ, TMP=root, TEMP=root, FREEHANDS_TEST_HOST=host)
    # Bazel schedules suites concurrently. Each case can also launch several
    # real hosts, each with its own Tokio runtime, Git and worker processes.
    workers = min(8, os.cpu_count() or 1)
    env.setdefault("RUST_TEST_THREADS", str(workers))
    env.setdefault("TOKIO_WORKER_THREADS", "2")
    if Path(exe).stem != "core_test" or sys.argv[3:]:
        sys.exit(subprocess.run([exe, *sys.argv[3:]], env=env).returncode)

    # iceoryx tracks nodes per process. Isolate the crash/roster fixtures
    # without reducing parallelism across independent cases.
    from concurrent.futures import ThreadPoolExecutor

    listing = subprocess.check_output([exe, "--list", "--format=terse"], text=True, env=env)
    cases = [line[:-6] for line in listing.splitlines() if line.endswith(": test")]
    if not cases:
        sys.exit("No core tests discovered")

    from threading import Lock
    log_lock = Lock()

    def run(case):
        result = subprocess.run([exe, "--exact", case], env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if result.returncode:
            with log_lock:
                sys.stdout.buffer.write(result.stdout)
        return result.returncode

    with ThreadPoolExecutor(max_workers=workers) as pool:
        failures = sum(code != 0 for code in pool.map(run, cases))
    print(f"{len(cases)} cases, {failures} failed")
    sys.exit(bool(failures))
