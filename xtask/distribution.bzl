"""Shared packaging and installation targets."""

load("@crates//xtask:data.bzl", "all_crate_deps")
load("@rules_rs//rs:rust_binary.bzl", "rust_binary")

def distribution(name, full = False, install = False):
    """Build the distribution verifier with the selected workers."""
    rust_binary(
        name = name,
        visibility = ["//:__pkg__"],
        srcs = native.glob(["src/*.rs"]) + ["//bazel:runfiles.rs"],
        crate_features = ["bazel"],
        crate_root = "src/main.rs",
        args = ["install"] if install else [],
        data = ["//src/bin/full:freehands", ":llvm_license"] if full else ["//src/bin:freehands"],
        rustc_env = {
            "FH_PROFILE": "$(COMPILATION_MODE)",
            "CARGO": "cargo",
            "FH_BAZEL_DIST": "src/bin/full" if full else "src/bin",
            "FH_BAZEL_MODES": "bash,starlark,javascript,ocaml" + (",cpp" if full else ""),
        },
        tags = ["manual"],
        deps = all_crate_deps(normal = True),
    )
