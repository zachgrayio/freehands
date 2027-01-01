//! Split-pane layout, action bar and selection painting.
use super::{Inspector, Link, Palette, Tab};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
};

impl Inspector {
    pub fn draw(&mut self, (w, h): (u16, u16), p: Palette) -> Buffer {
        let mut buf = self.frame(w, h, p);
        if let Some(note) = self
            .interaction
            .paint_selection(&mut buf, p, self.selection)
        {
            self.notice = note;
            Block::new().bg(p.base).render(self.notice_area, &mut buf);
            Line::raw(&self.notice)
                .fg(p.good)
                .render(self.notice_area, &mut buf);
        }
        buf
    }
    fn frame(&mut self, w: u16, h: u16, p: Palette) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        let area = buf.area;
        Block::new().bg(p.base).fg(p.text).render(area, &mut buf);
        let area = self.draw_languages(&mut buf, p);
        if self.live_notebook && !self.book.history {
            return self.draw_repl(buf, area, p);
        }
        if self.tab == Tab::Processes {
            self.draw_processes(&mut buf, p);
            return buf;
        }
        let [head, main, foot] = Layout::vertical([
            Constraint::Length(if self.live_notebook || self.tab == Tab::Audit {
                2
            } else {
                1
            }),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .areas(area);

        let (left, total) = self.split.unwrap_or((39, 100));
        let width = (u32::from(main.width.saturating_sub(1)) * u32::from(left))
            .div_ceil(u32::from(total)) as u16;
        let [list, divider, body] = Layout::horizontal([
            Constraint::Length(width),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(main);
        self.divider = divider;
        if !divider.is_empty() {
            let edge = if self.dragging { p.accent } else { p.edge };
            for y in divider.rows() {
                let grip = y.y == divider.y + divider.height / 2;
                Line::raw(if grip { "↔" } else { "│" })
                    .fg(edge)
                    .render(y, &mut buf);
            }
        }
        let (list, info) = if self.tab == Tab::Outbox && list.height >= 7 {
            let height = (self.page.rows.len() as u16)
                .min(list.height.saturating_mul(2) / 3)
                .max(1);
            let [rows, info] =
                Layout::vertical([Constraint::Length(height), Constraint::Min(0)]).areas(list);
            (rows, info)
        } else {
            (list, Rect::default())
        };
        self.info = info;
        self.list = list;
        self.body = body;
        let title = if self.page.title.is_empty() {
            "Loading…"
        } else {
            &self.page.title
        };
        let heading = if self.tab == Tab::Notebook {
            Line::raw(format!("{} · {title}", self.book.runtime.mode().label()))
        } else {
            Line::raw(title)
        };
        Paragraph::new(heading)
            .fg(p.accent)
            .bold()
            .render(head, &mut buf);
        if self.tab == Tab::Audit && head.height >= 2 {
            let query = if self.query.is_empty() {
                "Type a path, source, operation or provider…"
            } else {
                &self.query
            };
            let count = format!("{}/{}", self.page.len(), self.page.rows.len());
            let search = Rect::new(head.x, head.y + 1, head.width, 1);
            Line::from(vec![
                format!("{count}  Search  ").fg(p.muted),
                query.fg(if self.query.is_empty() {
                    p.muted
                } else {
                    p.text
                }),
            ])
            .render(search, &mut buf);
        }
        if self.live_notebook {
            self.book.history_button = Rect::new(0, head.y + 1, 16, 1).intersection(head);
            Line::raw("Back to live  F6")
                .fg(p.accent)
                .underlined()
                .render(self.book.history_button, &mut buf);
        }
        let count = usize::from(list.height).max(1);
        self.top = self
            .top
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(count))
            .min(self.page.len().saturating_sub(count));
        Block::new().bg(p.panel).render(list, &mut buf);
        for i in self.top..(self.top + count).min(self.page.len()) {
            let row = self.page.row(i).expect("visible row");
            let mut line = Line::raw(row.label.as_str());
            if i == self.selected {
                let color = if self.tab == Tab::Outbox && !self.feeds.participants_focused() {
                    p.muted
                } else {
                    p.accent
                };
                line = line.bg(color).fg(p.base).bold();
            } else if row.live {
                line = line.fg(p.good).bold();
            }
            line.render(
                Rect::new(list.x, list.y + (i - self.top) as u16, list.width, 1).intersection(list),
                &mut buf,
            );
        }
        if self.tab == Tab::Outbox {
            let row = self.page.rows.get(self.selected);
            self.feeds.filter(row);
            self.feeds.draw(body, p, &mut buf);
            if let Some(row) = row {
                let text = Paragraph::new(row.body.as_str())
                    .fg(p.muted)
                    .wrap(Wrap { trim: false });
                self.scroll = self.scroll.min(
                    text.line_count(info.width)
                        .saturating_sub(info.height.into())
                        .min(u16::MAX as usize) as u16,
                );
                text.scroll((self.scroll, 0)).render(info, &mut buf);
            }
        } else if let Some(row) = self.page.row(self.selected) {
            let text = Paragraph::new(row.lines(p, self.raw)).wrap(Wrap { trim: false });
            self.limit = text
                .line_count(body.width)
                .saturating_sub(body.height.into())
                .min(usize::from(u16::MAX)) as u16;
            self.scroll = self.scroll.min(self.limit);
            text.scroll((self.scroll, 0)).render(body, &mut buf);
        } else if self.loading.is_empty() {
            let empty = if self.tab != Tab::Audit {
                "No records yet"
            } else if !self.page.rows.is_empty() {
                "No matches · Esc clears search"
            } else {
                "No outside activity recorded.\n\nTo collect future activity, launch Freehands with FREEHANDS_FS_ACTIVITY=1.\n\nOnly helper writes and watched locations are covered."
            };
            Paragraph::new(empty)
                .wrap(Wrap { trim: false })
                .fg(p.muted)
                .render(body, &mut buf);
        }
        let button = match self.link() {
            _ if self.view_only => "",
            Link::Remove { .. } if self.confirm => " Confirm delete (Y) ",
            Link::Remove { .. } => " Delete item… ",
            Link::Turn(_) => " Show turn in chat ",
            _ => "",
        };
        let [notice, actions] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot);
        let [action, help] =
            Layout::horizontal([Constraint::Length(button.len() as u16), Constraint::Min(0)])
                .areas(actions);
        self.action = action;
        self.notice_area = notice;
        let note = if self.view_only {
            "Read only during turn · Ctrl+C interrupt · Esc chat"
        } else if self.confirm {
            if matches!(self.link(), Link::Remove { paired: true, .. }) {
                "Delete call AND output from transcript.json? Esc cancels. Chat history stays."
            } else {
                "Delete from transcript.json? Esc cancels. Chat history stays."
            }
        } else if self.pending {
            "Waiting for the agent…"
        } else if self.tab == Tab::Notebook && !self.live_notebook && self.notice.is_empty() {
            "Read only · select a persistent code mode to use the REPL"
        } else {
            &self.notice
        };
        Line::raw(note).fg(p.warn).render(notice, &mut buf);
        Line::raw(button)
            .fg(p.base)
            .bg(if self.confirm { p.warn } else { p.accent })
            .bold()
            .render(action, &mut buf);
        let hint = if self.tab == Tab::Audit {
            "↑↓ select · Type to search · Esc clear"
        } else if self.view_only {
            "↑↓ select · PgUp/Dn read"
        } else if self.tab == Tab::Outbox {
            "Tab pane · ↑↓ item · PgUp/Dn read"
        } else if self.live_notebook {
            "↑↓ history · Ctrl+C copy"
        } else if self
            .page
            .rows
            .get(self.selected)
            .is_some_and(|r| r.raw.is_some())
        {
            if self.raw {
                "F2 detail · Ctrl+C copy"
            } else {
                "F2 JSON · Ctrl+C copy"
            }
        } else {
            "↑↓ select · PgUp/Dn read"
        };
        let back = if self.live_notebook { "live" } else { "chat" };
        Line::raw(format!("  {hint} · Drag ↔ · F5 refresh · Esc {back}"))
            .fg(p.muted)
            .render(help, &mut buf);
        buf
    }
}
