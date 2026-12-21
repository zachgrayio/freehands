//! Code-mode v1. One request at a time per worker. See docs/code_modes.md.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub const VERSION: u32 = 1;
pub const HOST_LIMIT: usize = 16 * 1024 * 1024;
pub const WORKER_LIMIT: usize = 2_000_000;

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
    pub classify: bool,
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
        classify: false,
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
    Classify {
        commands: Vec<String>,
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
        protocol: u32,
        name: String,
        capabilities: Capabilities,
    },
    Classified {
        reads: Vec<bool>,
    },
    Diagnostics {
        errors: Vec<Diagnostic>,
    },
    Completed {
        status: i32,
        #[serde(default)]
        depth: usize,
        #[serde(default)]
        bindings: Vec<Binding>,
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
    if input.read(&mut size[..1])? == 0 {
        return Ok(false);
    }
    input.read_exact(&mut size[1..])?;
    let size = u32::from_be_bytes(size) as usize;
    ensure!(size <= HOST_LIMIT, "Oversized host frame");
    buf.resize(size, 0);
    input.read_exact(buf)?;
    Ok(true)
}
