"""Build the VM archive in a disposable, offline Blood workspace."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile


def main():
    source, sdk, clang, repl, driver, output = map(Path.absolute, map(Path, sys.argv[1:]))
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        root = Path(temp)
        with zipfile.ZipFile(sdk) as archive:
            archive.extractall(root)
        with tarfile.open(source) as archive:
            prefix = archive.next().name.split('/')[0]
            archive.extractall(root, filter="data")
        work = root / prefix
        work.rename(root / "src")
        work = root / "src"
        (work / "workspace.blood").write_text(
            'Workspace { members: ["std", "compiler", "pkg/core", "pkg/binfmt", "pkg/diff", "pkg/verify"] }\n'
        )
        shutil.copyfile(repl, work / "compiler/repl/freehands.blood")
        shutil.copyfile(driver, work / "driver.c")
        home = root / "home"
        home.mkdir()
        env = {key: str(home) for key in (
            "HOME", "USERPROFILE", "TEMP", "TMP", "LOCALAPPDATA", "APPDATA",
            "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_CONFIG_HOME",
        )}
        env.update(
            SYSTEMROOT=os.environ["SYSTEMROOT"], REPL_CLANG=str(clang),
            REPL_AR=str(clang.with_name("llvm-ar.exe")),
            BLOOD_CC=str(root / "cc.exe"), BLOOD_WIN_DIRECT_LLD="off",
            BLOOD_STD_STORE="0", BLOOD_OBJ_CACHE="off", BLOOD_JOBSERVER="off",
            BLOOD_TOOLCHAIN="local", BLOOD_TOOLCHAIN_AUTO="0", BLOOD_OFFLINE="1",
            BLOOD_DAEMON="0", BLOOD_CALLS="off",
        )

        def run(*args):
            subprocess.run(args, cwd=work, env=env, check=True)

        run(clang, "driver.c", "-o", "../cc.exe")
        blood = root / "bin/blood.exe"
        run(blood, "load", ".")
        run(blood, "build", "--dev", "blood.repl.main", "-o", "../worker.lib")
        shutil.copyfile(root / "worker.lib", output)


if __name__ == "__main__":
    main()
