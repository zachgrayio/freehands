//! Render the connection badge, drag selection, notifications and modal dialogs.
use super::{Notice, Ui};
use crate::ui::chat::{DOT, theme::Palette};
use ratatui::{
    prelude::*,
    widgets::{Block, Clear, Paragraph},
};
use tokio::time::Instant;
impl Ui {
    // Return the free part of the border, leaving a rule between the badges.
    pub(in crate::ui::chat) fn connection_badge(
        &mut self,
        f: &mut Frame,
        input: Rect,
        p: Palette,
    ) -> Rect {
        let protocol = if self.http { "http2" } else { "ws" };
        let stats = &self.connection;
        let dot = if stats.first.is_some() && !stats.interrupted {
            p.good
        } else {
            p.muted
        };
        let latency = match stats.first {
            Some(first) => format!(" {}ms ", first.as_millis()).fg(p.muted),
            None => " —ms ".fg(p.muted),
        };
        let mut badge = Line::from(vec![
            format!(" {DOT} ").fg(dot),
            protocol.fg(p.muted),
            latency,
        ]);
        if let Some(fps) = self.draw_rate.fps(std::time::Instant::now()) {
            let rate = format!("· {fps} fps ").fg(p.muted);
            if badge.width() + rate.width() + 20 <= usize::from(input.width) {
                badge.push_span(rate);
            }
        }
        // Use the input's top border, not an extra row of scrollback.
        let width = (badge.width() as u16).min(input.width.saturating_sub(4));
        let x = input.right().saturating_sub(width + 2);
        let rect = Rect::new(x, input.y, width, input.height.min(1));
        self.interaction.badge = rect;
        f.render_widget(badge, rect);
        let left = input.x.saturating_add(2);
        Rect::new(left, input.y, x.saturating_sub(left + 1), rect.height)
    }

    pub(in crate::ui::chat) fn overlay(&mut self, f: &mut Frame, p: Palette) {
        let ui = &mut self.interaction;
        if let Some((dialog, _)) = &mut ui.undo {
            dialog.draw(f, p);
            return;
        }
        let area = f.area();
        if let Some(note) = ui.selection.paint_selection(f.buffer_mut(), p, area) {
            ui.notify(note);
        }
        let Some((notice, until)) = &ui.toast else {
            return;
        };
        if Instant::now() >= *until {
            ui.toast = None;
            return;
        }
        let lines = match notice {
            Notice::Message(text) => vec![Line::from(text.as_str())],
            Notice::Stats => {
                let stats = &self.connection;
                let mut lines = vec![Line::from(self.host.as_str().fg(p.accent).bold())];
                if let Some(first) = stats.first {
                    let label = if self.http {
                        "HTTP headers"
                    } else {
                        "First WS event"
                    };
                    lines.push(format!("{label}  {}ms", first.as_millis()).into());
                    if let Some(elapsed) = stats.elapsed {
                        let ttft = stats
                            .ttft
                            .map_or_else(|| "—".into(), |s| format!("{:.0}ms", s * 1000.0));
                        lines.push(format!("TTFT  {ttft}").into());
                        lines.push(format!("Response  {}ms", elapsed.as_millis()).into());
                        lines.push(format!("Request  {} bytes", stats.bytes).into());
                    } else if stats.interrupted {
                        lines.push("Response interrupted".into())
                    } else {
                        lines.push("Receiving response…".into())
                    }
                } else {
                    lines.push("No response yet".into())
                }
                lines
            }
        };
        let screen = f.area();
        let width = lines
            .iter()
            .map(Line::width)
            .max()
            .unwrap_or_default()
            .saturating_add(4)
            .min(screen.width as usize) as u16;
        let height = (lines.len() as u16 + 2).min(screen.height.saturating_sub(2));
        let bottom = match notice {
            Notice::Stats if ui.badge.y >= height => ui.badge.y,
            _ => screen.bottom().saturating_sub(2),
        };
        let rect = Rect::new(
            screen.right() - width,
            bottom.saturating_sub(height),
            width,
            height,
        );
        self.composer.obscure(rect);
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines)
                .fg(p.text)
                .bg(p.panel)
                .block(Block::bordered().border_style(p.edge)),
            rect,
        );
    }
}
