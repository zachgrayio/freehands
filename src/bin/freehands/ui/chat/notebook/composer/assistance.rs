//! Rendering only. Suggested suffixes never enter the editor, checks or transcript.
use super::{Composer, Status, TextArea, editor};
use crate::ui::{clean, shared::theme::Palette};
use ratatui::prelude::*;

// Phosphor's muted foreground is itself green. Use a neutral grey for an
// unconfirmed draft so it's visibly distinct from a successful check.
fn neutral(p: Palette) -> Color {
    if p.base == Color::from_u32(0x020803) {
        Color::from_u32(0x92999a)
    } else {
        p.muted
    }
}

impl Composer {
    pub(in crate::ui::chat) fn border(&self, p: Palette) -> Color {
        match self.analysis.status {
            Status::Valid => p.good,
            Status::Invalid | Status::Unavailable => p.error,
            Status::Checking => neutral(p),
            Status::Unchecked => p.edge,
        }
    }
    pub(super) fn check_label(&mut self, f: &mut Frame, p: Palette, bar: Rect) {
        if let Some(error) = self.analysis.message() {
            self.run = Rect::default();
            let detail = clean(error).replace(['\n', '\t'], " ");
            f.render_widget(
                format!(" Ctrl+Enter force · {detail} ")
                    .fg(p.error)
                    .bg(p.base),
                bar,
            );
        } else if self.analysis.status == Status::Checking {
            let text = if self.submit_when_valid {
                " Checking before run… "
            } else {
                " ▸ Run cell · Checking… "
            };
            f.render_widget(text.fg(neutral(p)).bg(p.panel), bar);
        } else {
            f.render_widget(" ▸ Run cell ".fg(p.accent).bg(p.panel), self.run);
        }
    }
    pub(in crate::ui::chat) fn decorate(
        &self,
        f: &mut Frame,
        area: Rect,
        p: Palette,
        suffix: Option<&str>,
    ) {
        let Some(view) = self.view() else { return };
        let Some(field) = self.drafts.get(&view.mode()) else {
            return;
        };
        self.analysis.paint(field, area, f.buffer_mut(), p);
        if let Some(suffix) = suffix {
            ghost(f, area, field, suffix, p);
        }
    }
    pub(in crate::ui::chat) fn hint(&self, p: Palette) -> Option<(Line<'static>, String)> {
        let view = self.view()?;
        let field = self.drafts.get(&view.mode())?;
        let state = view.shared_snapshot();
        let choices = editor::suggestions(field, &state, view.mode());
        let name = *choices.first()?;
        let mut line = Line::from(vec!["  Tab  ".fg(p.muted), name.to_owned().fg(p.accent)]);
        if let Some((kind, _, detail)) = state.bindings.iter().find(|(_, n, _)| n == name) {
            let detail = if detail.is_empty() { kind } else { detail };
            line.push_span(format!("  {}", clean(detail).replace(['\n', '\t'], " ")).fg(p.muted));
        }
        for other in choices.iter().skip(1).take(3) {
            line.push_span(format!("    {other}").fg(p.muted));
        }
        Some((line, editor::suffix(field, name)))
    }
}

pub(in crate::ui::chat) fn ghost(
    f: &mut Frame,
    area: Rect,
    field: &TextArea<'_>,
    suffix: &str,
    p: Palette,
) {
    let at = field.cursor();
    if suffix.is_empty() || field.is_selecting() || field.lines()[at.0].chars().count() != at.1 {
        return;
    }
    let cursor = field.screen_cursor();
    let (top, left) = field.scroll_offset();
    let Some(x) = cursor.col.checked_sub(left.into()) else {
        return;
    };
    let Some(y) = cursor.row.checked_sub(top.into()) else {
        return;
    };
    if x >= usize::from(area.width) || y >= usize::from(area.height) {
        return;
    }
    let pos = Position::new(area.x + x as u16, area.y + y as u16);
    let buf = f.buffer_mut();
    buf.set_stringn(
        pos.x,
        pos.y,
        suffix,
        usize::from(area.right() - pos.x),
        Style::new().fg(neutral(p)).bg(p.base),
    );
    buf[pos].modifier.insert(Modifier::UNDERLINED);
}
