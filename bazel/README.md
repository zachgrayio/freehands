# Bazel development build

Use Bazelisk from the repository root. `.bazelversion` pins Bazel. On Windows,
`.bazelrc` enables the Microsoft SDK and runtime downloads and sets their EULA
acceptance flags. Review those terms before building.

```sh
bazel build //:freehands
bazel run //:freehands -- code_mode list
bazel run //:freehands -- --tool starlark
```

The host, Bash and Starlark executables and plugin manifests are staged in
`bazel-bin/dist/`. Run the executable directly from your project directory
for normal workspace discovery; `bazel run` starts inside the runfiles tree.
Select a bundled mode explicitly if your default is OCaml or JavaScript.

This is a development build verified on Windows x86-64. Use `cargo xtask`
for the full distribution including OCaml, JavaScript and Windows icon resources.
Bazel does not automatically trust the source checkout for `.env` loading.

`MODULE.bazel` resolves Rust crates from the Cargo workspace and lockfile.
The patches here are Bazel-only: use declared native tools, keep build-root
paths out of outputs, and make generated shader and XML inputs available
across isolated build actions. Recheck them when updating affected crates.

## Experimental C++ notebook

```sh
bazel build //:freehands_cpp_dist
bazel test //code_modes/cpp:smoke
bazel-bin/cpp_dist/freehands --tool cpp
```

On Windows use `bazel-bin\cpp_dist\freehands.exe --tool cpp`. This separate
layout includes Bash, Starlark, the C++ worker and Clang builtin headers.
Keep `clang_resources` beside the worker. The first build compiles LLVM from
source. The upstream CLI is a separate target (`bazel build
@llvm-project//clang:clang-repl`); the worker embeds the interpreter directly.

Select `/code cpp` between turns. Try `int x = 21;` in one cell and `x * 2`
in the next. Use `inspect` for fresh, independent reads. The worker runs
native C++20 with your permissions. A crash can discard all bindings.
It does not offer rollback, binding previews, draft checking or managed jobs.

The build toolchain is not a runtime SDK. To include standard headers you
need a compatible local C++ development environment (on Windows, MSVC and a
Windows SDK). Native symbol resolution depends on the platform runtime;
not all libraries or language features work in the JIT. Tested on Windows
x86-64, not yet validated on Linux or macOS.
