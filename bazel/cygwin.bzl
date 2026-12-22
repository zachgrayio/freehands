"""Fetch opam's Windows build prerequisites once per Bazel output base."""

def _cygwin(ctx):
    if not ctx.os.name.startswith("windows"):
        ctx.file("BUILD.bazel", "")
        return

    script = ctx.path(ctx.attr._script)
    sha256, filename = ctx.read(ctx.attr._checksum).strip().split("  ")
    git = ctx.which("git.exe")
    if not git:
        fail("Install Git for Windows to build the OCaml SDK")
    bash = ctx.getenv("FREEHANDS_BASH") or git.dirname.dirname.get_child("bin/bash.exe")
    ctx.download(
        url = "https://cygwin.com/setup/" + filename,
        output = "setup-x86_64.exe",
        sha256 = sha256,
        executable = True,
    )
    ctx.report_progress("Preparing private Cygwin tools for the OCaml SDK")
    result = ctx.execute([bash, script, "."], timeout = 900)
    if result.return_code:
        fail("Cygwin setup failed (%d): %s%s" % (result.return_code, result.stdout, result.stderr))
    ctx.delete("setup-x86_64.exe")
    ctx.file("BUILD.bazel", 'exports_files(["root/etc/setup/installed.db"])\n')

cygwin = repository_rule(
    implementation = _cygwin,
    attrs = {
        "_script": attr.label(default = "//code_modes/ocaml:toolchain/cygwin.sh"),
        "_checksum": attr.label(default = "//code_modes/ocaml:toolchain/cygwin.sha256"),
    },
)
