//! Only the CLI links the notebook. Bash-only builds do not probe for OCaml.
use std::{env, fs, path::PathBuf, process::Command};

fn run(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap_or_else(|e| {
        panic!("{cmd:?}: {e}. Build inside the OCaml switch (see ocaml/README.md)")
    });
    assert!(
        output.status.success(),
        "{cmd:?}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("OCaml tool output")
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_OCAML").is_none() {
        return;
    }
    assert_eq!(
        env::var("HOST"),
        env::var("TARGET"),
        "Build the OCaml feature on its native target"
    );
    println!("cargo:rerun-if-changed=ocaml");
    println!("cargo:rerun-if-env-changed=OPAM_SWITCH_PREFIX");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    for file in ["pack.ml", "notebook.ml", "prelude.ml", "redirect.c"] {
        fs::copy(format!("ocaml/{file}"), out.join(file)).expect("copy notebook source");
    }
    let stdlib = run(Command::new("ocamlc").arg("-where"));
    let stdlib = stdlib.trim();
    let runtime = "shexp.process,base,yojson,ppx_string.runtime,ppx_sexp_conv.runtime-lib";
    let paths = run(Command::new("ocamlfind").args(["query", "-recursive", runtime]));
    // Marshal the public interfaces at build time, not the compiler or PPX internals.
    run(Command::new("ocamlc").current_dir(&out).args([
        "-I",
        "+compiler-libs",
        "ocamlcommon.cma",
        "pack.ml",
        "-o",
        "pack.byte",
    ]));
    run(Command::new("ocamlrun")
        .current_dir(&out)
        .args(["pack.byte", stdlib])
        .args(paths.lines()));

    let packages = run(Command::new("ocamlfind").args([
        "query",
        "-recursive",
        "-predicates",
        "byte,mt,mt_posix,ppx_driver,custom_ppx",
        "-format",
        "%d|%a",
        &format!("compiler-libs.toplevel,{runtime},ppx_let,ppx_string,ppx_sexp_conv"),
    ]));
    let mut compiler = Command::new("ocamlc");
    compiler.current_dir(&out).arg("-thread");
    for line in packages.lines() {
        let (dir, archive) = line.split_once('|').expect("OCaml library path");
        compiler.args(["-I", dir, archive]);
    }
    let obj = if cfg!(windows) {
        "notebook.obj"
    } else {
        "notebook.o"
    };
    run(compiler.args([
        "-linkall",
        "-output-complete-obj",
        "-o",
        obj,
        "redirect.c",
        "interfaces.ml",
        "notebook.ml",
    ]));
    println!(
        "cargo:rustc-link-arg-bin=freehands={}",
        out.join(obj).display()
    );
    if cfg!(windows) {
        println!("cargo:rustc-link-arg-bin=freehands=/ENTRY:mainCRTStartup");
        println!("cargo:rustc-link-arg-bin=freehands={stdlib}/flexdll/flexdll_msvc64.obj");
    }
    let libs = run(Command::new("ocamlc").args(["-config-var", "bytecomp_c_libraries"]));
    for lib in libs.split_whitespace() {
        println!("cargo:rustc-link-arg-bin=freehands={lib}");
    }
}
