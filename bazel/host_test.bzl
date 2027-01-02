"""Run a host test directly on Unix and under the short-temp wrapper on Windows."""

load("@rules_python//python:defs.bzl", "py_test")
load("@rules_rs//rs:rust_test.bzl", "rust_test")

_HOST = "//src/bin:freehands-rust"
_ENV = ["PATH", "USERPROFILE", "HOME", "PATHEXT", "ComSpec", "COMSPEC", "FREEHANDS_BASH", "PYTHON3"]

def host_test(name, data = [], size = "medium", windows_size = None, host = _HOST, args = [], **kwargs):
    rust_test(
        name = name,
        size = size,
        data = [host] + data,
        args = args,
        env_inherit = _ENV,
        env = {"FREEHANDS_TEST_HOST": "$(rootpath %s)" % host},
        tags = ["direct_host"],
        **kwargs
    )
    py_test(
        name = name + "_windows",
        size = windows_size or size,
        main = "//bazel:windows_test.py",
        srcs = ["//bazel:windows_test.py"],
        args = ["$(rlocationpath :%s)" % name, "$(rlocationpath %s)" % host] + args,
        data = [":" + name, host],
        deps = ["@rules_python//python/runfiles"],
        env_inherit = _ENV,
        target_compatible_with = ["@platforms//os:windows"],
    )
