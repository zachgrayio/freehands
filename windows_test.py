"""Keep IPC socket names short without sharing a temp root across tests."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from python.runfiles import runfiles

exe = runfiles.Create().Rlocation(sys.argv[1], source_repo="")

# ACP adds a home directory below each fixture. Keep the entire wake path
# below the 46-byte socket prefix budget even with that extra component.
try:
    temp = tempfile.TemporaryDirectory(dir=Path.home().anchor, prefix="fh")
except PermissionError:
    temp = tempfile.TemporaryDirectory(dir=Path.home(), prefix=".t")
with temp as root:
    env = dict(os.environ, TMP=root, TEMP=root)
    if Path(exe).stem != "core_test" or sys.argv[2:]:
        sys.exit(subprocess.run([exe, *sys.argv[2:]], env=env).returncode)

    # iceoryx tracks nodes per process. Isolate the crash/roster fixtures
    # as Nextest does without reducing parallelism across independent cases.
    from concurrent.futures import ThreadPoolExecutor

    listing = subprocess.check_output([exe, "--list", "--format=terse"], text=True, env=env)
    cases = [line[:-6] for line in listing.splitlines() if line.endswith(": test")]
    if not cases:
        sys.exit("No core tests discovered")

    def run(case):
        result = subprocess.run([exe, "--exact", case], env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if result.returncode:
            sys.stdout.buffer.write(result.stdout)
        return result.returncode

    with ThreadPoolExecutor(max_workers=os.cpu_count()) as pool:
        failures = sum(code != 0 for code in pool.map(run, cases))
    print(f"{len(cases)} cases, {failures} failed")
    sys.exit(bool(failures))
