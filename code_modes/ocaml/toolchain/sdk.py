"""Build, verify and export a relocatable OCaml 5.3 SDK from a locked opam switch.

Usage:
    # Build a verified release archive in the current directory (or --out DIR):
    python3 code_modes/ocaml/toolchain/sdk.py [--out DIR]

    # Build an unpacked SDK directory for a local full-source Bazel build:
    python3 code_modes/ocaml/toolchain/sdk.py --dir /path/to/ocaml-sdk
"""

from __future__ import annotations

import argparse
import hashlib
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

TOOLCHAIN_DIR = Path(__file__).resolve().parent
OCAML_DIR = TOOLCHAIN_DIR.parent
REPO_ROOT = OCAML_DIR.parents[1]

WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
RUNTIME = (
    "shexp.process,base,yojson,re,ppx_string.runtime,"
    "ppx_sexp_conv.runtime-lib,ppx_compare.runtime-lib,ppx_here.runtime-lib"
)
EXTENSIONS = "ppx_let,ppx_string,ppx_sexp_conv,ppx_sexp_value,ppx_sexp_message,ppx_compare"

RUNTIME_LIBS = (
    "base_internalhash_types_stubs",
    "base_stubs",
    "ocaml_intrinsics_kernel_stubs",
    "posixat_stubs",
    "shexp_bigstring_io_stubs",
    "shexp_bigstring_stubs",
    "spawn_stubs",
    "threads",
    "unixbyt",
    "camlrun",
)

LINUX_ALLOWED_LIBS = (
    "linux-vdso.so.",
    "ld-linux-",
    "libc.so.",
    "libm.so.",
    "libdl.so.",
    "libpthread.so.",
    "librt.so.",
    "libgcc_s.so.",
)

MACOS_ALLOWED_PREFIXES = (
    "/usr/lib/",
    "/System/Library/",
)

RELEASE_ARCHIVES = {
    ("linux", "x86_64"): "ocaml-sdk-x86_64-unknown-linux-gnu.tar.gz",
    ("darwin", "arm64"): "ocaml-sdk-aarch64-apple-darwin.tar.gz",
    ("windows", "x86_64"): "ocaml-sdk-x86_64-pc-windows-msvc.zip",
}


def export(prefix: Path, sdk: Path, headers: Path, archives: list[Path]) -> None:
    bin_dir = prefix / "bin"
    lib = prefix / "lib"
    sdk.mkdir(parents=True, exist_ok=True)
    for tool in ("ocamlrun", "ocamlc.opt"):
        shutil.copy(bin_dir / (tool + EXE), sdk / (tool + EXE))

    # Resolve findlib metadata once, before discarding the absolute switch prefix.
    def query(*args: str) -> list[str]:
        return subprocess.check_output(
            [bin_dir / ("ocamlfind" + EXE), "query", "-recursive", *args],
            text=True,
        ).splitlines()

    runtime = [Path(p).relative_to(lib).as_posix() for p in query(RUNTIME)]
    (sdk / "runtime.txt").write_text("\n".join(runtime))
    packages = query(
        "-predicates",
        "byte,mt,mt_posix,ppx_driver,custom_ppx",
        "-format",
        "%d|%a",
        f"compiler-libs.toplevel,{RUNTIME},{EXTENSIONS}",
    )
    link = []
    for line in packages:
        directory, archive = line.split("|", 1)
        link.append(Path(directory).relative_to(lib).as_posix() + "|" + archive)
    (sdk / "link.txt").write_text("\n".join(link))
    for path in lib.rglob("*"):
        if path.suffix in (".cma", ".cmi", ".cmo"):
            dest = sdk / path.relative_to(lib)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(path, dest)
    shutil.copytree(lib / "ocaml/caml", headers, dirs_exist_ok=True)
    for archive in archives:
        (source,) = lib.rglob(archive.name)
        archive.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(source, archive)


def normalize_arch(machine: str) -> str:
    m = machine.lower()
    if m in ("x86_64", "amd64"):
        return "x86_64"
    if m in ("arm64", "aarch64"):
        return "arm64"
    return m


def archive_filename(system: str | None = None, machine: str | None = None) -> str:
    sys_name = (system or platform.system()).lower()
    arch = normalize_arch(machine or platform.machine())
    name = RELEASE_ARCHIVES.get((sys_name, arch))
    if not name:
        raise RuntimeError(
            f"Unsupported release SDK platform: {sys_name}/{arch}. "
            "Use --dir for a local full-source build on other platforms."
        )
    return name


def runtime_archive_names(windows: bool = WINDOWS) -> list[str]:
    if windows:
        return [f"lib{lib}.lib" for lib in RUNTIME_LIBS] + ["flexdll_msvc64.obj"]
    return [f"lib{lib}.a" for lib in RUNTIME_LIBS]


def check_macos_otool_output(output: str, binary: str) -> None:
    lines = output.splitlines()
    for line in lines[1:]:
        dep = line.strip().split(" (", 1)[0].strip()
        if not dep:
            continue
        if not dep.startswith(MACOS_ALLOWED_PREFIXES):
            raise RuntimeError(
                f"Non-portable macOS dependency in {binary}: {dep}. "
                "Keep Homebrew libraries out of the OCaml SDK build."
            )


def check_linux_ldd_output(output: str, binary: str) -> None:
    for raw in output.splitlines():
        line = raw.strip()
        if not line or line.startswith("statically linked"):
            continue
        lib = line.split("=>", 1)[0].strip()
        # Strip leading path for absolute loader entries like /lib64/ld-linux-x86-64.so.2.
        basename = Path(lib.split()[0]).name
        if not basename.startswith(LINUX_ALLOWED_LIBS):
            raise RuntimeError(
                f"Non-portable Linux dependency in {binary}: {line}. "
                "Build inside the Bookworm glibc 2.36 toolchain container without host libs."
            )


def check_portability(sdk_dir: Path) -> None:
    sys_name = platform.system().lower()
    tools = [sdk_dir / ("ocamlrun" + EXE), sdk_dir / ("ocamlc.opt" + EXE)]
    if sys_name == "darwin":
        for tool in tools:
            out = subprocess.check_output(["otool", "-L", str(tool)], text=True)
            check_macos_otool_output(out, tool.name)
    elif sys_name == "linux":
        for tool in tools:
            out = subprocess.check_output(["ldd", str(tool)], text=True)
            check_linux_ldd_output(out, tool.name)


def verify_sdk(root: Path, *, check_portable: bool) -> None:
    sdk_dir = root / "ocaml_sdk"
    runtime_dir = root / "runtime"
    required = [
        sdk_dir / ("ocamlrun" + EXE),
        sdk_dir / ("ocamlc.opt" + EXE),
        sdk_dir / "runtime.txt",
        sdk_dir / "link.txt",
        runtime_dir / "caml/mlvalues.h",
        *(runtime_dir / name for name in runtime_archive_names()),
    ]
    for path in required:
        if not path.is_file() or path.stat().st_size == 0:
            raise RuntimeError(f"Missing or empty SDK artifact: {path}")

    if check_portable:
        check_portability(sdk_dir)

    sources = [
        OCAML_DIR / "src/notebook.ml",
        OCAML_DIR / "src/pack.ml",
        OCAML_DIR / "src/prelude.ml",
        OCAML_DIR / "prompt.txt",
        OCAML_DIR / "jobs.txt",
        REPO_ROOT / "code_modes/protocol/rg.bash",
    ]
    with tempfile.TemporaryDirectory(prefix="fhsdk_verify_") as tmp:
        out_c = Path(tmp) / "notebook.c"
        subprocess.run(
            [
                sys.executable,
                str(TOOLCHAIN_DIR / "bytecode.py"),
                str(sdk_dir / "runtime.txt"),
                str(out_c),
                *(str(src) for src in sources),
            ],
            check=True,
        )
        if not out_c.is_file() or out_c.stat().st_size == 0:
            raise RuntimeError("bytecode.py produced an empty notebook.c")


def find_bash() -> Path:
    if "FREEHANDS_BASH" in os.environ:
        return Path(os.environ["FREEHANDS_BASH"])
    if WINDOWS:
        git = Path(subprocess.check_output(["git", "--exec-path"], text=True).strip())
        return git.parents[2] / "bin/bash.exe"
    bash = shutil.which("bash")
    if not bash:
        raise RuntimeError("bash is required to bootstrap the OCaml SDK")
    return Path(bash)


def tar_command() -> str:
    if WINDOWS:
        sysroot = os.environ.get("SYSTEMROOT")
        if not sysroot:
            raise RuntimeError("Missing SYSTEMROOT")
        return str(Path(sysroot) / "System32/tar.exe")
    return "tar"


def run_bootstrap(
    bootstrap: Path,
    sdk: Path,
    headers: Path,
    archives: list[Path],
    *,
    standalone: bool,
) -> None:
    """Build a fresh locked switch in a short temp dir and export relocatable outputs."""
    bash = find_bash()
    # Keep Windows paths short for opam and its private Cygwin install.
    if not standalone or (WINDOWS and len(str(Path.cwd())) <= 60):
        base_dir = Path.cwd()
    else:
        base_dir = Path(tempfile.gettempdir())
    with tempfile.TemporaryDirectory(dir=base_dir, prefix="o") as tmp:
        opam_root = Path(tmp).resolve()
        env = dict(os.environ, OPAMROOT=opam_root.as_posix())
        if standalone:
            # Prevent opportunistic linking against Homebrew or host libraries such as libzstd.
            for key in (
                "PKG_CONFIG_PATH",
                "PKG_CONFIG_LIBDIR",
                "CPATH",
                "C_INCLUDE_PATH",
                "CPLUS_INCLUDE_PATH",
                "LIBRARY_PATH",
                "FREEHANDS_CYGWIN",
            ):
                env.pop(key, None)
            if not WINDOWS:
                site = opam_root / "config.site"
                site.write_text("with_zstd=no\nac_cv_lib_zstd_ZSTD_createCCtx=no\n")
                env["CONFIG_SITE"] = str(site)
                env["PKG_CONFIG"] = "/usr/bin/false"
                env["with_zstd"] = "no"
                env["ac_cv_lib_zstd_ZSTD_createCCtx"] = "no"
        if WINDOWS:
            if not standalone and "FREEHANDS_CYGWIN_DB" in env:
                db = Path(env.pop("FREEHANDS_CYGWIN_DB")).resolve(strict=True)
                env["FREEHANDS_CYGWIN"] = str(db.parents[2])
            # Python uppercases Windows env keys; Cygwin's msvs-detect uses case-sensitive printenv.
            if "PROGRAMFILES(X86)" in env:
                env["ProgramFiles(x86)"] = env.pop("PROGRAMFILES(X86)")
            scratch = opam_root / "tmp"
            scratch.mkdir()
            env.update(TEMP=str(scratch), TMP=str(scratch))

        subprocess.run([str(bash), bootstrap.as_posix()], check=True, env=env)
        export(opam_root / ("win" if WINDOWS else "5.3.0"), sdk, headers, archives)


def build_into(stage: Path) -> None:
    archives = [stage / "runtime" / name for name in runtime_archive_names()]
    run_bootstrap(
        TOOLCHAIN_DIR / "bootstrap.sh",
        stage / "ocaml_sdk",
        stage / "runtime/caml",
        archives,
        standalone=True,
    )


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def copy_replace(src: Path, dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=dst.parent, delete=False) as tmp:
        tmp_path = Path(tmp.name)
    try:
        shutil.copyfile(src, tmp_path)
        os.replace(tmp_path, dst)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def build_directory(dest: Path, *, check_portable: bool) -> None:
    dest = dest.resolve()
    with tempfile.TemporaryDirectory(prefix="fhsdk_stage_") as tmp:
        stage = Path(tmp) / "sdk"
        build_into(stage)
        verify_sdk(stage, check_portable=check_portable)
        if dest.exists():
            shutil.rmtree(dest)
        shutil.copytree(stage, dest)
    print(f"Built verified OCaml SDK at {dest}", file=sys.stderr)
    print(
        f"Use with Bazel: bazel build --repo_env=FREEHANDS_OCAML_SDK={dest} //...",
        file=sys.stderr,
    )


def build_archive(out_dir: Path, *, check_portable: bool) -> None:
    name = archive_filename()
    out_dir = out_dir.resolve()
    with tempfile.TemporaryDirectory(prefix="fhsdk_pack_") as tmp:
        work = Path(tmp)
        stage = work / "stage"
        archive = work / name
        build_into(stage)

        tar = tar_command()
        pack_flag = "-a" if WINDOWS else "-z"
        subprocess.run([tar, pack_flag, "-cf", str(archive), "."], cwd=stage, check=True)

        unpacked = work / "unpacked"
        unpacked.mkdir()
        subprocess.run([tar, "-xf", str(archive)], cwd=unpacked, check=True)
        verify_sdk(unpacked, check_portable=check_portable)

        dest = out_dir / name
        copy_replace(archive, dest)
        digest = sha256_file(dest)

    print(f"sha256: {digest}  {name}", file=sys.stderr)
    # Only the archive filename goes to stdout so scripts/CI can capture it cleanly.
    print(name)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build and verify a relocatable OCaml 5.3 SDK from source."
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--out",
        type=Path,
        help="Write a verified release archive into DIR (default: current directory).",
    )
    mode.add_argument(
        "--dir",
        type=Path,
        help="Write an unpacked SDK directory into DIR for a local full-source Bazel build.",
    )
    mode.add_argument(
        "--bazel-export",
        nargs="+",
        metavar="PATH",
        help=argparse.SUPPRESS,
    )
    parser.add_argument(
        "--skip-portability-check",
        action="store_true",
        help="Skip ldd/otool dynamic-library portability checks.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.bazel_export is not None:
        paths = [Path(p) for p in args.bazel_export]
        if len(paths) < 4:
            raise RuntimeError("--bazel-export requires bootstrap, sdk, headers, and archives")
        run_bootstrap(paths[0], paths[1], paths[2], paths[3:], standalone=False)
    elif args.dir is not None:
        build_directory(args.dir, check_portable=False)
    else:
        build_archive(args.out or Path.cwd(), check_portable=not args.skip_portability_check)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
