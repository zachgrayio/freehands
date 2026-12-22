"""The bundled providers shared by the CLI, verifier and installer."""

load("@bazel_lib//lib:copy_file.bzl", "COPY_FILE_TOOLCHAINS", "copy_file_action")

MODES = ["bash", "cpp", "javascript", "ocaml", "sql", "starlark"]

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
# runfiles, so even the C++ smoke test bootstraps the private OCaml SDK.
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
