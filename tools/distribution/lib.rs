//! Verify the native rules_pkg archive before publishing or installing it.
pub use anyhow::Result;

use anyhow::{Context, ensure};
use clap::Parser;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Parser)]
enum Task {
    /// Create and verify a native release archive, or test the debug layout.
    Package {
        #[arg(long)]
        check: bool,
    },
    /// Install the verified release distribution.
    ///
    /// On Unix, installs to `<root>/lib/freehands` and links `<root>/bin/freehands`
    /// (default root: `~/.local`). On Windows, installs directly into `<root>`
    /// (default root: `%LOCALAPPDATA%\Programs\Freehands`).
    Install {
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct InstallPaths {
    bundle: PathBuf,
    entrypoint: PathBuf,
    path_dir: PathBuf,
}

fn verify(dir: &Path) -> Result<()> {
    for notice in env!("FH_NOTICES").split(',') {
        let path = dir.join("notices").join(notice);
        ensure!(
            path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0),
            "Missing or empty notice: {notice}"
        );
    }
    // Listing validates the manifests but does not touch the locked tools
    // or launch the optional workers. Check their payloads offline too.
    let optional = dir.join("optional_code_modes");
    for file in [
        "babashka/mise.lock",
        "babashka/worker.clj",
        #[cfg(windows)]
        "babashka/bb-launcher.exe",
        "nbb/mise.lock",
        "nbb/worker.mjs",
        "nbb/notebook.cljs",
        "nbb/prompt.md",
        "python/mise.lock",
        "python/requirements.txt",
        "python/worker.py",
        "python/prelude.py",
        "python/tables.py",
        #[cfg(windows)]
        "python/_freehands.pyd",
        #[cfg(not(windows))]
        "python/_freehands.so",
    ] {
        ensure!(
            optional.join(file).is_file(),
            "Missing optional provider file: {file}"
        );
    }
    ensure!(
        optional.join("nbb/.mise/locks/npm-nbb").is_dir(),
        "Missing nbb dependency lock"
    );
    verify_cpp_resources(dir)?;
    let resources = dir.join("clang_resources");

    let providers = env!("FH_PROVIDERS").split(',');
    let exe = dir.join(host_name());
    verify_list(&exe, dir)?;
    for id in providers.clone() {
        check_provider(id, &exe, dir)?;
    }

    // Verify Unix symlink resolution (e.g., ~/.local/bin/freehands -> ../lib/freehands/freehands).
    #[cfg(unix)]
    if let Some(first) = providers.clone().next() {
        let link_root = tempfile::tempdir()?;
        let link = link_root.path().join(host_name());
        std::os::unix::fs::symlink(&exe, &link)?;
        verify_list(&link, link_root.path())?;
        check_provider(first, &link, link_root.path())?;
    }

    // A provider must also work without any sibling registrations or binaries.
    let isolated = tempfile::tempdir()?;
    for id in providers {
        let single = tempfile::tempdir_in(isolated.path())?;
        let binary = format!("freehands_{id}{}", env::consts::EXE_SUFFIX);
        let manifest = Path::new("code_modes").join(format!("{id}.toml"));
        for file in [PathBuf::from(host_name()), PathBuf::from(binary), manifest] {
            copy(&dir.join(&file), &single.path().join(file))?;
        }
        if id == "cpp" {
            copy_tree(&resources, &single.path().join("clang_resources"))?;
        }
        check_provider(id, &single.path().join(host_name()), single.path())?;
    }
    Ok(())
}

fn verify_list(exe: &Path, cwd: &Path) -> Result<()> {
    let home = tempfile::tempdir()?;
    let output = Command::new(exe)
        .current_dir(cwd)
        .env("FREEHANDS_HOME", home.path())
        .args(["code_mode", "list"])
        .output()?;
    ensure!(
        output.status.success(),
        "code_mode list failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(
        output.stderr.is_empty(),
        "Unexpected warnings from code_mode list: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut actual: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    actual.sort();
    let mut expected: Vec<String> = env!("FH_PROVIDERS").split(',').map(str::to_owned).collect();
    // Optional providers must be discoverable without installing mise or
    // running any unapproved code when verifying an archive.
    for id in ["babashka", "nbb", "python"] {
        expected.push(format!("{id} (pending: code_mode install {id})"));
    }
    expected.sort();
    ensure!(
        actual == expected,
        "code_mode list mismatch: got {actual:?}, expected {expected:?}"
    );
    Ok(())
}

// Check the installed layout, not just the list of files Bazel intended to copy.
fn verify_cpp_resources(dir: &Path) -> Result<()> {
    let resources = dir.join("clang_resources");
    ensure!(
        resources.join("include/stddef.h").is_file(),
        "Missing staged Clang headers"
    );
    ensure!(
        resources.join("sysroot/include/c++/v1/vector").is_file(),
        "Missing bundled C++ sysroot"
    );
    let licenses: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_str(include_str!("../../code_modes/cpp/licenses.json"))?;
    for group in ["common", env::consts::OS] {
        let names = licenses
            .get(group)
            .with_context(|| format!("Missing C++ license list: {group}"))?;
        for name in names {
            let file = resources.join("licenses").join(name);
            ensure!(
                file.metadata().is_ok_and(|m| m.is_file() && m.len() > 0),
                "Missing or empty C++ notice: {}",
                file.display()
            );
        }
    }
    Ok(())
}

fn check_provider(id: &str, exe: &Path, cwd: &Path) -> Result<()> {
    let home = tempfile::tempdir()?;
    let output = Command::new(exe)
        .current_dir(cwd)
        .env("FREEHANDS_HOME", home.path())
        .args(["code_mode", "check", id])
        .stderr(std::process::Stdio::inherit())
        .output()?;
    ensure!(output.status.success(), "Provider {id} failed verification");
    eprint!("{}", String::from_utf8_lossy(&output.stdout));
    Ok(())
}

fn host_name() -> String {
    format!("freehands{}", env::consts::EXE_SUFFIX)
}

fn default_root() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        let local = env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::home_dir().map(|p| p.join("AppData").join("Local")))
            .context("Specify --root")?;
        Ok(local.join("Programs").join("Freehands"))
    }
    #[cfg(not(windows))]
    {
        Ok(env::home_dir().context("Specify --root")?.join(".local"))
    }
}

fn install_paths(root: &Path, windows: bool) -> InstallPaths {
    if windows {
        InstallPaths {
            bundle: root.to_path_buf(),
            entrypoint: root.join("freehands.exe"),
            path_dir: root.to_path_buf(),
        }
    } else {
        let bin = root.join("bin");
        InstallPaths {
            bundle: root.join("lib").join("freehands"),
            entrypoint: bin.join("freehands"),
            path_dir: bin,
        }
    }
}

fn is_on_path(dir: &Path) -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path).any(|entry| same_file::is_same_file(&entry, dir).unwrap_or(false))
}

#[cfg(unix)]
fn install_symlink(target: &Path, link: &Path) -> Result<()> {
    let parent = link.parent().context("Missing symlink directory")?;
    fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    let tmp = staging.path().join("freehands");
    std::os::unix::fs::symlink(target, &tmp)?;
    fs::rename(&tmp, link).with_context(|| format!("Linking {}", link.display()))?;
    Ok(())
}

// Publish complete files, never truncate a running executable in place.
fn copy(src: &Path, dst: &Path) -> Result<()> {
    let parent = dst.parent().context("Missing destination directory")?;
    fs::create_dir_all(parent)?;
    let tmp = tempfile::NamedTempFile::new_in(parent)?.into_temp_path();
    fs::copy(src, &tmp)?;
    make_writable(&tmp)?;
    // On Windows, MoveFileExW fails with access denied if an existing target is read-only.
    #[cfg(windows)]
    if dst.is_file() {
        make_writable(dst)?;
    }
    tmp.persist(dst)
        .with_context(|| format!("Installing {}", dst.display()))?;
    Ok(())
}

fn make_writable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)?.permissions().mode();
        if mode & 0o200 == 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o200))?;
        }
    }
    #[cfg(windows)]
    {
        let mut perms = fs::metadata(path)?.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(path, perms)?;
        }
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return copy(src, dst);
    }
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
    }
    Ok(())
}

// Publish the host last: a failed worker or resource update must not switch
// the entrypoint to a binary that depends on files we haven't installed.
fn install_bundle(dir: &Path, bundle: &Path) -> Result<()> {
    let host = dir.join(host_name());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path() != host {
            copy_tree(&entry.path(), &bundle.join(entry.file_name()))?;
        }
    }
    copy(&host, &bundle.join(host_name()))
}

fn install(dir: &Path, root: Option<PathBuf>) -> Result<()> {
    let root = match root {
        Some(dir) => std::path::absolute(dir)?,
        None => default_root()?,
    };
    let paths = install_paths(&root, cfg!(windows));
    install_bundle(dir, &paths.bundle)?;
    #[cfg(unix)]
    install_symlink(Path::new("../lib/freehands/freehands"), &paths.entrypoint)?;
    #[cfg(unix)]
    println!(
        "Installed {} -> {}",
        paths.entrypoint.display(),
        paths.bundle.join(host_name()).display()
    );
    #[cfg(windows)]
    println!("Installed {}", paths.entrypoint.display());
    if !is_on_path(&paths.path_dir) {
        println!(
            "Add {} to PATH to run freehands from any directory.",
            paths.path_dir.display()
        );
    }
    Ok(())
}

pub fn run(archive: &str) -> Result<()> {
    let task = Task::parse();
    ensure!(
        matches!(task, Task::Package { check: true }) || env!("FH_PROFILE") == "opt",
        "Use bazel run -c opt for release packaging or installation"
    );
    let path = runfiles::rlocation!(runfiles::Runfiles::create()?, archive)
        .with_context(|| format!("Missing archive: {archive}"))?;
    let unpacked = tempfile::tempdir()?;
    // Git Bash's tar is not the Windows bsdtar with ZIP support.
    let tar = if cfg!(windows) {
        PathBuf::from(env::var_os("SYSTEMROOT").context("Missing SYSTEMROOT")?)
            .join("System32/tar.exe")
    } else {
        PathBuf::from("tar")
    };
    ensure!(
        Command::new(tar)
            .current_dir(unpacked.path())
            .arg("-xf")
            .arg(&path)
            .status()?
            .success(),
        "Extracting {archive}"
    );
    verify(unpacked.path())?;
    match task {
        Task::Install { root } => install(unpacked.path(), root),
        Task::Package { check: true } => Ok(()),
        Task::Package { check: false } => {
            let workspace =
                PathBuf::from(env::var_os("BUILD_WORKSPACE_DIRECTORY").context("Use bazel run")?);
            let name = path.file_name().context("Missing archive name")?;
            copy(&path, &workspace.join(name))?;
            println!("{}", name.display());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_paths_match_platform_conventions() {
        let unix = install_paths(Path::new("/home/user/.local"), false);
        assert_eq!(unix.bundle, Path::new("/home/user/.local/lib/freehands"));
        assert_eq!(
            unix.entrypoint,
            Path::new("/home/user/.local/bin/freehands")
        );
        assert_eq!(unix.path_dir, Path::new("/home/user/.local/bin"));

        let win = install_paths(
            Path::new("C:/Users/user/AppData/Local/Programs/Freehands"),
            true,
        );
        assert_eq!(
            win.bundle,
            Path::new("C:/Users/user/AppData/Local/Programs/Freehands")
        );
        assert_eq!(
            win.entrypoint,
            Path::new("C:/Users/user/AppData/Local/Programs/Freehands/freehands.exe")
        );
        assert_eq!(
            win.path_dir,
            Path::new("C:/Users/user/AppData/Local/Programs/Freehands")
        );
    }

    #[test]
    fn failed_bundle_update_keeps_previous_host() -> Result<()> {
        let src = tempfile::tempdir()?;
        let dst = tempfile::tempdir()?;
        let host = dst.path().join(host_name());
        fs::write(&host, b"old")?;
        fs::write(src.path().join(host_name()), b"new")?;
        fs::create_dir(src.path().join("code_modes"))?;
        fs::write(src.path().join("code_modes/bash.toml"), b"manifest")?;
        fs::write(dst.path().join("code_modes"), b"not a directory")?;
        assert!(install_bundle(src.path(), dst.path()).is_err());
        assert_eq!(fs::read(&host)?, b"old");
        fs::remove_file(dst.path().join("code_modes"))?;
        install_bundle(src.path(), dst.path())?;
        assert_eq!(fs::read(host)?, b"new");
        assert_eq!(
            fs::read(dst.path().join("code_modes/bash.toml"))?,
            b"manifest"
        );
        Ok(())
    }

    #[test]
    fn copy_replaces_existing_readonly_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("src.txt");
        let dst = dir.path().join("dst.txt");
        fs::write(&src, b"new")?;
        fs::write(&dst, b"old")?;
        let mut perms = fs::metadata(&dst)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(&dst, perms)?;

        copy(&src, &dst)?;
        assert_eq!(fs::read(&dst)?, b"new");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn install_symlink_atomically_replaces_existing_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let link = dir.path().join("bin/freehands");
        fs::create_dir_all(link.parent().context("parent")?)?;
        fs::write(&link, b"old binary")?;

        install_symlink(Path::new("../lib/freehands/freehands"), &link)?;
        assert_eq!(
            fs::read_link(&link)?,
            Path::new("../lib/freehands/freehands")
        );
        Ok(())
    }
}
