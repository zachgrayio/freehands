//! Both timelines share a participant filter. A cursor at the newest entry follows
//! new arrivals; reading older entries pins the event, not its changing row number.
use super::{Page, Palette, Row, clean};
use crossterm::event::{Event, KeyCode as Key, MouseButton, MouseEventKind as Mouse};
use freehands::peer::{Activity, ActivityKind, PeerView};
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};
use std::sync::Arc;

#[derive(Default)]
struct Timeline {
    items: Vec<Arc<Activity>>,
    index: usize,
    top: usize,
    scroll: u16,
    area: Rect,
    list: Rect,
}
impl Timeline {
    fn replace(&mut self, items: Vec<Arc<Activity>>) {
        let old = self.items.get(self.index).map(|e| e.seq);
        self.index = if self.index == 0 {
            0
        } else {
            old.and_then(|seq| items.iter().position(|e| e.seq == seq))
                .unwrap_or_else(|| items.len().saturating_sub(1))
        };
        if items.get(self.index).map(|e| e.seq) != old {
            self.scroll = 0;
        }
        self.items = items;
    }
    fn select(&mut self, n: usize) {
        self.index = n.min(self.items.len().saturating_sub(1));
        self.scroll = 0;
    }
    fn draw(
        &mut self,
        name: &str,
        area: Rect,
        active: bool,
        me: &str,
        p: Palette,
        buf: &mut Buffer,
    ) {
        self.area = area;
        let [heading, list, detail] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length((area.height / 2).min(self.items.len() as u16).max(1)),
            Constraint::Min(1),
        ])
        .areas(area);
        self.list = list;
        let n = self.items.len();
        let title = format!(
            "{} {name}  {}/{}",
            if active { "▶" } else { " " },
            (self.index + 1).min(n),
            n
        );
        Line::raw(title)
            .bold()
            .fg(if active { p.accent } else { p.text })
            .bg(p.panel)
            .render(heading, buf);
        let Some(item) = self.items.get(self.index) else {
            Line::raw(if name == "Outbox" {
                "No messages yet"
            } else {
                "No activity yet"
            })
            .fg(p.muted)
            .render(list, buf);
            return;
        };
        let height = usize::from(list.height);
        self.top = self
            .top
            .min(self.index)
            .max((self.index + 1).saturating_sub(height))
            .min(n.saturating_sub(height));
        for (i, row) in list.rows().enumerate() {
            let Some(e) = self.items.get(self.top + i) else {
                break;
            };
            let who = if e.id == me {
                "Me".to_owned()
            } else {
                e.id.chars().take(8).collect()
            };
            let time = chrono::DateTime::<chrono::Local>::from(e.at);
            let kind = match e.kind {
                ActivityKind::Outbox if e.text.trim().is_empty() => "Cleared",
                ActivityKind::Outbox => "",
                ActivityKind::Locked => "Locked ",
                ActivityKind::Released => "Released ",
                ActivityKind::Edited => "Edited ",
                _ => "",
            };
            let preview = clean(&e.text)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let index = e
                .message_index
                .map(|n| format!("#{n}  "))
                .unwrap_or_default();
            let mut line = Line::raw(format!(
                "{index}{}  {who}  {kind}{preview}",
                time.format("%H:%M:%S")
            ));
            if self.top + i == self.index {
                line = line
                    .bold()
                    .fg(p.base)
                    .bg(if active { p.accent } else { p.muted });
            } else if e.kind == ActivityKind::Locked {
                line = line.fg(p.warn);
            } else if e.kind == ActivityKind::Edited {
                line = line.fg(p.good);
            }
            line.render(row, buf);
        }
        let content = clean(&item.text);
        let text = if item.kind == ActivityKind::Outbox {
            crate::ui::shared::markdown::outbox(
                if content.trim().is_empty() {
                    "Outbox cleared."
                } else {
                    &content
                },
                p,
            )
        } else {
            Text::from(content)
        };
        let paragraph = Paragraph::new(text).wrap(Wrap { trim: false });
        self.scroll = self.scroll.min(
            paragraph
                .line_count(detail.width)
                .saturating_sub(detail.height as usize) as u16,
        );
        paragraph.scroll((self.scroll, 0)).render(detail, buf);
    }
}

#[derive(Default)]
pub(super) struct Feeds {
    view: PeerView,
    filter: String,
    focus: usize, // participant list, outbox, activity
    timelines: [Timeline; 2],
}
impl Feeds {
    pub fn load(&mut self, view: Option<&PeerView>) -> Page {
        let Some(view) = view else {
            *self = Self::default();
            return Page::new("Outbox · peering is off for this session".into());
        };
        let mut page = Page::new(format!("Peers · {} connected", view.peers.len()));
        let members = crate::ui::host::roster(view);
        let name = |m: &crate::ui::host::Member| {
            if m.local {
                "Me".to_owned()
            } else {
                m.id.chars().take(8).collect()
            }
        };
        let mut claims = vec!["Current locks".to_owned()];
        for member in &members {
            if !member.paths.is_empty() {
                claims.push(format!("{} · {}", name(member), member.paths.join(", ")));
            }
        }
        if claims.len() == 1 {
            claims.push("No active locks".into());
        }
        page.rows.push(Row::new(
            "All participants",
            format!("\n{}", claims.join("\n")),
        ));
        for member in members {
            let mut row = Row::new(
                format!("{} · {}  {}", name(&member), member.phase, member.title),
                format!("\n{}", member.details()),
            );
            row.key = member.id;
            row.live = !member.paths.is_empty();
            page.rows.push(row);
        }
        let changed = self.view.history.revision() != view.history.revision()
            || self.view.local.instance != view.local.instance;
        self.view = view.clone();
        if changed {
            self.refresh();
        }
        page
    }
    fn refresh(&mut self) {
        let matches = |e: &&Arc<Activity>| self.filter.is_empty() || self.filter == e.id;
        let mut plans: Vec<_> = self.view.history.plans().filter(matches).cloned().collect();
        plans.sort_unstable_by_key(|e| std::cmp::Reverse(e.seq));
        self.timelines[0].replace(plans);
        self.timelines[1].replace(
            self.view
                .history
                .changes()
                .rev()
                .filter(matches)
                .cloned()
                .collect(),
        );
    }
    pub fn filter(&mut self, row: Option<&Row>) {
        let id = row.map_or("", |r| r.key.as_str());
        if id != self.filter {
            self.filter = id.into();
            for t in &mut self.timelines {
                t.select(0);
            }
            self.refresh();
        }
    }
    pub fn focused_text(&self) -> Option<&str> {
        let t = self.timelines.get(self.focus.checked_sub(1)?)?;
        Some(&t.items.get(t.index)?.text)
    }
    pub fn participants_focused(&self) -> bool {
        self.focus == 0
    }
    pub fn input(&mut self, event: &Event, participants: Rect) -> bool {
        match event {
            Event::Mouse(m)
                if matches!(
                    m.kind,
                    Mouse::Down(MouseButton::Left) | Mouse::ScrollDown | Mouse::ScrollUp
                ) =>
            {
                let pos = Position::new(m.column, m.row);
                if participants.contains(pos) {
                    self.focus = 0;
                    return false;
                }
                for (i, t) in self.timelines.iter_mut().enumerate() {
                    if !t.area.contains(pos) {
                        continue;
                    }
                    self.focus = i + 1;
                    match m.kind {
                        Mouse::ScrollDown => t.select(t.index + 1),
                        Mouse::ScrollUp => t.select(t.index.saturating_sub(1)),
                        _ if t.list.contains(pos) => {
                            t.select(t.top + usize::from(pos.y - t.list.y))
                        }
                        _ => (),
                    }
                    return true;
                }
                false
            }
            Event::Key(k) => {
                match k.code {
                    Key::Tab | Key::Right => {
                        self.focus = (self.focus + 1) % 3;
                        return true;
                    }
                    Key::BackTab | Key::Left => {
                        self.focus = (self.focus + 2) % 3;
                        return true;
                    }
                    _ => (),
                }
                if self.focus == 0 {
                    return false;
                }
                let t = &mut self.timelines[self.focus - 1];
                let step = t.area.height.saturating_sub(t.list.height + 2).max(1);
                match k.code {
                    Key::Down => t.select(t.index + 1),
                    Key::Up => t.select(t.index.saturating_sub(1)),
                    Key::Home => t.select(0),
                    Key::End => t.select(usize::MAX),
                    Key::PageDown => t.scroll = t.scroll.saturating_add(step),
                    Key::PageUp => t.scroll = t.scroll.saturating_sub(step),
                    _ => return false,
                }
                true
            }
            _ => false,
        }
    }
    pub fn draw(&mut self, area: Rect, p: Palette, buf: &mut Buffer) {
        let [plans, events] =
            Layout::vertical([Constraint::Percentage(57), Constraint::Min(1)]).areas(area);
        self.timelines[0].draw(
            "Outbox",
            plans,
            self.focus == 1,
            &self.view.local.id,
            p,
            buf,
        );
        self.timelines[1].draw(
            "Locks & edits",
            events,
            self.focus == 2,
            &self.view.local.id,
            p,
            buf,
        );
    }
}
