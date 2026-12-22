"""Expose a single Windows worker from the current Buildkite build."""

def _worker(ctx):
    path = ctx.getenv("FREEHANDS_WINDOWS_CPP")
    if not path or not ctx.path(path).exists:
        fail("--config=prebuilt_cpp requires FREEHANDS_WINDOWS_CPP pointing to freehands_cpp.exe")
    ctx.symlink(path, "freehands_cpp.exe")
    ctx.file("BUILD.bazel", 'exports_files(["freehands_cpp.exe"])\n')

windows_cpp = repository_rule(implementation = _worker, local = True)
