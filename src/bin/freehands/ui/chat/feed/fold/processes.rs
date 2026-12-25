//! Bounded foreground process disclosure. Build tree entries on expansion and
//! refresh live metrics in place so the viewport measures this as one cell.
use super::{Palette, clean, preview_line, status};
use freehands::shell::ProcessInfo;
use ratatui::prelude::*;

struct Entry {
    index: usize,
    indent: String,
    edge: &'static str,
    label: String,
}

#[derive(Default)]
pub(super) struct Tree {
    members: Vec<ProcessInfo>,
    open: bool,
    entries: Vec<Entry>,
}

impl Tree {
    pub(super) fn new(mut members: Vec<ProcessInfo>) -> Self {
        members.truncate(128);
        members.sort_by_key(|m| (m.created, m.pid));
        Self {
            members,
            ..Default::default()
        }
    }

    pub(super) fn update(&mut self, mut members: Vec<ProcessInfo>) -> bool {
        members.truncate(128);
        members.sort_by_key(|m| (m.created, m.pid));
        if self.members == members {
            return false;
        }
        let old_rows = self.visible_rows();
        self.members = members;
        if self.open {
            self.entries = build_entries(&self.members);
        }
        old_rows != self.visible_rows()
    }

    pub(super) fn finish(&mut self) {
        for member in &mut self.members {
            member.running = false;
        }
    }

    pub(super) fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            self.entries = build_entries(&self.members);
        } else {
            self.entries.clear();
        }
    }

    fn visible_rows(&self) -> usize {
        if self.members.is_empty() {
            0
        } else if self.open {
            1 + self.members.len()
        } else {
            1
        }
    }

    pub(super) fn layout(&mut self, _width: u16) -> usize {
        if self.members.is_empty() {
            return 0;
        }
        if !self.open {
            return 1;
        }
        if self.entries.len() != self.members.len() {
            self.entries = build_entries(&self.members);
        }
        1 + self.entries.len()
    }

    pub(super) fn draw(
        &self,
        f: &mut Frame,
        row: Rect,
        index: usize,
        spinner: Option<&'static str>,
        p: Palette,
    ) {
        if self.members.is_empty() {
            return;
        }
        let mut line = Line::from("  │  ".fg(p.edge));
        if index == 0 {
            let arrow = if self.open { "▾" } else { "▸" };
            line.push_span(format!("{arrow} Processes ({})", self.members.len()).fg(p.muted));
            let active = self.members.iter().filter(|m| m.running).count();
            if active > 0 {
                line.push_span(" · ".fg(p.muted));
                line.push_span(format!("{active} running").fg(p.accent));
            } else if self.open {
                line.push_span(" · sampled".fg(p.muted));
            }
            f.render_widget(line, row);
            return;
        }
        if !self.open || index > self.entries.len() {
            return;
        }
        let entry = &self.entries[index - 1];
        let member = &self.members[entry.index];
        line.push_span(format!("{}{} ", entry.indent, entry.edge).fg(p.muted));
        if member.running {
            line.push_span(spinner.unwrap_or("⠋").fg(p.accent));
            line.push_span(" ");
        } else {
            line.push_span("  ");
        }
        line.push_span(format!("{}  ", member.pid).fg(if member.running {
            p.code
        } else {
            p.muted
        }));
        let room = usize::from(row.width).saturating_sub(line.width() + 12);
        let end = metrics(member, room, p);
        let mut width = row.width;
        if end.width() > 0 && end.width() + line.width() + 2 <= usize::from(width) {
            width -= end.width() as u16 + 1;
            f.render_widget(end.right_aligned(), row);
        }
        preview_line(
            &mut line,
            &entry.label,
            width,
            if member.running { p.text } else { p.muted },
        );
        f.render_widget(line, Rect { width, ..row });
    }
}

fn metrics(member: &ProcessInfo, room: usize, p: Palette) -> Line<'static> {
    let has_usage = member.cpu.is_some() || member.bytes.is_some();
    let duration = member
        .duration_s
        .map(status::format_duration)
        .unwrap_or_default();
    let mut line = Line::default();
    if has_usage && room >= 30 {
        let cpu_color = if member.cpu.is_some() {
            if member.running {
                p.warn
            } else {
                status::gray(p.muted)
            }
        } else {
            p.muted
        };
        let cpu = member.cpu.map_or_else(|| "—".to_owned(), status::percent);
        line.push_span(format!("CPU {cpu:>5}  ").fg(cpu_color));

        let ram_color = if member.bytes.is_some() {
            if member.running {
                p.good
            } else {
                status::gray(p.muted)
            }
        } else {
            p.muted
        };
        let ram = member
            .bytes
            .map_or_else(|| "—".to_owned(), status::format_ram);
        line.push_span(format!("RAM {ram:>6}  ").fg(ram_color));
        line.push_span(format!("{duration:>7}").fg(p.muted));
    } else if !duration.is_empty() && room >= 7 {
        line.push_span(format!("{duration:>7}").fg(p.muted));
    }
    line
}

fn build_entries(members: &[ProcessInfo]) -> Vec<Entry> {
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
    let mut entries = Vec::with_capacity(members.len());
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
            let label = match member.command.as_deref() {
                None | Some("") => clean(name),
                Some("[arguments hidden]") => format!("{} [arguments hidden]", clean(name)),
                Some(cmd) => clean(cmd),
            }
            .replace(['\n', '\t'], " ");
            entries.push(Entry {
                index: i,
                indent: indent.clone(),
                edge,
                label,
            });
            if indent.len() < 64 {
                indent.push_str(if last { "   " } else { "│  " });
            }
        }
        let group = &children[i];
        for &child in group.iter().rev() {
            stack.push((child, indent.clone(), Some(&child) == group.last()));
        }
    }
    entries
}
