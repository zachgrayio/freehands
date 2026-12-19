//! Build inspector pages off the window and agent loops. Only use session
//! directories from the catalog. Never open paths supplied by telemetry.
use super::Tab;
use super::{Link, Page, Row};
use anyhow::Result;
use freehands::session::{Meta, journal};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

use super::transcript::{context, pretty, short, text};
fn time(v: &Value) -> String {
    chrono::DateTime::from_timestamp(v["ts"].as_i64().unwrap_or_default(), 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}
fn records(dir: &Path, file: &str, mut visit: impl FnMut(Value)) -> Result<()> {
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

pub(super) fn session(dir: &Path, m: &Meta, tab: Tab, prefix: String) -> Result<Page> {
    if tab == Tab::Context {
        return context(dir, m, prefix);
    }
    let mut page = Page::new(match tab {
        Tab::Notebook => "OCaml history".into(),
        Tab::Edits => "Edits".into(),
        _ => format!(
            "{} requests · {} input · {} cached · {} output · ${:.4}",
            m.calls, m.input, m.cached, m.output, m.cost
        ),
    });
    let mut turn = 0;
    let mut runtime = 0;
    let mut depth = 0usize;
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
                if v["tool"] != "ocaml" && !(v["tool"].is_null() && tagged) {
                    return;
                }
                if last.starts_with("[new notebook ") || runtime == 0 {
                    runtime += 1;
                    depth = 0;
                }
                let code = text(&v, "command");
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
                            depth = depth.saturating_sub(1);
                            label
                        }
                        _ => {
                            depth += 1;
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
                let title = message
                    .split_once(" · exit ")
                    .map_or(message, |(title, _)| title);
                page.rows.push(
                    Row::new(
                        format!("R{runtime}  {label}  {}", short(title)),
                        format!("{message}\n\n{code}\n\n{result}"),
                    )
                    .code(code, "ml"),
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
                    row = row.code(cmd, super::transcript::language(text(&v, "tool"), cmd));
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
                        super::transcript::language(text(&v, "tool"), command),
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
            let mut row = Row::new(label, command.into()).code(
                command,
                super::transcript::language(text(data, "tool"), command),
            );
            row.record(&v);
            timeline.push((v["ts"].as_u64(), row));
        })?;
        timeline.sort_by_key(|(ts, _)| *ts);
        page.rows.extend(timeline.into_iter().map(|(_, row)| row));
    }
    Ok(page)
}

fn percent(v: &Value) -> String {
    v.as_f64()
        .map_or_else(|| "—".into(), |n| format!("{n:.2}%"))
}
fn job(rows: &mut Vec<Row>, id: &str, call: &Value, stats: &Value, live: bool) {
    let status = if live {
        "● running".into()
    } else {
        format!("exit {}", call["exit_code"])
    };
    let command = text(call, "command");
    let duration = call["duration_s"].as_f64().unwrap_or_default();
    let meter = format!(
        "CPU {}   RAM {}",
        percent(&stats["cpu"]),
        percent(&stats["ram"])
    );
    let mut detail = format!(
        "{status}   {duration:.2}s\n{meter} of system · {}\n\n{command}",
        if live { "latest sample" } else { "last sample" }
    );
    if let Some(members) = stats["members"].as_array() {
        for member in members {
            let name = text(member, "image");
            let pid = &member["pid"];
            let state = if live && member["running"] == true {
                "active"
            } else {
                "last seen"
            };
            detail.push_str(&format!("\n\n  └ {name}  ·  PID {pid}  ·  {state}\n     {:.2}s   {} of one core (avg)   {:.1} MiB",member["duration_s"].as_f64().unwrap_or_default(),percent(&member["cpu"]),member["bytes"].as_f64().unwrap_or_default()/1048576.));
        }
    }
    let mut row = Row::new(
        format!("  └ {status}  {duration:.1}s  {}", short(command)),
        detail,
    )
    .code(
        command,
        super::transcript::language(text(call, "tool"), command),
    );
    row.key = format!("{id}/{}", text(call, "output_file"));
    if text(call, "output_file").is_empty() {
        row.key.push_str(&row.label);
    }
    row.live = live;
    row.link = Link::Session(id.into());
    rows.push(row);
}

// Share immutable detail text across ticks. Re-read only histories whose
// file changed; dropping the global page releases the cache.
struct Saved {
    stamp: (u64, Option<std::time::SystemTime>),
    rows: Vec<Row>,
}
#[derive(Default, Clone)]
pub(super) struct Cache(std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Saved>>>);
impl Cache {
    fn rows(&self, dir: &Path, id: &str) -> Result<Vec<Row>> {
        let path = dir.join("events.jsonl");
        if !path.try_exists()? {
            return Ok(Vec::new());
        }
        let info = path.symlink_metadata()?;
        let stamp = (info.len(), info.modified().ok());
        let mut cache = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Cannot access process history cache"))?;
        if let Some(saved) = cache.get(id)
            && saved.stamp == stamp
        {
            return Ok(saved.rows.clone());
        }
        let mut calls = Vec::new();
        let mut stats = std::collections::HashMap::new();
        records(dir, "events.jsonl", |mut v| {
            if !v.is_object() {
                return;
            }
            let data = v["data"].take();
            match text(&v, "kind") {
                "tool_call" => calls.push(data),
                "resources" => {
                    stats.insert(text(&data, "output_file").to_owned(), data);
                }
                _ => (),
            }
        })?;
        let mut rows = Vec::with_capacity(calls.len());
        for call in calls.iter().rev() {
            let sample = stats.get(text(call, "output_file")).unwrap_or(&Value::Null);
            job(&mut rows, id, call, sample, false);
        }
        cache.insert(
            id.into(),
            Saved {
                stamp,
                rows: rows.clone(),
            },
        );
        Ok(rows)
    }
}
pub(super) fn processes(home: &Path, cache: &Cache) -> Result<Page> {
    let mut page = Page::new("Processes".into());
    let active = freehands::shell::active_processes();
    let mut sessions = freehands::session::all(home)?;
    let running = |id: &str| {
        let id = id.to_owned();
        active.iter().filter(move |r| {
            Path::new(text(r, "output_file"))
                .parent()
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .is_some_and(|n| n == id.as_str())
        })
    };
    sessions.sort_by_key(|m| running(&m.id).next().is_none());
    for m in sessions {
        let dir = home.join("sessions").join(&m.id);
        let mut rows = vec![];
        for current in running(&m.id) {
            job(&mut rows, &m.id, current, current, true);
        }
        match cache.rows(&dir, &m.id) {
            Ok(history) => rows.extend(history),
            Err(e) => rows.push(Row::new("  History unavailable", e.to_string())),
        }
        if rows.is_empty() {
            continue;
        }
        let mut row = Row::new(
            format!("{}  {}", &m.id[..8], m.title),
            format!(
                "{}\n{}\n{}\n\n{} commands",
                m.title,
                m.cwd.display(),
                m.id,
                rows.len()
            ),
        );
        row.key = m.id.clone();
        row.link = Link::Session(m.id);
        page.rows.push(row);
        page.rows.extend(rows);
    }
    Ok(page)
}
