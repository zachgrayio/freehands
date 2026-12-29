"""The bundled providers shared by the CLI, verifier and installer."""

load("@bazel_lib//lib:copy_file.bzl", "COPY_FILE_TOOLCHAINS", "copy_file_action")
load("@platforms//host:constraints.bzl", "HOST_CONSTRAINTS")

# Default bundle: also used by the host for missing Auto provider warnings.
MODES = ["bash", "cpp", "javascript", "ocaml", "sql", "starlark"]

# Strip symbols and debug info from -c opt release binaries at link time.
# Keeps fastbuild symbols intact, preserves C++ ORC JIT dynamic exports, and
# runs before macOS arm64 ad-hoc signing.
OPT_STRIP_LINKOPTS = select({
    "//bazel:linux_opt": ["-Wl,--strip-all"],
    "//bazel:macos_opt": ["-Wl,-S", "-Wl,-x"],
    "//conditions:default": [],
})

OPT_STRIP_RUSTC_FLAGS = select({
    "//bazel:linux_opt": ["-Clink-arg=-Wl,--strip-all"],
    "//bazel:macos_opt": ["-Clink-arg=-Wl,-S", "-Clink-arg=-Wl,-x"],
    "//conditions:default": [],
})

# The bootstrap compiler must match both the build host and target.
def _blood_platform():
    if "@platforms//cpu:x86_64" in HOST_CONSTRAINTS:
        if "@platforms//os:windows" in HOST_CONSTRAINTS:
            return "//bazel:windows_x86_64"
        if "@platforms//os:linux" in HOST_CONSTRAINTS:
            return "//bazel:linux_x86_64"
    if "@platforms//os:osx" in HOST_CONSTRAINTS and "@platforms//cpu:aarch64" in HOST_CONSTRAINTS:
        return "//bazel:macos_aarch64"
    return None

BLOOD_PLATFORM = _blood_platform()

def with_blood(enabled, disabled):
    """Include the worker only in supported native builds."""
    if not BLOOD_PLATFORM:
        return disabled
    return select({
        BLOOD_PLATFORM: enabled,
        "//conditions:default": disabled,
    })

def _workers(modes):
    return ["//code_modes/%s:freehands_%s" % (m, m) for m in modes]

def _manifests(modes):
    return {"//code_modes/%s:plugin.toml" % m: m + ".toml" for m in modes}

NATIVE_MODES = MODES + ["blood"]
BUNDLED_MODES_ENV = with_blood(
    {"FREEHANDS_BUNDLED_MODES": ",".join(NATIVE_MODES)},
    {"FREEHANDS_BUNDLED_MODES": ",".join(MODES)},
)
WORKERS = with_blood(_workers(NATIVE_MODES), _workers(MODES))
MANIFESTS = with_blood(_manifests(NATIVE_MODES).keys(), _manifests(MODES).keys())
MANIFEST_RENAMES = with_blood(_manifests(NATIVE_MODES), _manifests(MODES))

# The desktop derives its app identity from the real executable. Copy it
# beside its providers under the same basename as the packaged host; a
# launcher symlink would resolve back into the compiler output directory.
def _host_binary(ctx):
    src = ctx.file.src
    out = ctx.actions.declare_file(src.basename)
    copy_file_action(ctx, src, out)
    runfiles = ctx.runfiles(files = ctx.files.data).merge_all([
        dep[DefaultInfo].default_runfiles
        for dep in ctx.attr.data
    ])
    return [DefaultInfo(executable = out, runfiles = runfiles)]

host_binary = rule(
    implementation = _host_binary,
    executable = True,
    attrs = {
        "src": attr.label(mandatory = True, allow_single_file = True),
        "data": attr.label_list(),
    },
    toolchains = COPY_FILE_TOOLCHAINS,
)

def _providers(ctx):
    # One data target; derive .exe from each worker's actual output, not the host.
    files = []
    for worker, manifest in zip(ctx.attr.workers, ctx.files.manifests):
        binary = worker[DefaultInfo].files_to_run.executable
        name = worker.label.name.removeprefix("freehands_")
        for src, path in [(binary, binary.basename), (manifest, "code_modes/" + name + ".toml")]:
            out = ctx.actions.declare_file(path)
            copy_file_action(ctx, src, out)
            files.append(out)
    return [
        DefaultInfo(files = depset(files), runfiles = ctx.runfiles(files = files)),
        OutputGroupInfo(cpp = depset([f for f in files if f.basename in ["freehands_cpp", "freehands_cpp.exe"]])),
    ]

# A native filegroup selects the output group but inherits every worker's
# runfiles, pulling unrelated workers into the C++ smoke test.
def _cpp_worker(ctx):
    files = ctx.attr.providers[OutputGroupInfo].cpp
    return [DefaultInfo(files = files, runfiles = ctx.runfiles(transitive_files = files))]

cpp_worker = rule(
    implementation = _cpp_worker,
    attrs = {"providers": attr.label(mandatory = True)},
)

providers = rule(
    implementation = _providers,
    attrs = {
        "workers": attr.label_list(),
        "manifests": attr.label_list(allow_files = True),
    },
    toolchains = COPY_FILE_TOOLCHAINS,
)
