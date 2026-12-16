use super::*;
use crate::ui::feed::clean;
use unicode_width::UnicodeWidthStr;

impl Ui {
    pub(super) fn footer(&self, f: &mut Frame, area: Rect, project: Rect, p: Palette) {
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
        let suffix = cost.width() + 5; // gap, 100%, cost
        let width = usize::from(area.width);
        let min_context = (suffix + 8).min(width.saturating_sub(14)).max(suffix);
        if quitting && width < left.width() + min_context + 2 {
            f.render_widget(left, area);
            self.project_row(f, project, p);
            return;
        }
        let room = width.saturating_sub(min_context + 2);
        if left.width() > room && !self.feed.is_scrolled() {
            left = Line::from(self.model.name.as_str().fg(p.muted));
        }
        let name = left.width().max(self.project.width().min(28)).min(room);
        // Reserve the ends first. Each optional column costs two separator
        // cells. At narrow widths retain actual readings before shortcuts.
        let mut extra = room - name;
        let active = self.running.is_some();
        let mut stats = if active && extra >= 12 { 10 } else { 0 };
        extra -= span(stats);
        let mut cmd = if active && extra >= 9 { 7 } else { 0 };
        extra -= span(cmd);
        let keys = if extra >= 11 { 9 } else { 0 };
        extra -= span(keys);
        let mut context = min_context;
        grow(&mut context, 23, &mut extra);
        if stats > 0 {
            grow(&mut stats, 18, &mut extra);
        }
        if cmd > 0 {
            grow(&mut cmd, 32, &mut extra);
        }
        grow(&mut context, suffix + 32, &mut extra);

        let column = |x: usize, len: usize| {
            [area, project].map(|row| Rect {
                x: row.x.saturating_add(x as u16),
                width: len as u16,
                ..row
            })
        };
        let [top, bottom] = column(0, name);
        f.render_widget(left, top);
        self.project_row(f, bottom, p);
        let mut x = name + 2;
        if keys > 0 {
            let [top, bottom] = column(x, keys);
            f.render_widget("F3 search".fg(p.muted), top);
            f.render_widget("? keys".fg(p.muted), bottom);
            x += span(keys);
        }
        if let Some(run) = &self.running {
            if cmd > 0 {
                let [_, bottom] = column(x, cmd);
                let text = clean(&run.command);
                let line = Line::from(vec!["⚙ ".fg(p.muted), text.fg(p.text)]);
                let mut label = bottom;
                if line.width() > cmd {
                    label.width -= 1;
                    f.render_widget(
                        "…".fg(p.muted),
                        Rect {
                            x: label.right(),
                            width: 1,
                            ..bottom
                        },
                    );
                }
                f.render_widget(line, label);
            }
            if stats > 0 {
                let [top, bottom] = column(width - context - 2 - stats, stats);
                f.render_widget(resource("CPU", run.cpu, stats, p.warn, p.edge), top);
                f.render_widget(resource("RAM", run.ram, stats, p.good, p.edge), bottom);
            }
        }
        let [top, bottom] = column(width.saturating_sub(context), context.min(width));
        let pct = self.percent.min(100);
        let color = match pct {
            0..65 => p.accent,
            65..85 => p.warn,
            _ => p.error,
        };
        let mut meter = Line::default();
        let cells = context - suffix;
        if cells >= 6 {
            bar(&mut meter, cells, pct as f64, color, p.edge);
        }
        meter.push_span(format!("{pct}%").bold().fg(color));
        meter.push_span(cost.fg(p.good));
        f.render_widget(meter.right_aligned(), top);
        let labels = if self.api_context {
            ["API-managed context 🧠", "API 🧠"]
        } else {
            ["self-managed context 🧠", "self 🧠"]
        };
        if let Some(label) = labels
            .into_iter()
            .find(|s| s.width() <= bottom.width as usize)
        {
            f.render_widget(Line::from(label.fg(p.muted)).right_aligned(), bottom);
        }
    }

    fn project_row(&self, f: &mut Frame, area: Rect, p: Palette) {
        f.render_widget(
            Line::from(self.project.as_str().fg(p.warn)).alignment(
                if self.project.width() > area.width as usize {
                    Alignment::Right
                } else {
                    Alignment::Left
                },
            ),
            area,
        );
    }
}

fn span(cells: usize) -> usize {
    if cells == 0 { 0 } else { cells + 2 }
}

fn grow(width: &mut usize, target: usize, extra: &mut usize) {
    let n = target.saturating_sub(*width).min(*extra);
    *width += n;
    *extra -= n;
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
    if width >= 14 {
        bar(&mut line, width - 10, pct.unwrap_or(0.0), color, edge);
    }
    let text = match pct {
        None => "—".into(),
        Some(p) if p > 0.0 && p < 0.05 => "<0.1%".into(),
        Some(p) if p < 99.95 => format!("{p:.1}%"),
        Some(_) => "100%".into(),
    };
    line.push_span(format!("{text:>5}").bold().fg(color));
    line
}
