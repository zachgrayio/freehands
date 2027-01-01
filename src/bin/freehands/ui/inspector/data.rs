//! Build inspector pages off the window and agent loops. Only use session
//! directories from the catalog. Never open paths supplied by telemetry.
use super::{Link, Page, Row};
use super::{Tab, processes::Node};
use anyhow::Result;
use freehands::session::{Meta, journal};
use serde_json::Value;
use std::sync::Arc;
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

use super::transcript::{context, pretty, short, text};
fn journal_mode(v: &Value) -> freehands::shell::ToolMode {
    v["tool"].as_str().map_or_else(
        || journal::legacy_tool(text(v, "output")),
        |id| id.parse().unwrap_or_default(),
    )
}

fn time(v: &Value) -> String {
    chrono::DateTime::from_timestamp(v["ts"].as_i64().unwrap_or_default(), 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}
pub(super) fn records(dir: &Path, file: &str, mut visit: impl FnMut(Value)) -> Result<()> {
    let path = dir.join(file);
    if !path.try_exists()? {
        return Ok(());
    }
    anyhow::ensure!(path.symlink_metadata()?.is_file(), "Not a regular {file}");
    let reader = BufReader::new(File::open(path)?);
    for line in reader.lines() {
        // Concurrent appends may leave a partial final line until refresh.
        if let Ok(value) = serde_json::from_str(&line?) {
            visit(value);
        }
    }
    Ok(())
}

pub(super) fn session(
    dir: &Path,
    m: &Meta,
    tab: Tab,
    prefix: String,
    language: Option<freehands::shell::ToolMode>,
) -> Result<Page> {
    if tab == Tab::Audit {
        return super::audit::load(dir, &m.cwd);
    }
    if tab == Tab::Context {
        return context(dir, m, prefix);
    }
    let mut page = Page::new(match tab {
        Tab::Notebook => "Code history".into(),
        Tab::Edits => "Edits".into(),
        _ => format!(
            "{} requests · {} input · {} cached · {} output · ${:.4}",
            m.calls, m.input, m.cached, m.output, m.cost
        ),
    });
    let mut turn = 0;
    let mut runtimes = std::collections::HashMap::new();
    let mut timeline = Vec::new();
    records(dir, "journal.jsonl", |v| {
        let role = text(&v, "role");
        let message = text(&v, "text");
        if role == "user" {
            turn += 1;
        }
        match tab {
            Tab::Notebook if role == "tool" => {
                let output = text(&v, "output");
                let last = output.lines().last().unwrap_or_default();
                let tagged = matches!(
                    last,
                    "[new notebook 0]" | "[new notebook 1]" | "[cell 0]" | "[cell 1]"
                );
                let mode = journal_mode(&v);
                if language.is_some_and(|selected| selected != mode) {
                    return;
                }
                let code = text(&v, "command");
                let title = message
                    .split_once(" · exit ")
                    .map_or(message, |(title, _)| title);
                let language = crate::ui::shared::syntax::extension(mode);
                if title.ends_with(" provider help")
                    || !mode.is_notebook()
                    || last.starts_with("[eval ")
                    || last.starts_with("[inspect ")
                {
                    page.rows.push(
                        Row::new(
                            format!("{}  {}", mode.label(), short(title)),
                            format!("{message}\n\n{code}\n\n{output}"),
                        )
                        .code(code, language),
                    );
                    return;
                }
                let (runtime, depth) = runtimes.entry(mode).or_insert((0, 0usize));
                if last.starts_with("[new notebook ") || *runtime == 0 {
                    *runtime += 1;
                    *depth = 0;
                }
                let reset = last.contains("notebook reset, effects may persist");
                let label = if reset {
                    "Reset".into()
                } else if v["exit"].as_i64().unwrap_or_default() != 0 || last.ends_with(" 1]") {
                    "Error".into()
                } else {
                    match code {
                        "stack" => "Stack".into(),
                        "pop" => {
                            let label = format!("Pop [{depth}]");
                            *depth = depth.saturating_sub(1);
                            label
                        }
                        _ => {
                            *depth += 1;
                            format!("[{depth}]")
                        }
                    }
                };
                let result = if tagged {
                    output
                        .trim_end()
                        .strip_suffix(last)
                        .unwrap_or(output)
                        .trim_end()
                } else {
                    output
                };
                page.rows.push(
                    Row::new(
                        format!("R{runtime}  {label}  {}  {}", mode.label(), short(title)),
                        format!("{message}\n\n{code}\n\n{result}"),
                    )
                    .code(code, language),
                );
            }
            Tab::Edits => {
                let (title, body) = match role {
                    "tool" if v["edits"].is_object() => {
                        let edits = &v["edits"];
                        let paths = edits["paths"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .chain(
                                edits["ignored"]
                                    .as_object()
                                    .into_iter()
                                    .flat_map(|v| v.keys().map(String::as_str)),
                            )
                            .collect::<Vec<_>>();
                        (
                            paths.join(", "),
                            format!("{message}\n{}\n\n{}", text(&v, "command"), pretty(edits)),
                        )
                    }
                    "diff" | "inline_diff" | "revised_diff" => {
                        match journal::read_diff(dir, message) {
                            Ok((summary, patch, _)) => {
                                let files = patch
                                    .lines()
                                    .filter_map(|l| l.strip_prefix("+++ b/"))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                (
                                    if files.is_empty() {
                                        short(&summary)
                                    } else {
                                        files
                                    },
                                    format!("{summary}\n\n{patch}"),
                                )
                            }
                            Err(e) => ("Patch unavailable".into(), e.to_string()),
                        }
                    }
                    "rejected" => ("Undo".into(), message.into()),
                    _ => return,
                };
                let mut row = Row::new(format!("T{turn}  {title}"), body);
                if role == "tool" {
                    let cmd = text(&v, "command");
                    row = row.code(cmd, crate::ui::shared::syntax::extension(journal_mode(&v)));
                }
                if turn > 0 {
                    row.link = Link::Turn(turn);
                }
                page.rows.push(row);
            }
            Tab::Trace => {
                let label = format!("{}  {role}  {}", time(&v), short(message));
                let mut row = if role == "tool" {
                    let command = text(&v, "command");
                    let output = text(&v, "output");
                    Row::new(label, format!("{message}\n\n{command}\n\n{output}")).code(
                        command,
                        crate::ui::shared::syntax::extension(journal_mode(&v)),
                    )
                } else {
                    Row::new(label, message.into())
                };
                row.record(&v);
                timeline.push((v["ts"].as_u64(), row));
            }
            _ => (),
        }
    })?;
    if tab == Tab::Trace {
        records(dir, "events.jsonl", |v| {
            let data = &v["data"];
            let kind = text(&v, "kind");
            let mut label = format!("{}  {kind}", time(&v));
            if let Some(sec) = data["duration_s"].as_f64() {
                label.push_str(&format!("  {sec:.2}s"));
            }
            if let Some(tokens) = data["usage"]["total_tokens"].as_u64() {
                label.push_str(&format!("  {tokens} tok"));
            }
            let command = text(data, "command");
            let mut row = Row::new(label, command.into())
                .code(command, super::transcript::language(text(data, "tool")));
            row.record(&v);
            timeline.push((v["ts"].as_u64(), row));
        })?;
        timeline.sort_by_key(|(ts, _)| *ts);
        page.rows.extend(timeline.into_iter().map(|(_, row)| row));
    }
    Ok(page)
}

// Share immutable detail text across ticks. Re-read only histories whose
// file changed; dropping the global page releases the cache.
struct Saved {
    stamp: (u64, Option<std::time::SystemTime>),
    rows: Vec<Arc<Node>>,
}
#[derive(Default)]
pub(super) struct Cache(std::collections::HashMap<String, Saved>);
impl Cache {
    fn rows(&mut self, dir: &Path, id: &str) -> Result<&[Arc<Node>]> {
        let path = dir.join("events.jsonl");
        if !path.try_exists()? {
            self.0.remove(id);
            return Ok(&[]);
        }
        let info = path.symlink_metadata()?;
        let stamp = (info.len(), info.modified().ok());
        if self.0.get(id).is_some_and(|saved| saved.stamp == stamp) {
            return Ok(&self.0[id].rows);
        }
        let mut calls = Vec::new();
        let mut stats = std::collections::HashMap::new();
        records(dir, "events.jsonl", |mut v| {
            if !v.is_object() {
                return;
            }
            let data = v["data"].take();
            match text(&v, "kind") {
                "tool_call" | "notebook_job" => {
                    calls.push((v["ts"].as_u64().unwrap_or_default(), data))
                }
                "resources" => {
                    stats.insert(text(&data, "output_file").to_owned(), data);
                }
                _ => (),
            }
        })?;
        let mut rows = Vec::with_capacity(calls.len());
        for (index, (ts, call)) in calls.iter().enumerate().rev() {
            let sample = stats.get(text(call, "output_file")).unwrap_or(call);
            rows.push(Node::job(id, call, sample, Some((*ts, index))));
        }
        self.0.insert(id.into(), Saved { stamp, rows });
        Ok(&self.0[id].rows)
    }
}
pub(super) fn processes(home: &Path, mut cache: Cache) -> Result<Page> {
    let mut page = Page::new("Processes".into());
    let active = freehands::shell::active_processes();
    let sessions = freehands::session::all(home)?;
    for m in sessions {
        let dir = home.join("sessions").join(&m.id);
        let mut rows: Vec<_> = active
            .iter()
            .filter(|r| {
                Path::new(text(r, "output_file"))
                    .parent()
                    .and_then(Path::parent)
                    .and_then(Path::file_name)
                    .is_some_and(|n| n == m.id.as_str())
            })
            .map(|current| Node::job(&m.id, current, current, None))
            .collect();
        let live = rows.len();
        match cache.rows(&dir, &m.id) {
            Ok(history) => {
                for saved in history {
                    if !rows[..live].iter().any(|job| job.key == saved.key) {
                        rows.push(Arc::clone(saved));
                    }
                }
            }
            Err(e) => rows.push(Node::unavailable(&m.id, &e.to_string())),
        }
        if !rows.is_empty() {
            page.roots
                .push(Node::session(&m.id, &m.title, &m.cwd, rows));
        }
    }
    page.processes = cache;
    Ok(page)
}
