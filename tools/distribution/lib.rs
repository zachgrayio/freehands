//! Install or package the identical distribution staged by Bazel.
mod archive;
#[path = "../../bazel/runfiles.rs"]
mod runfiles;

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
        #[arg(hide = true)]
        archive: String,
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

enum Runfiles {
    Manifest(String),
    Tree(PathBuf),
}

impl Runfiles {
    fn open() -> Result<Self> {
        if let Some(file) = env::var_os("RUNFILES_MANIFEST_FILE") {
            return Ok(Self::Manifest(fs::read_to_string(file)?));
        }
        if let Some(root) = env::var_os("RUNFILES_DIR") {
            return Ok(Self::Tree(PathBuf::from(root).join("_main")));
        }
        let exe = env::current_exe()?;
        let mut manifest = exe.as_os_str().to_owned();
        manifest.push(".runfiles_manifest");
        if Path::new(&manifest).is_file() {
            return Ok(Self::Manifest(fs::read_to_string(manifest)?));
        }
        let mut tree = exe.into_os_string();
        tree.push(".runfiles");
        Ok(Self::Tree(PathBuf::from(tree).join("_main")))
    }

    fn resolve(&self, path: &str) -> Result<PathBuf> {
        let path = path.strip_prefix("./").unwrap_or(path);
        match self {
            Self::Manifest(text) => runfiles::lookup(text, path)
                .map(PathBuf::from)
                .with_context(|| format!("Missing runfile {path}")),
            Self::Tree(root) => Ok(root.join(path)),
        }
    }
}

pub(crate) struct Distribution {
    host: PathBuf,
    clang_resources: PathBuf,
    optional: PathBuf,
    providers: Vec<Provider>,
    notices: Vec<Notice>,
}

struct Provider {
    id: String,
    binary: PathBuf,
    manifest: PathBuf,
}

struct Notice {
    src: PathBuf,
    dest: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
struct InstallPaths {
    bundle: PathBuf,
    entrypoint: PathBuf,
    path_dir: PathBuf,
}

fn parse_providers(spec: &str) -> Result<Vec<(&str, &str, &str)>> {
    spec.split(',')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (id, paths) = entry
                .split_once('=')
                .with_context(|| format!("Invalid FH_PROVIDERS entry: {entry}"))?;
            let (binary, manifest) = paths
                .split_once('|')
                .with_context(|| format!("Invalid FH_PROVIDERS paths for {id}: {paths}"))?;
            Ok((id, binary, manifest))
        })
        .collect()
}

impl Distribution {
    pub(crate) fn load(release: bool) -> Result<Self> {
        ensure!(
            !release || env!("FH_PROFILE") == "opt",
            "Use bazel run -c opt for release packaging or installation"
        );
        let rf = Runfiles::open()?;
        let host = rf.resolve(env!("FH_HOST"))?;
        let mut providers = Vec::new();
        for (id, binary_rel, manifest_rel) in parse_providers(env!("FH_PROVIDERS"))? {
            providers.push(Provider {
                id: id.to_owned(),
                binary: rf.resolve(binary_rel)?,
                manifest: rf.resolve(manifest_rel)?,
            });
        }
        let clang_resources = rf.resolve(env!("FH_CLANG_HEADERS"))?;
        let mut notices = vec![Notice {
            src: rf.resolve(env!("FH_LLVM_LICENSE"))?,
            dest: PathBuf::from("LLVM-LICENSE.txt"),
        }];
        for rel in env!("FH_NOTICES").split(',').filter(|s| !s.is_empty()) {
            let rel = rel.strip_prefix("./").unwrap_or(rel);
            notices.push(Notice {
                src: rf.resolve(rel)?,
                dest: PathBuf::from(rel),
            });
        }
        Ok(Self {
            host,
            clang_resources,
            optional: rf.resolve(env!("FH_OPTIONAL"))?,
            providers,
            notices,
        })
    }

    pub(crate) fn stage(&self, dir: &Path) -> Result<()> {
        for p in &self.providers {
            copy(
                &p.binary,
                &dir.join(p.binary.file_name().context("Missing worker name")?),
            )?;
            copy(
                &p.manifest,
                &dir.join("code_modes").join(format!("{}.toml", p.id)),
            )?;
        }
        copy_tree(&self.optional, &dir.join("optional_code_modes"))?;
        copy_tree(&self.clang_resources, &dir.join("clang_resources"))?;
        let notices = dir.join("notices");
        for notice in &self.notices {
            copy(&notice.src, &notices.join(&notice.dest))?;
        }
        copy(&self.host, &dir.join(host_name()))
    }

    pub(crate) fn verify(&self, dir: &Path) -> Result<()> {
        for notice in &self.notices {
            let path = dir.join("notices").join(&notice.dest);
            let meta = fs::metadata(&path)
                .with_context(|| format!("Missing notice: {}", notice.dest.display()))?;
            ensure!(
                meta.is_file() && meta.len() > 0,
                "Invalid notice file: {}",
                notice.dest.display()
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

        let exe = dir.join(host_name());
        self.verify_list(&exe, dir)?;
        for p in &self.providers {
            p.check(&exe, dir)?;
        }

        // Verify Unix symlink resolution (e.g., ~/.local/bin/freehands -> ../lib/freehands/freehands).
        #[cfg(unix)]
        if let Some(first) = self.providers.first() {
            let link_root = tempfile::tempdir()?;
            let link = link_root.path().join(host_name());
            std::os::unix::fs::symlink(&exe, &link)?;
            self.verify_list(&link, link_root.path())?;
            first.check(&link, link_root.path())?;
        }

        // A provider must also work without any sibling registrations or binaries.
        let isolated = tempfile::tempdir()?;
        for p in &self.providers {
            let single = tempfile::tempdir_in(isolated.path())?;
            let binary = p.binary.file_name().context("Missing worker name")?;
            let manifest = Path::new("code_modes").join(format!("{}.toml", p.id));
            for file in [PathBuf::from(host_name()), PathBuf::from(binary), manifest] {
                copy(&dir.join(&file), &single.path().join(file))?;
            }
            if p.id == "cpp" {
                copy_tree(&resources, &single.path().join("clang_resources"))?;
            }
            p.check(&single.path().join(host_name()), single.path())?;
        }
        Ok(())
    }

    fn verify_list(&self, exe: &Path, cwd: &Path) -> Result<()> {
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
        let mut expected: Vec<String> = self.providers.iter().map(|p| p.id.clone()).collect();
        // Optional providers must be discoverable without installing mise or
        // running any unapproved code when verifying an archive.
        for id in ["babashka", "nbb"] {
            expected.push(format!("{id} (pending: code_mode install {id})"));
        }
        expected.sort();
        ensure!(
            actual == expected,
            "code_mode list mismatch: got {actual:?}, expected {expected:?}"
        );
        Ok(())
    }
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

impl Provider {
    fn check(&self, exe: &Path, cwd: &Path) -> Result<()> {
        let home = tempfile::tempdir()?;
        let output = Command::new(exe)
            .current_dir(cwd)
            .env("FREEHANDS_HOME", home.path())
            .args(["code_mode", "check", &self.id])
            .stderr(std::process::Stdio::inherit())
            .output()?;
        ensure!(
            output.status.success(),
            "Provider {} failed verification",
            self.id
        );
        eprint!("{}", String::from_utf8_lossy(&output.stdout));
        Ok(())
    }
}

pub(crate) fn host_name() -> String {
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
pub(crate) fn copy(src: &Path, dst: &Path) -> Result<()> {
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

pub(crate) fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        // Unix runfiles can symlink the entire Clang include directory.
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else {
            copy(&entry.path(), &to)?;
        }
    }
    Ok(())
}

fn install(root: Option<PathBuf>) -> Result<()> {
    let root = match root {
        Some(dir) => std::path::absolute(dir)?,
        None => default_root()?,
    };
    let paths = install_paths(&root, cfg!(windows));
    let dist = Distribution::load(true)?;
    let stage = tempfile::tempdir()?;
    dist.stage(stage.path())?;
    dist.verify(stage.path())?;
    dist.stage(&paths.bundle)?;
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

pub fn run() -> Result<()> {
    let workspace =
        PathBuf::from(env::var_os("BUILD_WORKSPACE_DIRECTORY").context("Use bazel run")?);
    match Task::parse() {
        Task::Package { archive, check } => {
            let path = Runfiles::open()?.resolve(&archive)?;
            archive::package(&path, check, &workspace)
        }
        Task::Install { root } => install(root),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_providers_extracts_id_binary_and_manifest() -> Result<()> {
        let parsed = parse_providers(
            "bash=code_modes/bash/freehands_bash.exe|code_modes/bash/plugin.toml,\
             sql=code_modes/sql/freehands_sql.exe|code_modes/sql/plugin.toml",
        )?;
        assert_eq!(
            parsed,
            vec![
                (
                    "bash",
                    "code_modes/bash/freehands_bash.exe",
                    "code_modes/bash/plugin.toml",
                ),
                (
                    "sql",
                    "code_modes/sql/freehands_sql.exe",
                    "code_modes/sql/plugin.toml",
                ),
            ]
        );
        Ok(())
    }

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
