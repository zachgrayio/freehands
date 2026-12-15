use super::{Control, Ui};
use ratatui::{prelude::*, widgets::Paragraph};
use std::time::Instant;

impl Ui {
    pub fn draw(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        busy: Option<(&Control, Instant)>,
    ) -> anyhow::Result<()> {
        terminal.draw(|f| self.render(f, busy))?;
        Ok(())
    }
    fn render(&self, f: &mut Frame, busy: Option<(&Control, Instant)>) {
        let prompt = &self.prompt;
        let feed = &self.feed;

        let area = f.area();
        let w = area.width as usize;
        let mut dock = vec![];
        if let Some((c, start)) = busy {
            let phase = if feed.waiting.is_some_and(|t| t.elapsed().as_secs() >= 5) {
                format!("Waiting for {}…", self.host)
            } else {
                feed.phase.clone()
            };
            dock.push(Line::from("┆".dark_gray()));
            dock.push(Line::from(
                format!(
                    "● {phase} · {}s · ↓ ~{} tokens · Esc stop",
                    start.elapsed().as_secs(),
                    feed.bytes / 4
                )
                .yellow(),
            ));
            for q in c.queued().iter().rev().take(3).rev() {
                dock.push(Line::from(
                    format!(
                        "↳ {q} · {} · ↑ recall",
                        if self.plan { "next step" } else { "steer" }
                    )
                    .cyan(),
                ))
            }
        }
        if prompt.help {
            dock.push(Line::from(
                "/ commands · @ file · Tab complete · ↑↓ select · Enter send · Alt+Enter newline",
            ));
            dock.push(Line::from(
                "Esc cancel · ↑ recall queued · PgUp/PgDn scroll · Ctrl+Q quit",
            ))
        }
        let top = prompt.index.saturating_sub(5);
        for (i, item) in prompt.menu.iter().enumerate().skip(top).take(6) {
            dock.push(if i == prompt.index {
                Line::from(format!("› {item}").cyan().bold())
            } else {
                Line::from(format!("  {item}"))
            })
        }
        let h = prompt
            .area
            .lines()
            .iter()
            .map(|s| s.chars().count().max(1).div_ceil(w.max(1)))
            .sum::<usize>()
            .clamp(2, 6) as u16;
        let [body, status, input, footer] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(dock.len() as u16),
            Constraint::Length(h),
            Constraint::Length(1),
        ])
        .areas(area);
        feed.draw(f, body);
        f.render_widget(Paragraph::new(dock), status);
        f.render_widget(&prompt.area, input);
        let width = (w / 5).clamp(10, 32);
        let used = (width * self.percent.min(100) as usize) / 100;
        f.render_widget(
            Line::from(
                format!(
                    "? shortcuts · {} · {}{} {}% · {}",
                    self.route,
                    "━".repeat(used),
                    "─".repeat(width - used),
                    self.percent,
                    self.footer
                )
                .dark_gray(),
            ),
            footer,
        );
    }
}
