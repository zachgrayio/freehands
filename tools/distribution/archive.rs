//! Exercise the actual archive after extraction, never the source directory.
use super::{Distribution, copy};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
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

pub fn package(archive: &Path, check: bool, workspace: &Path) -> Result<()> {
    let name = filename(env::consts::OS, env::consts::ARCH)?;
    let dist = Distribution::load(!check)?;
    let unpacked = tempfile::tempdir()?;
    ensure!(
        tar()?
            .current_dir(unpacked.path())
            .arg("-xf")
            .arg(archive)
            .status()?
            .success(),
        "Extracting {name}"
    );
    dist.verify(unpacked.path())?;
    if !check {
        copy(archive, &workspace.join(name))?;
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
        assert!(
            filename("windows", "aarch64").is_err(),
            "unsupported platform should fail"
        );
        Ok(())
    }
}
