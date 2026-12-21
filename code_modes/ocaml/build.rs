//! Link the OCaml runtime only into the provider.
#[path = "../bundle.rs"]
mod bundle;
use std::{env, fs, path::PathBuf, process::Command};

fn run(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap_or_else(|e| {
        panic!("{cmd:?}: {e}. See code_modes/ocaml/README.md for native build prerequisites")
    });
    assert!(
        output.status.success(),
        "{cmd:?}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("OCaml tool output")
}

fn bootstrap() {
    let home = env::home_dir().expect("Home directory for cached OCaml build tools");
    // Keep Windows paths short for opam and its private Cygwin install.
    // Restored native CI toolchains must use the same absolute opam prefix.
    let cache = match env::var_os("FREEHANDS_OPAM_ROOT") {
        Some(root) => {
            let path = PathBuf::from(root);
            assert!(path.is_absolute(), "FREEHANDS_OPAM_ROOT must be absolute");
            path
        }
        None if cfg!(windows) => home.join("fhopam"),
        None => home.join(".cache/freehands/opam"),
    };
    fs::create_dir_all(&cache).expect("Create OCaml build cache");
    let lock = fs::File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(cache.join("bootstrap.lock"))
        .expect("Open OCaml build lock");
    lock.lock().expect("Lock OCaml build cache");
    // Windows' bash.exe alias launches WSL. Use the native Git installation.
    #[cfg(windows)]
    let bash = env::var_os("FREEHANDS_BASH")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(run(Command::new("git").arg("--exec-path")).trim())
                .ancestors()
                .nth(3)
                .expect("Git for Windows installation")
                .join("bin/bash.exe")
        });
    #[cfg(not(windows))]
    let bash = env::var_os("FREEHANDS_BASH")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "bash".into());
    let status = Command::new(bash)
        .arg("toolchain/bootstrap.sh")
        .env("OPAMROOT", cache)
        .env(
            "FREEHANDS_BUILD_SCRIPT",
            env::current_exe().expect("Build script path"),
        )
        .status()
        .expect("Start OCaml bootstrap (requires Bash; Git for Windows on Windows)");
    assert!(
        status.success(),
        "OCaml build failed ({status}); see code_modes/ocaml/README.md"
    );
}

fn main() {
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--bazel")) {
        let target = env::current_dir()
            .expect("Bazel execution root")
            .join(env::args_os().nth(2).expect("Bazel worker output"));
        let temp = target.with_extension("build");
        fs::create_dir_all(&temp).expect("Create OCaml build directory");
        let status = Command::new(env::current_exe().expect("OCaml bootstrap executable"))
            .current_dir("code_modes/ocaml")
            .env("FREEHANDS_OCAML_BINARY", target)
            .env("OUT_DIR", &temp)
            .env("CARGO_PKG_NAME", "freehands_ocaml")
            .status()
            .expect("Run native OCaml bootstrap");
        fs::remove_dir_all(temp).expect("Clean OCaml build directory");
        assert!(status.success(), "OCaml bootstrap failed: {status}");
        return;
    }
    let binary = env::var_os("FREEHANDS_OCAML_BINARY");
    if binary.is_some() && env::args_os().nth(1).is_none() {
        bootstrap();
        return;
    }
    println!("cargo:rerun-if-env-changed=FREEHANDS_BASH");
    println!("cargo:rerun-if-changed=build.rs");
    if binary.is_none() {
        assert_eq!(
            env::var("HOST"),
            env::var("TARGET"),
            "Build Freehands on its native target with OCaml 5.3"
        );
    }
    println!("cargo:rerun-if-changed=toolchain");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=prompt.txt");
    println!("cargo:rerun-if-changed=jobs.txt");
    println!("cargo:rerun-if-env-changed=CARGO_NET_OFFLINE");
    println!("cargo:rerun-if-env-changed=FREEHANDS_OPAM_ROOT");
    // Re-enter only this build script under opam, never Cargo itself.
    if env::args_os().nth(1).is_none() {
        bundle::stage();
        bootstrap();
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    for file in [
        "pack.ml",
        "notebook.ml",
        "prelude.ml",
        "prompt.txt",
        "jobs.txt",
        "redirect.c",
    ] {
        fs::copy(
            if file.ends_with(".txt") {
                PathBuf::from(file)
            } else {
                PathBuf::from("src").join(file)
            },
            out.join(file),
        )
        .expect("copy notebook source");
    }
    println!("cargo:rerun-if-changed=../protocol/rg.bash");
    fs::copy("../protocol/rg.bash", out.join("rg.bash")).expect("copy shared Bash fallback");
    let stdlib = run(Command::new("ocamlc").arg("-where"));
    let stdlib = stdlib.trim();
    let runtime = concat!(
        "shexp.process,base,yojson,re,ppx_string.runtime,ppx_sexp_conv.runtime-lib,",
        "ppx_compare.runtime-lib,ppx_here.runtime-lib"
    );
    let extensions = "ppx_let,ppx_string,ppx_sexp_conv,ppx_sexp_value,ppx_sexp_message,ppx_compare";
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
        &format!("compiler-libs.toplevel,{runtime},{extensions}"),
    ]));
    let mut compiler = Command::new("ocamlc");
    compiler.current_dir(&out).arg("-thread");
    for line in packages.lines() {
        let (dir, archive) = line.split_once('|').expect("OCaml library path");
        compiler.args(["-I", dir, archive]);
    }
    if let Some(binary) = binary {
        run(compiler
            .args(["-linkall", "-custom", "-o"])
            .arg(binary)
            .args(["redirect.c", "interfaces.ml", "notebook.ml"]));
        return;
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
        "cargo:rustc-link-arg-bin=freehands_ocaml={}",
        out.join(obj).display()
    );
    if cfg!(windows) {
        println!("cargo:rustc-link-arg-bin=freehands_ocaml=/ENTRY:mainCRTStartup");
        println!("cargo:rustc-link-arg-bin=freehands_ocaml=/STACK:8388608");
        println!("cargo:rustc-link-arg-bin=freehands_ocaml={stdlib}/flexdll/flexdll_msvc64.obj");
    }
    let libs = run(Command::new("ocamlc").args(["-config-var", "bytecomp_c_libraries"]));
    for lib in libs.split_whitespace() {
        println!("cargo:rustc-link-arg-bin=freehands_ocaml={lib}");
    }
}
