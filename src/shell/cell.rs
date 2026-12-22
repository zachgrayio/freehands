//! Shared model-facing request schema for all code modes.
use super::Args;
use anyhow::{Result, ensure};
use schemars::JsonSchema;
use serde::Deserialize;

use super::ToolMode;
pub(crate) use freehands_code_mode::Action;

// Compact model interface for standalone commands. The worker still receives eval.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Command {
    command: String,
    /// Seconds before the command is killed. Default: 120.
    #[schemars(
        with = "u64",
        default,
        skip_serializing_if = "Option::is_none",
        range(min = 1, max = 86400)
    )]
    timeout_s: Option<u64>,
}

impl Command {
    pub(crate) fn decode(json: &str, mode: ToolMode) -> Result<Args> {
        let Self { command, timeout_s } = serde_json::from_str(json)?;
        ensure!(!command.trim().is_empty(), "Provide a command");
        Ok(Args {
            command,
            timeout_s,
            description: String::new(),
            editing: Vec::new(),
            action: Some(Action::Eval),
            mode: Some(mode),
        })
    }
}

/// Model request validated against the selected provider's capabilities.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    action: Action,
    /// Source for eval or inspect. Omit for stack and pop.
    #[serde(default)]
    #[schemars(default, skip_serializing_if = "String::is_empty")]
    code: String,
    /// Briefly describe the purpose of this cell in the user's language.
    #[serde(default)]
    #[schemars(default, skip_serializing_if = "String::is_empty")]
    description: String,
    /// Relative workspace paths deliberately edited by this cell. Omit for reads.
    #[serde(default)]
    #[schemars(default, skip_serializing_if = "Vec::is_empty")]
    editing: Vec<String>,
    /// Timeout in seconds. Default: 120.
    #[schemars(
        with = "u64",
        default,
        skip_serializing_if = "Option::is_none",
        range(min = 1, max = 86400)
    )]
    timeout_s: Option<u64>,
}

impl Cell {
    /// Decode and check the request against the selected worker's contract.
    pub fn decode_for(json: &str, mode: ToolMode) -> Result<Args> {
        let cell: Self = serde_json::from_str(json)?;
        let caps = mode.capabilities();
        ensure!(caps.supports(cell.action), "Unsupported notebook action");
        let command = match cell.action {
            Action::Eval | Action::Inspect => {
                ensure!(
                    !cell.code.trim().is_empty(),
                    "Provide code for eval or inspect"
                );
                ensure!(
                    !matches!(cell.action, Action::Inspect) || cell.editing.is_empty(),
                    "Use eval for edits; inspect is read-only"
                );
                ensure!(
                    cell.code.trim_end().ends_with(mode.terminator()),
                    "Submit one phrase ending in {}",
                    mode.terminator()
                );
                cell.code
            }
            action => {
                ensure!(
                    cell.code.is_empty() && cell.editing.is_empty(),
                    "Stack and pop accept neither code nor edits"
                );
                if matches!(action, Action::Stack) {
                    "stack"
                } else {
                    "pop"
                }
                .into()
            }
        };
        Ok(Args {
            command,
            description: cell.description,
            editing: cell.editing,
            timeout_s: cell.timeout_s,
            action: Some(cell.action),
            mode: Some(mode),
        })
    }
}
