use super::{Color, DOT, Frame, Line, Palette, QUIT_HINT, Rect, Stylize, Ui};
use crate::ui::feed::clean;
use unicode_width::UnicodeWidthStr;

impl Ui {
    pub(super) fn footer(&mut self, f: &mut Frame, area: Rect, project: Rect, p: Palette) {
        self.context.area = Rect::default();
        if let Some(search) = &self.feed.search {
            let count = match search.count() {
                0 => "No matches".to_string(),
                1 => "1 message".to_string(),
                n => format!("{n} messages"),
            };
            f.render_widget(
                Line::from(vec![
                    "Search  ".fg(p.accent).bold(),
                    count.fg(p.text),
                    " · Esc close · ↑↓ scroll".fg(p.muted),
                ]),
                area,
            );
            self.project_row(f, project, p);
            return;
        }
        if self.feed.selected().is_some() {
            f.render_widget(
                "↑↓ Message · Enter copy · Esc cancel".fg(p.accent).bold(),
                area,
            );
            self.project_row(f, project, p);
            return;
        }
        let mut left = Line::from(vec![
            self.model.name.as_str().fg(p.muted),
            " ".into(),
            self.model.effort.as_str().fg(p.text),
        ]);
        if self.feed.is_scrolled() {
            left = Line::from("↓ Ctrl+End · latest".fg(p.accent));
        }
        let quitting = self.prompt.quit_armed();
        if quitting {
            left = Line::from(QUIT_HINT.fg(p.warn).bold());
        }
        let cost = if self.footer.is_empty() {
            String::new()
        } else {
            format!("  {}", self.footer)
        };
        let width = usize::from(area.width);
        let labels = if self.api_context {
            ["API-managed context 🧠", "API 🧠"]
        } else {
            ["self-managed context 🧠", "self 🧠"]
        };
        // Use the label itself as the meter width. Reserve three digits so
        // neither the bar nor its neighbours move at 10% and 100%.
        let suffix = cost.width() + 5;
        let context = labels[0]
            .width()
            .min(width.saturating_sub(17))
            .max(suffix + 6)
            .min(width);
        let right = width - context;
        let room = right.saturating_sub(2);
        if quitting && room < left.width() {
            f.render_widget(left, area);
            self.project_row(f, project, p);
            return;
        }
        if left.width() > room && !self.feed.is_scrolled() {
            left = Line::from(self.model.name.as_str().fg(p.muted));
        }
        let column = |x: usize, len: usize| {
            [area, project].map(|row| Rect {
                x: row.x.saturating_add(x as u16),
                width: len as u16,
                ..row
            })
        };
        let keys = "F4 search";
        let start = if room >= keys.len() + 2 + left.width() {
            let [top, bottom] = column(0, keys.len());
            f.render_widget(keys.fg(p.muted), top);
            if self.drawer.count() > 0 {
                f.render_widget(
                    format!("F2 · {} 👥", self.drawer.count()).fg(p.accent),
                    bottom,
                );
            } else {
                f.render_widget("? keys".fg(p.muted), bottom);
            }
            keys.len() + 2
        } else {
            0
        };
        // Shrink the path and the two bars together. Below three bar cells
        // per resource, hide the process as a unit and return room to the path.
        let available = room - start;
        let min_process = 2 * 13 + 2;
        let name = if available >= left.width() + 2 + min_process {
            let spare = available - left.width() - 2 - min_process;
            self.project
                .width()
                .clamp(left.width(), left.width() + spare / 2)
        } else {
            available
        };
        let [top, bottom] = column(start, name);
        f.render_widget(left, top);
        self.project_row(f, bottom, p);
        let x = start + name + 2;
        let middle = room.saturating_sub(x);
        if let Some(run) = &self.running
            && middle >= min_process
        {
            let cpu = (middle - 2) / 2;
            let ram = middle - 2 - cpu;
            let yellow = if run.finished { p.muted } else { p.warn };
            let green = if run.finished { p.muted } else { p.good };
            f.render_widget(
                resource("CPU", run.cpu, cpu, yellow, p.edge),
                column(x, cpu)[0],
            );
            f.render_widget(
                resource("RAM", run.ram, ram, green, p.edge),
                column(x + cpu + 2, ram)[0],
            );
            let [_, mut label] = column(x, middle);
            let line = Line::from(format!("{DOT} {}", clean(&run.command))).fg(yellow);
            if line.width() > middle {
                label.width -= 1;
                f.render_widget(
                    "…".fg(yellow),
                    Rect {
                        x: label.right(),
                        width: 1,
                        ..label
                    },
                );
            }
            f.render_widget(line, label);
        }
        let [top, bottom] = column(right, context);
        self.context.area = top.union(bottom);
        let at = if self.api_context {
            self.context.limits.auto
        } else {
            self.context
                .limits
                .working_budget()
                .or(self.context.limits.auto)
        };
        let pct = self.percent.min(100);
        let color = match pct {
            0..65 if at.is_none_or(|n| self.context.used < n) => p.accent,
            0..85 => p.warn,
            _ => p.error,
        };
        let mut meter = Line::default();
        let cells = context.saturating_sub(suffix);
        if cells >= 6 {
            if let Some(n) = at.filter(|&n| n < self.window) {
                let pos = (cells as f64 * n as f64 / self.window as f64).round() as usize;
                let marker = pos.clamp(1, cells - 2);
                let used =
                    (cells as f64 * self.context.used as f64 / self.window as f64).round() as usize;
                for i in 0..cells {
                    meter.push_span(if i == marker {
                        "┃".fg(p.warn).bold()
                    } else if i < used {
                        "━".fg(color)
                    } else {
                        "━".fg(p.edge)
                    });
                }
                meter.push_span(" ");
            } else {
                bar(&mut meter, cells, pct as f64, color, p.edge);
            }
        }
        meter.push_span(format!("{pct:>3}%").bold().fg(color));
        meter.push_span(cost.fg(p.good));
        f.render_widget(meter.right_aligned(), top);
        if let Some(label) = labels.into_iter().find(|s| s.width() <= context) {
            f.render_widget(Line::from(label.fg(p.muted)).right_aligned(), bottom);
        }
    }

    fn project_row(&self, f: &mut Frame, mut area: Rect, p: Palette) {
        let mut path = Line::from(self.project.as_str().fg(p.warn));
        if !area.is_empty() && self.project.width() > usize::from(area.width) {
            f.render_widget("…".fg(p.warn), Rect { width: 1, ..area });
            area.x += 1;
            area.width -= 1;
            path = path.right_aligned();
        }
        f.render_widget(path, area);
    }
}

fn bar(line: &mut Line<'static>, cells: usize, pct: f64, color: Color, edge: Color) {
    let used = (cells as f64 * pct.clamp(0.0, 100.0) / 100.0).round() as usize;
    line.push_span("━".repeat(used).fg(color));
    line.push_span("━".repeat(cells - used).fg(edge));
    line.push_span(" ");
}

fn resource(
    label: &'static str,
    pct: Option<f64>,
    width: usize,
    color: Color,
    edge: Color,
) -> Line<'static> {
    let mut line = Line::from(vec![label.fg(color), " ".into()]);
    bar(&mut line, width - 10, pct.unwrap_or(0.0), color, edge);
    let text = match pct {
        None => "—".into(),
        Some(p) if p > 0.0 && p < 0.05 => "<0.1%".into(),
        Some(p) if p < 99.95 => format!("{p:.1}%"),
        Some(_) => "100%".into(),
    };
    line.push_span(format!("{text:>5}").bold().fg(color));
    line
}
