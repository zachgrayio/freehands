"""No Harbor, Docker or model required."""
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase

from evals.distribution import distribution_files


class DistributionTests(TestCase):
    def test_cpp_optional_sysroot(self):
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
            self.assertNotIn(key, distribution_files(binary, 'cpp'))
            sdk = root / key
            sdk.mkdir(parents=True)
            (sdk.parent / 'private').touch()
            files = distribution_files(binary, 'cpp')
            self.assertEqual(files[key], sdk)
            self.assertNotIn(sdk.parent / 'private', files.values())
            (sdk / 'vector').symlink_to(sdk.parent / 'private')
            with self.assertRaisesRegex(ValueError, 'Clang resource'):
                distribution_files(binary, 'cpp')
