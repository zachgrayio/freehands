//! Source builds and distribution assembly. No interpreter-specific dispatch.
mod archive;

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
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask workspace")
}

impl Distribution {
    fn build(release: bool) -> Result<Self> {
        Self::build_with_options(release, false)
    }

    fn build_with_options(release: bool, no_default_features: bool) -> Result<Self> {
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
        copy(&self.host, &bin.join(host_name()))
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

fn main() -> Result<()> {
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
