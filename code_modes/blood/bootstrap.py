"""Build a native archive in a disposable, offline Blood workspace."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile


def main():
    source, sdk, clang, entry, output, *worker = map(Path.absolute, map(Path, sys.argv[1:]))
    search = not worker
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        root = Path(temp)
        windows = sys.platform == "win32"
        if windows:
            with zipfile.ZipFile(sdk) as archive:
                archive.extractall(root)
            blood = root / "bin/blood.exe"
        else:
            with tarfile.open(sdk) as archive:
                archive.extract("blood", root, filter="data")
            blood = root / "blood"
        with tarfile.open(source) as archive:
            prefix = archive.next().name.split('/')[0]
            archive.extractall(root, filter="data")
        work = root / prefix
        work.rename(root / "src")
        work = root / "src"
        if search:
            members = '"pkg/regex", "pkg/walk", "apps/bgrep"'
        else:
            members = '"compiler", "pkg/core", "pkg/binfmt", "pkg/diff"'
            shutil.copyfile(worker[0], work / "compiler/repl/freehands.blood")
        (work / "workspace.blood").write_text(
            f'Workspace {{ members: ["std", "pkg/verify", {members}] }}\n'
        )
        home = root / "home"
        home.mkdir()
        env = {key: str(home) for key in (
            "HOME", "USERPROFILE", "TEMP", "TMP", "TMPDIR", "LOCALAPPDATA", "APPDATA",
            "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_CONFIG_HOME",
        )}
        env.update(
            # The compiler otherwise sizes its pool for the entire machine,
            # even when this action shares a CI container with other builds.
            BLOOD_JOBS="4",
            BLOOD_STD_STORE="0", BLOOD_OBJ_CACHE="off", BLOOD_JOBSERVER="off",
            BLOOD_TOOLCHAIN="local", BLOOD_TOOLCHAIN_AUTO="0", BLOOD_OFFLINE="1",
            BLOOD_DAEMON="0", BLOOD_CALLS="off",
        )

        def run(*args):
            subprocess.run(args, cwd=work, env=env, check=True)

        if windows:
            env.update(
                SYSTEMROOT=os.environ["SYSTEMROOT"], REPL_CLANG=str(clang),
                REPL_AR=str(clang.with_name("llvm-ar.exe")),
                BLOOD_CC=str(root / "cc.exe"), BLOOD_WIN_DIRECT_LLD="off",
            )
            shutil.copyfile(entry, work / "driver.c")
            run(clang, "driver.c", "-o", "../cc.exe")
            args = ["bgrep.main" if search else "blood.repl.main"]
        else:
            env.update(BLOOD_CC=str(clang), BLOOD_LLVM_BIN=str(clang.parent))
            if not search:
                shutil.copyfile(entry, work / "compiler/repl/freehands_entry.blood")
            args = ["--emit", "staticlib", "bgrep.bgrep_run" if search else "blood.repl.fh_blood_main"]

        # Stage source without checking the entire compiler. The build checks
        # only the chosen entry and its dependencies in the fresh store.
        run(blood, "load", "--stage-only", ".")
        run(blood, "build", "--release" if search else "--dev", *args, "-o", "../" + output.name)
        if windows and search:
            # Blood's Windows backend emits COFF for an executable. Keep its
            # runtime initialization, but leave Rust as the process entry.
            run(clang.with_name("llvm-objcopy.exe"), "--redefine-sym",
                "main=bgrep_main", root / output.name)
        shutil.copyfile(root / output.name, output)


if __name__ == "__main__":
    main()
