"""Build the native CLI with its executable-relative plugin layout."""

load("@bazel_lib//lib:copy_file.bzl", "COPY_FILE_TOOLCHAINS", "copy_file_action")
load("@crates//freehands:data.bzl", "aliases", "all_crate_deps", "crate_data")
load("@rules_rs//rs:rust_binary.bzl", "rust_binary")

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

providers = rule(
    implementation = _providers,
    attrs = {
        "workers": attr.label_list(),
        "manifests": attr.label_list(allow_files = True),
    },
    toolchains = COPY_FILE_TOOLCHAINS,
)

def cli(full = False):
    modes = ["bash", "starlark", "javascript", "ocaml"] + (["cpp"] if full else [])
    providers(
        name = "providers",
        workers = ["//code_modes/%s:freehands_%s" % (m, m) for m in modes],
        manifests = ["//code_modes/%s:plugin.toml" % m for m in modes],
        visibility = ["//evals:__pkg__", "//code_modes/cpp:__pkg__"],
        tags = ["manual"],
    )
    rust_binary(
        name = "freehands",
        srcs = ["//src/bin:sources"],
        crate_root = "//src/bin:freehands/main.rs",
        compile_data = ["//:icons/mark.rs", "//gui:src/model.rs"] + select({
            "@platforms//os:windows": ["//src/bin:windows_icon"],
            "//conditions:default": [],
        }),
        crate_features = crate_data()["crate_features"],
        aliases = aliases(),
        data = [":providers"] + ([":clang_headers"] if full else []),
        deps = ["//src:core"] + all_crate_deps(normal = True),
        rustc_flags = select({
            "@platforms//os:windows": ["-Clink-arg=$(execpath //src/bin:windows_icon)", "-Clink-arg=/STACK:8388608", "-Clink-arg=/ENTRY:mainCRTStartup"],
            "//conditions:default": [],
        }),
        version = "0.1.0",
        visibility = ["//visibility:public"],
        tags = ["manual"] if full else [],
    )
