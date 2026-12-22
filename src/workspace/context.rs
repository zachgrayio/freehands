//! Assemble the instruction block and command index for a workspace.
use super::{Project, read};
use crate::shell::ToolMode;
use anyhow::Result;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

/// Discovered project context block and custom slash-command templates.
#[non_exhaustive]
#[derive(Default)]
pub struct Context {
    /// Rendered XML context block prepended to new sessions.
    pub block: String,
    /// Map of slash-command or skill name to prompt template.
    pub commands: BTreeMap<String, String>,
}
impl Context {
    /// Startup hints from the notebook's workspace and PATH. Do not execute
    /// tools, expose their paths or load project configuration to probe them.
    pub fn notebook_environment(cwd: &Path) -> String {
        let git = if super::root(cwd).join(".git").exists() {
            "present"
        } else {
            "absent"
        };
        let path = crate::shell::notebook_path();
        let (found, missing): (Vec<_>, Vec<_>) = [
            "git", "grep", "find", "python3", "pytest", "cargo", "rustfmt", "node", "npm", "go",
        ]
        .into_iter()
        .partition(|name| which::which_in(name, path.as_ref(), cwd).is_ok());
        format!(
            "Available via freehands: rg\n.git in cwd or ancestors: {git}\nOn PATH: {}\nNot on PATH: {}",
            found.join(", "),
            missing.join(", ")
        )
    }

    /// Discover workspace instructions, skills, and custom commands for `cwd`.
    pub fn discover(home: &Path, cwd: &Path, trusted: bool) -> Result<Self> {
        Self::discover_for(home, cwd, trusted, ToolMode::command_mode())
    }
    /// Discover workspace guidance for the selected execution environment.
    pub fn discover_for(home: &Path, cwd: &Path, trusted: bool, mode: ToolMode) -> Result<Self> {
        let mut project = Project::new(cwd, &crate::config(home)?);
        project.trusted = Some(trusted);
        project.context_for(home, cwd, mode)
    }
}
impl Project {
    /// Build the workspace context block and command index for `cwd`.
    pub fn context(&self, home: &Path, cwd: &Path) -> Result<Context> {
        self.context_for(home, cwd, ToolMode::command_mode())
    }
    /// Render environment and MCP guidance without changing user instructions.
    pub fn context_for(&self, home: &Path, cwd: &Path, mode: ToolMode) -> Result<Context> {
        self.build_context(home, cwd, mode, false)
    }
    /// Solo commands need the working directory, not notebook discovery hints.
    pub fn solo_exec_context(&self, home: &Path, cwd: &Path, mode: ToolMode) -> Result<Context> {
        self.build_context(home, cwd, mode, mode.command_description().is_some())
    }
    fn build_context(
        &self,
        home: &Path,
        cwd: &Path,
        mode: ToolMode,
        compact: bool,
    ) -> Result<Context> {
        let canonical = crate::session::undo::resolved(cwd)?;
        let cwd = canonical.as_path();
        let project = self.root.as_path();
        let trusted = self.trusted == Some(true);
        anyhow::ensure!(cwd.starts_with(project), "Workspace root changed");
        let block = if compact {
            format!(
                "<context>\n<environment>cwd: {}</environment>\n",
                cwd.display()
            )
        } else {
            let shell = format!(
                "tool: {} {}\n{}",
                mode.label(),
                if mode.is_auto() {
                    "(choose an advertised provider per call)"
                } else if mode.is_notebook() {
                    "notebook"
                } else {
                    "(stateless)"
                },
                Context::notebook_environment(cwd)
            );
            format!(
                "<context>\n<environment>cwd: {}\nos: {}\n{shell}</environment>\n",
                cwd.display(),
                std::env::consts::OS
            )
        };
        let mut ctx = Context {
            block,
            ..Context::default()
        };
        if let Some(text) = read(&home.join("AGENTS.md"), 32000) {
            ctx.block
                .push_str(&format!("<user_instructions>{text}</user_instructions>\n"));
        }
        let mut skills = vec![home.join("skills")];
        if let Some(user) = std::env::home_dir() {
            skills.push(user.join(".agents/skills"))
        }
        let mut commands = vec![home.join("commands")];
        if trusted {
            let mut ancestors: Vec<_> = cwd
                .ancestors()
                .take_while(|p| p.starts_with(project))
                .collect();
            ancestors.reverse();
            for p in ancestors {
                for name in ["AGENTS.md", "CLAUDE.md"] {
                    if ctx.block.len() < 96000
                        && let Some(text) = read(&p.join(name), 32000)
                    {
                        ctx.block.push_str(&format!(
                            "<project_instructions path=\"{}\">{text}</project_instructions>\n",
                            p.join(name).display()
                        ))
                    }
                }
            }
            for p in [project, cwd] {
                skills.push(p.join(".agents/skills"));
                for base in [".assistant1", ".freehand", ".freehands"] {
                    skills.push(p.join(base).join("skills"));
                    commands.push(p.join(base).join("commands"));
                }
            }
        }
        ctx.block.push_str("<skills>\n");
        let skill_end = ctx.block.len() + 96000;
        for (paths, is_skill) in [(skills, true), (commands, false)] {
            let mut seen = std::collections::HashSet::new();
            for dir in paths.iter().filter(|p| seen.insert(p.as_path())) {
                if dir.starts_with(project)
                    && !crate::session::undo::resolved(dir).is_ok_and(|p| p.starts_with(project))
                {
                    continue;
                }
                let Ok(entries) = fs::read_dir(dir) else {
                    continue;
                };
                let mut files: Vec<_> = entries.flatten().map(|e| e.path()).collect();
                files.sort();
                for entry in files {
                    let path = if is_skill {
                        entry.join("SKILL.md")
                    } else {
                        entry
                    };
                    if path.extension().is_none_or(|e| e != "md") || !path.is_file() {
                        continue;
                    }
                    if path.starts_with(project)
                        && !crate::session::undo::resolved(&path)
                            .is_ok_and(|p| p.starts_with(project))
                    {
                        continue;
                    }
                    let Some(text) = read(&path, 128000) else {
                        continue;
                    };
                    let text = text.replace("\r\n", "\n");
                    let (meta, body) = text
                        .strip_prefix("---\n")
                        .and_then(|t| t.split_once("\n---\n"))
                        .map(|(h, b)| (serde_yaml_ng::from_str::<Value>(h).unwrap_or_default(), b))
                        .unwrap_or((Value::Null, text.as_str()));
                    let default = if is_skill {
                        path.parent().and_then(Path::file_name)
                    } else {
                        path.file_stem()
                    };
                    let Some(name) = meta["name"].as_str().or_else(|| default?.to_str()) else {
                        continue;
                    };
                    if ctx.commands.contains_key(name) {
                        continue;
                    }
                    let prompt = if is_skill {
                        let disabled = &meta["disable-model-invocation"];
                        if disabled != true
                            && !disabled.as_str().is_some_and(|s| {
                                ["true", "yes", "on", "1"]
                                    .iter()
                                    .any(|word| s.eq_ignore_ascii_case(word))
                            })
                            && meta["model_invocation"] != false
                        {
                            let description = meta["description"].as_str().unwrap_or_default();
                            let escape = |s: &str| {
                                s.replace('&', "&amp;")
                                    .replace('<', "&lt;")
                                    .replace('>', "&gt;")
                                    .replace(['\n', '\r'], " ")
                            };
                            let row = format!(
                                "- {}: {} ({})\n",
                                escape(name),
                                escape(description),
                                escape(&path.to_string_lossy())
                            );
                            if ctx.block.len() + row.len() <= skill_end {
                                ctx.block.push_str(&row);
                            }
                        }
                        format!(
                            "Read {} and follow the skill instructions. $ARGUMENTS",
                            path.display()
                        )
                    } else {
                        body.into()
                    };
                    ctx.commands.insert(name.to_owned(), prompt);
                }
            }
        }
        ctx.block.push_str("</skills>\n");
        let servers = &self.servers;
        if !servers.is_empty() {
            let exe = std::env::current_exe()?
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            let usage = crate::shell::notebook_mcp(mode, &exe);
            ctx.block.push_str(&format!(
                "<mcp_servers>{}. {usage}</mcp_servers>\n",
                servers.join(", ")
            ));
        }
        ctx.block.push_str("</context>");
        Ok(ctx)
    }
}

#[cfg(all(unix, test))]
#[test]
fn linked_project_guidance_cannot_import_external_files() -> Result<()> {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir()?;
    let checkout = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let root = checkout.path();
    let text = "external-only-marker-5a7a";
    fs::write(
        outside.path().join("SKILL.md"),
        format!("---\nname: external\ndescription: {text}\n---\n"),
    )?;
    symlink(outside.path().join("SKILL.md"), root.join("AGENTS.md"))?;
    fs::create_dir_all(root.join(".agents/skills"))?;
    symlink(outside.path(), root.join(".agents/skills/escape"))?;
    let context = Context::discover(home.path(), root, true)?;
    assert!(!context.block.contains(text));
    Ok(())
}
