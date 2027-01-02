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
use unicode_width::UnicodeWidthStr;

#[cfg(test)]
mod tests;

const CAPABILITIES: Capabilities = Capabilities {
    persistent: true,
    inspect: true,
    bindings: true,
    stack: false,
    pop: false,
    managed_jobs: false,
    diagnostics: true,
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

struct Database {
    connection: Connection,
    last_catalog: Vec<Binding>,
    catalog_dirty: std::cell::Cell<bool>,
}
impl Database {
    fn open(check_only: bool) -> Result<Self> {
        // DuckDB sizes its async pool independently of the compute thread limit.
        let threads = if check_only { 1 } else { 4 };
        // Never spill into DuckDB's default workspace-relative .tmp, even on kill.
        let config = duckdb::Config::default()
            .threads(threads)?
            .with("async_threads", threads.to_string())?
            .max_memory("512MB")?
            .with("temp_directory", "")?;
        let connection = Connection::open_in_memory_with_flags(config)?;
        connection.execute_batch(
            "SET enable_progress_bar=false;
            SET autoinstall_known_extensions=false; SET autoload_known_extensions=false;
            SET lock_configuration=true;",
        )?;
        Ok(Self {
            connection,
            last_catalog: Vec::new(),
            catalog_dirty: std::cell::Cell::new(false),
        })
    }

    #[cfg(test)]
    fn preview(&self, code: &str) -> Result<String> {
        self.query(code, false).map(|(text, _)| text)
    }

    #[cfg(test)]
    fn query(&self, code: &str, live: bool) -> Result<(String, Option<wire::TablePreview>)> {
        self.run(code, live, None)
    }

    // Stock duckdb-rs runs earlier statements itself and exposes only the last one.
    #[cfg(not(duckdb_batch))]
    fn run(
        &self,
        code: &str,
        live: bool,
        cache: Option<&str>,
    ) -> Result<(String, Option<wire::TablePreview>)> {
        self.catalog_dirty.set(true);
        let mut stmt = self.connection.prepare(code)?;
        Self::render(stmt.stream_arrow([])?, live, cache)
    }

    #[cfg(duckdb_batch)]
    fn run(
        &self,
        code: &str,
        live: bool,
        cache: Option<&str>,
    ) -> Result<(String, Option<wire::TablePreview>)> {
        let statements = self.connection.prepare_batch(code)?;
        let count = statements.len();
        let mut earlier = Preview::default();
        let mut last = None;
        let mut table = None;
        for (index, statement) in statements.enumerate() {
            let n = index + 1;
            let context = || format!("statement {n}");
            let mut stmt = statement.with_context(context)?;
            // Earlier statements can commit even if a later one fails. Only
            // SELECT leaves notebook bindings unchanged; RETURNING isn't SELECT.
            if !stmt.is_select() {
                self.catalog_dirty.set(true);
            }
            let batches = stmt.stream_arrow([]).with_context(context)?;
            // Keep a final acknowledgement only if there were no result sets.
            if !batches.is_query_result() && (n < count || last.is_some()) {
                for batch in batches {
                    batch.with_context(context)?;
                }
                continue;
            }
            if let Some((prev, text)) = last.take() {
                write!(earlier, "[statement {prev}]\n{text}")?;
            }
            let (text, grid) = Self::render(batches, live, cache).with_context(context)?;
            last = Some((n, text));
            table = grid;
        }
        let (n, text) = last.context("empty SQL batch")?;
        if earlier.text.is_empty() {
            return Ok((text, table));
        }
        // Reserve room for the final result even if an earlier query filled the preview.
        let label = format!("[statement {n}]\n");
        let limit = (MAX_BYTES / 2).max(MAX_BYTES.saturating_sub(label.len() + text.len()));
        let mut combined = bounded(earlier.text, earlier.truncated, limit);
        combined.push_str(&label);
        combined.push_str(&text);
        Ok((bounded(combined, false, MAX_BYTES), table))
    }

    fn render(
        batches: duckdb::ArrowStream<'_>,
        live: bool,
        cache: Option<&str>,
    ) -> Result<(String, Option<wire::TablePreview>)> {
        let schema = batches.get_schema();
        let width = schema.fields().len();
        let mut out = Preview::default();
        let mut table = (live && width != 0).then(|| wire::TablePreview {
            total_columns: width,
            ..Default::default()
        });
        for (index, field) in schema.fields().iter().take(MAX_COLUMNS).enumerate() {
            if index != 0 {
                out.write_char('\t')?;
            }
            out.write_str(field.name())?;
            if out.truncated {
                table = None;
                break;
            }
            if let Some(grid) = &mut table {
                grid.columns.push(field.name().clone());
                grid.widths.push(0);
                grid.numeric.push(field.data_type().is_numeric());
            }
        }
        if width != 0 {
            out.write_char('\n')?;
        }
        // A private, bounded sidecar belongs to the live cell, not to the transcript.
        let mut cache = cache
            .filter(|_| table.is_some())
            .and_then(|path| {
                fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(path)
                    .ok()
            })
            .map(io::BufWriter::new);
        let mut record = Vec::new();
        let mut bytes = 0;
        let mut cached = 0;
        let mut rows = 0;
        let opts = FormatOptions::default().with_null("NULL");
        for batch in batches {
            let batch = batch?;
            // Finish the stream to surface late execution errors even after the preview fills.
            let shown = batch.num_rows().min(MAX_ROWS.saturating_sub(rows));
            rows += batch.num_rows();
            if (shown == 0 || out.truncated) && cache.is_none() {
                continue;
            }
            let columns = batch
                .columns()
                .iter()
                .take(MAX_COLUMNS)
                .map(|array| ArrayFormatter::try_new(array.as_ref(), &opts))
                .collect::<Result<Vec<_>, _>>()?;
            // NullArray and dictionary arrays may have no physical validity bitmap.
            let nulls: Vec<_> = batch
                .columns()
                .iter()
                .take(columns.len())
                .map(|a| a.logical_nulls())
                .collect();
            let mut field = Preview::default();
            for i in 0..batch.num_rows() {
                let display = i < shown && !out.truncated;
                if !display && cache.is_none() {
                    break;
                }
                let mut row = Vec::with_capacity(columns.len());
                for (j, column) in columns.iter().enumerate() {
                    field.text.clear();
                    field.truncated = false;
                    write!(field, "{}", column.value(i))?;
                    if display {
                        if j > 0 {
                            out.write_char('\t')?;
                        }
                        out.write_str(&field.text)?;
                        out.truncated |= field.truncated;
                    }
                    if field.truncated {
                        if let Some(mut writer) = cache.take()
                            && io::Write::flush(&mut writer).is_err()
                        {
                            cached = 0;
                        }
                        break;
                    }
                    if table.is_some() {
                        row.push(
                            (!nulls[j].as_ref().is_some_and(|mask| mask.is_null(i)))
                                .then(|| field.text.clone()),
                        );
                    }
                }
                if let Some(writer) = &mut cache {
                    record.clear();
                    serde_json::to_writer(&mut record, &row)?;
                    record.push(b'\n');
                    if bytes + record.len() > wire::TABLE_BYTES
                        || (cached + 1) * columns.len() > wire::TABLE_CELLS
                    {
                        if io::Write::flush(writer).is_err() {
                            cached = 0;
                        }
                        cache = None;
                    } else if io::Write::write_all(writer, &record).is_ok() {
                        bytes += record.len();
                        cached += 1;
                    } else {
                        cached = 0;
                        cache = None;
                    }
                }
                // Measure each retained value once, not on every worksheet repaint.
                if let Some(grid) = &mut table
                    && (cache.is_some() || (display && !out.truncated))
                {
                    for (max_width, value) in grid.widths.iter_mut().zip(&row) {
                        let text = value.as_deref().unwrap_or("NULL");
                        let width = if text.chars().any(char::is_control) {
                            wire::clean(text)
                                .replace('\t', "⇥")
                                .replace('\n', "↵")
                                .width()
                        } else {
                            text.width()
                        };
                        *max_width = (*max_width).max(width);
                    }
                }
                if display && !out.truncated {
                    if let Some(grid) = &mut table {
                        grid.rows.push(row);
                    }
                    out.write_char('\n')?;
                }
            }
        }
        if let Some(mut writer) = cache
            && io::Write::flush(&mut writer).is_err()
        {
            cached = 0;
        }
        if rows > MAX_ROWS || width > MAX_COLUMNS {
            writeln!(out, "[preview truncated: {rows} rows, {width} columns]")?;
        } else if rows == 0 {
            out.write_str("(0 rows)\n")?;
        }
        if let Some(grid) = &mut table {
            grid.total_rows = rows;
            grid.cached_rows = cached;
            // Preserve the text prefix if even the first row exceeded the budget.
            if rows > 0 && grid.rows.is_empty() && cached == 0 {
                table = None;
            }
        }
        Ok((bounded(out.text, out.truncated, MAX_BYTES), table))
    }

    fn diagnostics(&self, code: &str) -> Result<Vec<wire::Diagnostic>> {
        // Never prepare the draft: duckdb-rs executes preceding statements in a batch.
        // This fixed query only parses its parameter. Serialization itself is SELECT-only.
        let json: String =
            self.connection
                .query_row("SELECT json_serialize_sql(?)::VARCHAR", [code], |row| {
                    row.get(0)
                })?;
        let result: serde_json::Value = serde_json::from_str(&json)?;
        if result["error_type"] != "parser" {
            return Ok(Vec::new());
        }
        let [offset, length] = result["location"]
            .as_str()
            .and_then(|pair| serde_json::from_str::<[usize; 2]>(pair).ok())
            .unwrap_or([code.len(), 0]);
        let start = code.floor_char_boundary(offset.min(code.len()));
        let end = code.ceil_char_boundary(start.saturating_add(length.max(1)).min(code.len()));
        let message = result["error_message"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("SQL syntax error");
        Ok(vec![wire::Diagnostic {
            start,
            end,
            message: message[..message.floor_char_boundary(4096)].into(),
        }])
    }

    // An aborted transaction can reject the metadata query itself. Distinguish
    // that from a successful empty catalog (e.g. DROP of the last table).
    fn bindings(&mut self) -> Vec<Binding> {
        if self.catalog_dirty.get()
            && let Ok(snapshot) = self.catalog()
        {
            self.last_catalog = snapshot;
            self.catalog_dirty.set(false);
        }
        self.last_catalog.clone()
    }

    fn catalog(&self) -> Result<Vec<Binding>> {
        let mut stmt = self.connection.prepare(
            "SELECT 'Values', left(t.table_name, 120), left(t.table_type || ' · ' || t.table_catalog || '.' || t.table_schema ||
                coalesce(' · ' || c.fields, ''), 300)
             FROM information_schema.tables t LEFT JOIN (
                SELECT table_catalog, table_schema, table_name,
                    string_agg(left(column_name, 60) || ' ' || left(data_type, 40), ', ' ORDER BY ordinal_position) AS fields
                FROM information_schema.columns WHERE ordinal_position <= 6
                GROUP BY table_catalog, table_schema, table_name
             ) c USING (table_catalog, table_schema, table_name)
             UNION ALL SELECT 'Values', left(name, 120), left(type || ' = ' || coalesce(value, 'NULL'), 300)
             FROM duckdb_variables()
             UNION ALL SELECT 'Functions', left(function_name, 120), function_type
             FROM duckdb_functions() WHERE NOT internal AND function_type IN ('macro','table_macro')
             ORDER BY 1 DESC, 2 LIMIT 100",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn bounded(mut s: String, truncated: bool, limit: usize) -> String {
    const MARKER: &str = "\n[preview truncated]\n";
    if truncated || s.len() > limit {
        s.truncate(s.floor_char_boundary(limit - MARKER.len()));
        s.push_str(MARKER);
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
                instructions: include_str!("prompt.txt").trim().replace("{results}", if cfg!(duckdb_batch) {
                    "Batch related queries with semicolons. Each result is previewed (50 rows each, 64 KiB per cell)."
                } else {
                    "Only the last statement's result is previewed (50 rows, 64 KiB)."
                }),
                jobs: String::new(),
            },
            Host::Initialize {
                protocol: wire::VERSION,
                check_only,
            } if live.is_none() => {
                live = Some(Database::open(check_only)?);
                Worker::Ready {
                    protocol: wire::VERSION,
                    pid: None,
                    name: "sql".into(),
                    capabilities: CAPABILITIES,
                }
            }
            Host::Check { code } => Worker::Diagnostics {
                errors: live
                    .as_ref()
                    .context("Initialize before check")?
                    .diagnostics(&code)?,
            },
            Host::Execute {
                action: action @ (Action::Eval | Action::Inspect),
                code,
                output,
                table_path,
                ..
            } => {
                let db = live.as_mut().context("Initialize before execution")?;
                // The host launches a disposable worker for each inspection.
                let (status, text, table) =
                    match db.run(&code, action == Action::Eval, table_path.as_deref()) {
                        Ok((s, table)) => {
                            if action == Action::Eval {
                                depth += 1;
                            }
                            (0, s, table)
                        }
                        Err(e) => (1, bounded(format!("{e:#}\n"), false, MAX_BYTES), None),
                    };
                fs::write(output.as_ref(), text)?;
                let bindings = if action == Action::Eval {
                    db.bindings()
                } else {
                    vec![]
                };
                Worker::Completed {
                    writes: Default::default(),
                    launches: Vec::new(),
                    status,
                    depth,
                    bindings,
                    table,
                }
            }
            _ => bail!("Unexpected SQL worker request"),
        };
        wire::send(&mut output_pipe, &reply)?;
    }
    Ok(())
}
