"""Locate an installed Freehands provider and pin the Codex distribution for both suites."""

import hashlib
import json
import os
import re
import tomllib
from pathlib import Path

CODE_MODES = ('bash', 'starlark', 'ocaml', 'javascript', 'cpp')
# Auto is an explicit matrix arm, not another executable or a published default.
MATRIX_TOOLS = (*CODE_MODES, 'auto')
AUTO_PROVIDERS = (*CODE_MODES, 'sql')
BAZEL_BINARY = Path(__file__).resolve().parents[1] / 'bazel-bin/src/bin/terminal'

# @openai/codex 0.178.0, Linux x86-64
CODEX_FILES = {
    'bin/codex': 'fd1a66f8a2b9da897fab5da8918ed8fa34c821e16ab15c1ecf3dc82dce89d3f4',
    'bin/codex-code-mode-host': '306aa18f40b8c03bf9198300eba0bc9f19c59db4303c68a469dfe4fcf4541f31',
    'codex-path/rg': 'a60f4ad2206cb0234c077d9789231fd8a0f9895ff2e2dbbb3d2c944dc14b2613',
}


def installed_binary():
    if binary := os.getenv('FREEHANDS_BINARY'):
        return Path(binary)
    if BAZEL_BINARY.is_file():
        return BAZEL_BINARY
    root = os.getenv('CARGO_INSTALL_ROOT') or os.getenv('CARGO_HOME') or Path.home() / '.cargo'
    return Path(root) / 'bin/freehands'


def matrix_modes(binary, tool=None):
    if tool:
        return (tool,)
    # A standard (non-LLVM) installation still supports the original matrix.
    manifests = binary.resolve().parent / 'code_modes'
    if manifests.is_dir() and not (manifests / 'cpp.toml').exists():
        return tuple(mode for mode in CODE_MODES if mode != 'cpp')
    return CODE_MODES


def providers(tool):
    return AUTO_PROVIDERS if tool == 'auto' else (tool,)


def distribution_files(binary, tool):
    files = {}
    for provider in providers(tool):
        files.update(provider_files(binary, provider))
    return files


def provider_files(binary, tool):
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
    files = {'freehands': binary, f'code_modes/{manifest.name}': manifest, worker.name: worker}
    if tool == 'cpp':
        # Linux evals need builtin headers and, for --//:bundled_cpp, the
        # staged sysroot headers. Never upload arbitrary siblings or links.
        resources = binary.parent / 'clang_resources'
        headers = resources / 'include'
        if resources.is_symlink() or not (headers / 'stddef.h').is_file():
            raise ValueError(f'Missing bundled Clang headers: {headers}')
        trees = [headers]
        sdk = resources / 'sysroot'
        if sdk.is_symlink():
            raise ValueError(f'Unexpected Clang resource: {sdk}')
        if sdk.is_dir():
            trees.append(sdk / 'include')
        for tree in trees:
            if tree.is_symlink() or not tree.is_dir():
                raise ValueError(f'Unexpected Clang resource: {tree}')
            for entry in tree.rglob('*'):
                if entry.is_symlink() or not (entry.is_file() or entry.is_dir()):
                    raise ValueError(f'Unexpected Clang resource: {entry}')
            files[tree.relative_to(binary.parent).as_posix()] = tree
        # The licensing directory is uploaded as a tree. Only transfer the
        # notices in the package inventory, never arbitrary files or links.
        licenses = resources / 'licenses'
        inventory = Path(__file__).resolve().parents[1] / 'code_modes/cpp/licenses.json'
        groups = json.loads(inventory.read_text(encoding='utf-8'))
        required = set(groups['common'] + (groups['linux'] if sdk.is_dir() else []))
        if licenses.is_symlink() or not licenses.is_dir():
            raise ValueError(f'Missing C++ notices: {licenses}')
        if {entry.name for entry in licenses.iterdir()} != required:
            raise ValueError(f'Missing or unexpected C++ notices: {licenses}')
        for name in required:
            notice = licenses / name
            if notice.is_symlink() or not notice.is_file() or not notice.stat().st_size:
                raise ValueError(f'Invalid C++ notice: {notice}')
        files['clang_resources/licenses'] = licenses
    return files


def digest(path):
    if not path.is_dir():
        with path.open('rb') as f:
            return hashlib.file_digest(f, 'sha256').hexdigest()
    tree = hashlib.sha256()
    for entry in sorted(path.rglob('*')):
        if entry.is_file():
            tree.update(bytes(entry.relative_to(path)) + b'\0' + bytes.fromhex(digest(entry)))
    return tree.hexdigest()
