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
