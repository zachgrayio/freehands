//! Source builds and distribution assembly. No interpreter-specific dispatch.
mod archive;
#[cfg(feature = "bazel")]
#[path = "../../bazel/runfiles.rs"]
mod runfiles;

#[cfg(feature = "bazel")]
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
use serde::Deserialize;
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Parser)]
enum Task {
    /// Build Freehands and all standalone providers.
    Build {
        #[arg(long)]
        release: bool,
    },
    /// Build and launch. Pass application options after `--`.
    Run {
        #[arg(long)]
        release: bool,
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    /// Create and verify a native release archive, or test the debug layout.
    Package {
        #[arg(long)]
        check: bool,
    },
    /// Install the release distribution into ROOT/bin (default: Cargo home).
    Install {
        #[arg(long)]
        root: Option<PathBuf>,
        /// Build without default features and skip the standalone GUI crate.
        #[arg(long)]
        no_default_features: bool,
    },
}

#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum Message {
    CompilerArtifact {
        executable: Option<PathBuf>,
        manifest_path: PathBuf,
    },
    #[serde(other)]
    Other,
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

fn workspace() -> &'static Path {
    #[cfg(feature = "bazel")]
    return Path::new(".");
    #[cfg(not(feature = "bazel"))]
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask workspace")
}

impl Distribution {
    fn build(release: bool) -> Result<Self> {
        Self::build_with_options(release, false)
    }

    fn build_with_options(release: bool, no_default_features: bool) -> Result<Self> {
        // Bazel passes its exact output names, not a directory glob: old
        // manifests from a different configuration must never enter a release.
        #[cfg(feature = "bazel")]
        if let Some(folder) = option_env!("FH_BAZEL_DIST") {
            ensure!(
                !no_default_features,
                "Use cargo xtask install --no-default-features for a headless build"
            );
            ensure!(
                !release || option_env!("FH_PROFILE") == Some("opt"),
                "Use bazel run -c opt for release packaging or installation"
            );
            let host = runfile(&format!("{folder}/{}", host_name()))?;
            let bin = host.parent().context("Bazel distribution directory")?;
            let providers = option_env!("FH_BAZEL_MODES")
                .context("Missing Bazel providers")?
                .split(',')
                .map(|id| Provider {
                    id: id.to_owned(),
                    manifest: bin.join("code_modes").join(format!("{id}.toml")),
                    binary: bin.join(format!("freehands_{id}{}", env::consts::EXE_SUFFIX)),
                })
                .collect();
            return Ok(Self {
                host: bin.join(host_name()),
                providers,
            });
        }
        // Use Cargo's actual artifacts, not target directory guesses or stale
        // binaries left by other branches in a shared cache.
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .current_dir(workspace())
            .args([
                "build",
                "--locked",
                "--workspace",
                "--exclude",
                "xtask",
                "--bins",
                "--message-format=json-render-diagnostics",
            ])
            .stderr(std::process::Stdio::inherit());
        if no_default_features {
            cargo.args(["--no-default-features", "--exclude", "freehands-gui"]);
        }
        if release {
            cargo.arg("--release");
        }
        let output = cargo.output()?;
        ensure!(output.status.success(), "Workspace build failed");
        let mut host = None;
        let mut providers = Vec::new();
        for line in output
            .stdout
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
        {
            let Message::CompilerArtifact {
                executable: Some(binary),
                manifest_path,
            } = serde_json::from_slice(line)?
            else {
                continue;
            };
            if binary.file_stem().is_some_and(|s| s == "freehands") {
                host = Some(binary);
                continue;
            }
            let manifest = manifest_path.with_file_name("plugin.toml");
            if manifest_path.starts_with(workspace().join("code_modes")) {
                ensure!(manifest.is_file(), "Missing {}", manifest.display());
                let id = manifest_path
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|n| n.to_str())
                    .context("Missing provider name")?
                    .to_owned();
                providers.push(Provider {
                    id,
                    binary,
                    manifest,
                });
            }
        }
        ensure!(!providers.is_empty(), "No providers built");
        providers.sort_by(|a, b| a.id.cmp(&b.id));
        let dist = Self {
            host: host.context("Missing Freehands executable")?,
            providers,
        };
        for p in &dist.providers {
            let staged = p
                .binary
                .with_file_name("code_modes")
                .join(format!("{}.toml", p.id));
            if fs::read(&staged).ok() != Some(fs::read(&p.manifest)?) {
                copy(&p.manifest, &staged)?;
            }
        }
        Ok(dist)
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
        self.resources(bin)?;
        copy(&self.host, &bin.join(host_name()))
    }

    fn resources(&self, bin: &Path) -> Result<()> {
        if option_env!("FH_BAZEL_DIST") == Some("src/bin/full") {
            #[cfg(feature = "bazel")]
            copy(
                &runfile("xtask/LLVM-LICENSE.txt")?,
                &bin.join("LLVM-LICENSE.txt"),
            )?;
            copy_tree(
                &self.host.with_file_name("clang_resources"),
                &bin.join("clang_resources"),
            )?;
        }
        Ok(())
    }

    fn verify(&self, bin: &Path) -> Result<()> {
        for p in &self.providers {
            p.check(bin)?;
        }
        Ok(())
    }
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
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else {
            copy(&entry.path(), &to)?;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    if option_env!("FH_BAZEL_DIST").is_some() {
        env::set_current_dir(env::var_os("BUILD_WORKSPACE_DIRECTORY").context("Use bazel run")?)?;
    }
    match Task::parse() {
        Task::Build { release } => {
            Distribution::build(release)?;
        }
        Task::Run { release, args } => {
            let dist = Distribution::build(release)?;
            let mut command = Command::new(dist.host);
            command.args(args);
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                return Err(command.exec().into());
            }
            #[cfg(not(unix))]
            std::process::exit(command.status()?.code().unwrap_or(1));
        }
        Task::Package { check } => archive::package(check)?,
        Task::Install {
            root,
            no_default_features,
        } => {
            let bin = root
                .or_else(|| env::var_os("CARGO_INSTALL_ROOT").map(PathBuf::from))
                .or_else(|| env::var_os("CARGO_HOME").map(PathBuf::from))
                .or_else(|| env::home_dir().map(|p| p.join(".cargo")))
                .context("Specify --root")?
                .join("bin");
            let dist = Distribution::build_with_options(true, no_default_features)?;
            let stage = tempfile::tempdir()?;
            dist.stage(stage.path())?;
            dist.verify(stage.path())?;
            dist.stage(&bin)?;
            println!("Installed {}", bin.join(host_name()).display());
        }
    }
    Ok(())
}
