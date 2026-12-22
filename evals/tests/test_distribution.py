"""No Harbor, Docker or model required."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase

from evals.distribution import distribution_files


class DistributionTests(TestCase):
    def test_cpp_requires_sysroot_and_notices(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / 'freehands'
            for exe in (binary, root / 'freehands_cpp'):
                exe.touch(mode=0o755)
            (root / 'code_modes').mkdir()
            (root / 'code_modes/cpp.toml').write_text('name = "cpp"\ncommand = "../freehands_cpp"\n')
            resources = root / 'clang_resources'
            (resources / 'include').mkdir(parents=True)
            (resources / 'include/stddef.h').touch()
            key = 'clang_resources/sysroot/include'
            with self.assertRaisesRegex(ValueError, 'Clang resource'):
                distribution_files(binary, 'cpp')
            sdk = root / key
            sdk.mkdir(parents=True)
            with self.assertRaisesRegex(ValueError, 'notices'):
                distribution_files(binary, 'cpp')
            licenses = resources / 'licenses'
            licenses.mkdir()
            inventory = Path(__file__).resolve().parents[2] / 'code_modes/cpp/licenses.json'
            groups = json.loads(inventory.read_text())
            for name in groups['common']:
                (licenses / name).write_text(name)
            private = sdk.parent / 'private'
            private.write_text('private')
            with self.assertRaisesRegex(ValueError, 'notices'):
                distribution_files(binary, 'cpp')
            for name in groups['linux']:
                (licenses / name).write_text(name)
            for name in ('unexpected', 'Zig.txt'):
                bad = licenses / name
                bad.unlink(missing_ok=True)
                bad.symlink_to(private)
                with self.assertRaisesRegex(ValueError, 'notice'):
                    distribution_files(binary, 'cpp')
                bad.unlink()
            (licenses / 'Zig.txt').touch()
            with self.assertRaisesRegex(ValueError, 'notice'):
                distribution_files(binary, 'cpp')
            (licenses / 'Zig.txt').write_text('Zig')
            files = distribution_files(binary, 'cpp')
            self.assertEqual(files[key], sdk)
            self.assertEqual(files['clang_resources/licenses'], licenses)
            self.assertNotIn(sdk.parent / 'private', files.values())
            (sdk / 'vector').symlink_to(sdk.parent / 'private')
            with self.assertRaisesRegex(ValueError, 'Clang resource'):
                distribution_files(binary, 'cpp')
