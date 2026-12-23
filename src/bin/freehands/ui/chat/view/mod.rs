mod footer;
pub(in crate::ui) mod status;
mod title;
use super::{DOT, Ui, theme::Palette};
use freehands::agent::Control;
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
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
        Line::from("Freehands   /   Folder trust".fg(p.accent).bold()),
        Line::default(),
        Line::from("Trust this folder?".fg(p.text).bold()),
        Line::from(path.fg(p.muted)),
        Line::default(),
        Line::from("Tools run without a sandbox in either mode.".fg(p.warn)),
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

use crate::ui::shared::composer::{composer_border, style_composer};
impl Ui {
    pub fn draw(
        &mut self,
        terminal: &mut super::Terminal,
        busy: Option<(&Control, Instant)>,
    ) -> anyhow::Result<()> {
        // Busy workers repaint on a timer but never poll idle_signal. Apply
        // appearance changes without accepting idle-only agent requests.
        #[cfg(feature = "gui")]
        if let super::Terminal::Native { panel, .. } = terminal
            && let Some(theme) = panel.pending_theme()
        {
            self.theme = theme;
        }
        match terminal {
            super::Terminal::Console(term, _) => {
                self.update_title(term.backend_mut(), busy.map(|(_, start)| start.elapsed()));
                self.update_status(term.backend_mut(), busy.is_some());
            }
            #[cfg(feature = "gui")]
            super::Terminal::Native { .. } => {}
        }
        self.draw_overlaid(terminal, busy, |_, _| {})?;
        self.draw_rate.0.push_back(Instant::now());
        Ok(())
    }
    pub(super) fn draw_overlaid(
        &mut self,
        terminal: &mut super::Terminal,
        busy: Option<(&Control, Instant)>,
        overlay: impl FnOnce(&mut Frame, Palette),
    ) -> std::io::Result<()> {
        terminal.draw_with_images(|f, graphics| {
            #[cfg(feature = "gui")]
            if let Some(size) = graphics.size {
                self.feed.image_size(size);
            }
            self.render(f, busy);
            let p = self.theme.palette();
            overlay(f, p);
            // Selection reads plain cells. Even modal dialogs must finish
            // painting before we decide whether the preview is unobscured.
            self.feed.paint_images(f, p, graphics);
        })
    }
    pub(super) fn render(&mut self, f: &mut Frame, busy: Option<(&Control, Instant)>) {
        let p = self.theme.palette();
        if self.preferences.active() {
            self.preferences.draw(f.buffer_mut(), p);
            return;
        }
        let screen = f.area();
        f.render_widget(Block::new().bg(p.base).fg(p.text), screen);
        if self.warnings.open {
            self.warnings.draw(f, p);
            self.overlay(f, p, self.warnings.body);
            return;
        }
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
        let body = self.drawer.draw(f, body, p);
        self.feed.draw(f, body, p);
        f.render_widget(Paragraph::new(queued), queue);
        let border = composer_border(p);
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
        style_composer(field, p, picking);
        f.render_widget(&*field, editor);
        f.render_widget(Paragraph::new(options), menu);
        let inset = Margin::new(1, 0);
        self.footer(f, footer.inner(inset), project.inner(inset), p);
        self.overlay(f, p, screen);
        self.draw_context(f, p);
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
        let mut line = Line::from(vec![format!(" {DOT} ").fg(p.accent), phase.fg(p.text)]);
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
        let steering = c.previews();
        let active = if self.http { "next step" } else { "steer" };
        let queued = self
            .followups
            .iter()
            .skip(self.followups.len().saturating_sub(3 - steering.len()))
            .map(|s| {
                (
                    s.chars().take(160).take_while(|c| *c != '\n').collect(),
                    "queued",
                )
            });
        for (q, label) in queued.chain(steering.into_iter().map(|q| (q, active))) {
            if lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(Line::from(vec![
                "   ↳ ".fg(p.accent),
                super::feed::clean(&q).fg(p.text),
                format!("  · {label} · Alt+↑ recall").fg(p.muted),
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
                ("Enter", "Send / queue"),
                ("Ctrl+Enter", "Steer"),
                ("Alt+Enter", "New line"),
                ("Esc", "Cancel"),
                ("Alt+↑", "Recall queued"),
                ("Drag", "Copy text"),
                ("Ctrl+A", "Select draft"),
                ("Ctrl+X", "Cut selection"),
                ("↑ /copy", "Copy message"),
                ("F1–3", "Self / peer / next"),
                ("F4", "Search chat"),
                ("PgUp/Dn", "Scroll"),
                ("Ctrl+End", "Latest"),
                ("Ctrl+C", "Stop, then 2× quit"),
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
