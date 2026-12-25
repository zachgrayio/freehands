//! Map provider results to stable logical rows. History and live views share
//! the same disclosure IDs even if executions finish out of order.
use super::{Content, Feed, Fold, Kind, cell::Cell, processes::Tree};
use crate::ui::shared::grid::InlineGrid;
use freehands::shell::{NotebookView, ProcessInfo, ToolMode};
use std::path::Path;

impl Cell {
    pub(super) fn attach(
        &mut self,
        members: Vec<ProcessInfo>,
        source: Option<(&[NotebookView], &Path)>,
    ) {
        if !members.is_empty() {
            match &mut self.tree {
                Some(tree) => {
                    tree.update(members);
                }
                None => {
                    self.tree = Some(Box::new(Tree::new(members)));
                }
            }
        } else if let Some(tree) = &mut self.tree {
            tree.finish();
        }
        let Some((views, path)) = source else { return };
        let Some(view) = views.iter().find(|v| v.mode() == self.mode) else {
            return;
        };
        let state = view.shared_snapshot();
        // Completions may be delivered in a batch, after the next evaluation.
        if let Some((i, result)) = state
            .cells
            .iter()
            .enumerate()
            .rev()
            .find(|(_, v)| v.output_file.as_deref() == Some(path))
        {
            if !result.failed && self.mode.is_notebook() {
                self.number = Some(i + 1);
            }
            if !result.failed {
                self.grid = result.table.clone().map(InlineGrid::new);
            }
        }
    }
}

impl Fold {
    pub(super) fn label(&self) -> &str {
        let title = self
            .title
            .rsplit_once(" · exit ")
            .map_or(self.title.as_str(), |(title, _)| title);
        if title == "User REPL" { "You" } else { title }
    }
}

impl Feed {
    pub(in crate::ui::chat) fn notebook(&self) -> bool {
        self.notebook
    }
    pub(in crate::ui::chat) fn set_notebook(&mut self, enabled: bool) {
        if self.notebook == enabled {
            return;
        }
        self.notebook = enabled;
        for fold in &mut self.folds {
            fold.notebook = enabled;
        }
        self.viewport.reflow();
    }
    pub(in crate::ui::chat) fn cell_count(&self) -> usize {
        self.cell_rows.len()
    }
    pub(in crate::ui::chat) fn cell_title(&self, index: usize) -> Option<(ToolMode, &str)> {
        let Kind::Fold(id) = self.lines[*self.cell_rows.get(index)?].kind else {
            return None;
        };
        let fold = &self.folds[id];
        let Content::Tool { command, .. } = &fold.content else {
            return None;
        };
        Some((command.notebook.as_ref()?.mode, fold.label()))
    }
    #[cfg(test)]
    pub(in crate::ui::chat) fn set_cell_number(&mut self, index: usize, number: usize) {
        if let Some(&row) = self.cell_rows.get(index)
            && let Kind::Fold(id) = self.lines[row].kind
            && let Content::Tool { command, .. } = &mut self.folds[id].content
            && let Some(cell) = &mut command.notebook
        {
            cell.number = Some(number);
        }
    }
    pub(in crate::ui::chat) fn jump_cell(&mut self, index: usize) {
        let Some(&row) = self.cell_rows.get(index) else {
            return;
        };
        if let Kind::Fold(id) = self.lines[row].kind
            && let Content::Tool { command, .. } = &mut self.folds[id].content
            && let Some(cell) = &mut command.notebook
        {
            cell.collapsed = false;
            self.selected = None;
            self.search = None;
            self.viewport.invalidate(row);
            self.viewport.reveal = Some((row..row + 1, 0));
        }
    }
}
