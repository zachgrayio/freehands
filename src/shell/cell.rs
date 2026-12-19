//! The notebook has one tool and a live stack plus independent inspections. Never pass these to Bash.
use super::Args;
use anyhow::{Result, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
pub(crate) enum Action {
    Eval,
    Inspect,
    Stack,
    Pop,
}

/// Serializable notebook request for runners that execute in another environment.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    action: Action,
    /// One OCaml phrase ending in ;; for eval or inspect. Omit for stack and pop.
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
    /// Timeout in seconds. Default: 120. An inspect timeout discards only that worker. Other timeouts reset the notebook.
    #[schemars(
        with = "u64",
        default,
        skip_serializing_if = "Option::is_none",
        range(min = 1, max = 86400)
    )]
    timeout_s: Option<u64>,
}

impl Cell {
    /// Validate a notebook call, keeping it distinct from shell commands.
    pub fn decode(json: &str) -> Result<Args> {
        let cell: Self = serde_json::from_str(json)?;
        let command = match cell.action {
            Action::Eval | Action::Inspect => {
                ensure!(
                    !matches!(cell.action, Action::Inspect) || cell.editing.is_empty(),
                    "Use eval for edits; inspect is read-only"
                );
                ensure!(
                    cell.code.trim_end().ends_with(";;"),
                    "Submit one phrase ending in ;;"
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
        })
    }
}

impl Args {
    /// Reconstruct the wire request for an external notebook, never a Bash command.
    pub fn cell(&self) -> Option<Cell> {
        let action = self.action?;
        Some(Cell {
            action,
            code: if matches!(action, Action::Eval | Action::Inspect) {
                self.command.clone()
            } else {
                String::new()
            },
            description: self.description.clone(),
            editing: self.editing.clone(),
            timeout_s: self.timeout_s,
        })
    }
}
