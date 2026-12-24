//! Install-time only. The saved plugin is an ordinary v1 manifest: neither
//! discovery nor execution needs to load a mise config or run a shim.
use super::{Plugin, ToolMode, host_executable};
use crate::shell::command;
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeSet, path::Path, process::Stdio};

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

    async fn provision(&mut self, dir: &Path, stage: &Path) -> Result<()> {
        let tools = self.tools()?;
        ensure!(
            !tools.is_empty(),
            "Expected a {{tool:NAME}} placeholder with --mise"
        );
        for file in ["mise.toml", "mise.lock"] {
            ensure!(
                dir.join(file).is_file(),
                "Missing {file} in {}",
                dir.display()
            );
        }
        let mise = which::which("mise").context(
            "Install mise (https://mise.jdx.dev) and put it on PATH before using --mise",
        )?;
        let ceiling =
            std::env::join_paths([dir.parent().context("Expected a provider directory")?])?;
        let invoke = || {
            let mut cmd = command(&mise);
            // Keep the user's mise tool cache, not their global tool requests
            // or the configs of an ancestor of the provider directory.
            cmd.command_mut()
                .current_dir(dir)
                .env("MISE_CEILING_PATHS", &ceiling)
                .env("MISE_GLOBAL_CONFIG_FILE", stage.join("global.toml"))
                .env("MISE_SYSTEM_CONFIG_FILE", stage.join("system.toml"))
                .env("MISE_NO_HOOKS", "1")
                .env("MISE_NO_ENV", "1")
                .env("MISE_LOCKED", "1")
                .env("MISE_LOCKED_REQUIRE_CHECKSUM", "1")
                .stderr(Stdio::inherit());
            cmd
        };
        let mut install = invoke();
        install
            .command_mut()
            .args(["install", "--locked"])
            .stdout(Stdio::inherit());
        let status = install
            .spawn()
            .context("Starting mise install")?
            .wait()
            .await?;
        ensure!(status.success(), "mise install --locked failed: {status}");

        let mut resolved = std::collections::BTreeMap::new();
        for name in tools {
            let mut which = invoke();
            which
                .command_mut()
                .args(["which", name])
                .stdout(Stdio::piped());
            let child = which.spawn().context("Starting mise which")?;
            let output = Box::into_pin(child.wait_with_output()).await?;
            ensure!(
                output.status.success(),
                "mise which {name} failed: {}",
                output.status
            );
            let path = std::str::from_utf8(&output.stdout)?.trim_end_matches(['\n', '\r']);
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

impl ToolMode {
    /// Install tools from a trusted provider's mise.lock and verify the worker
    /// before publishing its registration. Never called for implicit discovery.
    pub async fn install_with_mise(self, home: &Path, directory: &Path) -> Result<()> {
        let target = self.install_target(home)?;
        // Use the physical parent for mise's config ceiling even for a
        // symlinked directory or a relative path containing `..`.
        #[cfg(unix)]
        let dir = directory.canonicalize()?;
        #[cfg(windows)]
        let dir = std::path::absolute(directory)?;
        let mut plugin = Plugin::parse(&dir.join("plugin.toml"), self.name())?;
        let stage = tempfile::tempdir()?;
        plugin.provision(&dir, stage.path()).await?;
        plugin.resolve(&dir)?;

        // A separate check process has its own immutable registry. Check the
        // same resolved manifest a fresh session would see, without exposing
        // an unverified registration to other sessions in the real home.
        plugin.persist(&self.registration(stage.path())?)?;
        let mut check = command(host_executable()?);
        check
            .command_mut()
            .env("FREEHANDS_HOME", stage.path())
            .args(["code_mode", "check", self.name()])
            .stderr(Stdio::inherit());
        let status = check
            .spawn()
            .context("Starting code mode check")?
            .wait()
            .await?;
        ensure!(status.success(), "Code mode check failed: {status}");
        plugin.persist(&target)
    }
}
