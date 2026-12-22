//! Notebook layout, toolbar and composer.
use super::{Inspector, clean, editor};
use crate::ui::shared::{
    composer::{composer_border, style_composer},
    theme::Palette,
};
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};

impl Inspector {
    pub(in crate::ui::inspector) fn draw_repl(
        &mut self,
        mut buf: Buffer,
        area: Rect,
        p: Palette,
    ) -> Buffer {
        let area = area.inner(Margin::new(if buf.area.width >= 60 { 2 } else { 0 }, 0));
        let b = &mut self.book;
        let state = b.runtime.shared_snapshot();
        let mode = b.runtime.mode();
        let reads = b.runtime.inspections();
        let saved = self.tabs.saved(mode);
        let caps = mode.capabilities();
        if state.running.is_some()
            || state.depth == 0
            || self.pending
            || self.view_only
            || b.last != state.cells.len()
        {
            b.confirm_pop = false;
        }
        let padding = if area.width >= 32 { 3 } else { 1 };
        let width = area.width.saturating_sub(4 + padding * 2).max(1);
        let mut source = self.field.lines().join("\n");
        b.draft.update(&source, mode);
        source.push(' ');
        let rows = Paragraph::new(source)
            .wrap(Wrap { trim: false })
            .line_count(width)
            .clamp(1, 8.min(usize::from(area.height / 3).max(1))) as u16;
        let inset = u16::from(area.height >= 14);
        let [head, _, main, note, input, foot, _] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(rows + 2 + 2 * inset),
            Constraint::Length(1),
            Constraint::Length(inset),
        ])
        .areas(area);
        let [title, env, history, pop] = Layout::horizontal([
            Constraint::Min(0),
            Constraint::Length(if caps.bindings { 14 } else { 0 }),
            Constraint::Length(10),
            Constraint::Length(if !caps.pop {
                0
            } else if b.confirm_pop {
                12
            } else {
                5
            }),
        ])
        .areas(head);
        b.history_button = history;
        b.env_button = env;
        b.pop = if caps.pop
            && state.depth > 0
            && state.running.is_none()
            && !self.pending
            && !self.view_only
        {
            pop
        } else {
            Rect::default()
        };
        let (status, color) = if state.running.is_some() {
            ("Running", p.accent)
        } else if reads.running != 0 {
            ("Inspecting", p.accent)
        } else if state.reset {
            ("Reset", p.warn)
        } else if !caps.persistent {
            ("Stateless", p.muted)
        } else if state.live {
            ("Live", p.good)
        } else if reads.total > 0 {
            ("Inspections only", p.accent)
        } else if saved.is_some() {
            ("Saved · offline", p.muted)
        } else {
            ("Ready", p.good)
        };
        let mut heading = vec![format!("{}  ", mode.label()).bold(), status.fg(color)];
        if caps.persistent && (state.live || reads.total == 0 && saved.is_none()) {
            heading.push(
                format!(
                    "  ·  {} cell{}",
                    state.depth,
                    if state.depth == 1 { "" } else { "s" }
                )
                .fg(p.muted),
            );
        }
        if reads.total > 0 {
            heading.push(
                format!(
                    "  ·  {} inspection{}",
                    reads.total,
                    if reads.total == 1 { "" } else { "s" }
                )
                .fg(p.muted),
            );
        } else if !caps.persistent {
            heading.push("  ·  fresh process per command".fg(p.muted));
        }
        Line::from(heading).render(title, &mut buf);
        let visible = caps.bindings && !b.hide_env && main.width >= 58;
        Line::from("Environment".underlined())
            .fg(if visible { p.accent } else { p.muted })
            .render(env, &mut buf);
        Line::from("History".underlined().fg(p.accent)).render(history, &mut buf);
        let button = if b.confirm_pop {
            "Confirm pop".fg(p.warn)
        } else if b.pop.is_empty() {
            "Pop".fg(p.muted)
        } else {
            "Pop".fg(p.accent)
        };
        Line::from(if b.pop.is_empty() {
            button
        } else {
            button.underlined()
        })
        .render(pop, &mut buf);
        let env_width = if visible {
            (main.width / 3).clamp(22, 42)
        } else {
            0
        };
        let [cells, env] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(env_width)]).areas(main);
        self.body = cells;
        b.env = env;
        b.filter_box = Rect::default();
        if visible {
            b.environment(&state, reads.total > 0, saved.is_some(), p, &mut buf);
        } else {
            b.filtering = false;
        }
        b.worksheet(&state, &reads, saved, cells, p, &mut buf);
        self.notice_area = note;
        let warning = if b.confirm_pop {
            "Pop last cell? Y confirms · files and mutations stay changed"
        } else if self.view_only {
            "Read only during turn · Ctrl+C interrupt · Esc chat"
        } else if self.pending {
            "Running…"
        } else {
            &self.notice
        };
        if !warning.is_empty() {
            Line::raw(warning).fg(p.warn).render(note, &mut buf);
        } else if !b.filtering {
            let choices = editor::suggestions(&self.field, &state, mode);
            if !choices.is_empty() {
                Line::raw(format!(
                    "Tab  {}",
                    choices[..choices.len().min(5)].join("   ")
                ))
                .fg(p.accent)
                .render(note, &mut buf);
            } else if let Some(msg) = b.draft.message() {
                Line::raw(clean(msg)).fg(p.error).render(note, &mut buf);
            }
        }
        let border = composer_border(p);
        let inner = border.inner(input).inner(Margin::new(padding, inset));
        border.render(input, &mut buf);
        let [caret, editor] =
            Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(inner);
        "▸".fg(p.accent).bold().render(caret, &mut buf);
        style_composer(
            &mut self.field,
            p,
            b.filtering || self.pending || self.view_only || b.confirm_pop,
        );
        b.editor = editor;
        (&self.field).render(editor, &mut buf);
        b.draft.paint(&self.field, editor, &mut buf, p);
        if self.view_only {
            self.action = Rect::default();
            Line::raw(if caps.bindings {
                "  F6 history · F7 environment · PgUp/Dn read"
            } else {
                "  F6 history · PgUp/Dn read"
            })
            .fg(p.muted)
            .render(foot, &mut buf);
            return buf;
        }
        let [run, help] =
            Layout::horizontal([Constraint::Length(10), Constraint::Min(0)]).areas(foot);
        self.action = run;
        Line::raw(if caps.persistent {
            " Run cell "
        } else {
            " Run cmd  "
        })
        .fg(p.accent)
        .underlined()
        .render(run, &mut buf);
        Line::raw(if caps.bindings {
            "  Tab complete · Ctrl+Enter run · F6 history · F7 environment · Esc chat"
        } else {
            "  Ctrl+Enter run · F6 history · Esc chat"
        })
        .fg(p.muted)
        .render(help, &mut buf);
        buf
    }
}
