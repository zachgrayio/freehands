//! Grouped, sanitized environment rows shared by Code and the notebook dock.
use super::{clean, theme::Palette};
use freehands::shell::NotebookState;
use ratatui::prelude::*;
pub(in crate::ui) fn rows(state: &NotebookState, query: &str, p: Palette) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for group in ["Values", "Functions", "Modules", "Types"] {
        let mut items: Vec<_> = state
            .bindings
            .iter()
            .filter(|(kind, name, _)| {
                kind == group && (query.is_empty() || name.to_lowercase().contains(query))
            })
            .collect();
        if items.is_empty() {
            continue;
        }
        items.sort_by_key(|(_, name, _)| name);
        lines.push(Line::from(vec![
            group.fg(p.accent).bold(),
            format!("  {}", items.len()).fg(p.muted),
        ]));
        for (_, name, detail) in items {
            lines.push(Line::raw(clean(name)).fg(p.text));
            if !detail.is_empty() {
                lines.push(Line::raw(format!("  {}", clean(detail))).fg(p.muted));
            }
        }
        lines.push(Line::default());
    }
    lines
}
