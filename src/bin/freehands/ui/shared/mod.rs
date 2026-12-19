//! Rendering primitives used by both chat and inspector pages.
pub(super) mod composer;
pub(super) mod markdown;
pub(super) mod selection;
pub(super) mod syntax;
pub(super) mod theme;

use ratatui::prelude::*;

// Parse complete blocks, not individual deltas: an escape can span frames.
pub(crate) fn clean(raw: &str) -> String {
    struct Plain(String);
    impl vte::Perform for Plain {
        fn print(&mut self, ch: char) {
            if !ch.is_control() {
                self.0.push(ch)
            }
        }
        fn execute(&mut self, byte: u8) {
            if matches!(byte, 10 | 9) {
                self.0.push(byte as char)
            }
        }
    }
    let mut text = Plain(String::with_capacity(raw.len()));
    vte::Parser::new().advance(&mut text, raw.as_bytes());
    text.0
}

pub(super) fn push_text<'a>(line: &mut Line<'a>, text: &'a str, color: Color) {
    if text.contains('\t') {
        line.push_span(text.replace('\t', "    ").fg(color));
    } else {
        line.push_span(text.fg(color));
    }
}
