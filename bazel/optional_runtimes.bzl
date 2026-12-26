"""Test-only Bzlmod extension that fetches locked Babashka, Node.js, nbb and Python
directly from the shipped mise.lock and aube-lock.yaml files.

Maintainers only update `mise.toml` + `mise lock`; no versions, URLs, or hashes
are duplicated here or in BUILD files. Archives are fetched lazily for the host
platform only when tests referencing these repositories run.
"""

_HOST_PLATFORMS = {
    ("linux", "x86_64"): "linux-x64",
    ("linux", "amd64"): "linux-x64",
    ("macos", "aarch64"): "macos-arm64",
    ("macos", "arm64"): "macos-arm64",
    ("windows", "x86_64"): "windows-x64",
    ("windows", "amd64"): "windows-x64",
}

def _host_platform(os_info):
    name = os_info.name.lower()
    if name.startswith("mac") or name.startswith("darwin"):
        os_key = "macos"
    elif name.startswith("windows"):
        os_key = "windows"
    elif name.startswith("linux"):
        os_key = "linux"
    else:
        os_key = name
    platform = _HOST_PLATFORMS.get((os_key, os_info.arch.lower()))
    if not platform:
        fail("Unsupported host platform for optional test runtimes: %s/%s" % (os_info.name, os_info.arch))
    return platform

def _unquote(value):
    s = value.strip()
    if len(s) >= 2 and s[0] == '"' and s[-1] == '"':
        return s[1:-1]
    return s

def _check_lockfile_version(text, label):
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith("lockfile_version"):
            _, val = line.split("=", 1)
            if val.strip() == "5":
                return
            fail("Unsupported mise.lock format in %s: expected lockfile_version = 5, got %s" % (label, val.strip()))
    fail("Missing lockfile_version in %s" % label)

def _parse_mise_platform(text, label, tool, platform):
    """Extract (url, sha256) for `[tools.<tool>."platforms.<platform>"]`."""
    _check_lockfile_version(text, label)
    header = '[tools.%s."platforms.%s"]' % (tool, platform)
    in_section = False
    url = ""
    sha256 = ""
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("["):
            if in_section:
                break
            in_section = line == header
            continue
        if not in_section or "=" not in line:
            continue
        key, val = line.split("=", 1)
        key = key.strip()
        val = _unquote(val)
        if key == "url":
            url = val
        elif key == "checksum":
            if not val.startswith("sha256:"):
                fail("Expected sha256 checksum in %s %s, got %s" % (label, header, val))
            sha256 = val.removeprefix("sha256:")
    if not url or not sha256:
        fail("Missing %s url/checksum in %s" % (header, label))
    return url, sha256

def _parse_aube_path(text, label, tool_header):
    """Extract `aube.path` from `[[tools."<tool>"]]` in mise.lock."""
    _check_lockfile_version(text, label)
    in_section = False
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("["):
            if in_section:
                break
            in_section = line == tool_header
            continue
        if in_section and line.startswith("aube") and "path" in line:
            after = line.split("path", 1)[1].split("=", 1)[1].strip()
            path = _unquote(after.split(",", 1)[0].split("}", 1)[0].strip())
            if path:
                return path
    fail("Missing aube.path under %s in %s" % (tool_header, label))

def _parse_aube_packages(text, label):
    """Extract [(name, version, integrity)] from `packages:` in aube-lock.yaml."""
    in_packages = False
    current = None
    packages = []
    for raw in text.splitlines():
        if not raw.strip() or raw.strip().startswith("#"):
            continue
        if not raw.startswith(" "):
            in_packages = raw.strip() == "packages:"
            current = None
            continue
        if not in_packages:
            continue
        if raw.startswith("  ") and not raw.startswith("   ") and raw.rstrip().endswith(":"):
            if current:
                fail("Missing integrity hash for %s@%s in %s" % (current[0], current[1], label))
            spec = raw.strip()[:-1].strip("'\"")
            if "@" not in spec:
                fail("Unexpected package key %r in %s" % (spec, label))
            current = spec.rsplit("@", 1)
        elif current and "integrity:" in raw:
            after = raw.split("integrity:", 1)[1]
            integrity = after.split("}", 1)[0].split(",", 1)[0].strip().strip("'\"")
            if not integrity.startswith("sha512-"):
                fail("Expected sha512 SRI integrity for %s@%s in %s" % (current[0], current[1], label))
            packages.append((current[0], current[1], integrity))
            current = None
    if current:
        fail("Missing integrity hash for %s@%s in %s" % (current[0], current[1], label))
    if not packages:
        fail("No npm packages found in %s" % label)
    return packages

def _optional_bb_repo_impl(ctx):
    platform = _host_platform(ctx.os)
    bb_url, bb_sha = _parse_mise_platform(
        ctx.read(ctx.attr.lock),
        str(ctx.attr.lock),
        "babashka",
        platform,
    )
    ctx.download_and_extract(url = bb_url, sha256 = bb_sha)
    if platform == "windows-x64":
        ctx.file("BUILD.bazel", """
exports_files(["bb.exe"])
alias(name = "bb", actual = "bb.exe", visibility = ["//visibility:public"])
""")
    else:
        ctx.file("BUILD.bazel", 'exports_files(["bb"])\n')

_optional_bb_repo = repository_rule(
    implementation = _optional_bb_repo_impl,
    attrs = {
        "lock": attr.label(mandatory = True, allow_single_file = True),
    },
)

def _optional_python_repo_impl(ctx):
    platform = _host_platform(ctx.os)
    url, sha = _parse_mise_platform(ctx.read(ctx.attr.lock), str(ctx.attr.lock), "python", platform)
    ctx.download_and_extract(url = url, sha256 = sha, stripPrefix = "python")
    executable = "python.exe" if platform == "windows-x64" else "bin/python3"
    ctx.file("BUILD.bazel", """
exports_files(["{python}"])
alias(name = "python", actual = "{python}", visibility = ["//visibility:public"])
filegroup(name = "files", srcs = glob(["**"]), visibility = ["//visibility:public"])
""".format(python = executable))

_optional_python_repo = repository_rule(
    implementation = _optional_python_repo_impl,
    attrs = {
        "lock": attr.label(mandatory = True, allow_single_file = True),
    },
)

def _optional_nbb_repo_impl(ctx):
    platform = _host_platform(ctx.os)
    node_url, node_sha = _parse_mise_platform(
        ctx.read(ctx.attr.lock),
        str(ctx.attr.lock),
        "node",
        platform,
    )
    node_archive = node_url.rsplit("/", 1)[1]
    node_prefix = node_archive.removesuffix(".tar.gz").removesuffix(".zip")
    ctx.download_and_extract(
        url = node_url,
        sha256 = node_sha,
        stripPrefix = node_prefix,
        output = "node",
    )
    node_rel = "node/node.exe" if platform == "windows-x64" else "node/bin/node"

    for name, version, integrity in _parse_aube_packages(ctx.read(ctx.attr.aube_lock), str(ctx.attr.aube_lock)):
        tarball = name.rsplit("/", 1)[-1]
        ctx.download_and_extract(
            url = "https://registry.npmjs.org/%s/-/%s-%s.tgz" % (name, tarball, version),
            integrity = integrity,
            stripPrefix = "package",
            output = "node_modules/" + name,
        )

    ctx.file("BUILD.bazel", """
exports_files(["{node}", "node_modules/nbb/cli.js"])
alias(name = "node", actual = "{node}", visibility = ["//visibility:public"])
alias(name = "nbb_bin", actual = "node_modules/nbb/cli.js", visibility = ["//visibility:public"])
filegroup(
    name = "nbb_modules",
    srcs = glob(["node_modules/**"], exclude_directories = 1),
    visibility = ["//visibility:public"],
)
""".format(node = node_rel))

_optional_nbb_repo = repository_rule(
    implementation = _optional_nbb_repo_impl,
    attrs = {
        "lock": attr.label(mandatory = True, allow_single_file = True),
        "aube_lock": attr.label(mandatory = True, allow_single_file = True),
    },
)

def _optional_runtimes_ext_impl(module_ctx):
    bb_lock = Label("//code_modes:optional/babashka/mise.lock")
    nbb_lock = Label("//code_modes:optional/nbb/mise.lock")
    aube_rel = _parse_aube_path(module_ctx.read(nbb_lock), str(nbb_lock), '[[tools."npm:nbb"]]')
    aube_lock = Label("//code_modes:optional/nbb/%s/aube-lock.yaml" % aube_rel)
    _optional_python_repo(name = "optional_python", lock = Label("//code_modes/optional/python:mise.lock"))
    _optional_bb_repo(name = "optional_bb", lock = bb_lock)
    _optional_nbb_repo(name = "optional_nbb", lock = nbb_lock, aube_lock = aube_lock)

optional_runtimes = module_extension(
    implementation = _optional_runtimes_ext_impl,
)
