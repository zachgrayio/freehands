//! Visible outline entries target logical cell indices, not screen positions.
use super::{Feed, Hit, Palette};
use ratatui::prelude::*;

#[derive(Default)]
pub(super) struct Outline {
    pub(super) scroll: usize,
}
impl Outline {
    pub(super) fn draw(
        &mut self,
        feed: &Feed,
        f: &mut Frame,
        body: Rect,
        p: Palette,
        hits: &mut Vec<(Rect, Hit)>,
    ) {
        let offset = &mut self.scroll;
        *offset = (*offset).min(feed.cell_count().saturating_sub(body.height.into()));
        if feed.cell_count() == 0 {
            f.render_widget("No cells yet".fg(p.muted), body);
        }
        for (i, row) in (*offset..).zip(body.rows()) {
            let Some((mode, label)) = feed.cell_title(i) else {
                break;
            };
            let line = Line::from(vec![
                mode.label().fg(p.accent),
                "  ".into(),
                label.fg(p.text),
            ]);
            f.render_widget(line, row);
            hits.push((row, Hit::Jump(i)));
        }
    }
}
