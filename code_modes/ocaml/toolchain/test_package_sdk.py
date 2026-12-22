"""Unit tests for package_sdk.py (no opam build required)."""

import sys
import tempfile
import unittest
from pathlib import Path

TOOLCHAIN_DIR = Path(__file__).resolve().parent
if str(TOOLCHAIN_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLCHAIN_DIR))

import package_sdk  # noqa: E402


class PackageSdkTests(unittest.TestCase):
    def test_release_archive_names(self) -> None:
        self.assertEqual(
            package_sdk.archive_filename("Linux", "x86_64"),
            "ocaml-sdk-x86_64-unknown-linux-gnu.tar.gz",
        )
        self.assertEqual(
            package_sdk.archive_filename("Darwin", "arm64"),
            "ocaml-sdk-aarch64-apple-darwin.tar.gz",
        )
        self.assertEqual(
            package_sdk.archive_filename("Windows", "AMD64"),
            "ocaml-sdk-x86_64-pc-windows-msvc.zip",
        )
        with self.assertRaises(RuntimeError):
            package_sdk.archive_filename("Windows", "ARM64")

    def test_runtime_archive_names(self) -> None:
        unix = package_sdk.runtime_archive_names(windows=False)
        self.assertIn("libcamlrun.a", unix)
        self.assertNotIn("flexdll_msvc64.obj", unix)

        win = package_sdk.runtime_archive_names(windows=True)
        self.assertIn("libcamlrun.lib", win)
        self.assertIn("flexdll_msvc64.obj", win)

    def test_macos_otool_portability(self) -> None:
        clean = (
            "/tmp/ocaml_sdk/ocamlrun:\n"
            "\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\n"
        )
        package_sdk.check_macos_otool_output(clean, "ocamlrun")

        homebrew = (
            "/tmp/ocaml_sdk/ocamlrun:\n"
            "\t/opt/homebrew/opt/zstd/lib/libzstd.1.dylib (compatibility version 1.0.0)\n"
            "\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\n"
        )
        with self.assertRaisesRegex(RuntimeError, "libzstd"):
            package_sdk.check_macos_otool_output(homebrew, "ocamlrun")

    def test_linux_ldd_portability(self) -> None:
        clean = (
            "\tlinux-vdso.so.1 (0x00007ffc)\n"
            "\tlibm.so.6 => /lib/x86_64-linux-gnu/libm.so.6 (0x00007f)\n"
            "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f)\n"
            "\t/lib64/ld-linux-x86-64.so.2 (0x00007f)\n"
        )
        package_sdk.check_linux_ldd_output(clean, "ocamlrun")

        leaky = (
            "\tlinux-vdso.so.1 (0x00007ffc)\n"
            "\tlibzstd.so.1 => /lib/x86_64-linux-gnu/libzstd.so.1 (0x00007f)\n"
            "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f)\n"
        )
        with self.assertRaisesRegex(RuntimeError, "libzstd"):
            package_sdk.check_linux_ldd_output(leaky, "ocamlrun")

    def test_verify_sdk_rejects_incomplete_directory(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(RuntimeError, "Missing or empty SDK artifact"):
                package_sdk.verify_sdk(Path(tmp), check_portable=False)


if __name__ == "__main__":
    unittest.main()
