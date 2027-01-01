//! Paint the visible portion of a laid-out diff without changing disclosure state.
use super::super::{Palette, preview_line, push_text, segment};
use super::{Action, Counts, Diff, File, Notice};
use ratatui::prelude::*;

impl Diff {
    fn group_header(
        &self,
        title: &str,
        mut stats: Line<'static>,
        width: u16,
        p: Palette,
    ) -> Line<'static> {
        if self.git && stats.spans.is_empty() {
            return Line::from(format!(" {title}").fg(p.text).bold());
        }
        let notices = self.notices;
        if notices > 0 {
            if !stats.spans.is_empty() {
                stats.push_span(" ·");
            }
            let noun = if notices == 1 { "notice" } else { "notices" };
            stats.push_span(format!(" {notices} {noun}").fg(if self.peer {
                p.good
            } else {
                p.warn
            }));
        }
        if self.rejected > 0 {
            stats.push_span(format!(" · {} rejected", self.rejected).fg(p.muted));
        }
        let arrow = if !self.has_preview() {
            ""
        } else if self.list_open {
            " ▾"
        } else {
            " ▸"
        };
        let mut line = Line::from(arrow.fg(p.accent));
        if !self.inline {
            let label = format!(" {title} ·").fg(p.text).bold();
            if line.width() + label.width() + stats.width() <= usize::from(width) {
                line.push_span(label);
            } else if self.peer && !self.git && title.starts_with("Peer ") {
                let id = title.split(" · ").next().unwrap_or(title);
                line.push_span(format!(" {id}").fg(p.good).bold());
                return line;
            }
        }
        line.spans.extend(stats.spans);
        line
    }

    pub(in crate::ui::chat::feed::fold) fn draw(
        &self,
        frame: &mut Frame,
        rect: Rect,
        cut: usize,
        p: Palette,
        title: &str,
    ) {
        let Some(last) = self.visible().last() else {
            return;
        };
        let bottom = last.row + last.height();
        let files = self.file_count();
        let action_width = self
            .files
            .iter()
            .filter_map(|file| file.action.as_ref())
            .map(|action| action.label().len() as u16)
            .max()
            .unwrap_or(0);
        let counted = files > 0 && self.files.iter().any(|f| f.counts.is_some());
        for (i, row) in (cut..).zip(rect.rows()) {
            frame.render_widget(" │".fg(p.edge), row);
            if row.width < 10 {
                continue;
            }
            if self.inline && (i == 0 || i == bottom && !self.has_preview()) {
                continue;
            }
            let edge = Rect::new(row.x + 4, row.y, row.width - 4, 1);
            let at = |x, w| Rect::new(edge.x + x, edge.y, w, 1);
            let w = edge.width;
            let file = self
                .file_at(i)
                .filter(|_| i < bottom)
                .map(|idx| &self.files[idx]);
            let peer = file.is_some_and(|f| f.notice == Some(Notice::Peer));
            let border = if self.peer || peer {
                p.good
            } else if self.rejected == self.files.len()
                || file.is_some_and(|f| matches!(f.action, Some(Action::Rejected)))
            {
                p.muted
            } else {
                p.warn
            };
            if self.inline || peer {
                frame.render_widget("┃".fg(border), edge);
                if !self.inline {
                    frame.render_widget("│".fg(border), at(w - 1, 1));
                }
            } else if i == 0 || i == bottom + 1 {
                let (a, b) = if i == 0 {
                    ("╭", "╮")
                } else {
                    ("╰", "╯")
                };
                frame.render_widget(
                    format!("{a}{}{b}", "─".repeat(w as usize - 2)).fg(border),
                    edge,
                );
            } else {
                frame.render_widget("│".fg(border), edge);
                frame.render_widget("│".fg(border), at(w - 1, 1));
            }
            let inner = at(2, w - 4);
            if self.other_row == Some(i) {
                frame.render_widget(" Other changes".fg(p.muted).bold(), inner);
            } else if Some(i) == self.header_row() {
                let n = if self.inline {
                    files
                } else {
                    files - self.rejected
                };
                let noun = if n == 1 { "file" } else { "files" };
                let mut stats = Line::default();
                if counted {
                    stats.push_span(format!(" {n} {noun} · ").fg(p.muted));
                    self.total.append(&mut stats, p);
                }
                let label = if self.peer
                    || (!counted && title != "Turn changes")
                    || matches!(title, "Changes" | "Last turn")
                {
                    title
                } else {
                    "Turn edits"
                };
                if self.grouped() {
                    frame.render_widget(self.group_header(label, stats, inner.width, p), inner);
                    continue;
                }
                if self.inline {
                    frame.render_widget(stats, inner);
                    continue;
                }
                let line = Line::from(format!(" {label} ").fg(p.text).bold());
                if counted {
                    stats.push_span(" ");
                    if self.peer
                        && !self.git
                        && title.starts_with("Peer ")
                        && line.width() + stats.width() > inner.width as usize
                    {
                        frame.render_widget(line, inner);
                        continue;
                    }
                    if stats.width() <= inner.width as usize {
                        let used = stats.width();
                        frame.render_widget(stats.right_aligned(), inner);
                        if line.width() + used > inner.width as usize {
                            continue;
                        }
                    }
                }
                frame.render_widget(line, inner);
            } else if i == bottom {
                if let Some((button, label)) = self.collapse_button(inner) {
                    frame.render_widget(label.fg(p.accent).underlined(), button);
                }
            } else if let Some(file) = file {
                file.draw(frame, inner, i, p, action_width);
            }
        }
    }
}

impl Counts {
    fn append(self, line: &mut Line<'_>, p: Palette) {
        line.push_span(format!("+{}", self.plus).fg(p.good));
        line.push_span(format!(" −{}", self.minus).fg(p.error));
    }
}

impl File {
    fn draw(&self, frame: &mut Frame, mut row: Rect, i: usize, p: Palette, action_width: u16) {
        if i == self.row
            && let Some(kind) = self.notice
        {
            let color = if kind == Notice::Peer {
                p.good
            } else if self.other {
                p.text
            } else {
                p.warn
            };
            // Path-only notices lack both the disclosure and the Git status (" ▸ M ").
            let mut line = Line::raw(if self.other { "     " } else { "" });
            if self.private.is_some() {
                line.push_span(if self.open { " ▾ " } else { " ▸ " }.fg(p.accent));
            }
            preview_line(&mut line, self.name(), row.width, color);
            frame.render_widget(line, row);
            return;
        }
        let offset = i - self.row;
        let mut line = Line::default();
        if offset == 0 {
            line.push_span(if self.open { " ▾ " } else { " ▸ " }.fg(p.accent));
            if let (Some(action), Some(button)) = (&self.action, self.button(row)) {
                let label = match action {
                    Action::Undo(_) => action.label().fg(p.accent).underlined(),
                    Action::Rejected => action.label().fg(p.muted).bold(),
                };
                frame.render_widget(label, button);
            }
            if action_width > 0 && row.width >= 18 {
                row.width -= action_width + 2;
            }
            let mut width = row.width;
            if let Some(counts) = self.counts
                && !matches!(self.action, Some(Action::Rejected))
            {
                let mut stats = Line::default();
                counts.append(&mut stats, p);
                stats.push_span(" ");
                if width as usize >= stats.width() + self.name.len().min(20) + 5 {
                    width -= stats.width() as u16 + 1;
                    frame.render_widget(stats.right_aligned(), row);
                }
            }
            let name = if self.name.is_empty() {
                "Patch"
            } else {
                self.name()
            };
            preview_line(&mut line, name, width, p.text);
        } else if offset > self.starts.len() {
            line.push_span("   ");
            let label = if self.open {
                "▴ Collapse"
            } else {
                "▸ Show more"
            };
            line.push_span(label.fg(p.accent).underlined());
        } else {
            let text = self.body();
            let start = self.starts[offset - 1];
            let first = text[..start].rfind('\n').map_or(0, |n| n + 1);
            let color = match text.as_bytes()[first] {
                b'+' => p.good,
                b'-' => p.error,
                b'@' => p.accent,
                _ => p.muted,
            };
            if color == p.good || color == p.error {
                frame
                    .buffer_mut()
                    .set_style(row, Style::new().bg(tint(p.base, color)));
            }
            line.push_span("  ");
            if self.open {
                push_text(&mut line, segment(text, &self.starts, offset - 1), color);
            } else {
                preview_line(
                    &mut line,
                    text[start..].lines().next().unwrap_or_default(),
                    row.width,
                    color,
                );
            }
        }
        frame.render_widget(line, row);
    }
}

fn tint(base: Color, ink: Color) -> Color {
    let (Color::Rgb(r, g, b), Color::Rgb(x, y, z)) = (base, ink) else {
        return base;
    };
    let mix = |a: u8, b: u8| ((u16::from(a) * 7 + u16::from(b)) / 8) as u8;
    Color::Rgb(mix(r, x), mix(g, y), mix(b, z))
}
