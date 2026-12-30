//! Keep workspace execution hints consistent with the tool advertised on resume.
use super::{Mode, Session, message};
use crate::shell::ToolMode;
use serde_json::Value;
use std::sync::Arc;

// Only the generated header and trailing MCP instructions depend on execution.
// Everything between them belongs to the saved, editable workspace context.
struct Block<'a> {
    environment: &'a str,
    instructions: &'a str,
    mcp: &'a str,
}

impl<'a> Block<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let text = text
            .strip_prefix("<context>\n")?
            .strip_suffix("</context>")?;
        let (environment, rest) = text
            .strip_prefix("<environment>")?
            .split_once("</environment>\n")?;
        let (instructions, mcp) = if rest.ends_with("</mcp_servers>\n")
            && let Some(at) = rest.rfind("<mcp_servers>")
        {
            rest.split_at(at)
        } else {
            (rest, "")
        };
        Some(Self {
            environment,
            instructions,
            mcp,
        })
    }

    fn refresh(&self, items: &mut Arc<Vec<Value>>) -> bool {
        let Some(item) = items.first().filter(|v| v["role"] == "developer") else {
            return false;
        };
        let path = if item["content"].is_string() {
            "/content"
        } else {
            "/content/0/text"
        };
        let Some(saved) = item
            .pointer(path)
            .and_then(Value::as_str)
            .and_then(Block::parse)
        else {
            return false;
        };
        if saved.environment == self.environment && saved.mcp == self.mcp {
            return false;
        }
        let updated = format!(
            "<context>\n<environment>{}</environment>\n{}{}</context>",
            self.environment, saved.instructions, self.mcp
        );
        let Some(text) = Arc::make_mut(items)[0].pointer_mut(path) else {
            return false;
        };
        *text = updated.into();
        true
    }
}

impl Session {
    pub(crate) fn begin_turn(&mut self, context: &str, tool: ToolMode) {
        self.tool = Some(tool);
        self.begin(context);
        let Some(current) = Block::parse(context) else {
            return;
        };
        match self.meta.mode {
            Mode::Local => {
                let t = &mut self.transcript;
                if current.refresh(&mut t.items) {
                    t.anchor = None;
                    t.mirrored = false;
                    t.cache = None;
                }
                // A rejected transcript edit must not restore obsolete tool guidance.
                if let Some(fallback) = &mut t.fallback {
                    current.refresh(&mut fallback.prefix);
                }
            }
            Mode::Api => {
                // Stored history cannot be rewritten. Older sessions have no clean_tool.
                if self.previous.is_some() && self.meta.clean_tool != Some(tool) {
                    self.push(message("developer", format!(
                        "[harness] The current environment and MCP instructions replace earlier ones.\n<environment>{}</environment>\n{}",
                        current.environment, current.mcp
                    )));
                }
            }
        }
    }
}
