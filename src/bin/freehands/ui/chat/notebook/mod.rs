//! Session-local notebook presentation. The dock owns layout and pointer
//! routing. Each pane owns its own filter, scroll position and rows.
mod composer;
mod environment;
mod execution;
mod outline;
use super::{Feed, Ui};
use crate::ui::shared::{split::Split, theme::Palette};
pub(super) use composer::ghost;
use crossterm::event::{
    Event, KeyCode as Key, KeyEventKind, MouseButton::Left, MouseEvent, MouseEventKind as Mouse,
};
use freehands::{
    agent::Agent,
    shell::{NotebookView, ToolMode},
};
use ratatui::prelude::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Environment,
    Cells,
}
#[derive(Clone, Copy)]
enum Hit {
    Tab(Tab),
    Filter,
    Close,
    Runtime(ToolMode),
    Jump(usize),
}
#[derive(Default)]
pub(super) struct Notebook {
    pub(super) views: Vec<NotebookView>,
    pub(super) composer: composer::Composer,
    split: Split,
    tab: Tab,
    environment: environment::Environment,
    outline: outline::Outline,
    hits: Vec<(Rect, Hit)>,
}
impl Ui {
    pub(super) fn toggle_notebook(&mut self) {
        self.notebook.environment.filtering = false;
        self.notebook.composer.ask();
        self.notebook.split.cancel();
        self.interaction.selection.cancel();
        self.feed.set_notebook(!self.feed.notebook());
    }
}
impl Notebook {
    pub(super) fn attach(&mut self, a: &Agent) {
        self.views = a.auto_views();
        if self.views.is_empty() {
            self.views.push(a.notebook_view());
        }
        self.composer
            .refresh(&self.views, a.settings.tool.is_auto());
        self.environment.refresh(&self.views);
    }
    pub(super) fn draw(&mut self, feed: &mut Feed, f: &mut Frame, area: Rect, p: Palette) {
        self.hits.clear();
        if !feed.notebook() {
            feed.draw(f, area, p);
            return;
        }
        let document = self.split.layout(area);
        feed.draw(f, document, p);
        self.split.draw(f, p);
        if self.split.pane.is_empty() {
            self.environment.filtering = false;
            return;
        }
        let pane = self.split.pane.inner(Margin::new(1, 0));
        let [tabs, filter, body] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(if self.tab == Tab::Cells { 1 } else { 2 }),
            Constraint::Min(0),
        ])
        .areas(pane);
        let [env, cells, close] = Layout::horizontal([
            Constraint::Length(13),
            Constraint::Min(0),
            Constraint::Length(2),
        ])
        .areas(tabs);
        for (rect, label, hit, active) in [
            (
                env,
                "Environment",
                Hit::Tab(Tab::Environment),
                self.tab == Tab::Environment,
            ),
            (cells, "Cells", Hit::Tab(Tab::Cells), self.tab == Tab::Cells),
            (close, " ›", Hit::Close, false),
        ] {
            let style = if active {
                Style::new().fg(p.accent).underlined()
            } else {
                Style::new().fg(p.muted)
            };
            f.render_widget(Span::styled(label, style), rect);
            self.hits.push((rect, hit));
        }

        match self.tab {
            Tab::Cells => self.outline.draw(feed, f, body, p, &mut self.hits),
            Tab::Environment => {
                self.environment
                    .draw(&self.views, f, filter, body, p, &mut self.hits)
            }
        }
    }
    pub(super) fn input(&mut self, event: &Event, feed: &mut Feed) -> bool {
        match event {
            Event::Resize(..) | Event::FocusLost => {
                self.split.cancel();
                false
            }
            Event::Key(k) if k.kind != KeyEventKind::Release && k.code == Key::F(7) => {
                self.environment.filtering = false;
                self.split.toggle();
                true
            }
            Event::Key(k) if k.kind != KeyEventKind::Release && k.code == Key::F(8) => {
                if self.split.pane.is_empty() {
                    self.split.toggle();
                }
                self.environment.filtering = false;
                self.tab = match self.tab {
                    Tab::Environment => Tab::Cells,
                    Tab::Cells => Tab::Environment,
                };
                true
            }
            Event::Mouse(m) => self.mouse(*m, feed),
            _ => self.environment.input(event),
        }
    }
    fn mouse(&mut self, m: MouseEvent, feed: &mut Feed) -> bool {
        if self.split.mouse(m) {
            self.environment.filtering = false;
            return true;
        }
        if m.kind == Mouse::Down(Left) {
            self.environment.filtering = false;
        }
        let pos = Position::new(m.column, m.row);
        if !self.split.pane.contains(pos) {
            return false;
        }
        match m.kind {
            Mouse::ScrollDown | Mouse::ScrollUp => {
                let offset = match self.tab {
                    Tab::Environment => &mut self.environment.scroll,
                    Tab::Cells => &mut self.outline.scroll,
                };
                *offset =
                    offset.saturating_add_signed(if m.kind == Mouse::ScrollUp { -3 } else { 3 });
            }
            Mouse::Down(Left) => {
                if let Some(&(_, hit)) = self.hits.iter().find(|(r, _)| r.contains(pos)) {
                    match hit {
                        Hit::Close => self.split.toggle(),
                        Hit::Tab(tab) => self.tab = tab,
                        Hit::Filter => self.environment.filtering = true,
                        Hit::Runtime(mode) => self.environment.toggle(mode),
                        Hit::Jump(index) => {
                            feed.jump_cell(index);
                            self.split.dismiss_overlay();
                        }
                    }
                }
            }
            _ => (),
        }
        true
    }
}
