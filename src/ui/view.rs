use super::{Control, Ui, theme::Palette};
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
            vertical: u16::from(screen.height >= 14),
        });
        let input_width = area.width.saturating_sub(6).max(1);
        let rows = Paragraph::new(self.prompt.area.lines().join("\n") + " ")
            .wrap(Wrap { trim: false })
            .line_count(input_width);
        let h = rows.clamp(1, 8.min((area.height as usize / 3).max(1))) as u16;
        let activity = self.activity(busy, p);
        let reserved = h + 3 + activity.len() as u16;
        let options = self.options(p, area.width, area.height.saturating_sub(reserved + 2));
        let [body, status, input, menu, footer] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(activity.len() as u16),
            Constraint::Length(h + 2),
            Constraint::Length(options.len() as u16),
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
        f.render_widget("▸".fg(p.accent).bold(), caret);
        self.prompt.area.set_style(Style::new().fg(p.text));
        self.prompt
            .area
            .set_placeholder_style(Style::new().fg(p.muted));
        self.prompt
            .area
            .set_cursor_style(Style::new().bg(p.accent).fg(p.base));
        f.render_widget(&self.prompt.area, editor);
        f.render_widget(Paragraph::new(options), menu);
        self.footer(f, footer.inner(Margin::new(1, 0)), p);
    }

    fn footer(&self, f: &mut Frame, area: Rect, p: Palette) {
        let width = area.width as usize;
        let pct = self.percent.min(100);
        let color = match pct {
            0..65 => p.accent,
            65..85 => p.warn,
            _ => p.error,
        };
        let mut right = Line::default();
        let mut left = Line::from(self.route.as_str().fg(p.muted));
        let hint = "    ? for shortcuts";
        let cost = if self.footer.is_empty() {
            String::new()
        } else {
            format!("  {}", self.footer)
        };
        // Reserve cost and percentage first. Collapse the hint and bar before clipping the model.
        let room = width.saturating_sub(left.width() + cost.chars().count() + 16);
        let hint_fits = room >= hint.len() + 10;
        if hint_fits {
            left.push_span(hint.fg(p.muted))
        }
        let cells = room
            .saturating_sub(if hint_fits { hint.len() } else { 0 })
            .min(32);
        if width >= 52 {
            right.push_span("context ".fg(p.muted))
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
        for q in c.queued().iter().rev().take(3).rev() {
            let label = if self.plan { "next step" } else { "steer" };
            lines.push(Line::from(vec![
                "   ↳ ".fg(p.accent),
                q.lines().next().unwrap_or_default().to_string().fg(p.text),
                format!("  · {label} · ↑ recall").fg(p.muted),
            ]));
        }
        lines
    }
    fn options(&self, p: Palette, width: u16, available: u16) -> Vec<Line<'static>> {
        let mut rows = Vec::new();
        if available < 2 {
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
mod tests {
    use super::*;
    use crate::ui::Theme;
    use ratatui::backend::TestBackend;

    fn snapshot(ui: &mut Ui, width: u16, height: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
        t.draw(|f| ui.render(f, None)).unwrap();
        let frame = t.backend().buffer();
        let text = frame
            .content
            .chunks(width as usize)
            .map(|line| line.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        println!("{text}");
        text
    }
    fn sample() -> Ui {
        let mut ui = Ui {
            footer: "$0.023".into(),
            percent: 42,
            route: "gpt-6.3-astra · medium · self · API WS".into(),
            ..Ui::default()
        };
        ui.prompt.set("");
        ui.feed.banner(&ui.route, "~/projects/freehand", true);
        ui.feed.user("List files");
        ui.feed.tool("List project files  0.1s");
        ui.feed
            .markdown("Found `Cargo.toml` and **src**.\n\n```rust\nfn main() {}\n```");
        ui.feed.line("╰─ ✓ Worked for 1s");
        ui
    }
    #[test]
    fn quit_hint_takes_priority_even_on_narrow_terminals() {
        let mut ui = sample();
        ui.prompt.quit_until =
            Some(tokio::time::Instant::now() + std::time::Duration::from_secs(3));
        for width in [32, 80] {
            assert!(snapshot(&mut ui, width, 24).contains(QUIT_HINT));
        }
        ui.prompt.quit_until = Some(tokio::time::Instant::now());
        assert!(!snapshot(&mut ui, 80, 24).contains(QUIT_HINT));
    }
    #[test]
    fn live_usage_can_fall_while_cost_increases() {
        let mut ui = sample();
        ui.window = 272_000;
        for (context, cost, expected) in [(260000, 0.1, "95%  $0.100"), (4300, 0.12, "1%  $0.120")]
        {
            ui.event(freehand::agent::Event::Usage {
                context,
                cost: Some(cost),
            });
            assert!(snapshot(&mut ui, 80, 24).contains(expected));
        }
    }
    #[test]
    fn layout_fits_and_right_aligns_cost() {
        let mut ui = sample();
        for w in [108, 80, 40] {
            let s = snapshot(&mut ui, w, 26);
            assert!(s.contains("╭─") && s.contains("╰─"));
            let row = s.lines().find(|l| l.contains("42%")).unwrap();
            assert!(row.ends_with(if w >= 60 { "$0.023   " } else { "$0.023 " }));
        }
    }
    #[test]
    fn command_help_picker_and_multiline_input() {
        let mut ui = sample();
        ui.feed.command("/help");
        ui.feed.help();
        let s = snapshot(&mut ui, 80, 24);
        assert!(s.contains("▸ /help") && s.contains("Choose a model"));
        ui.prompt.set("/");
        ui.prompt.suggest();
        let s = snapshot(&mut ui, 80, 24);
        assert!(s.contains("Enter select") && s.contains("Show commands"));
        ui.prompt
            .set("A long line with enough words to wrap on the next row\nExplicit second line");
        let s = snapshot(&mut ui, 40, 20);
        assert!(s.contains("A long line") && s.contains("Explicit second line"));
    }
    #[test]
    fn code_has_flat_theme_background_and_usage_warns() {
        let mut ui = sample();
        for theme in [Theme::Slate, Theme::Grove, Theme::Paper] {
            ui.theme = theme;
            let p = theme.palette();
            for (pct, expected) in [(0, p.accent), (65, p.warn), (85, p.error)] {
                ui.percent = pct;
                let mut t = Terminal::new(TestBackend::new(108, 30)).unwrap();
                t.draw(|f| ui.render(f, None)).unwrap();
                let cells = &t.backend().buffer().content;
                let code = cells.iter().find(|c| c.symbol() == "{").unwrap();
                assert_eq!(code.bg, p.base);
                assert_eq!(code.fg, p.code);
                assert_eq!(
                    cells.iter().find(|c| c.symbol() == "%").unwrap().fg,
                    expected
                );
            }
        }
    }

    #[test]
    fn wheel_stays_anchored_during_streaming_and_follows_at_bottom() {
        use crate::ui::prompt::Input;
        use crossterm::event::{Event, KeyModifiers, MouseEvent, MouseEventKind};
        let mut ui = Ui::default();
        ui.prompt.set("unfinished draft");
        for n in 1..=40 {
            ui.feed.line(format!("message {n:02}"))
        }
        let wheel = |ui: &mut Ui, kind| {
            let event = Event::Mouse(MouseEvent {
                kind,
                column: 10,
                row: 2,
                modifiers: KeyModifiers::NONE,
            });
            let Input::Scroll(movement) = ui.prompt.input(event) else {
                panic!("wheel not handled")
            };
            ui.feed.scroll(movement);
        };
        let initial = snapshot(&mut ui, 80, 18);
        assert!(initial.contains("message 40"));
        wheel(&mut ui, MouseEventKind::ScrollUp);
        let before = snapshot(&mut ui, 80, 18);
        assert!(before.contains("message 37") && !before.contains("message 38"));
        ui.feed.line("message 41");
        assert_eq!(snapshot(&mut ui, 80, 18), before);
        wheel(&mut ui, MouseEventKind::ScrollDown);
        wheel(&mut ui, MouseEventKind::ScrollDown);
        ui.feed.line("message 42");
        let latest = snapshot(&mut ui, 80, 18);
        assert!(latest.contains("message 42") && latest.contains("unfinished draft"));
        assert!(!ui.feed.is_scrolled());
    }

    #[test]
    fn paging_respects_wrapped_rows_and_resize() {
        use crate::ui::feed::Scroll;
        let mut ui = Ui::default();
        ui.feed.line("first");
        ui.feed.line("some wrapped prose ".repeat(100));
        ui.feed.line("last");
        snapshot(&mut ui, 60, 20);
        ui.feed.scroll(Scroll::PageUp);
        let page = snapshot(&mut ui, 60, 20);
        assert!(page.contains("wrapped") && !page.contains("last"));
        ui.feed.scroll(Scroll::First);
        let start = snapshot(&mut ui, 40, 18);
        assert!(start.contains("first"));
        ui.feed.scroll(Scroll::PageUp);
        assert_eq!(snapshot(&mut ui, 40, 18), start);
        ui.feed.scroll(Scroll::Latest);
        assert!(snapshot(&mut ui, 40, 18).contains("last"));
    }
}
