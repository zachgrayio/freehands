use freehand::agent::Event;
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};
use std::time::Instant;

#[derive(Default)]
pub struct Feed {
    lines: Vec<Line<'static>>,
    pub offset: usize,
    partial: String,
    block: String,
    fence: Option<char>,
    pub thinking: bool,
    pub phase: String,
    pub waiting: Option<Instant>,
    pub bytes: usize,
}
impl Feed {
    pub fn line(&mut self, s: impl AsRef<str>) {
        self.lines.extend(s.as_ref().lines().map(|line| {
            let line = line.to_string();
            match line.chars().next() {
                Some('>') => line.cyan().bold(),
                Some('+') => line.green(),
                Some('-') => line.red(),
                Some('╰') => line.dark_gray(),
                _ => line.white(),
            }
            .into()
        }));
    }
    pub fn markdown(&mut self, s: &str) {
        for l in tui_markdown::from_str(s).lines {
            let mut line = Line::from("│ ".dark_gray()).style(l.style);
            for span in l.spans {
                line.push_span(Span::styled(span.content.into_owned(), span.style))
            }
            self.lines.push(line)
        }
    }
    pub fn flush(&mut self) {
        self.block.push_str(&std::mem::take(&mut self.partial));
        self.fence = None;
        if !self.block.trim().is_empty() {
            let block = std::mem::take(&mut self.block);
            self.markdown(&block)
        } else {
            self.block.clear()
        }
    }
    fn delta(&mut self, d: &str) {
        for chunk in d.split_inclusive('\n') {
            self.partial.push_str(chunk);
            if !chunk.ends_with('\n') {
                continue;
            }
            let l = std::mem::take(&mut self.partial);
            self.block.push_str(&l);
            let t = l.trim();
            if let Some(mark) = t
                .chars()
                .next()
                .filter(|_| t.starts_with("```") || t.starts_with("~~~"))
            {
                if self.fence == Some(mark) {
                    self.flush()
                } else if self.fence.is_none() {
                    self.fence = Some(mark)
                }
            } else if self.fence.is_none() && t.is_empty() {
                self.flush()
            }
        }
    }
    pub fn event(&mut self, e: Event) {
        match e {
            Event::Waiting => {
                self.waiting = Some(Instant::now());
                self.phase = "Thinking".into()
            }
            Event::Thinking(t) => {
                self.waiting = None;
                if self.thinking {
                    self.phase = t.chars().take(100).collect()
                }
            }
            Event::Text(t) => {
                self.waiting = None;
                self.bytes += t.len();
                self.phase = "Writing".into();
                self.delta(&t)
            }
            Event::Tool(t) => {
                self.flush();
                self.phase = t;
                self.waiting = None
            }
            Event::Line(t) => {
                self.flush();
                self.line(format!("│ {t}"))
            }
        }
    }
    pub fn draw(&self, f: &mut Frame, area: Rect) {
        // Only measure enough cached blocks to fill the visible page.
        let mut height = 0;
        let mut skip = self.offset;
        for line in self.lines.iter().rev() {
            if height >= area.height {
                break;
            }
            let p = Paragraph::new(line.clone()).wrap(Wrap { trim: false });
            let rows = p.line_count(area.width);
            if skip >= rows {
                skip -= rows;
                continue;
            }
            let n = (rows - skip).min(area.height as usize - height as usize) as u16;
            height += n;
            skip = 0;
        }
        let mut y = area.top() + height;
        let mut skip = self.offset;
        for line in self.lines.iter().rev() {
            if y <= area.top() {
                break;
            }
            let p = Paragraph::new(line.clone()).wrap(Wrap { trim: false });
            let rows = p.line_count(area.width);
            if skip >= rows {
                skip -= rows;
                continue;
            }
            let visible = rows - skip;
            let n = visible.min((y - area.top()) as usize) as u16;
            y -= n;
            f.render_widget(
                p.scroll(((visible - n as usize) as u16, 0)),
                Rect::new(area.x, y, area.width, n),
            );
            skip = 0;
        }
    }
    pub fn scroll(&mut self, up: bool) {
        self.offset = if up {
            (self.offset + 6).min(self.lines.len().saturating_sub(1))
        } else {
            self.offset.saturating_sub(6)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flushes_complete_blocks_only() {
        let mut f = Feed::default();
        f.delta("**Hello");
        assert!(f.lines.is_empty());
        f.delta("**\n\n");
        let n = f.lines.len();
        assert!(n > 0);
        f.delta("```rs\nlet n = 1;\n\n");
        assert_eq!(f.lines.len(), n);
        f.delta("```\n");
        assert!(f.lines.len() > n);
    }
}
