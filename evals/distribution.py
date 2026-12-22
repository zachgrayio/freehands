"""Locate an installed Freehands provider and pin the Codex distribution for both suites."""

import os
import re
import tomllib
from pathlib import Path

CODE_MODES = ('bash', 'starlark', 'ocaml', 'javascript')

# @openai/codex 0.178.0, Linux x86-64
CODEX_FILES = {
    'bin/codex': 'fd1a66f8a2b9da897fab5da8918ed8fa34c821e16ab15c1ecf3dc82dce89d3f4',
    'bin/codex-code-mode-host': '306aa18f40b8c03bf9198300eba0bc9f19c59db4303c68a469dfe4fcf4541f31',
    'codex-path/rg': 'a60f4ad2206cb0234c077d9789231fd8a0f9895ff2e2dbbb3d2c944dc14b2613',
}


def installed_binary():
    if binary := os.getenv('FREEHANDS_BINARY'):
        return Path(binary)
    root = os.getenv('CARGO_INSTALL_ROOT') or os.getenv('CARGO_HOME') or Path.home() / '.cargo'
    return Path(root) / 'bin/freehands'


def distribution_files(binary, tool):
    # Match ToolMode before using the ID in a path. Never upload an entire Cargo bin directory.
    if not re.fullmatch(r'[a-z0-9_-]{1,64}', tool):
        raise ValueError('Invalid code mode ID')
    binary = binary.resolve()
    manifest = binary.parent / 'code_modes' / f'{tool}.toml'
    if manifest.parent.is_symlink() or manifest.is_symlink() or not manifest.is_file():
        raise ValueError(f'Missing bundled manifest: {manifest}')
    plugin = tomllib.loads(manifest.read_text(encoding='utf-8'))
    command = plugin.get('command')
    if plugin.get('name') != tool or not isinstance(command, str) or not re.fullmatch(
        r'\.\./freehands_[a-z0-9_-]+', command
    ):
        raise ValueError(f'Expected a bundled provider manifest: {manifest}')
    worker = binary.parent / Path(command).name
    for path in (binary, worker):
        if path.is_symlink() or not path.is_file() or not os.access(path, os.X_OK):
            raise ValueError(f'Expected an installed executable: {path}')
    return {'freehands': binary, f'code_modes/{manifest.name}': manifest, worker.name: worker}
