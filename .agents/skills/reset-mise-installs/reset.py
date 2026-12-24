"""Reset only shipped mise provider selections and registrations (Python 3.11+)."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib

WORKERS = {"babashka": "worker.clj", "nbb": "worker.mjs"}


def lock_config(file):
    # Match Freehands' nonblocking config.lock. Closing the file releases it.
    if os.name == "nt":
        import msvcrt

        msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
    else:
        import fcntl

        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)


def selections(path, targets):
    if not path.exists():
        return None
    data = json.loads(path.read_bytes())
    if not isinstance(data, dict):
        raise ValueError("Expected an object in config.json")
    changed = False
    if data.get("tool") in targets:
        del data["tool"]
        changed = True
    ids = data.get("auto_providers")
    if ids is not None:
        if not isinstance(ids, list) or not all(isinstance(i, str) for i in ids):
            raise ValueError("Expected a list of provider IDs")
        keep = [i for i in ids if i not in targets]
        if keep != ids:
            changed = True
            if keep:
                data["auto_providers"] = keep
            else:
                del data["auto_providers"]  # Restore bundled defaults, never [].
    return data if changed else None


def save(path, data):
    tmp = tempfile.NamedTemporaryFile(dir=path.parent, delete=False)
    stage = Path(tmp.name)
    try:
        with tmp:
            tmp.write((json.dumps(data, indent=2, allow_nan=False) + "\n").encode())
        os.replace(stage, path)
    finally:
        stage.unlink(missing_ok=True)


def reset(exe, home, targets, apply):
    def cli(root, *args):
        return subprocess.check_output(
            [exe, "--home", root, "code_mode", *args], encoding="utf-8"
        ).splitlines()

    def verify(root):
        lines = cli(root, "list")
        for name in targets:
            if f"{name} (pending: code_mode install {name})" not in lines:
                raise ValueError(f"{name} is not pending. Check the build and provider sources.")

    # Prove this executable ships each requested source before removing anything.
    with tempfile.TemporaryDirectory() as empty:
        verify(empty)
    if not home.is_dir():
        raise ValueError("Expected an existing Freehands home")
    modes = home / "code_modes"
    config = home / "config.json"
    lock = home / "config.lock"
    for path in (config, lock, modes):
        if path.is_symlink() or path.resolve() != path:
            raise ValueError(f"Refusing redirected path: {path}")
    remove = []
    for name in targets:
        if os.path.lexists(modes / name):
            raise ValueError(f"{name} has a user drop-in. Leave it intact; use a test home.")
        path = modes / f"{name}.toml"
        if path.is_symlink():
            raise ValueError(f"Refusing linked registration: {path}")
        if path.exists():
            with path.open("rb") as file:
                plugin = tomllib.load(file)
            args = plugin.get("args")
            if not isinstance(args, list) or not all(isinstance(arg, str) for arg in args):
                raise ValueError(f"Expected args to be a list of strings in {name}.toml")
            suffix = ("optional_code_modes", name, WORKERS[name])
            if plugin.get("name") != name or not any(
                Path(arg).parts[-3:] == suffix for arg in args
            ):
                raise ValueError(f"Not a shipped {name} registration; refusing to remove it")
            remove.append(name)
    if not apply:
        print("Would remove:", ", ".join(remove) or "nothing")
        print("Update selections:", selections(config, targets) is not None)
        return
    with lock.open("a+b") as file:
        file.seek(0)
        lock_config(file)
        updated = selections(config, targets)
        if updated is not None:
            save(config, updated)
        for name in remove:
            cli(home, "remove", name)
    verify(home)
    print("Pending:", ", ".join(targets))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", required=True, type=Path)
    parser.add_argument("--home", required=True, type=Path)
    parser.add_argument("--apply", action="store_true", help="apply the reset (default: preview)")
    parser.add_argument("target", nargs="?", choices=["both", *WORKERS], default="both")
    args = parser.parse_args()
    targets = list(WORKERS) if args.target == "both" else [args.target]
    try:
        reset(args.exe.resolve(strict=True), args.home.resolve(strict=True), targets, args.apply)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Reset stopped: {error}\n")
