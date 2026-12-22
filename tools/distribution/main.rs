//! Install or verify the distribution staged by Bazel.
mod archive;
#[path = "../../bazel/runfiles.rs"]
mod runfiles;

fn runfile(path: &str) -> Result<PathBuf> {
    if let Some(file) = env::var_os("RUNFILES_MANIFEST_FILE") {
        return runfiles::lookup(&fs::read_to_string(file)?, path)
            .map(PathBuf::from)
            .with_context(|| format!("Missing runfile {path}"));
    }
    if let Some(root) = env::var_os("RUNFILES_DIR") {
        return Ok(PathBuf::from(root).join("_main").join(path));
    }
    let exe = env::current_exe()?;
    let mut manifest = exe.as_os_str().to_owned();
    manifest.push(".runfiles_manifest");
    if Path::new(&manifest).is_file() {
        return runfiles::lookup(&fs::read_to_string(manifest)?, path)
            .map(PathBuf::from)
            .with_context(|| format!("Missing runfile {path}"));
    }
    let mut tree = exe.into_os_string();
    tree.push(".runfiles");
    Ok(PathBuf::from(tree).join("_main").join(path))
}

use anyhow::{Context, Result, ensure};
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
    /// Install the release distribution into ROOT/bin (default: Cargo home).
    Install {
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

struct Distribution {
    host: PathBuf,
    providers: Vec<Provider>,
}
struct Provider {
    id: String,
    binary: PathBuf,
    manifest: PathBuf,
}

impl Distribution {
    fn load(release: bool) -> Result<Self> {
        ensure!(
            !release || env!("FH_PROFILE") == "opt",
            "Use bazel run -c opt for release packaging or installation"
        );
        let host = runfile(env!("FH_HOST"))?;
        let bin = host.parent().context("Bazel distribution directory")?;
        // Ignore stale files in the output directory.
        let providers = env!("FH_BAZEL_MODES")
            .split(',')
            .map(|id| Provider {
                id: id.to_owned(),
                manifest: bin.join("code_modes").join(format!("{id}.toml")),
                binary: bin.join(format!("freehands_{id}{}", env::consts::EXE_SUFFIX)),
            })
            .collect();
        Ok(Self { host, providers })
    }

    fn stage(&self, bin: &Path) -> Result<()> {
        for p in &self.providers {
            copy(
                &p.binary,
                &bin.join(p.binary.file_name().context("Missing worker name")?),
            )?;
            copy(
                &p.manifest,
                &bin.join("code_modes").join(format!("{}.toml", p.id)),
            )?;
        }
        copy(
            &self.host.with_file_name("LLVM-LICENSE.txt"),
            &bin.join("LLVM-LICENSE.txt"),
        )?;
        copy_tree(
            &self.host.with_file_name("clang_resources"),
            &bin.join("clang_resources"),
        )?;
        copy(&self.host, &bin.join(host_name()))
    }

    fn verify(&self, bin: &Path) -> Result<()> {
        verify_cpp_notices(bin, cfg!(bundled_cpp))?;
        for p in &self.providers {
            p.check(bin)?;
        }
        Ok(())
    }
}

// Check the installed layout, not just the list of files Bazel intended to copy.
fn verify_cpp_notices(bin: &Path, bundled: bool) -> Result<()> {
    let resources = bin.join("clang_resources");
    ensure!(
        resources.join("sysroot").is_dir() == bundled,
        "C++ sysroot does not match the build setting"
    );
    let licenses: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_str(include_str!("../../code_modes/cpp/licenses.json"))?;
    let mut groups = vec!["common"];
    if bundled {
        groups.push(env::consts::OS);
    }
    for group in groups {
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
    fn check(&self, bin: &Path) -> Result<()> {
        let home = tempfile::tempdir()?;
        let output = Command::new(bin.join(host_name()))
            .current_dir(bin)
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

fn host_name() -> String {
    format!("freehands{}", env::consts::EXE_SUFFIX)
}

// Publish complete files, never truncate a running executable in place.
fn copy(src: &Path, dst: &Path) -> Result<()> {
    let parent = dst.parent().context("Missing destination directory")?;
    fs::create_dir_all(parent)?;
    let tmp = tempfile::NamedTempFile::new_in(parent)?.into_temp_path();
    fs::copy(src, &tmp)?;
    tmp.persist(dst)
        .with_context(|| format!("Installing {}", dst.display()))?;
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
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

fn main() -> Result<()> {
    env::set_current_dir(env::var_os("BUILD_WORKSPACE_DIRECTORY").context("Use bazel run")?)?;
    match Task::parse() {
        Task::Package { check } => archive::package(check)?,
        Task::Install { root } => {
            let bin = root
                .or_else(|| env::var_os("CARGO_INSTALL_ROOT").map(PathBuf::from))
                .or_else(|| env::var_os("CARGO_HOME").map(PathBuf::from))
                .or_else(|| env::home_dir().map(|p| p.join(".cargo")))
                .context("Specify --root")?
                .join("bin");
            let dist = Distribution::load(true)?;
            let stage = tempfile::tempdir()?;
            dist.stage(stage.path())?;
            dist.verify(stage.path())?;
            dist.stage(&bin)?;
            println!("Installed {}", bin.join(host_name()).display());
        }
    }
    Ok(())
}
