//! Code-mode v1. One request at a time per worker. See docs/code-mode-protocol.md.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

#[cfg(feature = "worker")]
pub mod worker;

pub const VERSION: u32 = 1;
pub const HOST_LIMIT: usize = 16 * 1024 * 1024;
pub const WORKER_LIMIT: usize = 2_000_000;
pub const TABLE_CELLS: usize = 500_000;
pub const PAGE_ROWS: usize = 6;
pub const TABLE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Capabilities {
    pub persistent: bool,
    pub inspect: bool,
    pub stack: bool,
    pub pop: bool,
    pub bindings: bool,
    pub managed_jobs: bool,
    pub diagnostics: bool,
}
impl Capabilities {
    pub fn supports(self, action: Action) -> bool {
        match action {
            Action::Eval => true,
            Action::Inspect => self.inspect,
            Action::Stack => self.stack,
            Action::Pop => self.pop,
        }
    }

    pub const FULL: Self = Self {
        persistent: true,
        inspect: true,
        stack: true,
        pop: true,
        bindings: true,
        managed_jobs: true,
        diagnostics: true,
    };
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, schemars::JsonSchema)]
#[schemars(inline)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Eval,
    Inspect,
    Stack,
    Pop,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Host<'a> {
    Prompt {
        protocol: u32,
    },
    Initialize {
        protocol: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        check_only: bool,
    },
    Check {
        #[serde(borrow)]
        code: std::borrow::Cow<'a, str>,
    },
    Execute {
        action: Action,
        #[serde(borrow)]
        code: std::borrow::Cow<'a, str>,
        description: std::borrow::Cow<'a, str>,
        output: std::borrow::Cow<'a, str>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        table_path: Option<std::borrow::Cow<'a, str>>,
        env: Vec<(std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>)>,
    },
    Drain,
    JobResult {
        result: Reply,
    },
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    pub start: usize,
    pub end: usize,
    pub message: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Editor {
    pub extension: String,
    pub keywords: String,
    pub example: String,
}

pub type Binding = (String, String, String);

/// Optional live worksheet result. The output file remains the text transcript.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct TablePreview {
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub numeric: Vec<bool>,
    /// Maximum display width of each column across all browsable rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub widths: Vec<usize>,
    pub rows: Vec<Vec<Option<String>>>,
    #[serde(default)]
    pub cached_rows: usize,
    pub total_rows: usize,
    pub total_columns: usize,
}

impl TablePreview {
    pub fn is_valid(&self) -> bool {
        let width = self.columns.len();
        (1..=64).contains(&width)
            && width <= self.total_columns
            && self.cached_rows <= self.total_rows
            && self.cached_rows.saturating_mul(width) <= TABLE_CELLS
            && (self.widths.is_empty() || self.widths.len() == width)
            && (self.numeric.is_empty() || self.numeric.len() == width)
            && self.rows.len() <= self.total_rows.min(50)
            && self.rows.iter().all(|row| row.len() == width)
            && self
                .columns
                .iter()
                .chain(self.rows.iter().flatten().flatten())
                .map(String::len)
                .sum::<usize>()
                <= 65536
    }
}

/// Optional, display-only reports of direct child launches that may have
/// already exited by the first resource sample. Never use these IDs for control.
#[derive(Serialize, Deserialize)]
#[non_exhaustive]
pub struct Launch {
    pub pid: u32,
    pub program: String,
    pub command: String,
}

/// Optional, display-only helper reports. Never use these paths for I/O.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct WriteLog {
    pub paths: Vec<String>,
    /// Per-path final-write hints for live previews only. Absent on older workers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fingerprints: Vec<String>,
    pub truncated: bool,
}

impl WriteLog {
    /// FNV-1a over the exact helper bytes. A cheap stale-output check, not an
    /// authentication mechanism. Use strings to avoid JSON number rounding.
    pub fn fingerprint(bytes: &[u8]) -> String {
        if bytes.len() > 256 << 10 {
            return String::new();
        }
        bytes
            .iter()
            .fold(0xcbf29ce484222325_u64, |hash, b| {
                (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3)
            })
            .to_string()
    }

    pub fn empty(&self) -> bool {
        !self.truncated && self.paths.is_empty()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Worker {
    Prompt {
        protocol: u32,
        name: String,
        instructions: String,
        #[serde(default)]
        jobs: String,
    },
    Ready {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
        protocol: u32,
        name: String,
        capabilities: Capabilities,
    },
    Diagnostics {
        errors: Vec<Diagnostic>,
    },
    Completed {
        #[serde(default, skip_serializing_if = "WriteLog::empty")]
        writes: WriteLog,
        status: i32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        launches: Vec<Launch>,
        #[serde(default)]
        depth: usize,
        #[serde(default)]
        bindings: Vec<Binding>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        table: Option<TablePreview>,
    },
    Job {
        request: Request,
    },
    Drained,
    Error {
        message: String,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Request {
    Spawn {
        program: String,
        args: Vec<String>,
        timeout_s: u64,
    },
    Poll {
        id: u64,
    },
    Await {
        id: u64,
    },
    Cancel {
        id: u64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reply {
    Spawned(u64),
    Finished(bool),
    Collected { code: i32, output: String },
    Cancelled,
    Error { error: String },
}

pub fn encode(message: &impl Serialize, limit: usize) -> Result<Vec<u8>> {
    let mut frame = vec![0; 4];
    serde_json::to_writer(&mut frame, message)?;
    let size = frame.len() - 4;
    ensure!(size <= limit, "Code mode frame exceeds {limit} bytes");
    frame[..4].copy_from_slice(&u32::try_from(size)?.to_be_bytes());
    Ok(frame)
}

pub fn send(mut output: impl Write, message: &Worker) -> Result<()> {
    output.write_all(&encode(message, WORKER_LIMIT)?)?;
    output.flush()?;
    Ok(())
}

/// EOF between requests is normal shutdown. Partial frames are errors.
pub fn receive(mut input: impl Read, buf: &mut Vec<u8>) -> Result<bool> {
    let mut size = [0; 4];
    loop {
        match input.read(&mut size[..1]) {
            Ok(0) => return Ok(false),
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    input.read_exact(&mut size[1..])?;
    let size = u32::from_be_bytes(size) as usize;
    ensure!(size <= HOST_LIMIT, "Oversized host frame");
    buf.resize(size, 0);
    input.read_exact(buf)?;
    Ok(true)
}

#[test]
fn interrupted_header_is_not_eof() -> Result<()> {
    struct Interrupted<'a>(Option<&'a [u8]>);
    impl Read for Interrupted<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if let Some(bytes) = &mut self.0 {
                return bytes.read(buf);
            }
            self.0 = Some(b"\0\0\0\x02{}");
            Err(std::io::ErrorKind::Interrupted.into())
        }
    }
    let mut input = Interrupted(None);
    let mut buf = Vec::new();
    assert!(receive(&mut input, &mut buf)?);
    assert_eq!(buf, b"{}");
    assert!(!receive(&mut input, &mut buf)?);
    assert!(receive(&b"\0"[..], &mut buf).is_err());
    Ok(())
}

// Parse complete blocks, not individual deltas: an escape can span frames.
pub fn clean(raw: &str) -> String {
    struct Plain(String);
    impl vte::Perform for Plain {
        fn print(&mut self, ch: char) {
            if !ch.is_control() {
                self.0.push(ch)
            }
        }
        fn execute(&mut self, byte: u8) {
            if matches!(byte, 10 | 9) {
                self.0.push(byte as char)
            }
        }
    }
    let mut text = Plain(String::with_capacity(raw.len()));
    vte::Parser::new().advance(&mut text, raw.as_bytes());
    text.0
}
