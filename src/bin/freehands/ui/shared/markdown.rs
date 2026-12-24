//! Late palette binding shared by conversation rows and collaboration notes.
use super::theme::Palette;
use ratatui::prelude::*;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

#[derive(Clone, Default)]
pub(in crate::ui) struct FlatMarkdown {
    // The renderer clones the stylesheet, then consumes events one by one.
    // Carry a transient destination ID through formatting and table layout.
    pub link_id: Arc<AtomicU32>,
}
impl tui_markdown::StyleSheet for FlatMarkdown {
    fn heading(&self, _: u8) -> Style {
        Style::new().bold().blue()
    }
    fn heading_marker(&self, _: u8) -> &str {
        ""
    }
    fn code(&self) -> Style {
        Style::new().cyan()
    }
    fn code_block_fence(&self) -> &str {
        ""
    }
    fn link(&self) -> Style {
        let style = Style::new().blue().underlined();
        match self.link_id.load(Ordering::Relaxed) {
            0 => style,
            id => style.bg(Color::from_u32(id)),
        }
    }
    fn image_alt(&self) -> Style {
        if self.link_id.load(Ordering::Relaxed) == 0 {
            Style::new().dim().italic()
        } else {
            self.link().italic()
        }
    }
}

pub(in crate::ui) fn color(c: Color, p: Palette) -> Color {
    match c {
        Color::Cyan => p.code,
        Color::Blue => p.accent,
        Color::DarkGray => p.muted,
        Color::Green => p.good,
        Color::Red => p.error,
        // Base16 Ocean token colors from tui-markdown. Keep the
        // cached syntax roles legible on light and dark palettes.
        Color::Rgb(180, 142, 173) => p.accent,
        Color::Rgb(163, 190, 140) => p.good,
        Color::Rgb(208, 135, 112) | Color::Rgb(235, 203, 139) => p.warn,
        Color::Rgb(191, 97, 106) => p.error,
        Color::Rgb(101, 115, 126) => p.muted,
        Color::Rgb(143, 161, 179) | Color::Rgb(150, 181, 180) => p.text,
        Color::Rgb(..) => p.code,
        _ => p.text,
    }
}

/// Render only the public Markdown supplied by the agent bus.
pub(in crate::ui) fn outbox(source: &str, p: Palette) -> Text<'static> {
    use super::clean;
    let raw = clean(source);
    let md = tui_markdown::from_str_with_options(
        &raw,
        &tui_markdown::Options::new(FlatMarkdown::default()),
    );
    let mut text = Text::default().fg(p.text);
    for line in md.lines {
        let mut row = Line::default().style(line.style);
        for span in line.spans {
            let mut style = span.style;
            style.fg = style.fg.map(|c| color(c, p));
            row.push_span(Span::styled(span.content.into_owned(), style));
        }
        text.lines.push(row);
    }
    text
}
