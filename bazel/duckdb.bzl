"""Use the release source and unity build manifest packaged by duckdb-rs."""

def _source(ctx):
    crate = "libduckdb-sys-" + ctx.attr.version
    ctx.download_and_extract(
        url = "https://static.crates.io/crates/libduckdb-sys/" + crate + ".crate",
        sha256 = ctx.attr.sha256,
        type = "tar.gz",
        stripPrefix = crate,
        output = "crate",
    )
    ctx.extract("crate/duckdb.tar.gz")
    ctx.file("sources.bzl", "MANIFEST = " + ctx.read("duckdb/manifest.json") + "\n")
    ctx.symlink(ctx.attr._build, "BUILD.bazel")

duckdb_source = repository_rule(
    implementation = _source,
    attrs = {
        "version": attr.string(mandatory = True),
        "sha256": attr.string(mandatory = True),
        "_build": attr.label(default = "//bazel:duckdb.BUILD.bazel"),
    },
)
