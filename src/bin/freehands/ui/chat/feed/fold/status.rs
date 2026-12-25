//! The live receiver belongs to one invocation. Keep only the final pair in history.
use crate::ui::shared::theme::Palette;
use freehands::shell::{ProcessInfo, ProcessReport};
use ratatui::prelude::*;
use std::time::{Duration, Instant};
use tokio::sync::watch;

type Sample = (Option<f64>, Option<f64>);

pub(super) enum Status {
    Live {
        start: Instant,
        rx: Option<watch::Receiver<ProcessReport>>,
        synced: bool,
    },
    Frozen(Sample),
}

impl Status {
    pub(super) fn new(rx: Option<watch::Receiver<ProcessReport>>) -> Self {
        Self::Live {
            start: Instant::now(),
            rx,
            synced: false,
        }
    }

    fn usage(&self) -> Sample {
        match self {
            Self::Live { rx: Some(rx), .. } => rx.borrow().usage,
            Self::Live { rx: None, .. } => (None, None),
            Self::Frozen(sample) => *sample,
        }
    }

    pub(super) fn spinner(&self) -> Option<&'static str> {
        match self {
            Self::Live { start, .. } => Some(crate::ui::chat::spinner(start.elapsed())),
            Self::Frozen(_) => None,
        }
    }

    pub(super) fn elapsed(&self) -> Option<Duration> {
        match self {
            Self::Live { start, .. } => Some(start.elapsed()),
            Self::Frozen(_) => None,
        }
    }

    pub(super) fn take_live_members(&mut self) -> Option<Vec<ProcessInfo>> {
        let Self::Live {
            rx: Some(rx),
            synced,
            ..
        } = self
        else {
            return None;
        };
        if *synced && !rx.has_changed().unwrap_or(false) {
            return None;
        }
        *synced = true;
        Some(rx.borrow_and_update().members.clone())
    }

    pub(super) fn compact(&self, width: usize, p: Palette) -> Line<'static> {
        let (cpu, ram) = self.usage();
        if cpu.is_none() && ram.is_none() {
            return Line::default();
        }
        let live = matches!(self, Self::Live { .. });
        let bars = width >= 34;
        let needed = if bars { 34 } else { 22 };
        if width < needed {
            return Line::default();
        }
        let mut line = Line::default();
        for (label, value, ink) in [("CPU", cpu, p.warn), ("RAM", ram, p.good)] {
            let color = if value.is_some() {
                if live { ink } else { gray(p.muted) }
            } else {
                p.muted
            };
            line.push_span(format!("{label} ").fg(color));
            if bars {
                let used = value.map_or(0, |v| {
                    ((v.clamp(0., 100.) * 0.05).round() as usize).max(usize::from(v > 0.))
                });
                let empty = if live { p.edge } else { gray(p.edge) };
                if used > 0 {
                    line.push_span("━".repeat(used).fg(color));
                }
                if used < 5 {
                    line.push_span("━".repeat(5 - used).fg(empty));
                }
                line.push_span(" ");
            }
            let text = value.map_or_else(|| "—".to_owned(), percent);
            line.push_span(format!("{text:>5}  ").fg(color));
        }
        line
    }

    pub(super) fn has_sample(&self) -> bool {
        let (cpu, ram) = self.usage();
        cpu.is_some() || ram.is_some()
    }

    pub(super) fn freeze(&mut self) {
        if let Self::Live { rx, .. } = self {
            let sample = rx.as_ref().map_or((None, None), |rx| rx.borrow().usage);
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
            Self::Live {
                start,
                rx: Some(rx),
                ..
            } => {
                let dot = crate::ui::chat::spinner(start.elapsed());
                if index == 0 {
                    *line = Line::from(vec![" ".into(), dot.fg(p.accent), "  ".into()]);
                }
                (rx.borrow().usage, true)
            }
            Self::Live { rx: None, .. } => ((None, None), true),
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
        let text = percent(pct);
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

pub(super) fn percent(value: f64) -> String {
    match value {
        v if v < 99.95 => format!("{v:.1}%"),
        _ => "100%".into(),
    }
}

pub(super) fn format_duration(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    if seconds < 9999.95 {
        format!("{seconds:.1}s")
    } else {
        let s = seconds as u64;
        format!("{}h{:02}m", s / 3600, s / 60 % 60)
    }
}

pub(super) fn format_ram(bytes: u64) -> String {
    let mib = bytes as f64 / 1_048_576.0;
    if mib >= 1024.0 {
        format!("{:.1}G", mib / 1024.0)
    } else {
        format!("{mib:.1}M")
    }
}

// Muted colors can still be saturated (notably in the phosphor theme).
pub(super) fn gray(color: Color) -> Color {
    if let Color::Rgb(r, g, b) = color {
        let level = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as u8;
        Color::Rgb(level, level, level)
    } else {
        color
    }
}
