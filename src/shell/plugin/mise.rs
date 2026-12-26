//! Install-time only. The saved plugin is an ordinary v1 manifest: neither
//! discovery nor execution needs to load a mise config or run a shim.
use super::{PendingProvider, Plugin, Registry, ToolMode, host_executable};
use crate::shell::{command, drain_stderr};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::io::AsyncReadExt;

const VENV_PYTHON: &str = if cfg!(windows) {
    "Scripts/python.exe"
} else {
    "bin/python"
};
const VENV_OWNER: &str = ".freehands-venv";

// Never let installer output corrupt the TUI. Surface stderr only on failure.
async fn run(mut cmd: process_wrap::tokio::CommandWrap, label: &str) -> Result<Vec<u8>> {
    cmd.command_mut().stderr(Stdio::piped());
    let mut child = cmd.spawn().with_context(|| format!("Starting {label}"))?;
    let stderr = child.stderr().take().context("Missing installer stderr")?;
    let stdout = child.stdout().take();
    let mut tail = Vec::new();
    let read_path = async {
        // Only `mise which` pipes stdout. Never accept a truncated path.
        const LIMIT: u64 = 128 * 1024;
        let mut bytes = Vec::new();
        if let Some(pipe) = stdout {
            pipe.take(LIMIT + 1).read_to_end(&mut bytes).await?;
            if bytes.len() as u64 > LIMIT {
                return Err(std::io::Error::other("mise which output too large"));
            }
        }
        Ok(bytes)
    };
    let (status, (), path) =
        tokio::try_join!(child.wait(), drain_stderr(stderr, &mut tail), read_path)?;
    ensure!(
        status.success(),
        "{label} failed: {status} {}",
        freehands_code_mode::clean(&String::from_utf8_lossy(&tail)).trim()
    );
    Ok(path)
}

impl Plugin {
    // Only substitute complete argv entries. In particular, never interpolate
    // an executable path (which may contain shell syntax) into a shell script.
    pub(super) fn tools(&self) -> Result<BTreeSet<&str>> {
        let mut tools = BTreeSet::new();
        let command = self.command.to_str().context("Non-UTF8 command")?;
        for value in std::iter::once(command).chain(self.args.iter().map(String::as_str)) {
            if !value.contains("{tool:") {
                continue;
            }
            let tool = value
                .strip_prefix("{tool:")
                .and_then(|s| s.strip_suffix('}'))
                .context("Use {tool:NAME} as the entire command or a separate argument")?;
            ensure!(
                tool.starts_with(|c: char| c.is_ascii_alphanumeric())
                    && tool
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c)),
                "Invalid tool name in {value}"
            );
            tools.insert(tool);
        }
        Ok(tools)
    }

    // Install into a fresh, private location, never the shared mise interpreter or
    // a workspace environment. A venv must stay at its original absolute path.
    async fn python_env(&mut self, home: &Path, dir: &Path) -> Result<tempfile::TempDir> {
        let root = std::path::absolute(home.join("runtimes"))?;
        std::fs::create_dir_all(&root)?;
        let env = tempfile::Builder::new()
            .prefix(&format!("{}-", self.name))
            .tempdir_in(root)?;
        let mut create = command(&self.command);
        create
            .command_mut()
            .args(["-I", "-m", "venv", "--without-pip"])
            .arg(env.path());
        run(create, "Creating Python environment").await?;
        let python = env.path().join(VENV_PYTHON);
        // Use the locked interpreter's pip to install only hash-pinned wheels.
        let mut install = command(&self.command);
        install
            .command_mut()
            .current_dir(dir)
            .args([
                "-I",
                "-m",
                "pip",
                "--isolated",
                "--disable-pip-version-check",
                "--python",
            ])
            .arg(&python)
            .args([
                "install",
                "--no-input",
                "--no-deps",
                "--only-binary=:all:",
                "--require-hashes",
                "-r",
                "requirements.txt",
            ]);
        run(install, "Installing Python runtime wheels").await?;
        std::fs::write(env.path().join(VENV_OWNER), &self.name)?;
        self.command = python;
        Ok(env)
    }

    // An executable in a registration can point anywhere. Only reclaim our
    // marked, direct child of this home's runtimes, never a user-supplied venv.
    fn managed_env(&self, home: &Path) -> Option<&Path> {
        let root = std::path::absolute(home.join("runtimes")).ok()?;
        let env = self.command.parent()?.parent()?;
        if env.parent()? != root
            || !env
                .file_name()?
                .to_str()?
                .starts_with(&format!("{}-", self.name))
            || self.command != env.join(VENV_PYTHON)
            || !env.symlink_metadata().ok()?.is_dir()
            || std::fs::read_to_string(env.join(VENV_OWNER)).ok()? != self.name
        {
            return None;
        }
        Some(env)
    }

    async fn provision(&mut self, dir: &Path, stage: &Path) -> Result<()> {
        let tools = self.tools()?;
        ensure!(
            !tools.is_empty(),
            "Expected a {{tool:NAME}} placeholder for mise installation"
        );
        for file in ["mise.toml", "mise.lock"] {
            ensure!(
                dir.join(file).is_file(),
                "Missing {file} in {}",
                dir.display()
            );
        }
        ensure!(
            !self.python_requirements || dir.join("requirements.txt").is_file(),
            "Missing requirements.txt in {}",
            dir.display()
        );
        let mise = which::which("mise").context(
            "Install mise (https://mise.jdx.dev) and put it on PATH before installing this provider",
        )?;
        let ceiling =
            std::env::join_paths([dir.parent().context("Expected a provider directory")?])?;
        let invoke = || {
            let mut cmd = command(&mise);
            // Keep the user's mise tool cache, not their global tool requests
            // or the configs of an ancestor of the provider directory.
            cmd.command_mut()
                .current_dir(dir)
                .env_remove("MISE_ENV")
                .env_remove("MISE_PROFILE")
                .env_remove("MISE_CONFIG_FILE")
                .env_remove("MISE_TRUSTED_CONFIG_PATHS")
                .env("MISE_CEILING_PATHS", &ceiling)
                .env("MISE_GLOBAL_CONFIG_FILE", stage.join("global.toml"))
                .env("MISE_SYSTEM_CONFIG_FILE", stage.join("system.toml"))
                .env("MISE_NO_HOOKS", "1")
                .env("MISE_NO_ENV", "1")
                .env("MISE_LOCKED", "1")
                .env("MISE_LOCKED_REQUIRE_CHECKSUM", "1");
            cmd
        };
        let mut install = invoke();
        install.command_mut().args(["install", "--locked"]);
        run(install, "mise install --locked").await?;

        let mut resolved = std::collections::BTreeMap::new();
        for name in tools {
            let mut which = invoke();
            which
                .command_mut()
                .args(["which", name])
                .stdout(Stdio::piped());
            let output = run(which, &format!("mise which {name}")).await?;
            let path = std::str::from_utf8(&output)?.trim_end_matches(['\n', '\r']);
            ensure!(
                !path.contains(['\n', '\r'])
                    && Path::new(path).is_absolute()
                    && Path::new(path).is_file(),
                "mise which {name} did not return an absolute path to a file"
            );
            resolved.insert(format!("{{tool:{name}}}"), path.to_owned());
        }
        if let Some(path) = self.command.to_str().and_then(|s| resolved.get(s)) {
            self.command = path.into();
        }
        for arg in &mut self.args {
            if let Some(path) = resolved.get(arg) {
                arg.clone_from(path);
            }
        }
        Ok(())
    }
}

/// A checked worker. Dropping it before publication leaves no registration.
pub struct VerifiedInstall {
    mode: ToolMode,
    plugin: Plugin,
    target: PathBuf,
    environment: Option<tempfile::TempDir>,
    registry: &'static Registry,
}

impl VerifiedInstall {
    /// Publish only after the UI has accepted the result of the cancellable job.
    pub fn publish(self) -> Result<ToolMode> {
        self.plugin.persist(&self.target)?;
        if let Some(env) = self.environment {
            let _ = env.keep();
        }
        self.registry.append(self.mode, self.plugin);
        Ok(self.mode)
    }
}

impl PendingProvider {
    /// Provision and check this provider after the user approves its source.
    pub async fn verify(self, home: &Path) -> Result<VerifiedInstall> {
        self.mode.verify_mise(home, &self.directory, |_| {}).await
    }
}

impl ToolMode {
    /// Install tools from a trusted provider's mise.lock and verify the worker
    /// before publishing its registration. Never called for implicit discovery.
    pub async fn install_with_mise(self, home: &Path, directory: &Path) -> Result<()> {
        self.verify_mise(home, directory, |_| {}).await?.publish()?;
        Ok(())
    }

    /// Remove the registration and its private environment, never the source
    /// directory, shared mise installation or a user-provided interpreter.
    pub fn uninstall(self, home: &Path) -> Result<()> {
        let file = self.registration(home)?;
        // Broken registrations must still be removable.
        let plugin = Plugin::parse(&file, self.name()).ok();
        std::fs::remove_file(file).context("No managed registration to remove")?;
        if let Some(env) = plugin.as_ref().and_then(|p| p.managed_env(home)) {
            std::fs::remove_dir_all(env).with_context(|| {
                format!(
                    "Registration removed. Close running sessions and delete {}",
                    env.display()
                )
            })?;
        }
        Ok(())
    }

    /// Provision and check an approved provider, reporting installer stages.
    /// The caller must publish the result to commit the installation.
    pub async fn verify_mise(
        self,
        home: &Path,
        directory: &Path,
        progress: impl Fn(&'static str),
    ) -> Result<VerifiedInstall> {
        let target = self.install_target(home, Some(directory))?;
        // Use the physical parent for mise's config ceiling even for a
        // symlinked directory or a relative path containing `..`.
        #[cfg(unix)]
        let dir = directory.canonicalize()?;
        #[cfg(windows)]
        let dir = std::path::absolute(directory)?;
        let mut plugin = Plugin::parse(&dir.join("plugin.toml"), self.name())?;
        let stage = tempfile::tempdir()?;
        progress("Installing locked tools with mise…");
        plugin.provision(&dir, stage.path()).await?;
        let environment = if plugin.python_requirements {
            progress("Creating a private environment and downloading locked Python wheels…");
            Some(plugin.python_env(home, &dir).await?)
        } else {
            None
        };
        plugin.resolve(&dir)?;

        // A separate check process has its own immutable registry. Check the
        // same resolved manifest a fresh session would see, without exposing
        // an unverified registration to other sessions in the real home.
        plugin.persist(&self.registration(stage.path())?)?;
        progress("Checking worker…");
        let mut check = command(host_executable()?);
        check
            .command_mut()
            .env("FREEHANDS_HOME", stage.path())
            .args(["code_mode", "check", self.name()]);
        run(check, "Code mode check").await?;
        Ok(VerifiedInstall {
            mode: self,
            plugin,
            target,
            environment,
            registry: Registry::user(home)?,
        })
    }
}
