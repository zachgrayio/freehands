//! The process table has its own viewport; no split pane. Only sampled members
//! of a tool job are shown, not an inferred machine-wide process hierarchy.
use super::{
    Inspector, Intent, Palette, clean,
    transcript::{short, text},
};
use crossterm::event::{
    Event, KeyCode as Key, KeyModifiers, MouseButton::Left, MouseEventKind as Mouse,
};
use ratatui::{prelude::*, widgets::Block};
use serde_json::Value;
use std::{cmp::Ordering, collections::HashMap, path::Path, sync::Arc};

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
fn single(s: &str) -> String {
    clean(s).replace(['\n', '\t'], " ")
}
impl Node {
    pub fn job(id: &str, call: &Value, stats: &Value, saved: Option<(u64, usize)>) -> Arc<Self> {
        let live = saved.is_none();
        let elapsed = call["duration_s"].as_f64();
        let output = text(call, "output_file");
        let key = if output.is_empty() {
            format!("{id}/event/{saved:?}")
        } else {
            format!("{id}/job/{output}")
        };
        let mut children = Vec::new();
        for member in stats["members"].as_array().into_iter().flatten() {
            let pid = member["pid"].as_u64();
            let created = member["created"].as_u64().unwrap_or_default();
            let image = single(text(member, "image"));
            let running = live && member["running"] == true;
            let name = image.rsplit(['/', '\\']).next().unwrap_or_default();
            children.push(Arc::new(Self {
                key: format!("{key}/pid/{pid:?}/{created}"),
                session: id.into(),
                label: if name.is_empty() {
                    "Process".into()
                } else {
                    name.into()
                },
                detail: image,
                status: if running { "running" } else { "last seen" }.into(),
                live: running,
                recent: created as f64,
                elapsed: member["duration_s"].as_f64(),
                cpu: member["cpu"].as_f64(),
                ram: member["bytes"].as_f64().map(|n| n / 1048576.),
                pid,
                ..Default::default()
            }));
        }
        let exit = call["exit_code"].as_i64();
        let command = clean(text(call, "command"));
        Arc::new(Self {
            key,
            session: id.into(),
            label: short(&command),
            detail: command,
            status: if live {
                "running".into()
            } else {
                exit.map_or_else(|| "done".into(), |n| format!("exit {n}"))
            },
            failed: !live && exit.is_some_and(|n| n != 0),
            live,
            recent: saved.map_or_else(|| -elapsed.unwrap_or_default(), |(ts, _)| ts as f64),
            elapsed,
            cpu: stats["cpu"].as_f64(),
            ram: stats["ram"].as_f64(),
            children,
            ..Default::default()
        })
    }
    pub fn unavailable(id: &str, message: &str) -> Arc<Self> {
        Arc::new(Self {
            key: format!("{id}/error"),
            session: id.into(),
            label: "History unavailable".into(),
            detail: clean(message),
            failed: true,
            ..Default::default()
        })
    }
    pub fn session(id: &str, title: &str, cwd: &Path, mut children: Vec<Arc<Node>>) -> Arc<Self> {
        let active = children.iter().filter(|n| n.live).count();
        let live = active > 0;
        // Keep historical samples out of live rankings. Show the busiest
        // matching job per metric, not a sum of unrelated points in time.
        let jobs = children.iter().filter(|n| n.live == live);
        let recent = jobs
            .clone()
            .map(|n| n.recent)
            .max_by(f64::total_cmp)
            .unwrap_or_default();
        let cpu = jobs.clone().filter_map(|n| n.cpu).max_by(f64::total_cmp);
        let ram = jobs.filter_map(|n| n.ram).max_by(f64::total_cmp);
        // A busy session can have thousands of saved commands. Start those
        // folded so they don't push the next session's live jobs off screen.
        if live && active < children.len() {
            children.sort_by_key(|n| !n.live);
            let history = children.split_off(active);
            children.push(Arc::new(Self {
                key: format!("{id}/history"),
                session: id.into(),
                label: format!("History · {} commands", history.len()),
                detail: single(title),
                children: history,
                history: true,
                ..Default::default()
            }));
        }
        let path = single(&cwd.to_string_lossy());
        let title = if title.trim().is_empty() {
            path.clone()
        } else {
            single(title)
        };
        Arc::new(Self {
            key: id.into(),
            session: id.into(),
            label: format!("{:.8}  {title}", id),
            detail: format!("{path}  ·  {id}"),
            status: if live {
                format!("{active} live")
            } else {
                format!("{} jobs", children.len())
            },
            live,
            recent,
            cpu,
            ram,
            children,
            ..Default::default()
        })
    }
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

// Fixed numeric columns keep labels aligned as samples change. Drop bars,
// then optional columns on small terminals, never the tree itself.
struct Columns {
    name: u16,
    state: u16,
    elapsed: u16,
    metric: u16,
}
impl Columns {
    fn new(width: u16) -> Self {
        let state = if width >= 51 { 11 } else { 0 };
        let elapsed = if width >= 68 { 10 } else { 0 };
        let metric = match width {
            0..=36 => 0,
            37..=83 => 9,
            84..=103 => 14,
            _ => 18,
        };
        Self {
            name: width - state - elapsed - 2 * metric,
            state,
            elapsed,
            metric,
        }
    }
    fn split(&self, row: Rect) -> [Rect; 5] {
        let mut x = row.x;
        [
            self.name,
            self.state,
            self.elapsed,
            self.metric,
            self.metric,
        ]
        .map(|width| {
            let area = Rect::new(x, row.y, width, row.height);
            x += width;
            area
        })
    }
}
fn metric(value: Option<f64>, mib: bool, width: u16, color: Color, p: Palette) -> Line<'static> {
    let Some(v) = value else {
        return Line::from("— ".fg(p.muted)).right_aligned();
    };
    let label = if mib {
        if v >= 1024. {
            format!("{:.1}G", v / 1024.)
        } else {
            format!("{v:.1}M")
        }
    } else if v > 0. && v < 0.1 {
        "<0.1%".into()
    } else {
        format!("{v:.1}%")
    };
    let mut line = Line::default();
    let cells = usize::from(width.saturating_sub(9));
    if !mib && cells > 0 {
        let used = (v.clamp(0., 100.) * cells as f64 / 100.).ceil() as usize;
        line.push_span("━".repeat(used).fg(color));
        line.push_span("━".repeat(cells - used).fg(p.edge));
    }
    line.push_span(format!("{label:>8} ").fg(color));
    line.right_aligned()
}
fn elapsed(seconds: f64) -> String {
    let s = seconds as u64;
    if s < 60 {
        format!("{seconds:.1}s")
    } else if s < 3600 {
        format!("{}:{:02}", s / 60, s % 60)
    } else {
        format!("{}h{:02}m", s / 3600, s / 60 % 60)
    }
}

impl Tree {
    fn toolbar(&mut self, area: Rect, p: Palette, buf: &mut Buffer) {
        self.controls.clear();
        let mut x = area.x;
        if area.width >= 54 {
            Line::raw(" Processes").bold().fg(p.text).render(area, buf);
            x += 12;
        }
        for (text, control) in [
            (" All ", Control::Active(false)),
            (" Active ", Control::Active(true)),
            (" Recent ", Control::Order(Sort::Recent)),
            (" CPU ", Control::Order(Sort::Cpu)),
            (" RAM ", Control::Order(Sort::Ram)),
        ] {
            if control == Control::Order(Sort::Recent) {
                x += 2;
            }
            let rect = Rect::new(x, area.y, text.len() as u16, 1).intersection(area);
            let on = match control {
                Control::Active(v) => self.active == v,
                Control::Order(s) => self.sort == s,
            };
            let link = if on {
                text.bold().fg(p.base).bg(p.accent)
            } else {
                text.fg(p.muted).underlined()
            };
            Line::from(link).render(rect, buf);
            self.controls.push((rect, control));
            x += text.len() as u16;
        }
        let counts = format!("● {} active  ·  {} total ", self.running, self.total);
        if area.right().saturating_sub(x) > counts.len() as u16 {
            Line::raw(counts)
                .right_aligned()
                .fg(if self.running > 0 { p.good } else { p.muted })
                .render(area, buf);
        }
    }
    fn table(&mut self, header: Rect, list: Rect, p: Palette, buf: &mut Buffer) {
        let cols = Columns::new(list.width);
        let [name, status, time, cpu, ram] = cols.split(header);
        Block::new().bg(p.panel).render(header, buf);
        Line::raw(" Session / Command / PID")
            .fg(p.muted)
            .render(name, buf);
        for (rect, title) in [(status, "State "), (time, "Elapsed ")] {
            Line::raw(title)
                .right_aligned()
                .fg(p.muted)
                .render(rect, buf);
        }
        for (rect, sort, label) in [(cpu, Sort::Cpu, "CPU"), (ram, Sort::Ram, "RAM")] {
            let on = self.sort == sort;
            Line::raw(format!("{label}{} ", if on { " ↓" } else { "" }))
                .right_aligned()
                .fg(if on { p.accent } else { p.muted })
                .render(rect, buf);
            self.controls.push((rect, Control::Order(sort)));
        }
        let height = usize::from(list.height);
        self.top = self
            .top
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(height))
            .min(self.entries.len().saturating_sub(height));
        for (i, row) in list.rows().enumerate() {
            let index = self.top + i;
            let Some(entry) = self.entries.get(index) else {
                break;
            };
            let n = &entry.node;
            let root = entry.parent.is_none();
            let selected = index == self.selected;
            let [name, state, time, cpu, ram] = cols.split(row);
            if root || selected {
                Block::new()
                    .bg(if selected { p.accent } else { p.panel })
                    .render(row, buf);
            }
            let color = |c| if selected { p.base } else { c };
            let status = if n.live {
                p.good
            } else if n.failed {
                p.error
            } else {
                p.muted
            };
            let mut line = Line::from(self.prefix(entry).fg(color(p.muted)));
            if let Some(pid) = n.pid {
                line.push_span(format!("{pid} ").fg(color(p.code)));
            }
            if root && n.live {
                line.push_span("● ".fg(color(p.good)));
            }
            line.push_span(
                n.label
                    .as_str()
                    .fg(color(if root { p.accent } else { p.text })),
            );
            if root || selected {
                line = line.bold();
            }
            line.render(name, buf);
            Line::raw(format!("{} ", n.status))
                .fg(color(status))
                .right_aligned()
                .render(state, buf);
            if let Some(s) = n.elapsed {
                Line::raw(format!("{} ", elapsed(s)))
                    .fg(color(p.muted))
                    .right_aligned()
                    .render(time, buf);
            }
            if n.history {
                continue;
            }
            let palette = if selected {
                Palette {
                    muted: p.base,
                    edge: p.accent,
                    ..p
                }
            } else {
                p
            };
            metric(n.cpu, false, cpu.width, color(p.warn), palette).render(cpu, buf);
            metric(n.ram, n.pid.is_some(), ram.width, color(p.good), palette).render(ram, buf);
        }
    }
}
impl Inspector {
    pub(super) fn draw_processes(&mut self, buf: &mut Buffer, p: Palette) {
        let area = buf.area;
        let [toolbar, header, list, detail, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(if area.height >= 16 { 2 } else { 1 }),
            Constraint::Length(1),
        ])
        .areas(area);
        self.list = list;
        self.body = detail;
        self.notice_area = detail;
        self.action = Rect::default();
        let t = &mut self.tree;
        t.toolbar(toolbar, p, buf);
        t.table(header, list, p, buf);
        if t.entries.is_empty() {
            let msg = if self.page.title.is_empty() {
                "Loading…"
            } else if self.page.title.starts_with("Cannot load") {
                &self.page.title
            } else if t.active {
                "No active commands in this instance"
            } else {
                "No recorded commands"
            };
            Line::raw(msg).centered().fg(p.muted).render(list, buf);
        }
        let [open, hint] = Layout::horizontal([
            Constraint::Length(if t.entries.is_empty() { 0 } else { 15 }),
            Constraint::Min(0),
        ])
        .areas(foot);
        if let Some(entry) = t.entries.get(t.selected) {
            let n = &entry.node;
            self.action = open;
            Line::from(" Open session ".underlined().fg(p.accent)).render(open, buf);
            Block::new().bg(p.panel).render(detail, buf);
            let mut rows = detail.rows();
            if let Some(first) = rows.next() {
                Line::raw(format!(" {}", n.detail.replace(['\n', '\t'], " ")))
                    .fg(p.text)
                    .render(first, buf);
            }
            if let Some(second) = rows.next() {
                let info = if entry.parent.is_none() {
                    "Session · highest matching job per metric".to_owned()
                } else if n.history {
                    "Saved commands · Space to expand or collapse".to_owned()
                } else if n.pid.is_some() {
                    "Member · CPU average per core · RAM working set (MiB/GiB)".into()
                } else if n.live {
                    "Running · latest sample · CPU and RAM % of system".into()
                } else {
                    let stamp = chrono::DateTime::from_timestamp(n.recent as i64, 0)
                        .map(|d| {
                            d.with_timezone(&chrono::Local)
                                .format("%Y-%m-%d %H:%M:%S")
                                .to_string()
                        })
                        .unwrap_or_default();
                    format!("{stamp} · last sample · CPU and RAM % of system")
                };
                Line::raw(format!(" {info}"))
                    .fg(p.muted)
                    .render(second, buf);
            }
        }
        if !self.notice.is_empty() {
            Block::new().bg(p.panel).render(detail, buf);
            Line::raw(&self.notice).fg(p.warn).render(detail, buf);
        }
        Line::raw(" ←→ fold · A active/all · R recent · C CPU · M RAM · Enter open · Esc chat")
            .fg(p.muted)
            .render(hint, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Theme, host::Tab};
    use crossterm::event::{KeyEvent, MouseEvent};
    use serde_json::json;

    fn sample() -> Inspector {
        let mut v = Inspector::default();
        v.open(Tab::Processes, false);
        let live = json!({"command":"compile","output_file":"one","duration_s":15,"cpu":85,"ram":2,
            "members":[{"pid":12,"image":r"C:\bin\rustc.exe","created":100,"cpu":111.5,"bytes":1048576,"running":true},
            {"pid":9,"created":80,"image":"old.exe","running":false}]});
        let other = json!({"command":"link","output_file":"two","duration_s":3,"cpu":5,"ram":20});
        let saved =
            json!({"command":"previous","output_file":"three","exit_code":0,"cpu":99,"ram":99});
        let dir = Path::new("project");
        v.page.roots = vec![
            Node::session(
                "inactive",
                "saved",
                dir,
                vec![Node::job("inactive", &saved, &saved, Some((100, 0)))],
            ),
            Node::session(
                "live",
                "build",
                dir,
                vec![
                    Node::job("live", &live, &live, None),
                    Node::job("live", &other, &other, None),
                    Node::job("live", &saved, &saved, Some((50, 0))),
                ],
            ),
        ];
        v.tree.rebuild(&v.page.roots);
        v
    }
    fn click(v: &mut Inspector, x: u16, y: u16) {
        for kind in [Mouse::Down(Left), Mouse::Up(Left)] {
            v.input(Event::Mouse(MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            }));
        }
    }
    #[test]
    fn live_first_filter_sort_fold_and_copy() {
        let mut v = sample();
        let p = Theme::Light.palette();
        for size in [(1, 1), (17, 4), (52, 15), (100, 26)] {
            v.draw(size, p);
        }
        assert_eq!(v.list.width, 100);
        assert_eq!((v.tree.running, v.tree.total), (2, 4));
        assert_eq!(v.tree.entries[0].node.session, "live");
        assert_eq!(v.tree.entries[1].node.label, "link");
        assert_eq!(v.tree.entries[3].node.label, "rustc.exe");
        assert_eq!(v.tree.entries[3].node.ram, Some(1.));
        assert_eq!(v.tree.entries[4].node.label, "old.exe");
        assert!(v.tree.entries[5].node.history && !v.tree.entries[5].open);
        click(&mut v, 19, 0); // Active
        assert!(v.tree.active && v.tree.entries.iter().all(|e| e.node.live));
        click(&mut v, 85, 1); // CPU heading
        assert_eq!(v.tree.entries[1].node.label, "compile");
        let y = v.list.y + 1;
        click(&mut v, 2, y);
        assert!(!v.tree.entries[1].open);
        v.tree.rebuild(&v.page.roots);
        assert_eq!(v.tree.selected, 1);
        assert!(!v.tree.entries[1].open);
        v.input(Event::Key(Key::Right.into()));
        assert!(v.tree.entries[1].open);
        v.input(Event::Key(KeyEvent::new(
            Key::Char('c'),
            KeyModifiers::CONTROL,
        )));
        assert_eq!(v.interaction.clipboard, "compile");
        assert!(
            matches!(v.input(Event::Key(Key::Enter.into())),Some(Intent::Resume(id)) if id=="live")
        );
        v.input(Event::Key(Key::Char('m').into()));
        assert_eq!(v.tree.entries[1].node.label, "link");
        v.input(Event::Key(Key::Char('a').into()));
        assert!(!v.tree.active);
        assert_eq!(v.tree.entries[0].node.session, "live");
        v.input(Event::Key(Key::End.into()));
        v.input(Event::Key(Key::Char(' ').into()));
        assert_eq!(
            v.tree.entries.last().expect("saved job").node.label,
            "previous"
        );
    }
    #[test]
    fn saved_sessions_rank_by_actual_job_time_and_missing_samples_sort_last() {
        let job = |id: &str, ts, cpu| {
            let sample = json!({"output_file":id,"command":id,"cpu":cpu});
            Node::job(id, &sample, &sample, Some((ts, 0)))
        };
        let root = |id: &str, children| Node::session(id, id, Path::new("test"), children);
        let roots = vec![
            root("stale", vec![job("older", 5, Some(8))]),
            root(
                "new",
                vec![job("low", 3, Some(1)), job("missing", 10, None)],
            ),
        ];
        let mut t = Tree::default();
        t.rebuild(&roots);
        assert_eq!(t.entries[1].node.label, "missing");
        t.sort = Sort::Cpu;
        t.expanded.insert("new".into(), true);
        t.rebuild(&roots);
        assert_eq!(t.entries[0].node.session, "stale");
        assert_eq!(t.entries[3].node.label, "low");
        assert_eq!(t.entries[t.selected].node.session, "new");
    }
}
