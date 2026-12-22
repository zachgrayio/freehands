//! Stage only this package's metadata beside Cargo's executable. Discovery
//! ignores the manifest until the corresponding binary has linked.
use std::{env, fs, path::PathBuf};

pub(crate) fn stage() {
    println!("cargo:rerun-if-changed=plugin.toml");
    // Only Bazel supplies the patched DuckDB batch API.
    println!("cargo:rustc-check-cfg=cfg(duckdb_batch)");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let profile = out
        .ancestors()
        .find(|p| p.ends_with("build"))
        .and_then(|p| p.parent())
        .expect("Cargo profile directory");
    let dir = profile.join("code_modes");
    fs::create_dir_all(&dir).expect("Create provider registry");
    let package = env!("CARGO_PKG_NAME");
    let id = package
        .strip_prefix("freehands_")
        .expect("Provider package name");
    fs::copy("plugin.toml", dir.join(format!("{id}.toml"))).expect("Stage provider manifest");
}

#[allow(dead_code)]
fn main() {
    stage();
}
