//! Local session management. Neither credentials nor a model request are needed.
use crate::ui::clean;
use anyhow::{Result, ensure};
use freehands::session::{
    self, Meta,
    journal::{self, Role},
};
use std::{
    fmt::Write as _,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Option<Action>,
    /// Include sessions from every folder.
    #[arg(long, global = true)]
    all: bool,
    /// Maximum sessions to list.
    #[arg(long, global = true, default_value_t = 30)]
    limit: usize,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Show recent conversations (default).
    List,
    /// Export a session by ID or unique prefix. Defaults to Markdown on stdout.
    Export {
        id: String,
        /// Write a self-contained web page (also selected by .html or .htm).
        #[arg(long)]
        html: bool,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Rename a closed session by ID or unique prefix.
    Rename { id: String, title: String },
    /// Permanently delete a session by ID or unique prefix.
    Rm {
        id: String,
        /// Skip confirmation.
        #[arg(short, long)]
        yes: bool,
    },
}

pub fn single(text: &str) -> String {
    clean(text).replace(['\n', '\t'], " ")
}

pub fn title(m: &Meta) -> String {
    let title = single(&m.title);
    if title.trim().is_empty() {
        "(untitled)".into()
    } else {
        title
    }
}

pub fn date(m: &Meta) -> String {
    chrono::DateTime::from_timestamp_millis(m.updated as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "unknown date".into())
}

pub fn resume(home: &Path, prefix: &str) -> Result<session::Session> {
    let m = session::resolve(home, prefix)?;
    ensure!(
        m.cwd.is_absolute() && m.cwd.is_dir(),
        "Session folder unavailable: {}",
        single(&m.cwd.to_string_lossy())
    );
    session::Session::open(home, &m.cwd, m.mode, m.model, m.effort, Some(&m.id))
}

pub fn siblings(cwd: &Path) -> std::collections::BTreeMap<PathBuf, String> {
    let mut branches = freehands::workspace::worktree::Layout::discover(cwd)
        .and_then(|l| l.branches())
        .unwrap_or_default();
    branches.remove(cwd);
    branches
}

pub fn run(home: &Path, cwd: &Path, args: Args) -> Result<()> {
    let mut out = io::stdout().lock();
    match args.action.unwrap_or(Action::List) {
        Action::List => {
            let siblings = siblings(cwd);
            let rows = if args.all {
                session::browse(home, None)?
            } else {
                session::browse_paths(
                    home,
                    std::iter::once(cwd).chain(siblings.keys().map(PathBuf::as_path)),
                )?
            };
            if rows.is_empty() {
                writeln!(
                    out,
                    "{}",
                    if args.all {
                        "No sessions yet."
                    } else {
                        "No sessions here yet."
                    }
                )?;
            }
            for m in rows.iter().take(args.limit) {
                write!(
                    out,
                    "{}  {}  {:>4} calls  {:>6.2}M in  {:.60}",
                    m.id,
                    date(m),
                    m.calls,
                    m.input as f64 / 1e6,
                    siblings
                        .get(&m.cwd)
                        .filter(|b| **b != m.title)
                        .map_or_else(|| title(m), |b| format!("[{b}] {}", title(m)))
                )?;
                if args.all {
                    write!(out, "  {}", single(&m.cwd.to_string_lossy()))?;
                }
                writeln!(out)?;
            }
        }
        Action::Rename { id, title } => {
            let m = session::resolve(home, &id)?;
            session::rename(home, &m.id, &title)?;
            writeln!(out, "Renamed {}: {}", m.id, single(title.trim()))?;
        }
        Action::Rm { id, yes } => {
            let m = session::resolve(home, &id)?;
            if !yes {
                write!(
                    out,
                    "Permanently delete session {} ({:.60}) in {}? [y/N] ",
                    m.id,
                    title(&m),
                    single(&m.cwd.to_string_lossy())
                )?;
                out.flush()?;
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                ensure!(answer.trim().eq_ignore_ascii_case("y"), "Not deleted");
            }
            session::remove(home, &m.id)?;
            writeln!(out, "Deleted {}", m.id)?;
        }
        Action::Export { id, html, output } => {
            let m = session::resolve(home, &id)?;
            let dir = home.join("sessions").join(&m.id);
            if let Some(path) = output {
                save(&dir, &m, &path, html)?;
                writeln!(out, "Exported to {}", single(&path.to_string_lossy()))?;
            } else {
                out.write_all(export(&dir, &m, html)?.as_bytes())?;
            }
        }
    }
    Ok(())
}

pub fn save(dir: &Path, m: &Meta, path: &Path, html: bool) -> Result<()> {
    let html = html
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    let text = export(dir, m, html)?;
    std::fs::write(path, text)?;
    Ok(())
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// Use the same append-only history as resume, not the editable model transcript.
fn export(dir: &Path, m: &Meta, html: bool) -> Result<String> {
    let mut out = String::new();
    let name = title(m);
    let info = format!(
        "Freehands session {} · {} · {} · {} calls",
        m.id,
        single(&m.cwd.to_string_lossy()),
        single(&m.model),
        m.calls
    );
    if html {
        writeln!(
            out,
            r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{0}</title><style>body{{font:16px/1.55 system-ui;max-width:60rem;margin:auto;padding:2rem;color:#e2e8f0;background:#14161a;overflow-wrap:anywhere}}h2,summary{{color:#7dd3fc}}article,pre{{white-space:pre-wrap}}pre{{background:#1f2430;padding:1em}}details{{margin:1em 0}}summary{{cursor:pointer}}</style>
<h1>{0}</h1><p>{1}</p>"#,
            escape(&name),
            escape(&info)
        )?;
    } else {
        writeln!(out, "# {name}\n\n{info}\n")?;
    }
    let mut section = |label: &str, text: &str, code: &str| {
        let body = clean(text);
        if html {
            let (label, body) = (escape(label), escape(&body));
            if code.is_empty() {
                let _ = writeln!(out, "<h2>{label}</h2><article>{body}</article>");
            } else {
                let _ = writeln!(
                    out,
                    "<details><summary>{label}</summary><pre>{body}</pre></details>"
                );
            }
        } else if code.is_empty() {
            let _ = writeln!(out, "## {label}\n\n{body}\n");
        } else {
            let longest = body
                .lines()
                .map(|l| l.trim_start().bytes().take_while(|b| *b == b'`').count())
                .max()
                .unwrap_or(0);
            let fence = "`".repeat(3.max(longest + 1));
            let _ = writeln!(out, "## {label}\n\n{fence}{code}\n{body}\n{fence}\n");
        }
    };
    journal::replay(
        dir,
        &CancellationToken::new(),
        |role, text, command, output| match role {
            Role::User => section("You", text, ""),
            Role::Assistant => section("Model", text, ""),
            Role::Tool => {
                let label = single(text);
                section(&label, &format!("$ {command}\n{output}"), "console");
            }
            Role::Other(role) => match role.as_str() {
                "diff" | "inline_diff" | "peer_diff" | "revised_diff" => {
                    match journal::read_diff(dir, text) {
                        Ok((summary, patch, _)) => {
                            let label = if role == "revised_diff" {
                                "Changes after undo".into()
                            } else {
                                single(&summary)
                            };
                            section(&label, &patch, "diff");
                        }
                        Err(_) => section("Changes", "Saved diff unavailable", ""),
                    }
                }
                "rejected" => section("Undo", "File changes rejected", ""),
                _ => section(&single(&role), text, ""),
            },
            _ => (),
        },
    )?;
    if html {
        out.push_str("</html>\n");
    }
    Ok(out)
}
