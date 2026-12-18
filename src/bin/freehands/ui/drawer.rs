//! Public notes live above the feed. They never become selectable chat history.
use super::{
    feed::clean,
    markdown::{FlatMarkdown, color},
    theme::Palette,
};
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{Down, Drag, ScrollDown, ScrollUp, Up},
};
use freehands::peer::{Peer, PeerView};
use ratatui::{
    prelude::*,
    widgets::{
        Block, BorderType, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
    },
};
use tokio::sync::watch;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Drawer {
    rx: Option<watch::Receiver<PeerView>>,
    view: PeerView,
    selected: String,
    own: Pane,
    peer: Pane,
    handle: Rect,
    body: Rect,
    dragging: bool,
    percent: Option<u16>,
}
#[derive(Default)]
struct Pane {
    shown: bool,
    area: Rect,
    offset: u16,
    limit: u16,
    cached: Option<RenderedMd>,
}
struct RenderedMd {
    source: String,
    width: u16,
    palette: Palette,
    text: Text<'static>,
    rows: u16,
}
impl Pane {
    fn render(&mut self, f: &mut Frame, area: Rect, p: Palette, source: &str) {
        let [content, bar] =
            Layout::horizontal([Constraint::Min(0), Constraint::Length(1)]).areas(area);
        if content.is_empty() {
            return;
        }
        let width = content.width;
        if !self
            .cached
            .as_ref()
            .is_some_and(|r| r.source == source && r.width == width && r.palette == p)
        {
            let raw = clean(source);
            let md = tui_markdown::from_str_with_options(
                &raw,
                &tui_markdown::Options::new(FlatMarkdown),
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
            let rows = Paragraph::new(text.clone())
                .wrap(Wrap { trim: false })
                .line_count(width) as u16;
            self.cached = Some(RenderedMd {
                source: source.into(),
                width,
                palette: p,
                text,
                rows,
            });
        }
        if let Some(r) = &self.cached {
            self.limit = r.rows.saturating_sub(area.height);
            self.offset = self.offset.min(self.limit);
            let body = Paragraph::new(r.text.clone())
                .wrap(Wrap { trim: false })
                .scroll((self.offset, 0));
            f.render_widget(body, content);
            if self.limit > 0 {
                let mut state = ScrollbarState::new(usize::from(self.limit) + 1)
                    .position(self.offset.into())
                    .viewport_content_length(area.height.into());
                f.render_stateful_widget(
                    Scrollbar::new(ScrollbarOrientation::VerticalRight).style(p.muted),
                    bar,
                    &mut state,
                );
            }
        }
    }
}
impl Drawer {
    pub fn attach(&mut self, mut rx: Option<watch::Receiver<PeerView>>) {
        if let Some(r) = &mut rx {
            self.update(r.borrow_and_update().clone());
        } else {
            self.update(PeerView::default())
        }
        self.rx = rx;
    }
    pub async fn changed(&mut self) {
        let Some(rx) = &mut self.rx else {
            return std::future::pending().await;
        };
        if rx.changed().await.is_err() {
            self.attach(None);
            return;
        }
        let view = rx.borrow_and_update().clone();
        self.update(view);
    }
    fn index(&self) -> usize {
        self.view
            .peers
            .iter()
            .position(|p| p.instance == self.selected)
            .unwrap_or_default()
    }
    fn update(&mut self, view: PeerView) {
        self.view = view;
        let selected = self
            .view
            .peers
            .get(self.index())
            .map(|p| p.instance.as_str())
            .unwrap_or_default();
        if selected != self.selected {
            self.peer.offset = 0;
            self.selected = selected.into();
        }
    }
    pub fn count(&self) -> usize {
        self.view.peers.len()
    }
    pub fn key(&mut self, n: u8) {
        match n {
            1 => self.own.shown ^= true,
            2 => self.peer.shown ^= true,
            3 if !self.view.peers.is_empty() => {
                let i = (self.index() + usize::from(self.peer.shown)) % self.view.peers.len();
                self.selected.clone_from(&self.view.peers[i].instance);
                self.peer.offset = 0;
                self.peer.shown = true;
            }
            _ => (),
        }
    }
    pub fn mouse(&mut self, m: MouseEvent) -> bool {
        let pos = Position::new(m.column, m.row);
        match m.kind {
            Down(Left) if self.handle.contains(pos) => self.dragging = true,
            Drag(Left) if self.dragging => {
                self.percent = Some(
                    ((m.row.saturating_sub(self.body.y) as u32 * 100)
                        / u32::from(self.body.height.max(1)))
                    .clamp(15, 70) as u16,
                );
            }
            Up(Left) if self.dragging => self.dragging = false,
            ScrollUp | ScrollDown => {
                for pane in [&mut self.own, &mut self.peer] {
                    if pane.area.contains(pos) {
                        pane.offset = pane
                            .offset
                            .saturating_add_signed(if m.kind == ScrollUp { -3 } else { 3 })
                            .min(pane.limit);
                        return true;
                    }
                }
                return false;
            }
            _ => return false,
        }
        true
    }
    pub fn draw(&mut self, f: &mut Frame, body: Rect, p: Palette) -> Rect {
        self.body = body;
        self.handle = Rect::default();
        self.own.area = Rect::default();
        self.peer.area = Rect::default();
        if body.height < 10 || !(self.own.shown || self.peer.shown) {
            self.dragging = false;
            return body;
        }
        let h = (u32::from(body.height) * u32::from(self.percent.unwrap_or(30)) / 100) as u16;
        let h = h.max(5).min(body.height - 6);
        let [drawer, bar, feed] = Layout::vertical([
            Constraint::Length(h),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(body);
        self.handle = bar;
        let edge = if self.dragging { p.accent } else { p.edge };
        f.render_widget("─".repeat(bar.width as usize).fg(edge), bar);
        f.render_widget(Line::from("═══ ↕ drag ═══".fg(edge)).centered(), bar);
        let [left, _, right] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(drawer);
        if self.own.shown {
            let area = if self.peer.shown { left } else { drawer };
            self.own.area = area;
            if self.view.peers.is_empty() {
                let size = if self.view.own.is_empty() {
                    " empty ".into()
                } else {
                    format!(" {} B / 1 KiB ", self.view.own.len())
                };
                let b = frame(p)
                    .title(" Self · shared.md ")
                    .title(Line::from(size.fg(p.muted)).right_aligned());
                let inner = b.inner(area);
                f.render_widget(b, area);
                self.own.render(f, inner, p, &self.view.own);
            } else {
                self.own.participant(f, p, &self.view.local, None);
            }
        }
        if self.peer.shown {
            let area = if self.own.shown { right } else { drawer };
            self.peer.area = area;
            let index = self.index();
            let n = self.view.peers.len();
            let Some(peer) = self.view.peers.get(index) else {
                f.render_widget(frame(p).title(" No live peers "), area);
                return feed;
            };
            self.peer.participant(f, p, peer, Some((index + 1, n)));
        }
        feed
    }
}

fn frame(p: Palette) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(p.edge)
        .bg(p.panel)
        .fg(p.text)
}

impl Pane {
    fn participant(
        &mut self,
        f: &mut Frame,
        p: Palette,
        peer: &Peer,
        position: Option<(usize, usize)>,
    ) {
        let id = peer.id.chars().take(8).collect::<String>();
        let phase = clean(&peer.phase);
        let title = match position {
            Some((index, n)) => format!(" Peer {id} ({index}/{n}) · {phase} "),
            None => format!(" Self {id} · {phase} "),
        };
        let mut b = frame(p).title(Line::from(vec![
            " ●".fg(if peer.phase == "idle" {
                p.muted
            } else {
                p.good
            }),
            title.into(),
        ]));
        if position.is_some_and(|(_, n)| n > 1) {
            b = b.title(Line::from(" F3 next ".fg(p.muted)).right_aligned());
        }
        let inner = b.inner(self.area);
        f.render_widget(b, self.area);
        let md = grid(f, inner, p, peer);
        let fallback;
        let source = if !peer.markdown.trim().is_empty() {
            peer.markdown.as_str()
        } else if !peer.task.trim().is_empty() {
            fallback = format!("Task: {}", peer.task);
            &fallback
        } else {
            "No shared.md"
        };
        self.render(f, md, p, source);
    }
}

fn grid(f: &mut Frame, inner: Rect, p: Palette, peer: &Peer) -> Rect {
    let cols = usize::from((inner.width / 24).clamp(1, 4));
    let rows = (inner.height / 3).clamp(1, 3);
    let [grid, sep, content] = Layout::vertical([
        Constraint::Length(rows),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(inner);
    let mut paths = peer.paths.iter().collect::<Vec<_>>();
    paths.sort();
    if paths.is_empty() {
        f.render_widget("No locked files".fg(p.muted), grid);
    }
    let cap = cols * usize::from(rows);
    let width = grid.width / cols as u16;
    for (i, path) in paths.iter().take(cap).enumerate() {
        if i / cols >= grid.height as usize {
            break;
        }
        let area = Rect::new(
            grid.x + (i % cols) as u16 * width,
            grid.y + (i / cols) as u16,
            width,
            1,
        );
        if paths.len() > cap && i == cap - 1 {
            f.render_widget(format!("+{} more", paths.len() - i).fg(p.warn), area);
            break;
        }
        let mut name = clean(path);
        let room = width.saturating_sub(4) as usize;
        if name.width() > room {
            let end = name
                .char_indices()
                .rev()
                .take_while(|(i, _)| name[*i..].width() <= room * 2 / 3)
                .last()
                .map_or(name.len(), |(i, _)| i);
            let start = name
                .char_indices()
                .take_while(|(i, _)| name[..*i].width() < room / 3)
                .last()
                .map_or(0, |(i, _)| i);
            name = format!("{}…{}", &name[..start], &name[end..]);
        }
        f.render_widget(format!("🔒 {name}").fg(p.code), area);
    }
    f.render_widget("─".repeat(sep.width.into()).fg(p.edge), sep);
    content
}
