//! Bounded foreground process disclosure. Store plain text and wrap only on
//! expansion; the viewport still measures and paints this as one logical cell.
use super::{Palette, clean, segment, wrap};
use freehands::shell::ProcessInfo;
use ratatui::prelude::*;

#[derive(Default)]
pub(super) struct Tree {
    members: Vec<ProcessInfo>,
    open: bool,
    text: String,
    starts: Vec<usize>,
}

impl Tree {
    pub(super) fn new(mut members: Vec<ProcessInfo>) -> Self {
        members.truncate(128);
        members.sort_by_key(|m| m.created);
        Self {
            members,
            ..Default::default()
        }
    }
    pub(super) fn toggle(&mut self) {
        self.open = !self.open;
        if !self.open {
            self.text = String::new();
            self.starts = Vec::new();
        }
    }
    pub(super) fn layout(&mut self, width: u16) -> usize {
        if self.members.is_empty() {
            return 0;
        }
        if !self.open {
            return 1;
        }
        if self.text.is_empty() {
            self.text = render(&self.members);
        }
        self.starts.clear();
        wrap(&self.text, width, &mut self.starts, usize::MAX);
        1 + self.starts.len()
    }
    pub(super) fn draw<'a>(&'a self, line: &mut Line<'a>, row: usize, p: Palette) {
        if self.members.is_empty() {
            return;
        }
        if row == 0 {
            let arrow = if self.open { "▾" } else { "▸" };
            line.push_span(format!("{arrow} Processes ({})", self.members.len()).fg(p.muted));
            if self.open {
                line.push_span(" · sampled".fg(p.muted));
            }
        } else if self.open && row <= self.starts.len() {
            line.push_span(segment(&self.text, &self.starts, row - 1).fg(p.muted));
        }
    }
}

fn render(members: &[ProcessInfo]) -> String {
    use std::fmt::Write;
    // Parent is the most recent matching PID born no later than this child.
    // Only look backwards. This also prevents cycles in malformed histories.
    let root = members.len();
    let mut children = vec![vec![]; root + 1];
    for (i, member) in members.iter().enumerate() {
        let parent = member.parent.and_then(|pid| {
            members[..i]
                .iter()
                .rposition(|m| m.pid == pid && pid != member.pid)
        });
        children[parent.unwrap_or(root)].push(i);
    }
    let mut text = String::new();
    let mut stack = vec![(root, String::new(), true)];
    while let Some((i, mut indent, last)) = stack.pop() {
        if i != root {
            let member = &members[i];
            let edge = if last { "└─" } else { "├─" };
            let name = member
                .image
                .rsplit(['/', '\\'])
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("process");
            let safe = match member.command.as_deref() {
                None | Some("") => clean(name),
                Some("[arguments hidden]") => format!("{} [arguments hidden]", clean(name)),
                Some(cmd) => clean(cmd),
            }
            .replace(['\n', '\t'], " ");
            let _ = writeln!(text, "{indent}{edge} {}  {safe}", member.pid);
            if indent.len() < 64 {
                indent.push_str(if last { "   " } else { "│  " });
            }
        }
        let group = &children[i];
        for &child in group.iter().rev() {
            stack.push((child, indent.clone(), Some(&child) == group.last()));
        }
    }
    text
}
