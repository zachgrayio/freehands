"""Blood builds run as native actions, including on agents with no Bash."""

def executable_name(name):
    """Use the platform's installed filename, including for Skylib launchers."""
    return select({
        "@platforms//os:windows": name + ".exe",
        "//conditions:default": name,
    })

# Release actions run a parallel compiler and a pool of Clang children. Don't
# schedule them like single-core, 250 MB actions alongside the other workers.
def _host_resources(_os, _inputs):
    return {"cpu": 8, "memory": 4096}

def _compiler_resources(_os, _inputs):
    # The REPL also compiles most of the compiler itself.
    return {"cpu": 8, "memory": 12288}

def _build(ctx):
    out = ctx.actions.declare_file(ctx.attr.out)
    standalone = ctx.attr.mode == "tool"
    tools = [ctx.file.compiler, ctx.file.clang]
    inputs = tools + ctx.files.srcs + ([] if standalone else [ctx.file.archive])
    args = ctx.actions.args()
    args.add(ctx.attr.mode)
    args.add(ctx.attr.entry if standalone else ctx.file.archive)
    args.add_all(tools)
    args.add(out)
    # Directory artifacts are search roots, not individual command arguments.
    args.add_all(ctx.files.crt, expand_directories = False)
    args.add_all(ctx.files.native_libs)
    args.add_all(ctx.files.srcs)
    ctx.actions.run(
        executable = ctx.file.driver,
        inputs = depset(inputs + ctx.files.native_libs + ctx.files.link_tools + ctx.files.crt),
        arguments = [args],
        outputs = [out],
        resource_set = {
            "--release": _host_resources,
            "compiler": _compiler_resources,
            "worker-release": _compiler_resources,
        }.get(ctx.attr.mode),
        mnemonic = "BloodBuild",
        progress_message = "Building %{label} with Blood",
        use_default_shell_env = True,
    )
    return [DefaultInfo(executable = out, files = depset([out]))]

blood_build = rule(
    implementation = _build,
    executable = True,
    attrs = {
        "archive": attr.label(default = "@blood_source//file", allow_single_file = True),
        "clang": attr.label(default = ":clang", allow_single_file = True),
        "compiler": attr.label(mandatory = True, allow_single_file = True),
        "crt": attr.label_list(allow_files = True),
        "driver": attr.label(default = ":driver", allow_single_file = True),
        "link_tools": attr.label_list(allow_files = True),
        "native_libs": attr.label_list(allow_files = [".a", ".lib", ".tar"]),
        "entry": attr.string(),
        "mode": attr.string(mandatory = True, values = ["tool", "compiler", "worker", "worker-release", "--dev", "--release"]),
        "out": attr.string(mandatory = True),
        "srcs": attr.label_list(allow_files = [".blood", ".txt", ".json", ".bash"]),
    },
)
