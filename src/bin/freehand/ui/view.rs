use super::{Ui, theme::Palette};
use freehand::agent::Control;
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
};
use std::time::Instant;

const QUIT_HINT: &str = "Press Ctrl+C again to quit";

pub(super) fn trust(f: &mut Frame, p: Palette, path: &str, armed: bool) {
    f.render_widget(Block::new().bg(p.base), f.area());
    let area = f.area().inner(Margin::new(2, 1));
    let mut lines = vec![
        Line::from("Freehand   /   Folder trust".fg(p.accent).bold()),
        Line::default(),
        Line::from("Trust this folder?".fg(p.text).bold()),
        Line::from(path.fg(p.muted)),
        Line::default(),
        Line::from("Bash runs without a sandbox in either mode.".fg(p.warn)),
        Line::from("Trust also loads the project's instructions, skills and commands.".fg(p.muted)),
        Line::default(),
        Line::from(vec![
            " Y    ".fg(p.accent).bold(),
            "Trust this folder".fg(p.text),
        ]),
        Line::from(vec![
            " N    ".fg(p.accent).bold(),
            "Skip project instructions".fg(p.text),
        ]),
        Line::from(vec![" Esc  ".fg(p.accent).bold(), "Exit".fg(p.text)]),
    ];
    if armed {
        lines.push(Line::from(QUIT_HINT.fg(p.warn).bold()));
    }
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

impl Ui {
    pub fn draw(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        busy: Option<(&Control, Instant)>,
    ) -> anyhow::Result<()> {
        terminal.draw(|f| self.render(f, busy))?;
        Ok(())
    }
    fn render(&mut self, f: &mut Frame, busy: Option<(&Control, Instant)>) {
        let p = self.theme.palette();
        let screen = f.area();
        f.render_widget(Block::new().bg(p.base).fg(p.text), screen);
        let area = screen.inner(Margin {
            horizontal: if screen.width >= 60 { 2 } else { 0 },
            vertical: u16::from(screen.height >= 26),
        });
        let input_width = area.width.saturating_sub(6).max(1);
        let searching = self.feed.search.is_some();
        let rows = if searching {
            1
        } else {
            self.prompt.rows(input_width)
        };
        let h = rows.clamp(1, 8.min((area.height as usize / 3).max(1))) as u16;
        let activity = self.activity(busy, p);
        let reserved = h + 4 + activity.len() as u16;
        let options = self.options(p, area.width, area.height.saturating_sub(reserved + 2));
        let [body, status, input, menu, footer, project] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(activity.len() as u16),
            Constraint::Length(h + 2),
            Constraint::Length(options.len() as u16),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let gap = u16::from(body.height > 3 && busy.is_none() && screen.height > 24);
        self.feed.draw(
            f,
            Rect {
                height: body.height - gap,
                ..body
            },
            p,
        );
        f.render_widget(Paragraph::new(activity), status);
        let border = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(p.edge);
        let inner = border.inner(input).inner(Margin::new(1, 0));
        f.render_widget(border, input);
        let [caret, editor] =
            Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(inner);
        let picking = self.feed.selected().is_some();
        let (marker, field) = match &mut self.feed.search {
            Some(search) => ("/", &mut search.editor),
            None => ("▸", &mut self.prompt.area),
        };
        f.render_widget(marker.fg(p.accent).bold(), caret);
        field.set_style(Style::new().fg(p.text));
        field.set_placeholder_style(Style::new().fg(p.muted));
        field.set_cursor_style(if picking {
            Style::default()
        } else {
            Style::new().bg(p.accent).fg(p.base)
        });
        f.render_widget(&*field, editor);
        f.render_widget(Paragraph::new(options), menu);
        self.footer(f, footer.inner(Margin::new(1, 0)), p);
        self.project_row(f, project.inner(Margin::new(1, 0)), p);
        self.overlay(f, p);
    }

    fn footer(&self, f: &mut Frame, area: Rect, p: Palette) {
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
            return;
        }
        if self.feed.selected().is_some() {
            f.render_widget(
                "↑↓ Message · Enter copy · Esc cancel".fg(p.accent).bold(),
                area,
            );
            return;
        }
        let width = area.width as usize;
        let pct = self.percent.min(100);
        let color = match pct {
            0..65 => p.accent,
            65..85 => p.warn,
            _ => p.error,
        };
        let mut right = Line::default();
        let mut left = Line::from(self.route.as_str().fg(p.muted));
        let hint = "    F3 search · ? keys";
        let cost = if self.footer.is_empty() {
            String::new()
        } else {
            format!("  {}", self.footer)
        };
        // Keep the memory mode with the context meter, even when the model
        // name crowds out the shortcuts or the bar.
        let label = match (self.api_context, width) {
            (true, 56..) => "🧠 API-managed context ",
            (false, 56..) => "🧠 self-managed context ",
            (true, 32..) => "🧠 API ",
            (false, 32..) => "🧠 self ",
            _ => "",
        };
        right.push_span(label.fg(p.muted));
        let room = width.saturating_sub(left.width() + right.width() + cost.chars().count() + 7);
        let hint = hint.fg(p.muted);
        let cells = if room >= hint.width() + 10 {
            let cells = room - hint.width();
            left.push_span(hint);
            cells
        } else {
            room
        }
        .min(32);
        if cells >= 8 {
            let used = (cells * pct as usize + 50) / 100;
            right.push_span("━".repeat(used).fg(color));
            right.push_span("━".repeat(cells - used).fg(p.edge));
            right.push_span(" ");
        }
        right.push_span(format!("{pct}%").bold().fg(color));
        right.push_span(cost.fg(p.good));
        let [l, r] =
            Layout::horizontal([Constraint::Min(0), Constraint::Length(right.width() as u16)])
                .areas(area);
        if l.width as usize <= left.width() {
            left = Line::from(
                self.route
                    .split(" · ")
                    .next()
                    .unwrap_or_default()
                    .fg(p.muted),
            );
        }
        if self.feed.is_scrolled() {
            left = Line::from("↓ Ctrl+End · latest".fg(p.accent));
        }
        if self.prompt.quit_armed() {
            left = Line::from(QUIT_HINT.fg(p.warn).bold());
            if left.width() > l.width as usize {
                f.render_widget(left, area);
                return;
            }
        }
        f.render_widget(left, l);
        f.render_widget(right.right_aligned(), r);
    }

    fn activity(&self, busy: Option<(&Control, Instant)>, p: Palette) -> Vec<Line<'static>> {
        let Some((c, start)) = busy else {
            return vec![];
        };
        let phase = if self
            .feed
            .waiting
            .is_some_and(|t| t.elapsed().as_secs() >= 5)
        {
            format!("Waiting for {}…", self.host)
        } else {
            self.feed.phase.clone()
        };
        if self.feed.search.is_some() {
            return vec![Line::from(vec![
                " ● ".fg(p.accent),
                phase.fg(p.text),
                " · Ctrl+C stop".fg(p.muted),
            ])];
        }
        let mut lines = vec![
            Line::from(" ┆".fg(p.edge)),
            Line::from(vec![
                " ● ".fg(p.accent),
                phase.fg(p.text),
                format!(
                    "  {}s · ↓ ~{} tokens · Esc stop",
                    start.elapsed().as_secs(),
                    self.feed.bytes / 4
                )
                .fg(p.muted),
            ]),
        ];
        for q in c.previews() {
            let label = if self.plan { "next step" } else { "steer" };
            lines.push(Line::from(vec![
                "   ↳ ".fg(p.accent),
                super::feed::clean(&q).fg(p.text),
                format!("  · {label} · ↑ recall").fg(p.muted),
            ]));
        }
        lines
    }
    fn options(&self, p: Palette, width: u16, available: u16) -> Vec<Line<'static>> {
        let mut rows = Vec::new();
        if available < 2 || self.feed.search.is_some() {
            return rows;
        }
        if self.prompt.help {
            let keys = [
                ("/", "Commands"),
                ("@", "Files"),
                ("Tab", "Complete"),
                ("↑ ↓", "Select"),
                ("Enter", "Send"),
                ("Alt+Enter", "New line"),
                ("Esc", "Cancel"),
                ("↑", "Recall queued"),
                ("Drag", "Copy text"),
                ("/copy", "Copy message"),
                ("F3", "Search chat"),
                ("PgUp/Dn", "Scroll"),
                ("Ctrl+End", "Latest"),
                ("Ctrl+C", "Stop / 2× quit"),
                ("Ctrl+Q", "Quit"),
                ("?", "Hide shortcuts"),
            ];
            let columns = (width as usize / 26).clamp(1, 3);
            rows.push(Line::from(" Shortcuts".bold().fg(p.text)));
            for group in keys.chunks(columns) {
                let mut line = Line::default();
                for &(key, hint) in group {
                    line.push_span(format!(" {key:<10}").fg(p.accent));
                    line.push_span(format!("{hint:<15}").fg(p.muted));
                }
                rows.push(line);
            }
            rows.truncate(available as usize);
        } else if !self.prompt.menu.is_empty() {
            let items = &self.prompt.menu;
            let idx = self.prompt.index;
            if available > 4 {
                rows.push(Line::default())
            }
            let count = (available as usize - rows.len() - 1).min(8);
            let top = (idx + 1).saturating_sub(count);
            for (i, item) in items.iter().enumerate().skip(top).take(count) {
                let selected = i == idx;
                let mut line = Line::default();
                let label = if selected { " › " } else { "   " };
                let name = if width >= 40 {
                    format!("{label}{item:<16}")
                } else {
                    format!("{label}{item}")
                };
                line.push_span(name.fg(if selected { p.accent } else { p.text }));
                if width >= 40 {
                    line.push_span(self.prompt.describe(item).fg(p.muted))
                }
                if selected {
                    line = line.bg(p.panel).bold()
                }
                rows.push(line);
            }
            rows.push(Line::from(
                format!(
                    " {} of {}  ·  ↑↓ navigate  ·  Enter select  ·  Esc close",
                    idx + 1,
                    items.len()
                )
                .fg(p.muted),
            ));
        }
        rows
    }
}

#[cfg(test)]
mod tests;
