//! A disclosure is one logical feed row, even when its body spans many pages.
//! Cache byte offsets, not a styled widget or allocation per patch line.
use super::{Feed, Kind, clean};
use crate::ui::theme::Palette;
use ratatui::prelude::*;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) struct Fold {
    title: String,
    body: Arc<String>,
    diff: bool,
    open: bool,
    starts: Vec<usize>,
    link: bool,
}

impl Feed {
    fn fold(&mut self, title: String, body: Arc<String>, diff: bool, open: bool) {
        self.push(Kind::Fold(self.folds.len()), "");
        self.folds.push(Fold {
            title,
            body,
            diff,
            open,
            starts: vec![],
            link: false,
        });
    }
    pub fn tool(&mut self, title: &str, command: &str) {
        self.end_response();
        let mut command = clean(command);
        if !command.is_empty() {
            command.insert_str(0, "$ ");
        }
        self.running = Some(self.lines.len());
        self.fold(clean(title), Arc::new(command), false, false);
    }
    pub fn tool_result(&mut self, summary: &str, output: &str) {
        let Some(row) = self.running.take() else {
            return;
        };
        let Kind::Fold(id) = self.lines[row].kind else {
            unreachable!()
        };
        let fold = &mut self.folds[id];
        fold.title = clean(summary);
        let body = Arc::make_mut(&mut fold.body);
        if !output.is_empty() {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(&clean(output));
        }
        self.viewport.invalidate(row);
    }
    pub fn diff(&mut self, summary: &str, text: Arc<String>, open: bool) {
        self.fold(clean(summary), text, true, open);
    }
}

impl Fold {
    pub(super) fn layout(&mut self, width: u16) -> usize {
        self.starts.clear();
        let width = usize::from(width.saturating_sub(6).max(1));
        // The fourth offset ends the preview and signals there is more.
        let limit = if self.open { usize::MAX } else { 4 };
        let mut offset = 0;
        if self.open || self.diff {
            for line in self.body.split_inclusive('\n') {
                self.starts.push(offset);
                let content = line.trim_end_matches('\n');
                if content.is_ascii() && !content.contains('\t') {
                    let wraps = (width..content.len()).step_by(width);
                    self.starts
                        .extend(wraps.take(limit - self.starts.len()).map(|i| offset + i));
                } else {
                    let mut col = 0;
                    for (i, g) in content.grapheme_indices(true) {
                        let len = if g == "\t" { 4 } else { g.width() };
                        if col > 0 && col + len > width {
                            self.starts.push(offset + i);
                            col = 0;
                        }
                        col += len;
                        if self.starts.len() >= limit {
                            break;
                        }
                    }
                }
                offset += line.len();
                if self.starts.len() >= limit {
                    break;
                }
            }
        }
        self.link = self.diff && self.starts.len() > 3;
        1 + self.visible() + usize::from(self.link)
    }
    fn visible(&self) -> usize {
        if self.open {
            self.starts.len()
        } else {
            self.starts.len().min(3)
        }
    }
    pub(super) fn toggle(&mut self, offset: usize) -> bool {
        if (offset == 0 || (self.link && offset == self.visible() + 1))
            && (!self.diff || self.link)
            && !self.body.is_empty()
        {
            self.open = !self.open;
            true
        } else {
            false
        }
    }
    pub(super) fn draw(&self, f: &mut Frame, rect: Rect, cut: usize, p: Palette) {
        for (i, row) in (cut..).zip(rect.rows()) {
            let mut line = Line::from(" │  ".fg(p.edge));
            if i == 0 {
                if self.diff {
                    line.push_span(self.title.as_str().fg(p.text).bold());
                } else {
                    let arrow = if self.body.is_empty() {
                        "·"
                    } else if self.open {
                        "▾"
                    } else {
                        "▸"
                    };
                    line.push_span(format!("{arrow} Bash  ").fg(p.muted));
                    line.push_span(self.title.as_str().fg(p.muted));
                }
            } else if i > self.visible() {
                let label = if self.open {
                    "▴ Collapse"
                } else {
                    "▾ Expand"
                };
                line.push_span(label.fg(p.accent).underlined());
            } else {
                let start = self.starts[i - 1];
                let end = self.starts.get(i).copied().unwrap_or(self.body.len());
                let text = self.body[start..end].trim_end_matches('\n');
                let color = if self.diff {
                    match text.as_bytes().first() {
                        Some(b'+') => p.good,
                        Some(b'-') => p.error,
                        Some(b'@') => p.accent,
                        _ => p.text,
                    }
                } else {
                    p.muted
                };
                line.push_span("  ");
                if text.contains('\t') {
                    line.push_span(text.replace('\t', "    ").fg(color));
                } else {
                    line.push_span(text.fg(color));
                }
            }
            f.render_widget(line, row);
        }
    }
}
