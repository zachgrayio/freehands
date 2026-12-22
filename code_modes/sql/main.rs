//! Persistent DuckDB notebook. Only the bounded preview crosses the worker boundary.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, bail};
use arrow::util::display::{ArrayFormatter, FormatOptions};
use duckdb::Connection;
use freehands_code_mode::{self as wire, Action, Binding, Capabilities, Host, Worker};
use std::{
    fmt::{self, Write as _},
    fs, io,
};

#[cfg(test)]
mod tests;

const CAPABILITIES: Capabilities = Capabilities {
    persistent: true,
    inspect: true,
    bindings: true,
    stack: false,
    pop: false,
    managed_jobs: false,
    diagnostics: false,
};
const MAX_BYTES: usize = 64 * 1024;
const MAX_ROWS: usize = 50;
const MAX_COLUMNS: usize = 64;

// Arrow may format a single field much larger than the whole output budget.
// Write directly into the preview and stop retaining bytes at a UTF-8 boundary.
#[derive(Default)]
struct Preview {
    text: String,
    truncated: bool,
}
impl fmt::Write for Preview {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if !self.truncated {
            let end = text.floor_char_boundary((MAX_BYTES - self.text.len()).min(text.len()));
            self.text.push_str(&text[..end]);
            self.truncated = end < text.len();
        }
        Ok(())
    }
}

struct Database(Connection);
impl Database {
    fn open() -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "SET threads=4; SET memory_limit='512MB'; SET enable_progress_bar=false;
            SET autoinstall_known_extensions=false; SET autoload_known_extensions=false;
            SET lock_configuration=true;",
        )?;
        Ok(Self(db))
    }

    fn preview(&self, code: &str) -> Result<String> {
        // DuckDB parses the batch, executes prior statements, and returns the last.
        let mut stmt = self.0.prepare(code)?;
        let batches = stmt.stream_arrow([])?;
        let schema = batches.get_schema();
        let width = schema.fields().len();
        let mut out = Preview::default();
        for field in schema.fields().iter().take(MAX_COLUMNS) {
            if !out.text.is_empty() {
                out.write_char('\t')?;
            }
            out.write_str(field.name())?;
        }
        out.write_char('\n')?;
        let mut rows = 0;
        let opts = FormatOptions::default().with_null("NULL");
        for batch in batches {
            let batch = batch?;
            // Finish the stream to surface late execution errors even after the preview fills.
            let shown = batch.num_rows().min(MAX_ROWS.saturating_sub(rows));
            rows += batch.num_rows();
            if shown == 0 || out.truncated {
                continue;
            }
            let columns = batch
                .columns()
                .iter()
                .take(MAX_COLUMNS)
                .map(|array| ArrayFormatter::try_new(array.as_ref(), &opts))
                .collect::<Result<Vec<_>, _>>()?;
            'preview: for i in 0..shown {
                for (j, column) in columns.iter().enumerate() {
                    if j > 0 {
                        out.write_char('\t')?;
                    }
                    write!(out, "{}", column.value(i))?;
                    if out.truncated {
                        break 'preview;
                    }
                }
                out.write_char('\n')?;
            }
        }
        if rows > MAX_ROWS || width > MAX_COLUMNS {
            writeln!(out, "[preview truncated: {rows} rows, {width} columns]")?;
        } else if rows == 0 {
            out.write_str("(0 rows)\n")?;
        }
        Ok(bounded(out.text, out.truncated))
    }

    fn catalog(&self) -> Result<Vec<Binding>> {
        let mut stmt = self.0.prepare(
            "SELECT 'Values', left(table_name, 120), table_type || ' · ' || left(table_schema, 120)
             FROM information_schema.tables
             UNION ALL SELECT 'Values', left(name, 120), 'VARIABLE · ' || left(type, 120)
             FROM duckdb_variables()
             UNION ALL SELECT 'Functions', left(function_name, 120), function_type
             FROM duckdb_functions() WHERE NOT internal AND function_type IN ('macro','table_macro')
             ORDER BY 1, 2 LIMIT 100",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn bounded(mut s: String, truncated: bool) -> String {
    if truncated || s.len() > MAX_BYTES {
        s.truncate(s.floor_char_boundary(MAX_BYTES - 32));
        s.push_str("\n[preview truncated]\n");
    }
    s
}

// DuckDB maps COPY ... TO STDOUT and FROM STDIN to Unix standard descriptors.
// Neither may read or write a protocol frame.
#[cfg(unix)]
fn protocol_pipes() -> io::Result<(fs::File, fs::File)> {
    use std::os::fd::AsFd;
    let input = io::stdin().as_fd().try_clone_to_owned()?;
    let output = io::stdout().as_fd().try_clone_to_owned()?;
    rustix::stdio::dup2_stdin(fs::File::open("/dev/null")?)?;
    rustix::stdio::dup2_stdout(fs::File::create("/dev/null")?)?;
    Ok((input.into(), output.into()))
}

fn main() -> Result<()> {
    #[cfg(unix)]
    let (mut input, mut output_pipe) = protocol_pipes()?;
    #[cfg(windows)]
    let (mut input, mut output_pipe) = (io::stdin().lock(), io::stdout().lock());
    let mut buf = Vec::new();
    let mut live = None;
    let mut depth = 0;
    while wire::receive(&mut input, &mut buf)? {
        let reply = match serde_json::from_slice(&buf)? {
            Host::Prompt {
                protocol: wire::VERSION,
            } if live.is_none() => Worker::Prompt {
                protocol: wire::VERSION,
                name: "sql".into(),
                instructions: include_str!("prompt.txt").trim().into(),
                jobs: String::new(),
            },
            Host::Initialize {
                protocol: wire::VERSION,
                ..
            } if live.is_none() => {
                live = Some(Database::open()?);
                Worker::Ready {
                    protocol: wire::VERSION,
                    pid: None,
                    name: "sql".into(),
                    capabilities: CAPABILITIES,
                }
            }
            Host::Execute {
                action: action @ (Action::Eval | Action::Inspect),
                code,
                output,
                ..
            } => {
                let db = live.as_mut().context("Initialize before execution")?;
                // The host launches a disposable worker for each inspection.
                let (status, text) = match db.preview(&code) {
                    Ok(s) => {
                        if action == Action::Eval {
                            depth += 1;
                        }
                        (0, s)
                    }
                    Err(e) => (1, bounded(format!("{e:#}\n"), false)),
                };
                fs::write(output.as_ref(), text)?;
                let bindings = if action == Action::Eval {
                    db.catalog().unwrap_or_default()
                } else {
                    vec![]
                };
                Worker::Completed {
                    status,
                    depth,
                    bindings,
                }
            }
            _ => bail!("Unexpected SQL worker request"),
        };
        wire::send(&mut output_pipe, &reply)?;
    }
    Ok(())
}
