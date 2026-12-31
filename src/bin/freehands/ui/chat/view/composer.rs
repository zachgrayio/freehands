//! Measure and draw the shared input slot for Chat, search and direct code.
//! Hold one suggestion snapshot so the menu and ghost suffix always agree.
use super::{Palette, Ui};
use crate::ui::shared::composer::{composer_border, style_composer};
use ratatui::{prelude::*, widgets::Paragraph};
use std::time::Instant;

pub(super) struct ComposerLayout {
    notebook: bool,
    marker: String,
    marker_width: u16,
    padding: u16,
    inset: u16,
    previews: u16,
    pub gap: u16,
    pub height: u16,
    options: Vec<Line<'static>>,
    suffix: Option<String>,
}
impl ComposerLayout {
    pub fn measure(ui: &mut Ui, area: Rect, queued: u16, busy: bool, p: Palette) -> Self {
        let padding = if area.width >= 32 { 3 } else { 1 };
        let searching = ui.feed.search.is_some();
        let notebook = ui.feed.notebook() && !searching;
        let marker = if searching {
            "/".to_owned()
        } else if notebook {
            ui.notebook.composer.label()
        } else {
            "▸".to_owned()
        };
        let marker_width = (unicode_width::UnicodeWidthStr::width(marker.as_str()) as u16 + 1)
            .min((area.width / 3).max(2));
        let input_width = area
            .width
            .saturating_sub(2 + marker_width + 2 * padding)
            .max(1);
        let rows = if searching {
            1
        } else {
            ui.notebook
                .composer
                .rows(input_width, busy)
                .unwrap_or_else(|| ui.prompt.rows(input_width))
        };
        let h = rows.clamp(1, 8.min((area.height as usize / 3).max(1))) as u16;
        // The two-column /help sheet and its prompt need 18 rows at 80×24.
        let reserve = if ui.feed.showing_help() { 18 } else { 10 };
        let spare = area.height.saturating_sub(h + 4 + queued + reserve);
        let previews = if !searching
            && !ui.notebook.composer.active()
            && !ui.prompt.photos.is_empty()
            && ui.feed.preview_pastes()
            && area.height >= h + queued + 14
            && input_width >= 10
        {
            5
        } else {
            0
        };
        let spare = spare.saturating_sub(previews);
        let inset = u16::from(spare >= 3);
        let gap = (spare - 2 * inset).min(2);
        let input_height = h + 2 + 2 * inset + previews;
        let reserved = input_height + gap + queued + 2;

        let available = area.height.saturating_sub(reserved + 2);
        let mut suffix = None;
        let options = if ui.notebook.composer.active() {
            if notebook
                && !busy
                && let Some((line, ghost)) = ui.notebook.composer.hint(p)
            {
                suffix = Some(ghost);
                if available > 0 { vec![line] } else { vec![] }
            } else {
                vec![]
            }
        } else {
            ui.options(p, area.width, available)
        };
        Self {
            notebook,
            marker,
            marker_width,
            padding,
            inset,
            previews,
            gap,
            height: input_height,
            options,
            suffix,
        }
    }
    pub fn menu_height(&self) -> u16 {
        self.options.len() as u16
    }
    pub fn draw(
        self,
        ui: &mut Ui,
        f: &mut Frame,
        input: Rect,
        menu: Rect,
        busy: Option<Instant>,
        p: Palette,
    ) {
        let Self {
            notebook,
            marker,
            marker_width,
            padding,
            inset,
            previews,
            options,
            suffix,
            ..
        } = self;
        let border = if notebook && ui.notebook.composer.active() {
            composer_border(p).border_style(ui.notebook.composer.border(p))
        } else {
            composer_border(p)
        };
        let inner = border.inner(input).inner(Margin::new(padding, inset));
        f.render_widget(border, input);
        let left = ui.connection_badge(f, input, p);
        if let Some(start) = busy {
            ui.activity(f, left, start, p);
        }
        let [strip, inner] =
            Layout::vertical([Constraint::Length(previews), Constraint::Min(0)]).areas(inner);
        if strip.height == 5 {
            let room = strip.width.saturating_sub(marker_width);
            let slot = (room / ui.prompt.photos.len() as u16).clamp(10, 16);
            for (i, photo) in ui
                .prompt
                .photos
                .iter_mut()
                .take((room / slot) as usize)
                .enumerate()
            {
                let left = strip.x + marker_width + slot * i as u16;
                photo.area = Some(Rect::new(left, strip.y, slot - 1, 4));
                f.render_widget(
                    Line::from(photo.label.trim_matches(['[', ']']))
                        .centered()
                        .fg(p.accent),
                    Rect::new(left, strip.y + 4, slot - 1, 1),
                );
            }
        }
        let [caret, editor] =
            Layout::horizontal([Constraint::Length(marker_width), Constraint::Min(0)]).areas(inner);

        let picking = ui.feed.selected().is_some();
        let field = match &mut ui.feed.search {
            Some(search) => &mut search.editor,
            None => ui.notebook.composer.field().unwrap_or(&mut ui.prompt.area),
        };
        if notebook {
            let label = Rect {
                width: caret.width.saturating_sub(1),
                height: caret.height.min(1),
                ..caret
            };
            f.render_widget(marker.fg(p.accent).bg(p.panel).bold(), label);
        } else {
            f.render_widget(marker.fg(p.accent).bold(), caret);
        }
        style_composer(field, p, picking);
        f.render_widget(&*field, editor);
        if notebook {
            if ui.notebook.composer.active() {
                ui.notebook.composer.decorate(
                    f,
                    editor,
                    p,
                    if !picking && busy.is_none() {
                        suffix.as_deref()
                    } else {
                        None
                    },
                );
            } else if !picking && let Some(suffix) = ui.prompt.ghost() {
                crate::ui::chat::notebook::ghost(f, editor, &ui.prompt.area, suffix, p);
            }
        }
        f.render_widget(Paragraph::new(options), menu);
        let button = if notebook { caret } else { Rect::default() };
        ui.notebook
            .composer
            .controls(f, p, button, left, busy.is_none());
    }
}
