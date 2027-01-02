//! Session tools paint into the existing grid. Input is exclusive: while a
//! page is visible, no keystrokes or clicks reach the chat behind it.
mod activity;
mod audit;
mod data;
mod input;
mod notebook;
pub(super) use notebook::{Archive, Drafts, Runtimes};
mod processes;
mod render;
mod row;
#[cfg(test)]
mod tests;
mod transcript;

use super::{
    clean,
    host::Tab,
    shared::{syntax::Cell as Syntax, theme::Palette},
};
use freehands::{peer::PeerView, session::Meta};
use ratatui::prelude::*;
use ratatui_textarea::{TextArea, WrapMode};
use std::{path::Path, sync::Arc};
use tokio::task::JoinSet;

#[derive(Clone, Default)]
enum Link {
    #[default]
    None,
    Remove {
        index: usize,
        revision: [u8; 32],
        paired: bool,
    },
    Turn(usize),
}
struct Row {
    label: String,
    body: String,
    code: Option<(std::ops::Range<usize>, &'static str)>,
    raw: Option<String>,
    raw_syntax: std::cell::OnceCell<Box<Syntax>>,
    syntax: std::cell::OnceCell<Box<Syntax>>,
    key: String,
    link: Link,
    live: bool,
}
#[derive(Default)]
struct Page {
    title: String,
    rows: Vec<Row>,
    matches: Option<Vec<usize>>,
    roots: Vec<Arc<processes::Node>>,
    processes: data::Cache,
}
impl Page {
    fn len(&self) -> usize {
        self.matches.as_ref().map_or(self.rows.len(), Vec::len)
    }
    fn row(&self, i: usize) -> Option<&Row> {
        self.rows.get(match &self.matches {
            Some(indices) => *indices.get(i)?,
            None => i,
        })
    }
    fn new(title: String) -> Self {
        Self {
            title,
            ..Self::default()
        }
    }
}

pub(super) enum Command {
    Delete(usize, [u8; 32]),
    Eval(String),
    Pop,
    Jump(usize),
}
pub(super) enum Intent {
    Chat,
    Resume(String),
    Send(Command),
    Refresh,
}

#[derive(Default)]
pub(super) struct Inspector {
    pub tab: Tab,
    query: String,
    tree: processes::Tree,
    page: Page,
    feeds: activity::Feeds,
    loading: JoinSet<anyhow::Result<Page>>,
    selected: usize,
    top: usize,
    scroll: u16,
    limit: u16,
    divider: Rect,
    dragging: bool,
    split: Option<(u16, u16)>,
    list: Rect,
    info: Rect,
    body: Rect,
    action: Rect,
    book: notebook::Book,
    tabs: notebook::Languages,
    confirm: bool,
    pub(super) live_notebook: bool,
    field: TextArea<'static>,
    pub notice: String,
    pub pending: bool,
    pub view_only: bool,
    tail: bool,
    raw: bool,
    pub(super) interaction: super::shared::selection::Selection,
    selection: Rect,
    notice_area: Rect,
}
impl Inspector {
    pub fn enter_notebook(&mut self, field: TextArea<'static>, pending: bool) {
        self.field = field;
        self.pending = pending;
        self.field.set_wrap_mode(WrapMode::WordOrGlyph);
        self.field.set_placeholder_text(format!(
            "{} · {}",
            if self.book.runtime.mode().is_notebook() {
                "Evaluate a cell"
            } else {
                "Run command"
            },
            self.book.runtime.mode().label()
        ));
    }
    pub fn open(&mut self, tab: Tab, live_notebook: bool) {
        let clipboard = std::mem::take(&mut self.interaction.clipboard);
        *self = Self {
            tab,
            split: self.split,
            live_notebook: live_notebook && tab == Tab::Notebook,
            tail: matches!(tab, Tab::Context | Tab::Notebook | Tab::Edits | Tab::Trace),
            ..Default::default()
        };
        self.interaction.clipboard = clipboard;
    }
    pub fn load(
        &mut self,
        home: &Path,
        meta: Option<&Meta>,
        prefix: impl FnOnce() -> String,
        peers: impl FnOnce() -> Option<PeerView>,
    ) {
        if !self.loading.is_empty() || self.confirm {
            return;
        }
        let tab = self.tab;
        match tab {
            Tab::Chat => return,
            Tab::Notebook if self.live_notebook && !self.book.history => return,
            Tab::Outbox => {
                let next = self.feeds.load(peers());
                let previous = self.page.rows.get(self.selected);
                self.selected = previous
                    .and_then(|old| next.rows.iter().position(|r| r.key == old.key))
                    .unwrap_or_default();
                if previous.map(|r| &r.body) != next.rows.get(self.selected).map(|r| &r.body) {
                    self.scroll = 0;
                }
                self.page = next;
                return;
            }
            _ => (),
        }
        // Don't copy the model prefix, peer view or session for unrelated tabs.
        let home = home.to_owned();
        let meta = meta.filter(|_| tab != Tab::Processes).cloned();
        let prefix = (tab == Tab::Context).then(prefix).unwrap_or_default();
        // One loader at a time. Move its cache into the job and back with the page.
        let language =
            (tab == Tab::Notebook && !self.tabs.views.is_empty()).then(|| self.book.runtime.mode());
        let processes = std::mem::take(&mut self.page.processes);
        self.loading.spawn_blocking(move || {
            if tab == Tab::Processes {
                return data::processes(&home, processes);
            }
            let m = meta.ok_or_else(|| anyhow::anyhow!("No session selected"))?;
            data::session(
                &home.join("sessions").join(&m.id),
                &m,
                tab,
                prefix,
                language,
            )
        });
    }
    pub async fn loaded(&mut self) {
        let job = tokio::select! {
            ()=self.tabs.ready(&mut self.book, &mut self.notice)=>return,
            job=self.loading.join_next(), if !self.loading.is_empty()=>job,
        };
        let Some(job) = job else {
            return std::future::pending().await;
        };
        if self.confirm {
            return;
        }
        match job.map_err(anyhow::Error::from).and_then(|r| r) {
            Ok(mut page) => {
                if self.tab == Tab::Audit {
                    page.filter_audit(&self.query);
                }
                let last = page.len().saturating_sub(1);
                if self.tail {
                    self.selected = last;
                    self.scroll = 0;
                    self.tail = false;
                }
                self.selected = self.selected.min(last);
                if self.tab == Tab::Processes {
                    self.tree.rebuild(&page.roots);
                }
                self.page = page;
            }
            Err(e) => {
                self.tree.rebuild(&[]);
                self.page = Page::new(clean(&format!("Cannot load: {e:#}")));
            }
        }
    }
    // Discard a stale read before the idle inspector loads the final turn.
    pub fn unlock(&mut self) {
        self.view_only = false;
        self.loading = JoinSet::new();
    }
    pub fn complete(&mut self, result: anyhow::Result<String>, eval: bool) {
        self.pending = false;
        self.loading = JoinSet::new();
        if self.live_notebook {
            self.book.offset = 0;
        }
        if result.is_ok() && eval {
            self.field.select_all();
            self.field.cut();
            self.tail = true;
        }
        self.notice = match result {
            Ok(note) => note,
            Err(e) => clean(&format!("{e:#}")),
        };
    }
}
impl Inspector {
    fn link(&self) -> Link {
        self.page
            .row(self.selected)
            .map(|r| r.link.clone())
            .unwrap_or_default()
    }
}
