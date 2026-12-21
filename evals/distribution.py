"""Select just the files needed for one Harbor trial from a trusted xtask install."""

import os
import re
import tomllib
from pathlib import Path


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
        raise ValueError(f'Expected an xtask provider manifest: {manifest}')
    worker = binary.parent / Path(command).name
    for path in (binary, worker):
        if path.is_symlink() or not path.is_file() or not os.access(path, os.X_OK):
            raise ValueError(f'Expected an installed executable: {path}')
    return {'freehands': binary, f'code_modes/{manifest.name}': manifest, worker.name: worker}
