//! Data shared with the standalone Ratatui host. No window dependencies.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Chat,
    Outbox,
    Context,
    Notebook,
    Edits,
    Trace,
    Audit,
    Processes,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
pub struct Member {
    pub id: String,
    pub local: bool,
    pub title: String,
    pub phase: String,
    pub task: String,
    pub paths: Vec<String>,
    pub last_message: Option<String>,
    pub generation: u64,
}

impl Member {
    pub fn details(&self) -> String {
        let mut lines = Vec::new();
        if !self.title.is_empty() {
            lines.push(self.title.clone());
        }
        if !self.task.is_empty() && self.phase != self.task {
            lines.push(self.task.clone());
        }
        if !self.paths.is_empty() {
            lines.push(format!("Editing {}", self.paths.join(", ")));
        }
        if let Some(note) = &self.last_message {
            lines.push(format!("› {note}"));
        }
        if self.generation > 0 {
            lines.push(format!("Revision {}", self.generation));
        }
        lines.join("\n")
    }
}
