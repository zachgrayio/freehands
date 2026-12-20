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

    pub(super) fn has_sample(&self) -> bool {
        let (cpu, ram) = match self {
            Self::Live(_, rx) => *rx.borrow(),
            Self::Frozen(sample) => *sample,
        };
        cpu.is_some() || ram.is_some()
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
        index: usize,
        p: Palette,
    ) {
        let ((cpu, ram), live) = match self {
            Self::Live(start, rx) => {
                let dot = crate::ui::chat::spinner(start.elapsed());
                if index == 0 {
                    *line = Line::from(vec![" ".into(), dot.fg(p.accent), "  ".into()]);
                }
                (*rx.borrow(), true)
            }
            Self::Frozen(sample) => (*sample, false),
        };
        let (label, value, color) = if index == 0 {
            ("CPU ", cpu, p.warn)
        } else {
            ("RAM ", ram, p.good)
        };
        let Some(pct) = value else { return };
        // Match Undo's last cell inside the diff border.
        let cells = usize::from(row.width).saturating_sub(33).min(8);
        if cells < 3 {
            return;
        }
        let color = if live { color } else { gray(p.muted) };
        let used = ((cells as f64 * pct.clamp(0., 100.) / 100.).round() as usize)
            .max(usize::from(pct > 0.));
        let text = match pct {
            v if v > 0. && v < 0.05 => "<0.1%".into(),
            v if v < 99.95 => format!("{v:.1}%"),
            _ => "100%".into(),
        };
        let meter = Line::from(vec![
            label.fg(color),
            "━".repeat(used).fg(color),
            "━"
                .repeat(cells - used)
                .fg(if live { p.edge } else { gray(p.edge) }),
            format!(" {text:>5}").fg(color),
        ]);
        let width = meter.width() as u16;
        let x = row.right() - 1 - width;
        row.width -= width + 3;
        f.render_widget(meter, Rect { x, width, ..*row });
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
