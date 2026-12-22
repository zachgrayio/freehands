"""Expose the Zig SDK's target header filegroups, not just its compiler alias."""

load("@hermetic_cc_toolchain//toolchain:defs.bzl", "toolchains")

def _cpp_sdk_impl(_ctx):
    toolchains()

cpp_sdk = module_extension(implementation = _cpp_sdk_impl)
