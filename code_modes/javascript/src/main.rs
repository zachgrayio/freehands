//! Standalone V8 notebook worker. Only protocol frames belong on stdout.
mod buffers;
mod cell;
mod history;
mod ops;
mod promises;
mod runtime;
#[cfg(test)]
mod tests;

use anyhow::{Result, bail};
use freehands_code_mode::{self as wire, Action, Capabilities, Host, Worker};
use std::{
    fs::File,
    io::{self, Write},
};

fn main() -> Result<()> {
    let mut buf = Vec::new();
    let mut book = None;
    let mut checking = false;
    while wire::receive(io::stdin().lock(), &mut buf)? {
        let reply = match serde_json::from_slice(&buf)? {
            Host::Prompt {
                protocol: wire::VERSION,
            } if book.is_none() && !checking => {
                return wire::send(
                    io::stdout().lock(),
                    &Worker::Prompt {
                        protocol: wire::VERSION,
                        name: "javascript".into(),
                        instructions: include_str!("../prompt.txt").into(),
                        jobs: include_str!("../jobs.txt").into(),
                    },
                );
            }
            Host::Initialize {
                protocol: wire::VERSION,
                check_only,
            } if book.is_none() && !checking => {
                checking = check_only;
                if !checking {
                    book = Some(runtime::Notebook::new()?);
                }
                Worker::Ready {
                    protocol: wire::VERSION,
                    name: "javascript".into(),
                    pid: None,
                    capabilities: Capabilities::FULL,
                }
            }
            Host::Check { code } if checking || book.is_some() => Worker::Diagnostics {
                errors: runtime::draft(&code).err().into_iter().collect(),
            },
            #[cfg(unix)]
            Host::Drain if book.is_some() => {
                wire::worker::drain_helpers()?;
                Worker::Drained
            }
            Host::Execute {
                action,
                code,
                description,
                output,
                env,
                ..
            } => {
                let Some(live) = &mut book else {
                    bail!("Expected live initialization")
                };
                // An inspection must not share globals even on a reused pipe.
                let mut fresh;
                let book = if action == Action::Inspect {
                    fresh = runtime::Notebook::new()?;
                    &mut fresh
                } else {
                    live
                };
                let mut out = File::create(output.as_ref())?;
                let io = ops::Io {
                    out: out.try_clone()?,
                    written: 0,
                    env: env
                        .into_iter()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect(),
                };
                let result = book.execute(action, &code, &description, io);
                if let Err(e) = &result {
                    writeln!(out, "{e:#}")?;
                    if book.discard && action != Action::Inspect {
                        out.flush()?;
                        return wire::send(
                            io::stdout().lock(),
                            &Worker::Error {
                                message: e.to_string(),
                            },
                        );
                    }
                    if action == Action::Eval {
                        writeln!(
                            out,
                            "Cell failed. New bindings were not saved; side effects may persist."
                        )?;
                    }
                }
                out.flush()?;
                Worker::Completed {
                    writes: freehands_code_mode::worker::take_writes(),
                    launches: wire::worker::take_launches(),
                    table: None,
                    status: i32::from(result.is_err()),
                    depth: book.depth(),
                    // Never re-enter a discarded inspection isolate.
                    bindings: if action == Action::Inspect {
                        Vec::new()
                    } else {
                        book.bindings()?
                    },
                }
            }
            _ => bail!("Unexpected host message"),
        };
        wire::send(io::stdout().lock(), &reply)?;
    }
    Ok(())
}
