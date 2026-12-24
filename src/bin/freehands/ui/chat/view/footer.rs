use super::{Color, Frame, Line, Palette, QUIT_HINT, Rect, Stylize, Ui};
use unicode_width::UnicodeWidthStr;

// Track lengths exclude labels, percentages and cost.
const MAX_TRACK: usize = 20;

impl Ui {
    pub(super) fn footer(&mut self, f: &mut Frame, area: Rect, project: Rect, p: Palette) {
        self.context.area = Rect::default();
        self.context.label = Rect::default();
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
            left = match &self.prompt.stopping {
                Some(task) => Line::from(
                    format!("Ctrl+C twice to quit · Stopping {task}")
                        .fg(p.warn)
                        .bold(),
                ),
                None => Line::from(QUIT_HINT.fg(p.warn).bold()),
            };
        }
        let warnings = !quitting && self.warnings.available();
        if warnings {
            left.push_span("  F5 warnings".fg(p.warn).bold());
        }
        let cost = if !self.show_cost || self.footer.is_empty() {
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
        let keys = if self.notebook.composer.active() {
            "Enter run · Tab complete · Esc ask"
        } else if self.feed.notebook() {
            "F4 search · Alt+↓ input"
        } else {
            "F4 search"
        };
        let pct = self.percent.min(100);
        let percent = format!("{pct}%");
        let suffix = cost.width() + 1 + percent.len();
        let reserve = keys.len() + 2 + left.width() + 2;
        let context = width
            .saturating_sub(reserve)
            .max(labels[0].width().min(width.saturating_sub(17)))
            .max(suffix + 6)
            .min(suffix + MAX_TRACK)
            .min(width);
        let right = width - context;
        let room = right.saturating_sub(2);
        if quitting && room < left.width() {
            f.render_widget(left, area);
            self.project_row(f, project, p);
            return;
        }
        if left.width() > room && warnings {
            left = Line::from("F5 warnings".fg(p.warn).bold());
        } else if left.width() > room && !self.feed.is_scrolled() {
            left = Line::from(self.model.name.as_str().fg(p.muted));
        }
        let column = |x: usize, len: usize| {
            [area, project].map(|row| Rect {
                x: row.x.saturating_add(x as u16),
                width: len as u16,
                ..row
            })
        };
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
        // Start both rows of the context column at the meter's left edge.
        let label = labels
            .into_iter()
            .find(|s| s.width() <= context)
            .unwrap_or_default();
        let bottom = column(right, label.width())[1];
        f.render_widget(label.fg(p.muted), bottom);
        self.context.label = bottom;
        let [model, path] = column(start, room - start);
        f.render_widget(left, model);
        self.project_row(f, path, p);

        let top = column(right, context)[0];
        self.context.area = top;
        let at = if self.api_context {
            self.context.limits.auto
        } else {
            self.context
                .limits
                .working_budget()
                .or(self.context.limits.auto)
        };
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
        meter.push_span(percent.bold().fg(color));
        meter.push_span(cost.fg(p.good));
        f.render_widget(meter.right_aligned(), top);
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
