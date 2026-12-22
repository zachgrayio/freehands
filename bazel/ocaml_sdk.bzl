"""Bzlmod module extension for a prebuilt or locally built OCaml SDK.

Usage in MODULE.bazel:
    ocaml_sdk = use_extension("//bazel:ocaml_sdk.bzl", "ocaml_sdk")
    ocaml_sdk.prebuilt(
        urls = {
            "x86_64-unknown-linux-gnu": "https://.../ocaml-sdk-x86_64-unknown-linux-gnu.tar.gz",
            "aarch64-apple-darwin": "https://.../ocaml-sdk-aarch64-apple-darwin.tar.gz",
            "x86_64-pc-windows-msvc": "https://.../ocaml-sdk-x86_64-pc-windows-msvc.zip",
        },
        sha256s = {
            "x86_64-unknown-linux-gnu": "...",
            "aarch64-apple-darwin": "...",
            "x86_64-pc-windows-msvc": "...",
        },
    )
    # Optional: pin a local full-source SDK directly in MODULE.bazel (or pass
    # --repo_env=FREEHANDS_OCAML_SDK=/abs/path/to/sdk without editing MODULE.bazel):
    # ocaml_sdk.local(path = "/abs/path/to/ocaml-sdk")
    use_repo(ocaml_sdk, "ocaml_sdk")
"""

_PLATFORM_TRIPLES = {
    ("linux", "x86_64"): "x86_64-unknown-linux-gnu",
    ("linux", "amd64"): "x86_64-unknown-linux-gnu",
    ("macos", "aarch64"): "aarch64-apple-darwin",
    ("macos", "arm64"): "aarch64-apple-darwin",
    ("windows", "x86_64"): "x86_64-pc-windows-msvc",
    ("windows", "amd64"): "x86_64-pc-windows-msvc",
}

def _host_triple(os_info):
    name = os_info.name.lower()
    if name.startswith("mac") or name.startswith("darwin"):
        os_key = "macos"
    elif name.startswith("windows"):
        os_key = "windows"
    elif name.startswith("linux"):
        os_key = "linux"
    else:
        os_key = name
    return _PLATFORM_TRIPLES.get((os_key, os_info.arch.lower()))

def _is_abs_path(path):
    return path.startswith("/") or (len(path) >= 2 and path[1] == ":")

def _ocaml_sdk_repo_impl(ctx):
    local_path = ctx.getenv("FREEHANDS_OCAML_SDK") or ctx.attr.local_path
    if local_path:
        if not _is_abs_path(local_path):
            fail("FREEHANDS_OCAML_SDK / ocaml_sdk.local(path) must be an absolute path, got: %s" % local_path)
        root = ctx.path(local_path)
        if not root.get_child("ocaml_sdk/runtime.txt").exists or not root.get_child("runtime/caml").exists:
            fail(
                "Invalid local OCaml SDK at %s (expected ocaml_sdk/runtime.txt and runtime/caml). " % local_path +
                "Build one with: python3 code_modes/ocaml/toolchain/sdk.py --dir %s" % local_path,
            )
        ctx.symlink(root.get_child("ocaml_sdk"), "ocaml_sdk")
        ctx.symlink(root.get_child("runtime"), "runtime")
    else:
        triple = _host_triple(ctx.os)
        if not triple or triple not in ctx.attr.urls or triple not in ctx.attr.sha256s:
            fail(
                "No prebuilt OCaml SDK configured for %s/%s. " % (ctx.os.name, ctx.os.arch) +
                "Build locally from source with: " +
                "python3 code_modes/ocaml/toolchain/sdk.py --dir /path/to/ocaml-sdk " +
                "and pass --repo_env=FREEHANDS_OCAML_SDK=/path/to/ocaml-sdk",
            )
        ctx.download_and_extract(
            url = ctx.attr.urls[triple],
            sha256 = ctx.attr.sha256s[triple],
        )

    ctx.file("BUILD.bazel", ctx.read(ctx.attr._build_file))

_ocaml_sdk_repo = repository_rule(
    implementation = _ocaml_sdk_repo_impl,
    attrs = {
        "urls": attr.string_dict(),
        "sha256s": attr.string_dict(),
        "local_path": attr.string(),
        "_build_file": attr.label(default = Label("//code_modes/ocaml:sdk.BUILD.bazel")),
    },
    environ = ["FREEHANDS_OCAML_SDK"],
)

_prebuilt_tag = tag_class(
    attrs = {
        "urls": attr.string_dict(mandatory = True),
        "sha256s": attr.string_dict(mandatory = True),
    },
)

_local_tag = tag_class(
    attrs = {
        "path": attr.string(mandatory = True),
    },
)

def _ocaml_sdk_ext_impl(module_ctx):
    urls = {}
    sha256s = {}
    local_path = ""
    for mod in module_ctx.modules:
        for tag in mod.tags.prebuilt:
            urls.update(tag.urls)
            sha256s.update(tag.sha256s)
        for tag in mod.tags.local:
            local_path = tag.path
    _ocaml_sdk_repo(
        name = "ocaml_sdk",
        urls = urls,
        sha256s = sha256s,
        local_path = local_path,
    )

ocaml_sdk = module_extension(
    implementation = _ocaml_sdk_ext_impl,
    tag_classes = {
        "prebuilt": _prebuilt_tag,
        "local": _local_tag,
    },
)

def _bytecode(ctx):
    output = ctx.actions.declare_file(ctx.label.name + ".c")
    ctx.actions.run(
        executable = ctx.attr.compiler[DefaultInfo].files_to_run,
        inputs = depset(
            [ctx.file.runtime_txt] + ctx.files.srcs,
            transitive = [ctx.attr.sdk_files[DefaultInfo].files],
        ),
        arguments = [ctx.file.runtime_txt.path, output.path] + [s.path for s in ctx.files.srcs],
        outputs = [output],
        mnemonic = "OcamlBytecode",
    )
    return [DefaultInfo(files = depset([output]))]

ocaml_bytecode = rule(
    implementation = _bytecode,
    attrs = {
        "compiler": attr.label(executable = True, cfg = "exec", mandatory = True),
        "runtime_txt": attr.label(allow_single_file = True, mandatory = True),
        "sdk_files": attr.label(mandatory = True),
        "srcs": attr.label_list(allow_files = True, mandatory = True),
    },
)
