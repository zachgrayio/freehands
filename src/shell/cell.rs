//! The notebook has one tool and three ordered operations. Never pass these to Bash.
use super::Args;
use anyhow::{Result, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
pub(crate) enum Action {
    Eval,
    Stack,
    Pop,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cell {
    action: Action,
    /// One OCaml phrase ending in ;; for eval. Omit for stack and pop.
    #[serde(default)]
    #[schemars(default, skip_serializing_if = "String::is_empty")]
    code: String,
    /// Briefly describe the purpose of this cell in the user's language.
    description: String,
    /// Relative workspace paths deliberately edited by this cell. Omit for reads.
    #[serde(default)]
    #[schemars(default, skip_serializing_if = "Vec::is_empty")]
    editing: Vec<String>,
    /// Timeout in seconds. Default: 120. A timeout resets the notebook.
    #[schemars(
        with = "u64",
        default,
        skip_serializing_if = "Option::is_none",
        range(min = 1, max = 86400)
    )]
    timeout_s: Option<u64>,
}

impl Cell {
    pub(crate) fn decode(json: &str) -> Result<Args> {
        let cell: Self = serde_json::from_str(json)?;
        ensure!(!cell.description.trim().is_empty(), "Provide a description");
        let command = match cell.action {
            Action::Eval => {
                ensure!(
                    cell.code.trim_end().ends_with(";;"),
                    "Submit one phrase ending in ;;"
                );
                cell.code
            }
            action => {
                ensure!(
                    cell.code.is_empty() && cell.editing.is_empty(),
                    "Only eval accepts code or edits"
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
