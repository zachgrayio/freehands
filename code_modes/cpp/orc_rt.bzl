"""Build the native COFF runtime with MSVC STL, independently of MinGW cells."""

def _runtime_platform_impl(_settings, _attr):
    return {"//command_line_option:platforms": "//code_modes/cpp:runtime_platform"}

_runtime_platform = transition(
    implementation = _runtime_platform_impl,
    inputs = [],
    outputs = ["//command_line_option:platforms"],
)

def _runtime_resource_impl(ctx):
    archive = ctx.file.archive
    rc = ctx.actions.declare_file(ctx.label.name + ".rc")
    resource = ctx.actions.declare_file(ctx.label.name + ".res")
    ctx.actions.write(rc, '1 RCDATA "{}"\n'.format(archive.path))
    ctx.actions.run(
        executable = ctx.executable._rc,
        inputs = [rc, archive],
        outputs = [resource],
        arguments = ["-no-preprocess", "-fo", resource.path, rc.path],
    )
    return [DefaultInfo(files = depset([resource]))]

runtime_resource = rule(
    implementation = _runtime_resource_impl,
    attrs = {
        "archive": attr.label(allow_single_file = True, cfg = _runtime_platform),
        "_rc": attr.label(default = "@llvm//tools:llvm-rc", allow_files = True, executable = True, cfg = "exec"),
        "_allowlist_function_transition": attr.label(default = "@bazel_tools//tools/allowlists/function_transition_allowlist"),
    },
)
