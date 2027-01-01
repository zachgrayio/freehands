mod composer;
mod footer;
pub(in crate::ui) mod status;
mod title;
use super::{Activity, DOT, Ui, theme::Palette};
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

impl Ui {
    pub fn draw(
        &mut self,
        terminal: &mut super::Terminal,
        busy: Option<Activity<'_>>,
    ) -> anyhow::Result<()> {
        // Busy workers repaint on a timer but never poll idle_signal. Apply
        // appearance changes without accepting idle-only agent requests.
        #[cfg(feature = "gui")]
        if let super::Terminal::Native { panel, .. } = terminal
            && let Some(appearance) = panel.pending_appearance()
        {
            self.set_appearance(appearance);
        }
        match terminal {
            super::Terminal::Console(term, _) => {
                self.update_title(term.backend_mut(), busy.map(|a| a.start.elapsed()));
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
        busy: Option<Activity<'_>>,
        overlay: impl FnOnce(&mut Frame, Palette),
    ) -> std::io::Result<()> {
        terminal.draw_with_images(|f, graphics| {
            #[cfg(feature = "gui")]
            if let Some(size) = graphics.size {
                self.feed.image_size(size);
                if let Some(viewer) = &mut self.viewer {
                    viewer.feed.image_size(size);
                }
            }
            self.render(f, busy);
            #[cfg(feature = "gui")]
            if graphics.size.is_some() {
                graphics.hints = self.composer.hints();
            }
            let p = self.theme.palette();
            #[cfg(feature = "gui")]
            {
                graphics.base = Some(p.base);
            }
            overlay(f, p);
            // Selection reads plain cells. Even modal dialogs must finish
            // painting before we decide whether the preview is unobscured.
            if let Some(viewer) = &mut self.viewer {
                viewer.feed.paint_images(f, p, graphics);
            } else {
                self.feed.paint_images(f, p, graphics);
                self.paint_photos(f, graphics);
            }
        })
    }
    fn paint_photos(&mut self, f: &mut Frame, graphics: &mut crate::ui::host::Graphics) {
        for photo in &mut self.prompt.photos {
            if let Some(area) = photo.area.take()
                && area
                    .positions()
                    .all(|pos| f.buffer_mut()[pos].symbol() == " ")
            {
                photo
                    .preview
                    .paint(&self.feed, f, self.theme.palette(), graphics, area);
            }
        }
    }
    pub(super) fn render(&mut self, f: &mut Frame, busy: Option<Activity<'_>>) {
        self.composer.begin_frame();
        for photo in &mut self.prompt.photos {
            photo.area = None;
        }
        let p = self.theme.palette();
        if self.preferences.active() {
            self.preferences.draw(f.buffer_mut(), p);
            return;
        }
        let screen = f.area();
        f.render_widget(Block::new().bg(p.base).fg(p.text), screen);
        if let Some(viewer) = &mut self.viewer {
            viewer.draw(f, p);
            self.overlay(f, p, screen);
            return;
        }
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
        let control = busy.and_then(|a| a.control);
        let queued = self.queued(control);
        let queue_height = queued.len() as u16 + u16::from(!queued.is_empty());
        let composer =
            composer::ComposerLayout::measure(self, area, queue_height, busy.is_some(), p);
        let [body, queue, _, input, menu, footer, project] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(queue_height),
            Constraint::Length(composer.gap),
            Constraint::Length(composer.height),
            Constraint::Length(composer.menu_height()),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let body = self.drawer.draw(f, body, p);
        self.feed.set_files(&self.prompt.files);
        self.notebook.draw(&mut self.feed, f, body, p);
        composer.draw(self, f, input, menu, busy.map(|a| a.start), p);
        if self.feed.search.is_none()
            && self.feed.selected().is_none()
            && !self.notebook.composer.active()
            && (busy.is_none() || control.is_some())
        {
            let live = control.is_some_and(Control::can_steer);
            self.composer.queue(f, queue, queued, live, p);
            self.composer.buttons(f, input, control.is_some(), live, p);
        }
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
                (self.composer.priority_key(), "Steer / step"),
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
                    line.push_span(format!(" {key:<10} ").fg(p.accent));
                    line.push_span(format!("{hint:<14}").fg(p.muted));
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
            // Leave room for Auto, the bundled modes and both optional providers.
            let limit = if items.first().is_some_and(|s| s.starts_with("/code ")) {
                10
            } else {
                8
            };
            let count = (available as usize - rows.len() - 1).min(limit);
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
