"""Expose license files that the upstream Bazel overlays do not export."""

def _notices(ctx):
    root = ctx.path(ctx.attr.root).dirname
    for name, src in ctx.attr.files.items():
        ctx.file(name, ctx.read(root.get_child(src)), executable = False)
    ctx.file("BUILD.bazel", "exports_files(%s)\n" % repr(ctx.attr.files.keys()))

notices = repository_rule(
    implementation = _notices,
    attrs = {
        "root": attr.label(mandatory = True),
        "files": attr.string_dict(mandatory = True),
    },
)
