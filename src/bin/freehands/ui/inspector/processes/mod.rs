//! The process table has its own viewport; no split pane. Only sampled members
//! of a tool job are shown, not an inferred machine-wide process hierarchy.
mod node;
mod render;
#[cfg(test)]
mod tests;
use super::{Inspector, Intent, Palette};
use crossterm::event::{
    Event, KeyCode as Key, KeyModifiers, MouseButton::Left, MouseEventKind as Mouse,
};
use ratatui::prelude::*;
use std::{cmp::Ordering, collections::HashMap, sync::Arc};

#[derive(Clone, Copy, Default, PartialEq)]
enum Sort {
    #[default]
    Recent,
    Cpu,
    Ram,
}
#[derive(Clone, Copy, PartialEq)]
enum Control {
    Active(bool),
    Order(Sort),
}

#[derive(Default)]
pub(super) struct Node {
    pub key: String,
    pub session: String,
    pub label: String,
    detail: String,
    status: String,
    live: bool,
    failed: bool,
    recent: f64,
    elapsed: Option<f64>,
    pub cpu: Option<f64>,
    ram: Option<f64>, // machine percent for jobs; MiB for members
    pid: Option<u64>,
    history: bool,
    pub children: Vec<Arc<Node>>,
}
struct Entry {
    node: Arc<Node>,
    parent: Option<usize>,
    last: bool,
    open: bool,
    branch: bool,
}
#[derive(Default)]
pub(super) struct Tree {
    active: bool,
    sort: Sort,
    expanded: HashMap<String, bool>,
    entries: Vec<Entry>,
    controls: Vec<(Rect, Control)>,
    selected: usize,
    top: usize,
    total: usize,
    running: usize,
}
impl Tree {
    pub fn rebuild(&mut self, roots: &[Arc<Node>]) {
        let old = std::mem::take(&mut self.entries);
        self.total = roots
            .iter()
            .flat_map(|n| &n.children)
            .map(|n| if n.history { n.children.len() } else { 1 })
            .sum();
        self.running = roots
            .iter()
            .flat_map(|n| &n.children)
            .filter(|n| n.live)
            .count();
        self.append(roots, None);
        self.selected = old
            .get(self.selected)
            .and_then(|prev| {
                self.entries
                    .iter()
                    .position(|e| e.node.key == prev.node.key)
            })
            .unwrap_or_default();
    }
    fn append(&mut self, siblings: &[Arc<Node>], parent: Option<usize>) {
        let mut nodes: Vec<_> = siblings.iter().filter(|n| !self.active || n.live).collect();
        nodes.sort_by(|a, b| {
            b.live
                .cmp(&a.live)
                .then_with(|| match self.sort {
                    Sort::Recent => Ordering::Equal,
                    Sort::Cpu => b.cpu.partial_cmp(&a.cpu).unwrap_or(Ordering::Equal),
                    Sort::Ram => b.ram.partial_cmp(&a.ram).unwrap_or(Ordering::Equal),
                })
                .then_with(|| b.recent.total_cmp(&a.recent))
        });
        for (i, node) in nodes.iter().enumerate() {
            let branch = node.children.iter().any(|c| !self.active || c.live);
            let open = branch
                && self
                    .expanded
                    .get(&node.key)
                    .copied()
                    .unwrap_or(node.live || (parent.is_none() && i == 0));
            let index = self.entries.len();
            self.entries.push(Entry {
                node: Arc::clone(node),
                parent,
                last: i + 1 == nodes.len(),
                open,
                branch,
            });
            if open {
                self.append(&node.children, Some(index));
            }
        }
    }
    fn prefix(&self, e: &Entry) -> String {
        let mut s = String::new();
        let mut parent = e.parent;
        while let Some(index) = parent {
            let ancestor = &self.entries[index];
            if ancestor.parent.is_some() {
                s.insert_str(0, if ancestor.last { "  " } else { "│ " });
            }
            parent = ancestor.parent;
        }
        if e.parent.is_some() {
            s.push_str(if e.last { "└─" } else { "├─" });
        }
        s.push_str(if e.open {
            "▾ "
        } else if e.branch {
            "▸ "
        } else {
            "  "
        });
        s
    }
}

impl Inspector {
    pub(super) fn process_input(&mut self, event: Event) -> Option<Intent> {
        let t = &mut self.tree;
        let step = usize::from(self.list.height.saturating_sub(1).max(1));
        let mut toggle = false;
        let mut open = false;
        let mut control = None;
        let mut next = t.selected;
        match event {
            Event::Key(k) => match k.code {
                Key::Esc => return Some(Intent::Chat),
                Key::F(5) => return Some(Intent::Refresh),
                Key::Char('c' | 'C')
                    if k.modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER) =>
                {
                    let row = t.entries.get(next)?;
                    self.notice = self.interaction.copy_notice(&row.node.detail);
                    return None;
                }
                Key::Char('a' | 'A') | Key::Tab => control = Some(Control::Active(!t.active)),
                Key::Char('r' | 'R') => control = Some(Control::Order(Sort::Recent)),
                Key::Char('c' | 'C') => control = Some(Control::Order(Sort::Cpu)),
                Key::Char('m' | 'M') => control = Some(Control::Order(Sort::Ram)),
                Key::Up => next = next.saturating_sub(1),
                Key::Down => next += 1,
                Key::PageUp => next = next.saturating_sub(step),
                Key::PageDown => next += step,
                Key::Home => next = 0,
                Key::End => next = usize::MAX,
                Key::Char(' ') => toggle = true,
                Key::Right => {
                    let e = t.entries.get(next)?;
                    if e.open {
                        next += 1;
                    } else {
                        toggle = e.branch;
                    }
                }
                Key::Left => {
                    let e = t.entries.get(next)?;
                    if e.open {
                        toggle = true;
                    } else if let Some(parent) = e.parent {
                        next = parent;
                    }
                }
                Key::Enter => open = true,
                _ => return None,
            },
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    Mouse::Down(Left) if self.action.contains(pos) => open = true,
                    Mouse::Down(Left) if self.list.contains(pos) => {
                        next = t.top + usize::from(pos.y - self.list.y);
                        let e = t.entries.get(next)?;
                        toggle =
                            e.branch && pos.x - self.list.x < t.prefix(e).chars().count() as u16;
                    }
                    Mouse::Down(Left) => {
                        control = t
                            .controls
                            .iter()
                            .find(|(a, _)| a.contains(pos))
                            .map(|(_, c)| *c)
                    }
                    Mouse::ScrollUp => next = next.saturating_sub(1),
                    Mouse::ScrollDown => next += 1,
                    _ => return None,
                }
            }
            _ => return None,
        }
        self.notice.clear();
        if let Some(c) = control {
            match c {
                Control::Active(active) => t.active = active,
                Control::Order(sort) => t.sort = sort,
            }
            t.rebuild(&self.page.roots);
            t.selected = 0;
            t.top = 0;
            return None;
        }
        t.selected = next.min(t.entries.len().saturating_sub(1));
        let e = t.entries.get(t.selected)?;
        if open {
            return Some(Intent::Resume(e.node.session.clone()));
        }
        if toggle && e.branch {
            t.expanded.insert(e.node.key.clone(), !e.open);
            t.rebuild(&self.page.roots);
        }
        None
    }
}
