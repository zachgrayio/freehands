"""Build the standalone OCaml worker with a host-native opam switch."""

def _environment(ctx):
    env = {}
    for key in ["PATH", "HOME", "USERPROFILE", "ComSpec", "FREEHANDS_OPAM_ROOT", "FREEHANDS_BASH", "FREEHANDS_CI_CONTAINER"]:
        value = ctx.getenv(key)
        if value:
            env[key] = value
    if ctx.os.name.startswith("windows"):
        # The private Cygwin install uses these to find Windows and MSVC.
        for key in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]:
            value = ctx.getenv(key) or ctx.getenv(key.upper())
            if value:
                env[key] = value
        env["ComSpec"] = ctx.getenv("COMSPEC") or ctx.getenv("ComSpec") or ctx.getenv("SYSTEMROOT", "C:\\Windows") + "\\System32\\cmd.exe"
    ctx.file("BUILD.bazel", "")
    ctx.file("env.bzl", "OPAM_ENV = " + repr(env))

opam_environment = repository_rule(implementation = _environment, local = True)

def _worker(ctx):
    output = ctx.actions.declare_file("bin/" + ctx.label.name + ctx.attr.suffix)
    ctx.actions.run(
        executable = ctx.executable.bootstrap,
        arguments = ["--bazel", output.path],
        inputs = ctx.files.srcs,
        outputs = [output],
        # opam needs a writable host switch on a miss. Unlike "local", these
        # restrictions still let Bazel cache and restore the standalone worker.
        execution_requirements = {"no-remote-exec": "1", "no-sandbox": "1"},
        use_default_shell_env = True,
        env = ctx.attr.environment,
        mnemonic = "OcamlNotebook",
    )
    return [DefaultInfo(executable = output)]

ocaml_worker = rule(
    implementation = _worker,
    executable = True,
    attrs = {
        "bootstrap": attr.label(executable = True, cfg = "exec", mandatory = True),
        "srcs": attr.label_list(allow_files = True),
        "environment": attr.string_dict(),
        "suffix": attr.string(),
    },
)
