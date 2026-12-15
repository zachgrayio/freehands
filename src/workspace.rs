use crate::{config, configure, mcp};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use similar::TextDiff;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

pub fn root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(cwd)
        .into()
}
pub fn trust(home: &Path, cwd: &Path) -> Result<Option<bool>> {
    Ok(
        match config(home)?["projects"][root(cwd).to_string_lossy().as_ref()].as_str() {
            Some("trusted") => Some(true),
            Some("untrusted") => Some(false),
            _ => None,
        },
    )
}
pub fn set_trust(home: &Path, cwd: &Path, on: bool) -> Result<()> {
    configure(home, |v| {
        v["projects"][root(cwd).to_string_lossy().as_ref()] =
            json!(if on { "trusted" } else { "untrusted" })
    })
}

fn read(path: &Path, limit: u64) -> Option<String> {
    let mut text = String::new();
    let f = fs::File::open(path).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    f.take(limit).read_to_string(&mut text).ok()?;
    Some(text)
}
#[derive(Default)]
pub struct Context {
    pub block: String,
    pub commands: BTreeMap<String, String>,
}
impl Context {
    pub fn discover(home: &Path, cwd: &Path, trusted: bool) -> Result<Self> {
        let project = root(cwd);
        let mut ctx = Self::default();
        let shell = if cfg!(windows) {
            "Git Bash (bash -c)"
        } else {
            "bash -lc"
        };
        ctx.block = format!(
            "<context>\n<environment>cwd: {}\nos: {}\nshell: {shell}</environment>\n",
            cwd.display(),
            std::env::consts::OS
        );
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
                .take_while(|p| p.starts_with(&project))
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
            for p in [&project, cwd] {
                skills.push(p.join(".agents/skills"));
                for base in [".assistant1", ".freehand"] {
                    skills.push(p.join(base).join("skills"));
                    commands.push(p.join(base).join("commands"));
                }
            }
        }
        ctx.block.push_str("<skills>\n");
        for (paths, is_skill) in [(skills, true), (commands, false)] {
            for dir in paths {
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
                            ctx.block.push_str(&format!(
                                "- {name}: {description} ({})\n",
                                path.display()
                            ))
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
        let servers = mcp::names(home)?;
        if !servers.is_empty() {
            ctx.block.push_str(&format!("<mcp_servers>{}. Use '{}' mcp tools SERVER or mcp call SERVER TOOL JSON via bash.</mcp_servers>\n",servers.join(", "),std::env::current_exe()?.to_string_lossy().replace(std::path::MAIN_SEPARATOR,"/")))
        }
        ctx.block.push_str("</context>");
        Ok(ctx)
    }
}

pub type Snapshot = BTreeMap<String, String>;
pub fn snapshot(dir: &Path) -> Snapshot {
    scan(dir, &CancellationToken::new())
}

fn candidates(dir: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    ignore::WalkBuilder::new(dir)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | "target" | "node_modules" | ".venv" | "__pycache__" | ".cache")
            )
        })
        .build()
        .flatten()
}

/// The mention menu only needs names, not a second copy of the workspace.
pub fn files(dir: &Path, stop: &CancellationToken) -> Vec<String> {
    let mut names: Vec<_> = candidates(dir)
        .take_while(|_| !stop.is_cancelled())
        .filter(|e| e.file_type().is_some_and(|f| f.is_file()))
        .filter_map(|e| {
            e.path()
                .strip_prefix(dir)
                .ok()
                .map(|p| p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
        })
        .take(30000)
        .collect();
    names.sort();
    names
}

pub fn scan(dir: &Path, stop: &CancellationToken) -> Snapshot {
    let mut out = Snapshot::new();
    let mut bytes = 0;
    for e in candidates(dir) {
        if stop.is_cancelled() {
            break;
        }
        if !e.file_type().is_some_and(|f| f.is_file())
            || !e.metadata().is_ok_and(|m| m.len() <= 512 * 1024)
        {
            continue;
        }
        if let Ok(rel) = e.path().strip_prefix(dir)
            && let Some(s) = read(e.path(), 512 * 1024)
            && !s.contains('\0')
        {
            bytes += s.len();
            out.insert(
                rel.to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/"),
                s,
            );
            if bytes > 64 << 20 || out.len() >= 30000 {
                break;
            }
        }
    }
    out
}
#[derive(Default)]
pub struct Changes {
    pub summary: String,
    pub text: String,
}
pub fn changes(a: &Snapshot, b: &Snapshot) -> Changes {
    compare(a, b, &CancellationToken::new())
}
pub fn compare(a: &Snapshot, b: &Snapshot, stop: &CancellationToken) -> Changes {
    let (mut n, mut add, mut del) = (0, 0, 0);
    let mut text = String::new();
    for path in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        if stop.is_cancelled() {
            break;
        }
        let (x, y) = (a.get(path), b.get(path));
        if x == y {
            continue;
        }
        n += 1;
        let kind = if x.is_none() {
            "A"
        } else if y.is_none() {
            "D"
        } else {
            "M"
        };
        let diff = TextDiff::configure()
            .timeout(std::time::Duration::from_millis(200))
            .diff_lines(x.map_or("", String::as_str), y.map_or("", String::as_str));
        let mut plus = 0;
        let mut minus = 0;
        for op in diff.ops() {
            if op.tag() != similar::DiffTag::Equal {
                plus += op.new_range().len();
                minus += op.old_range().len();
            }
        }
        add += plus;
        del += minus;
        if text.len() < 512 * 1024 {
            text.push_str(&format!(
                "{kind} {path} +{plus} -{minus}\n{}\n",
                diff.unified_diff()
            ))
        }
    }
    Changes {
        summary: if n > 0 {
            format!("Edited {n} files · +{add} -{del}")
        } else {
            String::new()
        },
        text,
    }
}
pub async fn git_diff(dir: &Path) -> Result<String> {
    use std::{process::Stdio, time::Duration};
    use tokio::io::AsyncReadExt;
    async fn read(stream: impl tokio::io::AsyncRead + Unpin, limit: u64) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        stream.take(limit + 1).read_to_end(&mut bytes).await?;
        ensure!(
            bytes.len() as u64 <= limit,
            "Git output too large; narrow the diff"
        );
        Ok(bytes)
    }
    let mut child = tokio::process::Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
        ])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (out, err, status) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::try_join!(read(stdout, 1 << 20), read(stderr, 16 << 10), async {
            Ok(child.wait().await?)
        })
    })
    .await
    .map_err(|_| anyhow::anyhow!("Git diff timed out"))??;
    ensure!(status.success(), "{}", String::from_utf8_lossy(&err));
    Ok(String::from_utf8_lossy(&out).into_owned())
}
