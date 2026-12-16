use super::{Ui, theme::Palette};
use freehand::agent::Control;
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

// Count completed TUI draws, not model events or terminal display refreshes.
#[derive(Default)]
pub(super) struct DrawRate(VecDeque<Instant>);

impl DrawRate {
    pub(super) fn fps(&mut self, now: Instant) -> Option<u32> {
        while self
            .0
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(1))
        {
            self.0.pop_front();
        }
        if self.0.len() < 3 {
            return None;
        }
        let span = self.0.back()?.duration_since(*self.0.front()?);
        // A pair of near-simultaneous startup frames isn't a useful rate.
        (span >= Duration::from_millis(250))
            .then(|| ((self.0.len() - 1) as f64 / span.as_secs_f64()).round() as u32)
    }
}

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
        self.draw_rate.0.push_back(Instant::now());
        Ok(())
    }
    pub(super) fn render(&mut self, f: &mut Frame, busy: Option<(&Control, Instant)>) {
        let p = self.theme.palette();
        let screen = f.area();
        f.render_widget(Block::new().bg(p.base).fg(p.text), screen);
        let mut area = screen.inner(Margin::new(if screen.width >= 60 { 2 } else { 0 }, 0));
        if screen.height >= 26 {
            area.y += 1;
            area.height -= 1;
        }
        // Keep the footer rows together, with the margin below the path.
        area.height -= u16::from(screen.height >= 12);
        let padding = if area.width >= 32 { 3 } else { 1 };
        // Two border cells and two cells for the prompt marker.
        let input_width = area.width.saturating_sub(4 + 2 * padding).max(1);
        let searching = self.feed.search.is_some();
        let rows = if searching {
            1
        } else {
            self.prompt.rows(input_width)
        };
        let h = rows.clamp(1, 8.min((area.height as usize / 3).max(1))) as u16;
        let queued = self.queued(busy, p);
        // The two-column /help sheet and its prompt need 18 rows at 80×24.
        let reserve = if self.feed.showing_help() { 18 } else { 10 };
        let spare = area
            .height
            .saturating_sub(h + 4 + queued.len() as u16 + reserve);
        let inset = u16::from(spare >= 3);
        let gap = (spare - 2 * inset).min(2);
        let input_height = h + 2 + 2 * inset;
        let reserved = input_height + gap + queued.len() as u16 + 2;
        let options = self.options(p, area.width, area.height.saturating_sub(reserved + 2));
        let [body, queue, _, input, menu, footer, project] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(queued.len() as u16),
            Constraint::Length(gap),
            Constraint::Length(input_height),
            Constraint::Length(options.len() as u16),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        self.feed.draw(f, body, p);
        f.render_widget(Paragraph::new(queued), queue);
        let border = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(p.edge);
        let inner = border.inner(input).inner(Margin::new(padding, inset));
        f.render_widget(border, input);
        let left = self.connection_badge(f, input, p);
        if let Some((_, start)) = busy {
            self.activity(f, left, start, p);
        }
        let [caret, editor] =
            Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(inner);
        let picking = self.feed.selected().is_some();
        let (marker, field) = match &mut self.feed.search {
            Some(search) => ("/", &mut search.editor),
            None => ("▸", &mut self.prompt.area),
        };
        f.render_widget(marker.fg(p.accent).bold(), caret);
        field.set_style(Style::new().fg(p.text));
        field.set_selection_style(Style::new().bg(p.accent).fg(p.base));
        field.set_placeholder_style(Style::new().fg(p.muted));
        field.set_cursor_style(if picking {
            Style::default()
        } else {
            Style::new().bg(p.accent).fg(p.base)
        });
        f.render_widget(&*field, editor);
        f.render_widget(Paragraph::new(options), menu);
        let meter_x = self.footer(f, footer.inner(Margin::new(1, 0)), p);
        self.project_row(f, project.inner(Margin::new(1, 0)), meter_x, p);
        self.overlay(f, p);
    }

    fn footer(&self, f: &mut Frame, area: Rect, p: Palette) -> Option<u16> {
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
            return None;
        }
        if self.feed.selected().is_some() {
            f.render_widget(
                "↑↓ Message · Enter copy · Esc cancel".fg(p.accent).bold(),
                area,
            );
            return None;
        }
        let width = area.width as usize;
        let pct = self.percent.min(100);
        let color = match pct {
            0..65 => p.accent,
            65..85 => p.warn,
            _ => p.error,
        };
        let mut right = Line::default();
        let mut left = Line::from(vec![
            self.model.name.as_str().fg(p.muted),
            " ".into(),
            self.model.effort.as_str().fg(p.text),
        ]);
        let hint = "    F3 search · ? keys";
        let cost = if self.footer.is_empty() {
            String::new()
        } else {
            format!("  {}", self.footer)
        };
        // Keep a useful meter above the context label. Shortcuts use only
        // the space left after the meter, percentage and cost.
        let room = width.saturating_sub(cost.chars().count() + 7);
        let cells = room
            .saturating_sub(left.width())
            .clamp(12, 32)
            .min(room.saturating_sub(12));
        let hint = hint.fg(p.muted);
        if left.width() + hint.width() + cells <= room {
            left.push_span(hint);
        }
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
            left = Line::from(self.model.name.as_str().fg(p.muted));
        }
        if self.feed.is_scrolled() {
            left = Line::from("↓ Ctrl+End · latest".fg(p.accent));
        }
        if self.prompt.quit_armed() {
            left = Line::from(QUIT_HINT.fg(p.warn).bold());
            if left.width() > l.width as usize {
                f.render_widget(left, area);
                return None;
            }
        }
        f.render_widget(left, l);
        f.render_widget(right.right_aligned(), r);
        (cells >= 8).then_some(r.x)
    }

    fn activity(&self, f: &mut Frame, area: Rect, start: Instant, p: Palette) {
        if area.width < 5 {
            return;
        }
        let phase = if self
            .feed
            .waiting
            .is_some_and(|t| t.elapsed().as_secs() >= 5)
        {
            format!("Waiting for {}…", self.host)
        } else {
            self.feed.phase.clone()
        };
        let mut line = Line::from(vec![" ● ".fg(p.accent), phase.fg(p.text)]);
        let elapsed = start.elapsed().as_secs();
        let stop = if self.feed.search.is_some() {
            " · Ctrl+C stop"
        } else {
            " · Esc stop"
        };
        for span in [
            format!("  {elapsed}s").fg(p.muted),
            format!(" · ↓ ~{} tokens", self.feed.bytes / 4).fg(p.muted),
            stop.fg(p.muted),
        ] {
            if line.width() + span.width() >= usize::from(area.width) {
                break;
            }
            line.push_span(span);
        }
        line.push_span(" ");
        f.render_widget(line, area);
    }

    fn queued(&self, busy: Option<(&Control, Instant)>, p: Palette) -> Vec<Line<'static>> {
        let Some((c, _)) = busy else { return vec![] };
        if self.feed.search.is_some() {
            return vec![];
        }
        let mut lines = Vec::new();
        for q in c.previews() {
            if lines.is_empty() {
                lines.push(Line::default());
            }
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
                ("Ctrl+A", "Select draft"),
                ("Ctrl+X", "Cut selection"),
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
