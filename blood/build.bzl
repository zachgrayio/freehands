"""Blood builds run as native actions, including on agents with no Bash."""

def _build(ctx):
    out = ctx.actions.declare_file(ctx.attr.out)
    inputs = [ctx.file.archive, ctx.file.compiler, ctx.file.clang] + ctx.files.srcs
    args = ctx.actions.args()
    args.add(ctx.attr.mode)
    args.add_all(inputs[:3])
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
        "mode": attr.string(mandatory = True, values = ["compiler", "--dev", "--release"]),
        "out": attr.string(mandatory = True),
        "srcs": attr.label_list(allow_files = [".blood", ".txt", ".json"]),
    },
)
