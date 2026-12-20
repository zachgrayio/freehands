//! The live receiver belongs to one invocation. Keep only the final pair in history.
use crate::ui::shared::theme::Palette;
use ratatui::prelude::*;
use std::time::Instant;
use tokio::sync::watch;

type Sample = (Option<f64>, Option<f64>);
pub(super) enum Status {
    Live(Instant, watch::Receiver<Sample>),
    Frozen(Sample),
}

impl Status {
    pub(super) fn new(rx: Option<watch::Receiver<Sample>>) -> Self {
        match rx {
            Some(rx) => Self::Live(Instant::now(), rx),
            None => Self::Frozen((None, None)),
        }
    }

    pub(super) fn freeze(&mut self) {
        if let Self::Live(_, rx) = self {
            let sample = *rx.borrow();
            *self = Self::Frozen(sample);
        }
    }

    pub(super) fn draw(
        &self,
        f: &mut Frame,
        row: &mut Rect,
        line: &mut Line<'_>,
        keep: usize,
        p: Palette,
    ) {
        let ((cpu, ram), live) = match self {
            Self::Live(start, rx) => {
                let dot = crate::ui::chat::spinner(start.elapsed());
                *line = Line::from(vec![" ".into(), dot.fg(p.accent), "  ".into()]);
                (*rx.borrow(), true)
            }
            Self::Frozen(sample) => (*sample, false),
        };
        let count = usize::from(cpu.is_some()) + usize::from(ram.is_some());
        if count == 0 {
            return;
        }
        // Leave room for a readable title or command. Shrink both tracks together.
        let cells = (usize::from(row.width).saturating_sub(keep.max(20)) / count)
            .saturating_sub(12)
            .min(8);
        if cells < 3 {
            return;
        }
        let mut meters = Line::default();
        for (label, value, color) in [("CPU ", cpu, p.warn), ("RAM ", ram, p.good)] {
            let Some(pct) = value else { continue };
            let color = if live { color } else { gray(p.muted) };
            let used = (cells as f64 * pct.clamp(0.0, 100.0) / 100.0).round() as usize;
            let used = used.max(usize::from(pct > 0.0));
            meters.push_span("  ");
            meters.push_span(label.fg(color));
            meters.push_span("━".repeat(used).fg(color));
            meters.push_span(
                "━"
                    .repeat(cells - used)
                    .fg(if live { p.edge } else { gray(p.edge) }),
            );
            let text = match pct {
                v if v > 0.0 && v < 0.05 => " <0.1%".into(),
                v if v < 99.95 => format!(" {v:.1}%"),
                _ => " 100%".into(),
            };
            meters.push_span(text.fg(color));
        }
        let width = meters.width() as u16;
        row.width -= width;
        f.render_widget(
            meters,
            Rect {
                x: row.right(),
                width,
                ..*row
            },
        );
    }
}

// Muted colors can still be saturated (notably in the phosphor theme).
fn gray(color: Color) -> Color {
    if let Color::Rgb(r, g, b) = color {
        let level = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as u8;
        Color::Rgb(level, level, level)
    } else {
        color
    }
}
