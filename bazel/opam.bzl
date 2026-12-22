"""Provision a native OCaml SDK and compile embedded bytecode independently."""

def _environment(ctx):
    env = {}
    for key in ["PATH", "HOME", "USERPROFILE", "ComSpec", "FREEHANDS_BASH", "FREEHANDS_CI_CONTAINER"]:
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

def _sdk(ctx):
    sdk = ctx.actions.declare_directory("ocaml_sdk")
    headers = ctx.actions.declare_directory("runtime/caml")
    archives = [ctx.actions.declare_file("runtime/" + name) for name in ctx.attr.archives]
    env = dict(ctx.attr.environment)
    if ctx.file.cygwin:
        # This unsandboxed host action uses the repository in place. Key the
        # cache on package versions, not machine-specific installation paths.
        env["FREEHANDS_CYGWIN_DB"] = ctx.file.cygwin.path
    ctx.actions.run(
        executable = ctx.attr.builder[DefaultInfo].files_to_run,
        arguments = ["--bazel-export", ctx.file.bootstrap.path, sdk.path, headers.path] + [a.path for a in archives],
        inputs = [ctx.file.bootstrap] + ctx.files.lock + ctx.files.cygwin,
        outputs = [sdk, headers] + archives,
        # Only building the SDK needs native opam installation prerequisites.
        execution_requirements = {"no-remote-exec": "1", "no-sandbox": "1"},
        use_default_shell_env = True,
        env = env,
        mnemonic = "OcamlSdk",
        progress_message = "Building locked OCaml SDK",
    )
    return [
        DefaultInfo(files = depset([sdk])),
        OutputGroupInfo(headers = depset([headers]), runtime = depset(archives)),
    ]

ocaml_sdk = rule(
    implementation = _sdk,
    attrs = {
        "archives": attr.string_list(mandatory = True),
        "bootstrap": attr.label(allow_single_file = True, mandatory = True),
        "builder": attr.label(executable = True, cfg = "exec", mandatory = True),
        "cygwin": attr.label(allow_single_file = True),
        "environment": attr.string_dict(),
        "lock": attr.label_list(allow_files = True, mandatory = True),
    },
)

def _bytecode(ctx):
    output = ctx.actions.declare_file(ctx.label.name + ".c")
    ctx.actions.run(
        executable = ctx.attr.compiler[DefaultInfo].files_to_run,
        inputs = [ctx.file.sdk] + ctx.files.srcs,
        arguments = [ctx.file.sdk.path, output.path] + [s.path for s in ctx.files.srcs],
        outputs = [output],
        mnemonic = "OcamlBytecode",
    )
    return [DefaultInfo(files = depset([output]))]

ocaml_bytecode = rule(
    implementation = _bytecode,
    attrs = {
        "compiler": attr.label(executable = True, cfg = "exec", mandatory = True),
        "sdk": attr.label(allow_single_file = True, mandatory = True),
        "srcs": attr.label_list(allow_files = True, mandatory = True),
    },
)
