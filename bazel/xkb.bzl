"""Track the Linux desktop ABI supplied by libxkbcommon-dev."""

def _xkb(ctx):
    pkg = ctx.which("pkg-config")
    if not pkg:
        fail("Install pkg-config and libxkbcommon-dev")
    lib = ctx.execute([pkg, "--variable=libdir", "xkbcommon"])
    if lib.return_code or not lib.stdout.strip():
        fail("Install libxkbcommon-dev: " + lib.stderr)
    ctx.symlink(lib.stdout.strip() + "/libxkbcommon.so", "libxkbcommon.so")
    ctx.file("BUILD.bazel", '''
load("@rules_cc//cc:cc_import.bzl", "cc_import")
cc_import(name = "xkb", shared_library = "libxkbcommon.so", visibility = ["//visibility:public"])
''')

xkb = repository_rule(implementation = _xkb, local = True)
