"""Shared packaging and installation targets."""

load("//code_modes:providers.bzl", "FULL_PROVIDERS", "STANDARD_PROVIDERS")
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
        data = ["//:freehands_full", ":llvm_license"] if full else ["//:freehands"],
        rustc_env = {
            "FH_PROFILE": "$(COMPILATION_MODE)",
            "CARGO": "cargo",
            "FH_BAZEL_DIST": "cpp_dist" if full else "dist",
            "FH_BAZEL_MODES": ",".join(FULL_PROVIDERS if full else STANDARD_PROVIDERS),
        },
        tags = ["manual"],
        deps = all_crate_deps(normal = True),
    )
