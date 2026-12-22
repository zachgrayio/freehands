//! Exercise the actual archive after extraction, never the source directory.
use super::{Distribution, copy, host_name};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn filename(os: &str, arch: &str) -> Result<&'static str> {
    Ok(match (os, arch) {
        ("linux", "x86_64") => "freehands-linux-x86_64.tar.gz",
        ("macos", "aarch64") => "freehands-macos-arm64.tar.gz",
        ("windows", "x86_64") => "freehands-windows-x64.zip",
        _ => bail!("Unsupported release platform: {os}/{arch}"),
    })
}

fn tar() -> Result<Command> {
    // Git Bash's tar is not the Windows bsdtar with ZIP support.
    let tool = if cfg!(windows) {
        PathBuf::from(env::var_os("SYSTEMROOT").context("Missing SYSTEMROOT")?)
            .join("System32/tar.exe")
    } else {
        PathBuf::from("tar")
    };
    Ok(Command::new(tool))
}

pub fn package(check: bool) -> Result<()> {
    let name = filename(env::consts::OS, env::consts::ARCH)?;
    let dist = Distribution::load(!check)?;
    let work = tempfile::tempdir()?;
    let archive = work.path().join(name);
    let stage = work.path().join("stage");
    dist.stage(&stage)?;
    let repo = env::current_dir()?;
    let notices = [
        "code_modes/cpp/NOTICES.md",
        "code_modes/sql/NOTICES.md",
        "THIRD_PARTY_NOTICES.md",
        "code_modes/javascript/NOTICES.md",
        "code_modes/ocaml/NOTICES.md",
        "code_modes/ocaml/PCRE2-LICENCE.md",
        "gui/README.md",
    ];
    for notice in notices {
        copy(&repo.join(notice), &stage.join(notice))?;
    }
    let mut pack = tar()?;
    if cfg!(windows) {
        pack.arg("-a");
    } else {
        pack.arg("-z");
    }
    ensure!(
        pack.current_dir(&stage)
            .arg("-cf")
            .arg(&archive)
            .arg(".")
            .status()?
            .success(),
        "Creating {name}"
    );
    let unpacked = work.path().join("dist");
    fs::create_dir(&unpacked)?;
    ensure!(
        tar()?
            .current_dir(&unpacked)
            .arg("-xf")
            .arg(&archive)
            .status()?
            .success(),
        "Extracting {name}"
    );
    for notice in notices {
        ensure!(
            unpacked.join(notice).is_file(),
            "Missing archived notice: {notice}"
        );
    }
    dist.verify(&unpacked)?;
    // A provider must also work without any sibling registrations or binaries.
    for p in &dist.providers {
        let single = tempfile::tempdir_in(work.path())?;
        let binary = p.binary.file_name().context("Missing worker name")?;
        let manifest = Path::new("code_modes").join(format!("{}.toml", p.id));
        for file in [PathBuf::from(host_name()), PathBuf::from(binary), manifest] {
            copy(&unpacked.join(&file), &single.path().join(file))?;
        }
        if p.id == "cpp" {
            let resources = unpacked.join("clang_resources");
            ensure!(
                resources.join("include/stddef.h").is_file(),
                "Missing archived Clang headers"
            );
            ensure!(
                unpacked.join("LLVM-LICENSE.txt").is_file(),
                "Missing LLVM license"
            );
            super::copy_tree(&resources, &single.path().join("clang_resources"))?;
        }
        p.check(single.path())?;
    }
    if !check {
        copy(&archive, &env::current_dir()?.join(name))?;
        // CI captures stdout for artifact upload. Diagnostics go to stderr.
        println!("{name}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_artifact_names() -> Result<()> {
        assert_eq!(
            filename("linux", "x86_64")?,
            "freehands-linux-x86_64.tar.gz"
        );
        assert_eq!(
            filename("macos", "aarch64")?,
            "freehands-macos-arm64.tar.gz"
        );
        assert_eq!(filename("windows", "x86_64")?, "freehands-windows-x64.zip");
        assert!(filename("windows", "aarch64").is_err());
        Ok(())
    }
}
