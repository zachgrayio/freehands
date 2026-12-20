//! Paint process rows, resource metrics and toolbar controls.
use super::{Control, Inspector, Palette, Sort, Tree};
use ratatui::{prelude::*, widgets::Block};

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
    pub(in crate::ui::inspector) fn draw_processes(&mut self, buf: &mut Buffer, p: Palette) {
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
        Line::raw(if self.view_only {
            " ←→ fold · A active/all · C CPU · M RAM · Ctrl+C interrupt · Esc chat"
        } else {
            " ←→ fold · A active/all · R recent · C CPU · M RAM · Enter open · Esc chat"
        })
        .fg(p.muted)
        .render(hint, buf);
    }
}
