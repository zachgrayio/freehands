//! Rendering primitives used by both chat and inspector pages.
pub(super) mod bindings;
pub(super) mod composer;
pub(super) mod editor;
pub(super) mod grid;
pub(super) mod markdown;
pub(super) mod selection;
pub(super) mod split;
pub(super) mod syntax;
pub(super) mod theme;

use ratatui::prelude::*;

pub(crate) use freehands_code_mode::clean;

pub(super) fn push_text<'a>(line: &mut Line<'a>, text: &'a str, color: Color) {
    if text.contains('\t') {
        line.push_span(text.replace('\t', "    ").fg(color));
    } else {
        line.push_span(text.fg(color));
    }
}
